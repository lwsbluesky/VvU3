#[path = "../src/features_style.rs"]
mod features;
#[allow(dead_code)] // The smoke example only exercises synchronous playback.
#[path = "../src/player.rs"]
mod player;
#[path = "../src/subtitle_layout.rs"]
mod subtitle_layout;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    time::{Duration, Instant},
};
use vvu3_core::Route;
#[cfg(windows)]
fn run() -> Result<serde_json::Value, String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let args: Vec<String> = std::env::args().collect();
    if !(3..=4).contains(&args.len()) {
        return Err("usage: playback-smoke libmpv-2.dll fixture.mp4 [excerpt.mkv]".into());
    }
    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
    let title: Vec<u16> = "VvU3 native playback test\0".encode_utf16().collect();
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            100,
            100,
            640,
            400,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        return Err("native window creation failed".into());
    }
    let mut player = player::Player::new(&PathBuf::from(&args[1]), hwnd as isize)?;
    player.load(&Route {
        id: "fixture".into(),
        url: args[2].clone(),
        headers: BTreeMap::new(),
        ..Default::default()
    })?;
    let start = Instant::now();
    let mut first = None;
    let mut status = player.status();
    let excerpt = args.get(3);
    let required = if excerpt.is_some() { 7.0 } else { 1.0 };
    while start.elapsed() < Duration::from_secs(12) {
        let mut message = unsafe { std::mem::zeroed() };
        unsafe {
            while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        status = player.status();
        if status.phase == "failed" {
            return Err(status.error.unwrap_or("playback failed".into()));
        }
        if status.position > 0.1 && status.width > 0.0 {
            first.get_or_insert(start.elapsed().as_millis());
        }
        if status.position > required {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if first.is_none() {
        return Err("decoded media time did not advance".into());
    }
    if std::env::var_os("VVU3_QA_SUBTITLE_FRAMES").is_some() {
        for (name, pos, align, height, width, long) in [
            ("bottom", "bottom", "center", 40, 60, false),
            ("right", "top", "right", 40, 30, true),
            ("left", "center", "left", 20, 35, true),
            ("center", "center", "center", 10, 50, false),
            ("mixed", "center", "center", 50, 90, false),
            ("only", "center", "center", 50, 90, false),
            ("waiting", "center", "center", 50, 90, false),
        ] {
            let mixed = name == "mixed";
            player.styled_subtitle(
                if long {
                    "This is a longer subtitle for verifying real rendering in the player."
                } else {
                    "Hello, VVU3!"
                },
                if name == "waiting" {
                    ""
                } else if long {
                    "这是一段比较长的字幕，用来测试自动换行和区域边界。"
                } else {
                    "你好，VVU3！"
                },
                &features::Settings {
                    subtitle_size: if mixed { 60 } else { 32 },
                    subtitle_original_size: mixed.then_some(24),
                    subtitle_original_font: "Arial".into(),
                    subtitle_font: "Microsoft YaHei".into(),
                    subtitle_margin: 30,
                    subtitle_height: height,
                    subtitle_width: width,
                    subtitle_align: align.into(),
                    subtitle_position: pos.into(),
                    subtitle_original_color: "#ffffff".into(),
                    subtitle_color: "#74e4cf".into(),
                    subtitle_order: if matches!(name, "only" | "waiting") {
                        "translation_only"
                    } else {
                        "below"
                    }
                    .into(),
                },
            )?;
            for _ in 0..15 {
                let mut message = unsafe { std::mem::zeroed() };
                unsafe {
                    while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            player.command(&["screenshot-to-file", &format!("{name}.png"), "window"])?;
        }
        player.clear_subtitle();
        std::thread::sleep(Duration::from_millis(250));
        player.command(&["screenshot-to-file", "cleared.png", "window"])?;
    } else {
        player.styled_subtitle(
            "Hello, VVU3!",
            "你好，VVU3！",
            &features::Settings {
                subtitle_size: 32,
                subtitle_margin: 30,
                subtitle_height: 10,
                subtitle_width: 60,
                subtitle_align: "center".into(),
                subtitle_position: "bottom".into(),
                subtitle_original_color: "#ffffff".into(),
                subtitle_color: "#74e4cf".into(),
                subtitle_order: "below".into(),
                ..Default::default()
            },
        )?;
    }
    player.set_property("vid", "no")?;
    player.set_property("vid", "auto")?;
    if let Some(path) = excerpt {
        player.audio_excerpt(status.position - 6.0, status.position, &PathBuf::from(path))?;
        player.clear_subtitle();
        if std::fs::metadata(path)
            .map_err(|_| "excerpt not written")?
            .len()
            == 0
        {
            return Err("empty excerpt".into());
        }
    }
    player.control("pause", 0.0)?;
    let paused = player.status().paused;
    player.control("volume", 37.0)?;
    let volume = player.status().volume;
    player.control("seek", 1.0)?;
    player.control("stop", 0.0)?;
    drop(player);
    unsafe {
        DestroyWindow(hwnd);
    }
    if !paused || (volume - 37.0).abs() > 0.1 {
        return Err("control verification failed".into());
    }
    Ok(
        serde_json::json!({"passed":true,"sample":"local synthetic H264 test pattern","cache_excerpt":excerpt.is_some(),"first_media_progress_ms":first,"telemetry":status,"pause":paused,"volume":volume,"seek_command":"accepted; precision not measured","stop":"accepted","note":"One local sample only; not IPTV or performance acceptance"}),
    )
}
fn main() {
    #[cfg(windows)]
    let result = run();
    #[cfg(not(windows))]
    let result: Result<serde_json::Value, String> = Err("Windows only".into());
    match result {
        Ok(report) => println!("{}", serde_json::to_string_pretty(&report).unwrap()),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}
