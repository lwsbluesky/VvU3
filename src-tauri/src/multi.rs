use crate::{player::Player, Shared};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::State;
pub struct Pane {
    pub player: Player,
    pub video: isize,
    pub(crate) station: Option<crate::Station>,
}
pub struct Multi(pub Mutex<Vec<Pane>>);
pub fn close_all(state: &crate::AppState) -> Result<(), String> {
    let mut panes = state.multi.0.lock().map_err(|_| "多画面不可用")?;
    let closing = std::mem::take(&mut *panes);
    drop(panes);
    for pane in closing {
        let hwnd = pane.video;
        drop(pane);
        close_window(hwnd);
    }
    Ok(())
}
#[tauri::command(async)]
pub fn multi_exit(state: State<'_, Shared>) -> Result<(), String> {
    // multi_focus swaps the selected player into the main model. Leave it running.
    close_all(&state)
}
#[derive(Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}
impl Rect {
    // WebView2 rounds viewport dimensions to CSS pixels. At 150% scaling,
    // 2134 x 1334 CSS pixels can describe a 3200 x 2000 client area.
    // Keep the sidebar offset and use native pixels for the far edges.
    fn fit_client(&mut self, width: u32, height: u32) {
        self.width = (width as i32).saturating_sub(self.x).max(1);
        self.height = (height as i32).saturating_sub(self.y).max(1);
    }
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub index: usize,
    pub video_id: i32,
    pub id: String,
    pub name: String,
    pub source: String,
    pub routes: usize,
    pub playback: crate::player::Playback,
}
fn place(video: isize, r: &Rect, visible: bool, overlays: &[Option<Rect>]) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::{
            Graphics::Gdi::{CombineRgn, CreateRectRgn, DeleteObject, SetWindowRgn, RGN_DIFF},
            UI::WindowsAndMessaging::*,
        };
        let width = r.width.max(1);
        let height = r.height.max(1);
        SetWindowPos(
            video as _,
            HWND_TOP,
            r.x,
            r.y,
            width,
            height,
            SWP_NOACTIVATE,
        );
        let mut region: windows_sys::Win32::Graphics::Gdi::HRGN = std::ptr::null_mut();
        for overlay in overlays.iter().flatten().filter(|_| visible) {
            // Keep WebView controls and notifications above native video.
            let left = overlay.x.saturating_sub(r.x).clamp(0, width);
            let top = overlay.y.saturating_sub(r.y).clamp(0, height);
            let right = left.max(
                overlay
                    .x
                    .saturating_add(overlay.width)
                    .saturating_sub(r.x)
                    .clamp(0, width),
            );
            let bottom = top.max(
                overlay
                    .y
                    .saturating_add(overlay.height)
                    .saturating_sub(r.y)
                    .clamp(0, height),
            );
            if left < right && top < bottom {
                if region.is_null() {
                    region = CreateRectRgn(0, 0, width, height);
                }
                let hole = CreateRectRgn(left, top, right, bottom);
                if !region.is_null() && !hole.is_null() {
                    CombineRgn(region, region, hole, RGN_DIFF);
                }
                if !hole.is_null() {
                    DeleteObject(hole as _);
                }
            }
        }
        if SetWindowRgn(video as _, region, 1) == 0 && !region.is_null() {
            DeleteObject(region as _);
        }
        ShowWindow(
            video as _,
            if visible { SW_SHOWNOACTIVATE } else { SW_HIDE },
        );
    }
}
#[tauri::command]
pub async fn multi_add(
    state: State<'_, Shared>,
    window: tauri::Window,
    id: String,
) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    let source_epoch = state.features.guide_epoch.load(Ordering::Acquire);
    let station = {
        let m = state.model.lock().map_err(|_| "频道不可用")?;
        m.station(
            m.catalog
                .channels
                .iter()
                .find(|c| c.id == id)
                .ok_or("频道不存在")?,
        )
    };
    let shared = state.inner().clone();
    let owner = station.source.clone();
    let route = station.channel.routes.first().cloned().ok_or("没有线路")?;
    let route = tauri::async_runtime::spawn_blocking(move || {
        crate::sources::resolve(&shared, &route, &owner)
    })
    .await
    .map_err(|_| "解析线路失败")??;
    // Never hold the panes lock while waiting for the UI thread.
    let video = crate::desktop::on_main(window, |w| crate::desktop::create_video(&w)).await?;
    let dll = if state.runtime.join("libmpv-2.dll").exists() {
        state.runtime.join("libmpv-2.dll")
    } else {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../runtime/libmpv-2.dll")
    };
    let result = (|| {
        let _model = state.model.lock().map_err(|_| "播放不可用")?;
        let mut panes = state.multi.0.lock().map_err(|_| "多画面不可用")?;
        if source_epoch != state.features.guide_epoch.load(Ordering::Acquire) {
            return Err("直播源已更换".into());
        }
        if panes.len() >= 3 {
            return Err("最多同时播放四个频道".into());
        }
        let mut player = Player::new(&dll, video)?;
        player.set_property("mute", "yes")?;
        player.load_resolved(&route, None)?;
        panes.push(Pane {
            player,
            video,
            station: Some(station),
        });
        Ok(())
    })();
    if result.is_err() {
        close_window(video);
    }
    result
}
pub(crate) fn close_window(video: isize) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        PostMessageW(video as _, WM_CLOSE, 0, 0);
    }
}
#[tauri::command(async)]
pub fn multi_close(
    state: State<'_, Shared>,
    index: usize,
    video_id: Option<i32>,
) -> Result<(), String> {
    let mut panes = state.multi.0.lock().map_err(|_| "多画面不可用")?;
    check_pane(&panes, index, video_id)?;
    let pane = panes.remove(index - 1);
    drop(panes);
    let h = pane.video;
    drop(pane);
    close_window(h);
    Ok(())
}
// Reject clicks sent before a close or promotion changed the pane indices.
fn check_pane(panes: &[Pane], index: usize, video_id: Option<i32>) -> Result<(), String> {
    let p = panes
        .get(index.checked_sub(1).ok_or("请选择副画面")?)
        .ok_or("画面不存在")?;
    if video_id.is_some_and(|id| id != crate::desktop::video_id(p.video)) {
        return Err("画面已更换".into());
    }
    Ok(())
}
#[tauri::command(async)]
pub fn multi_focus(
    state: State<'_, Shared>,
    index: usize,
    video_id: Option<i32>,
) -> Result<vvu3_core::SessionKey, String> {
    let mut m = state.model.lock().map_err(|_| "播放不可用")?;
    let mut panes = state.multi.0.lock().map_err(|_| "多画面不可用")?;
    check_pane(&panes, index, video_id)?;
    handover(&state, &mut m, &mut panes[index - 1])
}
fn handover(
    state: &crate::AppState,
    m: &mut crate::Model,
    p: &mut Pane,
) -> Result<vvu3_core::SessionKey, String> {
    let sound = m.sound;
    let audio_only = m.audio_only;
    let main = m.player.as_mut().ok_or("内核不可用")?;
    main.finish_recording();
    main.set_property("mute", "yes")?;
    // Silence the old output before unmuting the new one, without reloading
    // either stream. Restore the original output if handover fails.
    let handover = (|| {
        if audio_only {
            main.set_property("vid", "auto")?;
            p.player.set_property("vid", "no")?;
        }
        sound.apply(&mut p.player)
    })();
    if let Err(error) = handover {
        let _ = p.player.set_property("mute", "yes");
        if audio_only {
            let _ = p.player.set_property("vid", "auto");
            let _ = main.set_property("vid", "no");
        }
        let _ = sound.apply(main);
        return Err(error);
    }
    state.captions.stop();
    main.clear_captions();
    std::mem::swap(main, &mut p.player);
    std::mem::swap(&mut m.video, &mut p.video);
    std::mem::swap(&mut m.playing, &mut p.station);
    m.catalog.current = m
        .playing
        .as_ref()
        .and_then(|w| w.selected(&m.source, &m.catalog));
    m.key.tune();
    Ok(m.key)
}
#[tauri::command(async)]
pub fn multi_status(state: State<'_, Shared>) -> Result<Vec<View>, String> {
    let mut panes = state.multi.0.lock().map_err(|_| "多画面不可用")?;
    Ok(panes
        .iter_mut()
        .enumerate()
        .map(|(i, p)| View {
            index: i + 1,
            video_id: crate::desktop::video_id(p.video),
            id: p
                .station
                .as_ref()
                .map(|w| w.channel.id.clone())
                .unwrap_or_default(),
            name: p
                .station
                .as_ref()
                .map(|w| w.channel.name.clone())
                .unwrap_or_else(|| "本地媒体".into()),
            source: p
                .station
                .as_ref()
                .map(|w| w.source.clone())
                .unwrap_or_default(),
            routes: p.station.as_ref().map_or(1, |w| w.channel.routes.len()),
            playback: p.player.status(),
        })
        .collect())
}
#[tauri::command]
pub fn layout_videos(
    window: tauri::Window,
    state: State<'_, Shared>,
    mut rects: Vec<Rect>,
    visible: bool,
    show_main: Option<bool>,
    fit_client: Option<bool>,
    generation: Option<u64>,
    overlay: Option<Rect>,
    notice: Option<Rect>,
    close_button: Option<Rect>,
    recording_notice: Option<Rect>,
    recording_badge: Option<Rect>,
) -> Result<bool, String> {
    #[cfg(windows)]
    if !visible {
        crate::desktop::hide_videos(&window)?;
        return Ok(true);
    }
    // A tune may be inside libmpv or persisting a large catalog. Do not make
    // the message pump wait on it. The frontend retries only its latest layout.
    let (main, hide_main, videos) = {
        let Ok(m) = state.model.try_lock() else {
            return Ok(false);
        };
        let Ok(panes) = state.multi.0.try_lock() else {
            return Ok(false);
        };
        (
            m.video,
            m.audio_only
                || generation.is_some_and(|g| g != m.key.generation)
                || !m.player.as_ref().is_some_and(Player::started),
            panes.iter().map(|p| p.video).collect::<Vec<_>>(),
        )
    };
    let overlays = [
        overlay,
        notice,
        close_button,
        recording_notice,
        recording_badge,
    ];
    if let Some(r) = rects.first_mut() {
        if fit_client.unwrap_or(false) {
            if let Ok(size) = window.inner_size() {
                r.fit_client(size.width, size.height);
            }
        }
        place(
            main,
            r,
            visible && show_main.unwrap_or(true) && !hide_main,
            &overlays,
        );
    }
    for (i, video) in videos.into_iter().enumerate() {
        if let Some(r) = rects.get(i + 1) {
            place(video, r, visible, &overlays);
        } else {
            // Zoom and fullscreen leave the other players connected. Don't
            // resize their render targets to 1x1 every time the bar moves.
            #[cfg(windows)]
            unsafe {
                use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
                ShowWindow(video as _, SW_HIDE);
            }
        }
    }
    Ok(true)
}
#[tauri::command(async)]
pub fn audio_only(state: State<'_, Shared>, enabled: bool) -> Result<(), String> {
    let mut m = state.model.lock().map_err(|_| "播放不可用")?;
    let player = m.player.as_mut().ok_or("内核不可用")?;
    if enabled {
        player.finish_recording();
    }
    player.set_property("vid", if enabled { "no" } else { "auto" })?;
    m.audio_only = enabled;
    Ok(())
}
#[tauri::command]
pub async fn channel_menu(
    window: tauri::Window,
    anchor: Option<[i32; 2]>,
    favorite: bool,
    playing: bool,
) -> Result<String, String> {
    crate::desktop::menu(
        window,
        anchor,
        [
            ("play", "播放"),
            (
                "pause",
                if playing {
                    "暂停 / 继续"
                } else {
                    "暂停（当前频道）"
                },
            ),
            ("favorite", if favorite { "取消收藏" } else { "收藏" }),
            ("add", "添加到多画面"),
            ("guide", "节目单 / 回看"),
            ("delete", "删除频道"),
        ],
    )
    .await
}
#[tauri::command(async)]
pub fn delete_channel(state: State<'_, Shared>, id: String) -> Result<(), String> {
    let key = {
        let mut m = state.model.lock().map_err(|_| "频道不可用")?;
        let c = m
            .catalog
            .channels
            .iter()
            .find(|c| c.id == id)
            .ok_or("频道不存在")?;
        let key = vvu3_core::channel_key(&c.name, &c.group);
        if m.catalog.current.as_deref() == Some(&id) {
            state.captions.stop();
            if let Some(p) = m.player.as_mut() {
                p.control("stop", 0.0)?;
            }
            m.key.tune();
            m.playing = None;
            m.catalog.current = None;
        }
        m.catalog.channels.retain(|c| c.id != id);
        crate::storage::save(&m.dir, &m.catalog)?;
        key
    };
    let mut lib = state.sources.0.lock().map_err(|_| "来源不可用")?;
    let selected = lib.selected.clone();
    if let Some(p) = lib.profiles.iter_mut().find(|p| p.id == selected) {
        p.channels.retain(|c| c.id != id);
        p.deleted.push(key);
    }
    crate::storage::save_value(&state.features.dir, "sources.json", &*lib)
}
#[tauri::command(async)]
pub fn clear_channels(state: State<'_, Shared>) -> Result<(), String> {
    crate::replace_catalog(&state, Vec::new(), None)?;
    let mut lib = state.sources.0.lock().map_err(|_| "来源不可用")?;
    let id = lib.selected.clone();
    if let Some(p) = lib.profiles.iter_mut().find(|p| p.id == id) {
        for c in &p.channels {
            p.deleted.push(vvu3_core::channel_key(&c.name, &c.group));
        }
        p.channels.clear();
    }
    crate::storage::save_value(&state.features.dir, "sources.json", &*lib)
}
#[tauri::command]
pub async fn window_mode(window: tauri::Window) -> Result<serde_json::Value, String> {
    crate::desktop::on_main(window, |window| {
        let err = |_| "窗口状态不可用";
        Ok(serde_json::json!({
            "maximized": window.is_maximized().map_err(err)?,
            "fullscreen": window.is_fullscreen().map_err(err)?,
            "decorated": window.is_decorated().map_err(err)?,
            "alwaysOnTop": crate::floating::pinned(&window).map_err(err)?,
            "floating": crate::floating::active(),
        }))
    })
    .await
}

#[tauri::command]
pub fn view_pointer(window: tauri::WebviewWindow) -> Option<[i32; 2]> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::{Foundation::POINT, UI::WindowsAndMessaging::*};
        let main = window.hwnd().ok()?.0 as _;
        let mut point = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut point) != 0 && GetAncestor(WindowFromPoint(point), GA_ROOT) == main {
            return Some([point.x, point.y]);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::Rect;

    #[test]
    fn cinema_uses_physical_client_edges_with_and_without_sidebar() {
        for (x, edge) in [(0, 3201), (600, 3199)] {
            let mut video = Rect {
                x,
                y: 0,
                width: edge - x,
                height: 2001,
            };
            video.fit_client(3200, 2000);
            assert_eq!((video.x, video.y), (x, 0));
            assert_eq!((video.width, video.height), (3200 - x, 2000));
        }
    }
}
