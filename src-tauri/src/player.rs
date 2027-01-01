use libloading::Library;
use serde::Serialize;
use std::{
    ffi::{c_char, c_int, c_void, CStr, CString},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use vvu3_core::Route;
#[path = "recording.rs"]
mod recording;
use recording::Recorder;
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
type RequestLogs = unsafe extern "C" fn(Handle, *const c_char) -> c_int;
#[repr(C)]
struct LogMessage {
    prefix: *const c_char,
    level: *const c_char,
    text: *const c_char,
    log_level: c_int,
}
type Wait = unsafe extern "C" fn(Handle, f64) -> *const Event;
#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    userdata: u64,
    data: *mut c_void,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct EndFile {
    reason: c_int,
    error: c_int,
}
const MPV_END_FILE_REASON_ERROR: c_int = 4;
const MPV_ERROR_LOADING_FAILED: c_int = -13;

impl EndFile {
    fn retry_http(&self, failure: Option<NetworkFailure>) -> bool {
        self.reason == MPV_END_FILE_REASON_ERROR
            && self.error == MPV_ERROR_LOADING_FAILED
            && !matches!(failure, Some(NetworkFailure::Http(_)))
    }

    fn message(&self, failure: Option<NetworkFailure>) -> String {
        if self.error == MPV_ERROR_LOADING_FAILED {
            let reason = failure
                .map(NetworkFailure::description)
                .unwrap_or_else(|| "请检查来源、网络或代理".into());
            format!("媒体打开失败（libmpv {}），{reason}", self.error)
        } else {
            format!(
                "媒体打开或解码失败（libmpv {}），请检查来源、网络或格式",
                self.error
            )
        }
    }
}
// libmpv can still have events from the last load in the client queue after
// stop. Only accept playback/EOF for the replacement after its START_FILE.
#[derive(PartialEq)]
enum Entry {
    Stopped,
    Waiting(i64),
    Current,
}
impl Entry {
    fn start(&mut self, id: i64) -> bool {
        match self {
            Self::Stopped => false,
            Self::Waiting(expected) if id < *expected => false,
            _ => {
                *self = Self::Current;
                true
            }
        }
    }
}

const HISTORY_SECONDS: f64 = 30.0 * 60.0;
#[derive(serde::Deserialize)]
struct CacheState {
    #[serde(rename = "seekable-ranges")]
    ranges: Vec<SeekRange>,
}
#[derive(serde::Deserialize)]
struct SeekRange {
    start: f64,
    end: f64,
}

impl CacheState {
    // Cache ranges can be disjoint or unordered. Never ask a live demuxer to
    // fetch a missing segment, or to seek to the exclusive end of the cache.
    fn target(&self, position: f64, delta: f64) -> Option<f64> {
        let edge = self.ranges.iter().map(|r| r.end).max_by(f64::total_cmp)?;
        let earliest = (edge - HISTORY_SECONDS).max(0.0);
        let wanted = (position + delta).max(earliest);
        self.ranges
            .iter()
            .filter_map(|r| {
                let low = r.start.max(earliest);
                let high = r.end - 0.25;
                if low > high {
                    return None;
                }
                let t = wanted.clamp(low, high);
                // A key at the edge must never move playback the other way.
                ((t - position) * delta > 0.0).then_some(t)
            })
            .min_by(|a, b| (a - wanted).abs().total_cmp(&(b - wanted).abs()))
    }
}

// Compressed packets, not decoded frames. The limits are ceilings, not
// allocations. mpv lends unused forward capacity to the playback history.
// An on-disk mpv cache would grow until the channel is closed.
fn live_budget_mib() -> u64 {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status: MEMORYSTATUSEX = std::mem::zeroed();
        status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut status) != 0 {
            return (status.ullAvailPhys / (6 * 1024 * 1024)).clamp(128, 2048);
        }
    }
    512
}

// mpv takes seconds here and converts to AV_TIME_BASE internally. Only
// shorten the first attempt, never the original URL after a variant failed.
// Late AAC packets on sliding HLS can miss a 100 ms probe. Playback then
// works, but both recordings and speech samples fail with no sample rate.
// Keep low-delay decoding and allow half a second of media for discovery.
const LIVE_PROBE: &str =
    "demuxer-lavf-probe-info=yes,demuxer-lavf-analyzeduration=0.50,vd-lavc-o=flags=+low_delay";
