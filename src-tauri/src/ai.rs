use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{mpsc, Arc},
};
use vvu3_core::{AiRequest, AiResponse};
impl crate::features::Settings {
    pub fn normalize_language(&mut self) {
        let input = self.asr_language.trim().to_lowercase();
        self.asr_language = match input.split(['-', '_']).next().unwrap_or("") {
            "auto" | "自动" | "自动识别" => "",
            "eng" | "english" | "英语" | "英文" => "en",
            "chi" | "zho" | "chinese" | "中文" | "普通话" => "zh",
            other => other,
        }
        .to_owned();
    }
    // Legacy DeepSeek speech mode must never repurpose a translation key for audio.
    pub fn migrate_speech(&mut self) {
        self.normalize_language();
        if self.asr_mode == "deepseek"
            || (self.asr_mode == "online" && self.asr_endpoint.trim().is_empty())
        {
            self.asr_mode = "offline".into();
        }
    }
    // Never associate a saved key with a new endpoint or provider.
    pub fn keep_saved_keys(&mut self, old: &Self) {
        if self.asr_key.is_empty() && self.asr_endpoint == old.asr_endpoint {
            self.asr_key = old.asr_key.clone();
        }
        if self.ai_key.is_empty()
            && self.ai_provider == old.ai_provider
            && self.ai_endpoint == old.ai_endpoint
        {
            self.ai_key = old.ai_key.clone();
        }
    }

    pub fn recognition_service(&self) -> Result<(&str, &str), String> {
        match self.asr_mode.as_str() {
            "offline" => Ok(("", "")),
            "online" => {
                if reqwest::Url::parse(&self.asr_endpoint)
                    .ok()
                    .is_some_and(|u| {
                        u.host_str()
                            .is_some_and(|h| h.trim_end_matches('.') == "api.deepseek.com")
                    })
                {
                    return Err("DeepSeek 只用于文字翻译，请选择本机识别或其他语音识别服务".into());
                }
                Ok((&self.asr_endpoint, &self.asr_key))
            }
            _ => Err("不支持的语音识别方式".into()),
        }
    }

    pub fn check_recognition(&self) -> Result<(), String> {
        let (endpoint, _) = self.recognition_service()?;
        if self.asr_mode == "offline"
            && self
                .language_models
                .get(&self.asr_language)
                .unwrap_or(&self.offline_model)
                == "sensevoice"
            && !matches!(
                self.asr_language.as_str(),
                "" | "zh" | "en" | "ja" | "ko" | "yue"
            )
        {
            return Err(
                "SenseVoice 仅支持中、英、日、韩及粤语；此语言请选 Whisper 多语模型".into(),
            );
        }
        if self.asr_mode == "online"
            && (endpoint.trim().is_empty() || self.asr_model.trim().is_empty())
        {
            return Err(
                "尚未配置语音识别。请在设置中选择离线 Whisper，或填写 Whisper 识别地址和模型。"
                    .into(),
            );
        }
        crate::features::validate_endpoint(endpoint)
    }
}

