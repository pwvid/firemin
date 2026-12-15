//! Visual settings window: a plain native Win32 window (no webview, so
//! Firemin stays light) using only default system colors — monochrome by
//! construction. Labels are written for non-technical users, every field has
//! a short hint, and nothing is applied until "Save settings" is clicked.
//!
//! The window lives on the tray's main thread (same message pump), shows one
//! instance at a time, and edits the shared live `Config` so changes take
//! effect immediately without restarting the tray app.

use crate::config::{BrowserCfg, Config};
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{CreateFontW, GetSysColorBrush, HFONT, COLOR_BTNFACE, FW_NORMAL};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

// Child-control styles (classic Win32 values, kept as literals so the intent
// stays obvious).
const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const ES_AUTOHSCROLL: u32 = 0x0000_0080;
const ES_MULTILINE: u32 = 0x0000_0004;
const ES_WANTRETURN: u32 = 0x0000_1000;
const BS_DEFPUSHBUTTON: u32 = 0x0000_0001;
const BS_AUTOCHECKBOX: u32 = 0x0000_0003;
const BS_GROUPBOX: u32 = 0x0000_0007;

const BM_GETCHECK: u32 = 0x00F0;
const BM_SETCHECK: u32 = 0x00F1;

const ID_SAVE: usize = 1001;
const ID_CANCEL: usize = 1002;
const ID_CHECK_UPDATES: usize = 1003;
const ID_OPEN_CONFIG: usize = 1004;
const ID_DONATE: usize = 1005;

const DONATE_URL: &str = "https://saweria.co/latiefahmad";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Milliseconds -> the seconds text shown in the interval box ("1", "0.5").
pub fn format_secs(ms: u64) -> String {
    if ms % 1000 == 0 {
        (ms / 1000).to_string()
    } else {
        let s = format!("{:.3}", ms as f64 / 1000.0);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Seconds text ("." or "," decimal separator) -> milliseconds, clamped to
/// the same minimum the CLI allows (50 ms).
pub fn parse_secs(text: &str) -> Option<u64> {
    let v: f64 = text.trim().replace(',', ".").parse().ok()?;
    if !v.is_finite() || v <= 0.0 || v > 3600.0 {
        return None;
    }
    Some(((v * 1000.0).round() as u64).max(50))
}

struct WinState {
    hwnd: HWND,
    cfg: Arc<Mutex<Config>>,
    config_path: PathBuf,
    paused: Arc<AtomicBool>,
    check_now: Arc<AtomicBool>,
    interval_edit: HWND,
    threshold_edit: HWND,
    extended_edit: HWND,
    browser_checks: Vec<HWND>,
    /// Config browsers plus any newly detected ones shown in the list.
    /// Only written back to the shared config on Save.
    browser_cfgs: Vec<BrowserCfg>,
    autostart_chk: HWND,
    updates_chk: HWND,
    pause_chk: HWND,
}

thread_local! {
    static STATE: RefCell<Option<Box<WinState>>> = RefCell::new(None);
}

fn null_hwnd() -> HWND {
    std::ptr::null_mut()
}

/// Soft modern UI font (Segoe UI, 9pt at 96 DPI) shared by every control,
/// instead of the default raster-ish GUI font that looks DOS-era. Created
/// once and intentionally never deleted (the window is short-lived UI).
fn ui_font() -> HFONT {
    // HFONT is a raw pointer (not Sync), so the static holds its address.
    static FONT: OnceLock<usize> = OnceLock::new();
    let addr = *FONT.get_or_init(|| unsafe {
        let face = wide("Segoe UI");
        // cheight -12 = 9pt at 96 DPI; charset 1 = DEFAULT_CHARSET.
        CreateFontW(-12, 0, 0, 0, FW_NORMAL as i32, 0, 0, 0, 1, 0, 0, 0, 0, face.as_ptr()) as usize
    });
    addr as HFONT
}

#[allow(clippy::too_many_arguments)]
fn control(
    class: &str,
    text: &str,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    parent: HWND,
    id: usize,
) -> HWND {
    let class_w = wide(class);
    let text_w = wide(text);
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_w.as_ptr(),
            text_w.as_ptr(),
            style,
            x,
            y,
            w,
            h,
            parent,
            id as windows_sys::Win32::UI::WindowsAndMessaging::HMENU,
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    if !hwnd.is_null() {
        unsafe {
            SendMessageW(hwnd, WM_SETFONT, ui_font() as WPARAM, 1);
        }
    }
    hwnd
}

fn set_text(hwnd: HWND, text: &str) {
    if hwnd.is_null() {
        return;
    }
    let w = wide(text);
    unsafe {
        SetWindowTextW(hwnd, w.as_ptr());
    }
}

fn get_text(hwnd: HWND) -> String {
    if hwnd.is_null() {
        return String::new();
    }
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), len + 1);
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

fn is_checked(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return false;
    }
    unsafe { SendMessageW(hwnd, BM_GETCHECK, 0, 0) == 1 }
}

