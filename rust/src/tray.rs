//! Tray-only MVP UI.
//!
//! Threading model: the trim loop runs on a worker thread (it only touches
//! plain `std` sync primitives plus the shared live `Config`), while the
//! tray icon, its menu, the settings window, and the Windows message pump
//! live on the main thread (muda menu items are `Rc`-based and must stay
//! there). The worker publishes a one-line status string; the main thread
//! polls it and updates the tooltip/menu text. Update checks and downloads
//! run on short-lived helper threads and report back through the same
//! shared state.

use crate::config::Config;
use crate::updater::{self, UpdateInfo};
use crate::{evaluate, human, run_pass, Args};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::Foundation::{GetLastError, SetLastError, HANDLE, ERROR_ALREADY_EXISTS};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MessageBoxW, PeekMessageW, TranslateMessage, IDYES, MB_ICONINFORMATION,
    MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, PM_REMOVE, WM_QUIT,
};

struct SharedState {
    paused: Arc<AtomicBool>,
    check_now: Arc<AtomicBool>,
    shutdown: AtomicBool,
    trim_now: AtomicBool,
    open_settings: AtomicBool,
    checking: AtomicBool,
    /// -1 = idle, 0..=100 = download percentage, 101 = done (launching).
    downloading: AtomicI32,
    update_info: Mutex<Option<UpdateInfo>>,
    notice: Mutex<Option<(String, Instant)>>,
    status: Mutex<String>,
}

impl SharedState {
    fn set_notice(&self, msg: String) {
        if let Ok(mut n) = self.notice.lock() {
            *n = Some((msg, Instant::now()));
        }
    }