// Keep the ASR look-ahead (5.2 s) and a margin. A fast server should not
// deliver half an hour of a programme in the first few seconds of viewing.
const READ_AHEAD: u32 = 8;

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
#[derive(Clone, Copy, PartialEq)]
enum OpenMode {
    Regular,
    Live,
    LiveOriginal,
    LiveRetry,
}
enum PendingStart {
    Http(Route),
    Hls {
        original: Route,
        refresh: Option<(Instant, String)>,
    },
    Archive {
        remaining: Vec<Route>,
        deadline: Instant,
    },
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
    interrupted: Option<NativeLine>,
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
    recorder: Recorder,
    text_track: Option<TextTrack>,
    subtitle_canvas: Option<u32>,
    get: Get,
    free: Free,
    destroy: Destroy,
    wait: Wait,
    request_logs: RequestLogs,
    network_failure: Option<NetworkFailure>,
    transport: &'static str,
    phase: String,
    error: Option<String>,
    ended: bool,
    entry: Entry,
    live: bool,
    last_seek: Option<(Instant, f64)>,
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
    pub transport: &'static str,
    pub hwdec: String,
    pub codec: String,
    pub width: f64,
    pub height: f64,
    pub dropped: f64,
    pub buffering: bool,
    pub ended: bool,
    pub recording: bool,
    pub recording_pending: bool,
    pub recording_seconds: u64,
    pub recording_message: Option<String>,
}
// Use the same proxy rules as the playlist downloader. Do not expose proxy
// credentials to libmpv or send local files / LAN TV traffic to an HTTP proxy.
pub(crate) fn media_proxy(
    url: &reqwest::Url,
    matcher: &hyper_util::client::proxy::matcher::Matcher,
) -> Option<String> {
    if !matches!(url.scheme(), "http" | "https") || local_host(url) {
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

fn local_host(url: &reqwest::Url) -> bool {
    let host = url
        .host_str()
        .unwrap_or_default()
        .trim_end_matches('.')
        .trim_matches(['[', ']']);
    // IPv4-mapped IPv6 addresses use the same LAN exclusions as plain IPv4.
    match host.parse::<std::net::IpAddr>().map(|ip| ip.to_canonical()) {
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
    }
}

// An empty mpv http-proxy still lets curl consult the inherited environment.
// FFmpeg can explicitly opt out, without changing process-wide proxy settings.
fn inherited_proxy() -> bool {
    ["http_proxy", "https_proxy", "all_proxy"]
        .iter()
        .any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty()))
}

// Keep only fixed categories or a three-digit status. Never retain/forward a
// libmpv log line: even an ordinary open error can echo the entire signed URL.
#[derive(Clone, Copy, Debug, PartialEq)]
enum NetworkFailure {
    Http(u16),
    Dns,
    Tls,
    Timeout,
    Connection,
}
impl NetworkFailure {
    fn classify(prefix: &[u8], line: &str) -> Option<Self> {
        if !matches!(prefix, b"curl" | b"ffmpeg") {
            return None;
        }
        let text = line.to_ascii_lowercase();
        if let Some((_, tail)) = text.split_once("http error ") {
            let status = tail.split_whitespace().next()?.parse::<u16>().ok()?;
            return (400..600).contains(&status).then_some(Self::Http(status));
        }
        if text.contains("resolve host")
            || text.contains("resolve proxy")
            || text.contains("getaddrinfo")
        {
            Some(Self::Dns)
        } else if text.contains("certificate")
            || text.contains("tls")
            || text.contains("ssl")
            || text.contains("schannel")
        {
            Some(Self::Tls)
        } else if text.contains("timed out") || text.contains("timeout") {
            Some(Self::Timeout)
        } else if text.contains("connect")
            || text.contains("server returned nothing")
            || text.contains("empty reply")
        {
            Some(Self::Connection)
        } else {
            None
        }
    }
    fn description(self) -> String {
        match self {
            Self::Http(code) => {
                let hint = match code {
                    401 | 403 => "，请检查频道授权或刷新订阅",
                    404 | 410 => "，请检查频道地址或刷新订阅",
                    407 => "，代理要求身份验证",
                    _ => "",
                };
                format!("服务器返回 HTTP {code}{hint}")
            }
            Self::Dns => "域名解析失败，请检查 DNS 或代理".into(),
            Self::Tls => "安全连接失败，请检查系统时间和证书".into(),
            Self::Timeout => "连接超时，请检查网络或代理".into(),
            Self::Connection => "连接失败或被中断，请检查网络或代理".into(),
        }
    }
}

