//! Record the selected packets on the existing demuxer. mpv has just one
//! dump-cache slot, shared with speech excerpts, even across async commands.
use super::{CacheState, Player, READ_AHEAD};
use std::{
    fs::{self, File},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

// Never mistake an old completion (including an ASR reply) for the next file.
static NEXT_RECORDING: AtomicU64 = AtomicU64::new(1 << 63);

struct Capture {
    token: u64,
    path: PathBuf,
    start: f64,
    from_edge: bool,
    started: Instant,
    previous_cache: String,
    previous_sid: Option<String>,
    expanded: bool,
    submitted: bool,
    complete: bool,
}

#[derive(Default)]
pub(super) struct Recorder {
    active: Option<Capture>,
    pub(super) failed: bool,
    pub(super) message: Option<String>,
}

impl Recorder {
    pub(super) fn reply(&mut self, token: u64, error: i32) -> bool {
        let Some(active) = self.active.as_mut().filter(|r| r.token == token) else {
            return false;
        };
        active.complete = true;
        self.failed |= error < 0;
        true
    }

    pub(super) fn finished(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|r| r.complete || self.failed)
    }

    pub(super) fn elapsed(&self) -> u64 {
        self.active
            .as_ref()
            .map_or(0, |r| r.started.elapsed().as_secs())
    }

    pub(super) fn pending(&self) -> bool {
        self.active.as_ref().is_some_and(|r| !r.submitted)
    }

    pub(super) fn defer_sid(&mut self, sid: &str) -> bool {
        if let Some(capture) = &mut self.active {
            capture.previous_sid = Some(sid.to_owned());
            return true;
        }
        false
    }
}

// mpv also writes the selected subtitle track. In particular mov_text and
// broadcast closed captions cannot be muxed into Matroska by this build.
fn incompatible_subtitle(codec: &str) -> bool {
    !matches!(
        codec,
        "" | "subrip"
            | "srt"
            | "ass"
            | "ssa"
            | "webvtt"
            | "dvd_subtitle"
            | "dvb_subtitle"
            | "hdmv_pgs_subtitle"
    )
}

// A header alone can exceed 1 KiB and mpv still reports success. Inspect
// small outputs for a Matroska Cluster before replacing a clip or claiming
// success. Leave large or unreadable files intact.
fn header_only(path: &Path, len: u64) -> bool {
    len == 0
        || (len <= 64 * 1024
            && fs::read(path).is_ok_and(|bytes| {
                bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3])
                    && !bytes.windows(4).any(|w| w == [0x1f, 0x43, 0xb6, 0x75])
            }))
}

#[cfg(windows)]
fn timestamp() -> String {
    let mut time = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut time) };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}-{:03}",
        time.wYear,
        time.wMonth,
        time.wDay,
        time.wHour,
        time.wMinute,
        time.wSecond,
        time.wMilliseconds
    )
}

#[cfg(not(windows))]
fn timestamp() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .to_string()
}

// mpv overwrites the requested file. Only ever give it a file we just
// reserved, never a channel name, a remote title or a path from the WebView.
fn reserve(dir: &Path, stamp: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|_| "无法创建录像目录，请检查写入权限")?;
    for i in 0..100 {
        let suffix = if i == 0 {
            String::new()
        } else {
            format!("-{i}")
        };
        let path = dir.join(format!("VvU3-{stamp}{suffix}.mkv"));
        match File::create_new(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(_) => return Err("无法创建录像文件，请检查磁盘空间和写入权限".into()),
        }
    }
    Err("录像文件重名，请稍后重试".into())
}

impl Player {
    pub fn recording(&self) -> bool {
        self.recorder.active.is_some()
    }

