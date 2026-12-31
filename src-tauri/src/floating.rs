//! Keep the same WebView and libmpv children alive while the main window floats.
use tauri::Window;

#[cfg(windows)]
mod native {
    use std::cell::Cell;
    use tauri::{LogicalSize, Manager, PhysicalPosition, PhysicalSize, Window};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, GetWindowPlacement, SetWindowPlacement, SetWindowPos, GWL_EXSTYLE,
        HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, WINDOWPLACEMENT,
        WS_EX_TOPMOST,
    };

    #[derive(Clone, Copy)]
    struct Saved {
        // Unlike the current bounds, this also preserves the restored rectangle
        // of a maximized window and accounts for the taskbar's workspace offset.
        placement: WINDOWPLACEMENT,
        decorated: bool,
        pinned: bool,
    }

    // Only accessed on the main thread, just like the native video hosts.
    thread_local! {
        static PREVIOUS: Cell<Option<Saved>> = const { Cell::new(None) };
    }

    pub fn active() -> bool {
        PREVIOUS.get().is_some()
    }

    // Tao caches the requested flag. The OS can leave the real Z-order unchanged
    // even when the request succeeded, so query the actual style on the UI thread.
    pub fn pinned(window: &Window) -> tauri::Result<bool> {
        let style = unsafe { GetWindowLongW(window.hwnd()?.0 as _, GWL_EXSTYLE) };
        Ok(style as u32 & WS_EX_TOPMOST != 0)
    }

    pub fn set_pinned(window: &Window, enabled: bool) -> tauri::Result<()> {
        window.set_always_on_top(enabled)?;
        if pinned(window)? == enabled {
            return Ok(());
        }
        // Only repair a mismatch. Re-establish the normal band before retrying
        // TOPMOST; repeating TOPMOST alone can be ignored. Never take focus.
        let hwnd = window.hwnd()?.0 as _;
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        unsafe {
            if SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, flags) == 0
                || (enabled && SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags) == 0)
            {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        if pinned(window)? != enabled {
            return Err(std::io::Error::other("系统未应用置顶状态").into());
        }
        Ok(())
    }

    fn restore(window: &Window, saved: Saved) -> tauri::Result<()> {
        let config = &window.config().app.windows[0];
        let minimum = config
            .min_width
            .zip(config.min_height)
            .map(|(w, h)| LogicalSize::new(w, h));
        window.set_decorations(saved.decorated)?;
        window.set_min_size(minimum)?;
        if unsafe { SetWindowPlacement(window.hwnd()?.0 as _, &saved.placement) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        set_pinned(window, saved.pinned)?;
        PREVIOUS.set(None);
        Ok(())
    }

    fn enter(window: &Window) -> tauri::Result<()> {
        let monitor = window
            .current_monitor()?
            .ok_or_else(|| std::io::Error::other("找不到显示器"))?;
        let area = monitor.work_area();
        let scale = monitor.scale_factor();
        let margin = (20.0 * scale).round() as u32;
        let width = ((480.0 * scale).round() as u32)
            .min(area.size.width.saturating_sub(2 * margin))
            .min(area.size.height.saturating_sub(2 * margin) * 16 / 9);
        let size = PhysicalSize::new(width, (width * 9 + 8) / 16);
        let corner = PhysicalPosition::new(
            area.position.x + area.size.width as i32 - (size.width + margin) as i32,
            area.position.y + area.size.height as i32 - (size.height + margin) as i32,
        );
        window.unmaximize()?;
        window.set_min_size(Some(LogicalSize::new(320.0, 180.0)))?;
        window.set_decorations(false)?;
        window.set_size(size)?;
        window.set_position(corner)?;
        set_pinned(window, true)
    }

    pub fn set(window: Window, enabled: bool) -> Result<(), String> {
        if let Some(saved) = PREVIOUS.get() {
            if !enabled {
                restore(&window, saved).map_err(|_| "恢复播放器窗口失败")?;
            }
            return Ok(());
        }
        if !enabled {
            return Ok(());
        }
        let err = |_| "无法读取窗口状态";
        if window.is_fullscreen().map_err(err)? {
            window.set_fullscreen(false).map_err(|_| "退出全屏失败")?;
        }
        let mut placement: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
        placement.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        if unsafe { GetWindowPlacement(window.hwnd().map_err(err)?.0 as _, &mut placement) } == 0 {
            return Err("无法读取窗口位置".into());
        }
        let saved = Saved {
            placement,
            decorated: window.is_decorated().map_err(err)?,
            pinned: pinned(&window).map_err(err)?,
        };
        PREVIOUS.set(Some(saved));
        if enter(&window).is_err() {
            let _ = restore(&window, saved);
            return Err("开启小窗失败".into());
        }
        Ok(())
    }
}

#[cfg(windows)]
pub use native::{active, pinned, set_pinned};
#[cfg(not(windows))]
pub fn pinned(window: &Window) -> tauri::Result<bool> {
    window.is_always_on_top()
}
#[cfg(not(windows))]
pub fn set_pinned(window: &Window, enabled: bool) -> tauri::Result<()> {
    window.set_always_on_top(enabled)
}
#[cfg(not(windows))]
pub fn active() -> bool {
    false
}

#[tauri::command]
pub async fn set_floating(window: Window, enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    return crate::desktop::on_main(window, move |w| native::set(w, enabled)).await;
    #[cfg(not(windows))]
    {
        let _ = (window, enabled);
        Err("小窗当前支持 Windows".into())
    }
}

#[tauri::command]
pub async fn drag_floating(window: Window) -> Result<(), String> {
    crate::desktop::on_main(window, |w| {
        if active() {
            w.start_dragging().map_err(|_| "无法拖动小窗")?;
        }
        Ok(())
    })
    .await
}
