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
        unsafe { (self.request_logs)(self.context, c"error".as_ptr()) };
        // Continuous dumps include the forward buffer. Limit the tail while
        // recording, and restore the viewer's cache policy on every exit.
        if !from_edge {
            let _ = self.set("cache-secs", "2");
        }
        if let Err(error) = self.dump_async(token, start, "no", &path) {
            self.listen_for_errors(false);
            let _ = self.set("cache-secs", &previous_cache);
            let _ = fs::remove_file(path);
            return Err(error);
        }
        self.recorder = Recorder {
            active: Some(Capture {
                token,
                path,
                start,
                from_edge,
                started: Instant::now(),
                previous_cache,
                complete: false,
            }),
            message: from_edge.then(|| "正在录制直播最新内容，时移播放不受影响".into()),
            failed: false,
        };
        Ok(())
    }

    // A short clip can fit entirely in the prefetch that existed before the
    // button was pressed. In that case limit its end to the playhead's GOP.
    // Never re-dump a long recording, or replace it with a partial cache.
    fn trim_prefetch(&mut self, capture: &Capture, len: u64) {
        let end = self.position();
        let duration = end - capture.start;
        if capture.from_edge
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
                .is_ok_and(|f| (1024..len).contains(&f.len()))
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
        if !capture.complete && self.command(&["dump-cache", "no", "no", ""]).is_err() {
            unsafe { (self.abort)(self.context, capture.token) };
            self.recorder.failed = true;
        }
        self.listen_for_errors(false);
        let len = capture.path.metadata().map_or(0, |m| m.len());
        if !capture.complete && !self.recorder.failed {
            self.trim_prefetch(&capture, len);
        }
        let _ = self.set("cache-secs", &capture.previous_cache);
        let name = capture
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        self.recorder.message = Some(if len == 0 {
            let _ = fs::remove_file(&capture.path);
            "未录到音画，请检查来源和磁盘空间".into()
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
