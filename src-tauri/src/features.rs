use super::{storage, Shared};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::Read,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri::State;
use vvu3_core::guide::{Guide, Programme};

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub epg_url: String,
    pub epg_timezone_minutes: i32,
    pub replay_shift_minutes: i32,
    pub asr_endpoint: String,
    pub asr_model: String,
    pub asr_key: String,
    pub asr_language: String,
    pub ai_endpoint: String,
    pub ai_model: String,
    pub ai_key: String,
    pub translate_subtitles: bool,
    pub logo_template: String,
    pub asr_mode: String,
    pub offline_model: String,
    pub language_models: std::collections::BTreeMap<String, String>,
    pub language_action: String,
    pub subtitle_size: u32,
    pub subtitle_margin: u32,
    pub subtitle_color: String,
    pub subtitle_original_color: String,
    pub subtitle_align: String,
    pub subtitle_position: String,
    pub subtitle_order: String,
    pub record_captions: bool,
    pub theme: String,
    pub ai_provider: String,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            epg_url: String::new(),
            epg_timezone_minutes: 480,
            replay_shift_minutes: 0,
            asr_endpoint: std::env::var("VVU3_ASR_ENDPOINT").unwrap_or_default(),
            asr_model: std::env::var("VVU3_ASR_MODEL").unwrap_or_else(|_| "whisper-1".into()),
            asr_key: std::env::var("VVU3_ASR_KEY").unwrap_or_default(),
            asr_language: String::new(),
            ai_endpoint: std::env::var("VVU3_AI_ENDPOINT").unwrap_or_default(),
            ai_model: std::env::var("VVU3_AI_MODEL").unwrap_or_default(),
            ai_key: std::env::var("VVU3_AI_KEY").unwrap_or_default(),
            translate_subtitles: true,
            logo_template: String::new(),
            asr_mode: "online".into(),
            offline_model: "base".into(),
            language_models: Default::default(),
            language_action: "prompt".into(),
            subtitle_size: 28,
            subtitle_margin: 30,
            subtitle_color: "#74e4cf".into(),
            subtitle_original_color: "#ffffff".into(),
            subtitle_align: "center".into(),
            subtitle_position: "bottom".into(),
            subtitle_order: "below".into(),
            record_captions: false,
            theme: "glass".into(),
            ai_provider: "custom".into(),
        }
    }
}
impl Settings {
    pub fn translation_ready(&self) -> bool {
        self.translate_subtitles
            && !self.ai_endpoint.trim().is_empty()
            && !self.ai_model.trim().is_empty()
    }
}
pub struct Features {
    pub guide_epoch: AtomicU64,
    pub guide_revision: AtomicU64,
    pub dir: PathBuf,
    pub settings: Mutex<Settings>,
    pub guide: Mutex<Guide>,
    pub guide_ready: AtomicBool,
    pub guide_status: Mutex<String>,
    pub logos: Mutex<HashMap<String, String>>,
}
impl Features {
    pub fn load(dir: PathBuf, source_id: String) -> Result<Self, String> {
        // The guide cache can be tens of megabytes. Keep startup limited to settings and
        // let the first UI frame render while the encrypted cache is decoded in the background.
        let guide_ready = !dir.join("guide.json").exists();
        let mut settings: Settings = storage::load_value(&dir, "settings.json")?;
        settings.migrate_speech();
        Ok(Self {
            guide_epoch: AtomicU64::new(0),
            guide_revision: AtomicU64::new(0),
            settings: Mutex::new(settings),
            guide: Mutex::new(Guide {
                source_id,
                ..Default::default()
            }),
            guide_ready: AtomicBool::new(guide_ready),
            dir,
            guide_status: Mutex::new("尚未刷新节目单".into()),
            logos: Mutex::new(HashMap::new()),
        })
    }
    // Caller holds the model lock, so get_catalog/get_guide cannot see new channels
    // against old programmes. All cache writers check the epoch under this same lock.
    pub fn reset_guide(&self, source: Option<&crate::sources::Profile>) -> Result<u64, String> {
        let mut active = self.guide.lock().map_err(|_| "节目单不可用")?;
        let epoch = self.guide_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        let source_id = source.map_or_else(|| active.source_id.clone(), |p| p.id.clone());
        *active = Guide {
            source_id,
            ..Default::default()
        };
        self.guide_ready.store(true, Ordering::Release);
        self.guide_revision.fetch_add(1, Ordering::Release);
        self.logos.lock().map_err(|_| "台标缓存不可用")?.clear();
        *self.guide_status.lock().map_err(|_| "节目单不可用")? = if source.is_some_and(|p| {
            self.settings
                .lock()
                .is_ok_and(|s| p.auto_guide(&s.epg_url).is_some())
        }) {
            "正在加载当前来源节目单"
        } else {
            "当前来源未配置节目单"
        }
        .into();
        if self.dir.join("guide.json").exists() {
            storage::save_value(&self.dir, "guide.json", &*active)?;
        }
        Ok(epoch)
    }
    fn accept_startup_cache(&self, result: Result<Guide, String>) {
        let Ok(mut active) = self.guide.lock() else {
            return;
        };
        if self.guide_epoch.load(Ordering::Acquire) != 0 || self.guide_ready.load(Ordering::Acquire)
        {
            return;
        }
        match result {
            Ok(guide) if guide.source_id == active.source_id => {
                let count: usize = guide.programmes.values().map(Vec::len).sum();
                *active = guide;
                if let Ok(mut status) = self.guide_status.lock() {
                    *status = format!("已载入 {count} 条缓存节目");
                }
                self.guide_revision.fetch_add(1, Ordering::Release);
            }
            Err(error) => {
                if let Ok(mut status) = self.guide_status.lock() {
                    *status = format!("节目单缓存加载失败：{error}");
                }
            }
            _ => {}
        }
        self.guide_ready.store(true, Ordering::Release);
    }
}

