//! Per-user, disposable logo cache. Never persist the source URL or query string.
use crate::storage;
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

pub const MAX_IMAGE: usize = 1024 * 1024;
const MAX_FILE: u64 = MAX_IMAGE as u64 + 4096; // room for the DPAPI envelope
const FRESH: Duration = Duration::from_secs(7 * 86400);
const DISK_LIMIT: u64 = 64 * 1024 * 1024;
const ENTRY_LIMIT: usize = 2048;

type Slot = Arc<Mutex<Option<String>>>;
#[derive(Default)]
pub struct Cache {
    entries: Mutex<HashMap<String, Slot>>,
    // Recount only at first write and when approaching a limit. Never walk
    // the whole cache on startup, a hit, or every individual logo download.
    budget: Mutex<(u64, usize)>,
}

fn image(bytes: &[u8]) -> Option<String> {
    if bytes.len() > MAX_IMAGE {
        return None;
    }
    let kind = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(&[255, 216, 255]) {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF8") {
        "image/gif"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else {
        return None;
    };
    Some(format!("data:{kind};base64,{}", STANDARD.encode(bytes)))
}

fn read(path: &Path) -> Option<(String, bool)> {
    let file = fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_FILE {
        return None;
    }
    let value = image(&storage::protect(&bytes, false).ok()?)?;
    let fresh = meta.modified().ok()?.elapsed().is_ok_and(|age| age < FRESH);
    Some((value, fresh))
}

fn trim(dir: &Path, max_bytes: u64, max_count: usize) -> std::io::Result<(u64, usize)> {
    let mut files = Vec::new();
    let mut total = 0;
    for entry in fs::read_dir(dir)?.flatten() {
        let name = entry.file_name();
        let Some(key) = name.to_str().and_then(|s| s.strip_suffix(".logo")) else {
            continue;
        };
        if key.len() != 24 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let meta = entry.metadata()?;
        if !meta.is_file() {
            continue;
        }
        total += meta.len();
        files.push((
            meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            entry.path(),
            meta.len(),
        ));
    }
    let mut count = files.len();
    if total > max_bytes || count > max_count {
        files.sort_unstable_by_key(|e| e.0);
        for (_, file, size) in files {
            if total <= max_bytes * 9 / 10 && count <= max_count * 9 / 10 {
                break;
            }
            if fs::remove_file(file).is_ok() {
                total -= size;
                count -= 1;
            }
        }
    }
    Ok((
        DISK_LIMIT.saturating_sub(total),
        ENTRY_LIMIT.saturating_sub(count),
    ))
}

impl Cache {
    fn write(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        let bytes = storage::protect(bytes, true).map_err(std::io::Error::other)?;
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let size = bytes.len() as u64;
        let mut budget = self.budget.lock().unwrap_or_else(|e| e.into_inner());
        if budget.0 < size || budget.1 == 0 {
            *budget = trim(dir, DISK_LIMIT - size, ENTRY_LIMIT - 1)?;
            if budget.0 < size || budget.1 == 0 {
                return Ok(());
            }
        }
        let tmp = path.with_extension(format!("{}.part", std::process::id()));
        let mut file = fs::File::create_new(&tmp)?;
        let result = file.write_all(&bytes);
        drop(file);
        if let Err(error) = result.and_then(|_| fs::rename(&tmp, path)) {
            let _ = fs::remove_file(tmp);
            return Err(error);
        }
        budget.0 -= size;
        budget.1 -= 1;
        Ok(())
    }

    pub fn get(
        &self,
        dir: &Path,
        source: &str,
        fetch: impl FnOnce() -> Result<Vec<u8>, String>,
    ) -> Result<String, String> {
        let key = vvu3_core::stable_id(source);
        let slot = {
            let mut entries = self.entries.lock().map_err(|_| "台标缓存不可用")?;
            if entries.len() >= 256 && !entries.contains_key(&key) {
                entries.retain(|_, v| Arc::strong_count(v) > 1);
            }
            entries.entry(key.clone()).or_default().clone()
        };
        // Coalesce concurrent requests for the same image without blocking other URLs.
        let mut cached = slot.lock().map_err(|_| "台标缓存不可用")?;
        if let Some(value) = cached.as_ref() {
            return Ok(value.clone());
        }
        let path: PathBuf = dir.join("logos").join(format!("{key}.logo"));
        let disk = read(&path);
        let value = match disk {
            Some((value, true)) => value,
            stale => match fetch().and_then(|bytes| {
                let value = image(&bytes).ok_or("台标须为 PNG/JPEG/GIF/WebP 图片")?;
                // A read-only or full disk must not prevent a valid image from displaying.
                let _ = self.write(&path, &bytes);
                Ok(value)
            }) {
                Ok(value) => value,
                Err(error) => stale.map(|(v, _)| v).ok_or(error)?,
            },
        };
        *cached = Some(value.clone());
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_replies_do_not_poison_cache_and_disk_is_optional() {
        let cache = Cache::default();
        let dir = std::env::current_exe().unwrap(); // not a writable directory
        let src = "https://example.invalid/logo.png";
        assert!(cache
            .get(&dir, src, || Ok(b"<html>error".to_vec()))
            .is_err());
        assert!(cache.get(&dir, src, || Err("offline".to_owned())).is_err());
        let first = cache.get(&dir, src, || Ok(b"GIF89a".to_vec())).unwrap();
        assert!(first.starts_with("data:image/gif;"));
        assert_eq!(
            first,
            cache.get(&dir, src, || panic!("memory miss")).unwrap()
        );
        assert!(cache
            .get(&dir, "https://example.invalid/other.png", || Err(
                "offline".into()
            ))
            .is_err());
        let mut too_large = vec![0; MAX_IMAGE + 1];
        too_large[..4].copy_from_slice(b"GIF8");
        assert!(image(&too_large).is_none());
    }

    #[test]
    fn eviction_only_touches_cache_files_and_prefers_recent_images() {
        let dir = std::env::temp_dir().join(format!("vvu3-logo-quota-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let file = |i: u32| dir.join(format!("{i:024x}.logo"));
        let other = dir.join("other.logo");
        fs::write(&other, b"keep").unwrap();
        for i in 0..3 {
            let mut f = fs::File::create_new(file(i)).unwrap();
            f.write_all(&[0; 10]).unwrap();
            f.set_modified(SystemTime::now() - Duration::from_secs(86400 * (3 - i as u64)))
                .unwrap();
        }
        trim(&dir, 25, 10).unwrap();
        assert!(!file(0).exists() && file(1).exists() && file(2).exists());
        assert_eq!(fs::read(&other).unwrap(), b"keep");
        for p in [file(1), file(2), other] {
            fs::remove_file(p).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }
}