    fn fresh_notice(&self) -> Option<String> {
        let guard = self.notice.lock().ok()?;
        let (text, at) = guard.as_ref()?;
        if at.elapsed() < Duration::from_secs(10) {
            Some(text.clone())
        } else {
            None
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Ask the user whether to download the new version now. **Yes** starts the
/// download right away; **No** just keeps the update available in the tray
/// menu ("Install update") for later. Shown only for manual checks, so a
/// background startup check never interrupts the user with a modal dialog.
fn prompt_download_now(info: &UpdateInfo) -> bool {
    let text = format!(
        "{} is available.\n\n\
         Your version: {}\n\
         Latest version: {}\n\n\
         Download the update now?\n\n\
         Choose No if you want to update later. You can install it any time \
         from the tray menu (\"Install update {}\").",
        info.name,
        updater::CURRENT_VERSION,
        info.tag,
        info.tag,
    );
    let caption = wide("Firemin update available");
    let body = wide(&text);
    let result = unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            body.as_ptr(),
            caption.as_ptr(),
            MB_YESNO | MB_ICONINFORMATION | MB_SETFOREGROUND | MB_TOPMOST,
        )
    };
    result == IDYES
}

/// Ask GitHub for the latest release on a helper thread; publish the result
/// into the shared state (status line / install menu item).
fn spawn_check(shared: Arc<SharedState>, manual: bool) {
    if shared.checking.swap(true, Ordering::Relaxed) {
        if manual {
            shared.set_notice("Already checking for updates…".to_string());
        }
        return;
    }
    std::thread::spawn(move || {
        if manual {
            shared.set_notice("Checking for updates…".to_string());
        }
        let result = updater::check_latest();
        match result {
            Ok(info) if updater::is_newer(updater::CURRENT_VERSION, &info.tag) => {
                let tag = info.tag.clone();
                let prompt_info = info.clone();
                if let Ok(mut slot) = shared.update_info.lock() {
                    *slot = Some(info);
                }
                // Manual check: tell the user right away and let them pick
                // "download now" or "later". `checking` stays true while the
                // prompt is up so a second click can't stack another dialog.
                let download_now = manual && prompt_download_now(&prompt_info);
                shared.checking.store(false, Ordering::Relaxed);
                if download_now {
                    shared.set_notice(format!("Downloading update {tag}…"));
                    spawn_install(Arc::clone(&shared));
                } else {
                    shared.set_notice(format!(
                        "Update {tag} is available — use \"Install update {tag}\" in the tray menu when you're ready"
                    ));
                }
            }
            Ok(_) => {
                shared.checking.store(false, Ordering::Relaxed);
                if let Ok(mut slot) = shared.update_info.lock() {
                    *slot = None;
                }
                if manual {
                    shared.set_notice(format!(
                        "You're up to date (v{})",
                        updater::CURRENT_VERSION
                    ));
                }
            }
            Err(e) => {
                shared.checking.store(false, Ordering::Relaxed);
                if manual {
                    shared.set_notice(format!("Update check failed: {e}"));
                }
            }
        }
    });
}

/// Download the update installer to a temp file (progress shown in the tray
/// status), then launch it and shut this instance down so the installer can
/// replace the running binaries. Nothing runs without an explicit user
/// choice: answering "Yes" to the update prompt, or clicking "Install
/// update" in the tray menu.
fn spawn_install(shared: Arc<SharedState>) {
    let info = shared
        .update_info
        .lock()
        .ok()
        .and_then(|g| (*g).clone());
    let Some(info) = info else { return };
    let Some(url) = info.installer_url.clone() else {
        // No downloadable asset: fall back to the release page.
        let _ = std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", &info.page_url])
            .spawn();
        shared.set_notice("Opened the release page in your browser".to_string());
        return;
    };
    if shared.downloading.load(Ordering::Relaxed) >= 0 {
        return;
    }
    shared.downloading.store(0, Ordering::Relaxed);
    std::thread::spawn(move || {
        let dest = std::env::temp_dir().join(format!(
            "Firemin_{}_Setup.exe",
            info.tag.trim_start_matches('v')
        ));
        let progress_shared = Arc::clone(&shared);
        let result = updater::download_to(&url, &dest.clone(), &mut |done, total| {
            if total > 0 {
                let pct = ((done * 100) / total).min(100) as i32;
                progress_shared.downloading.store(pct, Ordering::Relaxed);
            }
        });
        match result {
            Ok(()) => {
                shared.downloading.store(101, Ordering::Relaxed);
                shared.set_notice("Launching the installer…".to_string());
                match std::process::Command::new(&dest).spawn() {
                    Ok(_) => {
                        std::thread::sleep(Duration::from_millis(300));
                        shared.shutdown.store(true, Ordering::Relaxed);
                    }
                    Err(e) => {
                        shared.downloading.store(-1, Ordering::Relaxed);
                        shared.set_notice(format!("Could not launch the installer: {e}"));
                    }
                }
            }
            Err(e) => {
                shared.downloading.store(-1, Ordering::Relaxed);
                shared.set_notice(format!("Update download failed: {e}"));
            }
        }
    });
}

/// Worker: snapshot -> evaluate (live config) -> maybe trim, publish
/// status, sleep. Settings-window edits apply from the next tick.
fn worker(cfg: Arc<Mutex<Config>>, args: Args, shared: Arc<SharedState>) {
    while !shared.shutdown.load(Ordering::Relaxed) {
        let paused = shared.paused.load(Ordering::Relaxed);
        let force = shared.trim_now.swap(false, Ordering::Relaxed);
        let cfg_snap = cfg
            .lock()
            .map(|c| (*c).clone())
            .unwrap_or_else(|p| (*p.into_inner()).clone());
        let procs = crate::snapshot();
        let evals = evaluate(&cfg_snap, &args, &procs);
        let mut parts: Vec<String> = Vec::new();
        let mut total: u64 = 0;
        for ev in &evals {
            if !ev.pids.is_empty() {
                total += ev.working_set;
                parts.push(format!("{} {}", ev.name, human(ev.working_set)));
            }
        }
        let base = if parts.is_empty() {
            "no tracked browser running".to_string()
        } else {
            format!("{} — {} total", parts.join(", "), human(total))
        };
        let downloading = shared.downloading.load(Ordering::Relaxed);
        let mut status = if (0..=100).contains(&downloading) {
            format!("Downloading update... {downloading}%")
        } else if let Some(notice) = shared.fresh_notice() {
            notice
        } else {
            let mut s = base;
            if let Some(u) = shared
                .update_info
                .lock()
                .ok()
                .and_then(|g| (*g).clone())
            {
                s.push_str(&format!(" — update {} available", u.tag));
            }
            s
        };
        if paused && !force && downloading < 0 {
            status.push_str(" (paused)");
        }
        if let Ok(mut s) = shared.status.lock() {
            *s = status;
        }
        if !paused || force {
            run_pass(&evals, args.dry_run, force, false);
        }
        // Sleep in small slices so Pause/Quit/Trim-now react quickly.
        let interval_ms = cfg_snap.interval_ms.max(50);
        let mut slept = 0u64;
        while slept < interval_ms && !shared.shutdown.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(100));
            slept += 100;
        }
    }
}