pub fn load_cached_guide(state: &super::AppState) {
    let features = &state.features;
    if !features.guide_ready.load(Ordering::Acquire) {
        features.accept_startup_cache(storage::load_value(&features.dir, "guide.json"));
    }
}
pub fn validate_endpoint(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Ok(());
    }
    let u = reqwest::Url::parse(value).map_err(|_| "服务地址格式错误")?;
    if u.scheme() == "https"
        || (u.scheme() == "http" && matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "::1")))
    {
        Ok(())
    } else {
        Err("远端 AI 服务须使用 HTTPS；本机服务可用 HTTP".into())
    }
}
#[tauri::command(async)]
pub fn get_settings(state: State<'_, Shared>) -> Result<serde_json::Value, String> {
    let settings = state.features.settings.lock().map_err(|_| "设置不可用")?;
    let mut value = serde_json::to_value(&*settings).map_err(|_| "读取设置失败")?;
    value["asr_key_set"] = (!settings.asr_key.is_empty()).into();
    value["ai_key_set"] = (!settings.ai_key.is_empty()).into();
    value["asr_key"] = "".into();
    value["ai_key"] = "".into();
    Ok(value)
}
#[tauri::command(async)]
pub fn save_settings(state: State<'_, Shared>, mut settings: Settings) -> Result<(), String> {
    settings.normalize_language();
    if !["online", "offline"].contains(&settings.asr_mode.as_str())
        || !(12..=72).contains(&settings.subtitle_size)
        || settings.subtitle_margin > 240
        || !["left", "center", "right"].contains(&settings.subtitle_align.as_str())
        || !["top", "center", "bottom"].contains(&settings.subtitle_position.as_str())
        || !["above", "below", "translation_only"].contains(&settings.subtitle_order.as_str())
        || !["prompt", "auto", "dismiss", "off"].contains(&settings.language_action.as_str())
    {
        return Err("字幕设置超出范围".into());
    }
    for c in [&settings.subtitle_color, &settings.subtitle_original_color] {
        if c.len() != 7
            || !c.starts_with('#')
            || !c.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
        {
            return Err("字幕颜色格式错误".into());
        }
    }
    crate::models::catalog_entry(&settings.offline_model)?;
    if settings.asr_mode == "offline" {
        settings.check_recognition()?;
    }
    for (language, model) in &settings.language_models {
        if !["en", "ja", "de", "zh", "fr", "es", "ko"].contains(&language.as_str()) {
            return Err("语言模型配置无效".into());
        }
        crate::models::catalog_entry(model)?;
    }
    validate_endpoint(&settings.asr_endpoint)?;
    validate_endpoint(&settings.ai_endpoint)?;
    if !(-840..=840).contains(&settings.epg_timezone_minutes)
        || !(-1440..=1440).contains(&settings.replay_shift_minutes)
    {
        return Err("时间偏移超出范围".into());
    }
    if settings.asr_model.len() > 200
        || settings.ai_model.len() > 200
        || settings.asr_key.len() > 4096
        || settings.ai_key.len() > 4096
        || settings.asr_endpoint.len() > 4096
        || settings.ai_endpoint.len() > 4096
        || settings.epg_url.len() > 8192
        || settings.logo_template.len() > 4096
    {
        return Err("设置内容过长".into());
    }
    if !settings.epg_url.is_empty() {
        validate_http(&settings.epg_url)?;
    }
    if !settings.logo_template.is_empty() {
        validate_http(&settings.logo_template.replace("{name}", "channel"))?;
    }
    let mut worker = state
        .ai
        .try_lock()
        .map_err(|_| "AI 正在处理任务，请稍后保存设置")?;
    let mut old = state.features.settings.lock().map_err(|_| "设置不可用")?;
    settings.keep_saved_keys(&old);
    settings.recognition_service()?;
    storage::save_value(&state.features.dir, "settings.json", &settings)?;
    let logos_changed = settings.logo_template != old.logo_template;
    let guide_changed = settings.epg_url != old.epg_url && !settings.epg_url.is_empty();
    // Saving only the journal preference must not restart ASR or cancel a translation.
    old.record_captions = settings.record_captions;
    let reconfigure = *old != settings;
    *old = settings;
    *worker = None;
    drop(old);
    drop(worker);
    if guide_changed {
        let app = state.inner().clone();
        std::thread::spawn(move || {
            let _ = refresh_guide_blocking(&app, false);
        });
    }
    if reconfigure {
        state.captions.revision.fetch_add(1, Ordering::Release);
        crate::captions::refresh(state.inner());
    }
    if logos_changed {
        if let Ok(mut logos) = state.features.logos.lock() {
            logos.clear();
        }
    }
    Ok(())
}
pub fn validate_http(value: &str) -> Result<(), String> {
    let u = reqwest::Url::parse(value).map_err(|_| "地址格式错误")?;
    if matches!(u.scheme(), "http" | "https") {
        Ok(())
    } else {
        Err("地址须使用 HTTP(S)".into())
    }
}
fn fetch(value: &str, max: usize) -> Result<Vec<u8>, String> {
    validate_http(value)?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(25))
        .redirect(reqwest::redirect::Policy::limited(4))
        .build()
        .map_err(|_| "网络初始化失败")?;
    let response = client.get(value).send().map_err(|_| "网络请求失败或超时")?;
    if !response.status().is_success() {
        return Err(format!("服务器返回 HTTP {}", response.status().as_u16()));
    }
    let mut bytes = Vec::new();
    response
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "下载失败")?;
    if bytes.len() > max {
        return Err("下载内容超过大小限制".into());
    }
    Ok(bytes)
}
pub fn import_guide_expected(
    state: &super::AppState,
    bytes: Vec<u8>,
    base: &str,
    epoch: u64,
) -> Result<usize, String> {
    let offset = state
        .features
        .settings
        .lock()
        .map_err(|_| "设置不可用")?
        .epg_timezone_minutes
        * 60;
    let data = if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(bytes.as_slice())
            .take(vvu3_core::guide::MAX_XML as u64 + 1)
            .read_to_end(&mut out)
            .map_err(|_| "节目单 gzip 解压失败")?;
        out
    } else {
        bytes
    };
    let mut guide = vvu3_core::guide::parse_xmltv(&data, offset)?;
    let shift = state.model.lock().map_err(|_| "播放状态不可用")?.epg_shift as i64 * 60;
    for rows in guide.programmes.values_mut() {
        for p in rows {
            p.start += shift;
            p.end += shift;
        }
    }
    for entry in guide.channels.values_mut() {
        if !entry.icon.is_empty() {
            entry.icon = reqwest::Url::parse(base)
                .ok()
                .and_then(|b| b.join(&entry.icon).ok())
                .map(|u| u.to_string())
                .unwrap_or_else(|| entry.icon.clone());
        }
    }
    let count = guide.programmes.values().map(Vec::len).sum();
    // Serialize update and persistence together, preserving the last usable guide on failure.
    let mut active = state.features.guide.lock().map_err(|_| "节目单不可用")?;
    if state
        .features
        .guide_epoch
        .load(std::sync::atomic::Ordering::SeqCst)
        != epoch
    {
        return Err("来源已切换，已忽略旧节目单".into());
    }
    guide.source_id.clone_from(&active.source_id);
    storage::save_value(&state.features.dir, "guide.json", &guide)?;
    *active = guide;
    state.features.guide_ready.store(true, Ordering::Release);
    state
        .features
        .guide_revision
        .fetch_add(1, Ordering::Release);
    *state
        .features
        .guide_status
        .lock()
        .map_err(|_| "节目单状态不可用")? = format!("已载入 {count} 条节目");
    state
        .features
        .logos
        .lock()
        .map_err(|_| "台标缓存不可用")?
        .clear();
    Ok(count)
}
pub fn refresh_guide_blocking(state: &super::AppState, manual: bool) -> Result<usize, String> {
    let epoch = state
        .features
        .guide_epoch
        .load(std::sync::atomic::Ordering::SeqCst);
    let mut url = state
        .features
        .settings
        .lock()
        .map_err(|_| "设置不可用")?
        .epg_url
        .clone();
    let mut request_headers = std::collections::BTreeMap::new();
    {
        let lib = state.sources.0.lock().map_err(|_| "直播源不可用")?;
        if let Some(p) = lib.profiles.iter().find(|p| p.id == lib.selected) {
            if !p.epg_url.is_empty() {
                request_headers = crate::sources::headers(p)?;
                url = p.epg_url.clone();
            } else if !manual && p.auto_guide(&url).is_none() {
                url.clear();
            }
        }
    }
    if url.is_empty() {
        return Err("请先填写 XMLTV 节目单地址，或导入本地 XML/XML.GZ".into());
    }
    let result = crate::sources::fetch(&url, &request_headers)
        .and_then(|b| import_guide_expected(state, b, &url, epoch));
    if let Err(e) = &result {
        if let Ok(mut status) = state.features.guide_status.lock() {
            if state
                .features
                .guide_epoch
                .load(std::sync::atomic::Ordering::SeqCst)
                != epoch
            {
                return result;
            }
            *status = format!("更新失败，保留已有节目单：{e}");
            state
                .features
                .guide_revision
                .fetch_add(1, Ordering::Release);
        }
    }
    result
}
#[tauri::command]
pub async fn refresh_guide(state: State<'_, Shared>) -> Result<usize, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || refresh_guide_blocking(&state, true))
        .await
        .map_err(|_| "节目单任务失败")?
}
#[tauri::command]
pub async fn import_guide_file(state: State<'_, Shared>) -> Result<Option<usize>, String> {
    let epoch = state.features.guide_epoch.load(Ordering::Acquire);
    let Some(path) = rfd::FileDialog::new()
        .add_filter("XMLTV 节目单", &["xml", "xmltv", "gz"])
        .pick_file()
    else {
        return Ok(None);
    };
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut data = Vec::new();
        fs::File::open(&path)
            .map_err(|_| "节目单文件无法打开")?
            .take(32 * 1024 * 1024 + 1)
            .read_to_end(&mut data)
            .map_err(|_| "节目单读取失败")?;
        if data.len() > 32 * 1024 * 1024 {
            return Err("节目单文件超过 32 MiB".into());
        }
        import_guide_expected(&state, data, "", epoch).map(Some)
    })
    .await
    .map_err(|_| "节目单导入任务失败")?
}
#[tauri::command(async)]
pub fn get_guide(
    state: State<'_, Shared>,
    id: String,
    day_start: Option<i64>,
    day_end: Option<i64>,
) -> Result<serde_json::Value, String> {
    let model = state.model.lock().map_err(|_| "频道状态不可用")?;
    let c = model
        .catalog
        .channels
        .iter()
        .find(|c| c.id == id)
        .cloned()
        .ok_or("请先选择频道")?;
    let days = model.replay_days;
    let (shift, timezone) = replay_clock(&state.features, model.replay_shift)?;
    let guide = state.features.guide.lock().map_err(|_| "节目单不可用")?;
    drop(model);
    let now = now();
    let rules: Vec<_> = c
        .routes
        .iter()
        .filter_map(|r| r.replay_rule(days))
        .collect();
    let replay_days = rules.iter().map(|r| r.days).max().unwrap_or(0);
    let programmes = guide.rows_for(&c);
    let rows: Vec<_> = programmes
        .iter()
        .filter(|p| p.end > now - 14 * 86400 && p.start < now + 8 * 86400)
        // The right sidebar needs just the requested local day. Apply this
        // before computing replay URLs and serializing potentially weeks of EPG.
        .filter(|p| {
            // A programme that began before midnight may still be live today.
            day_start.is_none_or(|from| p.end > from) && day_end.is_none_or(|to| p.start < to)
        })
        .take(3000)
        .map(|p| {
            serde_json::json!({
                "start":p.start, "end":p.end, "title":p.title, "description":p.description,
                "live":p.start <= now && p.end > now,
                "replay":rules.iter().any(|rule| rule.url(p,now,shift,timezone,false).is_ok())
            })
        })
        .collect();
    let guide_status = state
        .features
        .guide_status
        .lock()
        .map_err(|_| "节目单状态不可用")?
        .clone();
    Ok(serde_json::json!({
        "channel":c.name, "source":guide.source_id, "programmes":rows, "status":guide_status, "now":now,
        "matched":!programmes.is_empty(), "replayDays":replay_days,
        "automatic":rules.iter().any(|r| r.automatic),
        "canUseTvod":rules.iter().any(|r| r.can_use_tvod)
    }))
}

