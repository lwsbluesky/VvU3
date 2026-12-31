//! Optional JSON Lines worker. It does not open a second media connection.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use std::io::{self, BufRead, Write};
use std::time::Duration;
use vvu3_core::{AiRequest, AiResponse};
mod audio;
mod offline;
mod sensevoice;
mod stream;
mod translation;
use translation::Target;

// Workers are persistent. Reuse the connection instead of repeating DNS/TLS
// setup for every subtitle. Credentials remain on the individual request.
fn client() -> Result<&'static reqwest::blocking::Client, String> {
    static CLIENT: std::sync::OnceLock<Result<reqwest::blocking::Client, String>> =
        std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(20))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| "AI 网络初始化失败".to_owned())
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn service_error(stage: &str, status: u16) -> String {
    let reason = match status {
        401 => "，请检查密钥",
        402 => "，请检查账户余额",
        403 => "，请检查服务权限",
        404 => "，请检查接口地址或模型名",
        429 => "，请求过于频繁，请稍后重试",
        503 => "，服务繁忙，请稍后重试",
        _ => "",
    };
    format!("{stage}服务返回 HTTP {status}{reason}")
}

fn translation_body(
    url: &reqwest::Url,
    model: &str,
    text: &str,
    target: Target,
) -> serde_json::Value {
    let mut body = serde_json::json!({
        "model": model,
        "messages": [
            {"role":"system", "content":target.prompt()},
            {"role":"user", "content":text}
        ]
    });
    // A subtitle has a short playback window. Keep vendor-specific options off gateways.
    if url.host_str() == Some("api.deepseek.com")
        && matches!(
            model,
            "deepseek-flash" | "deepseek-v4-flash" | "deepseek-v4-pro"
        )
    {
        body["thinking"] = serde_json::json!({"type": "disabled"});
        body["temperature"] = serde_json::json!(0.1);
        body["max_tokens"] = serde_json::json!((text.chars().count() * 3 + 32).clamp(128, 8192));
    }
    body
}

fn transcription(job: &AiRequest, auto: bool) -> Result<(String, String), String> {
    let path = job
        .audio_path
        .as_ref()
        .ok_or("缺少当前播放会话的音频片段")?;
    let path = std::path::Path::new(path);
    let bytes = if matches!(job.operation.as_str(), "recognize" | "recognize_probe") {
        audio::live_wave(path, vvu3_core::ONLINE_HOP_MS)?
    } else {
        audio::wave(path)?
    };
    let mode = std::env::var("VVU3_ASR_MODE").unwrap_or_default();
    if mode == "deepseek" {
        return Err("DeepSeek 只用于文字翻译".into());
    }
    if mode == "offline" {
        return offline::transcribe(&bytes, auto);
    }
    let endpoint = std::env::var("VVU3_ASR_ENDPOINT").map_err(|_| "请在设置中配置语音识别地址")?;
    let url = reqwest::Url::parse(&endpoint).map_err(|_| "语音识别地址格式错误")?;
    if url
        .host_str()
        .is_some_and(|h| h.trim_end_matches('.') == "api.deepseek.com")
    {
        return Err("DeepSeek 只用于文字翻译".into());
    }
    if url.scheme() != "https"
        && !(url.scheme() == "http"
            && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "::1")))
    {
        return Err("远端语音识别服务须使用 HTTPS".into());
    }
    let part = reqwest::blocking::multipart::Part::bytes(bytes)
        .file_name("audio.wav")
        .mime_str("audio/wav")
        .map_err(|_| "音频格式无效")?;
    let mut form = reqwest::blocking::multipart::Form::new().part("file", part);
    {
        form = form
            .text(
                "model",
                std::env::var("VVU3_ASR_MODEL").unwrap_or_else(|_| "whisper-1".into()),
            )
            .text(
                "response_format",
                if auto { "verbose_json" } else { "json" },
            );
        if let Ok(language) = std::env::var("VVU3_ASR_LANGUAGE") {
            if (!auto || job.operation == "recognize_probe") && !language.is_empty() {
                form = form.text("language", language);
            }
        }
    }
    let response = client()?
        .post(url)
        .bearer_auth(std::env::var("VVU3_ASR_KEY").unwrap_or_default())
        .multipart(form)
        .send()
        .map_err(|_| "语音识别请求失败或超时")?;
    if !response.status().is_success() {
        return Err(service_error("语音识别", response.status().as_u16()));
    }
    let mut bytes = Vec::new();
    use std::io::Read;
    response
        .take(262145)
        .read_to_end(&mut bytes)
        .map_err(|_| "读取语音识别响应失败")?;
    if bytes.len() > 262144 {
        return Err("语音识别响应超出限制".into());
    }
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "语音识别服务没有返回 JSON")?;
    let text = value["text"]
        .as_str()
        .ok_or("语音识别服务没有返回 text 字段")?;
    if text.len() > 16384 {
        return Err("识别文本过长".into());
    }
    Ok((
        text.trim().into(),
        match value["language"]
            .as_str()
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "english" => "en",
            "japanese" => "ja",
            "german" => "de",
            "chinese" => "zh",
            "french" => "fr",
            "spanish" => "es",
            "korean" => "ko",
            other => other,
        }
        .into(),
    ))
}

