use crate::{features::Settings, Shared};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, Weak,
    },
    time::Duration,
};
use tauri::State;
pub struct Entry {
    pub id: &'static str,
    pub size: u64,
    pub sha: &'static str,
}
struct FileSpec {
    name: String,
    url: String,
    size: u64,
    sha: &'static str,
}
impl Entry {
    fn files(&self) -> Vec<FileSpec> {
        if self.id == "sensevoice" {
            let base="https://huggingface.co/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main";
            vec![
                FileSpec {
                    name: "sensevoice.tokens".into(),
                    url: format!("{base}/tokens.txt"),
                    size: 315894,
                    sha: vvu3_core::SENSE_TOKENS_SHA,
                },
                FileSpec {
                    name: "model.int8.onnx".into(),
                    url: format!("{base}/model.int8.onnx"),
                    size: 239233841,
                    sha: self.sha,
                },
            ]
        } else {
            let name = format!("ggml-{}.bin", self.id);
            vec![FileSpec {
                url: format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/{name}"),
                name,
                size: self.size,
                sha: self.sha,
            }]
        }
    }
}
pub static CATALOG: &[Entry] = &[
    Entry {
        id: "sensevoice",
        size: 239233841 + 315894,
        sha: vvu3_core::SENSE_MODEL_SHA,
    },
    Entry {
        id: "tiny",
        size: 77691713,
        sha: "be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21",
    },
    Entry {
        id: "tiny.en",
        size: 77704715,
        sha: "921e4cf8686fdd993dcd081a5da5b6c365bfde1162e72b08d75ac75289920b1f",
    },
    Entry {
        id: "base",
        size: 147951465,
        sha: "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe",
    },
    Entry {
        id: "base.en",
        size: 147964211,
        sha: "a03779c86df3323075f5e796cb2ce5029f00ec8869eee3fdfb897afe36c6d002",
    },
    Entry {
        id: "small",
        size: 487601967,
        sha: "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b",
    },
];
pub fn catalog_entry(id: &str) -> Result<&'static Entry, String> {
    CATALOG
        .iter()
        .find(|e| e.id == id)
        .ok_or("模型不在支持列表中".into())
}
#[derive(Clone, Serialize, Default)]
pub struct Progress {
    pub received: u64,
    pub total: u64,
    pub status: String,
}
#[derive(Default)]
pub struct Downloads {
    pub progress: Mutex<BTreeMap<String, Progress>>,
    pub tokens: Mutex<BTreeMap<String, Arc<AtomicBool>>>,
    users: Mutex<BTreeMap<&'static str, Weak<()>>>,
}
// The check and pin share the deletion lock, including during worker startup.
pub fn acquire(state: &Shared, id: &str) -> Option<Arc<()>> {
    let entry = catalog_entry(id).ok()?;
    let mut users = state.downloads.users.lock().ok()?;
    if !ready(state, id) {
        return None;
    }
    let slot = users.entry(entry.id).or_default();
    let pin = slot.upgrade().unwrap_or_default();
    *slot = Arc::downgrade(&pin);
    Some(pin)
}
impl Entry {
    fn installed_files(&self) -> impl Iterator<Item = String> {
        // Weights first: if locked on Windows, leave the vocabulary and marker intact.
        self.files()
            .into_iter()
            .rev()
            .map(|spec| spec.name)
            .chain([format!("{}.part", self.id), format!("{}.ready", self.id)])
    }
    fn stored_bytes(&self, dir: &std::path::Path) -> u64 {
        self.installed_files()
            .filter_map(|name| fs::symlink_metadata(dir.join(name)).ok())
            .filter(|m| m.is_file())
            .map(|m| m.len())
            .sum()
    }
}
impl Downloads {
    fn delete(&self, dir: &std::path::Path, id: &str) -> Result<u64, String> {
        let entry = catalog_entry(id)?;
        let tokens = self.tokens.lock().map_err(|_| "下载状态不可用")?;
        if tokens.contains_key(id) {
            return Err("请先取消下载，等待下载结束后再删除".into());
        }
        let users = self.users.lock().map_err(|_| "模型状态不可用")?;
        if users.get(id).and_then(Weak::upgrade).is_some() {
            return Err("模型正在使用，请先关闭实时字幕或等待识别测试结束".into());
        }
        if let Ok(m) = fs::symlink_metadata(dir) {
            if !m.is_dir() {
                return Err("模型目录无效".into());
            }
            #[cfg(windows)]
            if std::os::windows::fs::MetadataExt::file_attributes(&m) & 0x400 != 0 {
                return Err("不能在链接目录中删除模型".into());
            }
        }
        let bytes = entry.stored_bytes(dir);
        self.progress
            .lock()
            .map_err(|_| "模型状态不可用")?
            .remove(id);
        for name in entry.installed_files() {
            match fs::remove_file(dir.join(name)) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(_) => return Err("模型文件未能全部删除，请检查文件占用或权限后重试".into()),
            }
        }
        Ok(bytes)
    }
}
#[tauri::command(async)]
pub fn delete_model(state: State<'_, Shared>, id: String) -> Result<u64, String> {
    if id == "sensevoice" {
        state.captions.set_preload(None);
    }
    let bytes = state
        .downloads
        .delete(&state.features.dir.join("models"), &id)?;
    state.captions.revision.fetch_add(1, Ordering::Release);
    Ok(bytes)
}
pub fn ready(state: &Shared, id: &str) -> bool {
    let Ok(e) = catalog_entry(id) else {
        return false;
    };
    let dir = state.features.dir.join("models");
    e.files()
        .iter()
        .all(|f| fs::metadata(dir.join(&f.name)).is_ok_and(|m| m.is_file() && m.len() == f.size))
        && fs::read_to_string(dir.join(format!("{id}.ready"))).is_ok_and(|s| s == e.sha)
}
fn start(state: Shared, id: String) -> Result<(), String> {
    let e = catalog_entry(&id)?;
    let token = Arc::new(AtomicBool::new(false));
    {
        let mut tokens = state
            .downloads
            .tokens
            .lock()
            .map_err(|_| "下载状态不可用")?;
        if tokens.contains_key(&id) || ready(&state, &id) {
            return Ok(());
        }
        tokens.insert(id.clone(), token.clone());
    }
    if let Ok(mut p) = state.downloads.progress.lock() {
        p.insert(
            id.clone(),
            Progress {
                total: e.size,
                status: "排队下载".into(),
                ..Default::default()
            },
        );
    }
    std::thread::spawn(move || {
        let dir = state.features.dir.join("models");
        let part = dir.join(format!("{id}.part"));
        let result = (|| -> Result<(), String> {
            fs::create_dir_all(&dir).map_err(|_| "模型目录不可写")?;
            let client = reqwest::blocking::Client::builder()
                .connect_timeout(Duration::from_secs(15))
                .timeout(Duration::from_secs(1800))
                .build()
                .map_err(|_| "下载初始化失败")?;
            let mut complete = 0;
            for spec in e.files() {
                let mut response = client
                    .get(&spec.url)
                    .send()
                    .map_err(|_| "模型下载连接失败，请重试")?;
                if !response.status().is_success() {
                    return Err(format!("模型下载返回 HTTP {}", response.status().as_u16()));
                }
                let mut file = fs::File::create(&part).map_err(|_| "无法创建下载文件")?;
                let mut hash = Sha256::new();
                let mut bytes = [0u8; 65536];
                let mut received = 0;
                loop {
                    if token.load(Ordering::SeqCst) {
                        return Err("下载已取消".into());
                    }
                    let n = response
                        .read(&mut bytes)
                        .map_err(|_| "模型下载中断，可重试")?;
                    if n == 0 {
                        break;
                    }
                    received += n as u64;
                    if received > spec.size {
                        return Err("模型下载大小异常".into());
                    }
                    file.write_all(&bytes[..n])
                        .map_err(|_| "模型写入失败，请检查磁盘空间")?;
                    hash.update(&bytes[..n]);
                    if let Ok(mut p) = state.downloads.progress.lock() {
                        p.insert(
                            id.clone(),
                            Progress {
                                received: complete + received,
                                total: e.size,
                                status: "正在下载".into(),
                            },
                        );
                    }
                }
                if received != spec.size || format!("{:x}", hash.finalize()) != spec.sha {
                    return Err("模型校验失败，请重新下载".into());
                }
                file.sync_all().map_err(|_| "模型保存失败")?;
                drop(file);
                if token.load(Ordering::SeqCst) {
                    return Err("下载已取消".into());
                }
                fs::rename(&part, dir.join(spec.name)).map_err(|_| "模型安装失败")?;
                complete += received;
            }
            fs::write(dir.join(format!("{id}.ready")), e.sha)
                .map_err(|_| "模型完成标记写入失败")?;
            state.captions.revision.fetch_add(1, Ordering::Release);
            Ok(())
        })();
        let _ = fs::remove_file(&part);
        if let Ok(mut p) = state.downloads.progress.lock() {
            p.entry(id.clone()).or_default().status = match result {
                Ok(()) => "已就绪".into(),
                Err(e) => e,
            };
        }
        if let Ok(mut t) = state.downloads.tokens.lock() {
            t.remove(&id);
        }
    });
    Ok(())
}
pub fn queue_selected(state: Shared, s: &Settings) {
    let mut ids = vec![s.offline_model.clone()];
    ids.extend(s.language_models.values().cloned());
    ids.sort();
    ids.dedup();
    for id in ids {
        let _ = start(state.clone(), id);
    }
}
#[tauri::command]
pub fn download_model(state: State<'_, Shared>, id: String) -> Result<(), String> {
    start(state.inner().clone(), id)
}
#[tauri::command]
pub fn cancel_download(state: State<'_, Shared>, id: String) -> Result<(), String> {
    if let Some(t) = state
        .downloads
        .tokens
        .lock()
        .map_err(|_| "下载不可用")?
        .get(&id)
    {
        t.store(true, Ordering::SeqCst);
    }
    Ok(())
}
#[tauri::command]
pub fn model_status(state: State<'_, Shared>) -> Result<serde_json::Value, String> {
    let dir = state.features.dir.join("models");
    let tokens = state
        .downloads
        .tokens
        .lock()
        .map_err(|_| "下载状态不可用")?;
    let progress = state
        .downloads
        .progress
        .lock()
        .map_err(|_| "模型状态不可用")?;
    let entries: Vec<_> = CATALOG
        .iter()
        .map(|e| {
            serde_json::json!({
                "id":e.id, "bytes":e.size, "ready":ready(&state,e.id),
                "downloading":tokens.contains_key(e.id), "storedBytes":e.stored_bytes(&dir),
                "progress":progress.get(e.id)
            })
        })
        .collect();
    Ok(serde_json::Value::Array(entries))
}
#[tauri::command]
pub async fn test_service(
    state: State<'_, Shared>,
    kind: String,
    mut settings: Settings,
) -> Result<String, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        {
            let old = state.features.settings.lock().map_err(|_| "设置不可用")?;
            settings.keep_saved_keys(&old);
        }
        settings.normalize_language();
        let operation = match kind.as_str() {
            "translation" => {
                // A translation probe must work before speech recognition is configured.
                settings.asr_mode = "offline".into();
                "translate_live"
            }
            "recognition" => {
                settings.check_recognition()?;
                if settings.asr_mode == "offline" {
                    "stream"
                } else {
                    "transcribe"
                }
            }
            _ => return Err("未知的服务测试类型".into()),
        };
        let _pin = if operation == "stream" {
            let id = settings
                .language_models
                .get(&settings.asr_language)
                .unwrap_or(&settings.offline_model);
            Some(acquire(&state, id).ok_or("请先下载所选离线模型")?)
        } else {
            None
        };
        let sample = state.runtime.join("test-greeting.wav");
        let sample = if sample.exists() {
            sample
        } else {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../runtime/test-greeting.wav")
        };
        if operation != "translate_live" && !sample.is_file() {
            return Err("测试语音文件缺失".into());
        }
        let mut worker =
            crate::ai::AiWorker::start(&state.runtime.join("vvu3-ai-engine.exe"), &settings)?;
        let result = worker.request(&vvu3_core::AiRequest {
            id: 1,
            session: Default::default(),
            operation: operation.into(),
            text: if operation == "translate_live" && settings.target_language == "en" {
                "你好，VVU3！"
            } else {
                "Hello, VVU3!"
            }
            .into(),
            audio_path: if operation != "translate_live" {
                Some(sample.to_string_lossy().into_owned())
            } else {
                None
            },
        })?;
        if !result.ok {
            return Err(result.error.unwrap_or("连接失败".into()));
        }
        let text = if operation == "stream" {
            let data: serde_json::Value =
                serde_json::from_str(&result.text).map_err(|_| "流式识别响应无效")?;
            data["original"].as_str().unwrap_or_default().to_owned()
        } else {
            result.text
        };
        if text.trim().is_empty() {
            return Err("服务已响应，但没有返回测试文字".into());
        }
        Ok(format!(
            "连接成功，服务返回：{}",
            text.chars().take(500).collect::<String>()
        ))
    })
    .await
    .map_err(|_| "连接测试失败")?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pinned_artifacts_match_download_totals() {
        for entry in CATALOG {
            let files = entry.files();
            assert_eq!(files.iter().map(|f| f.size).sum::<u64>(), entry.size);
            for f in files {
                assert_eq!(f.sha.len(), 64);
                assert!(!f.name.contains(['/', '\\']));
                assert!(f.url.starts_with("https://huggingface.co/"));
            }
        }
        assert_eq!(catalog_entry("sensevoice").unwrap().files().len(), 2);
    }

    #[test]
    fn removal_is_catalog_scoped_and_serialized_with_downloads_and_users() {
        let dir = std::env::temp_dir().join(format!(
            "vvu3-remove-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let d = Downloads::default();
        let e = catalog_entry("sensevoice").unwrap();
        for name in e.installed_files() {
            fs::write(dir.join(name), b"x").unwrap();
        }
        fs::write(dir.join("ggml-tiny.bin"), b"keep").unwrap();
        assert!(d.delete(&dir, "../tiny").is_err());
        d.tokens
            .lock()
            .unwrap()
            .insert(e.id.into(), Default::default());
        assert!(d.delete(&dir, e.id).is_err());
        d.tokens.lock().unwrap().clear();
        let pin = Arc::new(());
        d.users.lock().unwrap().insert(e.id, Arc::downgrade(&pin));
        assert!(d.delete(&dir, e.id).is_err());
        drop(pin);
        d.progress
            .lock()
            .unwrap()
            .insert(e.id.into(), Default::default());
        assert_eq!(d.delete(&dir, e.id).unwrap(), 4);
        assert!(d.progress.lock().unwrap().is_empty());
        assert!(e.installed_files().all(|name| !dir.join(name).exists()));
        assert_eq!(d.delete(&dir, e.id).unwrap(), 0);
        assert_eq!(fs::read(dir.join("ggml-tiny.bin")).unwrap(), b"keep");
        assert_eq!(d.delete(&dir, "tiny").unwrap(), 4);
        fs::remove_dir(dir).unwrap();
    }
}
