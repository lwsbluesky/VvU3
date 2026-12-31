//! Paint a usable first view in the real main window before WebView2 is ready.
//! Only the first few channel names/IDs cross this boundary, never their URLs.
use serde::Serialize;

#[derive(Default, Serialize)]
pub struct Handoff {
    visible_at: u64,
    action: Option<String>,
}

#[tauri::command]
pub async fn finish_startup(
    window: tauri::Window,
    on_video_click: tauri::ipc::Channel<crate::desktop::VideoClick>,
) -> Result<Handoff, String> {
    crate::desktop::on_main(window, move |_| {
        #[cfg(windows)]
        {
            crate::desktop::VIDEO_CLICK.set(Some(on_video_click));
            Ok(native::finish())
        }
        #[cfg(not(windows))]
        {
            let _ = on_video_click;
            Ok(Handoff::default())
        }
    })
    .await
}

#[cfg(windows)]
pub mod native {
    use super::Handoff;
    use std::{
        cell::RefCell,
        ptr::{null, null_mut},
        time::{SystemTime, UNIX_EPOCH},
    };
    use vvu3_core::Catalog;
    use windows_sys::{
        core::w,
        Win32::{
            Foundation::*, Graphics::Gdi::*, System::LibraryLoader::GetModuleHandleW,
            UI::WindowsAndMessaging::*,
        },
    };
    struct Panel {
        handle: HWND,
        scale: f64,
        rows: Vec<(String, String)>,
        count: usize,
        handoff: Handoff,
    }
    // Creation, painting, input and destruction all run on Tauri's window thread.
    thread_local! { static PANEL: RefCell<Option<Panel>> = const {RefCell::new(None)}; }
    const CLASS: *const u16 = w!("VvU3.StartView");
    pub fn open(parent: HWND, scale: f64, catalog: &Catalog) {
        unsafe {
            let module = GetModuleHandleW(null());
            let class = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: module,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                lpszClassName: CLASS,
                ..std::mem::zeroed()
            };
            if RegisterClassW(&class) == 0 {
                return;
            }
            let mut rect = std::mem::zeroed::<RECT>();
            GetClientRect(parent, &mut rect);
            let hwnd = CreateWindowExW(
                0,
                CLASS,
                null(),
                WS_CHILD | WS_CLIPSIBLINGS,
                0,
                0,
                rect.right,
                rect.bottom,
                parent,
                null_mut(),
                module,
                null(),
            );
            if hwnd.is_null() {
                return;
            }
            let rows = catalog
                .channels
                .iter()
                .take(8)
                .map(|c| (c.id.clone(), c.name.clone()))
                .collect();
            PANEL.set(Some(Panel {
                handle: hwnd,
                scale,
                rows,
                count: catalog.channels.len(),
                handoff: Handoff::default(),
            }));
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            UpdateWindow(hwnd);
            PANEL.with_borrow_mut(|p| {
                if let Some(p) = p {
                    p.handoff.visible_at = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis() as u64;
                }
            });
            // Do not leave the panel covering error diagnostics if script startup fails.
            SetTimer(hwnd, 1, 15000, None);
        }
    }
    pub fn fit(parent: HWND) {
        if let Some(handle) = PANEL.with_borrow(|p| p.as_ref().map(|p| p.handle)) {
            unsafe {
                let mut r = std::mem::zeroed::<RECT>();
                GetClientRect(parent, &mut r);
                SetWindowPos(handle, HWND_TOP, 0, 0, r.right, r.bottom, SWP_NOACTIVATE);
                InvalidateRect(handle, null(), 0);
            }
        }
    }
    pub fn finish() -> Handoff {
        let Some(panel) = PANEL.take() else {
            return Handoff::default();
        };
        unsafe {
            DestroyWindow(panel.handle);
        }
        panel.handoff
    }
    unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                PANEL.with_borrow(|p| {
                    if let Some(p) = p {
                        p.draw(dc);
                    }
                });
                EndPaint(hwnd, &ps);
                0
            }
            WM_LBUTTONUP => {
                PANEL.with_borrow_mut(|panel| {
                    if let Some(panel) = panel {
                        let x = ((lp as u16 as i16) as f64 / panel.scale) as i32;
                        let y = (((lp >> 16) as u16 as i16) as f64 / panel.scale) as i32;
                        let mut r = std::mem::zeroed::<RECT>();
                        GetClientRect(hwnd, &mut r);
                        let right = (r.right as f64 / panel.scale) as i32;
                        if (right - 174..right - 22).contains(&x) && (17..57).contains(&y) {
                            panel.handoff.action = Some("add".into());
                        } else if (24..318).contains(&x) && y >= 133 {
                            if let Some((id, _)) = panel.rows.get(((y - 133) / 58) as usize) {
                                panel.handoff.action = Some(id.clone());
                            }
                        }
                    }
                });
                InvalidateRect(hwnd, null(), 0);
                0
            }
            WM_TIMER => {
                finish();
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
    impl Panel {
        unsafe fn draw(&self, dc: HDC) {
            let mut client = std::mem::zeroed::<RECT>();
            GetClientRect(self.handle, &mut client);
            let px = |n: i32| (n as f64 * self.scale).round() as i32;
            let rect = |x, y, w, h| RECT {
                left: px(x),
                top: px(y),
                right: px(x + w),
                bottom: px(y + h),
            };
            let rgb = |c: u32| (c & 0xff00) | ((c & 0xff) << 16) | (c >> 16);
            let fill = |r: RECT, c| {
                let b = CreateSolidBrush(rgb(c));
                FillRect(dc, &r, b);
                DeleteObject(b);
            };
            let text = |s: &str, mut r: RECT, size: i32, bold: bool, c, align| {
                let mut s: Vec<u16> = s.encode_utf16().collect();
                let f = CreateFontW(
                    -px(size),
                    0,
                    0,
                    0,
                    if bold { 600 } else { 400 },
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET as _,
                    0,
                    0,
                    CLEARTYPE_QUALITY as _,
                    0,
                    w!("Microsoft YaHei UI"),
                );
                let old = SelectObject(dc, f);
                SetTextColor(dc, rgb(c));
                SetBkMode(dc, TRANSPARENT as _);
                DrawTextW(
                    dc,
                    s.as_mut_ptr(),
                    s.len() as i32,
                    &mut r,
                    DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS | align,
                );
                SelectObject(dc, old);
                DeleteObject(f);
            };
            let w = (client.right as f64 / self.scale) as i32;
            let h = (client.bottom as f64 / self.scale) as i32;
            let white = 0xf7f9ff;
            let muted = 0xb2c0d4;
            let accent = 0x65ecd1;
            fill(client, 0x0e1b2d);
            fill(rect(0, 0, w, 74), 0x14273c);
            text("VVU3", rect(26, 0, 108, 74), 25, true, accent, DT_LEFT);
            text("频道列表", rect(148, 0, 140, 74), 15, true, white, DT_LEFT);
            fill(rect(w - 174, 17, 152, 40), accent);
            text(
                "＋ 添加直播源",
                rect(w - 174, 17, 152, 40),
                14,
                true,
                0x092534,
                DT_CENTER,
            );
            fill(rect(18, 90, 306, h - 108), 0x162a40);
            text(
                &format!("频道列表    {} 台", self.count),
                rect(36, 90, 250, 43),
                15,
                true,
                white,
                DT_LEFT,
            );
            for (i, (id, name)) in self.rows.iter().enumerate() {
                let y = 133 + 58 * i as i32;
                if self.handoff.action.as_ref() == Some(id) {
                    fill(rect(24, y, 294, 58), 0x215061);
                }
                text(
                    &format!("{:02}", i + 1),
                    rect(36, y, 34, 58),
                    13,
                    false,
                    accent,
                    DT_LEFT,
                );
                text(name, rect(76, y, 228, 58), 15, true, white, DT_LEFT);
            }
            fill(rect(340, 90, w - 358, h - 108), 0x091321);
            let selected = self
                .rows
                .iter()
                .find(|(id, _)| self.handoff.action.as_ref() == Some(id));
            let title = if let Some((_, name)) = selected {
                name.as_str()
            } else if self.handoff.action.is_some() {
                "添加直播源"
            } else if self.count == 0 {
                "添加直播源，开始观看"
            } else {
                "选择频道，开始观看"
            };
            text(
                title,
                rect(366, h / 2 - 20, w - 410, 48),
                24,
                true,
                white,
                DT_CENTER,
            );
            text(
                if selected.is_some() {
                    "已选台，正在准备播放…"
                } else {
                    "正在准备播放器…"
                },
                rect(366, h / 2 + 32, w - 410, 32),
                14,
                false,
                muted,
                DT_CENTER,
            );
        }
    }
}
