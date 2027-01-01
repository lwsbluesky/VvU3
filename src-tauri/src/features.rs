use super::{storage, Shared};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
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
    pub target_language: String,
    pub skip_target_language: bool,
    pub logo_template: String,
    pub asr_mode: String,
    pub offline_model: String,
    pub language_models: std::collections::BTreeMap<String, String>,
    pub language_action: String,
    pub subtitle_font: String,
    pub subtitle_original_font: String,
    pub subtitle_size: u32,
    // Older settings used subtitle_size for both languages.
    pub subtitle_original_size: Option<u32>,
    pub subtitle_margin: u32,
    pub subtitle_height: u32,
    pub subtitle_width: u32,
    pub subtitle_color: String,
    pub subtitle_original_color: String,
    pub subtitle_align: String,
    pub subtitle_position: String,
    pub subtitle_order: String,
    pub record_captions: bool,
    pub recording_dir: String,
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
            target_language: "auto".into(),
            skip_target_language: false,
            logo_template: String::new(),
            asr_mode: "online".into(),
            offline_model: "base".into(),
            language_models: Default::default(),
            language_action: "prompt".into(),
            subtitle_font: String::new(),
            subtitle_original_font: String::new(),
            subtitle_size: 28,
            subtitle_original_size: None,
            subtitle_margin: 30,
            subtitle_height: 20,
            subtitle_width: 90,
            subtitle_color: "#74e4cf".into(),
            subtitle_original_color: "#ffffff".into(),
            subtitle_align: "center".into(),
            subtitle_position: "bottom".into(),
            subtitle_order: "below".into(),
            record_captions: false,
            recording_dir: String::new(),
            theme: "dark".into(),
            ai_provider: "custom".into(),
        }
    }
}
#[test]
fn recording_path_follows_the_data_directory_until_overridden() {
    let data = std::env::temp_dir();
    let mut settings: Settings = serde_json::from_str("{}").unwrap();
    assert_eq!(
        settings.recording_directory(&data).unwrap(),
        data.join("recordings")
    );
    let custom = data.join("自选 录像");
    settings.recording_dir = custom.to_string_lossy().into_owned();
    assert_eq!(settings.recording_directory(&data).unwrap(), custom);
    for bad in [
        "../foo",
        "C:relative",
        "file:///foo",
        "D:\\bad\0name",
        r"\\.\PhysicalDrive0",
    ] {
        settings.recording_dir = bad.into();
        assert!(settings.recording_directory(&data).is_err());
    }
}
#[test]
fn missing_theme_defaults_to_dark_but_saved_choices_survive() {
    let old: Settings = serde_json::from_str("{}").unwrap();
    assert_eq!(old.theme, "dark");
    for theme in ["light", "glass", "dark"] {
        let saved: Settings = serde_json::from_value(serde_json::json!({"theme":theme})).unwrap();
        assert_eq!(saved.theme, theme);
    }
}
impl Settings {
    fn recording_directory(&self, data_dir: &Path) -> Result<PathBuf, String> {
        let dir = self.recording_dir.trim();
        if dir.is_empty() {
            return Ok(data_dir.join("recordings"));
        }
        let path = Path::new(dir);
        if !path.is_absolute()
            || dir
                .chars()
                .any(|c| c.is_control() || matches!(c, '"' | '<' | '>' | '|' | '*' | '?'))
            || dir.replace('/', "\\").starts_with(r"\\.\")
        {
            return Err("请选择录像目录或输入完整的文件夹路径".into());
        }
        Ok(path.to_owned())
    }

    pub fn translation_ready(&self) -> bool {
        self.translate_subtitles
            && !self.ai_endpoint.trim().is_empty()
            && !self.ai_model.trim().is_empty()
    }

    // Only inputs to recognition, language routing and translation invalidate
    // queued audio, translations and the active worker's context.
    fn caption_pipeline_changed(&self, old: &Self) -> bool {
        self.asr_mode != old.asr_mode
            || self.asr_endpoint != old.asr_endpoint
            || self.asr_model != old.asr_model
            || self.asr_key != old.asr_key
            || self.asr_language != old.asr_language
            || self.offline_model != old.offline_model
            || self.language_models != old.language_models
            || self.language_action != old.language_action
            || self.ai_provider != old.ai_provider
            || self.ai_endpoint != old.ai_endpoint
            || self.ai_model != old.ai_model
            || self.ai_key != old.ai_key
            || self.translate_subtitles != old.translate_subtitles
            || self.target_language != old.target_language
            || self.skip_target_language != old.skip_target_language
    }
}
#[test]
fn appearance_preserves_caption_workers_but_language_and_service_changes_restart_them() {
    let old = Settings::default();
    let mut next = Settings {
        subtitle_font: "Arial".into(),
        subtitle_original_size: Some(42),
        subtitle_order: "translation_only".into(),
        subtitle_position: "top".into(),
        subtitle_color: "#123456".into(),
        record_captions: true,
        theme: "light".into(),
        ..old.clone()
    };
    assert!(!next.caption_pipeline_changed(&old));
    next.target_language = "zh".into();
    assert!(next.caption_pipeline_changed(&old));
    next.target_language.clone_from(&old.target_language);
    next.asr_key.push('x');
    assert!(next.caption_pipeline_changed(&old));
}
pub struct Features {
    pub guide_epoch: AtomicU64,
    pub guide_revision: AtomicU64,
    pub dir: PathBuf,
    pub settings: Mutex<Settings>,
    pub guide: Mutex<Guide>,
    pub guide_ready: AtomicBool,
    pub guide_status: Mutex<String>,
    logos: crate::logos::Cache,
}
impl Features {
    pub fn recording_directory(&self) -> Result<PathBuf, String> {
        self.settings
            .lock()
            .map_err(|_| "设置不可用")?
            .recording_directory(&self.dir)
    }