fn set_checked(hwnd: HWND, checked: bool) {
    if hwnd.is_null() {
        return;
    }
    unsafe {
        SendMessageW(hwnd, BM_SETCHECK, if checked { 1 } else { 0 }, 0);
    }
}

fn warn(hwnd: HWND, msg: &str) {
    let text = wide(msg);
    let caption = wide("Firemin Settings");
    unsafe {
        MessageBoxW(hwnd, text.as_ptr(), caption.as_ptr(), MB_OK | MB_ICONWARNING);
    }
}

fn register_class() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        let class_name: &'static [u16] = Box::leak(wide("FireminSettingsWindow").into_boxed_slice());
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(window_proc);
        wc.hInstance = std::ptr::null_mut();
        wc.hCursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
        wc.hbrBackground = GetSysColorBrush(COLOR_BTNFACE);
        wc.lpszClassName = class_name.as_ptr();
        RegisterClassW(&wc);
    });
}

/// Everything `WM_COMMAND` needs, cloned out of the thread-local state so
/// the borrow is released before we destroy the window (which re-enters
/// the window proc with `WM_DESTROY`).
struct CmdCtx {
    hwnd: HWND,
    cfg: Arc<Mutex<Config>>,
    config_path: PathBuf,
    paused: Arc<AtomicBool>,
    check_now: Arc<AtomicBool>,
    interval_edit: HWND,
    threshold_edit: HWND,
    extended_edit: HWND,
    browser_checks: Vec<HWND>,
    browser_cfgs: Vec<BrowserCfg>,
    autostart_chk: HWND,
    updates_chk: HWND,
    pause_chk: HWND,
}

fn snapshot_ctx() -> Option<CmdCtx> {
    STATE.with(|s| {
        s.borrow().as_ref().map(|w| CmdCtx {
            hwnd: w.hwnd,
            cfg: Arc::clone(&w.cfg),
            config_path: w.config_path.clone(),
            paused: Arc::clone(&w.paused),
            check_now: Arc::clone(&w.check_now),
            interval_edit: w.interval_edit,
            threshold_edit: w.threshold_edit,
            extended_edit: w.extended_edit,
            browser_checks: w.browser_checks.clone(),
            browser_cfgs: w.browser_cfgs.clone(),
            autostart_chk: w.autostart_chk,
            updates_chk: w.updates_chk,
            pause_chk: w.pause_chk,
        })
    })
}

fn open_config_file(ctx: &CmdCtx) {
    if let Err(e) = std::process::Command::new("notepad.exe")
        .arg(&ctx.config_path)
        .spawn()
    {
        warn(ctx.hwnd, &format!("Could not open config file:\n{e}"));
    }
}

fn open_donate(ctx: &CmdCtx) {
    // Same shell handler the updater uses as its browser fallback; keeps us
    // free of an extra Win32 feature for a single URL open.
    if let Err(e) = std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", DONATE_URL])
        .spawn()
    {
        warn(ctx.hwnd, &format!("Could not open the donation page:\n{e}"));
    }
}