    pub fn start_recording(&mut self, dir: &Path) -> Result<(), String> {
        self.drain_events();
        if self.recording() {
            return Err("正在录制中".into());
        }
        if !self.started() || self.property("pause") == "yes" {
            return Err("请先播放视频再录制".into());
        }
        if self.property("current-tracks/video/id").is_empty()
            || self.property("current-tracks/video/albumart") == "yes"
            || self.property("current-tracks/audio/id").is_empty()
        {
            return Err("录制需要同时有画面和声音".into());
        }
        let path = reserve(dir, &timestamp())?;
        let token = NEXT_RECORDING.fetch_add(1, Ordering::Relaxed);
        let previous_cache = self.property("cache-secs");
        let position = self.position();
        // Dumping a long timeshift backlog synchronously freezes playback.
        // In that case record the incoming live signal from the live edge.
        let (start, from_edge) = match self.cache_time() {
            Some(edge) if self.live && edge > position + f64::from(READ_AHEAD) + 2. => {
                (edge - 2., true)
            }
            _ => (position, false),
        };
        self.cancel_excerpt();
        let previous_sid = incompatible_subtitle(&self.property("current-tracks/sub/codec"))
            .then(|| self.property("options/sid"));
        if previous_sid.is_some() {
            let line = self.read_native_line();
            if self.set("sid", "no").is_err() {
                let _ = fs::remove_file(path);
                return Err("无法暂时关闭不兼容的字幕轨，未开始录制".into());
            }
            if let Some(track) = &mut self.text_track {
                track.interrupted = line;
            }
        }
        let message = format!("正在准备录制 · {}", path.display());
        self.recorder = Recorder {
            active: Some(Capture {
                token,
                path,
                start,
                from_edge,
                started: Instant::now(),
                previous_cache,
                previous_sid,
                expanded: false,
                submitted: false,
                complete: false,
            }),
            message: Some(message),
            failed: false,
        };
        self.advance_recording();
        if !self.recording() {
            return Err(self.recorder.message.clone().unwrap_or_default());
        }
        Ok(())
    }

    // Starting dump-cache before the first complete GOP can produce a
    // header-only file or lose the opening seconds. Keep the requested start
    // and let playback fill the same cache. Never block the UI on a live packet.
    pub(super) fn advance_recording(&mut self) {
        let Some(capture) = self.recorder.active.as_ref().filter(|c| !c.submitted) else {
            return;
        };
        if capture.started.elapsed().as_secs() >= 25 {
            self.finish_recording();
            return;
        }
        if self.dump.is_some() {
            return;
        }
        if serde_json::from_str::<CacheState>(&self.property("demuxer-cache-state"))
            .is_ok_and(|cache| !cache.ranges.iter().any(|r| r.end > capture.start))
        {
            if !capture.from_edge
                && !capture.expanded
                && capture.previous_cache.parse::<f64>().unwrap_or(0.) < 20.
                && self
                    .cache_time()
                    .is_some_and(|t| t >= capture.start + f64::from(READ_AHEAD))
                && self.set("cache-secs", "20").is_ok()
            {
                self.recorder.active.as_mut().unwrap().expanded = true;
            }
            return;
        }
        unsafe { (self.request_logs)(self.context, c"error".as_ptr()) };
        if self
            .dump_async(capture.token, capture.start, "no", &capture.path)
            .is_err()
        {
            self.recorder.failed = true;
            self.finish_recording();
            return;
        }
        let capture = self.recorder.active.as_mut().unwrap();
        capture.submitted = true;
        let what = if capture.from_edge {
            "正在录制直播最新内容"
        } else {
            "录制中"
        };
        let note = if capture.previous_sid.is_some() {
            " · 已暂停不兼容的字幕轨"
        } else {
            ""
        };
        self.recorder.message = Some(format!("{what}{note} · {}", capture.path.display()));
        if !capture.from_edge {
            let _ = self.set("cache-secs", "2");
        }
    }

