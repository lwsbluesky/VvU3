use base64::{engine::general_purpose::STANDARD, Engine};
use std::{
    fs,
    path::{Path, PathBuf},
};
use vvu3_core::Catalog;
pub fn data_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|_| "找不到程序目录")?;
    let parent = exe.parent().ok_or("找不到程序目录")?;
    let path = if parent.join("portable.flag").exists() {
        parent.join("data")
    } else {
        PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("找不到用户数据目录")?).join("VvU3-V2")
    };
    fs::create_dir_all(&path).map_err(|_| "数据目录不可写，请将便携版移动到可写目录")?;
    Ok(path)
}
#[cfg(windows)]
pub(super) fn protect(bytes: &[u8], encrypt: bool) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let success = unsafe {
        if encrypt {
            CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if success == 0 {
        return Err("Windows 数据保护失败；加密配置须由原 Windows 用户导入".into());
    }
    let result =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe {
        LocalFree(output.pbData.cast());
    }
    Ok(result)
}
#[cfg(not(windows))]
pub(super) fn protect(_bytes: &[u8], _encrypt: bool) -> Result<Vec<u8>, String> {
    Err("此存储适配器当前仅支持 Windows".into())
}
// Decode straight into the final type. Building a serde_json::Value tree first
// duplicates every string, route and programme on the startup path.
fn decode_as<T: serde::de::DeserializeOwned>(data: &[u8]) -> Result<T, String> {
    #[derive(serde::Deserialize)]
    struct Envelope<'a> {
        #[serde(borrow)]
        protected: Option<std::borrow::Cow<'a, str>>,
    }
    let envelope: Envelope = serde_json::from_slice(data).map_err(|_| "配置文件不是有效 JSON")?;
    let decrypted;
    let payload = if let Some(text) = envelope.protected {
        let bytes = STANDARD
            .decode(text.as_bytes())
            .map_err(|_| "加密配置格式损坏")?;
        decrypted = protect(&bytes, false)?;
        decrypted.as_slice()
    } else {
        data
    };
    serde_json::from_slice(payload).map_err(|_| "配置格式无效，请恢复备份".into())
}
pub fn decode(data: &[u8]) -> Result<serde_json::Value, String> {
    decode_as(data)
}
pub fn load(dir: &Path) -> Result<Catalog, String> {
    let path = dir.join("catalog.json");
    if !path.exists() {
        return Ok(Catalog {
            schema: 2,
            ..Default::default()
        });
    }
    let bytes = fs::read(&path).map_err(|_| "读取频道配置失败")?;
    let mut catalog: Catalog = decode_as(&bytes)?;
    if catalog.schema != 2 {
        return Err("频道配置版本不兼容".into());
    }
    // A channel change is tiny compared to a complete playlist. Only apply a
    // cursor written for this catalog, never an older one from another source.
    if let Ok(Some(cursor)) = load_value::<Option<Selection>>(dir, "selection.json") {
        if fs::metadata(path).and_then(|meta| meta.modified()).ok() == Some(cursor.catalog_time)
            && catalog.channels.iter().any(|c| c.id == cursor.id)
        {
            catalog.current = Some(cursor.id);
        }
    }
    Ok(catalog)
}
#[derive(serde::Serialize, serde::Deserialize)]
struct Selection {
    catalog_time: std::time::SystemTime,
    id: String,
}
pub fn save_selection(dir: &Path, id: &str) -> Result<(), String> {
    let catalog_time = fs::metadata(dir.join("catalog.json"))
        .and_then(|meta| meta.modified())
        .map_err(|_| "读取频道配置失败")?;
    save_value(
        dir,
        "selection.json",
        &Selection {
            catalog_time,
            id: id.into(),
        },
    )
}
pub fn save(dir: &Path, catalog: &Catalog) -> Result<(), String> {
    save_value(dir, "catalog.json", catalog)?;
    // Full writes already include current. Invalidate the override even on
    // removable drives where multiple writes can share one timestamp.
    let _ = fs::remove_file(dir.join("selection.json"));
    Ok(())
}
pub fn load_value<T: serde::de::DeserializeOwned + Default>(
    dir: &Path,
    name: &str,
) -> Result<T, String> {
    let path = dir.join(name);
    if !path.exists() {
        return Ok(T::default());
    }
    let bytes = fs::read(path).map_err(|_| "读取设置失败")?;
    decode_as(&bytes)
}
pub fn save_value<T: serde::Serialize>(dir: &Path, name: &str, value: &T) -> Result<(), String> {
    let bytes = serde_json::to_vec(value).map_err(|_| "配置序列化失败")?;
    let payload = serde_json::to_vec(
        &serde_json::json!({"protected":STANDARD.encode(protect(&bytes,true)?)}),
    )
    .map_err(|_| "配置序列化失败")?;
    let path = dir.join(name);
    let pending = dir.join(format!("{name}.pending"));
    {
        use std::io::Write;
        let mut file = fs::File::create(&pending).map_err(|_| "配置目录不可写")?;
        file.write_all(&payload)
            .and_then(|_| file.sync_all())
            .map_err(|_| "写入配置失败")?;
    }
    if path.exists() {
        fs::copy(&path, dir.join(format!("{name}.bak"))).map_err(|_| "备份配置失败，已取消保存")?;
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
        }
        let from: Vec<u16> = pending.as_os_str().encode_wide().chain(Some(0)).collect();
        let to: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 1 | 8) } == 0 {
            return Err("替换配置失败，原文件和备份仍保留".into());
        }
    }
    #[cfg(not(windows))]
    fs::rename(pending, path).map_err(|_| "替换配置失败")?;
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let base = std::env::temp_dir();
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = base.join(format!(
                "vvu3-v2-storage-test-{}-{stamp}",
                std::process::id()
            ));
            assert!(path.starts_with(&base));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let base = std::env::temp_dir();
            assert!(self.0.starts_with(base));
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn encrypted_roundtrip_and_previous_version_backup() {
        let fixture = Fixture::new();
        let mut cat = Catalog {
            schema: 2,
            ..Default::default()
        };
        cat.replace(
            vvu3_core::parse_playlist("Private,https://test.invalid/secret-token-123", "", "test")
                .unwrap(),
        );
        save(&fixture.0, &cat).unwrap();
        let first = fs::read(fixture.0.join("catalog.json")).unwrap();
        assert!(!String::from_utf8_lossy(&first).contains("secret-token-123"));
        assert_eq!(
            load(&fixture.0).unwrap().channels[0].routes[0].url,
            "https://test.invalid/secret-token-123"
        );
        cat.channels[0].favorite = true;
        save(&fixture.0, &cat).unwrap();
        assert!(load(&fixture.0).unwrap().channels[0].favorite);
        assert_eq!(fs::read(fixture.0.join("catalog.json.bak")).unwrap(), first);
    }
    #[test]
    fn tuning_does_not_rewrite_catalog_or_restore_a_previous_sources_selection() {
        let fixture = Fixture::new();
        let mut cat = Catalog::default();
        cat.replace(vvu3_core::parse_playlist("Local,http://localhost/media", "", "test").unwrap());
        save(&fixture.0, &cat).unwrap();
        let original = fs::read(fixture.0.join("catalog.json")).unwrap();
        let id = &cat.channels[0].id;
        save_selection(&fixture.0, id).unwrap();
        assert_eq!(fs::read(fixture.0.join("catalog.json")).unwrap(), original);
        assert_eq!(load(&fixture.0).unwrap().current.as_ref(), Some(id));
        save(&fixture.0, &cat).unwrap();
        assert!(load(&fixture.0).unwrap().current.is_none());
        save_selection(&fixture.0, "not-in-catalog").unwrap();
        assert!(load(&fixture.0).unwrap().current.is_none());
        fs::write(fixture.0.join("selection.json"), b"incomplete").unwrap();
        assert_eq!(load(&fixture.0).unwrap().channels.len(), 1);
    }
    #[test]
    fn corrupt_configuration_is_not_silently_replaced() {
        let fixture = Fixture::new();
        let path = fixture.0.join("catalog.json");
        fs::write(&path, b"broken fixture").unwrap();
        assert!(load(&fixture.0).is_err());
        assert_eq!(fs::read(path).unwrap(), b"broken fixture");
    }
}