fn handle_save(ctx: &CmdCtx) {
    let Some(interval_ms) = parse_secs(&get_text(ctx.interval_edit)) else {
        warn(
            ctx.hwnd,
            "Please enter the check interval in seconds, for example: 1",
        );
        return;
    };
    let threshold_text = get_text(ctx.threshold_edit);
    let Ok(threshold_mb) = threshold_text.trim().parse::<u64>() else {
        warn(
            ctx.hwnd,
            "Please enter the memory limit in MB, for example: 256",
        );
        return;
    };

    let want_autostart = is_checked(ctx.autostart_chk);
    if want_autostart != crate::autostart::is_enabled() {
        if let Err(e) = crate::autostart::set_enabled(want_autostart, None) {
            warn(
                ctx.hwnd,
                &format!("Could not change 'Start with Windows': {e}"),
            );
            return;
        }
    }

    let mut new_cfg = match ctx.cfg.lock() {
        Ok(c) => (*c).clone(),
        Err(poisoned) => (*poisoned.into_inner()).clone(),
    };
    new_cfg.interval_ms = interval_ms;
    new_cfg.threshold_mb = threshold_mb;
    // The shown list may include browsers detected just now (already
    // enabled by default); adopt it wholesale, then apply the checkboxes.
    new_cfg.browsers = ctx.browser_cfgs.clone();
    for (browser, chk) in new_cfg.browsers.iter_mut().zip(ctx.browser_checks.iter()) {
        browser.enabled = is_checked(*chk);
    }
    new_cfg.extended_processes = get_text(ctx.extended_edit)
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    new_cfg.check_updates = is_checked(ctx.updates_chk);

    match crate::save_config(&ctx.config_path, &new_cfg, true) {
        Ok(_) => {}
        Err(e) => {
            warn(ctx.hwnd, &format!("Could not save settings:\n{e}"));
            return;
        }
    }
    match ctx.cfg.lock() {
        Ok(mut c) => *c = new_cfg,
        Err(mut poisoned) => **poisoned.get_mut() = new_cfg,
    }
    ctx.paused.store(is_checked(ctx.pause_chk), Ordering::Relaxed);
    unsafe {
        DestroyWindow(ctx.hwnd);
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            STATE.with(|s| *s.borrow_mut() = None);
            0
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as usize;
            if id == ID_SAVE
                || id == ID_CANCEL
                || id == ID_CHECK_UPDATES
                || id == ID_OPEN_CONFIG
                || id == ID_DONATE
            {
                if let Some(ctx) = snapshot_ctx() {
                    match id {
                        ID_SAVE => handle_save(&ctx),
                        ID_CANCEL => {
                            DestroyWindow(ctx.hwnd);
                        }
                        ID_OPEN_CONFIG => open_config_file(&ctx),
                        ID_DONATE => open_donate(&ctx),
                        _ => {
                            ctx.check_now.store(true, Ordering::Relaxed);
                        }
                    }
                }
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Merge freshly detected browsers into the configured list for display:
/// existing entries keep their order and enabled state, detected browsers
/// whose exe path is not configured yet are appended (enabled, i.e. checked
/// by default). Returns the merged list and how many were added. Nothing is
/// persisted here — the caller writes it back only on Save.
fn merge_detected(
    existing: &[BrowserCfg],
    detected: &[crate::detect::DetectedBrowser],
) -> (Vec<BrowserCfg>, usize) {
    let mut out = existing.to_vec();
    let mut seen: HashSet<String> = out
        .iter()
        .map(|b| crate::detect::normalize_path(&b.exe))
        .collect();
    let mut added = 0;
    for d in detected {
        let exe = d.exe.to_string_lossy().into_owned();
        let key = crate::detect::normalize_path(&exe);
        if seen.insert(key) {
            out.push(BrowserCfg {
                name: d.name.clone(),
                exe,
                enabled: true,
                threshold_mb: None,
            });
            added += 1;
        }
    }
    (out, added)
}

/// Open the settings window (or bring the existing one to the front).
/// Must be called on the tray's main (message-pump) thread.
pub fn open(
    cfg: Arc<Mutex<Config>>,
    config_path: PathBuf,
    paused: Arc<AtomicBool>,
    check_now: Arc<AtomicBool>,
) -> Result<(), String> {
    register_class();

    let existing = STATE.with(|s| {
        s.borrow()
            .as_ref()
            .map(|w| w.hwnd)
            .filter(|h| !h.is_null() && unsafe { IsWindow(*h) } != 0)
    });
    if let Some(h) = existing {
        unsafe {
            BringWindowToTop(h);
            SetForegroundWindow(h);
        }
        return Ok(());
    }

    let snap = cfg
        .lock()
        .map(|c| (*c).clone())
        .unwrap_or_else(|p| (*p.into_inner()).clone());
    // Re-scan every time the window opens so browsers installed (or started
    // from an unusual location) after the config was written still show up
    // in the list, checked by default. Merged into the shown list only;
    // it reaches the config and the trim loop when the user clicks Save.
    let detected = crate::detect::resolve_all(&crate::processes::snapshot());
    let (shown_browsers, added_browsers) = merge_detected(&snap.browsers, &detected);
    let n_browsers = shown_browsers.len();
    let browsers_h = 54 + (n_browsers.max(1) as i32) * 24;
    let browsers_y = 278;
    let updates_y = browsers_y + browsers_h + 14;
    let updates_h = 108;
    let buttons_y = updates_y + updates_h + 10;
    // Desired *client* size; converted to an outer size below (the old code
    // passed the client height as the window height, so the title bar ate
    // ~22 px and the Cancel/Save buttons were clipped at the bottom). The
    // generous bottom margin absorbs any remaining frame/DPI discrepancy.
    let client_w = 560;
    let client_h = buttons_y + 78;

    let initial = Box::new(WinState {
        hwnd: null_hwnd(),
        cfg: Arc::clone(&cfg),
        config_path,
        paused: Arc::clone(&paused),
        check_now: Arc::clone(&check_now),
        interval_edit: null_hwnd(),
        threshold_edit: null_hwnd(),
        extended_edit: null_hwnd(),
        browser_checks: Vec::new(),
        browser_cfgs: Vec::new(),
        autostart_chk: null_hwnd(),
        updates_chk: null_hwnd(),
        pause_chk: null_hwnd(),
    });
    STATE.with(|s| *s.borrow_mut() = Some(initial));

    let class_w = wide("FireminSettingsWindow");
    let title_w = wide("Firemin Settings");
    // Convert the desired client size to the outer window size (caption +
    // borders included) and center the window in the work area, so it can
    // never open partly off-screen (taskbar side included).
    let style: u32 = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
    let mut outer = RECT {
        left: 0,
        top: 0,
        right: client_w,
        bottom: client_h,
    };
    unsafe { AdjustWindowRectEx(&mut outer, style, 0, 0) };
    let outer_w = (outer.right - outer.left).max(client_w);
    let outer_h = (outer.bottom - outer.top).max(client_h);
    let mut work = RECT {
        left: 0,
        top: 0,
        right: 1024,
        bottom: 768,
    };
    unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            &mut work as *mut RECT as *mut core::ffi::c_void,
            0,
        );
    }
    let win_x = work.left + ((work.right - work.left - outer_w).max(0)) / 2;
    let win_y = work.top + ((work.bottom - work.top - outer_h).max(0)) / 2;
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_w.as_ptr(),
            title_w.as_ptr(),
            style,
            win_x,
            win_y,
            outer_w,
            outer_h,
            null_hwnd(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        STATE.with(|s| *s.borrow_mut() = None);
        return Err(format!(
            "could not create the settings window ({})",
            std::io::Error::last_os_error()
        ));
    }
    STATE.with(|s| {
        if let Some(w) = s.borrow_mut().as_mut() {
            w.hwnd = hwnd;
        }
    });

    let child = WS_CHILD | WS_VISIBLE;
    let plain = child | WS_TABSTOP;
    control("STATIC", "Firemin Settings", child, 20, 14, 300, 22, hwnd, 0);
    control(
        "STATIC",
        &format!("Version {}", crate::updater::CURRENT_VERSION),
        child,
        404,
        14,
        140,
        22,
        hwnd,
        0,
    );
    control(
        "STATIC",
        "Changes apply when you click Save settings.",
        child,
        20,
        40,
        460,
        18,
        hwnd,
        0,
    );

    // --- Trimming group -------------------------------------------------
    control("BUTTON", "Trimming", child | BS_GROUPBOX, 16, 66, 528, 198, hwnd, 0);
    control("STATIC", "Check browsers every:", child, 32, 90, 250, 20, hwnd, 0);
    let interval_edit = control("EDIT", "", plain | ES_AUTOHSCROLL, 286, 88, 84, 24, hwnd, 0);
    set_text(interval_edit, &format_secs(snap.interval_ms));
    control("STATIC", "seconds", child, 378, 90, 120, 20, hwnd, 0);
    control(
        "STATIC",
        "1 = every second. Smaller reacts faster, uses a little more CPU.",
        child,
        32,
        116,
        496,
        18,
        hwnd,
        0,
    );
    control(
        "STATIC",
        "Trim memory when a browser uses more than:",
        child,
        32,
        142,
        250,
        20,
        hwnd,
        0,
    );
    let threshold_edit = control("EDIT", "", plain | ES_AUTOHSCROLL, 286, 140, 84, 24, hwnd, 0);
    set_text(threshold_edit, &snap.threshold_mb.to_string());
    control("STATIC", "MB", child, 378, 142, 60, 20, hwnd, 0);
    control(
        "STATIC",
        "Recommended: 256 MB. Enter 0 to trim whenever a browser runs.",
        child,
        32,
        168,
        496,
        18,
        hwnd,
        0,
    );
    control(
        "STATIC",
        "Extra processes to trim too (one per line):",
        child,
        32,
        194,
        400,
        20,
        hwnd,
        0,
    );
    let extended_edit = control(
        "EDIT",
        "",
        plain | ES_MULTILINE | ES_WANTRETURN | 0x0020_0000,
        32,
        216,
        496,
        38,
        hwnd,
        0,
    );
    set_text(extended_edit, &snap.extended_processes.join("\n"));

    // --- Browsers group ---------------------------------------------------
    control(
        "BUTTON",
        "Browsers to watch",
        child | BS_GROUPBOX,
        16,
        browsers_y,
        528,
        browsers_h,
        hwnd,
        0,
    );
    let mut browser_checks: Vec<HWND> = Vec::new();
    if shown_browsers.is_empty() {
        control(
            "STATIC",
            "No browsers are configured yet - auto-detect is on.",
            child,
            32,
            browsers_y + 32,
            496,
            18,
            hwnd,
            0,
        );
    } else {
        for (i, b) in shown_browsers.iter().enumerate() {
            let label = if b.name.is_empty() { b.exe.as_str() } else { &b.name };
            let chk = control(
                "BUTTON",
                label,
                plain | BS_AUTOCHECKBOX,
                32,
                browsers_y + 28 + (i as i32) * 24,
                496,
                20,
                hwnd,
                0,
            );
            set_checked(chk, b.enabled);
            browser_checks.push(chk);
        }
    }
    let browsers_hint = if added_browsers > 0 {
        "New browser(s) detected above. Untick any you don't want."
    } else {
        "Untick all browsers to auto-detect every installed browser."
    };
    control(
        "STATIC",
        browsers_hint,
        child,
        32,
        browsers_y + browsers_h - 24,
        496,
        18,
        hwnd,
        0,
    );

    // --- Startup & updates group ------------------------------------------
    control(
        "BUTTON",
        "Startup and updates",
        child | BS_GROUPBOX,
        16,
        updates_y,
        528,
        updates_h,
        hwnd,
        0,
    );
    let autostart_chk = control(
        "BUTTON",
        "Start with Windows at logon",
        plain | BS_AUTOCHECKBOX,
        32,
        updates_y + 26,
        320,
        20,
        hwnd,
        0,
    );
    set_checked(autostart_chk, crate::autostart::is_enabled());
    let pause_chk = control(
        "BUTTON",
        "Pause trimming",
        plain | BS_AUTOCHECKBOX,
        32,
        updates_y + 50,
        320,
        20,
        hwnd,
        0,
    );
    set_checked(pause_chk, paused.load(Ordering::Relaxed));
    let updates_chk = control(
        "BUTTON",
        "Check for updates automatically",
        plain | BS_AUTOCHECKBOX,
        32,
        updates_y + 74,
        320,
        20,
        hwnd,
        0,
    );
    set_checked(updates_chk, snap.check_updates);
    control(
        "BUTTON",
        "Check for updates now",
        plain,
        372,
        updates_y + 74,
        156,
        28,
        hwnd,
        ID_CHECK_UPDATES,
    );

    // --- Buttons ------------------------------------------------------------
    control(
        "BUTTON",
        "Open config file",
        plain,
        16,
        buttons_y,
        152,
        30,
        hwnd,
        ID_OPEN_CONFIG,
    );
    control("BUTTON", "Donate", plain, 176, buttons_y, 88, 30, hwnd, ID_DONATE);
    control("BUTTON", "Cancel", plain, 328, buttons_y, 88, 30, hwnd, ID_CANCEL);
    control(
        "BUTTON",
        "Save settings",
        plain | BS_DEFPUSHBUTTON,
        426,
        buttons_y,
        104,
        30,
        hwnd,
        ID_SAVE,
    );

    STATE.with(|s| {
        if let Some(w) = s.borrow_mut().as_mut() {
            w.interval_edit = interval_edit;
            w.threshold_edit = threshold_edit;
            w.extended_edit = extended_edit;
            w.browser_checks = browser_checks;
            w.browser_cfgs = shown_browsers;
            w.autostart_chk = autostart_chk;
            w.updates_chk = updates_chk;
            w.pause_chk = pause_chk;
        }
    });

    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_formatting() {
        assert_eq!(format_secs(1000), "1");
        assert_eq!(format_secs(500), "0.5");
        assert_eq!(format_secs(1500), "1.5");
        assert_eq!(format_secs(250), "0.25");
        assert_eq!(format_secs(2000), "2");
    }

    #[test]
    fn seconds_parsing() {
        assert_eq!(parse_secs("1"), Some(1000));
        assert_eq!(parse_secs("0.5"), Some(500));
        assert_eq!(parse_secs("0,5"), Some(500));
        assert_eq!(parse_secs(" 2 "), Some(2000));
        assert_eq!(parse_secs("0.01"), Some(50));
        assert_eq!(parse_secs("abc"), None);
        assert_eq!(parse_secs("0"), None);
        assert_eq!(parse_secs("99999"), None);
    }

    #[test]
    fn merge_adds_only_new_browsers_checked() {
        let existing = vec![BrowserCfg {
            name: "Chrome".to_string(),
            exe: r"C:\Program Files\Google\Chrome\Application\chrome.exe".to_string(),
            enabled: false,
            threshold_mb: Some(64),
        }];
        let detected = vec![
            crate::detect::DetectedBrowser {
                name: "Chrome".to_string(),
                exe: PathBuf::from(r"c:\program files\google\chrome\application\CHROME.EXE"),
            },
            crate::detect::DetectedBrowser {
                name: "Edge".to_string(),
                exe: PathBuf::from(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"),
            },
        ];
        let (merged, added) = merge_detected(&existing, &detected);
        assert_eq!(added, 1);
        assert_eq!(merged.len(), 2);
        // Existing entry untouched (still disabled, custom threshold kept).
        assert!(!merged[0].enabled);
        assert_eq!(merged[0].threshold_mb, Some(64));
        // New detection appended, checked by default.
        assert_eq!(merged[1].name, "Edge");
        assert!(merged[1].enabled);
        assert_eq!(merged[1].threshold_mb, None);
    }
}
