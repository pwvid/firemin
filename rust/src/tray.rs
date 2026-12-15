//! Tray-only MVP UI.
//!
//! Threading model: the trim loop runs on a worker thread (it only touches
//! plain `std` sync primitives), while the tray icon, its menu, and the
//! Windows message pump live on the main thread (muda menu items are
//! `Rc`-based and must stay there). The worker publishes a one-line status
//! string; the main thread polls it and updates the tooltip/menu text.

use crate::config::Config;
use crate::{evaluate, human, run_pass, Args};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::Foundation::{
    GetLastError, SetLastError, HANDLE, ERROR_ALREADY_EXISTS,
};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, PeekMessageW, TranslateMessage, PM_REMOVE, WM_QUIT,
};

#[derive(Default)]
struct SharedState {
    paused: AtomicBool,
    shutdown: AtomicBool,
    trim_now: AtomicBool,
    status: Mutex<String>,
}

/// Worker: snapshot -> evaluate -> maybe trim, publish status, sleep.
fn worker(cfg: Config, args: Args, interval_ms: u64, shared: Arc<SharedState>) {
    let mut tick: u64 = 0;
    while !shared.shutdown.load(Ordering::Relaxed) {
        tick += 1;
        let paused = shared.paused.load(Ordering::Relaxed);
        let force = shared.trim_now.swap(false, Ordering::Relaxed);
        let procs = crate::snapshot();
        let evals = evaluate(&cfg, &args, &procs);
        let mut parts: Vec<String> = Vec::new();
        let mut total: u64 = 0;
        for ev in &evals {
            if !ev.pids.is_empty() {
                total += ev.working_set;
                parts.push(format!("{} {}", ev.name, human(ev.working_set)));
            }
        }
        let mut status = if parts.is_empty() {
            "no tracked browser running".to_string()
        } else {
            format!("{} — {} total", parts.join(", "), human(total))
        };
        if paused && !force {
            status.push_str(" (paused)");
        }
        if let Ok(mut s) = shared.status.lock() {
            *s = status;
        }
        if !paused || force {
            run_pass(&evals, args.dry_run, force, false);
        }
        let _ = tick;
        // Sleep in small slices so Pause/Quit/Trim-now react quickly.
        let mut slept = 0u64;
        while slept < interval_ms && !shared.shutdown.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(100));
            slept += 100;
        }
    }
}

/// A tiny generated flame glyph (32x32 RGBA), no asset file needed.
fn flame_icon() -> Result<Icon, String> {
    const ART: [&str; 16] = [
        "................",
        ".......#........",
        "......##........",
        "......#o........",
        ".....##o........",
        ".....#oo........",
        "....##oo........",
        "....#ooo...#....",
        "...##oo#..##....",
        "...#oooo###.....",
        "..#ooooo##......",
        "..#oooooo#......",
        "..#oooooo#......",
        "...######.......",
        "....####........",
        "................",
    ];
    let mut rgba = vec![0u8; 32 * 32 * 4];
    for (y, row) in ART.iter().enumerate() {
        for (x, ch) in row.chars().enumerate() {
            let (r, g, b, a): (u8, u8, u8, u8) = match ch {
                '#' => (232, 93, 4, 255),
                'o' => (255, 183, 3, 255),
                _ => (0, 0, 0, 0),
            };
            for dy in 0..2 {
                for dx in 0..2 {
                    let px = x * 2 + dx;
                    let py = y * 2 + dy;
                    let i = (py * 32 + px) * 4;
                    rgba[i] = r;
                    rgba[i + 1] = g;
                    rgba[i + 2] = b;
                    rgba[i + 3] = a;
                }
            }
        }
    }
    Icon::from_rgba(rgba, 32, 32).map_err(|e| format!("tray icon: {e}"))
}

fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// Named-mutex single-instance guard. The returned handle must stay alive
/// for the whole tray session (dropping/closing it releases the mutex).
fn acquire_single_instance() -> Result<HANDLE, String> {
    let name: Vec<u16> = "Local\\FireminRs.Tray"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe { SetLastError(0) };
    let h = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if h.is_null() {
        return Err(format!(
            "CreateMutexW: error {}",
            unsafe { GetLastError() }
        ));
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return Err("Firemin is already running".to_string());
    }
    Ok(h)
}

