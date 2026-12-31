use libloading::Library;
use serde::Serialize;
use std::{
    ffi::{c_char, c_int, c_void, CStr, CString},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use vvu3_core::Route;
type Handle = *mut c_void;
type Create = unsafe extern "C" fn() -> Handle;
type Initialize = unsafe extern "C" fn(Handle) -> c_int;
type Set = unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int;
type Command = unsafe extern "C" fn(Handle, *const *const c_char) -> c_int;
type AsyncCommand = unsafe extern "C" fn(Handle, u64, *const *const c_char) -> c_int;
type Abort = unsafe extern "C" fn(Handle, u64);
type Get = unsafe extern "C" fn(Handle, *const c_char) -> *mut c_char;
type Free = unsafe extern "C" fn(*mut c_void);
type Destroy = unsafe extern "C" fn(Handle);
type Wait = unsafe extern "C" fn(Handle, f64) -> *const Event;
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
pub enum HlsKind {
    Variant,
    Media,
    ShortRanges,
}

pub struct RedirectedHls {
    pub url: String,
    pub kind: HlsKind,
}

// Only a short, rolling fMP4 window can be reopened on a silent preroll stall.
// A successful restart, stop or a new load drops the entire pending operation.
const PREROLL_LIMIT: Duration = Duration::from_secs(22);
struct PendingStart {
    original: Route,
    refresh: Option<(Instant, String)>,
}

pub struct Excerpt {
    pub preview: bool,
    pub path: PathBuf,
    pub end: f64,
    pub id: u64,
    pub token: u64,
}
impl Drop for Excerpt {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(self.path.with_extension("asr.wav"));
    }
}
struct Dump {
    clip: Excerpt,
    started: Instant,
    result: Option<bool>,
    cancelled: bool,
}

#[derive(PartialEq, Clone)]
pub struct NativeLine {
    pub text: String,
    pub start: Option<f64>,
    pub end: Option<f64>,
}
struct TextTrack {
    id: String,
    previous: Option<String>,
    visibility: String,
}
fn text_codec(codec: &str) -> bool {
    matches!(
        codec,
        "subrip"
            | "srt"
            | "ass"
            | "ssa"
            | "webvtt"
            | "mov_text"
            | "text"
            | "eia_608"
            | "eia_708"
            | "microdvd"
            | "sami"
            | "jacosub"
            | "realtext"
            | "subviewer"
            | "subviewer1"
            | "mpl2"
            | "vplayer"
            | "ttml"
    )
}

pub struct Player {
    context: Handle,
    set: Set,
    command: Command,
    command_async: AsyncCommand,
    abort: Abort,
    dump: Option<Dump>,
    text_track: Option<TextTrack>,
    get: Get,
    free: Free,
    destroy: Destroy,
    wait: Wait,
    phase: String,
    error: Option<String>,
    ended: bool,
    startup_fallback: Option<PendingStart>,
    _library: Library,
}
// libmpv client API permits cross-thread calls. App mutex serializes access and destruction.
unsafe impl Send for Player {}
#[derive(Debug, Default, Serialize)]
pub struct Playback {
    pub phase: String,
    pub error: Option<String>,
    pub position: f64,
    pub duration: f64,
    pub paused: bool,
    pub volume: f64,
    pub muted: bool,
    pub hwdec: String,
    pub codec: String,
    pub width: f64,
    pub height: f64,
    pub dropped: f64,
    pub buffering: bool,
    pub ended: bool,
}
// Use the same proxy rules as the playlist downloader. Do not expose proxy
// credentials to libmpv or send local files / LAN TV traffic to an HTTP proxy.
pub(crate) fn media_proxy(
    address: &str,
    matcher: &hyper_util::client::proxy::matcher::Matcher,
) -> Option<String> {
    let url = reqwest::Url::parse(address).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?.trim_matches(['[', ']']);
    let local = match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => {
            ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_multicast()
                || ip.is_unspecified()
        }
        Ok(std::net::IpAddr::V6(ip)) => {
            ip.is_loopback()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
                || ip.is_multicast()
                || ip.is_unspecified()
        }
        Err(_) => !host.contains('.') || host.ends_with(".local") || host.ends_with(".localhost"),
    };
    if local {
        return None;
    }
    // Match by origin only, not the path or signed query string.
    let dest = url.origin().ascii_serialization().parse().ok()?;
    let hit = matcher.intercept(&dest)?;
    let proxy = hit.uri();
    if proxy.scheme_str() != Some("http") || hit.basic_auth().is_some() {
        return None;
    }
    Some(format!("http://{}", proxy.authority()?))
}

