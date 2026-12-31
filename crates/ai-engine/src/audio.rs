//! Decode a bounded local cache excerpt. Never opens a channel URL or audio device.
use libloading::Library;
use std::{
    ffi::{c_char, c_int, c_void, CString},
    path::Path,
    time::{Duration, Instant},
};
type Handle = *mut c_void;
#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    userdata: u64,
    data: *mut c_void,
}
#[repr(C)]
struct EndFile {
    reason: c_int,
    error: c_int,
}
struct Context {
    handle: Handle,
    destroy: unsafe extern "C" fn(Handle),
}
impl Drop for Context {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.handle) }
    }
}
struct Cleanup(std::path::PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
pub fn wave(input: &Path) -> Result<Vec<u8>, String> {
    if !input.is_file() || input.metadata().map_err(|_| "音频片段不可用")?.len() > 32 * 1024 * 1024
    {
        return Err("音频片段不存在或超过 32 MiB".into());
    }
    let input = input.canonicalize().map_err(|_| "音频片段路径无效")?;
    let output = input.with_extension("asr.wav");
    let _cleanup = Cleanup(output.clone());
    let exe = std::env::current_exe().map_err(|_| "无法定位音频解码器")?;
    let sibling = exe.parent().unwrap().join("libmpv-2.dll");
    let library_path = if sibling.exists() {
        sibling
    } else {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/libmpv-2.dll")
    };
    unsafe {
        // This worker decodes a new clip every few seconds. Map libmpv once,
        // but keep the decoder and output file strictly scoped to each clip.
        static LIBRARY: std::sync::OnceLock<Result<Library, &'static str>> =
            std::sync::OnceLock::new();
        let library = LIBRARY
            .get_or_init(|| Library::new(library_path).map_err(|_| "无法加载本地音频解码库"))
            .as_ref()
            .map_err(|e| (*e).to_owned())?;
        let create: unsafe extern "C" fn() -> Handle = *library
            .get(b"mpv_create\0")
            .map_err(|_| "音频解码接口缺失")?;
        let options: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int = *library
            .get(b"mpv_set_option_string\0")
            .map_err(|_| "音频解码接口缺失")?;
        let initialize: unsafe extern "C" fn(Handle) -> c_int = *library
            .get(b"mpv_initialize\0")
            .map_err(|_| "音频解码接口缺失")?;
        let command: unsafe extern "C" fn(Handle, *const *const c_char) -> c_int = *library
            .get(b"mpv_command\0")
            .map_err(|_| "音频解码接口缺失")?;
        let wait: unsafe extern "C" fn(Handle, f64) -> *const Event = *library
            .get(b"mpv_wait_event\0")
            .map_err(|_| "音频解码接口缺失")?;
        let destroy: unsafe extern "C" fn(Handle) = *library
            .get(b"mpv_terminate_destroy\0")
            .map_err(|_| "音频解码接口缺失")?;
        let handle = create();
        if handle.is_null() {
            return Err("音频解码实例创建失败".into());
        }
        let context = Context { handle, destroy };
        for (key, value) in [
            ("config", "no".to_owned()),
            ("load-scripts", "no".into()),
            ("ytdl", "no".into()),
            ("terminal", "no".into()),
            ("video", "no".into()),
            ("sub", "no".into()),
            ("cache", "no".into()),
            ("ao", "pcm".into()),
            ("ao-pcm-file", output.to_string_lossy().into_owned()),
            ("audio-format", "s16".into()),
            ("audio-samplerate", "16000".into()),
            ("audio-channels", "mono".into()),
            ("untimed", "yes".into()),
            // A cached subtitle may precede the audio by minutes. Absolute --end=12
            // would discard all speech. Limit the actual decoded samples instead.
            ("sid", "no".into()),
            ("sub-auto", "no".into()),
            (
                "af",
                "lavfi=[aresample=16000,atrim=end_sample=192000,asetpts=N/SR/TB]".into(),
            ),
        ] {
            if options(
                context.handle,
                CString::new(key).unwrap().as_ptr(),
                CString::new(value).map_err(|_| "音频路径无效")?.as_ptr(),
            ) < 0
            {
                return Err(format!("音频解码选项不受支持：{key}"));
            }
        }
        if initialize(context.handle) < 0 {
            return Err("音频解码器初始化失败".into());
        }
        let args = [
            CString::new("loadfile").unwrap(),
            CString::new(input.to_string_lossy().as_bytes()).map_err(|_| "音频路径无效")?,
        ];
        let ptrs = [args[0].as_ptr(), args[1].as_ptr(), std::ptr::null()];
        if command(context.handle, ptrs.as_ptr()) < 0 {
            return Err("音频片段打开失败".into());
        }
        let start = Instant::now();
        let mut finished = false;
        while start.elapsed() < Duration::from_secs(12) {
            let event = wait(context.handle, 0.1);
            if !event.is_null() && (*event).id == 7 {
                if !(*event).data.is_null() {
                    let end = &*((*event).data as *const EndFile);
                    if end.reason == 4 {
                        return Err("音频片段无法解码或没有音轨".into());
                    }
                }
                finished = true;
                break;
            }
        }
        drop(context);
        if !finished {
            return Err("音频片段解码超时".into());
        }
    }
    if std::fs::metadata(&output).is_ok_and(|m| m.len() > 1024 * 1024) {
        return Err("音频片段超过限制".into());
    }
    let bytes = std::fs::read(output).map_err(|_| "没有生成音频，请检查当前线路是否包含音轨")?;
    if bytes.len() < 3200 || bytes.len() > 1024 * 1024 || !bytes.starts_with(b"RIFF") {
        return Err("音频片段为空或格式异常".into());
    }
    Ok(bytes)
}

// libmpv's PCM writer can include extra chunks and WAVE_FORMAT_EXTENSIBLE.
pub fn pcm_bytes(wave: &[u8]) -> Result<&[u8], String> {
    let mut rest = wave
        .get(12..)
        .filter(|_| &wave[8..12] == b"WAVE")
        .ok_or("无效的本机音频")?;
    let mut valid = false;
    while rest.len() >= 8 {
        let size = u32::from_le_bytes(rest[4..8].try_into().unwrap()) as usize;
        let data = rest.get(8..8 + size).ok_or("本机音频不完整")?;
        if &rest[..4] == b"fmt " && data.len() >= 16 {
            valid = (&data[..2] == b"\x01\0"
                || (&data[..2] == b"\xfe\xff" && data.get(24..26) == Some(&[1, 0])))
                && data[2..4] == [1, 0]
                && data[4..8] == 16_000u32.to_le_bytes()
                && data[14..16] == [16, 0];
        }
        if &rest[..4] == b"data" && valid && data.len() >= 3200 {
            return Ok(data);
        }
        rest = rest.get(8 + size + size % 2..).unwrap_or_default();
    }
    Err("没有可识别的 16 kHz 单声道音频".into())
}

// dump-cache can include preroll from a preceding video keyframe. Do not
// recognize (or upload) that speech twice. Standalone WAVs have no preroll.
pub fn live_wave(path: &Path, hop_ms: usize) -> Result<Vec<u8>, String> {
    let mut bytes = wave(path)?;
    if path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("mkv"))
    {
        trim_preroll(&mut bytes, hop_ms)?;
    }
    Ok(bytes)
}
fn trim_preroll(bytes: &mut Vec<u8>, hop_ms: usize) -> Result<(), String> {
    let pcm = pcm_bytes(bytes)?;
    let size = hop_ms * 32; // mono, signed 16 bit at 16000 Hz
    if pcm.len() > size {
        let start = pcm.as_ptr() as usize - bytes.as_ptr() as usize;
        let end = start + pcm.len();
        bytes.copy_within(end - size..end, start);
        bytes.truncate(start + size);
        bytes[start - 4..start].copy_from_slice(&(size as u32).to_le_bytes());
        let riff_size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&riff_size.to_le_bytes());
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn discard_only_earlier_audio_and_repair_wave_sizes() {
        let mut wav =
            b"RIFF....WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data"
                .to_vec();
        wav.extend_from_slice(&96000u32.to_le_bytes());
        wav.resize(32044, 1);
        wav.resize(96044, 2);
        trim_preroll(&mut wav, 2000).unwrap();
        assert_eq!(&wav[4..8], &64036u32.to_le_bytes());
        assert_eq!(pcm_bytes(&wav).unwrap(), vec![2; 64000]);
    }
}
