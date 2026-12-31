//! Offline SenseVoice via the pinned sherpa-onnx Windows x64 C API (2.0.4).
//! A worker owns one recognizer, while each utterance gets a fresh stream.
use crate::stream::{load, path_string};
use libloading::Library;
use sha2::{Digest, Sha256};
use std::{
    ffi::{c_char, c_void, CStr, CString},
    io::Read,
    path::Path,
};

type Handle = *const c_void;
// Fields not used by this model are zero-initialized. Offsets and size from
// SherpaOnnxOfflineRecognizerConfig in v2.0.4/sherpa-onnx/c-api/c-api.h (MSVC).
#[repr(C)]
struct Config {
    rate: i32,
    features: i32,
    other_models: [u64; 12],
    tokens: *const c_char,
    threads: i32,
    debug: i32,
    provider: *const c_char,
    model_type: *const c_char,
    other_options: [u64; 3],
    model: *const c_char,
    language: *const c_char,
    use_itn: i32,
    rest: [u32; 91],
    decoding: *const c_char,
    max_paths: i32,
    decoder_options: [u32; 21],
}
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<Config>() == 640);
    assert!(std::mem::offset_of!(Config, tokens) == 104);
    assert!(std::mem::offset_of!(Config, model) == 160);
    assert!(std::mem::offset_of!(Config, decoding) == 544);
};
// Read only the prefix of the library-owned result before destroying it.
#[repr(C)]
struct Recognition {
    text: *const c_char,
    timestamps: *const f32,
    count: i32,
    tokens: *const c_char,
    tokens_arr: *const *const c_char,
    json: *const c_char,
    lang: *const c_char,
}
pub struct SenseVoice {
    handle: Handle,
    destroy: unsafe extern "C" fn(Handle),
    create_stream: unsafe extern "C" fn(Handle) -> Handle,
    destroy_stream: unsafe extern "C" fn(Handle),
    accept: unsafe extern "C" fn(Handle, i32, *const f32, i32),
    decode: unsafe extern "C" fn(Handle, Handle),
    result: unsafe extern "C" fn(Handle) -> *const Recognition,
    release: unsafe extern "C" fn(*const Recognition),
    _api: Library,
    _ort: Library,
}
impl Drop for SenseVoice {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { (self.destroy)(self.handle) }
        }
    }
}
fn verify(path: &Path, expected: &str) -> Result<(), String> {
    let mut f =
        std::fs::File::open(path).map_err(|_| "SenseVoice 文件不完整，请重新下载模型或安装程序")?;
    let mut hash = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        let n = f.read(&mut buf).map_err(|_| "SenseVoice 文件读取失败")?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    if format!("{:x}", hash.finalize()) != expected {
        return Err("SenseVoice 文件版本不匹配或已损坏".into());
    }
    Ok(())
}
impl SenseVoice {
    pub fn new(model: &Path, language: &str) -> Result<Self, String> {
        if !matches!(language, "auto" | "zh" | "en" | "ja" | "ko" | "yue") {
            return Err(
                "SenseVoice 支持中、英、日、韩及粤语，其他语言请选 Whisper 多语模型".into(),
            );
        }
        if usize::BITS != 64 {
            return Err("SenseVoice 需要 Windows x64".into());
        }
        let dir = std::env::current_exe()
            .map_err(|_| "本机识别目录无效")?
            .with_file_name("sherpa");
        let dir = if dir.is_dir() {
            dir
        } else {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/sherpa")
        };
        let ort = dir.join("onnxruntime.dll");
        let api = dir.join("sherpa-onnx-c-api.dll");
        verify(
            &ort,
            "7f66f939a881baf4f46a2216496798edf4a1429878b646d12674aa62f27d8a25",
        )?;
        verify(
            &api,
            "ed3560d8abd22766f97c873c00e51701fa92be2a2b9a20646e21a8cde681fb6a",
        )?;
        let tokens = model.with_file_name("sensevoice.tokens");
        verify(&tokens, vvu3_core::SENSE_TOKENS_SHA)?;
        verify(model, vvu3_core::SENSE_MODEL_SHA)?;
        let model = path_string(model)?;
        let tokens = path_string(&tokens)?;
        let language = CString::new(language).map_err(|_| "原声语言无效")?;
        let ort = load(&ort)?;
        let api = load(&api)?;
        macro_rules! get {
            ($name:literal) => {
                *api.get(concat!("SherpaOnnx", $name, "\0").as_bytes())
                    .map_err(|_| "SenseVoice 运行库接口不完整")?
            };
        }
        unsafe {
            let mut cfg: Config = std::mem::zeroed();
            cfg.rate = 16000;
            cfg.features = 80;
            cfg.tokens = tokens.as_ptr();
            // Short live hops do not need a four-thread inference pool.
            cfg.threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(2)) as i32;
            cfg.provider = c"cpu".as_ptr();
            cfg.model_type = c"sense_voice".as_ptr();
            cfg.model = model.as_ptr();
            cfg.language = language.as_ptr();
            cfg.use_itn = 1;
            cfg.decoding = c"greedy_search".as_ptr();
            cfg.max_paths = 4;
            let create: unsafe extern "C" fn(*const Config) -> Handle =
                get!("CreateOfflineRecognizer");
            let mut recognizer = Self {
                handle: std::ptr::null(),
                destroy: get!("DestroyOfflineRecognizer"),
                create_stream: get!("CreateOfflineStream"),
                destroy_stream: get!("DestroyOfflineStream"),
                accept: get!("AcceptWaveformOffline"),
                decode: get!("DecodeOfflineStream"),
                result: get!("GetOfflineStreamResult"),
                release: get!("DestroyOfflineRecognizerResult"),
                _api: api,
                _ort: ort,
            };
            recognizer.handle = create(&cfg);
            if recognizer.handle.is_null() {
                return Err("SenseVoice 加载失败，请检查模型与运行库".into());
            }
            Ok(recognizer)
        }
    }
    pub fn recognize(&self, samples: &[f32]) -> Result<(String, String), String> {
        unsafe {
            let stream = (self.create_stream)(self.handle);
            if stream.is_null() {
                return Err("无法创建 SenseVoice 音频流".into());
            }
            (self.accept)(stream, 16000, samples.as_ptr(), samples.len() as i32);
            (self.decode)(self.handle, stream);
            let result = (self.result)(stream);
            let response = if let Some(r) = result.as_ref() {
                let copy = |p: *const c_char| {
                    if p.is_null() {
                        String::new()
                    } else {
                        CStr::from_ptr(p).to_string_lossy().into_owned()
                    }
                };
                let language = label(&copy(r.lang)).to_owned();
                // The event describes the sound bed, not speech absence. News
                // narration over a score is often labelled BGM by the model.
                let text = spoken_text(&copy(r.text));
                (self.release)(result);
                Ok((text, language))
            } else {
                Err("SenseVoice 未返回结果".into())
            };
            (self.destroy_stream)(stream);
            response
        }
    }
}
fn label(s: &str) -> &str {
    s.trim().trim_start_matches("<|").trim_end_matches("|>")
}
fn spoken_text(mut text: &str) -> String {
    while let Some((_, tail)) = text
        .trim_start()
        .strip_prefix("<|")
        .and_then(|s| s.split_once("|>"))
    {
        text = tail;
    }
    if text.chars().any(char::is_alphanumeric) {
        text.trim().to_owned()
    } else {
        String::new()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remove_only_control_tokens() {
        assert_eq!(spoken_text("<|zh|><|BGM|>今晚有雨。"), "今晚有雨。");
        assert_eq!(spoken_text("<|zh|><|BGM|>。"), "");
        assert_eq!(
            spoken_text("<|zh|><|NEUTRAL|><|Speech|><|withitn|> 今天降温。"),
            "今天降温。"
        );
        assert_eq!(spoken_text("2 < 3"), "2 < 3");
        assert_eq!(label("<|en|>"), "en");
    }
}