    // A short clip can fit entirely in the prefetch that existed before the
    // button was pressed. In that case limit its end to the playhead's GOP.
    // Never re-dump a long recording, or replace it with a partial cache.
    fn trim_prefetch(&mut self, capture: &Capture, len: u64) {
        let end = self.position();
        let duration = end - capture.start;
        // If the first GOP exceeded the entire normal cache, a bounded
        // second dump would cut audio many seconds before the video.
        if capture.from_edge
            || capture.expanded
            || !(0.5..=12.).contains(&duration)
            || !(1024..=32 * 1024 * 1024).contains(&len)
            || !self.cache_time().is_some_and(|edge| edge > end + 2.5)
        {
            return;
        }
        let Ok(cache) = serde_json::from_str::<CacheState>(&self.property("demuxer-cache-state"))
        else {
            return;
        };
        if !cache
            .ranges
            .iter()
            .any(|r| r.start <= capture.start && r.end >= end)
        {
            return;
        }
        let clip = capture.path.with_extension("trim.mkv");
        if File::create_new(&clip).is_err() {
            return;
        }
        if self
            .command(&[
                "dump-cache",
                &capture.start.to_string(),
                &end.to_string(),
                &clip.to_string_lossy(),
            ])
            .is_ok()
            && clip
                .metadata()
                .is_ok_and(|f| (1024..len).contains(&f.len()) && !header_only(&clip, f.len()))
            && fs::rename(&clip, &capture.path).is_ok()
        {
            return;
        }
        let _ = fs::remove_file(clip);
    }

    pub fn finish_recording(&mut self) {
        let Some(capture) = self.recorder.active.take() else {
            return;
        };
        // An empty output synchronously closes the muxer and writes its trailer
        // before a stop, seek, handover or another dump can replace this one.
        if capture.submitted
            && !capture.complete
            && self.command(&["dump-cache", "no", "no", ""]).is_err()
        {
            unsafe { (self.abort)(self.context, capture.token) };
            self.recorder.failed = true;
        }
        self.listen_for_errors(false);
        let len = capture.path.metadata().map_or(0, |m| m.len());
        let empty = header_only(&capture.path, len);
        if !empty && !capture.complete && !self.recorder.failed {
            self.trim_prefetch(&capture, len);
        }
        if let Some(sid) = capture.previous_sid {
            let _ = self.set("sid", &sid);
        }
        let _ = self.set("cache-secs", &capture.previous_cache);
        let name = capture.path.display();
        self.recorder.message = Some(if empty {
            let _ = fs::remove_file(&capture.path);
            if self.recorder.failed {
                "录制失败，请检查节目格式、目录权限和磁盘空间".into()
            } else {
                "未录到完整画面，请等待视频关键帧后重试".into()
            }
        } else if self.recorder.failed || len < 1024 {
            format!("录像可能不完整，请检查文件 {name}")
        } else {
            format!("录像已保存 · {name}")
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_muxer_output_is_not_a_recording() {
        let tmp = std::env::temp_dir().join(format!("vvu3-header-{}.mkv", std::process::id()));
        let mut bytes = vec![0x1a, 0x45, 0xdf, 0xa3];
        bytes.resize(1109, 0);
        fs::write(&tmp, &bytes).unwrap();
        assert!(header_only(&tmp, bytes.len() as u64));
        bytes.extend([0x1f, 0x43, 0xb6, 0x75, 0xff]);
        fs::write(&tmp, &bytes).unwrap();
        assert!(!header_only(&tmp, bytes.len() as u64));
        fs::remove_file(tmp).unwrap();
        assert!(incompatible_subtitle("mov_text"));
        assert!(incompatible_subtitle("eia_608"));
        assert!(!incompatible_subtitle("subrip"));
    }

    #[test]
    fn never_overwrite_an_existing_recording() {
        let dir = std::env::temp_dir().join(format!(
            "vvu3-record-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let first = reserve(&dir, "same").unwrap();
        fs::write(&first, b"original").unwrap();
        let second = reserve(&dir, "same").unwrap();
        assert_ne!(first, second);
        assert_eq!(fs::read(&first).unwrap(), b"original");
        assert!(reserve(&first, "invalid").is_err());
        fs::remove_file(first).unwrap();
        fs::remove_file(second).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn only_matching_command_can_finish_a_capture() {
        let mut recorder = Recorder {
            active: Some(Capture {
                token: 9,
                path: "test.mkv".into(),
                start: 0.,
                from_edge: false,
                started: Instant::now(),
                previous_cache: "8".into(),
                previous_sid: None,
                expanded: false,
                submitted: true,
                complete: false,
            }),
            ..Default::default()
        };
        assert!(!recorder.reply(8, -1));
        assert!(!recorder.finished());
        assert!(recorder.reply(9, -1));
        assert!(recorder.finished() && recorder.failed);
    }
}