pub struct AiWorker {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    #[cfg(windows)]
    _job: Arc<Job>,
}
#[cfg(windows)]
struct Job(windows_sys::Win32::Foundation::HANDLE);
#[cfg(windows)]
unsafe impl Send for Job {}
#[cfg(windows)]
unsafe impl Sync for Job {}
#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}
#[cfg(windows)]
impl Job {
    fn attach(child: &Child) -> Result<Self, String> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::*;
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return Err("无法创建 AI 进程清理任务".into());
            }
            let job = Self(handle);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&limits) as u32,
            ) == 0
                || AssignProcessToJobObject(handle, child.as_raw_handle().cast()) == 0
            {
                return Err("无法设置 AI 进程退出清理".into());
            }
            Ok(job)
        }
    }
}
impl AiWorker {
    pub fn start(path: &Path, settings: &crate::features::Settings) -> Result<Self, String> {
        let mut effective = settings.clone();
        if let Some(model) = effective.language_models.get(&effective.asr_language) {
            effective.offline_model = model.clone();
        }
        let settings = &effective;
        let (asr_endpoint, asr_key) = settings.recognition_service()?;
        let mut command = Command::new(path);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (key, value) in [
            ("VVU3_ASR_ENDPOINT", asr_endpoint),
            ("VVU3_ASR_MODE", settings.asr_mode.as_str()),
            ("VVU3_OFFLINE_MODEL", settings.offline_model.as_str()),
            ("VVU3_ASR_MODEL", settings.asr_model.as_str()),
            ("VVU3_ASR_KEY", asr_key),
            ("VVU3_ASR_LANGUAGE", settings.asr_language.as_str()),
            ("VVU3_AI_ENDPOINT", settings.ai_endpoint.as_str()),
            ("VVU3_AI_MODEL", settings.ai_model.as_str()),
            ("VVU3_SUBTITLE_TARGET", settings.target_language.as_str()),
            ("VVU3_AI_KEY", settings.ai_key.as_str()),
            (
                "VVU3_TRANSLATE_SUBTITLES",
                if settings.translate_subtitles {
                    "true"
                } else {
                    "false"
                },
            ),
        ] {
            command.env(key, value);
        }
        let dir = crate::storage::data_dir()?;
        command.env("VVU3_MODELS_DIR", dir.join("models"));
        let runtime = if path.parent().unwrap().join("whisper/whisper.dll").exists() {
            path.parent().unwrap().join("whisper")
        } else {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../runtime/whisper")
        };
        command.env("VVU3_WHISPER_CLI", runtime.join("whisper-cli.exe"));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command
            .spawn()
            .map_err(|_| "AI 引擎启动失败，请检查 vvu3-ai-engine.exe")?;
        #[cfg(windows)]
        let job = match Job::attach(&child) {
            Ok(job) => job,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        let input = child.stdin.take().ok_or("AI 输入通道不可用")?;
        let output = BufReader::new(child.stdout.take().ok_or("AI 输出通道不可用")?);
        Ok(Self {
            child,
            input,
            output,
            #[cfg(windows)]
            _job: Arc::new(job),
        })
    }
    pub fn request(&mut self, request: &AiRequest) -> Result<AiResponse, String> {
        serde_json::to_writer(&mut self.input, request).map_err(|_| "AI 请求写入失败")?;
        self.input
            .write_all(b"\n")
            .and_then(|_| self.input.flush())
            .map_err(|_| "AI 通信中断")?;
        let mut line = String::new();
        use std::io::Read;
        self.output
            .by_ref()
            .take(1_100_000)
            .read_line(&mut line)
            .map_err(|_| "AI 响应读取失败")?;
        let response: AiResponse = serde_json::from_str(&line).map_err(|_| "AI 响应格式无效")?;
        if request.id != response.id || !request.session.accepts(response.session) {
            return Err("AI 响应上下文已过期".into());
        }
        Ok(response)
    }
}
impl Drop for AiWorker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// Live caption lanes have their own process, never the manual translator's mutex.
// The owner polls replies. Closing the job interrupts even a blocked pipe read or
// a hung decoder and its descendants without joining them on the playback thread.
pub struct LiveWorker {
    input: mpsc::SyncSender<AiRequest>,
    output: mpsc::Receiver<Result<AiResponse, String>>,
    #[cfg(windows)]
    job: Arc<Job>,
}
impl LiveWorker {
    pub fn start(path: &Path, settings: &crate::features::Settings) -> Result<Self, String> {
        let mut worker = AiWorker::start(path, settings)?;
        #[cfg(windows)]
        let job = worker._job.clone();
        let preheat = settings.asr_mode == "offline"
            && settings.offline_model == "sensevoice"
            && !settings.translate_subtitles;
        let (input, requests) = mpsc::sync_channel(1);
        let (results, output) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("caption-io".into())
            .spawn(move || {
                if preheat {
                    // This is a private initialization reply, not a cue. Failure
                    // is retried/reported through the first normal stream request.
                    let _ = worker.request(&AiRequest {
                        id: 0,
                        session: Default::default(),
                        operation: "stream_init".into(),
                        audio_path: None,
                        text: String::new(),
                    });
                }
                while let Ok(request) = requests.recv() {
                    let result = worker.request(&request);
                    let fatal = result.is_err();
                    if results.send(result).is_err() || fatal {
                        break;
                    }
                }
            })
            .map_err(|_| "无法启动字幕通信线程")?;
        Ok(Self {
            input,
            output,
            #[cfg(windows)]
            job,
        })
    }
    pub fn submit(&self, request: AiRequest) -> Result<(), String> {
        self.input
            .try_send(request)
            .map_err(|_| "字幕引擎通信中断".into())
    }
    pub fn poll(&self) -> Result<Option<AiResponse>, String> {
        match self.output.try_recv() {
            Ok(result) => result.map(Some),
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(_) => Err("字幕引擎已退出".into()),
        }
    }
}
impl Drop for LiveWorker {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.job.0, 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::features::Settings;

    #[test]
    fn normalize_audio_language_before_model_lookup() {
        for (raw, code) in [
            (" en-US ", "en"),
            ("英语", "en"),
            ("zh_CN", "zh"),
            ("中文", "zh"),
            ("auto", ""),
            ("JA", "ja"),
        ] {
            let mut settings = Settings {
                asr_language: raw.into(),
                ..Default::default()
            };
            settings.normalize_language();
            assert_eq!(settings.asr_language, code);
        }
    }
    fn deepseek() -> Settings {
        Settings {
            ai_provider: "deepseek".into(),
            ai_endpoint: "https://api.deepseek.com/chat/completions".into(),
            ai_key: "fixture-translation".into(),
            asr_mode: "online".into(),
            asr_endpoint: String::new(),
            asr_key: String::new(),
            ..Default::default()
        }
    }

    #[test]
    fn translation_alone_does_not_authorize_audio_uploads() {
        let mut s = deepseek();
        assert!(s.check_recognition().unwrap_err().contains("离线 Whisper"));
        assert_eq!(s.recognition_service().unwrap(), ("", ""));
        s.asr_endpoint = "https://voice.invalid/transcribe".into();
        s.asr_key = "fixture-voice".into();
        assert_eq!(s.recognition_service().unwrap().1, "fixture-voice");
        s.asr_endpoint = "https://api.deepseek.com/v1/tools/asr".into();
        assert!(s.recognition_service().is_err());
        s.asr_mode = "deepseek".into();
        assert!(s.recognition_service().is_err());
        s.migrate_speech();
        assert_eq!(s.recognition_service().unwrap(), ("", ""));
        assert_eq!(s.ai_key, "fixture-translation");
    }
    #[test]
    fn migration_keeps_translation_keys_separate_and_preserves_custom_asr() {
        let old = deepseek();
        let mut s = old.clone();
        s.ai_key.clear();
        s.migrate_speech();
        assert_eq!(s.asr_mode, "offline");
        s.keep_saved_keys(&old);
        assert_eq!(s.ai_key, old.ai_key);
        assert!(s.asr_key.is_empty());
        s.ai_endpoint = "https://gateway.invalid/chat/completions".into();
        s.ai_key.clear();
        s.keep_saved_keys(&old);
        assert!(s.ai_key.is_empty());
        s.asr_endpoint = "https://voice.invalid/transcribe".into();
        s.asr_mode = "online".into();
        s.migrate_speech();
        assert_eq!(s.asr_mode, "online");
    }
}
