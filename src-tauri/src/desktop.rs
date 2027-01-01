//! Operations that must run on the window thread, but never inside an IPC callback.
use tauri::Window;

pub async fn on_main<T: Send + 'static>(
    window: Window,
    task: impl FnOnce(Window) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (tx, mut rx) = tauri::async_runtime::channel(1);
    window
        .clone()
        .run_on_main_thread(move || {
            let _ = tx.try_send(task(window));
        })
        .map_err(|_| "主窗口不可用")?;
    rx.recv().await.ok_or("主窗口已关闭")?
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoClick {
    video_id: i32,
    double: bool,
}

#[cfg(windows)]
mod native {
    use super::VideoClick;
    use std::{
        cell::{Cell, RefCell},
        ptr::{null, null_mut},
    };
    use windows_sys::{
        core::w,
        Win32::{
            Foundation::*,
            System::LibraryLoader::GetModuleHandleW,
            UI::{
                Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture},
                WindowsAndMessaging::*,
            },
        },
    };

    // All video hosts, including panes promoted to primary, belong to the UI thread.
    thread_local! {
        pub static VIDEO_CLICK: RefCell<Option<tauri::ipc::Channel<VideoClick>>> = const { RefCell::new(None) };
        static NEXT_VIDEO: Cell<i32> = const { Cell::new(1) };
        static DRAG: Cell<Option<Drag>> = const { Cell::new(None) };
        static IDLE_CURSOR: Cell<Option<(i32, i32)>> = const { Cell::new(None) };
    }
    #[derive(Clone, Copy)]
    struct Drag {
        host: HWND,
        anchor: (i32, i32),
        moving: bool,
    }

    fn client_point(lp: LPARAM) -> (i32, i32) {
        (lp as i16 as i32, (lp >> 16) as i16 as i32)
    }

    fn end_drag(hwnd: HWND) {
        if DRAG.get().is_some_and(|d| d.host == hwnd) {
            DRAG.set(None);
            unsafe {
                if GetCapture() == hwnd {
                    ReleaseCapture();
                }
            }
        }
    }

    const CLASS: *const u16 = w!("VvU3.Video");
    // Child IDs stay with the video host when it becomes the active player.
    // Never expose HWNDs to the UI or depend on a channel name being unique.
    pub fn video_id(video: isize) -> i32 {
        unsafe { GetDlgCtrlID(video as _) }
    }
    fn notify_click(hwnd: HWND, double: bool) {
        if let Some(channel) = VIDEO_CLICK.with_borrow(Clone::clone) {
            let _ = channel.send(VideoClick {
                video_id: video_id(hwnd as _),
                double,
            });
        }
    }
    // Never change ShowCursor's counter: WebView controls, other windows and
    // other apps must keep their own cursor. Apply immediately only over a host.
    pub fn video_cursor(main: HWND, hidden: bool) {
        unsafe {
            let mut point = POINT { x: 0, y: 0 };
            let located = GetCursorPos(&mut point) != 0;
            IDLE_CURSOR.set(hidden.then_some((point.x, point.y)));
            if !located {
                return;
            }
            let hit = WindowFromPoint(point);
            let mut host = FindWindowExW(main, null_mut(), CLASS, null());
            while !host.is_null() {
                if hit == host || IsChild(host, hit) != 0 {
                    SetCursor(if hidden {
                        null_mut()
                    } else {
                        LoadCursorW(null_mut(), IDC_ARROW)
                    });
                    break;
                }
                host = FindWindowExW(main, host, CLASS, null());
            }
        }
    }
    unsafe extern "system" fn video_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_SETCURSOR if IDLE_CURSOR.get().is_some() => {
                // A real move restores the arrow immediately, even before the
                // next view_pointer poll. Ignore layout-only cursor messages.
                let mut point = POINT { x: 0, y: 0 };
                if GetCursorPos(&mut point) != 0 && IDLE_CURSOR.get() != Some((point.x, point.y)) {
                    IDLE_CURSOR.set(None);
                    return DefWindowProcW(hwnd, msg, wp, lp);
                }
                SetCursor(null_mut());
                1
            }
            // libmpv's child is disabled for input. Capture only the floating
            // drag, never transfer keyboard focus away from the WebView.
            WM_LBUTTONDOWN => {
                if crate::floating::active() {
                    unsafe {
                        SetCapture(hwnd);
                    }
                    DRAG.set(Some(Drag {
                        host: hwnd,
                        anchor: client_point(lp),
                        moving: false,
                    }));
                } else {
                    notify_click(hwnd, false);
                }
                0
            }
            WM_LBUTTONUP | WM_CANCELMODE | WM_CAPTURECHANGED | WM_DESTROY => {
                end_drag(hwnd);
                0
            }
            WM_MOUSEMOVE if DRAG.get().is_some() => {
                if wp & 1 == 0 || !crate::floating::active() {
                    end_drag(hwnd);
                    return 0;
                }
                if let Some(mut drag) = DRAG.get().filter(|d| d.host == hwnd) {
                    // The anchor is local to the moving host. Keep it under
                    // the cursor even if the pointer crosses another pane.
                    let (x, y) = client_point(lp);
                    let (dx, dy) = (x - drag.anchor.0, y - drag.anchor.1);
                    unsafe {
                        if !drag.moving {
                            if dx.abs() < GetSystemMetrics(SM_CXDRAG)
                                && dy.abs() < GetSystemMetrics(SM_CYDRAG)
                            {
                                return 0;
                            }
                            drag.moving = true;
                            DRAG.set(Some(drag));
                        }
                        let main = GetParent(hwnd);
                        let mut rect = std::mem::zeroed();
                        if (dx != 0 || dy != 0) && GetWindowRect(main, &mut rect) != 0 {
                            SetWindowPos(
                                main,
                                null_mut(),
                                rect.left + dx,
                                rect.top + dy,
                                0,
                                0,
                                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                    }
                }
                0
            }
            WM_LBUTTONDBLCLK => {
                notify_click(hwnd, true);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
    pub fn register_video() -> Result<(), String> {
        unsafe {
            let class = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(video_proc),
                hInstance: GetModuleHandleW(null()),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                lpszClassName: CLASS,
                ..std::mem::zeroed()
            };
            if RegisterClassW(&class) == 0 {
                return Err("无法注册视频窗口".into());
            }
        }
        Ok(())
    }
    pub fn create_video(window: &tauri::Window) -> Result<isize, String> {
        let id = NEXT_VIDEO.get();
        NEXT_VIDEO.set(id + 1);
        unsafe {
            let h = CreateWindowExW(
                0,
                CLASS,
                null(),
                WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
                0,
                0,
                1,
                1,
                window.hwnd().map_err(|_| "窗口不可用")?.0 as _,
                id as _,
                GetModuleHandleW(null()),
                null(),
            );
            if h.is_null() {
                Err("视频窗口创建失败".into())
            } else {
                Ok(h as isize)
            }
        }
    }

    // A modal dialog or a waiting screen must cover video immediately, even
    // if opening the next file holds the player lock for a long time.
    pub fn hide_videos(window: &tauri::Window) -> Result<(), String> {
        unsafe {
            let parent = window.hwnd().map_err(|_| "窗口不可用")?.0 as _;
            let mut video = FindWindowExW(parent, null_mut(), CLASS, null());
            while !video.is_null() {
                ShowWindow(video, SW_HIDE);
                video = FindWindowExW(parent, video, CLASS, null());
            }
        }
        Ok(())
    }

    pub fn popup(
        window: tauri::Window,
        anchor: Option<[i32; 2]>,
        entries: &[(&str, &str)],
    ) -> Result<String, String> {
        unsafe {
            let owner = window.hwnd().map_err(|_| "窗口不可用")?.0 as _;
            let mut point = POINT { x: 0, y: 0 };
            // WebView client coordinates are physical pixels. Do not depend on
            // the global cursor still being at the control (or available at all).
            if let Some([x, y]) = anchor {
                let mut bounds: RECT = std::mem::zeroed();
                if GetClientRect(owner, &mut bounds) == 0 || bounds.right <= 0 || bounds.bottom <= 0
                {
                    return Err("菜单位置不可用".into());
                }
                point.x = x.clamp(0, bounds.right - 1);
                point.y = y.clamp(0, bounds.bottom - 1);
                if windows_sys::Win32::Graphics::Gdi::ClientToScreen(owner, &mut point) == 0 {
                    return Err("菜单位置不可用".into());
                }
            } else if GetCursorPos(&mut point) == 0 {
                return Err("鼠标位置不可用".into());
            }
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return Err("菜单不可用".into());
            }
            for (i, (_, label)) in entries.iter().enumerate() {
                let text: Vec<u16> = format!("{label}\0").encode_utf16().collect();
                if AppendMenuW(menu, MF_STRING, i + 1, text.as_ptr()) == 0 {
                    DestroyMenu(menu);
                    return Err("菜单创建失败".into());
                }
            }
            // Never bind mouse capture to an unrelated foreground window. This
            // modal loop starts only after WebView2's IPC handler has returned.
            let id = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                0,
                owner,
                null(),
            );
            DestroyMenu(menu);
            PostMessageW(owner, WM_NULL, 0, 0);
            Ok(id
                .checked_sub(1)
                .and_then(|i| entries.get(i as usize))
                .map_or("", |e| e.0)
                .into())
        }
    }
}
#[cfg(windows)]
pub use native::{create_video, hide_videos, register_video, video_id, VIDEO_CLICK};

#[cfg(not(windows))]
pub fn video_id(_: isize) -> i32 {
    0
}

#[cfg(not(windows))]
pub fn create_video(_: &Window) -> Result<isize, String> {
    Err("多画面当前支持 Windows".into())
}

#[tauri::command]
pub fn video_cursor(window: Window, hidden: bool) -> Result<(), String> {
    #[cfg(windows)]
    native::video_cursor(
        window.hwnd().map_err(|_| "窗口不可用")?.0 as _,
        hidden && window.is_fullscreen().unwrap_or(false),
    );
    Ok(())
}

pub async fn menu(
    window: Window,
    anchor: Option<[i32; 2]>,
    entries: [(&'static str, &'static str); 6],
) -> Result<String, String> {
    #[cfg(windows)]
    return on_main(window, move |window| {
        native::popup(window, anchor, &entries)
    })
    .await;
    #[cfg(not(windows))]
    {
        let _ = (window, anchor, entries);
        Err("原生菜单当前支持 Windows".into())
    }
}