fn replay_clock(features: &Features, profile_shift: i32) -> Result<(i32, i32), String> {
    let settings = features.settings.lock().map_err(|_| "设置不可用")?;
    Ok((
        settings.replay_shift_minutes + profile_shift,
        settings.epg_timezone_minutes,
    ))
}
#[tauri::command(async)]
pub fn replay(
    state: State<'_, Shared>,
    id: String,
    start: i64,
    end: i64,
    manual: Option<bool>,
    tvod: Option<bool>,
    preferred: Option<usize>,
    source_id: Option<String>,
) -> Result<vvu3_core::SessionKey, String> {
    let mut model = state.model.lock().map_err(|_| "播放状态不可用")?;
    if source_id.is_some_and(|source| source != model.source) {
        return Err("直播源已更换".into());
    }
    let c = model
        .catalog
        .channels
        .iter()
        .find(|c| c.id == id)
        .ok_or("频道不存在")?;
    let mut station = model.station(c);
    let (shift, timezone) = replay_clock(&state.features, model.replay_shift)?;
    let now = now();
    if manual.unwrap_or(false) {
        if !(1..=6 * 3600).contains(&end.saturating_sub(start)) || end > now {
            return Err("请选择已播出的时间段，单次最长 6 小时".into());
        }
    } else {
        let guide = state.features.guide.lock().map_err(|_| "节目单不可用")?;
        if !guide
            .rows_for(c)
            .iter()
            .any(|p| p.start == start && p.end == end)
        {
            return Err("节目单已变更，请刷新后重试".into());
        }
    }
    // Only times cross the IPC boundary. Always resolve the URL and headers from this catalog.
    let p = Programme {
        start,
        end,
        title: String::new(),
        description: String::new(),
    };
    let mut error = "此频道没有可用回看线路".to_string();
    let mut routes = c.routes.iter().enumerate().collect::<Vec<_>>();
    routes.sort_by_key(|(index, _)| Some(*index) != preferred);
    let route = routes
        .into_iter()
        .filter_map(|(_, r)| r.replay_rule(model.replay_days))
        .find_map(
            |rule| match rule.url(&p, now, shift, timezone, tvod.unwrap_or(false)) {
                Ok(url) => Some(vvu3_core::Route {
                    url,
                    ..rule.route.clone()
                }),
                Err(reason) => {
                    error = reason;
                    None
                }
            },
        )
        .ok_or_else(|| error)?;
    super::stop_for_switch(&state, &mut model)?;
    let key = super::play_route(&mut model, &route, None)?;
    station.archive = Some(route);
    model.playing = Some(station);
    model.catalog.current = Some(id);
    Ok(key)
}
#[tauri::command]
pub async fn channel_logo(state: State<'_, Shared>, id: String) -> Result<String, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = state
            .model
            .lock()
            .map_err(|_| "频道不可用")?
            .catalog
            .channels
            .iter()
            .find(|c| c.id == id)
            .cloned()
            .ok_or("频道不存在")?;
        let mut source = state
            .features
            .guide
            .lock()
            .map_err(|_| "节目单不可用")?
            .logo_for(&c);
        if source.is_empty() {
            let template = state
                .features
                .settings
                .lock()
                .map_err(|_| "设置不可用")?
                .logo_template
                .clone();
            if !template.is_empty() {
                let encoded: String = c
                    .name
                    .bytes()
                    .map(|b| {
                        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                            (b as char).to_string()
                        } else {
                            format!("%{b:02X}")
                        }
                    })
                    .collect();
                source = template.replace("{name}", &encoded);
            }
        }
        if source.is_empty() {
            return Ok(String::new());
        }
        let cache_key = vvu3_core::stable_id(&source);
        if let Some(value) = state
            .features
            .logos
            .lock()
            .map_err(|_| "台标缓存不可用")?
            .get(&cache_key)
        {
            return Ok(value.clone());
        }
        let bytes = fetch(&source, 1024 * 1024)?;
        let kind = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            "image/png"
        } else if bytes.starts_with(&[255, 216, 255]) {
            "image/jpeg"
        } else if bytes.starts_with(b"GIF8") {
            "image/gif"
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            "image/webp"
        } else {
            return Err("台标须为 PNG/JPEG/GIF/WebP 图片".into());
        };
        let value = format!("data:{kind};base64,{}", STANDARD.encode(bytes));
        let mut cache = state.features.logos.lock().map_err(|_| "台标缓存不可用")?;
        if cache.len() >= 256 {
            cache.clear();
        }
        cache.insert(cache_key, value.clone());
        Ok(value)
    })
    .await
    .map_err(|_| "台标任务失败")?
}

#[cfg(test)]
mod guide_tests {
    use super::*;

    #[test]
    fn startup_cache_requires_current_owner_and_epoch() {
        let f = Features::load(
            std::env::temp_dir().join(format!("vvu3-no-cache-{}", std::process::id())),
            "new".into(),
        )
        .unwrap();
        let cache = |owner: &str| {
            let mut guide = Guide {
                source_id: owner.into(),
                ..Default::default()
            };
            guide.channels.insert("test".into(), Default::default());
            Ok(guide)
        };
        f.guide_ready.store(false, Ordering::Release);
        f.accept_startup_cache(cache("old"));
        assert!(f.guide.lock().unwrap().channels.is_empty());
        f.guide_ready.store(false, Ordering::Release);
        f.accept_startup_cache(cache("new"));
        assert_eq!(f.guide.lock().unwrap().channels.len(), 1);
        f.reset_guide(None).unwrap();
        f.accept_startup_cache(cache("new"));
        assert!(f.guide.lock().unwrap().channels.is_empty());
        assert_eq!(f.guide_revision.load(Ordering::Acquire), 2);
    }
}
