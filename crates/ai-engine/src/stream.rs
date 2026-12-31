//! Persistent CPU recognizers with shared, bounded live speech segmentation.
//! The live worker owns exactly one context; no microphone, socket or per-window CLI.
use libloading::Library;
use sha2::{Digest, Sha256};
use std::{
    ffi::{c_char, c_void, CStr, CString},
    path::{Path, PathBuf},
};

// C layout of the two by-value parameters in b5907/include/whisper.h. Opaque
// callback, grammar and VAD fields retain the DLL's defaults. Never pass these
// to another build: check the exact packaged binary before loading it.
#[repr(C)]
struct ContextParams {
    gpu: bool,
    flash: bool,
    device: i32,
    dtw: bool,
    preset: i32,
    top: i32,
    heads: usize,
    data: *const c_void,
    memory: usize,
}
#[repr(C)]
struct Params {
    strategy: i32,
    threads: i32,
    text_ctx: i32,
    offset: i32,
    duration: i32,
    translate: bool,
    no_context: bool,
    no_timestamps: bool,
    single_segment: bool,
    print_special: bool,
    print_progress: bool,
    print_realtime: bool,
    print_timestamps: bool,
    token_timestamps: bool,
    threshold: f32,
    threshold_sum: f32,
    max_len: i32,
    split_on_word: bool,
    max_tokens: i32,
    debug: bool,
    audio_ctx: i32,
    diarize: bool,
    suppress_regex: *const c_char,
    initial_prompt: *const c_char,
    carry_prompt: bool,
    prompt_tokens: *const i32,
    prompt_count: i32,
    language: *const c_char,
    detect_only: bool,
    suppress_blank: bool,
    suppress_noise: bool,
    temperature: f32,
    max_initial: f32,
    length_penalty: f32,
    temperature_inc: f32,
    entropy: f32,
    logprob: f32,
    no_speech: f32,
    best_of: i32,
    beam_size: i32,
    patience: f32,
    callbacks: [*mut c_void; 10],
    grammar: *const c_void,
    rules: usize,
    first: usize,
    penalty: f32,
    vad: bool,
    vad_model: *const c_char,
    vad_params: [u32; 6],
}
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<ContextParams>() == 48);
    assert!(std::mem::size_of::<Params>() == 304);
    assert!(std::mem::offset_of!(Params, language) == 104);
    assert!(std::mem::offset_of!(Params, best_of) == 144);
};
type Context = *mut c_void;
struct Whisper {
    ctx: Context,
    free: unsafe extern "C" fn(Context),
    defaults: unsafe extern "C" fn(i32) -> Params,
    run: unsafe extern "C" fn(Context, Params, *const f32, i32) -> i32,
    count: unsafe extern "C" fn(Context) -> i32,
    segment: unsafe extern "C" fn(Context, i32) -> *const c_char,
    silence: unsafe extern "C" fn(Context, i32) -> f32,
    detect: unsafe extern "C" fn(Context, i32, i32, *mut f32) -> i32,
    lang_id: unsafe extern "C" fn(Context) -> i32,
    lang_name: unsafe extern "C" fn(i32) -> *const c_char,
    language: CString,
    hint: LanguageHint,
    _dll: Library,
    _ggml: Library,
}
impl Drop for Whisper {
    fn drop(&mut self) {
        if !self.ctx.is_null() {
            unsafe { (self.free)(self.ctx) }
        }
    }
}
pub(crate) fn load(path: &Path) -> Result<Library, String> {
    #[cfg(windows)]
    unsafe {
        use libloading::os::windows::{
            Library as WinLib, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
        };
        WinLib::load_with_flags(
            path,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
        .map(Into::into)
        .map_err(|_| "无法加载本机流式识别库，请检查运行库目录".into())
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err("本机流式识别需要 Windows x64".into())
    }
}
pub(crate) fn path_string(p: &Path) -> Result<CString, String> {
    CString::new(p.to_string_lossy().as_bytes()).map_err(|_| "识别路径无效".into())
}
impl Whisper {
    fn new(model: &Path, language: String) -> Result<Self, String> {
        let language = CString::new(language).map_err(|_| "音频语言无效")?;
        let cli = PathBuf::from(std::env::var_os("VVU3_WHISPER_CLI").ok_or("本机识别目录未配置")?);
        let dir = cli.parent().ok_or("本机识别目录无效")?;
        let path = dir.join("whisper.dll");
        let digest = Sha256::digest(std::fs::read(&path).map_err(|_| "本机流式识别库缺失")?);
        if format!("{digest:x}")
            != "9b97c86cc0980bf630c673916b2ab7a3f8f591bc8ed59361210d21d111b61e79"
            || usize::BITS != 64
        {
            return Err("本机流式识别库版本不匹配，请使用随程序提供的版本".into());
        }
        let ggml = load(&dir.join("ggml.dll"))?;
        let dll = load(&path)?;
        macro_rules! symbol {
            ($lib:ident,$name:literal) => {
                *$lib
                    .get(concat!($name, "\0").as_bytes())
                    .map_err(|_| "本机流式识别接口不完整")?
            };
        }
        unsafe {
            let backends: unsafe extern "C" fn(*const c_char) =
                symbol!(ggml, "ggml_backend_load_all_from_path");
            let defaults: unsafe extern "C" fn() -> ContextParams =
                symbol!(dll, "whisper_context_default_params");
            let init: unsafe extern "C" fn(*const c_char, ContextParams) -> Context =
                symbol!(dll, "whisper_init_from_file_with_params");
            let mut instance = Self {
                ctx: std::ptr::null_mut(),
                free: symbol!(dll, "whisper_free"),
                defaults: symbol!(dll, "whisper_full_default_params"),
                run: symbol!(dll, "whisper_full"),
                count: symbol!(dll, "whisper_full_n_segments"),
                segment: symbol!(dll, "whisper_full_get_segment_text"),
                silence: symbol!(dll, "whisper_full_get_segment_no_speech_prob"),
                detect: symbol!(dll, "whisper_lang_auto_detect"),
                lang_id: symbol!(dll, "whisper_full_lang_id"),
                lang_name: symbol!(dll, "whisper_lang_str"),
                language,
                hint: LanguageHint::default(),
                _dll: dll,
                _ggml: ggml,
            };
            backends(path_string(dir)?.as_ptr());
            let mut params = defaults();
            params.gpu = false;
            instance.ctx = init(path_string(model)?.as_ptr(), params);
            if instance.ctx.is_null() {
                return Err("本机流式模型加载失败，请检查模型和 CPU 支持".into());
            }
            Ok(instance)
        }
    }
    fn decode(&mut self, window: &[f32], probe: bool) -> Result<(String, String), String> {
        let auto = self.language.as_bytes() == b"auto";
        let language_hint = if auto { self.hint.current() } else { None };
        let selected = language_hint.unwrap_or(&self.language);
        let mut text = String::new();
        let mut language = String::new();
        unsafe {
            for frames in [encoder_frames(window.len()), 0] {
                let mut p = (self.defaults)(0); // greedy
                p.threads = 4;
                // Encoder frames are 20 ms. Short live excerpts do not need the
                // default 30 s of padding. Leave headroom and align for ggml.
                p.audio_ctx = frames;
                p.max_tokens = (window.len().div_ceil(16000) * 16 + 8) as i32;
                p.best_of = 1;
                p.temperature_inc = 0.0;
                p.no_context = true;
                p.no_timestamps = true;
                p.single_segment = true;
                p.print_progress = false;
                p.print_realtime = false;
                p.print_timestamps = false;
                p.suppress_noise = true;
                // A mismatch probe may suggest a language but never changes the
                // transcript when the user has deliberately pinned a language.
                p.language = selected.as_ptr();
                if selected.to_bytes() == b"zh" {
                    p.initial_prompt = c"以下是简体中文。".as_ptr();
                }
                if (self.run)(self.ctx, p, window.as_ptr(), window.len() as i32) != 0 {
                    return Err("本机流式识别失败".into());
                }
                for i in 0..(self.count)(self.ctx) {
                    if (self.silence)(self.ctx, i) > 0.85 {
                        continue;
                    }
                    let s = (self.segment)(self.ctx, i);
                    if !s.is_null() {
                        text.push_str(&CStr::from_ptr(s).to_string_lossy());
                    }
                }
                if !implausible(&text, window.len()) {
                    break;
                }
                text.clear();
                // Very short English utterances can loop with a reduced encoder
                // context. Retry once with the original model context, never send
                // repetitive output on to the translator or the next overlap match.
                if !auto && selected.to_bytes() != b"en" {
                    break;
                }
            }
            let id = if probe && !auto && !text.is_empty() {
                (self.detect)(self.ctx, 0, 4, std::ptr::null_mut())
            } else {
                (self.lang_id)(self.ctx)
            };
            if id >= 0 {
                let lang = (self.lang_name)(id);
                if !lang.is_null() {
                    language = CStr::from_ptr(lang).to_string_lossy().into_owned();
                }
            }
        }
        if auto && !text.is_empty() {
            self.hint.observe(&language);
        }
        Ok((text, language))
    }
}

enum Decoder {
    Whisper(Box<Whisper>),
    Sense(crate::sensevoice::SenseVoice),
}
pub struct Stream {
    decoder: Decoder,
    previous: String,
    tail: Vec<f32>,
    pending: Vec<f32>,
    pending_probe: bool,
    last: Option<u64>,
}
pub fn samples(wave: &[u8]) -> Result<Vec<f32>, String> {
    Ok(crate::audio::pcm_bytes(wave)?
        .chunks_exact(2)
        .map(|p| i16::from_le_bytes([p[0], p[1]]) as f32 / 32768.0)
        .collect())
}
impl Stream {
    pub fn new() -> Result<Self, String> {
        let (model, language) = crate::offline::configuration(false)?;
        let decoder = if model.extension().is_some_and(|x| x == "onnx") {
            Decoder::Sense(crate::sensevoice::SenseVoice::new(&model, &language)?)
        } else {
            Decoder::Whisper(Box::new(Whisper::new(&model, language)?))
        };
        Ok(Self {
            decoder,
            previous: String::new(),
            tail: Vec::new(),
            pending: Vec::new(),
            pending_probe: false,
            last: None,
        })
    }
    // A speculative decode is local only. Do not advance sequence, language
    // votes, retained samples or overlap state, even when inference fails.
    pub fn preview(&self, wave: &[u8]) -> Result<String, String> {
        let Decoder::Sense(sense) = &self.decoder else {
            return Err("仅 SenseVoice 支持本机字幕预览".into());
        };
        let mut audio = samples(wave)?;
        if !self.pending.is_empty() || !has_audio(&audio) {
            return Ok(serde_json::json!({"original":""}).to_string());
        }
        let back = (audio.len() - leading_quiet(&audio)) / 16;
        let input = sense_input(&mut audio);
        normalize_quiet(input);
        let (text, _) = sense.recognize(input)?;
        Ok(serde_json::json!({"original":text, "start_back_ms":back}).to_string())
    }
    pub fn recognize(
        &mut self,
        id: u64,
        wave: &[u8],
        probe: bool,
        allow_merge: bool,
    ) -> Result<String, String> {
        let input = samples(wave)?;
        let contiguous = self.last.and_then(|n| n.checked_add(1)) == Some(id);
        if !contiguous {
            self.pending.clear();
            self.tail.clear();
            self.previous.clear();
            self.pending_probe = false;
            if let Decoder::Whisper(w) = &mut self.decoder {
                w.hint = LanguageHint::default();
            }
        }
        self.last = Some(id);
        // An arbitrary two-second cut frequently splits words. Keep the first
        // response prompt, then buffer at most one hop, including on probe ticks.
        let live = (24000..=32000).contains(&input.len());
        let wait = allow_merge && contiguous && self.pending.len() < 16000 && should_extend(&input);
        self.pending.extend_from_slice(&input);
        self.pending_probe |= probe;
        if wait {
            return Ok(serde_json::json!({"original":"","listening":true}).to_string());
        }
        let probe = std::mem::take(&mut self.pending_probe);
        let mut fresh = std::mem::take(&mut self.pending);
        if allow_merge && live && should_extend(&input) {
            if let Some(cut) = pause_boundary(&fresh) {
                self.pending = fresh.split_off(cut);
            }
        }
        if !has_audio(&fresh) {
            self.previous.clear();
            self.tail.clear();
            return Ok(serde_json::json!({"original":""}).to_string());
        }
        let mut window = std::mem::take(&mut self.tail);
        let overlap = !window.is_empty();
        window.extend_from_slice(&fresh);
        let (text, language) = match &mut self.decoder {
            Decoder::Whisper(w) => {
                normalize_quiet(&mut window);
                if self.pending.is_empty() {
                    self.tail = trailing_context(&fresh).to_vec();
                }
                w.decode(&window, probe)?
            }
            Decoder::Sense(s) => {
                let input = sense_input(&mut window);
                normalize_quiet(input);
                s.recognize(input)?
            }
        };
        // Repeated words after a real pause are speech, not an overlap.
        let original = if overlap {
            novel_suffix(&self.previous, text.trim())
        } else {
            text.trim()
        };
        let original = original.chars().take(4000).collect::<String>();
        self.previous = text;
        let mut reply =
            serde_json::json!({"original":original,"detected_language":language,"probed":probe});
        if matches!(self.decoder, Decoder::Sense(_)) {
            // Include carried audio and subtract the tail retained at a pause.
            // The player's clock is the end of the latest cache excerpt.
            let lead = leading_quiet(&fresh);
            reply["start_back_ms"] = ((fresh.len() - lead + self.pending.len()) / 16).into();
            reply["end_back_ms"] = (self.pending.len() / 16).into();
        }
        Ok(reply.to_string())
    }
}
// Excess initial silence makes short words sensitive to the feature frame
// alignment. Keep 200 ms of pre-roll and every sample from the first peak.
// Never trim inside a sentence, and keep the original timing buffer intact.
fn sense_input(samples: &mut [f32]) -> &mut [f32] {
    let first = samples.iter().position(|x| x.abs() > 0.003).unwrap_or(0);
    &mut samples[first.saturating_sub(3200)..]
}
// A caption prepared in advance must not appear in leading silence. This
// changes only presentation timing; no onset samples are cut from inference.
fn leading_quiet(samples: &[f32]) -> usize {
    samples
        .chunks_exact(320)
        .take_while(|frame| frame.iter().map(|v| v * v).sum::<f32>() < 320.0 * 0.0015f32.powi(2))
        .count()
        * 320
}
// Cut inside the most recent quiet interval, retaining ALL remaining samples
// for the next inference. No audio is duplicated or discarded at a real pause.
fn pause_boundary(samples: &[f32]) -> Option<usize> {
    let mut quiet = 0;
    for (i, frame) in samples.rchunks_exact(320).take(40).enumerate() {
        if frame.iter().map(|v| v * v).sum::<f32>() < 320.0 * 0.009f32.powi(2) {
            quiet += 1;
            if quiet >= 3 {
                return Some(samples.len() - (i - 1) * 320);
            }
        } else {
            quiet = 0;
        }
    }
    None
}

// Avoid a second encoder pass on every auto-language hop. Confirm a language
// twice, then periodically re-detect so a programme change can still be heard.
#[derive(Default)]
struct LanguageHint {
    candidate: CString,
    remaining: u8,
}
impl LanguageHint {
    fn current(&self) -> Option<&CStr> {
        (self.remaining > 0).then_some(&self.candidate)
    }
    fn observe(&mut self, lang: &str) {
        if self.remaining > 0 {
            self.remaining -= 1;
            return;
        }
        if lang.is_empty() {
            return;
        }
        if self.candidate.as_bytes() == lang.as_bytes() {
            self.remaining = 4;
        } else {
            self.candidate = CString::new(lang).unwrap_or_default();
        }
    }
}
fn should_extend(samples: &[f32]) -> bool {
    // Only live, near-2s hops are candidates. A quiet end is a natural break.
    (24000..=32000).contains(&samples.len()) && has_audio(&samples[samples.len() - 2400..])
}
fn implausible(text: &str, samples: usize) -> bool {
    let units: Vec<_> = text.chars().filter(|c| c.is_alphanumeric()).collect();
    let seconds = samples.div_ceil(16000);
    let han = units
        .iter()
        .filter(|c| matches!(c, '\u{3400}'..='\u{9fff}'))
        .count();
    if han > 10 * seconds + 4 || units.len() > 28 * seconds + 12 {
        return true;
    }
    // Require at least 12 repeated symbols: preserve ordinary emphatic repeats.
    (1..=12.min(units.len() / 4)).any(|n| {
        let len = (12usize.div_ceil(n).max(4)) * n;
        units.windows(len).any(|w| w[n..] == w[..len - n])
    })
}
fn encoder_frames(samples: usize) -> i32 {
    ((samples.div_ceil(320) + 128).next_multiple_of(32)).clamp(512, 1500) as i32
}
fn normalize_quiet(samples: &mut [f32]) {
    let peak = samples.iter().map(|v| v.abs()).fold(0.0, f32::max);
    if peak > 0.0 && peak < 0.35 {
        let gain = (0.35 / peak).min(4.0);
        for sample in samples {
            *sample *= gain;
        }
    }
}
fn trailing_context(fresh: &[f32]) -> &[f32] {
    let tail = &fresh[fresh.len().saturating_sub(12800)..];
    // A 100 ms pause is a better boundary than an arbitrary mid-word cut.
    let mut quiet = 0;
    for (i, frame) in tail.rchunks_exact(320).enumerate() {
        if frame.iter().map(|x| x * x).sum::<f32>() < 320.0 * 0.004f32.powi(2) {
            quiet += 1;
            if quiet == 5 {
                return &tail[tail.len() - (i - 4) * 320..];
            }
        } else {
            quiet = 0;
        }
    }
    tail
}
fn has_audio(fresh: &[f32]) -> bool {
    // Reject a single click in otherwise silent PCM, not just all-zero frames.
    fresh
        .chunks_exact(320)
        .filter(|frame| frame.iter().map(|x| x * x).sum::<f32>() > 320.0 * 0.0015f32.powi(2))
        .take(4)
        .count()
        == 4
}

// Find only complete words at the join; CJK glyphs have no spaces. Do not
// delete an entire repeated utterance or join 'there' to 'therefore'.
fn novel_suffix<'a>(previous: &str, current: &'a str) -> &'a str {
    fn tokens(line: &str) -> Vec<(usize, String)> {
        let mut words: Vec<(usize, String)> = vec![];
        let mut word = false;
        for (pos, c) in line.char_indices() {
            if c.is_ascii_alphanumeric() {
                if !word {
                    words.push((pos, String::new()));
                }
                words.last_mut().unwrap().1.push(c.to_ascii_lowercase());
                word = true;
            } else {
                word = false;
                if c.is_alphanumeric() {
                    words.push((pos, c.to_string()));
                }
            }
        }
        words
    }
    if previous.is_empty() {
        return current;
    }
    let before = tokens(previous);
    let now = tokens(current);
    for n in (1..=before.len().min(now.len().saturating_sub(1)).min(12)).rev() {
        if n == 1 && now[0].1.chars().count() < 4 {
            continue;
        }
        if before[before.len() - n..]
            .iter()
            .zip(&now)
            .all(|(l, r)| l.1 == r.1)
        {
            return &current[now[n].0..];
        }
    }
    current
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlap_only_on_word_boundaries() {
        assert_eq!(
            novel_suffix("The next train.", "NEXT train will arrive."),
            "will arrive."
        );
        assert_eq!(
            novel_suffix("大家早上好！", "早上好，今天天气晴朗。"),
            "今天天气晴朗。"
        );
        assert_eq!(
            novel_suffix("over there", "therefore we can"),
            "therefore we can"
        );
        assert_eq!(novel_suffix("Thanks!", "Thanks!"), "Thanks!");
    }
    #[test]
    fn short_speech_keeps_onset_and_does_not_retime_or_clip_quiet_words() {
        let mut pcm = vec![0.0; 32000];
        pcm[10327] = 0.005;
        pcm[30000] = 0.5;
        let utterance = sense_input(&mut pcm);
        assert_eq!(utterance[3200], 0.005);
        assert_eq!(utterance.len(), 32000 - 10327 + 3200);
        assert_eq!(pcm[10327], 0.005);
        pcm[1] = 0.05;
        assert_eq!(sense_input(&mut pcm).len(), 32000);
    }
    #[test]
    fn silence_or_a_click_is_not_speech() {
        let mut samples = vec![0.0; 32000];
        samples[42] = 1.0;
        assert!(!has_audio(&samples));
        samples[42] = 0.0;
        assert_eq!(leading_quiet(&samples), 32000);
        samples[400..2500].fill(0.01);
        assert!(has_audio(&samples));
        assert_eq!(leading_quiet(&samples), 320);
    }
    #[test]
    fn extend_only_continuous_live_audio_and_reject_runaway_decoding() {
        let mut samples = vec![0.1; 32000];
        assert!(should_extend(&samples));
        samples[29000..].fill(0.0);
        assert!(!should_extend(&samples));
        assert!(!should_extend(&[0.1; 100]));
        assert!(implausible(&"重复".repeat(20), 32000));
        assert!(implausible("abc abc abc abc abc", 32000));
        assert!(!implausible("好，好，好！明天见。", 32000));
        assert!(!implausible("Very, very interesting.", 32000));
    }
    #[test]
    fn speech_context_is_bounded_and_resets_at_pauses() {
        let mut x = vec![0.05; 32000];
        assert_eq!(trailing_context(&x).len(), 12800);
        x[27200..28800].fill(0.0);
        assert_eq!(trailing_context(&x).len(), 3200);
        x[30400..].fill(0.0);
        assert!(trailing_context(&x).is_empty());
        normalize_quiet(&mut x);
        assert!((x[0] - 0.20).abs() < 1e-5);
        assert_eq!(x[31000], 0.0);
        assert_eq!(encoder_frames(44800), 512);
        assert!(encoder_frames(192000) >= 600);
        assert_eq!(encoder_frames(30 * 16000), 1500);
    }
    #[test]
    fn pause_cut_keeps_both_sides_and_stays_bounded() {
        let mut pcm = vec![0.1; 64000];
        assert_eq!(pause_boundary(&pcm), None);
        pcm[32000..35200].fill(0.0);
        assert_eq!(pause_boundary(&pcm), None);
        pcm[56000..57600].fill(0.0);
        let cut = pause_boundary(&pcm).unwrap();
        assert!((56000..57600).contains(&cut));
        assert_eq!(pcm[..cut].iter().chain(&pcm[cut..]).count(), 64000);
    }
    #[test]
    fn language_hint_expires() {
        let mut hint = LanguageHint::default();
        hint.observe("en");
        assert!(hint.current().is_none());
        hint.observe("en");
        assert_eq!(hint.current(), Some(c"en"));
        for _ in 0..4 {
            hint.observe("en");
        }
        assert!(hint.current().is_none());
        hint.observe("zh");
        hint.observe("zh");
        assert_eq!(hint.current(), Some(c"zh"));
    }
}