/// The same `.ico` the desktop/Start-menu shortcuts use, embedded so the
/// tray icon matches them exactly. Decoded once at startup.
const FIREMIN_ICO: &[u8] = include_bytes!("../../Themes/Icons/Firemin.ico");

fn u16le(d: &[u8], off: usize) -> Option<u16> {
    d.get(off..off + 2).map(|s| u16::from_le_bytes([s[0], s[1]]))
}

fn u32le(d: &[u8], off: usize) -> Option<u32> {
    d.get(off..off + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn i32le(d: &[u8], off: usize) -> Option<i32> {
    u32le(d, off).map(|v| v as i32)
}

/// Decode the largest 32-bpp BMP entry (<= 48 px) of an ICO into RGBA.
/// ICO bitmaps are stored bottom-up with a doubled height (XOR + AND mask).
fn decode_ico_rgba(data: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    if u16le(data, 0)? != 0 || u16le(data, 2)? != 1 {
        return None;
    }
    let count = u16le(data, 4)? as usize;
    // Prefer the largest entry <= 32 px (standard tray size), else the
    // smallest one above it (<= 48 px).
    let mut best_le: Option<(u32, usize)> = None;
    let mut best_gt: Option<(u32, usize)> = None;
    for i in 0..count {
        let e = 6 + i * 16;
        let wb = *data.get(e)?;
        let w = if wb == 0 { 256 } else { wb as u32 };
        let bpp = u16le(data, e + 6)?;
        let off = u32le(data, e + 12)? as usize;
        if bpp != 32 || w > 48 {
            continue;
        }
        if w <= 32 {
            if best_le.map_or(true, |(bw, _)| w > bw) {
                best_le = Some((w, off));
            }
        } else if best_gt.map_or(true, |(bw, _)| w < bw) {
            best_gt = Some((w, off));
        }
    }
    let (_, off) = best_le.or(best_gt)?;
    let bi_w = i32le(data, off + 4)?;
    let bi_h = i32le(data, off + 8)?;
    if u16le(data, off + 14)? != 32 || u32le(data, off + 16)? != 0 || bi_w <= 0 || bi_h <= 0 {
        return None;
    }
    let w = bi_w as u32;
    let h = (bi_h / 2) as u32;
    let xor = off + 40;
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        let src_y = h - 1 - y;
        for x in 0..w {
            let s = xor + ((src_y * w + x) * 4) as usize;
            let px = data.get(s..s + 4)?;
            let d = ((y * w + x) * 4) as usize;
            rgba[d] = px[2];
            rgba[d + 1] = px[1];
            rgba[d + 2] = px[0];
            rgba[d + 3] = px[3];
        }
    }
    Some((rgba, w, h))
}

fn tray_icon() -> Result<Icon, String> {
    if let Some((rgba, w, h)) = decode_ico_rgba(FIREMIN_ICO) {
        if let Ok(icon) = Icon::from_rgba(rgba, w, h) {
            return Ok(icon);
        }
    }
    monochrome_glyph()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_ico_decodes_to_32x32() {
        let (rgba, w, h) = decode_ico_rgba(FIREMIN_ICO).expect("ico decode");
        assert_eq!((w, h), (32, 32));
        assert_eq!(rgba.len(), 32 * 32 * 4);
        assert!(rgba.iter().skip(3).step_by(4).any(|&a| a > 0));
    }
}

/// Fallback glyph (32x32 RGBA), used only if the embedded ICO cannot be
/// decoded for some reason.
fn monochrome_glyph() -> Result<Icon, String> {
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
                '#' => (24, 24, 24, 255),
                'o' => (128, 128, 128, 255),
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

pub fn run(
    mut cfg: Config,
    args: Args,
    config_path: PathBuf,
    interval_ms: u64,
    open_settings_initial: bool,
) -> Result<(), String> {
    // One tray instance at a time; handle lives until run() returns.
    let _instance = acquire_single_instance()?;

    // `--interval` is resolved by the caller; store it into the live config
    // so the worker (and the settings window) share a single source.
    cfg.interval_ms = interval_ms;
    let cfg_shared = Arc::new(Mutex::new(cfg));
    let paused_arc = Arc::new(AtomicBool::new(false));
    let check_arc = Arc::new(AtomicBool::new(false));

    let shared = Arc::new(SharedState {
        paused: Arc::clone(&paused_arc),
        check_now: Arc::clone(&check_arc),
        shutdown: AtomicBool::new(false),
        trim_now: AtomicBool::new(false),
        open_settings: AtomicBool::new(open_settings_initial),
        checking: AtomicBool::new(false),
        downloading: AtomicI32::new(-1),
        update_info: Mutex::new(None),
        notice: Mutex::new(None),
        status: Mutex::new("starting…".to_string()),
    });

    let status_item = MenuItem::with_id("status", "Firemin starting…", false, None);
    let settings_item = MenuItem::with_id("settings", "Settings…", true, None);
    let pause_item = CheckMenuItem::with_id("pause", "Pause trimming", true, false, None);
    let mut autostart_on = crate::autostart::is_enabled();
    let autostart_item =
        CheckMenuItem::with_id("autostart", "Start with Windows", true, autostart_on, None);
    let trim_item = MenuItem::with_id("trim_now", "Trim now", true, None);
    let check_item = MenuItem::with_id("check_updates", "Check for updates", true, None);
    let install_item = MenuItem::with_id("install_update", "Install update", false, None);
    let quit_item = MenuItem::with_id("quit", "Quit", true, None);

    let menu = Menu::new();
    menu.append(&status_item)
        .map_err(|e| format!("menu: {e}"))?;
    menu.append(&PredefinedMenuItem::separator())
        .map_err(|e| format!("menu: {e}"))?;
    menu.append(&settings_item)
        .map_err(|e| format!("menu: {e}"))?;
    menu.append(&PredefinedMenuItem::separator())
        .map_err(|e| format!("menu: {e}"))?;
    menu.append(&pause_item).map_err(|e| format!("menu: {e}"))?;
    menu.append(&autostart_item)
        .map_err(|e| format!("menu: {e}"))?;
    menu.append(&trim_item).map_err(|e| format!("menu: {e}"))?;
    menu.append(&PredefinedMenuItem::separator())
        .map_err(|e| format!("menu: {e}"))?;
    menu.append(&check_item)
        .map_err(|e| format!("menu: {e}"))?;
    menu.append(&install_item)
        .map_err(|e| format!("menu: {e}"))?;
    menu.append(&PredefinedMenuItem::separator())
        .map_err(|e| format!("menu: {e}"))?;
    menu.append(&quit_item).map_err(|e| format!("menu: {e}"))?;

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(true)
        .with_tooltip("Firemin")
        .with_icon(tray_icon()?)
        .build()
        .map_err(|e| format!("tray icon: {e}"))?;

    let worker_shared = Arc::clone(&shared);
    let worker_cfg = Arc::clone(&cfg_shared);
    std::thread::spawn(move || worker(worker_cfg, args, worker_shared));

    // Automatic update check a few seconds after startup (unless disabled).
    let auto_check = cfg_shared
        .lock()
        .map(|c| c.check_updates)
        .unwrap_or(true);
    if auto_check {
        let s = Arc::clone(&shared);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            spawn_check(s, false);
        });
    }

    let settings_id = settings_item.id().clone();
    let pause_id = pause_item.id().clone();
    let autostart_id = autostart_item.id().clone();
    let trim_id = trim_item.id().clone();
    let check_id = check_item.id().clone();
    let install_id = install_item.id().clone();
    let quit_id = quit_item.id().clone();

    let mut last_status = String::new();
    let mut last_install_text = String::new();
    let mut last_install_enabled = false;
    let mut last_paused_shown = false;
    let mut last_registry_sync = Instant::now();
    let mut quit = false;
    let mut msg: windows_sys::Win32::UI::WindowsAndMessaging::MSG = unsafe { std::mem::zeroed() };

    while !quit {
        // Pump Windows messages (tray-icon and the settings window need a
        // running event loop on this thread).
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
        if quit || shared.shutdown.load(Ordering::Relaxed) {
            break;
        }

        // Settings window requested (tray menu, --settings flag).
        if shared.open_settings.swap(false, Ordering::Relaxed) {
            let _ = crate::settings_ui::open(
                Arc::clone(&cfg_shared),
                config_path.clone(),
                Arc::clone(&paused_arc),
                Arc::clone(&check_arc),
            );
        }
        // "Check for updates now" pressed inside the settings window.
        if shared.check_now.swap(false, Ordering::Relaxed) {
            spawn_check(Arc::clone(&shared), true);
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
            } else if ev.id == settings_id {
                shared.open_settings.store(true, Ordering::Relaxed);
            } else if ev.id == pause_id {
                let now = !shared.paused.load(Ordering::Relaxed);
                shared.paused.store(now, Ordering::Relaxed);
                pause_item.set_checked(now);
                last_paused_shown = now;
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
            } else if ev.id == check_id {
                spawn_check(Arc::clone(&shared), true);
            } else if ev.id == install_id {
                spawn_install(Arc::clone(&shared));
            }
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

        // Keep the Pause checkmark in sync when the settings window changed it.
        let paused_now = shared.paused.load(Ordering::Relaxed);
        if paused_now != last_paused_shown {
            pause_item.set_checked(paused_now);
            last_paused_shown = paused_now;
        }

        // Keep the Start-with-Windows checkmark in sync (settings window).
        if last_registry_sync.elapsed() >= Duration::from_secs(1) {
            let current = crate::autostart::is_enabled();
            if current != autostart_on {
                autostart_on = current;
                autostart_item.set_checked(current);
            }
            last_registry_sync = Instant::now();
        }

        // Enable/label the Install-update item when an update is available.
        let upd = shared
            .update_info
            .lock()
            .ok()
            .and_then(|g| (*g).clone());
        let (install_text, install_enabled) = match &upd {
            Some(u) => (format!("Install update {}", u.tag), true),
            None => ("Install update".to_string(), false),
        };
        if install_text != last_install_text || install_enabled != last_install_enabled {
            install_item.set_text(install_text.replace('&', "&&"));
            install_item.set_enabled(install_enabled);
            last_install_text = install_text;
            last_install_enabled = install_enabled;
        }

        std::thread::sleep(Duration::from_millis(30));
    }

    shared.shutdown.store(true, Ordering::Relaxed);
    let _ = tray.set_visible(false);
    Ok(())
}
