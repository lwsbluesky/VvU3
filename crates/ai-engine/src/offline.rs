use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
struct Cleanup(Vec<PathBuf>);
impl Drop for Cleanup {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = fs::remove_file(p);
        }
    }
}
pub fn configuration(auto: bool) -> Result<(PathBuf, String), String> {
    let model = std::env::var("VVU3_OFFLINE_MODEL").unwrap_or("tiny".into());
    if !["tiny", "tiny.en", "base", "base.en", "small", "sensevoice"].contains(&model.as_str()) {
        return Err("离线模型无效".into());
    }
    let dir = PathBuf::from(std::env::var("VVU3_MODELS_DIR").map_err(|_| "模型目录未配置")?);
    let model_path = if model == "sensevoice" {
        dir.join("model.int8.onnx")
    } else {
        dir.join(format!("ggml-{model}.bin"))
    };
    if !model_path.is_file() {
        return Err("离线模型尚未下载完成，请在设置中查看下载状态".into());
    }
    let selected = std::env::var("VVU3_ASR_LANGUAGE").unwrap_or_default();
    let language = if model.ends_with(".en") {
        if !selected.is_empty() && selected != "en" {
            return Err("英语专用模型不能识别当前语言，请改用多语模型".into());
        }
        "en"
    } else if auto || selected.is_empty() {
        "auto"
    } else {
        &selected
    };
    Ok((model_path, language.to_owned()))
}
pub fn transcribe(wave: &[u8], auto: bool) -> Result<(String, String), String> {
    let (model_path, language) = configuration(auto)?;
    if model_path.extension().is_some_and(|ext| ext == "onnx") {
        let pcm = crate::stream::samples(wave)?;
        return crate::sensevoice::SenseVoice::new(&model_path, &language)?.recognize(&pcm);
    }
    let cli = std::env::var("VVU3_WHISPER_CLI").map_err(|_| "离线识别程序未配置")?;
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base = std::env::temp_dir().join(format!("vvu3-whisper-{}-{unique}", std::process::id()));
    let input = base.with_extension("wav");
    let output = base.with_extension("json");
    let _cleanup = Cleanup(vec![input.clone(), output.clone()]);
    fs::write(&input, wave).map_err(|_| "无法保存离线音频片段")?;
    let mut cmd = Command::new(Path::new(&cli));
    cmd.args(["-m"])
        .arg(model_path)
        .args(["-f"])
        .arg(&input)
        .args([
            "-l", &language, "-t", "4", "-bo", "1", "-bs", "1", "-oj", "-np", "-nt", "-ng", "-of",
        ])
        .arg(&base)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd.spawn().map_err(|_| "离线识别程序启动失败")?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return Err("离线识别失败，请检查模型与电脑指令集支持".into());
                }
                break;
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("离线识别进程不可用".into());
            }
            _ => {}
        }
        if start.elapsed() > Duration::from_secs(90) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("离线识别超时，可切换较小模型".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let bytes = fs::read(output).map_err(|_| "离线识别没有返回结果")?;
    if bytes.len() > 1024 * 1024 {
        return Err("离线结果过长".into());
    }
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "离线结果格式无效")?;
    let text = value["transcription"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| s["text"].as_str())
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default();
    let lang = value["result"]["language"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    Ok((text.trim().chars().take(4000).collect(), lang))
}