impl Player {
    pub fn set_property(&mut self, k: &str, v: &str) -> Result<(), String> {
        self.set(k, v)
    }
    pub fn styled_subtitle(
        &mut self,
        original: &str,
        translation: &str,
        s: &crate::features::Settings,
    ) -> Result<(), String> {
        self.set("osd-font-size", &s.subtitle_size.to_string())?;
        self.set("osd-align-x", &s.subtitle_align)?;
        self.set("osd-align-y", &s.subtitle_position)?;
        self.set("osd-margin-y", &s.subtitle_margin.to_string())?;
        fn text(s: &str) -> String {
            s.chars()
                .filter(|c| !c.is_control() || *c == '\n')
                .take(600)
                .collect::<String>()
                .replace('\\', "＼")
                .replace('{', "｛")
                .replace('}', "｝")
                .replace('\n', "\\N")
                .replace('$', "$$")
        }
        fn line(s: &str, color: &str) -> String {
            let h = color.trim_start_matches('#');
            let bgr = if h.len() == 6 {
                format!("{}{}{}", &h[4..6], &h[2..4], &h[0..2])
            } else {
                "FFFFFF".into()
            };
            format!("{{\\1c&H{bgr}&}}{}", text(s))
        }
        let a = line(original, &s.subtitle_original_color);
        let b = line(translation, &s.subtitle_color);
        let display = if translation.is_empty() {
            a
        } else if original.is_empty() || s.subtitle_order == "translation_only" {
            b
        } else if s.subtitle_order == "above" {
            format!("{b}\\N{a}")
        } else {
            format!("{a}\\N{b}")
        };
        self.command(&[
            "expand-properties",
            "show-text",
            &format!("{}{{osd-ass-cc/0}}{display}{}{{osd-ass-cc/1}}", "$", "$"),
            "8000",
        ])
    }
    pub fn new(path: &Path, wid: isize) -> Result<Self, String> {
        unsafe {
            let library = Library::new(path)
                .map_err(|_| "无法加载 libmpv-2.dll，请检查完整运行目录和体系架构")?;
            let create: Create = *library
                .get(b"mpv_create\0")
                .map_err(|_| "libmpv 接口缺失")?;
            let initialize: Initialize = *library
                .get(b"mpv_initialize\0")
                .map_err(|_| "libmpv 接口缺失")?;
            let set: Set = *library
                .get(b"mpv_set_property_string\0")
                .map_err(|_| "libmpv 接口缺失")?;
            let options: Set = *library
                .get(b"mpv_set_option_string\0")
                .map_err(|_| "libmpv 接口缺失")?;
            let command: Command = *library
                .get(b"mpv_command\0")
                .map_err(|_| "libmpv 接口缺失")?;
            let command_async: AsyncCommand = *library
                .get(b"mpv_command_async\0")
                .map_err(|_| "libmpv 接口缺失")?;
            let abort: Abort = *library
                .get(b"mpv_abort_async_command\0")
                .map_err(|_| "libmpv 接口缺失")?;
            let get: Get = *library
                .get(b"mpv_get_property_string\0")
                .map_err(|_| "libmpv 接口缺失")?;
            let free: Free = *library.get(b"mpv_free\0").map_err(|_| "libmpv 接口缺失")?;
            let destroy: Destroy = *library
                .get(b"mpv_terminate_destroy\0")
                .map_err(|_| "libmpv 接口缺失")?;
            let wait: Wait = *library
                .get(b"mpv_wait_event\0")
                .map_err(|_| "libmpv 接口缺失")?;
            let context = create();
            if context.is_null() {
                return Err("无法创建 libmpv 实例".into());
            }
            for (k, v) in [
                ("config", "no".to_owned()),
                ("load-scripts", "no".into()),
                ("ytdl", "no".into()),
                ("terminal", "no".into()),
                ("input-default-bindings", "no".into()),
                ("input-vo-keyboard", "no".into()),
                ("osc", "no".into()),
                ("volume", "70".into()),
                ("osd-align-y", "bottom".into()),
                ("osd-align-x", "center".into()),
                ("osd-font-size", "28".into()),
                ("osd-margin-y", "30".into()),
                ("hwdec", "auto-safe".into()),
                // Unselected subtitle packets are discarded on non-seekable inputs.
                // Decode from file open, but never draw a second set of subtitles.
                ("subs-fallback", "yes".into()),
                ("subs-with-matching-audio", "yes".into()),
                ("sub-visibility", "no".into()),
                ("cache", "yes".into()),
                ("network-timeout", "12".into()),
                ("demuxer-max-bytes", "64MiB".into()),
                ("demuxer-max-back-bytes", "16MiB".into()),
                ("wid", wid.to_string()),
            ] {
                let key = CString::new(k).unwrap();
                let val = CString::new(v).unwrap();
                if options(context, key.as_ptr(), val.as_ptr()) < 0 {
                    destroy(context);
                    return Err(format!("libmpv 不支持所需选项 {k}"));
                }
            }
            if initialize(context) < 0 {
                destroy(context);
                return Err("libmpv 初始化失败".into());
            }
            Ok(Self {
                context,
                set,
                command,
                command_async,
                abort,
                dump: None,
                text_track: None,
                get,
                free,
                destroy,
                wait,
                phase: "idle".into(),
                error: None,
                ended: false,
                startup_fallback: None,
                _library: library,
            })
        }
    }
    fn set(&mut self, k: &str, v: &str) -> Result<(), String> {
        let key = CString::new(k).map_err(|_| "属性名无效")?;
        let val = CString::new(v).map_err(|_| "属性值含零字节")?;
        if unsafe { (self.set)(self.context, key.as_ptr(), val.as_ptr()) } < 0 {
            Err(format!("播放属性设置失败：{k}"))
        } else {
            Ok(())
        }
    }
    pub fn command(&mut self, args: &[&str]) -> Result<(), String> {
        let c: Vec<CString> = args
            .iter()
            .map(|s| CString::new(*s))
            .collect::<Result<_, _>>()
            .map_err(|_| "播放命令含零字节")?;
        let mut pointers: Vec<_> = c.iter().map(|s| s.as_ptr()).collect();
        pointers.push(std::ptr::null());
        if unsafe { (self.command)(self.context, pointers.as_ptr()) } < 0 {
            Err("播放命令未被接受".into())
        } else {
            Ok(())
        }
    }
    pub fn load(&mut self, route: &Route) -> Result<(), String> {
        self.load_resolved(route, None)
    }
    pub fn load_resolved(
        &mut self,
        route: &Route,
        hls: Option<RedirectedHls>,
    ) -> Result<(), String> {
        self.startup_fallback = None;
        vvu3_core::validate_headers(&route.headers)?;
        let headers = route
            .headers
            .iter()
            .map(|(k, v)| format!("{}: {}", k, v.replace('\\', "\\\\").replace(',', "\\,")))
            .collect::<Vec<_>>()
            .join(",");
        let proxy = media_proxy(
            hls.as_ref().map_or(route.url.as_str(), |h| &h.url),
            &hyper_util::client::proxy::matcher::Matcher::from_system(),
        );
        // libmpv opens the root URL; libavformat opens HLS variants and segments.
        // Reset both when changing channels, including a switch to a local file.
        self.set("http-proxy", proxy.as_deref().unwrap_or_default())?;
        let mut lavf = proxy.map(|p| format!("http_proxy={p}")).unwrap_or_default();
        if let Some(hls) = &hls {
            // Reuse connections for the init map and ranges in a short window.
            // If preroll stalls, the single refresh uses fresh connections instead.
            if !lavf.is_empty() {
                lavf.push(',');
            }
            lavf.push_str(match hls.kind {
                HlsKind::Variant => "http_multiple=0,live_start_index=-1",
                HlsKind::Media => "http_multiple=1,http_persistent=0",
                HlsKind::ShortRanges => "http_multiple=1,http_persistent=1",
            });
        }
        self.set("demuxer-lavf-o", &lavf)?;
        self.set("http-header-fields", &headers)?;
        self.set("pause", "no")?;
        if let Some(hls) = hls {
            // Per-file options: a channel switch must restore native probing for
            // local files, replays, and unrecognized or complex playlists.
            // Skipping discovery can play H.264/AAC but leave the demuxer
            // without dimensions / sample rate. Then dump-cache cannot write
            // a header, even if captions are enabled long after the first frame.
            const START: &str = "cache-pause-initial=no,demuxer-lavf-probe-info=yes";
            if self
                .command(&["loadfile", &hls.url, "replace", "-1", START])
                .is_err()
            {
                return self.load(route);
            }
            self.startup_fallback = Some(PendingStart {
                original: route.clone(),
                refresh: matches!(hls.kind, HlsKind::ShortRanges)
                    .then(|| (Instant::now() + PREROLL_LIMIT, hls.url)),
            });
        } else {
            self.command(&["loadfile", &route.url, "replace"])?;
        }
        self.phase = "loading".into();
        self.error = None;
        self.ended = false;
        Ok(())
    }
    // Select a real text track, not a bitmap track. Keep it decoded but hide
    // mpv's own rendering while the styled bilingual overlay owns the screen.
    pub fn prefer_text(&mut self) -> bool {
        let current = self.property("sid");
        let count = self
            .property("track-list/count")
            .parse::<usize>()
            .unwrap_or(0)
            .min(256);
        let mut selected = None;
        for i in 0..count {
            let get = |k: &str| self.property(&format!("track-list/{i}/{k}"));
            if get("type") != "sub" || !text_codec(&get("codec")) {
                continue;
            }
            let id = get("id");
            if id.parse::<usize>().is_err() {
                continue;
            }
            if id == current {
                selected = Some(id);
                break;
            }
            if selected.is_none() || get("default") == "yes" {
                selected = Some(id);
            }
        }
        let Some(id) = selected else {
            self.restore_text();
            return false;
        };
        if self
            .text_track
            .as_ref()
            .is_some_and(|t| t.id == id && id == current)
        {
            return true;
        }
        self.restore_text();
        let visibility = self.property("sub-visibility");
        let previous = (self.property("sid") != id).then(|| self.property("options/sid"));
        if self.set("sub-visibility", "no").is_err() {
            return false;
        }
        if self.property("sid") != id && self.set("sid", &id).is_err() {
            let _ = self.set("sub-visibility", &visibility);
            return false;
        }
        self.text_track = Some(TextTrack {
            id,
            previous,
            visibility,
        });
        self.cancel_excerpt();
        true
    }
    pub fn native_line(&self) -> Option<NativeLine> {
        let track = self.text_track.as_ref()?;
        if self.property("sid") != track.id {
            return None;
        }
        let text = self
            .property("sub-text")
            .trim()
            .chars()
            .take(4000)
            .collect::<String>();
        if text.is_empty() {
            return None;
        }
        let time = |name: &str| {
            self.property(name)
                .parse::<f64>()
                .ok()
                .filter(|t| t.is_finite() && *t >= 0.0)
        };
        Some(NativeLine {
            text,
            start: time("sub-start"),
            end: time("sub-end"),
        })
    }
    fn restore_text(&mut self) {
        if let Some(track) = self.text_track.take() {
            if let Some(previous) = track.previous {
                let _ = self.set(
                    "sid",
                    if previous.is_empty() {
                        "auto"
                    } else {
                        &previous
                    },
                );
            }
            let _ = self.set("sub-visibility", &track.visibility);
        }
    }
    pub fn clear_captions(&mut self) {
        self.restore_text();
        self.cancel_excerpt();
        let _ = self.subtitle("");
    }
    pub fn subtitle(&mut self, text: &str) -> Result<(), String> {
        let clean: String = text
            .chars()
            .filter(|c| !c.is_control() || *c == '\n')
            .take(600)
            .collect();
        self.command(&["show-text", &clean, "6500"])
    }
    // Read only what the current player has already demuxed. Never open a
    // second channel connection or request more playback buffering for ASR.
    pub fn cache_time(&self) -> Option<f64> {
        self.property("demuxer-cache-time").parse().ok()
    }
    pub fn excerpt_pending(&self) -> bool {
        self.dump.is_some()
    }
    // mpv copies the command arguments. Completion is consumed by whichever
    // reader drains the player's event queue, not by holding the model mutex.
    pub fn begin_excerpt(&mut self, start: f64, clip: Excerpt) -> Result<(), String> {
        if self.dump.is_some() {
            return Err("正在等待上一段缓存释放".into());
        }
        if !start.is_finite() || !clip.end.is_finite() || !(0.0..=8.0).contains(&(clip.end - start))
        {
            return Err("音频片段时间无效".into());
        }
        if self.property("audio-codec").is_empty() {
            return Err("正在等待音轨".into());
        }
        let args = [
            "dump-cache",
            &start.max(0.0).to_string(),
            &clip.end.to_string(),
            &clip.path.to_string_lossy(),
        ]
        .map(CString::new)
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "音频路径无效")?;
        let mut pointers: Vec<_> = args.iter().map(|s| s.as_ptr()).collect();
        pointers.push(std::ptr::null());
        if unsafe { (self.command_async)(self.context, clip.token, pointers.as_ptr()) } < 0 {
            return Err("无法请求播放缓存".into());
        }
        self.dump = Some(Dump {
            clip,
            started: Instant::now(),
            result: None,
            cancelled: false,
        });
        Ok(())
    }
    pub fn take_excerpt(&mut self, token: u64) -> Result<Option<Excerpt>, String> {
        let Some(dump) = self.dump.as_mut() else {
            return Ok(None);
        };
        if dump.clip.token != token || dump.started.elapsed() > Duration::from_secs(5) {
            self.cancel_excerpt();
            return Err("等待播放缓存超时".into());
        }
        let Some(ok) = dump.result else {
            return Ok(None);
        };
        let dump = self.dump.take().unwrap();
        if !ok || !dump.clip.path.metadata().is_ok_and(|f| f.len() > 0) {
            return Err("暂时无法提取播放缓存".into());
        }
        Ok(Some(dump.clip))
    }
    pub fn cancel_excerpt(&mut self) {
        if let Some(dump) = self.dump.as_mut() {
            if dump.result.is_some() {
                self.dump = None;
            } else if !dump.cancelled {
                unsafe {
                    (self.abort)(self.context, dump.clip.token);
                }
                dump.cancelled = true;
            }
        }
    }
    #[allow(dead_code)] // synchronous smoke test only
    pub fn audio_excerpt(&mut self, start: f64, end: f64, path: &Path) -> Result<(), String> {
        if !start.is_finite() || !end.is_finite() || end - start > 8.0 || end <= start {
            return Err("音频片段时间无效".into());
        }
        if self.property("audio-codec").is_empty() {
            return Err("当前节目没有可识别的音轨".into());
        }
        self.command(&[
            "dump-cache",
            &start.max(0.0).to_string(),
            &end.to_string(),
            &path.to_string_lossy(),
        ])
    }
    pub fn control(&mut self, action: &str, value: f64) -> Result<(), String> {
        match action {
            "pause" => self.command(&["cycle", "pause"]),
            "mute" => self.command(&["cycle", "mute"]),
            "volume" => self.set("volume", &value.clamp(0.0, 100.0).to_string()),
            "seek" => self.command(&["seek", &value.to_string(), "relative"]),
            "stop" => {
                self.startup_fallback = None;
                self.clear_captions();
                self.command(&["stop"])?;
                self.phase = "idle".into();
                self.error = None;
                self.ended = false;
                Ok(())
            }
            _ => Err("不支持的播放操作".into()),
        }
    }
    fn property(&self, key: &str) -> String {
        let key = CString::new(key).unwrap();
        unsafe {
            let ptr = (self.get)(self.context, key.as_ptr());
            if ptr.is_null() {
                return String::new();
            }
            let s = CStr::from_ptr(ptr).to_string_lossy().into_owned();
            (self.free)(ptr.cast());
            s
        }
    }
    fn recover_startup(&mut self, now: Instant) {
        let Some(pending) = self.startup_fallback.as_ref() else {
            return;
        };
        match self.phase.as_str() {
            "failed" => {} // The optimized URL failed before the first frame.
            "loading"
                if pending
                    .refresh
                    .as_ref()
                    .is_some_and(|(deadline, _)| now >= *deadline) =>
            {
                // Never throw away a playable buffer, or override a user pause.
                if self.property("pause") == "yes"
                    || self
                        .property("demuxer-cache-duration")
                        .parse::<f64>()
                        .is_ok_and(|s| s > 0.0)
                {
                    return;
                }
            }
            _ => return,
        }
        let pending = self.startup_fallback.take().unwrap();
        // A refresh requests the current window, not the last segment. Media
        // cannot arm another refresh; a real open error still gets the original.
        let retry = if self.phase == "loading" {
            pending.refresh.map(|(_, url)| RedirectedHls {
                url,
                kind: HlsKind::Media,
            })
        } else {
            None
        };
        if let Err(error) = self.load_resolved(&pending.original, retry) {
            self.phase = "failed".into();
            self.error = Some(error);
        }
    }
    // The decoder is reused after stop; an allocated handle alone does not
    // mean there is a local file playing outside a source's subtitle policy.
    pub fn has_media(&self) -> bool {
        matches!(self.phase.as_str(), "playing" | "loading")
    }
    pub fn status(&mut self) -> Playback {
        for _ in 0..100 {
            unsafe {
                let event = (self.wait)(self.context, 0.0);
                if event.is_null() || (*event).id == 0 {
                    break;
                }
                match (*event).id {
                    5 => {
                        // MPV_EVENT_COMMAND_REPLY
                        if let Some(dump) = self
                            .dump
                            .as_mut()
                            .filter(|d| d.clip.token == (*event).userdata)
                        {
                            if dump.cancelled {
                                self.dump = None;
                            } else {
                                dump.result = Some((*event).error >= 0);
                            }
                        }
                    }
                    6 => {
                        self.phase = "loading".into();
                        self.ended = false;
                        self.error = None;
                    }
                    // FILE_LOADED (8) only means tracks are known. Until the
                    // decoder finishes preroll the user is still connecting.
                    21 => {
                        self.startup_fallback = None;
                        self.phase = "playing".into();
                    }
                    7 => {
                        self.phase = "idle".into();
                        if !(*event).data.is_null() {
                            let end = &*((*event).data as *const EndFile);
                            self.ended = end.reason == 0;
                            if end.reason == 4 {
                                self.phase = "failed".into();
                                self.error = Some(format!(
                                    "媒体打开或解码失败（libmpv {}），请检查来源、网络或格式",
                                    end.error
                                ));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        self.recover_startup(Instant::now());
        let number = |k| self.property(k).parse::<f64>().unwrap_or(0.0);
        Playback {
            phase: self.phase.clone(),
            error: self.error.clone(),
            position: number("time-pos"),
            duration: number("duration"),
            paused: self.property("pause") == "yes",
            volume: number("volume"),
            muted: self.property("mute") == "yes",
            hwdec: self.property("hwdec-current"),
            codec: self.property("video-codec"),
            width: number("width"),
            height: number("height"),
            dropped: number("decoder-frame-drop-count"),
            buffering: self.property("paused-for-cache") == "yes",
            // Status also has non-UI readers (captions, diagnostics). Keep EOF
            // visible until stop or the next file instead of consuming it here.
            ended: self.ended,
        }
    }
}
impl Drop for Player {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.context) }
    }
}

#[cfg(test)]
mod network_tests {
    use super::media_proxy;
    use hyper_util::client::proxy::matcher::Matcher;
    #[test]
    fn only_text_tracks_suppress_speech_recognition() {
        for codec in ["subrip", "ass", "webvtt", "mov_text", "eia_608"] {
            assert!(super::text_codec(codec));
        }
        for codec in ["hdmv_pgs_subtitle", "dvd_subtitle", "dvb_subtitle", ""] {
            assert!(!super::text_codec(codec));
        }
    }
    #[cfg(windows)]
    #[test]
    fn failed_variant_retries_original_once_and_stop_cancels_retry() {
        use super::{Player, RedirectedHls, Route};
        use std::{
            path::Path,
            time::{Duration, Instant},
        };
        let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("../runtime");
        let mut player = Player::new(&runtime.join("libmpv-2.dll"), 0).unwrap();
        player.set_property("ao", "null").unwrap();
        let original = Route {
            url: runtime
                .join("test-greeting.wav")
                .to_string_lossy()
                .into_owned(),
            ..Default::default()
        };
        let missing = || RedirectedHls {
            url: runtime
                .join("nonexistent-variant.m3u8")
                .to_string_lossy()
                .into_owned(),
            kind: super::HlsKind::Variant,
        };
        player.load_resolved(&original, Some(missing())).unwrap();
        assert!(player.startup_fallback.is_some());
        let start = Instant::now();
        loop {
            let state = player.status();
            assert_ne!(state.phase, "failed");
            if state.phase == "playing" && state.position > 0.1 {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(8),
                "original did not advance"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(player.startup_fallback.is_none());
        assert_eq!(player.property("demuxer-lavf-probe-info"), "auto");
        player.control("stop", 0.0).unwrap();
        player.load_resolved(&original, Some(missing())).unwrap();
        player.control("stop", 0.0).unwrap();
        assert!(player.startup_fallback.is_none());
    }
    #[cfg(windows)]
    #[test]
    fn natural_end_survives_other_status_readers_until_load_or_stop() {
        use super::{Player, Route};
        use std::{
            path::Path,
            time::{Duration, Instant},
        };
        let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("../runtime");
        let mut player = Player::new(&runtime.join("libmpv-2.dll"), 0).unwrap();
        player.set_property("ao", "null").unwrap();
        player.set_property("speed", "3").unwrap();
        let route = Route {
            url: runtime
                .join("test-greeting.wav")
                .to_string_lossy()
                .into_owned(),
            ..Default::default()
        };
        player.load(&route).unwrap();
        let start = Instant::now();
        while !player.status().ended {
            assert!(start.elapsed() < Duration::from_secs(8), "no natural end");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(player.status().ended, "a second reader missed EOF");
        player.load(&route).unwrap();
        assert!(!player.status().ended);
        player.control("stop", 0.0).unwrap();
        assert!(!player.status().ended);
    }
    #[cfg(windows)]
    #[test]
    fn playback_restart_disarms_short_window_recovery() {
        use super::{HlsKind, Player, RedirectedHls, Route, PREROLL_LIMIT};
        use std::{
            path::Path,
            time::{Duration, Instant},
        };
        let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("../runtime");
        let mut player = Player::new(&runtime.join("libmpv-2.dll"), 0).unwrap();
        player.set_property("ao", "null").unwrap();
        // A real decoder restart must cancel both retries, even when the
        // original route is unavailable. No wall-clock wait for the watchdog.
        let hls = RedirectedHls {
            url: runtime
                .join("test-greeting.wav")
                .to_string_lossy()
                .into_owned(),
            kind: HlsKind::ShortRanges,
        };
        player.load_resolved(&Route::default(), Some(hls)).unwrap();
        assert!(player.startup_fallback.is_some());
        let start = Instant::now();
        while player.status().phase != "playing" {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "no playback restart"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(player.startup_fallback.is_none());
        assert_eq!(player.property("demuxer-lavf-probe-info"), "yes");
        assert!(player.has_media());
        player.recover_startup(start + 2 * PREROLL_LIMIT);
        assert_eq!(player.phase, "playing");
    }
    #[cfg(windows)]
    #[test]
    fn stalled_window_refreshes_once_unless_paused_stopped_or_replaced() {
        use super::{HlsKind, Player, RedirectedHls, Route, PREROLL_LIMIT};
        use std::{net::TcpListener, path::Path, time::Instant};
        let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("../runtime");
        let mut player = Player::new(&runtime.join("libmpv-2.dll"), 0).unwrap();
        player.set_property("ao", "null").unwrap();
        // The local listener deliberately sends no response. Advance only the
        // recovery clock; this test must not depend on an external live service.
        let sink = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let stalled = || RedirectedHls {
            url: format!("http://{}/live.m3u8", sink.local_addr().unwrap()),
            kind: HlsKind::ShortRanges,
        };
        let original = Route {
            url: runtime
                .join("test-greeting.wav")
                .to_string_lossy()
                .into_owned(),
            ..Default::default()
        };
        let armed = |p: &Player| {
            p.startup_fallback
                .as_ref()
                .is_some_and(|s| s.refresh.is_some())
        };
        player.load_resolved(&original, Some(stalled())).unwrap();
        let now = Instant::now();
        player.recover_startup(now);
        assert!(armed(&player));
        player.set_property("pause", "yes").unwrap();
        player.recover_startup(now + PREROLL_LIMIT);
        assert!(armed(&player));
        player.set_property("pause", "no").unwrap();
        player.recover_startup(now + PREROLL_LIMIT);
        assert!(!armed(&player));
        assert!(player.startup_fallback.is_some());
        assert!(player
            .property("demuxer-lavf-o")
            .contains("http_persistent=0"));
        player.recover_startup(now + 2 * PREROLL_LIMIT);
        assert!(!armed(&player));
        player.load_resolved(&original, Some(stalled())).unwrap();
        player.control("stop", 0.0).unwrap();
        player.recover_startup(now + 2 * PREROLL_LIMIT);
        assert!(player.startup_fallback.is_none());
        assert_eq!(player.phase, "idle");
        assert!(!player.has_media());
        player.load_resolved(&original, Some(stalled())).unwrap();
        player.load(&original).unwrap();
        player.recover_startup(now + 2 * PREROLL_LIMIT);
        assert!(player.startup_fallback.is_none());
        assert!(!player.property("demuxer-lavf-o").contains("http_multiple"));
    }
    #[test]
    fn proxy_matches_remote_streams_and_exclusions() {
        let m = Matcher::builder()
            .https("http://127.0.0.1:9876")
            .no("direct.test")
            .build();
        assert_eq!(
            media_proxy("https://tv.test/live.m3u8?x=1", &m).as_deref(),
            Some("http://127.0.0.1:9876")
        );
        for url in [
            "http://tv.test/live",
            "https://127.0.0.1/test",
            "https://[::1]/",
            "https://192.168.1.1/PLTV",
            "https://direct.test/",
            "file:///movie.mp4",
            "udp://239.1.1.1:1234",
        ] {
            assert!(media_proxy(url, &m).is_none());
        }
    }
}
