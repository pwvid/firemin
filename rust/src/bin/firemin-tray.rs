//! Tray-only front-end with the Windows GUI subsystem: launching this
//! binary never opens/flashes a console window (autostart-friendly).
//! Same flags as the CLI tray mode apply (e.g. --browser, --threshold).

#![windows_subsystem = "windows"]

fn main() {
    firemin_rs::run_tray_only();
}
