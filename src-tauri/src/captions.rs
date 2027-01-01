//! Live captions: the player, recognizer and translator advance independently.
use crate::{
    ai::LiveWorker,
    features::Settings,
    player::{Excerpt, NativeLine},
    Shared,
};
use serde::Serialize;
use std::{
    fs,
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};
use tauri::State;
use vvu3_core::{translation::isolated_that, AiRequest, SessionKey};

#[derive(Clone, Default, Serialize)]
pub struct CaptionView {
    pub enabled: bool,
    // Retain only the current cue for toggling the original back on. Never
    // serialize hidden text to the WebView in translation-only mode.
    #[serde(skip)]
    cue: Option<DisplayCue>,
    pub preview: bool,
    pub original: String,
    pub translation: String,
    pub translation_error: String,
    pub status: String,
    pub source: String,
    pub media_start: Option<f64>,
    pub media_end: f64,
    pub sequence: u64,
    pub suggested_language: String,
    pub notice: u64,
}
#[derive(Clone)]
struct DisplayCue {
    original: String,
    state: LineState,
}
#[derive(Clone)]
enum LineState {
    Preview,
    Translating,
    OriginalOnly(&'static str),
    Ready,
    Failed(String),
    Unconfigured,
}
impl CaptionView {
    fn present(&mut self, only: bool) {
        let Some(cue) = &self.cue else { return };
        self.preview = !only && matches!(cue.state, LineState::Preview);
        if only {
            self.original.clear();
        } else {
            self.original.clone_from(&cue.original);
        }
        self.status = match &cue.state {
            LineState::Preview if only => "等待译文…",
            LineState::Preview => "本机预览，等待完整语音…",
            LineState::Translating if only => "正在翻译…",
            LineState::Translating => "已显示原文，正在翻译…",
            LineState::OriginalOnly(reason) if only => reason,
            LineState::OriginalOnly(_) | LineState::Ready => "实时字幕已更新",
            LineState::Unconfigured => "请配置文字翻译服务",
            LineState::Failed(error) => error,
        }
        .into();
    }
}

// Serialize redraws with tuning and new cues. Read the saved style under the
// same lock order as draw(), including when a translation finishes mid-save.
pub fn restyle(state: &Shared) {
    let Ok(mut model) = state.model.lock() else {
        return;
    };
    let Some(player) = model.player.as_mut() else {
        return;
    };
    let Ok(style) = state.features.settings.lock() else {
        return;
    };
    let Ok(mut view) = state.captions.view.lock() else {
        return;
    };
    if view.cue.is_none() {
        return;
    }
    let only = style.subtitle_order == "translation_only";
    if only != view.original.is_empty() {
        view.present(only);
    }
    if player
        .styled_subtitle(&view.original, &view.translation, &style)
        .is_err()
    {
        view.status = "字幕绘制失败，请检查字幕样式".into();
    }
}
fn skipped(reason: &str) -> CaptionView {
    // Keep the user's subscription active: polls must not restart ASR, and a
    // settings change or a new station must re-evaluate the language.
    CaptionView {
        enabled: true,
        source: "skipped".into(),
        status: format!("{reason}与目标语言相同，已跳过语音识别和翻译"),
        ..Default::default()
    }
}
#[derive(Default)]
pub struct Captions {
    preload: Mutex<Option<Preload>>,
    token: AtomicU64,
    pub revision: AtomicU64,
    pub view: Mutex<CaptionView>,
}
// A short-lived, unused recognizer for a tune in progress. Never transfer a
// worker that has consumed programme audio or any translation credentials.
pub struct Preload {
    language: String,
    model: String,
    worker: LiveWorker,
    started: Instant,
    _pin: std::sync::Arc<()>,
}
fn speech_only(settings: &Settings) -> Settings {
    let mut speech = settings.clone();
    speech.translate_subtitles = false;
    speech.ai_key.clear();
    speech.ai_endpoint.clear();
    speech.ai_model.clear();
    if speech.asr_mode == "offline" {
        speech.asr_key.clear();
        speech.asr_endpoint.clear();
    }
    speech
}
pub fn preload_local(state: &Shared) -> Option<Preload> {
    let mut speech = {
        let settings = state.features.settings.lock().ok()?;
        // Track language is not available during tuning. With skipping on,
        // defer even the local warm-up until the audio track is known.
        if !settings.translation_ready() || settings.skip_target().is_some() {
            return None;
        }
        speech_only(&settings)
    };
    if speech.asr_mode != "offline" {
        return None;
    }
    if let Some(model) = speech.language_models.get(&speech.asr_language) {
        speech.offline_model = model.clone();
    }
    let pin = crate::models::acquire(state, &speech.offline_model)?;
    let worker = LiveWorker::start(&state.runtime.join("vvu3-ai-engine.exe"), &speech).ok()?;
    Some(Preload {
        language: speech.asr_language,
        model: speech.offline_model,
        worker,
        started: Instant::now(),
        _pin: pin,
    })
}
impl Captions {
    pub fn set_preload(&self, next: Option<Preload>) {
        if let Ok(mut slot) = self.preload.lock() {
            *slot = next;
        }
    }
    pub fn expire_preload(&self, failed: bool) {
        if let Ok(mut slot) = self.preload.lock() {
            if slot
                .as_ref()
                .is_some_and(|p| failed || p.started.elapsed() > Duration::from_secs(25))
            {
                *slot = None;
            }
        }
    }
    fn replace(&self, next: CaptionView) -> u64 {
        let mut view = self.view.lock().unwrap_or_else(|e| e.into_inner());
        let token = self.token.fetch_add(1, Ordering::SeqCst) + 1;
        *view = next;
        token
    }
    pub fn stop(&self) {
        self.set_preload(None);
        self.replace(CaptionView {
            status: "字幕已停止".into(),
            ..Default::default()
        });
    }
    fn active(&self, token: u64) -> bool {
        self.token.load(Ordering::SeqCst) == token
    }
    fn update(&self, token: u64, f: impl FnOnce(&mut CaptionView)) {
        if let Ok(mut view) = self.view.lock() {
            if self.active(token) {
                f(&mut view);
            }
        }
    }
}
#[tauri::command]
pub fn caption_status(state: State<'_, Shared>) -> Result<CaptionView, String> {
    Ok(state
        .captions
        .view
        .lock()
        .map_err(|_| "字幕状态不可用")?
        .clone())
}
#[tauri::command(async)]
pub fn captions_enable(
    state: State<'_, Shared>,
    enabled: bool,
    expected: Option<SessionKey>,
) -> Result<(), String> {
    configure(state.inner(), enabled, false, expected)
}
pub fn refresh(state: &Shared) {
    // Reconfigure only if the user hasn't stopped captions in the meantime.
    let token = state.captions.token.load(Ordering::SeqCst);
    if let Err(error) = configure(state, true, true, None) {
        state.captions.update(token, |v| {
            state.captions.token.fetch_add(1, Ordering::SeqCst);
            *v = CaptionView {
                status: error,
                ..Default::default()
            };
        });
    }
}
fn configure(
    state: &Shared,
    enabled: bool,
    refresh: bool,
    expected: Option<SessionKey>,
) -> Result<(), String> {
    let mut model = state.model.lock().map_err(|_| "播放状态不可用")?;
    if expected.is_some_and(|key| !model.key.accepts(key)) {
        return Ok(());
    }
    let live = state
        .captions
        .view
        .lock()
        .map_err(|_| "字幕状态不可用")?
        .enabled;
    if !enabled {
        state.captions.stop();
        if let Some(p) = &mut model.player {
            p.clear_captions();
        }
        return Ok(());
    }
    if live != refresh {
        return Ok(());
    }
    if !model.subtitles_allowed() {
        return Err("当前直播源未允许字幕，请先在来源配置中开启".into());
    }
    let key = model.key;
    let channel = model
        .playing
        .as_ref()
        .map(|w| w.channel.name.clone())
        .unwrap_or_else(|| "本地媒体".into());
    let p = model.player.as_mut().ok_or("播放内核不可用")?;
    let playback = p.status();
    if playback.phase != "playing" {
        return Err("请先播放频道或媒体，再开启实时字幕".into());
    }
    let mut settings = state
        .features
        .settings
        .lock()
        .map_err(|_| "设置不可用")?
        .clone();
    if let Some(id) = settings.language_models.get(&settings.asr_language) {
        settings.offline_model = id.clone();
    }
    p.clear_captions();
    let native = p.prefer_text();
    let skip = settings.skip_reason(&p.audio_language(), &channel);
    if let Some(reason) = skip {
        state.captions.set_preload(None);
        if !native {
            state.captions.replace(skipped(reason));
            return Ok(());
        }
        // Preserve a real text track with the selected style, but do not enter
        // the translator or the usual speech fallback during a gap.
        settings.translate_subtitles = false;
    }
    if !native {
        settings.check_recognition()?;
    }
    let model_pin = if skip.is_none() && settings.asr_mode == "offline" {
        crate::models::acquire(state, &settings.offline_model)
    } else {
        None
    };
    let local_ready = model_pin.is_some();
    if !native && settings.asr_mode == "offline" && !local_ready {
        return Err("离线模型尚未就绪，请在设置中下载所选模型".into());
    }
    let token = state.captions.replace(CaptionView {
        enabled: true,
        status: if native {
            "等待原生字幕…"
        } else {
            "等待当前播放会话的音频…"
        }
        .into(),
        source: if native {
            "native".into()
        } else {
            settings.asr_mode.clone()
        },
        ..Default::default()
    });
    let warm = state
        .captions
        .preload
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
        .filter(|p| {
            !native
                && local_ready
                && p.model == settings.offline_model
                && p.language == settings.asr_language
        })
        .map(|p| p.worker);
    let session = Session {
        state: state.clone(),
        token,
        key,
        channel,
        skip,
        settings,
        _model_pin: model_pin,
    };
    std::thread::spawn(move || session.run(playback.position, native, local_ready, warm));
    Ok(())
}

// Each lane has at most one request on the wire and one replaceable pending item.
// Neither a full queue nor a dead worker can block the capture loop.
struct Lane<T> {
    worker: Option<LiveWorker>,
    running: Option<(T, Instant)>,
    next: Option<T>,
    failures: u32,
    retry: Instant,
}
impl<T> Default for Lane<T> {
    fn default() -> Self {
        Self {
            worker: None,
            running: None,
            next: None,
            failures: 0,
            retry: Instant::now(),
        }
    }
}
impl<T> Lane<T> {
    fn fail(&mut self) {
        self.failures = (self.failures + 1).min(5);
        self.retry = Instant::now() + Duration::from_secs(1 << (self.failures - 1));
    }
    fn tick(
        &mut self,
        path: &Path,
        settings: &Settings,
        job: impl FnOnce(&T) -> AiRequest,
    ) -> Option<(T, Result<String, String>)> {
        if let Some((_, start)) = &self.running {
            let result = match self.worker.as_ref().unwrap().poll() {
                Ok(None) if start.elapsed() < Duration::from_secs(30) => return None,
                Ok(Some(reply)) if reply.ok => Ok(reply.text),
                Ok(Some(reply)) => Err(reply.error.unwrap_or_else(|| "字幕服务暂时不可用".into())),
                other => {
                    self.worker = None;
                    Err(other.err().unwrap_or_else(|| "字幕服务超时".into()))
                }
            };
            if result.is_err() {
                self.fail();
            } else {
                self.failures = 0;
            }
            return Some((self.running.take().unwrap().0, result));
        }
        if Instant::now() < self.retry {
            return None;
        }
        let item = self.next.take()?;
        let result = (|| {
            if self.worker.is_none() {
                self.worker = Some(LiveWorker::start(path, settings)?);
            }
            self.worker.as_ref().unwrap().submit(job(&item))
        })();
        if let Err(e) = result {
            self.worker = None;
            self.fail();
            return Some((item, Err(e)));
        }
        self.running = Some((item, Instant::now()));
        None
    }
}

struct Session {
    _model_pin: Option<std::sync::Arc<()>>,
    state: Shared,
    token: u64,
    key: SessionKey,
    channel: String,
    skip: Option<&'static str>,
    settings: Settings,
}
#[derive(Clone)]
struct Cue {
    start: Option<f64>,
    native: bool,
    id: u64,
    end: f64,
    text: String,
}
impl Cue {
    fn stale_native(&self, sequence: u64, visible: bool, pos: f64) -> bool {
        self.native && (self.id != sequence || !visible || pos >= self.end)
    }
}
// At most 5.2 s of existing demuxed audio can be prepared. Keep a margin
// for interleaving and incomplete packets, and fall back to the playback
// clock if mpv has no usable cache timestamp.
fn horizon(pos: f64, cache: Option<f64>) -> f64 {
    match cache {
        Some(t) if t.is_finite() && t > pos && t - pos < 120.0 => (t - 0.20).clamp(pos, pos + 5.20),
        _ => pos,
    }
}
// An idle recognizer may try one short read while waiting for a full
// window. Never advance the committed cursor, or crowd out a ready hop.
const PREVIEW: f64 = vvu3_core::LOCAL_PREVIEW_MS as f64 / 1000.0;
fn preview_due(last: f64, available: f64, step: f64, tried: bool) -> bool {
    !tried && available >= last + PREVIEW && available < last + step - 0.25
}
#[derive(Default)]
struct Timeline(std::collections::VecDeque<Prepared>);
struct Prepared {
    cue: Cue,
    awaiting: bool,
    reply: Option<Result<String, String>>,
}
impl Timeline {
    fn find(&mut self, id: u64) -> Option<&mut Prepared> {
        self.0.iter_mut().find(|line| line.cue.id == id)
    }
    // The bounded 5.2s prefetch timeline already holds the full cues. Feed
    // them in order instead of replacing the next line with a future one.
    fn schedule(&self, tx: &mut Lane<Cue>) {
        if tx.next.is_none() {
            tx.next = self
                .0
                .iter()
                .find(|p| {
                    p.awaiting
                        && p.reply.is_none()
                        && !tx.running.as_ref().is_some_and(|(c, _)| c.id == p.cue.id)
                })
                .map(|p| p.cue.clone());
        }
    }
    fn due(&mut self, pos: f64) -> Option<Prepared> {
        let head = self.0.front()?;
        let start = head.cue.start?;
        // Translation can fill in the visible line later. Never delay the
        // original past speech onset, or reveal a prepared pair in silence.
        if pos < start {
            return None;
        }
        self.0.pop_front()
    }
}
// Live closed captions often have an open-ended timestamp and grow by a
// word each frame. Translating every snapshot both charges for duplicates
// and invalidates the previous reply before it can be shown.
#[derive(Default)]
struct Rollup {
    active: bool,
    screen: String,
    pending: String,
    since: f64,
    changed: f64,
}
impl Rollup {
    fn observe(&mut self, line: Option<&NativeLine>, pos: f64) -> Option<String> {
        // Timestamps and line breaks can change on every poll. Allocate only
        // for new words, but still let the unchanged line reach its deadline.
        if let Some(line) = line.filter(|l| {
            !l.text.trim().is_empty()
                && !l.text.split_whitespace().eq(self.screen.split_whitespace())
        }) {
            let text = line.text.split_whitespace().collect::<Vec<_>>().join(" ");
            let delta = rollup_delta(&self.screen, &text);
            if !delta.is_empty() {
                if self.pending.is_empty() {
                    self.since = pos;
                } else if (delta == text || text[..text.len() - delta.len()].ends_with(' '))
                    && delta.starts_with(|c: char| c.is_ascii_alphanumeric())
                {
                    // A partial word can grow in place ("Hel" -> "Hello").
                    self.pending.push(' ');
                }
                self.pending.push_str(delta);
                self.changed = pos;
            }
            self.screen = text;
        }
        if line.is_none() && pos - self.changed > 1.0 {
            self.screen.clear();
        }
        let duration = pos - self.since;
        // Wait for the rest of “That …” rather than billing a one-word fragment.
        if isolated_that(&self.pending) {
            if pos - self.changed >= 1.8 {
                self.pending.clear();
            }
            return None;
        }
        let stopped = self.pending.ends_with(['.', '!', '?', '。', '！', '？']);
        if !self.pending.is_empty()
            && (duration >= 2.8
                || pos - self.changed >= 0.40
                || (stopped && duration >= 0.12)
                || self.pending.chars().count() >= 110)
        {
            return Some(std::mem::take(&mut self.pending));
        }
        None
    }
}
fn rollup_delta<'a>(before: &str, after: &'a str) -> &'a str {
    if let Some(rest) = after.strip_prefix(before) {
        return rest.trim_start();
    }
    // When a row scrolls off, only the suffix of the old screen survives.
    for (i, c) in before.char_indices() {
        if c == ' ' || !c.is_ascii() {
            let suffix = &before[i + c.len_utf8()..];
            if let Some(rest) = after.strip_prefix(suffix) {
                if !suffix.is_empty()
                    && (rest.is_empty()
                        || !suffix.is_ascii()
                        || !rest.starts_with(|c: char| c.is_ascii_alphanumeric()))
                {
                    return rest.trim_start();
                }
            }
        }
    }
    after
}
#[derive(Default)]
struct Languages {
    candidate: String,
    votes: u8,
}
impl Languages {
    fn observe(&mut self, session: &Session, id: u64, detected: &str) {
        if detected.is_empty()
            || session.settings.language_action == "off"
            || session.settings.asr_language.is_empty()
        {
            return;
        }
        if detected == session.settings.asr_language
            || !["en", "ja", "de", "zh", "fr", "es", "ko"].contains(&detected)
        {
            self.votes = 0;
            return;
        }
        if self.candidate != detected {
            self.candidate = detected.into();
            self.votes = 0;
        }
        self.votes += 1;
        if self.votes >= 2 {
            session.state.captions.update(session.token, |view| {
                view.suggested_language = detected.into();
                view.notice = session.token.wrapping_mul(100000).wrapping_add(id);
            });
            self.votes = 0;
        }
    }
}
impl Session {
    fn active(&self) -> bool {
        self.state.captions.active(self.token)
    }
    fn status(&self, text: String) {
        self.state.captions.update(self.token, |v| v.status = text);
    }
    fn record(&self, cue: &Cue, translation: &str) {
        if !self.active()
            || !self
                .state
                .features
                .settings
                .lock()
                .is_ok_and(|s| s.record_captions)
        {
            return;
        }
        crate::journal::append(
            &self.state,
            crate::journal::Row {
                timestamp: crate::features::now(),
                channel: self.channel.clone(),
                position: cue.end,
                original: cue.text.clone(),
                translation: translation.into(),
            },
        );
    }
    fn translate_cue(&self, text: &str) -> bool {
        self.settings.translation_ready()
            && text.chars().any(char::is_alphabetic)
            && !self
                .settings
                .skip_target()
                .is_some_and(|t| t.matches_cue(text))
    }
    fn display(&self, cue: &Cue, translated: Option<Result<&str, &str>>) {
        self.draw(cue, translated, false);
    }
    fn draw(&self, cue: &Cue, translated: Option<Result<&str, &str>>, preview: bool) {
        let Ok(mut model) = self.state.model.lock() else {
            return;
        };
        if !model.key.accepts(self.key) || !self.active() {
            return;
        }
        let Some(player) = model.player.as_mut() else {
            return;
        };
        let position = player.position();
        if (cue.native && position >= cue.end) || position - cue.end > 10.0 {
            return;
        }
        let Ok(style) = self.state.features.settings.lock() else {
            return;
        };
        self.state.captions.update(self.token, |view| {
            // Never resurrect a native line, or replace a newer speech cue.
            if cue.id < view.sequence
                || (cue.native
                    && translated.is_some()
                    && (view.sequence != cue.id || view.cue.is_none()))
            {
                return;
            }
            let translation = translated.and_then(Result::ok).unwrap_or("");
            let only = style.subtitle_order == "translation_only";
            if preview && only {
                return;
            }
            view.sequence = cue.id;
            view.media_start = cue.start;
            view.media_end = cue.end;
            view.translation = translation.into();
            let state = match translated {
                _ if preview => LineState::Preview,
                Some(Err(e)) => LineState::Failed(format!("翻译未完成：{e}")),
                Some(Ok(_)) => LineState::Ready,
                None if self.skip.is_some() => LineState::OriginalOnly("同语种已跳过翻译"),
                None if !self.settings.translate_subtitles => {
                    LineState::OriginalOnly("只显示译文，请开启 AI 字幕翻译")
                }
                None if !self.settings.translation_ready() => LineState::Unconfigured,
                None if self.translate_cue(&cue.text) => LineState::Translating,
                None => LineState::OriginalOnly("等待译文…"),
            };
            view.cue = Some(DisplayCue {
                original: cue.text.clone(),
                state,
            });
            view.present(only);
            if player
                .styled_subtitle(&view.original, translation, &style)
                .is_err()
            {
                view.status = "字幕绘制失败，请检查字幕样式".into();
            }
        });
    }
    fn accept(&self, cue: Cue, tx: &mut Lane<Cue>) {
        let translate = self.translate_cue(&cue.text);
        // Online speech and native lines are already due when accepted.
        self.display(&cue, None);
        if translate {
            if let Some(skipped) = tx.next.replace(cue) {
                self.record(&skipped, "");
            }
        } else {
            self.record(&cue, "");
        }
    }
    fn clear_line(&self, source: &str) {
        let Ok(mut m) = self.state.model.lock() else {
            return;
        };
        if !self.active() || !m.key.accepts(self.key) {
            return;
        }
        if let Some(player) = m.player.as_mut() {
            player.clear_subtitle();
        }
        self.state.captions.update(self.token, |v| {
            v.cue = None;
            v.preview = false;
            v.media_start = None;
            v.original.clear();
            v.translation.clear();
            v.source = source.into();
            v.status = if source == "native" {
                "等待原生字幕…"
            } else {
                "等待语音…"
            }
            .into();
        });
    }
    fn run(self, mut last: f64, mut native: bool, local_ready: bool, warm: Option<LiveWorker>) {
        let cache = self.state.features.dir.join("caption-cache");
        let path = self.state.runtime.join("vvu3-ai-engine.exe");
        let speech = speech_only(&self.settings);
        let mut text = self.settings.clone();
        text.asr_mode = "offline".into();
        text.asr_key.clear();
        text.asr_endpoint.clear();
        let mut asr = Lane::<Excerpt> {
            worker: warm,
            ..Default::default()
        };
        let mut tx = Lane::<Cue>::default();
        let sense = local_ready && speech.offline_model == "sensevoice";
        // Automatic activation follows the first UI poll, not the first audio
        // packet. Preserve the attack and a deterministic first window when
        // tuning from zero. Never rewind a seek or a manual mid-show start.
        if local_ready
            && !native
            && asr.worker.is_some()
            && self.key.epoch == 0
            && (0.0..1.0).contains(&last)
        {
            last = 0.0;
        }
        let mut timeline = Timeline::default();
        let mut previous_pos = last;
        let mut sequence = 0u64;
        let mut languages = Languages::default();
        let mut retry_capture = Instant::now();
        let mut retry_at_clock = false;
        let mut tried_preview = false;
        let mut visible_preview = None;
        let mut pending_preview: Option<Cue> = None;
        let mut speculative = None;
        let mut discard_dump = false;
        let mut check_track = Instant::now();
        let mut has_track = native;
        let mut current: Option<NativeLine> = None;
        let mut rollup = Rollup::default();
        let mut buffered_hops = 0;
        let mut quiet_since = last;
        let mut last_audio = None;
        let mut check_layout = Instant::now();
        let mut paused = false;
        let startup = Instant::now();
        while self.active() {
            let prefetch = local_ready && !native;
            let interval = if paused {
                180
            } else if prefetch && last_audio.is_none() && startup.elapsed() < Duration::from_secs(1)
            {
                // The first cache copy and first inference have separate
                // completions. Avoid adding a full polling period to each.
                12
            } else if prefetch || asr.running.is_some() || tx.running.is_some() {
                40
            } else {
                80
            };
            std::thread::sleep(Duration::from_millis(interval));
            let (playback, dump, line, cached, busy) = {
                let Ok(mut model) = self.state.model.lock() else {
                    break;
                };
                if !self.active() || !model.key.accepts(self.key) {
                    return;
                }
                let Some(player) = model.player.as_mut() else {
                    break;
                };
                let playback = player.caption_clock();
                paused = playback.paused;
                if playback.ended || playback.phase == "failed" {
                    player.clear_captions();
                    break;
                }
                if Instant::now() >= check_track && playback.phase == "playing" {
                    has_track = player.prefer_text();
                    check_track = Instant::now() + Duration::from_secs(2);
                }
                let line = player.native_line(playback.position);
                let resized = Instant::now() >= check_layout && {
                    check_layout = Instant::now() + Duration::from_millis(250);
                    player.subtitle_resized()
                };
                if resized {
                    if let Ok(style) = self.state.features.settings.lock() {
                        self.state.captions.update(self.token, |v| {
                            let _ = player.styled_subtitle(&v.original, &v.translation, &style);
                        });
                    }
                }
                let cached = if prefetch && !paused {
                    player.cache_time()
                } else {
                    None
                };
                (
                    playback,
                    player.take_excerpt(self.token),
                    line,
                    cached,
                    player.excerpt_pending(),
                )
            };
            let pos = playback.position;
            let running = playback.phase == "playing" && !playback.paused;
            // A paused-for-cache flag can coexist with advancing timestamps.
            // For local inference only, the media clock remains authoritative.
            let playing = running && (prefetch || !playback.buffering);
            // Silence between cues is normal. Only fall back on a silent text
            // track when a local model is ready; never upload audio for a gap.
            // Capture may run ahead of playback. Detect seeks against the
            // previous PLAY position, never against the speculative cursor.
            let rewind = pos < previous_pos - 0.5;
            if line.is_some() || rewind {
                quiet_since = pos;
            }
            let use_text =
                has_track && (!local_ready || line.is_some() || pos - quiet_since < 12.0);
            let reset = use_text != native || rewind || (prefetch && pos - previous_pos > 2.5);
            previous_pos = pos;
            if reset {
                discard_dump = busy;
                speculative = None;
                tried_preview = false;
                visible_preview = None;
                pending_preview = None;
                timeline = Timeline::default();
                retry_at_clock = false;
                native = use_text;
                current = None;
                rollup = Rollup::default();
                buffered_hops = 0;
                last = pos;
                last_audio = None;
                asr = Lane::default();
                tx = Lane::default();
                self.clear_line(if native { "native" } else { &speech.asr_mode });
            }
            // Completion can arrive after a track switch/seek. Discard exactly
            // that in-flight copy, never the first clip on the new timeline.
            let skip_dump = reset || discard_dump;
            if !busy {
                discard_dump = false;
            }
            // Treat only the live/indefinite track as a rolling transcript. A
            // normal timed cue still appears and expires at its exact times.
            if native && self.settings.translation_ready() {
                if let Some(end) = line.as_ref().and_then(|c| c.end) {
                    if end - pos > 3600.0 {
                        rollup.active = true;
                    } else if rollup.active && end - pos > 0.7 {
                        rollup = Rollup::default();
                        tx = Lane::default();
                        current = None;
                        last_audio = None;
                    }
                }
            }
            if native && rollup.active {
                current = line;
                if let Some(text) = rollup.observe(current.as_ref(), pos) {
                    sequence += 1;
                    last_audio = Some(pos);
                    self.accept(
                        Cue {
                            start: None,
                            native: false,
                            id: sequence,
                            end: pos,
                            text,
                        },
                        &mut tx,
                    );
                } else if last_audio.is_some_and(|end| pos - end > 7.0) {
                    self.clear_line("native");
                    last_audio = None;
                }
            } else if native {
                if line != current {
                    // Subtitle renderers can adjust cue end times every frame.
                    // Reuse the same job when the visible text has not changed.
                    if let (Some(old), Some(new)) = (&current, &line) {
                        if old.text == new.text {
                            for cue in tx
                                .next
                                .iter_mut()
                                .chain(tx.running.iter_mut().map(|(c, _)| c))
                            {
                                if cue.id == sequence {
                                    cue.end =
                                        new.end.filter(|end| *end > pos).unwrap_or(pos + 60.0);
                                }
                            }
                            current = line.clone();
                        }
                    }
                }
                if line != current {
                    current = line;
                    if let Some(c) = &current {
                        sequence += 1;
                        self.accept(
                            Cue {
                                start: None,
                                native: true,
                                id: sequence,
                                end: c.end.filter(|end| *end > pos).unwrap_or(pos + 60.0),
                                text: c.text.clone(),
                            },
                            &mut tx,
                        );
                    } else {
                        if let Some(skipped) = tx.next.take() {
                            self.record(&skipped, "");
                        }
                        self.clear_line("native");
                    }
                }
            } else if let Some(reason) = self.skip {
                if reset {
                    self.state
                        .captions
                        .update(self.token, |v| *v = skipped(reason));
                }
                continue;
            } else if !has_track && speech.asr_mode == "offline" && !local_ready {
                self.status("原生字幕轨不可用，请在设置中下载本机模型".into());
                continue;
            } else {
                if last_audio.is_some_and(|end: f64| pos - end > 10.0) {
                    self.clear_line(&speech.asr_mode);
                    last_audio = None;
                }
                if !skip_dump {
                    match dump {
                        Ok(Some(clip)) => {
                            speculative = None;
                            asr.next = Some(clip);
                        }
                        Err(e) => {
                            if let Some((cursor, id)) = speculative.take() {
                                // A failed prefetch must not consume audio, even
                                // if the playhead caught up before the error.
                                last = cursor;
                                sequence = id;
                                retry_at_clock = true;
                            } else {
                                self.status(format!("{e}，将自动重试"));
                            }
                        }
                        _ => {}
                    }
                }
            }
            let step = if local_ready {
                vvu3_core::LOCAL_HOP_MS
            } else {
                vvu3_core::ONLINE_HOP_MS
            } as f64
                / 1000.0;
            let available = if retry_at_clock {
                pos
            } else {
                horizon(pos, cached)
            };
            // Even in bilingual mode a preview stays local. Wait for the
            // language decision when a target language can suppress speech.
            let preview = sense
                && !native
                && self.settings.skip_target().is_none()
                && !retry_at_clock
                && asr.running.is_none()
                && timeline.0.is_empty()
                && tx.running.is_none()
                && tx.next.is_none()
                && preview_due(last, available, step, tried_preview)
                && self
                    .state
                    .features
                    .settings
                    .lock()
                    .is_ok_and(|s| s.subtitle_order != "translation_only");
            if !native
                && playing
                && !busy
                && (!local_ready || asr.next.is_none())
                && (preview || available >= last + step)
                && Instant::now() >= retry_capture
            {
                // Keep adjacent samples contiguous despite polling jitter. Never
                // splice two unrelated windows together after a jump or stall.
                let jumped = pos - last > step + 0.5;
                let length = if preview { PREVIEW } else { step };
                let end = if jumped { pos } else { last + length };
                let id = sequence + if jumped { 2 } else { 1 };
                let tag = if preview { "preview-" } else { "" };
                let clip = Excerpt {
                    preview,
                    token: self.token,
                    id,
                    end,
                    path: cache.join(format!("{}-{tag}{id}.mkv", self.token)),
                };
                let result = fs::create_dir_all(&cache)
                    .map_err(|_| "字幕缓存目录不可写".to_owned())
                    .and_then(|_| {
                        let mut m = self.state.model.lock().map_err(|_| "播放状态不可用")?;
                        if !self.active() || !m.key.accepts(self.key) {
                            return Ok(());
                        }
                        m.player
                            .as_mut()
                            .ok_or("播放内核不可用")?
                            .begin_excerpt((end - length).max(0.0), clip)
                    });
                match result {
                    _ if preview => tried_preview = true,
                    Ok(()) => {
                        speculative = (local_ready && end > pos).then_some((last, sequence));
                        tried_preview = false;
                        sequence = id;
                        last = end;
                        retry_at_clock = false;
                    }
                    Err(e) => {
                        self.status(format!("{e}，将自动重试"));
                        retry_capture = Instant::now() + Duration::from_secs(2);
                    }
                }
            }
            if !self.active() {
                return;
            }
            if asr.next.as_ref().is_some_and(|c| pos - c.end > 10.0) {
                asr.next = None;
            }
            if let Some((clip, result)) = asr.tick(&path, &speech, |c| AiRequest {
                id: c.id,
                session: self.key,
                operation: match (
                    local_ready,
                    c.id % 4 == 0
                        && speech.language_action != "off"
                        && !speech.asr_language.is_empty()
                        && (!local_ready || !speech.offline_model.ends_with(".en")),
                ) {
                    (true, _) if c.preview => "stream_preview",
                    // With little audio in front of playback, waiting for a
                    // second hop adds two seconds of latency. Keep long context
                    // when cached audio can cover that hop before presentation.
                    (true, probe) if c.end - pos < 3.6 && available < c.end + step => {
                        if probe {
                            "stream_now_probe"
                        } else {
                            "stream_now"
                        }
                    }
                    (true, true) => "stream_probe",
                    (true, false) => "stream",
                    (false, true) => "recognize_probe",
                    (false, false) => "recognize",
                }
                .into(),
                text: String::new(),
                audio_path: Some(c.path.to_string_lossy().into_owned()),
            }) {
                if pos - clip.end > 10.0 {
                    continue;
                }
                if !clip.preview {
                    pending_preview = None;
                } else if result.is_err() {
                    // Opportunistic work must not trigger backoff on the final.
                    asr.retry = Instant::now();
                    asr.failures = 0;
                }
                match result.and_then(|s| {
                    serde_json::from_str::<serde_json::Value>(&s)
                        .map_err(|_| "识别响应无效".to_owned())
                }) {
                    Err(e) => self.status(format!("{e}，将自动重试")),
                    Ok(value) => {
                        let original = value["original"].as_str().unwrap_or("").trim();
                        // A short pause is sometimes recognized as 那 / 那个,
                        // which auto-direction turns into a lone “That”. Keep
                        // real timed text, manual translations and sentences.
                        let filler = matches!(
                            original.trim_matches(|c: char| !c.is_alphanumeric()),
                            "那" | "那个" | "那個"
                        );
                        let original = if isolated_that(original)
                            || (filler
                                && self.settings.translation_ready()
                                && matches!(self.settings.target_language.as_str(), "auto" | "en"))
                        {
                            ""
                        } else {
                            original
                        };
                        if clip.preview {
                            // A preview never enters translation, journaling or
                            // language detection. Its final reuses the same ID.
                            let start = (clip.end
                                - value["start_back_ms"].as_u64().unwrap_or(0) as f64 / 1000.0)
                                .max(0.0);
                            if !original.is_empty() {
                                pending_preview = Some(Cue {
                                    start: Some(start),
                                    native: false,
                                    id: clip.id - buffered_hops,
                                    end: clip.end,
                                    text: original.into(),
                                });
                            }
                        } else if original.is_empty() {
                            if visible_preview.take() == Some(clip.id) {
                                self.clear_line(&speech.asr_mode);
                            }
                            if value["listening"] == true {
                                // An intentional merge did not skip any speech. Keep
                                // adjacent translation IDs, but never hide a real gap.
                                buffered_hops += 1;
                            } else {
                                self.status("等待语音…".into());
                            }
                        } else {
                            // No reliable metadata at tune time: once an automatic
                            // recognition identifies the target, stop the lane entirely.
                            let detected = value["detected_language"].as_str().unwrap_or("");
                            if (speech.asr_language.is_empty() || value["probed"] == true)
                                && self.settings.detected_target(detected)
                            {
                                if let Ok(mut m) = self.state.model.lock() {
                                    if self.active() && m.key.accepts(self.key) {
                                        if let Some(p) = m.player.as_mut() {
                                            p.clear_captions();
                                        }
                                        self.state.captions.update(self.token, |v| {
                                            *v = skipped("检测到的原声语言")
                                        });
                                    }
                                }
                                return;
                            }
                            visible_preview = None;
                            last_audio = Some(clip.end);
                            if value["probed"] == true || (!local_ready && clip.id % 4 == 0) {
                                languages.observe(
                                    &self,
                                    clip.id,
                                    value["detected_language"].as_str().unwrap_or(""),
                                );
                            }
                            let mut cue = Cue {
                                start: None,
                                native: false,
                                id: clip.id - buffered_hops,
                                end: clip.end,
                                text: original.into(),
                            };
                            if local_ready {
                                let back =
                                    value["start_back_ms"].as_u64().unwrap_or(2000) as f64 / 1000.0;
                                cue.start = Some((clip.end - back).max(0.0));
                                cue.end -=
                                    value["end_back_ms"].as_u64().unwrap_or(0) as f64 / 1000.0;
                                let awaiting = self.translate_cue(original);
                                timeline.0.push_back(Prepared {
                                    cue,
                                    awaiting,
                                    reply: None,
                                });
                            } else {
                                self.accept(cue, &mut tx);
                            }
                        }
                    }
                }
            }
            if !self.active() {
                return;
            }
            timeline.schedule(&mut tx);
            // A late native reply can never be shown on another cue. Drop the
            // worker (and its in-flight HTTP request) before submitting the new
            // line. Normal adjacent translations retain their warm connection.
            if tx
                .running
                .as_ref()
                .is_some_and(|(c, _)| c.stale_native(sequence, current.is_some(), pos))
            {
                let (stale, _) = tx.running.take().unwrap();
                tx.worker = None;
                self.record(&stale, "");
            }
            // A replacement cue may need no translation (e.g. same language).
            // Don't submit the previous one when a retry delay expires.
            if tx.next.as_ref().is_some_and(|c| {
                c.stale_native(sequence, current.is_some(), pos) || pos - c.end > 10.0
            }) {
                self.record(&tx.next.take().unwrap(), "");
            }
            if let Some((cue, result)) = tx.tick(&path, &text, |c| AiRequest {
                id: c.id,
                session: self.key,
                operation: "translate_live".into(),
                text: c.text.clone(),
                audio_path: None,
            }) {
                // Errors on slow requests must remain diagnosable even when
                // the associated cue already expired or a newer line is shown.
                self.state.captions.update(self.token, |v| {
                    v.translation_error = result.as_ref().err().cloned().unwrap_or_default();
                });
                if let Some(pending) = timeline.find(cue.id) {
                    pending.reply = Some(result);
                } else {
                    self.record(&cue, result.as_deref().unwrap_or(""));
                    self.display(&cue, Some(result.as_deref().map_err(String::as_str)));
                }
            }
            if local_ready && !native {
                // Pair prepared speech and translation on the media clock.
                // A late reply can only update the matching visible line.
                if playing {
                    // A fast preview may finish in the preceding silence. Hold
                    // it to the same media clock as final lines, never a timer.
                    if pending_preview
                        .as_ref()
                        .is_some_and(|c| c.start.is_some_and(|t| t <= pos))
                    {
                        let cue = pending_preview.take().unwrap();
                        if pos < cue.end + step - PREVIEW {
                            self.draw(&cue, None, true);
                            visible_preview = Some(cue.id + buffered_hops);
                            last_audio = Some(cue.end);
                        }
                    }
                    while let Some(p) = timeline.due(pos) {
                        let in_flight = tx.next.as_ref().is_some_and(|c| c.id == p.cue.id)
                            || tx.running.as_ref().is_some_and(|(c, _)| c.id == p.cue.id);
                        if !in_flight {
                            self.record(
                                &p.cue,
                                p.reply
                                    .as_ref()
                                    .and_then(|r| r.as_deref().ok())
                                    .unwrap_or(""),
                            );
                        }
                        self.display(
                            &p.cue,
                            p.reply
                                .as_ref()
                                .map(|r| r.as_deref().map_err(String::as_str)),
                        );
                    }
                }
            }
        }
        self.state.captions.update(self.token, |v| {
            *v = CaptionView {
                status: "播放已结束".into(),
                ..Default::default()
            }
        });
    }
}
#[tauri::command(async)]
pub fn switch_language(state: State<'_, Shared>, language: String) -> Result<(), String> {
    if !["en", "ja", "de", "zh", "fr", "es", "ko"].contains(&language.as_str()) {
        return Err("语言不支持".into());
    }
    let mut stored = state.features.settings.lock().map_err(|_| "设置不可用")?;
    let mut settings = stored.clone();
    if settings.asr_mode == "offline" {
        let mut model = settings
            .language_models
            .get(&language)
            .cloned()
            .unwrap_or_else(|| settings.offline_model.clone());
        let fallback = (language != "en" && model.ends_with(".en"))
            || (model == "sensevoice" && !matches!(language.as_str(), "zh" | "en" | "ja" | "ko"));
        if fallback {
            model = "base".into();
        }
        if !crate::models::ready(&state, &model) {
            crate::models::queue_selected(
                state.inner().clone(),
                &crate::features::Settings {
                    offline_model: model,
                    language_models: Default::default(),
                    ..settings.clone()
                },
            );
            return Err("对应多语模型正在下载，请下载完成后点击切换".into());
        }
        if !settings.language_models.contains_key(&language) || fallback {
            settings.language_models.insert(language.clone(), model);
        }
    }
    settings.asr_language = language;
    crate::storage::save_value(&state.features.dir, "settings.json", &settings)?;
    *stored = settings;
    drop(stored);
    refresh(state.inner());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_cache_and_media_clock_do_not_reveal_future_text() {
        assert_eq!(horizon(10.0, None), 10.0);
        assert_eq!(horizon(10.0, Some(f64::NAN)), 10.0);
        assert_eq!(horizon(10.0, Some(8.0)), 10.0);
        assert_eq!(horizon(10.0, Some(11.2)), 11.0);
        assert_eq!(horizon(10.0, Some(73.0)), 15.2);
        let mut queue = Timeline::default();
        for id in 1..=2 {
            queue.0.push_back(Prepared {
                cue: Cue {
                    start: Some(id as f64 * 2.0),
                    end: id as f64 * 2.0 + 2.0,
                    id,
                    native: false,
                    text: "test".into(),
                },
                awaiting: true,
                reply: None,
            });
        }
        let mut lane = Lane::default();
        queue.schedule(&mut lane);
        assert_eq!(lane.next.as_ref().unwrap().id, 1);
        lane.running = Some((lane.next.take().unwrap(), Instant::now()));
        queue.schedule(&mut lane);
        assert_eq!(lane.next.as_ref().unwrap().id, 2);
        queue.find(2).unwrap().reply = Some(Ok("second".into()));
        assert!(queue.due(1.99).is_none());
        assert_eq!(queue.due(2.0).unwrap().cue.id, 1);
        assert!(queue.due(2.0).is_none());
        assert!(queue.find(1).is_none());
        assert_eq!(queue.due(4.05).unwrap().reply.unwrap().unwrap(), "second");
        assert!(queue.due(4.1).is_none());
    }
    #[test]
    fn preview_only_when_there_is_time_for_a_short_local_pass() {
        assert!(!preview_due(10.0, 11.0, 2.0, false));
        assert!(preview_due(10.0, 11.3, 2.0, false));
        assert!(!preview_due(10.0, 11.3, 2.0, true));
        assert!(!preview_due(10.0, 11.9, 2.0, false));
        assert!(!preview_due(10.0, 15.0, 2.0, false));
    }
    #[test]
    fn live_closed_captions_coalesce_growth_and_ignore_timestamp_churn() {
        let mut r = Rollup::default();
        let mut input = |t: f64, text: &str| {
            r.observe(
                Some(&NativeLine {
                    text: text.into(),
                    start: Some(t),
                    end: Some(t + 36000.),
                }),
                t,
            )
        };
        assert_eq!(input(1.0, "The train"), None);
        assert_eq!(input(1.1, "The train"), None);
        assert_eq!(input(1.4, "The train\nis not"), None);
        assert_eq!(
            input(1.8, "is not delayed."),
            Some("The train is not delayed.".into())
        );
        assert_eq!(input(2.0, "is not delayed."), None);
        assert_eq!(input(2.1, "is not delayed. Next"), None);
        assert_eq!(input(3.0, "is not delayed. Next"), Some("Next".into()));
        assert_eq!(rollup_delta("They are here", "hereafter"), "hereafter");
        assert_eq!(rollup_delta("北京今天", "今天晴朗"), "晴朗");
    }
    #[test]
    fn native_retry_skips_superseded_cues_even_before_their_end() {
        let mut cue = Cue {
            id: 4,
            text: "Hello".into(),
            start: None,
            end: 10.0,
            native: true,
        };
        assert!(!cue.stale_native(4, true, 5.0));
        assert!(cue.stale_native(5, true, 5.0));
        assert!(cue.stale_native(4, false, 5.0));
        assert!(cue.stale_native(4, true, 10.0));
        cue.native = false;
        assert!(!cue.stale_native(5, false, 10.0));
    }
    #[test]
    fn partial_words_and_reflow_produce_one_complete_translation_input() {
        let mut rollup = Rollup::default();
        let mut feed = |pos, text: &str| {
            rollup.observe(
                Some(&NativeLine {
                    text: text.into(),
                    start: Some(pos),
                    end: None,
                }),
                pos,
            )
        };
        for (t, text) in [
            (1.0, "Hel"),
            (1.1, "Hello"),
            (1.2, "Hello wo"),
            (1.3, "Hello\nworld"),
        ] {
            assert_eq!(feed(t, text), None);
        }
        assert_eq!(feed(2.1, "Hello   world"), Some("Hello world".into()));
        assert_eq!(feed(3.0, "Hello\nworld"), None);
    }
    #[test]
    fn isolated_fillers_do_not_hide_real_sentences() {
        for fragment in ["That", "that.", "  THAT… ", "(That!)"] {
            assert!(isolated_that(fragment));
        }
        for words in ["That is true.", "That's", "What", "that 2", "Yes"] {
            assert!(!isolated_that(words));
        }
        let mut r = Rollup::default();
        let line = |text: &str| NativeLine {
            text: text.into(),
            start: None,
            end: None,
        };
        assert!(r.observe(Some(&line("That")), 1.0).is_none());
        assert!(r.observe(Some(&line("That")), 1.9).is_none());
        assert_eq!(
            r.observe(Some(&line("That is right.")), 2.1),
            Some("That is right.".into())
        );
    }
    #[test]
    fn hidden_original_is_private_and_can_be_restored_without_a_new_cue() {
        let mut view = CaptionView {
            cue: Some(DisplayCue {
                original: "pending words".into(),
                state: LineState::Translating,
            }),
            sequence: 9,
            ..Default::default()
        };
        view.present(true);
        assert_eq!(view.status, "正在翻译…");
        assert!(!serde_json::to_string(&view)
            .unwrap()
            .contains("pending words"));
        view.present(false);
        assert_eq!(view.original, "pending words");
        assert_eq!(view.sequence, 9);
        view.cue.as_mut().unwrap().state = LineState::Preview;
        view.present(true);
        assert!(view.original.is_empty() && !view.preview);
        view.present(false);
        assert!(view.preview);
    }
    #[test]
    fn stale_controller_cannot_change_new_view() {
        let captions = Captions::default();
        let old = captions.replace(CaptionView {
            enabled: true,
            ..Default::default()
        });
        captions.stop();
        let fresh = captions.replace(CaptionView {
            enabled: true,
            ..Default::default()
        });
        captions.update(old, |v| v.enabled = false);
        assert!(captions.active(fresh));
        assert!(captions.view.lock().unwrap().enabled);
    }
    #[test]
    fn retries_are_bounded_and_pending_is_latest_only() {
        let mut lane = Lane::<u32>::default();
        for i in 1..=100 {
            lane.fail();
            lane.next = Some(i);
        }
        assert_eq!(lane.next, Some(100));
        assert_eq!(lane.failures, 5);
        assert!(lane.retry.duration_since(Instant::now()) <= Duration::from_secs(16));
    }
}
