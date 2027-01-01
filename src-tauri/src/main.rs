#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod ai;
mod caption_language;
mod captions;
mod desktop;
mod features;
mod floating;
mod journal;
mod logos;
mod models;
mod multi;
mod player;
mod reservations;
mod sources;
mod startup;
mod storage;
mod subtitle_layout;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tauri::{Manager, State};
use vvu3_core::{AiRequest, Catalog, Channel, Route, SessionKey};

// Output belongs to the viewer, not to any one of the parallel decoders.
#[derive(Clone, Copy)]
struct Sound {
    volume: f64,
    muted: bool,
    last_audible: f64,
}
impl Default for Sound {
    fn default() -> Self {
        Self {
            volume: 70.0,
            muted: false,
            last_audible: 70.0,
        }
    }
}
impl Sound {
    fn toggle(&mut self) {
        if self.volume == 0.0 {
            self.volume = self.last_audible;
            self.muted = false;
        } else {
            self.muted = !self.muted;
        }
    }
    fn set_volume(&mut self, value: f64) {
        self.volume = value.clamp(0.0, 100.0);
        self.muted = self.volume == 0.0;
        if !self.muted {
            self.last_audible = self.volume;
        }
    }
    fn apply(self, player: &mut player::Player) -> Result<(), String> {
        player.control("volume", self.volume)?;
        player.set_property("mute", if self.muted { "yes" } else { "no" })
    }
}