    pub fn load(dir: PathBuf, source_id: String) -> Result<Self, String> {
        // The guide cache can be tens of megabytes. Keep startup limited to settings and
        // let the first UI frame render while the encrypted cache is decoded in the background.
        let guide_ready = !dir.join("guide.json").exists();
        let mut settings: Settings = storage::load_value(&dir, "settings.json")?;
        settings
            .subtitle_original_size
            .get_or_insert(settings.subtitle_size);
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
            logos: crate::logos::Cache::default(),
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
    value["default_recording_dir"] = serde_json::json!(state.features.dir.join("recordings"));
    value["asr_key_set"] = (!settings.asr_key.is_empty()).into();
    value["ai_key_set"] = (!settings.ai_key.is_empty()).into();
    value["asr_key"] = "".into();
    value["ai_key"] = "".into();
    Ok(value)
}
#[tauri::command(async)]
pub fn save_settings(state: State<'_, Shared>, mut settings: Settings) -> Result<(), String> {
    settings.normalize_language();
    let original_size = *settings
        .subtitle_original_size
        .get_or_insert(settings.subtitle_size);
    if !["online", "offline"].contains(&settings.asr_mode.as_str())
        || !(12..=72).contains(&settings.subtitle_size)
        || !(12..=72).contains(&original_size)
        || settings.subtitle_margin > 240
        || !(1..=100).contains(&settings.subtitle_height)
        || !(1..=100).contains(&settings.subtitle_width)
        || (settings.target_language != "auto"
            && vvu3_core::translation::Target::fixed(&settings.target_language).is_none())
        || !["left", "center", "right"].contains(&settings.subtitle_align.as_str())
        || !["top", "center", "bottom"].contains(&settings.subtitle_position.as_str())
        || !["above", "below", "translation_only"].contains(&settings.subtitle_order.as_str())
        || !["prompt", "auto", "dismiss", "off"].contains(&settings.language_action.as_str())
    {
        return Err("字幕设置超出范围".into());
    }
    for font in [&settings.subtitle_font, &settings.subtitle_original_font] {
        if !crate::subtitle_layout::valid_font(font) {
            return Err("请填写有效的字幕字体名称".into());
        }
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
    settings.recording_dir = settings.recording_dir.trim().to_owned();
    let changed_dir = state
        .features
        .settings
        .lock()
        .map_err(|_| "设置不可用")?
        .recording_dir
        != settings.recording_dir;
    if changed_dir && !settings.recording_dir.is_empty() {
        let dir = settings.recording_directory(&state.features.dir)?;
        fs::create_dir_all(dir).map_err(|_| "无法创建录像目录，请检查路径和写入权限")?;
    }
    let mut old = state.features.settings.lock().map_err(|_| "设置不可用")?;
    settings.keep_saved_keys(&old);
    settings.recognition_service()?;
    let reconfigure = settings.caption_pipeline_changed(&old);
    let worker = if reconfigure {
        Some(
            state
                .ai
                .try_lock()
                .map_err(|_| "AI 正在处理任务，请稍后保存设置")?,
        )
    } else {
        None
    };
    storage::save_value(&state.features.dir, "settings.json", &settings)?;
    let guide_changed = settings.epg_url != old.epg_url && !settings.epg_url.is_empty();
    let changed = *old != settings;
    *old = settings;
    drop(old);
    if let Some(mut worker) = worker {
        *worker = None;
    }
    if guide_changed {
        let app = state.inner().clone();
        std::thread::spawn(move || {
            let _ = refresh_guide_blocking(&app, false);
        });
    }
    if reconfigure {
        state.captions.revision.fetch_add(1, Ordering::Release);
        crate::captions::refresh(state.inner());
    } else if changed {
        crate::captions::restyle(state.inner());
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
// Try the selected line first. Only an inferred PLTV rule may synthesize a
// TVOD variant. Other lines must independently pass the same window checks.
fn archive_routes(
    routes: &[vvu3_core::Route],
    preferred: Option<usize>,
    tvod: bool,
    days: u32,
    p: &Programme,
    now: i64,
    clock: (i32, i32),
) -> Result<Vec<vvu3_core::Route>, String> {
    let mut result = Vec::<vvu3_core::Route>::new();
    let mut error = "此频道没有可用回看线路".to_owned();
    let indices = preferred
        .filter(|&i| i < routes.len())
        .into_iter()
        .chain((0..routes.len()).filter(|i| Some(*i) != preferred));
    for i in indices {
        let Some(rule) = routes[i].replay_rule(days) else {
            continue;
        };
        for variant in std::iter::once(tvod).chain((!tvod && rule.can_use_tvod).then_some(true)) {
            let url = match rule.url(p, now, clock.0, clock.1, variant) {
                Ok(url) => url,
                Err(reason) => {
                    error = reason;
                    break;
                }
            };
            if result
                .iter()
                .any(|r| r.url == url && r.headers == rule.route.headers)
            {
                continue;
            }
            result.push(vvu3_core::Route {
                url,
                ..rule.route.clone()
            });
            // Bound decoder retries even for badly merged channel lists.
            if result.len() == 4 {
                return Ok(result);
            }
        }
    }
    if result.is_empty() {
        Err(error)
    } else {
        Ok(result)
    }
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
    let routes = archive_routes(
        &c.routes,
        preferred,
        tvod.unwrap_or(false),
        model.replay_days,
        &p,
        now,
        (shift, timezone),
    )?;
    super::stop_for_switch(&state, &mut model)?;
    let key = super::play_archive(&mut model, &routes)?;
    station.archive = Some(routes);
    model.playing = Some(station);
    model.catalog.current = Some(id);
    Ok(key)
}
#[tauri::command]
pub async fn channel_logo(state: State<'_, Shared>, id: String) -> Result<String, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let model = state.model.lock().map_err(|_| "频道不可用")?;
        if !model.profile_logos {
            return Ok(String::new());
        }
        let c = model
            .catalog
            .channels
            .iter()
            .find(|c| c.id == id)
            .ok_or("频道不存在")?;
        let mut source = state
            .features
            .guide
            .lock()
            .map_err(|_| "节目单不可用")?
            .logo_for(c);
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
        drop(model);
        validate_http(&source)?;
        state.features.logos.get(&state.features.dir, &source, || {
            fetch(&source, crate::logos::MAX_IMAGE)
        })
    })
    .await
    .map_err(|_| "台标任务失败")?
}

#[cfg(test)]
mod guide_tests {
    use super::*;

    #[test]
    fn replay_order_respects_templates_windows_and_manual_tvod() {
        use vvu3_core::Route;
        let now = 1_800_000_000;
        let p = Programme {
            start: now - 172800,
            end: now - 171000,
            title: String::new(),
            description: String::new(),
        };
        let auto = Route {
            url: "https://example.invalid/PLTV/a?quality=hd".into(),
            ..Default::default()
        };
        let template = Route {
            url: "https://example.invalid/PLTV/b".into(),
            catchup_mode: "append".into(),
            catchup_days: 3,
            catchup: "?begin={utc}".into(),
            ..Default::default()
        };
        let expired = Route {
            catchup_days: 1,
            url: "https://example.invalid/PLTV/expired".into(),
            ..Default::default()
        };
        let disabled = Route {
            catchup_mode: "none".into(),
            url: "https://example.invalid/PLTV/disabled".into(),
            ..Default::default()
        };
        let inputs = [template, expired, disabled, auto.clone(), auto];
        let run = |preferred, tvod| {
            archive_routes(&inputs, Some(preferred), tvod, 7, &p, now, (0, 480)).unwrap()
        };
        let normal = run(3, false);
        assert_eq!(normal.len(), 3);
        assert!(normal[0].url.contains("/PLTV/a?quality=hd&playseek="));
        assert_eq!(normal[1].url, normal[0].url.replace("/PLTV/", "/TVOD/"));
        assert!(normal[2]
            .url
            .ends_with(&format!("/PLTV/b?begin={}", p.start)));
        let forced = run(0, true);
        assert_eq!(forced.len(), 2);
        assert_eq!(forced[0].url, normal[2].url);
        assert_eq!(forced[1].url, normal[1].url);
        assert!(archive_routes(&inputs[1..3], None, false, 7, &p, now, (0, 480)).is_err());
    }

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