impl Player {
    pub fn set_property(&mut self, k: &str, v: &str) -> Result<(), String> {
        self.set(k, v)
    }
    fn caption_canvas(&self) -> u32 {
        crate::subtitle_layout::canvas_width(
            self.property("osd-dimensions/aspect").parse().unwrap_or(0.),
        )
    }
    pub fn subtitle_resized(&self) -> bool {
        self.subtitle_canvas
            .is_some_and(|w| w != self.caption_canvas())
    }
    pub fn styled_subtitle(
        &mut self,
        original: &str,
        translation: &str,
        s: &crate::features::Settings,
    ) -> Result<(), String> {
        let width = self.caption_canvas();
        let display = crate::subtitle_layout::render(width, original, translation, s);
        if display.is_empty() {
            self.clear_subtitle();
            return Ok(());
        }
        // show-text uses mpv's private script resolution, not the viewport.
        // A dedicated overlay gives libass the exact coordinates we computed.
        self.command(&[
            "osd-overlay",
            "1",
            "ass-events",
            &display,
            &width.to_string(),
            &crate::subtitle_layout::HEIGHT.to_string(),
        ])?;
        self.subtitle_canvas = Some(width);
        Ok(())
    }
    pub fn clear_subtitle(&mut self) {
        if self.subtitle_canvas.take().is_some() {
            let _ = self.command(&["osd-overlay", "1", "none", ""]);
        }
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
            let request_logs: RequestLogs = *library
                .get(b"mpv_request_log_messages\0")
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
                // Bound frame buffers on software fallback and keep TV scaling cheap.
                ("vd-lavc-threads", "4".into()),
                ("scale", "bilinear".into()),
                ("dscale", "bilinear".into()),
                ("cscale", "bilinear".into()),
                ("interpolation", "no".into()),
                // Unselected subtitle packets are discarded on non-seekable inputs.
                // Decode from file open, but never draw a second set of subtitles.
                ("subs-fallback", "yes".into()),
                ("subs-with-matching-audio", "yes".into()),
                ("sub-visibility", "no".into()),
                ("cache", "yes".into()),
                ("cache-secs", READ_AHEAD.to_string()),
                ("network-timeout", "12".into()),
                ("tls-verify", "yes".into()),
                ("demuxer-termination-timeout", "0".into()),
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
                recorder: Recorder::default(),
                text_track: None,
                subtitle_canvas: None,
                get,
                free,
                destroy,
                wait,
                request_logs,
                network_failure: None,
                transport: "",
                phase: "idle".into(),
                error: None,
                ended: false,
                entry: Entry::Stopped,
                live: false,
                last_seek: None,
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
        self.open(route, None, OpenMode::Regular)
    }
    pub fn load_archive(&mut self, routes: &[Route]) -> Result<(), String> {
        let mut last_error = "没有可用回看线路".to_owned();
        for (i, route) in routes.iter().enumerate() {
            match self.load(route) {
                Ok(()) => {
                    // loadfile only queues an open. Keep alternatives until the
                    // first PLAYBACK_RESTART, never retry a later error or EOF.
                    self.startup_fallback = Some(PendingStart::Archive {
                        remaining: routes[i + 1..].to_vec(),
                        deadline: Instant::now() + Duration::from_secs(12),
                    });
                    return Ok(());
                }
                Err(error) => last_error = error,
            }
        }
        Err(last_error)
    }
    pub fn load_resolved(
        &mut self,
        route: &Route,
        hls: Option<RedirectedHls>,
    ) -> Result<(), String> {
        self.open(route, hls, OpenMode::Live)
    }
    fn open(
        &mut self,
        route: &Route,
        hls: Option<RedirectedHls>,
        mode: OpenMode,
    ) -> Result<(), String> {
        self.startup_fallback = None;
        self.finish_recording();
        vvu3_core::validate_headers(&route.headers)?;
        let headers = route
            .headers
            .iter()
            .map(|(k, v)| format!("{}: {}", k, v.replace('\\', "\\\\").replace(',', "\\,")))
            .collect::<Vec<_>>()
            .join(",");
        let address = hls.as_ref().map_or(route.url.as_str(), |h| &h.url);
        let http = reqwest::Url::parse(address)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"));
        let local = http.as_ref().is_some_and(local_host);
        let direct = local && inherited_proxy();
        let compat = mode == OpenMode::LiveRetry || direct;
        let proxy = http.as_ref().filter(|_| !local).and_then(|url| {
            media_proxy(
                url,
                &hyper_util::client::proxy::matcher::Matcher::from_system(),
            )
        });
        // libmpv opens the root URL; libavformat opens HLS variants and segments.
        // Reset both when changing channels, including a switch to a local file.
        self.set("curl-enabled", if compat { "no" } else { "yes" })?;
        self.set("http-proxy", proxy.as_deref().unwrap_or_default())?;
        let mut lavf = if local {
            "http_proxy=".to_owned()
        } else {
            proxy
                .as_ref()
                .map(|p| format!("http_proxy={p}"))
                .unwrap_or_default()
        };
        self.set("stream-lavf-o", &lavf)?;
        self.transport = match (http.is_some(), direct, compat, proxy.is_some()) {
            (false, ..) => "",
            (_, true, ..) => "局域网直连 · FFmpeg",
            (_, _, true, true) => "兼容 · FFmpeg · 代理",
            (_, _, true, false) => "兼容 · FFmpeg",
            (_, _, false, true) => "默认 · cURL · 代理",
            _ => "默认 · cURL",
        };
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
        // libmpv snapshots these limits when opening the demuxer. They bound
        // retained packets. Unused forward capacity remains available for history.
        // Expand forward read-ahead only when the user actually pauses or rewinds.
        self.network_failure = None;
        self.listen_for_errors(http.is_some());
        let live = mode != OpenMode::Regular && vvu3_core::valid_url(&route.url);
        let cache = format!("cache-pause-initial=no,cache-secs={READ_AHEAD},demuxer-hysteresis-secs=0,demuxer-max-bytes={}MiB,demuxer-max-back-bytes=16MiB,demuxer-seekable-cache=yes,demuxer-donate-buffer=yes", live_budget_mib());
        if let Some(hls) = hls {
            // Per-file options: a channel switch must restore native probing for
            // local files, replays, and unrecognized or complex playlists.
            // Skipping discovery can play H.264/AAC but leave the demuxer
            // without dimensions / sample rate. Then dump-cache cannot write
            // a header, even if captions are enabled long after the first frame.
            let start = format!("{cache},{LIVE_PROBE}");
            if self
                .command(&["loadfile", &hls.url, "replace", "-1", &start])
                .is_err()
            {
                return self.open(route, None, OpenMode::LiveOriginal);
            }
            self.startup_fallback = Some(PendingStart::Hls {
                original: route.clone(),
                refresh: matches!(hls.kind, HlsKind::ShortRanges)
                    .then(|| (Instant::now() + PREROLL_LIMIT, hls.url)),
            });
        } else if live {
            // Bound startup analysis, not read-ahead, keyframe wait or network
            // timeout. Keep libavformat track discovery for audio and subtitles.
            let fast_live = mode == OpenMode::Live
                && !compat
                && http.as_ref().is_some_and(|url| {
                    let path = url.path().to_ascii_lowercase();
                    path.ends_with(".m3u8") || path.ends_with(".ts")
                });
            if fast_live {
                let start = format!("{cache},{LIVE_PROBE}");
                if self
                    .command(&["loadfile", &route.url, "replace", "-1", &start])
                    .is_err()
                {
                    self.command(&["loadfile", &route.url, "replace", "-1", &cache])?;
                }
            } else {
                self.command(&["loadfile", &route.url, "replace", "-1", &cache])?;
            }
            if !compat && http.is_some() {
                self.startup_fallback = Some(PendingStart::Http(route.clone()));
            }
        } else {
            self.command(&["loadfile", &route.url, "replace"])?;
        }
        self.entry = Entry::Waiting(self.property("playlist/0/id").parse().unwrap_or(0));
        self.live = live;
        self.last_seek = None;
        self.phase = "loading".into();
        self.error = None;
        self.ended = false;
        Ok(())
    }
    // Select a real text track, not a bitmap track. Keep it decoded but hide
    // mpv's own rendering while the styled bilingual overlay owns the screen.
    pub fn prefer_text(&mut self) -> bool {
        let current = self.property("sid");
        // Selecting a new demuxer stream interrupts an active dump. A track
        // suspended for Matroska compatibility is restored when it closes.
        if self.recording() && self.text_track.is_some() {
            return true;
        }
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
        if self.recording() && id != current {
            return false;
        }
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
            interrupted: None,
        });
        self.cancel_excerpt();
        true
    }
    pub fn native_line(&mut self, position: f64) -> Option<NativeLine> {
        let line = self.read_native_line();
        // A non-seekable source cannot resend a subtitle packet when the
        // track returns. Retain only the interrupted cue until its own end.
        let interrupted = &mut self.text_track.as_mut()?.interrupted;
        if line.is_some()
            || !interrupted.as_ref().is_some_and(|c| {
                c.start.is_some_and(|start| start <= position)
                    && c.end
                        .is_some_and(|end| position < end && end - position < 3600.)
            })
        {
            *interrupted = None;
        }
        line.or_else(|| interrupted.clone())
    }
    fn read_native_line(&self) -> Option<NativeLine> {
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
            if let Some(previous) = track.previous.filter(|sid| !self.recorder.defer_sid(sid)) {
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
        self.clear_subtitle();
    }
    // Read only what the current player has already demuxed. Never open a
    // second channel connection or request more playback buffering for ASR.
    pub fn cache_time(&self) -> Option<f64> {
        self.property("demuxer-cache-time").parse().ok()
    }
    pub fn excerpt_pending(&self) -> bool {
        self.dump.is_some() || self.recording()
    }
    // mpv copies the command arguments. Completion is consumed by whichever
    // reader drains the player's event queue, not by holding the model mutex.
    pub fn begin_excerpt(&mut self, start: f64, clip: Excerpt) -> Result<(), String> {
        if self.excerpt_pending() {
            return Err("正在等待上一段缓存释放".into());
        }
        if !start.is_finite() || !clip.end.is_finite() || !(0.0..=8.0).contains(&(clip.end - start))
        {
            return Err("音频片段时间无效".into());
        }
        if self.property("audio-codec").is_empty() {
            return Err("正在等待音轨".into());
        }
        self.dump_async(clip.token, start, &clip.end.to_string(), &clip.path)?;
        self.dump = Some(Dump {
            clip,
            started: Instant::now(),
            result: None,
            cancelled: false,
        });
        Ok(())
    }
    fn dump_async(&self, token: u64, start: f64, end: &str, path: &Path) -> Result<(), String> {
        let args = [
            "dump-cache",
            &start.max(0.0).to_string(),
            end,
            &path.to_string_lossy(),
        ]
        .map(CString::new)
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "保存路径无效")?;
        let mut pointers: Vec<_> = args.iter().map(|s| s.as_ptr()).collect();
        pointers.push(std::ptr::null());
        if unsafe { (self.command_async)(self.context, token, pointers.as_ptr()) } < 0 {
            return Err("无法请求播放缓存".into());
        }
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
    pub fn started(&self) -> bool {
        self.entry == Entry::Current && self.phase == "playing"
    }
    fn enable_timeshift(&mut self) -> Result<(), String> {
        // This property is file-local (set in loadfile). Keep fetching the
        // single live feed even after a pause is resumed behind the edge.
        self.set("cache-secs", &(HISTORY_SECONDS + 15.).to_string())
    }
    fn seek_by(&mut self, delta: f64) -> Result<(), String> {
        self.drain_events();
        if !self.started() {
            return Err("请等待媒体起播".into());
        }
        // A previous accurate seek can still be decoding its first GOP. Chain
        // rapid taps from its requested position, not the old displayed PTS.
        let position = self
            .last_seek
            .filter(|(at, _)| at.elapsed() < Duration::from_millis(800))
            .map(|(_, t)| t)
            .unwrap_or_else(|| self.position());
        // A rolling HLS/TS stream may report a positive, growing duration.
        // Only session type and mpv's actual seekable ranges describe its DVR.
        let target = if self.live {
            serde_json::from_str::<CacheState>(&self.property("demuxer-cache-state"))
                .ok()
                .and_then(|cache| cache.target(position, delta))
                .ok_or(if delta < 0.0 {
                    "已到可回退的最早时刻"
                } else {
                    "已到直播最新时刻"
                })?
        } else {
            let duration = self
                .property("duration")
                .parse::<f64>()
                .unwrap_or(f64::INFINITY);
            (position + delta).max(0.0).min(duration)
        };
        self.finish_recording();
        if self.live && delta < 0.0 {
            self.enable_timeshift()?;
        }
        self.command(&["seek", &target.to_string(), "absolute+exact"])?;
        self.last_seek = Some((Instant::now(), target));
        Ok(())
    }
    pub fn control(&mut self, action: &str, value: f64) -> Result<(), String> {
        match action {
            "pause" => {
                self.finish_recording();
                let mut wake = false;
                if self.live && self.property("pause") != "yes" {
                    // If prefetch already went to sleep, changing cache-secs
                    // alone cannot wake it while the clock is paused. Only
                    // nudge a full, seekable cache, never a network seek.
                    wake = self.property("demuxer-cache-idle") == "yes"
                        && self
                            .cache_time()
                            .is_some_and(|t| t - self.position() >= f64::from(READ_AHEAD));
                    self.enable_timeshift()?;
                }
                self.command(&["cycle", "pause"])?;
                if wake {
                    let _ = self.command(&["seek", "0", "relative+exact"]);
                }
                Ok(())
            }
            "mute" => self.command(&["cycle", "mute"]),
            "volume" => self.set("volume", &value.clamp(0.0, 100.0).to_string()),
            "seek" => self.seek_by(value),
            "stop" => {
                self.startup_fallback = None;
                self.finish_recording();
                self.cancel_excerpt();
                self.command(&["stop"])?;
                self.entry = Entry::Stopped;
                self.listen_for_errors(false);
                self.transport = "";
                self.network_failure = None;
                self.last_seek = None;
                self.clear_captions();
                self.phase = "idle".into();
                self.error = None;
                self.ended = false;
                Ok(())
            }
            _ => Err("不支持的播放操作".into()),
        }
    }
    pub fn audio_language(&self) -> String {
        self.property("current-tracks/audio/lang")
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
    fn listen_for_errors(&self, enable: bool) {
        let level = if enable { c"warn" } else { c"no" };
        unsafe { (self.request_logs)(self.context, level.as_ptr()) };
    }
    fn recover_startup(&mut self, now: Instant) {
        let Some(pending) = self.startup_fallback.as_ref() else {
            return;
        };
        let deadline = match pending {
            PendingStart::Http(_) => None,
            PendingStart::Hls { refresh, .. } => refresh.as_ref().map(|(time, _)| *time),
            PendingStart::Archive {
                remaining,
                deadline,
            } => (!remaining.is_empty()).then_some(*deadline),
        };
        match self.phase.as_str() {
            "failed" => {}
            // An empty archive is not a successfully finished programme.
            "idle" if self.ended && matches!(pending, PendingStart::Archive { .. }) => {}
            "loading" if deadline.is_some_and(|d| now >= d) => {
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
        let result = match self.startup_fallback.take().unwrap() {
            // Retry the original, including headers, proxy and timeshift. Do
            // not use the short probe or arm another retry on this attempt.
            PendingStart::Http(route) => self.open(&route, None, OpenMode::LiveRetry),
            PendingStart::Archive { remaining, .. } => self.load_archive(&remaining),
            PendingStart::Hls { original, refresh } => {
                // A stalled window gets one refresh; a real open error still
                // gets the original. The media retry cannot arm another refresh.
                let retry = if self.phase == "loading" {
                    refresh.map(|(_, url)| RedirectedHls {
                        url,
                        kind: HlsKind::Media,
                    })
                } else {
                    None
                };
                match retry {
                    Some(hls) => self.load_resolved(&original, Some(hls)),
                    None => self.open(&original, None, OpenMode::LiveOriginal),
                }
            }
        };
        if let Err(error) = result {
            self.phase = "failed".into();
            self.ended = false;
            self.error = Some(error);
        }
    }
    // The decoder is reused after stop; an allocated handle alone does not
    // mean there is a local file playing outside a source's subtitle policy.
    pub fn has_media(&self) -> bool {
        matches!(self.phase.as_str(), "playing" | "loading")
    }
    fn drain_events(&mut self) {
        // mpv prioritizes regular events over logs. A fast 403, for example,
        // queues END_FILE *before* the HTTP status. Keep a copy (the pointer
        // expires on the next wait) and decide only after draining both queues.
        let mut finished = None;
        for _ in 0..100 {
            unsafe {
                let event = (self.wait)(self.context, 0.0);
                if event.is_null() || (*event).id == 0 {
                    break;
                }
                match (*event).id {
                    2 if self.recording() && !(*event).data.is_null() => {
                        let msg = &*(*event).data.cast::<LogMessage>();
                        if !msg.prefix.is_null()
                            && CStr::from_ptr(msg.prefix).to_bytes() == b"recorder"
                        {
                            self.recorder.failed = true;
                        }
                    }
                    2 if self.entry == Entry::Current
                        && self.phase == "loading"
                        && !(*event).data.is_null() =>
                    {
                        // MPV_EVENT_LOG_MESSAGE pointers expire at the next wait.
                        let msg = &*(*event).data.cast::<LogMessage>();
                        if !msg.prefix.is_null()
                            && !msg.text.is_null()
                            && !matches!(self.network_failure, Some(NetworkFailure::Http(_)))
                        {
                            if let Some(hint) = NetworkFailure::classify(
                                CStr::from_ptr(msg.prefix).to_bytes(),
                                &CStr::from_ptr(msg.text).to_string_lossy(),
                            ) {
                                self.network_failure = Some(hint);
                            }
                        }
                    }
                    5 => {
                        // MPV_EVENT_COMMAND_REPLY
                        if self.recorder.reply((*event).userdata, (*event).error) {
                            continue;
                        }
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
                        // mpv_event_start_file starts with int64_t playlist_entry_id.
                        if (*event).data.is_null()
                            || !self.entry.start(*(*event).data.cast::<i64>())
                        {
                            continue;
                        }
                        finished = None;
                        self.phase = "loading".into();
                        self.ended = false;
                        self.error = None;
                    }
                    // FILE_LOADED (8) only means tracks are known. Until the
                    // decoder finishes preroll the user is still connecting.
                    21 if self.entry == Entry::Current => {
                        finished = None;
                        self.startup_fallback = None;
                        if !self.recording() {
                            self.listen_for_errors(false);
                        }
                        self.network_failure = None;
                        self.phase = "playing".into();
                    }
                    7 if self.entry == Entry::Current => {
                        finished = (*event).data.cast::<EndFile>().as_ref().copied();
                    }
                    _ => {}
                }
            }
        }
        if let Some(end) = finished {
            self.finish_recording();
            self.listen_for_errors(false);
            self.ended = end.reason == 0;
            if matches!(self.startup_fallback, Some(PendingStart::Http(_)))
                && !end.retry_http(self.network_failure)
            {
                self.startup_fallback = None;
            }
            if end.reason == MPV_END_FILE_REASON_ERROR {
                self.phase = "failed".into();
                self.error = Some(end.message(self.network_failure));
            } else {
                self.phase = "idle".into();
            }
        }
        if self.recorder.finished() {
            self.finish_recording();
        } else if self.recorder.pending() {
            self.advance_recording();
        }
        self.recover_startup(Instant::now());
    }
    pub fn position(&self) -> f64 {
        self.property("time-pos").parse().unwrap_or(0.)
    }
    // Caption polling should not query codecs, dimensions, drop counts and sound.
    pub fn caption_clock(&mut self) -> Playback {
        self.drain_events();
        Playback {
            phase: self.phase.clone(),
            position: self.position(),
            paused: self.property("pause") == "yes",
            buffering: self.property("paused-for-cache") == "yes",
            ended: self.ended,
            ..Default::default()
        }
    }
    pub fn status(&mut self) -> Playback {
        self.drain_events();
        let number = |k| self.property(k).parse::<f64>().unwrap_or(0.0);
        // Preroll polls run at frame cadence. Avoid synchronous queries for
        // fields that cannot be displayed until playback has started.
        if !self.started() {
            return Playback {
                phase: self.phase.clone(),
                error: self.error.clone(),
                paused: self.phase == "loading" && self.property("pause") == "yes",
                volume: number("volume"),
                muted: self.property("mute") == "yes",
                transport: self.transport,
                ended: self.ended,
                recording_message: self.recorder.message.clone(),
                ..Default::default()
            };
        }
        Playback {
            phase: self.phase.clone(),
            error: self.error.clone(),
            position: number("time-pos"),
            duration: number("duration"),
            paused: self.property("pause") == "yes",
            volume: number("volume"),
            muted: self.property("mute") == "yes",
            transport: self.transport,
            hwdec: self.property("hwdec-current"),
            codec: self.property("video-codec"),
            width: number("width"),
            height: number("height"),
            dropped: number("decoder-frame-drop-count"),
            buffering: self.property("paused-for-cache") == "yes",
            recording: self.recording(),
            recording_pending: self.recorder.pending(),
            recording_seconds: self.recorder.elapsed(),
            recording_message: self.recorder.message.clone(),
            // Status also has non-UI readers (captions, diagnostics). Keep EOF
            // visible until stop or the next file instead of consuming it here.
            ended: self.ended,
        }
    }
}
impl Drop for Player {
    fn drop(&mut self) {
        self.finish_recording();
        unsafe { (self.destroy)(self.context) }
    }
}

#[cfg(test)]
mod network_tests {
    use super::media_proxy;
    use hyper_util::client::proxy::matcher::Matcher;
    #[test]
    fn only_transport_open_failures_can_retry() {
        use super::{EndFile, NetworkFailure as Failure};
        let failed = EndFile {
            reason: 4,
            error: -13,
        };
        assert!(failed.retry_http(None));
        assert!(failed.retry_http(Some(Failure::Connection)));
        for code in [401, 403, 404, 407, 429, 503] {
            assert!(!failed.retry_http(Some(Failure::Http(code))));
        }
        for (reason, error) in [(0, 0), (2, 0), (5, 0), (4, -14), (4, -15), (4, -17)] {
            assert!(!EndFile { reason, error }.retry_http(None));
        }
    }
    #[test]
    fn network_errors_never_echo_log_contents() {
        use super::NetworkFailure as Failure;
        for (text, expected) in [
            ("HTTP error 403", Failure::Http(403)),
            ("http: HTTP error 404 Not Found", Failure::Http(404)),
            ("tcp: Failed to resolve hostname", Failure::Dns),
            ("TLS certificate verification failed", Failure::Tls),
            ("Connection timed out", Failure::Timeout),
            ("Server returned nothing", Failure::Connection),
        ] {
            let line = format!("{text} https://fixture.test/channel?private=example");
            let hint = Failure::classify(b"ffmpeg", &line).unwrap();
            assert_eq!(hint, expected);
            assert!(!hint.description().contains("fixture"));
            assert!(!hint.description().contains("private"));
            assert!(Failure::classify(b"stream", &line).is_none());
        }
        assert!(Failure::classify(b"curl", "HTTP error 404999").is_none());
    }
    #[test]
    fn previous_stream_events_cannot_reveal_the_new_host() {
        use super::Entry;
        let mut entry = Entry::Waiting(41);
        assert!(!entry.start(39));
        assert!(entry != Entry::Current);
        assert!(entry.start(41));
        assert!(entry == Entry::Current);
        assert!(!Entry::Stopped.start(42));
    }
    #[test]
    fn live_seek_uses_the_moving_thirty_minute_window_and_real_cache_bounds() {
        use super::{CacheState, SeekRange};
        let mut cache = CacheState {
            ranges: vec![SeekRange {
                start: 0.,
                end: 3600.,
            }],
        };
        let mut pos = 3600.;
        for _ in 0..120 {
            pos = cache.target(pos, -15.).unwrap();
        }
        assert_eq!(pos, 1800.);
        assert_eq!(cache.target(pos, -15.), None);
        assert_eq!(cache.target(pos, 15.), Some(1815.));
        assert_eq!(cache.target(3598., 15.), Some(3599.75));
        assert_eq!(cache.target(3600., 15.), None);
        cache.ranges[0].start = 3593.;
        assert_eq!(cache.target(3599., -15.), Some(3593.));
        cache.ranges.push(SeekRange {
            start: 100.,
            end: 200.,
        });
        assert_eq!(cache.target(3593., -15.), None);
        cache.ranges.clear();
        assert_eq!(cache.target(0., -15.), None);
    }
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
            net::TcpListener,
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

        // A local WAV wouldn't exercise the .m3u8 fast path. Hold the HTTP
        // request open and inspect the original's actual per-file options.
        let sink = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        sink.set_nonblocking(true).unwrap();
        let live = Route {
            url: format!(
                "http://{}/original.m3u8?quality=hd",
                sink.local_addr().unwrap()
            ),
            ..Default::default()
        };
        let default_probe = player.property("demuxer-lavf-analyzeduration");
        let default_decoder = player.property("vd-lavc-o");
        assert!(!default_probe.is_empty());
        player.load_resolved(&live, Some(missing())).unwrap();
        let start = Instant::now();
        let _connection = loop {
            assert_ne!(player.status().phase, "failed");
            match sink.accept() {
                Ok((connection, _)) => break connection,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => panic!("{e}"),
            }
            assert!(
                start.elapsed() < Duration::from_secs(8),
                "no original request"
            );
            std::thread::sleep(Duration::from_millis(25));
        };
        assert_eq!(
            player.property("demuxer-lavf-analyzeduration"),
            default_probe
        );
        assert_eq!(player.property("vd-lavc-o"), default_decoder);
        assert_eq!(player.property("demuxer-lavf-probe-info"), "auto");
        player.control("stop", 0.0).unwrap();
        player.load_resolved(&original, Some(missing())).unwrap();
        player.control("stop", 0.0).unwrap();
        assert!(player.startup_fallback.is_none());
    }
    #[cfg(windows)]
    #[test]
    fn archive_watchdog_respects_pause_stop_replacement_and_success() {
        use super::{PendingStart, Player, Route};
        use std::{
            net::TcpListener,
            path::Path,
            time::{Duration, Instant},
        };
        let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("../runtime");
        let mut player = Player::new(&runtime.join("libmpv-2.dll"), 0).unwrap();
        player.set_property("ao", "null").unwrap();
        let sink = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let valid = Route {
            url: runtime
                .join("test-greeting.wav")
                .to_string_lossy()
                .into_owned(),
            ..Default::default()
        };
        let stalled = Route {
            url: format!("http://{}/archive.m3u8", sink.local_addr().unwrap()),
            ..Default::default()
        };
        let choices = [stalled, valid.clone()];
        let future = Instant::now() + Duration::from_secs(60);
        player.load_archive(&choices).unwrap();
        player.set_property("pause", "yes").unwrap();
        player.recover_startup(future);
        assert!(
            matches!(&player.startup_fallback, Some(PendingStart::Archive {remaining, ..}) if remaining.len() == 1)
        );
        player.control("stop", 0.0).unwrap();
        player.recover_startup(future);
        assert!(player.startup_fallback.is_none() && !player.has_media());
        player.load_archive(&choices).unwrap();
        player.load(&valid).unwrap();
        assert!(player.startup_fallback.is_none());
        player.control("stop", 0.0).unwrap();
        player.load_archive(&choices).unwrap();
        player.recover_startup(future);
        assert!(
            matches!(&player.startup_fallback, Some(PendingStart::Archive {remaining, ..}) if remaining.is_empty())
        );
        let started = Instant::now();
        while player.status().position < 0.1 {
            assert!(
                started.elapsed() < Duration::from_secs(8),
                "archive retry did not play"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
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
            p.startup_fallback.as_ref().is_some_and(|s| {
                matches!(
                    s,
                    super::PendingStart::Hls {
                        refresh: Some(_),
                        ..
                    }
                )
            })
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
    #[cfg(windows)]
    #[test]
    fn compatible_open_keeps_tls_and_stop_or_new_file_resets_the_transport() {
        use super::{OpenMode, Player, Route};
        use std::{net::TcpListener, path::Path};
        let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("../runtime");
        let mut player = Player::new(&runtime.join("libmpv-2.dll"), 0).unwrap();
        player.set_property("ao", "null").unwrap();
        let sink = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let route = Route {
            url: format!("https://{}/stream", sink.local_addr().unwrap()),
            ..Default::default()
        };
        player.load_resolved(&route, None).unwrap();
        player.control("stop", 0.).unwrap();
        assert!(player.startup_fallback.is_none());
        player.open(&route, None, OpenMode::LiveRetry).unwrap();
        assert_eq!(player.property("curl-enabled"), "no");
        assert_eq!(player.property("tls-verify"), "yes");
        assert!(player.startup_fallback.is_none());
        player
            .load(&Route {
                url: runtime
                    .join("test-greeting.wav")
                    .to_string_lossy()
                    .into_owned(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(player.property("curl-enabled"), "yes");
        assert!(player.property("stream-lavf-o").is_empty());
        assert!(player.property("demuxer-lavf-o").is_empty());
        assert!(player.transport.is_empty());
        player.control("stop", 0.).unwrap();
    }
    #[test]
    fn proxy_matches_remote_streams_and_exclusions() {
        let m = Matcher::builder()
            .https("http://127.0.0.1:9876")
            .no("direct.test")
            .build();
        assert_eq!(
            media_proxy(&"https://tv.test/live.m3u8?x=1".parse().unwrap(), &m).as_deref(),
            Some("http://127.0.0.1:9876")
        );
        for url in [
            "http://tv.test/live",
            "https://127.0.0.1/test",
            "https://[::1]/",
            "https://[::ffff:127.0.0.1]/",
            "https://[::ffff:c0a8:102]/live.m3u8",
            "https://iptv.local./live.ts",
            "https://tv.localhost./",
            "https://192.168.1.1/PLTV",
            "https://direct.test/",
            "file:///movie.mp4",
            "udp://239.1.1.1:1234",
        ] {
            assert!(media_proxy(&url.parse().unwrap(), &m).is_none(), "{url}");
        }
        assert!(media_proxy(&"https://[::ffff:8.8.8.8]/".parse().unwrap(), &m).is_some());
    }
}