// This belongs to the decoder, not to the list the viewer is browsing.
// Keep the original routes private; only an already playing channel can be
// reconnected while its source is in the background.
#[derive(Clone)]
struct Station {
    source: String,
    channel: Channel,
    subtitles: bool,
    archive: Option<Vec<Route>>,
    route: usize,
}
impl Station {
    fn selected(&self, source: &str, catalog: &Catalog) -> Option<String> {
        (self.source == source && catalog.channels.iter().any(|c| c.id == self.channel.id))
            .then(|| self.channel.id.clone())
    }
}
struct Model {
    source: String,
    playing: Option<Station>,
    sound: Sound,
    catalog: Catalog,
    dir: PathBuf,
    player: Option<player::Player>,
    player_path: PathBuf,
    video: isize,
    key: SessionKey,
    initial_error: Option<String>,
    audio_only: bool,
    pub profile_logos: bool,
    pub profile_subtitles: bool,
    pub epg_shift: i32,
    pub replay_shift: i32,
    pub replay_days: u32,
}
impl Model {
    fn station(&self, channel: &Channel) -> Station {
        Station {
            source: self.source.clone(),
            channel: channel.clone(),
            subtitles: self.profile_subtitles,
            archive: None,
            route: 0,
        }
    }
    fn subtitles_allowed(&self) -> bool {
        // A local media file is not governed by the browsed subscription.
        match &self.playing {
            Some(station) => station.subtitles,
            None if self.player.as_ref().is_some_and(player::Player::has_media) => true,
            None => self.profile_subtitles,
        }
    }
}
struct AppState {
    tune_request: std::sync::atomic::AtomicU64,
    model: Mutex<Model>,
    ai: Mutex<Option<ai::AiWorker>>,
    runtime: PathBuf,
    portable: bool,
    features: features::Features,
    captions: captions::Captions,
    sources: sources::Sources,
    multi: multi::Multi,
    downloads: models::Downloads,
}
type Shared = Arc<AppState>;
#[derive(Serialize)]
struct ChannelView {
    id: String,
    name: String,
    group: String,
    favorite: bool,
    routes: usize,
    logo: bool,
    now: String,
    // Current or next programme, independent of the day shown in the sidebar.
    slot: Option<[i64; 2]>,
    replay: bool,
}
#[derive(Serialize)]
struct CatalogView {
    now: i64,
    source_id: String,
    guide_revision: u64,
    channels: Vec<ChannelView>,
    current: Option<String>,
}
#[tauri::command(async)]
fn get_catalog(state: State<'_, Shared>) -> Result<CatalogView, String> {
    let m = state.model.lock().map_err(|_| "目录状态不可用")?;
    let guide = state.features.guide.lock().map_err(|_| "节目单不可用")?;
    let logo_template = !state
        .features
        .settings
        .lock()
        .map_err(|_| "设置不可用")?
        .logo_template
        .is_empty();
    let clock = features::now();
    Ok(CatalogView {
        now: clock,
        source_id: guide.source_id.clone(),
        guide_revision: state
            .features
            .guide_revision
            .load(std::sync::atomic::Ordering::Acquire),
        channels: m
            .catalog
            .channels
            .iter()
            .map(|c| {
                let slot = guide.rows_for(c).iter().find(|p| p.end > clock);
                ChannelView {
                    id: c.id.clone(),
                    name: c.name.clone(),
                    group: c.group.clone(),
                    favorite: c.favorite,
                    routes: c.routes.len(),
                    logo: m.profile_logos && (!guide.logo_for(c).is_empty() || logo_template),
                    slot: slot.map(|p| [p.start, p.end]),
                    now: slot
                        .filter(|p| p.start <= clock)
                        .map(|p| p.title.clone())
                        .unwrap_or_default(),
                    replay: c
                        .routes
                        .iter()
                        .any(|r| r.replay_rule(m.replay_days).is_some()),
                }
            })
            .collect(),
        current: m.catalog.current.clone(),
    })
}
#[tauri::command(async)]
fn status(state: State<'_, Shared>) -> Result<serde_json::Value, String> {
    let mut m = state.model.lock().map_err(|_| "播放状态不可用")?;
    // Do not load libmpv just to answer the first UI poll. An uninitialized
    // player is idle, not an unavailable playback engine.
    let sound = m.sound;
    let playback = m.player.as_mut().map_or_else(
        || player::Playback {
            phase: "idle".into(),
            volume: sound.volume,
            muted: sound.muted,
            ..Default::default()
        },
        |p| p.status(),
    );
    state
        .captions
        .expire_preload(playback.ended || playback.phase == "failed");
    let enabled = state.ai.try_lock().map(|a| a.is_some()).unwrap_or(true);
    let auto_captions = state
        .features
        .settings
        .lock()
        .is_ok_and(|s| s.translation_ready());
    let caption_revision = state
        .captions
        .revision
        .load(std::sync::atomic::Ordering::Acquire);
    let caption = state
        .captions
        .view
        .lock()
        .map_err(|_| "字幕状态不可用")?
        .clone();
    Ok(
        serde_json::json!({"playback":playback,"videoId":desktop::video_id(m.video),"session":m.key,"initialError":m.initial_error,"aiEnabled":enabled,"captions":caption,"audioOnly":m.audio_only,"autoCaptions":auto_captions,"captionRevision":caption_revision,"profileSubtitles":m.subtitles_allowed(),"guideRevision":state.features.guide_revision.load(std::sync::atomic::Ordering::Acquire),"guideReady":state.features.guide_ready.load(std::sync::atomic::Ordering::Acquire),"portable":state.portable}),
    )
}
fn replace_catalog(
    state: &AppState,
    channels: Vec<Channel>,
    profile: Option<&sources::Profile>,
) -> Result<(usize, u64), String> {
    let mut m = state.model.lock().map_err(|_| "目录状态不可用")?;
    let mut next = Catalog::default();
    next.replace(channels);
    let browsing = profile.is_some_and(|p| !p.id.is_empty());
    if let Some(p) = profile {
        next.current = m.playing.as_ref().and_then(|w| w.selected(&p.id, &next));
    }
    storage::save(&m.dir, &next)?;
    if !browsing {
        // Explicit clear/delete is destructive. A source selection never is.
        multi::close_all(state)?;
        stop_for_switch(state, &mut m)?;
        m.key.tune();
    }
    let count = next.channels.len();
    m.catalog = next;
    if let Some(p) = profile {
        m.source.clone_from(&p.id);
        m.profile_logos = p.logos;
        m.profile_subtitles = p.subtitles;
        m.epg_shift = p.epg_shift;
        m.replay_shift = p.replay_shift;
        m.replay_days = p.catchup_days;
    }
    let epoch = state.features.reset_guide(profile)?;
    Ok((count, epoch))
}
#[tauri::command]
async fn import_text(state: State<'_, Shared>, text: String) -> Result<usize, String> {
    let channels = vvu3_core::parse_playlist(&text, "", "manual")?;
    sources::import_channels(&state, channels, vvu3_core::playlist_guide(&text, ""))
}
#[tauri::command]
async fn import_file(state: State<'_, Shared>) -> Result<Option<usize>, String> {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("频道列表", &["m3u", "m3u8", "txt"])
        .pick_file()
    else {
        return Ok(None);
    };
    let file = fs::File::open(&path).map_err(|_| "无法打开列表文件")?;
    let mut text = String::new();
    file.take(vvu3_core::MAX_PLAYLIST as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|_| "请使用 UTF-8 编码的列表文件")?;
    let channels = vvu3_core::parse_playlist(&text, "", &path.to_string_lossy())?;
    sources::import_channels(&state, channels, vvu3_core::playlist_guide(&text, "")).map(Some)
}
#[tauri::command]
async fn import_url(state: State<'_, Shared>, url: String) -> Result<usize, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || import_url_blocking(&state, url))
        .await
        .map_err(|_| "订阅任务执行失败")?
}
fn import_url_blocking(state: &Shared, url: String) -> Result<usize, String> {
    let (text, base) = sources::remote_playlist(&url, &BTreeMap::new())?;
    let channels = vvu3_core::parse_playlist(&text, &base, &url)?;
    sources::import_channels(state, channels, vvu3_core::playlist_guide(&text, &base))
}
#[tauri::command]
async fn import_legacy(state: State<'_, Shared>) -> Result<Option<usize>, String> {
    let Some(path) = rfd::FileDialog::new()
        .set_file_name("library.json")
        .add_filter("V1.2.1 配置", &["json"])
        .pick_file()
    else {
        return Ok(None);
    };
    let file = fs::File::open(&path).map_err(|_| "无法读取旧配置")?;
    let mut bytes = Vec::new();
    file.take(33_554_433)
        .read_to_end(&mut bytes)
        .map_err(|_| "读取旧配置失败")?;
    if bytes.len() > 33_554_432 {
        return Err("旧配置超过 32 MiB".into());
    }
    let value = storage::decode(&bytes)?;
    let active = value["active"].as_str().unwrap_or("");
    let profile = if value.get("profiles").is_some() {
        &value["profiles"][active]
    } else {
        &value
    };
    let old = profile["channels"]
        .as_array()
        .ok_or("旧配置的当前方案中没有频道；请先在 V1.2.1 选择需要迁移的方案")?;
    let stars = profile["stars"].as_array();
    let mut rows = Vec::new();
    for c in old {
        let target = c["url"].as_str().unwrap_or("");
        if !vvu3_core::valid_url(target) {
            return Err("此方案包含 Portal 临时地址，当前原型暂不支持迁移，请保留旧版使用".into());
        }
        let name = c["name"].as_str().unwrap_or("频道").to_owned();
        let group = c["group"].as_str().unwrap_or("默认").to_owned();
        let mut headers: BTreeMap<String, String> = c
            .get("headers")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| "旧频道请求头格式不兼容")?
            .unwrap_or_default();
        for (old, key) in [("ua", "user-agent"), ("ref", "referer")] {
            if let Some(v) = profile["settings"][old].as_str().filter(|s| !s.is_empty()) {
                headers.entry(key.into()).or_insert(v.into());
            }
        }
        if let Some(extra) = profile["settings"]["extra"].as_str() {
            for line in extra.lines().filter(|l| !l.trim().is_empty()) {
                let (k, v) = line.split_once(':').ok_or("旧配置附加请求头格式无效")?;
                headers
                    .entry(k.trim().to_ascii_lowercase())
                    .or_insert(v.trim().into());
            }
        }
        vvu3_core::validate_headers(&headers)?;
        let epg = c["id"].as_str().unwrap_or("").to_owned();
        let identity = if epg.is_empty() { target } else { &epg };
        rows.push(Channel {
            id: vvu3_core::stable_id(&format!("legacy\0{identity}\0{name}\0{group}")),
            name,
            group,
            epg_id: epg,
            logo: c["logo"].as_str().unwrap_or("").into(),
            favorite: stars.is_some_and(|s| s.iter().any(|u| u.as_str() == Some(target))),
            routes: vec![Route {
                id: vvu3_core::stable_id(target),
                url: target.into(),
                headers,
                catchup: c["catchup"].as_str().unwrap_or("").into(),
                catchup_days: c["days"]
                    .as_str()
                    .and_then(|s| s.parse().ok())
                    .or_else(|| c["days"].as_u64().map(|n| n.min(365) as u32))
                    .unwrap_or(7),
                catchup_mode: String::new(),
            }],
        });
    }
    if rows.is_empty() {
        return Err("旧方案没有可迁移频道".into());
    }
    let dir = state
        .model
        .lock()
        .map_err(|_| "目录状态不可用")?
        .dir
        .clone();
    // Backup the original bytes (possibly protected); never write to the old directory.
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    fs::write(dir.join(format!("legacy-{stamp}.json.bak")), &bytes)
        .map_err(|_| "旧配置备份失败，已取消迁移")?;
    sources::import_channels(&state, rows, None).map(Some)
}
#[tauri::command(async)]
fn favorite(state: State<'_, Shared>, id: String) -> Result<bool, String> {
    let mut m = state.model.lock().map_err(|_| "目录状态不可用")?;
    let mut next = m.catalog.clone();
    let c = next
        .channels
        .iter_mut()
        .find(|c| c.id == id)
        .ok_or("频道已不存在")?;
    c.favorite = !c.favorite;
    let saved = c.favorite;
    storage::save(&m.dir, &next)?;
    m.catalog = next;
    Ok(saved)
}
fn ensure_player(m: &mut Model) -> Result<&mut player::Player, String> {
    if m.player.is_none() {
        match player::Player::new(&m.player_path, m.video) {
            Ok(mut player) => {
                m.sound.apply(&mut player)?;
                m.player = Some(player);
            }
            Err(error) => {
                m.initial_error = Some(error.clone());
                return Err(error);
            }
        }
    }
    m.player.as_mut().ok_or("播放内核不可用，请检查诊断".into())
}
// Retire the old decoder before portal/HLS lookups, without changing the
// viewer's mute or volume preferences. A failed lookup must leave it stopped.
fn stop_for_switch(state: &AppState, m: &mut Model) -> Result<(), String> {
    // Stop the audible stream before AI teardown.
    let stopped = m
        .player
        .as_mut()
        .map(|p| p.control("stop", 0.0))
        .transpose();
    m.playing = None;
    state.captions.stop();
    stopped.map(|_| ())
}
fn play_route(
    m: &mut Model,
    route: &Route,
    hls: Option<player::RedirectedHls>,
) -> Result<SessionKey, String> {
    m.key.tune();
    let player = ensure_player(m)?;
    if let Err(error) = player.load_resolved(route, hls) {
        let _ = player.control("stop", 0.0);
        return Err(error);
    }
    Ok(m.key)
}
// Archive retries stay inside one decoder/session. Never apply live-edge HLS
// optimizations to a time-selected stream, including a reconnect while browsing.
fn play_archive(m: &mut Model, routes: &[Route]) -> Result<SessionKey, String> {
    m.key.tune();
    let player = ensure_player(m)?;
    if let Err(error) = player.load_archive(routes) {
        let _ = player.control("stop", 0.0);
        return Err(error);
    }
    Ok(m.key)
}
#[tauri::command]
async fn tune(
    state: State<'_, Shared>,
    id: String,
    route: usize,
    source_id: Option<String>,
    resume_archive: Option<bool>,
) -> Result<SessionKey, String> {
    let state = state.inner().clone();
    use std::sync::atomic::Ordering;
    let ticket = state.tune_request.fetch_add(1, Ordering::AcqRel) + 1;
    tauri::async_runtime::spawn_blocking(move || {
        let (target, station, previous_session) = {
            let mut m = state.model.lock().map_err(|_| "播放状态不可用")?;
            if ticket != state.tune_request.load(Ordering::Acquire) {
                return Err("播放选择已变更".into());
            }
            let owner = source_id.as_deref().unwrap_or(&m.source);
            let resume = resume_archive.unwrap_or(false);
            let mut station = if owner == m.source && !resume {
                m.station(
                    m.catalog
                        .channels
                        .iter()
                        .find(|c| c.id == id)
                        .ok_or("频道已不存在")?,
                )
            } else {
                m.playing
                    .as_ref()
                    .filter(|w| w.source == owner && w.channel.id == id)
                    .cloned()
                    .ok_or("播放选择已变更")?
            };
            if resume {
                let archive = station.archive.as_deref().ok_or("回看已结束")?;
                stop_for_switch(&state, &mut m)?;
                let key = play_archive(&mut m, archive)?;
                m.catalog.current = station.selected(&m.source, &m.catalog);
                m.playing = Some(station);
                return Ok(key);
            }
            station.archive = None;
            station.route = route;
            let target = station
                .channel
                .routes
                .get(route)
                .cloned()
                .ok_or("线路已不存在")?;
            stop_for_switch(&state, &mut m)?;
            (target, station, m.key)
        };
        let target = sources::resolve(&state, &target, &station.source)?;
        if ticket != state.tune_request.load(Ordering::Acquire) {
            return Err("播放选择已变更".into());
        }
        let hls = sources::redirected_hls(&target);
        let mut m = state.model.lock().map_err(|_| "播放状态不可用")?;
        if ticket != state.tune_request.load(Ordering::Acquire) || m.key != previous_session {
            return Err("播放选择已变更".into());
        }
        let key = play_route(&mut m, &target, hls)?;
        let selected = station.selected(&m.source, &m.catalog);
        if let Err(error) = selected
            .as_ref()
            .map(|id| storage::save_selection(&m.dir, id))
            .transpose()
        {
            if let Some(player) = m.player.as_mut() {
                let _ = player.control("stop", 0.0);
            }
            m.key.tune();
            return Err(error);
        }
        m.catalog.current = selected;
        let preload = station.subtitles;
        m.playing = Some(station);
        drop(m);
        // Begin the media open first, never load a model for a stale lookup.
        if preload && ticket == state.tune_request.load(Ordering::Acquire) {
            if let Some(warm) = captions::preload_local(&state) {
                let m = state.model.lock().map_err(|_| "播放状态不可用")?;
                if m.key == key && ticket == state.tune_request.load(Ordering::Acquire) {
                    state.captions.set_preload(Some(warm));
                }
            }
        }
        Ok(key)
    })
    .await
    .map_err(|_| "切台任务失败")?
}
#[tauri::command]
async fn open_media(state: State<'_, Shared>) -> Result<bool, String> {
    let Some(path) = rfd::FileDialog::new()
        .add_filter(
            "媒体文件",
            &["mp4", "mkv", "ts", "webm", "mov", "avi", "wav"],
        )
        .pick_file()
    else {
        return Ok(false);
    };
    let mut m = state.model.lock().map_err(|_| "播放状态不可用")?;
    stop_for_switch(&state, &mut m)?;
    play_route(
        &mut m,
        &Route {
            id: "local".into(),
            url: path.to_string_lossy().into(),
            headers: BTreeMap::new(),
            ..Default::default()
        },
        None,
    )?;
    m.catalog.current = None;
    Ok(true)
}
#[tauri::command(async)]
fn control(
    state: State<'_, Shared>,
    session: SessionKey,
    action: String,
    value: f64,
) -> Result<SessionKey, String> {
    if !value.is_finite() {
        return Err("操作数值无效".into());
    }
    let mut m = state.model.lock().map_err(|_| "播放状态不可用")?;
    // A source import or a pane switch may have just advanced the session.
    // Sound belongs to the whole window, even before the first tune.
    if matches!(action.as_str(), "mute" | "volume") {
        let mut next = m.sound;
        if action == "mute" {
            next.toggle();
        } else {
            next.set_volume(value);
        }
        if let Some(player) = m.player.as_mut() {
            next.apply(player)?;
        }
        m.sound = next;
        return Ok(m.key);
    }
    if !m.key.accepts(session) {
        return Err("播放会话已更换".into());
    }
    if action == "record-start" || action == "record-stop" {
        let player = m.player.as_mut().ok_or("请先播放频道或视频")?;
        if action == "record-start" {
            player.start_recording(&state.features.recording_directory()?)?;
        } else {
            player.finish_recording();
        }
        return Ok(m.key);
    }
    m.player
        .as_mut()
        .ok_or("播放内核不可用")?
        .control(&action, value)?;
    if action == "seek" {
        state.captions.stop();
        if let Some(p) = &mut m.player {
            p.clear_captions();
        }
        m.key.discontinuity();
    }
    if action == "stop" {
        m.playing = None;
        state.captions.stop();
        m.key.tune();
    }
    Ok(m.key)
}
#[tauri::command(async)]
fn choose_recording_directory(state: State<'_, Shared>) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new().set_title("选择录像目录");
    if let Ok(dir) = state.features.recording_directory() {
        if dir.is_dir() {
            dialog = dialog.set_directory(dir);
        }
    }
    dialog.pick_folder()
}
#[tauri::command(async)]
fn open_recordings(state: State<'_, Shared>) -> Result<(), String> {
    let dir = state.features.recording_directory()?;
    fs::create_dir_all(&dir).map_err(|_| "无法打开录像目录")?;
    let windows = std::env::var_os("SystemRoot").ok_or("找不到系统目录")?;
    std::process::Command::new(PathBuf::from(windows).join("explorer.exe"))
        .arg(dir)
        .spawn()
        .map(|_| ())
        .map_err(|_| "无法打开录像目录".into())
}
#[tauri::command]
fn viewport(
    state: State<'_, Shared>,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    visible: bool,
) -> Result<(), String> {
    let m = state.model.lock().map_err(|_| "窗口状态不可用")?;
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let hwnd = m.video as *mut std::ffi::c_void;
        SetWindowPos(
            hwnd,
            HWND_TOP,
            x,
            y,
            width.max(1),
            height.max(1),
            SWP_NOACTIVATE,
        );
        ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
    }
    Ok(())
}
#[tauri::command]
fn close_player(window: tauri::WebviewWindow) -> Result<(), String> {
    window.close().map_err(|_| "无法关闭播放器".into())
}