pub fn run(cfg: Config, args: Args, config_path: PathBuf, interval_ms: u64) -> Result<(), String> {
    // One tray instance at a time; handle lives until run() returns.
    let _instance = acquire_single_instance()?;

    let shared = Arc::new(SharedState {
        status: Mutex::new("starting…".to_string()),
        ..Default::default()
    });

    let status_item = MenuItem::with_id("status", "Firemin starting…", false, None);
    let pause_item = CheckMenuItem::with_id("pause", "Pause trimming", true, false, None);
    let mut autostart_on = crate::autostart::is_enabled();
    let autostart_item =
        CheckMenuItem::with_id("autostart", "Start with Windows", true, autostart_on, None);
    let trim_item = MenuItem::with_id("trim_now", "Trim now", true, None);
    let config_item = MenuItem::with_id("open_config", "Open config file", true, None);
    let quit_item = MenuItem::with_id("quit", "Quit", true, None);

    let menu = Menu::new();
    menu.append(&status_item)
        .map_err(|e| format!("menu: {e}"))?;
    menu.append(&PredefinedMenuItem::separator())
        .map_err(|e| format!("menu: {e}"))?;
    menu.append(&pause_item).map_err(|e| format!("menu: {e}"))?;
    menu.append(&autostart_item)
        .map_err(|e| format!("menu: {e}"))?;
    menu.append(&trim_item).map_err(|e| format!("menu: {e}"))?;
    menu.append(&config_item)
        .map_err(|e| format!("menu: {e}"))?;
    menu.append(&PredefinedMenuItem::separator())
        .map_err(|e| format!("menu: {e}"))?;
    menu.append(&quit_item).map_err(|e| format!("menu: {e}"))?;

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(true)
        .with_tooltip("Firemin")
        .with_icon(flame_icon()?)
        .build()
        .map_err(|e| format!("tray icon: {e}"))?;

    let worker_shared = Arc::clone(&shared);
    std::thread::spawn(move || worker(cfg, args, interval_ms, worker_shared));

    let status_id = status_item.id().clone();
    let pause_id = pause_item.id().clone();
    let autostart_id = autostart_item.id().clone();
    let trim_id = trim_item.id().clone();
    let config_id = config_item.id().clone();
    let quit_id = quit_item.id().clone();

    let mut last_status = String::new();
    let mut quit = false;
    let mut msg: windows_sys::Win32::UI::WindowsAndMessaging::MSG = unsafe { std::mem::zeroed() };

    while !quit {
        // Pump Windows messages (tray-icon needs a running event loop).
        unsafe {
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    quit = true;
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if quit {
            break;
        }

        // Double-click on the tray icon = trim now.
        if let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if matches!(ev, TrayIconEvent::DoubleClick { .. }) {
                shared.trim_now.store(true, Ordering::Relaxed);
            }
        }

        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == quit_id {
                quit = true;
            } else if ev.id == pause_id {
                let now = !shared.paused.load(Ordering::Relaxed);
                shared.paused.store(now, Ordering::Relaxed);
                pause_item.set_checked(now);
            } else if ev.id == autostart_id {
                let want = !autostart_on;
                match crate::autostart::set_enabled(want, None) {
                    Ok(()) => {
                        autostart_on = want;
                        autostart_item.set_checked(want);
                    }
                    Err(_) => autostart_item.set_checked(autostart_on),
                }
            } else if ev.id == trim_id {
                shared.trim_now.store(true, Ordering::Relaxed);
            } else if ev.id == config_id {
                let _ = std::process::Command::new("notepad.exe")
                    .arg(&config_path)
                    .spawn();
            }
            let _ = &status_id;
        }

        // Reflect worker status into tooltip + disabled status menu item.
        let status = shared
            .status
            .lock()
            .map(|s| s.clone())
            .unwrap_or_else(|_| "Firemin".to_string());
        if status != last_status {
            let paused = shared.paused.load(Ordering::Relaxed);
            let suffix = if paused { " (paused)" } else { "" };
            let _ = tray.set_tooltip(Some(truncate_chars(
                &format!("Firemin — {status}{suffix}"),
                120,
            )));
            status_item.set_text(format!("{status}{suffix}").replace('&', "&&"));
            last_status = status;
        }

        std::thread::sleep(Duration::from_millis(30));
    }

    shared.shutdown.store(true, Ordering::Relaxed);
    let _ = tray.set_visible(false);
    Ok(())
}