fn execute(job: &AiRequest, context: Option<&translation::Previous>) -> Result<String, String> {
    match job.operation.as_str() {
        "health" => Ok("AI 工作进程就绪；支持本地音频片段识别与文本翻译".into()),
        "transcribe" => transcription(job, false).map(|r| r.0),
        // Live ASR never waits for translation or makes a second ASR call.
        "recognize" | "recognize_probe" => {
            let (original, detected_language) =
                transcription(job, job.operation == "recognize_probe")?;
            Ok(
                serde_json::json!({"original":original,"detected_language":detected_language})
                    .to_string(),
            )
        }
        "caption" | "caption_probe" => {
            let (original, mut detected_language) = transcription(job, false)?;
            if job.operation == "caption_probe" {
                if let Ok((_, language)) = transcription(job, true) {
                    detected_language = language;
                }
            }
            let mut translation = String::new();
            let mut translation_error = String::new();
            if !original.is_empty()
                && std::env::var("VVU3_TRANSLATE_SUBTITLES").unwrap_or_else(|_| "true".into())
                    == "true"
            {
                match execute(
                    &AiRequest {
                        id: job.id,
                        session: job.session,
                        operation: "translate_live".into(),
                        text: original.clone(),
                        audio_path: None,
                    },
                    None,
                ) {
                    Ok(text) => translation = text,
                    Err(e) => translation_error = e,
                }
            }
            Ok(serde_json::json!({"original":original,"translation":translation,"translation_error":translation_error,"detected_language":detected_language}).to_string())
        }
        "translate" | "translate_live" => {
            if job.text.trim().is_empty() || job.text.len() > 16_384 {
                return Err("文本为空或超过 16 KiB".into());
            }
            let endpoint = std::env::var("VVU3_AI_ENDPOINT")
                .map_err(|_| "尚未配置 VVU3_AI_ENDPOINT（完整 chat/completions 地址）")?;
            let url = reqwest::Url::parse(&endpoint).map_err(|_| "AI 地址格式不正确")?;
            if url.scheme() != "https"
                && !(url.scheme() == "http"
                    && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "::1")))
            {
                return Err("远端 AI 服务须使用 HTTPS".into());
            }
            let model = std::env::var("VVU3_AI_MODEL").map_err(|_| "尚未配置 VVU3_AI_MODEL")?;
            let key = std::env::var("VVU3_AI_KEY").unwrap_or_default();
            let target = translation::target(job);
            let mut body = translation_body(&url, &model, &job.text, target);
            if let Some(previous) = context {
                previous.include(job, &mut body);
            }
            let mut response = client()?
                .post(url)
                .timeout(if job.operation == "translate_live" {
                    Duration::from_millis(4500)
                } else {
                    Duration::from_secs(15)
                })
                .bearer_auth(key)
                .json(&body)
                .send()
                .map_err(|_| "翻译请求失败或超时")?;
            if !response.status().is_success() {
                return Err(service_error("翻译", response.status().as_u16()));
            }
            let mut body = Vec::new();
            use std::io::Read;
            response
                .by_ref()
                .take(1_048_577)
                .read_to_end(&mut body)
                .map_err(|_| "读取 AI 响应失败")?;
            if body.len() > 1_048_576 {
                return Err("AI 响应超出限制".into());
            }
            let data: serde_json::Value =
                serde_json::from_slice(&body).map_err(|_| "AI 响应不是 JSON")?;
            if matches!(
                data["choices"][0]["finish_reason"].as_str(),
                Some("length" | "content_filter")
            ) {
                return Err("译文不完整，已保留原文".into());
            }
            let reply = data["choices"][0]["message"]["content"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or("AI 未返回译文")?;
            let checked = target.check(&job.text, reply)?;
            if job.operation == "translate_live"
                && vvu3_core::translation::isolated_that(&checked)
                && !matches!(
                    job.text.trim_matches(|c: char| !c.is_alphanumeric()),
                    "那" | "那个" | "那個"
                )
            {
                return Err("忽略孤立的翻译片段".into());
            }
            Ok(checked)
        }
        _ => Err("此操作尚未实现；不生成模拟识别结果".into()),
    }
}
fn main() {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut out = io::stdout().lock();
    let mut stream = None;
    let mut previous = None;
    loop {
        let mut line = String::new();
        // Read one bounded frame, never accept an unbounded producer.
        use std::io::Read;
        match input.by_ref().take(65_537).read_line(&mut line) {
            Ok(0) | Err(_) => break,
            _ => {}
        }
        if line.len() > 65_536 || !line.ends_with('\n') {
            break;
        }
        let Ok(job) = serde_json::from_str::<AiRequest>(&line) else {
            break;
        };
        let result = if matches!(
            job.operation.as_str(),
            "stream_init"
                | "stream_preview"
                | "stream"
                | "stream_probe"
                | "stream_now"
                | "stream_now_probe"
        ) {
            (|| -> Result<String, String> {
                if std::env::var("VVU3_ASR_MODE").as_deref() != Ok("offline") {
                    return Err("流式识别仅支持本机模型".into());
                }
                if job.operation == "stream_init" {
                    stream = Some(stream::Stream::new()?);
                    return Ok(String::new());
                }
                let path = job.audio_path.as_deref().ok_or("缺少本机音频片段")?;
                let preview = job.operation == "stream_preview";
                let duration = if preview {
                    vvu3_core::LOCAL_PREVIEW_MS
                } else {
                    vvu3_core::LOCAL_HOP_MS
                };
                let samples = audio::live_wave(std::path::Path::new(path), duration)?;
                if stream.is_none() {
                    stream = Some(stream::Stream::new()?);
                }
                if preview {
                    return stream.as_mut().unwrap().preview(&samples);
                }
                stream.as_mut().unwrap().recognize(
                    job.id,
                    &samples,
                    job.operation.ends_with("_probe"),
                    !job.operation.starts_with("stream_now"),
                )
            })()
        } else {
            execute(&job, previous.as_ref())
        };
        previous = result
            .as_ref()
            .ok()
            .and_then(|reply| translation::Previous::remember(&job, reply));
        let response = AiResponse {
            id: job.id,
            session: job.session,
            ok: result.is_ok(),
            text: result.as_ref().cloned().unwrap_or_default(),
            error: result.err(),
        };
        if serde_json::to_writer(&mut out, &response).is_err() {
            break;
        }
        if out.write_all(b"\n").and_then(|_| out.flush()).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{translation_body, Target};

    #[test]
    fn low_latency_option_is_limited_to_official_deepseek_models() {
        let official = reqwest::Url::parse("https://api.deepseek.com/chat/completions").unwrap();
        let other = reqwest::Url::parse("https://example.invalid/chat/completions").unwrap();
        assert_eq!(
            translation_body(&official, "deepseek-flash", "Hi", Target::Chinese)["thinking"]
                ["type"],
            "disabled"
        );
        let flash = translation_body(&official, "deepseek-flash", "Hi", Target::Chinese);
        assert_eq!(flash["max_tokens"], 128);
        assert_eq!(flash["temperature"], 0.1);
        assert!(
            translation_body(&other, "deepseek-flash", "Hi", Target::Chinese)
                .get("thinking")
                .is_none()
        );
        assert!(translation_body(&official, "custom", "Hi", Target::Chinese)
            .get("thinking")
            .is_none());
    }
}