#[tauri::command]
fn fullscreen(window: tauri::WebviewWindow) -> Result<(), String> {
    window
        .set_fullscreen(!window.is_fullscreen().map_err(|_| "无法读取窗口状态")?)
        .map_err(|_| "全屏切换失败".into())
}

#[tauri::command]
fn picture_only(window: tauri::WebviewWindow, enabled: bool) -> Result<(), String> {
    window
        .set_decorations(!enabled)
        .map_err(|_| "切换纯画面模式失败".into())
}

#[tauri::command]
async fn always_on_top(window: tauri::Window, enabled: bool) -> Result<(), String> {
    desktop::on_main(window, move |window| {
        floating::set_pinned(&window, enabled).map_err(|_| "切换窗口置顶失败".into())
    })
    .await
}
#[tauri::command]
async fn ai_enable(state: State<'_, Shared>, enabled: bool) -> Result<(), String> {
    let mut worker = state.ai.lock().map_err(|_| "AI 状态不可用")?;
    if enabled && worker.is_none() {
        *worker = Some(ai::AiWorker::start(
            &state.runtime.join("vvu3-ai-engine.exe"),
            &state
                .features
                .settings
                .lock()
                .map_err(|_| "设置不可用")?
                .clone(),
        )?);
    }
    if !enabled {
        *worker = None;
    }
    Ok(())
}
#[tauri::command]
async fn ai_translate(state: State<'_, Shared>, text: String) -> Result<String, String> {
    if text.len() > 16_384 {
        return Err("文本超过 16 KiB".into());
    }
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let key = state.model.lock().map_err(|_| "会话不可用")?.key;
        let response = {
            let mut worker = state.ai.try_lock().map_err(|_| "已有 AI 任务正在执行")?;
            worker
                .as_mut()
                .ok_or("请先启动独立 AI 引擎")?
                .request(&AiRequest {
                    id: 1,
                    session: key,
                    operation: "translate".into(),
                    text,
                    audio_path: None,
                })?
        };
        if !state
            .model
            .lock()
            .map_err(|_| "会话不可用")?
            .key
            .accepts(response.session)
        {
            return Err("频道或时间轴已变更，已丢弃旧 AI 结果".into());
        }
        if response.ok {
            Ok(response.text)
        } else {
            Err(response.error.unwrap_or("AI 任务失败".into()))
        }
    })
    .await
    .map_err(|_| "AI 任务执行失败")?
}
fn main() {
    // Load the catalogue while the Tauri runtime initializes, before creating WebView2.
    let startup = std::thread::spawn(|| -> std::io::Result<_> {
        let dir = storage::data_dir().map_err(std::io::Error::other)?;
        let (mut catalog, load_error) = match storage::load(&dir) {
            Ok(c) => (c, None),
            Err(e) => (
                Catalog {
                    schema: 2,
                    ..Default::default()
                },
                Some(e),
            ),
        };
        let before = catalog.channels.len();
        let selected = catalog
            .channels
            .iter()
            .find(|c| Some(&c.id) == catalog.current.as_ref())
            .map(|c| vvu3_core::channel_key(&c.name, &c.group));
        catalog.channels = vvu3_core::merge_channels(catalog.channels);
        if let Some(key) = selected {
            catalog.current = catalog
                .channels
                .iter()
                .find(|c| vvu3_core::channel_key(&c.name, &c.group) == key)
                .map(|c| c.id.clone());
        }
        if load_error.is_none() && before != catalog.channels.len() {
            storage::save(&dir, &catalog).map_err(std::io::Error::other)?;
        }
        let sources = sources::Sources::load(&dir).map_err(std::io::Error::other)?;
        let owner = sources.0.lock().unwrap().selected.clone();
        let features =
            features::Features::load(dir.clone(), owner).map_err(std::io::Error::other)?;
        Ok((dir, catalog, load_error, features, sources))
    });
    tauri::Builder::default()
        .setup(move |app| {
            let (dir, catalog, load_error, features, sources) = startup
                .join()
                .map_err(|_| std::io::Error::other("读取启动数据失败"))??;
            let (
                profile_logos,
                profile_subtitles,
                epg_shift,
                replay_shift,
                replay_days,
                source_epg,
            ) = {
                let lib = sources.0.lock().unwrap();
                lib.profiles
                    .iter()
                    .find(|p| p.id == lib.selected)
                    .map(|p| {
                        (
                            p.logos,
                            p.subtitles,
                            p.epg_shift,
                            p.replay_shift,
                            p.catchup_days,
                            p.auto_guide(&features.settings.lock().unwrap().epg_url)
                                .is_some(),
                        )
                    })
                    .unwrap_or_else(|| {
                        (
                            true,
                            true,
                            0,
                            0,
                            7,
                            !features.settings.lock().unwrap().epg_url.is_empty(),
                        )
                    })
            };
            let config = app.config().app.windows[0].clone();
            let main = tauri::WindowBuilder::from_config(app, &config)?.build()?;
            #[cfg(windows)]
            startup::native::open(main.hwnd()?.0 as _, main.scale_factor()?, &catalog);
            #[cfg(windows)]
            let video = {
                desktop::register_video()?;
                desktop::create_video(&main)?
            };
            #[cfg(not(windows))]
            let video = 0isize;
            let exe = std::env::current_exe()?;
            let exe_dir = exe.parent().ok_or("无法定位运行目录")?;
            let runtime = if exe_dir.join("libmpv-2.dll").exists() {
                exe_dir.to_path_buf()
            } else {
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../runtime")
            };
            let player_path = runtime.join("libmpv-2.dll");
            let ai_runtime = if exe_dir.join("vvu3-ai-engine.exe").exists() {
                exe_dir.to_path_buf()
            } else {
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/debug")
            };
            let selected_source = sources.0.lock().unwrap().selected.clone();
            let shared = Arc::new(AppState {
                tune_request: std::sync::atomic::AtomicU64::new(0),
                model: Mutex::new(Model {
                    source: selected_source,
                    playing: None,
                    sound: Sound::default(),
                    catalog,
                    dir,
                    player: None,
                    player_path,
                    video,
                    key: SessionKey::default(),
                    initial_error: load_error,
                    audio_only: false,
                    profile_logos,
                    profile_subtitles,
                    epg_shift,
                    replay_shift,
                    replay_days,
                }),
                ai: Mutex::new(None),
                runtime: ai_runtime,
                portable: exe_dir.join("portable.flag").exists(),
                features,
                captions: captions::Captions::default(),
                sources,
                multi: multi::Multi(Mutex::new(Vec::new())),
                downloads: models::Downloads::default(),
            });
            app.manage(shared.clone());
            let webview = tauri::WebviewBuilder::from_config(&config).auto_resize();
            main.add_child(
                webview,
                tauri::PhysicalPosition::new(0, 0),
                main.inner_size()?,
            )?;
            #[cfg(windows)]
            startup::native::fit(main.hwnd()?.0 as _);
            let guide_state = shared.clone();
            std::thread::spawn(move || features::load_cached_guide(&guide_state));
            sources::scheduler(shared.clone());
            if source_epg {
                std::thread::spawn(move || {
                    let _ = features::refresh_guide_blocking(&shared, false);
                });
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // Background services also own the shared player. Its Drop may
            // never run on a normal application exit, so flush before closing.
            if matches!(event, tauri::WindowEvent::CloseRequested { .. }) {
                if let Some(state) = window.try_state::<Shared>() {
                    if let Ok(mut model) = state.model.lock() {
                        if let Some(player) = model.player.as_mut() {
                            player.finish_recording();
                        }
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            startup::finish_startup,
            get_catalog,
            status,
            import_text,
            import_file,
            import_url,
            import_legacy,
            favorite,
            tune,
            open_media,
            control,
            choose_recording_directory,
            open_recordings,
            viewport,
            fullscreen,
            floating::set_floating,
            floating::drag_floating,
            picture_only,
            always_on_top,
            ai_enable,
            ai_translate,
            features::get_settings,
            features::save_settings,
            features::refresh_guide,
            features::import_guide_file,
            features::get_guide,
            reservations::programme_reservations,
            features::replay,
            features::channel_logo,
            captions::captions_enable,
            captions::caption_status,
            sources::list_sources,
            sources::get_source,
            sources::save_source,
            sources::refresh_source,
            sources::select_source,
            sources::delete_source,
            sources::choose_source_file,
            multi::channel_menu,
            multi::delete_channel,
            multi::clear_channels,
            multi::multi_add,
            multi::multi_close,
            multi::multi_exit,
            multi::multi_focus,
            multi::multi_status,
            multi::layout_videos,
            multi::audio_only,
            models::model_status,
            models::download_model,
            models::delete_model,
            models::cancel_download,
            models::test_service,
            captions::switch_language,
            journal::get_journal,
            journal::export_journal,
            sources::read_clipboard,
            sources::classify_source_input,
            sources::source_menu,
            close_player,
            multi::window_mode,
            desktop::video_cursor,
            multi::view_pointer
        ])
        .run(tauri::generate_context!())
        .expect("VvU3 启动失败");
}

#[cfg(test)]
mod sound_tests {
    use super::Sound;

    #[test]
    fn toggles_and_zero_restore_the_last_audible_level() {
        let mut sound = Sound::default();
        sound.set_volume(37.0);
        sound.toggle();
        assert!(sound.muted);
        assert_eq!(sound.volume, 37.0);
        sound.toggle();
        assert!(!sound.muted);
        assert_eq!(sound.volume, 37.0);
        sound.set_volume(0.0);
        assert!(sound.muted);
        sound.toggle();
        assert!(!sound.muted);
        assert_eq!(sound.volume, 37.0);
    }

    #[test]
    fn raising_volume_unmutes_and_respects_slider_limits() {
        let mut sound = Sound::default();
        sound.toggle();
        sound.set_volume(110.0);
        assert!(!sound.muted);
        assert_eq!(sound.volume, 100.0);
        sound.set_volume(-1.0);
        assert_eq!(sound.volume, 0.0);
        assert!(sound.muted);
    }
}
