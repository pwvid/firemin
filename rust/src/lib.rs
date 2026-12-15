//! Firemin — Rust rewrite (shared library for the CLI and tray binaries).
//!
//! Preserves the original goal: periodically trim a browser's working set
//! via `EmptyWorkingSet` so long-running sessions don't squat on RAM.
//! Improvements over the AutoIt original: memory is summed over *all*
//! processes of each browser profile, browsers are auto-detected, several
//! profiles can be watched at once, and the tool itself is a small native
//! binary. Two front-ends share this core: `firemin-rs` (console CLI,
//! default mode = tray) and `firemin-tray` (GUI subsystem, no console).

mod autostart;
mod config;
mod detect;
mod processes;
mod settings_ui;
mod tray;
mod updater;

use config::{BrowserCfg, Config};
use detect::{DetectedBrowser, group_processes};
use processes::{ProcInfo, snapshot, trim_pid};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const USAGE: &str = "\
Firemin (Rust rewrite) - trim browser memory usage

USAGE:
  firemin [OPTIONS]

OPTIONS:
  --list                 List detected browser profiles and their usage, then exit
  --once                 Run one trim pass, then exit
  --dry-run              Only report what would be trimmed (never calls EmptyWorkingSet)
  --browser <path>       Watch this executable (repeatable, overrides config)
  --interval <ms>        Tick interval in milliseconds (default: config, else 1000)
  --threshold <mb>       Trim only profiles above this total working set (MB)
  --duration <sec>       Stop the loop after N seconds (useful for testing)
  --config <path>        Config file path (default: %APPDATA%\\Firemin\\firemin.toml,
                         or firemin.toml next to the exe in portable mode)
  --import-legacy <ini>  Import settings from a legacy Firemin.ini, save, and exit
  --init                 Write a fresh config file (detected browsers), then exit
  --force                With --init: overwrite an existing config
  --tray                 Run in the system tray (default when no other mode is given)
  --console              Run the foreground trim loop in the console until Ctrl+C
  --settings             Open the visual settings window at startup (tray mode)
  --check-update         Check GitHub Releases for a newer version, then exit
  --autostart            Start with Windows at logon (per-user, no admin), then exit
  --no-autostart         Remove the Start-with-Windows entry, then exit
  -v, --verbose          Show per-process details
  -h, --help             Show this help

With no options it runs in the system tray. A config file is
created automatically on first run: in %APPDATA%\\Firemin\\firemin.toml for
installed mode, or next to the executable when a firemin.toml already sits
there (portable mode, like the original).
";

#[derive(Default)]
struct Args {
    list: bool,
    once: bool,
    dry_run: bool,
    verbose: bool,
    browsers: Vec<PathBuf>,
    interval_ms: Option<u64>,
    threshold_mb: Option<u64>,
    duration: Option<Duration>,
    config: Option<PathBuf>,
    import_legacy: Option<PathBuf>,
    init: bool,
    force: bool,
    tray: bool,
    console: bool,
    settings: bool,
    check_update: bool,
    autostart: bool,
    no_autostart: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--list" => a.list = true,
            "--once" => a.once = true,
            "--dry-run" => a.dry_run = true,
            "--verbose" | "-v" => a.verbose = true,
            "--init" => a.init = true,
            "--force" => a.force = true,
            "--tray" => a.tray = true,
            "--console" => a.console = true,
            "--settings" => a.settings = true,
            "--check-update" => a.check_update = true,
            "--autostart" => a.autostart = true,
            "--no-autostart" => a.no_autostart = true,
            "--browser" => {
                let v = it.next().ok_or("--browser needs a path")?;
                a.browsers.push(PathBuf::from(v));
            }
            "--interval" => {
                let v = it.next().ok_or("--interval needs milliseconds")?;
                a.interval_ms = Some(v.parse().map_err(|_| "invalid --interval")?);
            }
            "--threshold" => {
                let v = it.next().ok_or("--threshold needs megabytes")?;
                a.threshold_mb = Some(v.parse().map_err(|_| "invalid --threshold")?);
            }
            "--duration" => {
                let v = it.next().ok_or("--duration needs seconds")?;
                let s: u64 = v.parse().map_err(|_| "invalid --duration")?;
                a.duration = Some(Duration::from_secs(s));
            }
            "--config" => {
                let v = it.next().ok_or("--config needs a path")?;
                a.config = Some(PathBuf::from(v));
            }
            "--import-legacy" => {
                let v = it.next().ok_or("--import-legacy needs a path")?;
                a.import_legacy = Some(PathBuf::from(v));
            }
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            other => return Err(format!("unknown option: {other}")),
        }
    }
    Ok(a)
}

fn appdata_config_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(|v| PathBuf::from(v).join("Firemin").join("firemin.toml"))
}

/// Where the config lives when `--config` is not given.
/// Portable mode (like the original): a `firemin.toml` sitting next to the
/// executable wins. Otherwise the per-user `%APPDATA%\Firemin\firemin.toml`
/// is used — this is what the installer layout expects, since the app
/// directory may not be writable. Falls back to next-to-the-exe when
/// `%APPDATA%` is unavailable.
fn default_config_path() -> PathBuf {
    let exe_dir_config = std::env::current_exe().ok().and_then(|exe| {
        exe.parent()
            .map(|dir| dir.join("firemin.toml"))
    });
    if let Some(p) = &exe_dir_config {
        if p.exists() {
            return p.clone();
        }
    }
    if let Some(p) = appdata_config_path() {
        return p;
    }
    exe_dir_config.unwrap_or_else(|| PathBuf::from("firemin.toml"))
}

pub(crate) fn save_config(path: &Path, cfg: &Config, explicit: bool) -> Result<PathBuf, String> {
    match std::fs::write(path, cfg.to_toml()) {
        Ok(()) => Ok(path.to_path_buf()),
        Err(e) if !explicit => {
            let fb = appdata_config_path()
                .ok_or_else(|| format!("cannot write {} ({e}) and no %APPDATA% fallback", path.display()))?;
            if let Some(dir) = fb.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            std::fs::write(&fb, cfg.to_toml()).map_err(|e| e.to_string())?;
            Ok(fb)
        }
        Err(e) => Err(format!("cannot write {}: {e}", path.display())),
    }
}

struct ActiveProfile {
    name: String,
    exe: PathBuf,
    threshold_mb: Option<u64>,
}

fn active_profiles(cfg: &Config, args: &Args, procs: &[ProcInfo]) -> Vec<ActiveProfile> {
    if !args.browsers.is_empty() {
        return args
            .browsers
            .iter()
            .map(|p| ActiveProfile {
                name: p
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Browser".to_string()),
                exe: p.clone(),
                threshold_mb: None,
            })
            .collect();
    }
    let configured: Vec<ActiveProfile> = cfg
        .browsers
        .iter()
        .filter(|b| b.enabled && !b.exe.is_empty())
        .map(|b| ActiveProfile {
            name: if b.name.is_empty() {
                "Browser".to_string()
            } else {
                b.name.clone()
            },
            exe: PathBuf::from(&b.exe),
            threshold_mb: b.threshold_mb,
        })
        .collect();
    if !configured.is_empty() {
        return configured;
    }
    // No browsers configured: (re)detect every pass so a browser started
    // later is picked up without restarting Firemin.
    detect::resolve_all(procs)
        .into_iter()
        .map(|b: DetectedBrowser| ActiveProfile {
            name: b.name,
            exe: b.exe,
            threshold_mb: None,
        })
        .collect()
}

struct ProfileEval {
    name: String,
    exe: PathBuf,
    pids: Vec<u32>,
    details: Vec<(u32, String, u64)>,
    working_set: u64,
    private_bytes: u64,
    threshold_bytes: u64,
}

fn evaluate(cfg: &Config, args: &Args, procs: &[ProcInfo]) -> Vec<ProfileEval> {
    active_profiles(cfg, args, procs)
        .iter()
        .map(|p| {
            let group = group_processes(procs, &p.exe, &cfg.extended_processes);
            let threshold_mb = args
                .threshold_mb
                .or(p.threshold_mb)
                .unwrap_or(cfg.threshold_mb);
            ProfileEval {
                name: p.name.clone(),
                exe: p.exe.clone(),
                pids: group.iter().map(|x| x.pid).collect(),
                details: group
                    .iter()
                    .map(|x| (x.pid, x.exe_name.clone(), x.working_set))
                    .collect(),
                working_set: group.iter().map(|x| x.working_set).sum(),
                private_bytes: group.iter().map(|x| x.private_bytes).sum(),
                threshold_bytes: threshold_mb * 1024 * 1024,
            }
        })
        .collect()
}

fn human(bytes: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;
    if bytes >= GIB {
        format!("{:.2} GiB", bytes as f64 / GIB as f64)
    } else if bytes >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else {
        format!("{} KiB", bytes / 1024)
    }
}

/// Trim every profile above threshold (`force` ignores the threshold, used
/// by the tray "Trim now" action). `report` gates console output so the
/// tray worker stays silent. Returns (trimmed_ok, failed).
fn run_pass(evals: &[ProfileEval], dry_run: bool, force: bool, report: bool) -> (usize, usize) {
    let (mut ok, mut failed) = (0usize, 0usize);
    for ev in evals {
        if ev.pids.is_empty() || (!force && ev.working_set <= ev.threshold_bytes) {
            continue;
        }
        if dry_run {
            if report {
                println!(
                    "[dry-run] would trim {} ({} processes, {} working set > {} threshold)",
                    ev.name,
                    ev.pids.len(),
                    human(ev.working_set),
                    human(ev.threshold_bytes)
                );
            }
            continue;
        }
        for pid in &ev.pids {
            match trim_pid(*pid) {
                Ok(()) => ok += 1,
                Err(e) => {
                    failed += 1;
                    if report {
                        eprintln!("  ! {e}");
                    }
                }
            }
        }
        if report {
            println!(
                "trimmed {}: {} processes, was {} working set",
                ev.name,
                ev.pids.len(),
                human(ev.working_set)
            );
        }
    }
    (ok, failed)
}

fn print_list(evals: &[ProfileEval], verbose: bool) {
    let mut sorted: Vec<&ProfileEval> = evals.iter().collect();
    sorted.sort_by(|a, b| b.working_set.cmp(&a.working_set));
    let mut total_ws: u64 = 0;
    for ev in &sorted {
        total_ws += ev.working_set;
        if ev.pids.is_empty() {
            println!("{}: {} [not running]", ev.name, ev.exe.display());
            continue;
        }
        println!(
            "{}: {} — {} processes, {} working set, {} private",
            ev.name,
            ev.exe.display(),
            ev.pids.len(),
            human(ev.working_set),
            human(ev.private_bytes)
        );
        if verbose {
            for (pid, exe, ws) in &ev.details {
                println!("    pid {pid:<7} {exe:<28} {}", human(*ws));
            }
        }
    }
    println!("total working set of tracked browsers: {}", human(total_ws));
}

fn detected_browsers_cfg() -> Vec<BrowserCfg> {
    detect::known_installed()
        .into_iter()
        .map(|b| BrowserCfg {
            name: b.name,
            exe: b.exe.to_string_lossy().into_owned(),
            enabled: true,
            threshold_mb: None,
        })
        .collect()
}

fn load_config_initial(config_path: &Path) -> Config {
    if config_path.exists() {
        match std::fs::read_to_string(config_path) {
            Ok(text) => Config::parse(&text),
            Err(e) => {
                eprintln!("warning: cannot read {}: {e}", config_path.display());
                Config::default()
            }
        }
    } else {
        Config::default()
    }
}

fn ensure_first_run_config(config_path: &Path, cfg: &mut Config, explicit: bool) {
    if !config_path.exists() {
        cfg.browsers = detected_browsers_cfg();
        match save_config(config_path, cfg, explicit) {
            Ok(p) => eprintln!("first run: config created at {}", p.display()),
            Err(e) => eprintln!("warning: could not create config: {e}"),
        }
    }
}

/// Entry point for the GUI-subsystem `firemin-tray` binary: the same tray
/// run as `--tray` mode, without any console. Arg parse errors just exit
/// (there is no console to show them on).
pub fn run_tray_only() {
    let args = match parse_args() {
        Ok(mut a) => {
            a.tray = true;
            a.console = false;
            a
        }
        Err(_) => return,
    };
    let explicit = args.config.is_some();
    let config_path = args.config.clone().unwrap_or_else(default_config_path);
    let mut cfg = load_config_initial(&config_path);
    ensure_first_run_config(&config_path, &mut cfg, explicit);
    let interval_ms = args.interval_ms.unwrap_or(cfg.interval_ms).max(50);
    let open_settings = args.settings;
    let _ = tray::run(cfg, args, config_path, interval_ms, open_settings);
}

/// Entry point for the console `firemin-rs` binary.
pub fn run_cli() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}\n");
            eprint!("{USAGE}");
            std::process::exit(2);
        }
    };
    let explicit = args.config.is_some();
    let config_path = args.config.clone().unwrap_or_else(default_config_path);

    // --autostart / --no-autostart: toggle the per-user Run entry, then exit.
    if args.autostart || args.no_autostart {
        match autostart::set_enabled(args.autostart, None) {
            Ok(()) => println!(
                "Start with Windows {}: {}",
                if args.autostart { "enabled" } else { "disabled" },
                autostart::target_exe().display()
            ),
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    // --check-update: ask GitHub Releases for the latest version, then exit.
    if args.check_update {
        println!("current version: {}", updater::CURRENT_VERSION);
        match updater::check_latest() {
            Ok(info) => {
                println!("latest release: {} ({})", info.tag, info.name);
                if updater::is_newer(updater::CURRENT_VERSION, &info.tag) {
                    println!("update available: {}", info.page_url);
                    if let Some(u) = &info.installer_url {
                        println!("installer: {u}");
                    }
                } else {
                    println!("you are up to date");
                }
            }
            Err(e) => {
                eprintln!("update check failed: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    // --init: write a fresh config populated with detected browsers.
    if args.init {
        if config_path.exists() && !args.force {
            println!(
                "{} already exists (use --force to overwrite)",
                config_path.display()
            );
            return;
        }
        let mut cfg = Config::default();
        cfg.browsers = detected_browsers_cfg();
        match save_config(&config_path, &cfg, explicit) {
            Ok(p) => println!("config written to {} ({} browsers)", p.display(), cfg.browsers.len()),
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    // Load config (first-run creation happens after --import-legacy below).
    let mut cfg = load_config_initial(&config_path);

    // --import-legacy: apply old Firemin.ini settings and persist.
    if let Some(legacy) = &args.import_legacy {
        match std::fs::read_to_string(legacy) {
            Ok(text) => {
                cfg.import_legacy_ini(&text);
                match save_config(&config_path, &cfg, explicit) {
                    Ok(p) => {
                        println!("imported legacy settings into {}", p.display());
                        if cfg.threshold_mb < 50 {
                            println!(
                                "warning: threshold_mb={} is carried over from the old config; \
                                 modern browsers use gigabytes, so this will trim almost constantly.",
                                cfg.threshold_mb
                            );
                        }
                    }
                    Err(e) => {
                        eprintln!("error: {e}");
                        std::process::exit(1);
                    }
                }
            }
            Err(e) => {
                eprintln!("error: cannot read {}: {e}", legacy.display());
                std::process::exit(1);
            }
        }
        return;
    }

    ensure_first_run_config(&config_path, &mut cfg, explicit);

    let interval_ms = args.interval_ms.unwrap_or(cfg.interval_ms).max(50);

    if args.list {
        let procs = snapshot();
        let evals = evaluate(&cfg, &args, &procs);
        if evals.is_empty() {
            println!("no browsers detected (probe install paths or use --browser)");
        } else {
            print_list(&evals, args.verbose);
        }
        return;
    }

    if args.once {
        let procs = snapshot();
        let evals = evaluate(&cfg, &args, &procs);
        let (ok, failed) = run_pass(&evals, args.dry_run, false, true);
        if args.dry_run {
            println!("dry-run: no processes were trimmed");
        } else {
            println!("trim pass done: {ok} trimmed, {failed} failed");
            std::thread::sleep(Duration::from_millis(300));
            let after = snapshot();
            for ev in evaluate(&cfg, &args, &after) {
                if !ev.pids.is_empty() {
                    println!("after: {} — {} working set", ev.name, human(ev.working_set));
                }
            }
        }
        return;
    }

    // Default mode is the tray app; --console (or a bare --duration test
    // run without --tray) keeps the foreground loop below.
    let use_console = args.console || (args.duration.is_some() && !args.tray);
    if !use_console {
        let open_settings = args.settings;
        if let Err(e) = tray::run(cfg, args, config_path, interval_ms, open_settings) {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return;
    }

    // Console trim loop.
    println!(
        "firemin-rs running: every {} ms, threshold {} MB{} — Ctrl+C to stop",
        interval_ms,
        args.threshold_mb.unwrap_or(cfg.threshold_mb),
        if args.dry_run { " [dry-run]" } else { "" }
    );
    let start = Instant::now();
    let mut tick: u64 = 0;
    loop {
        tick += 1;
        let procs = snapshot();
        let evals = evaluate(&cfg, &args, &procs);
        if args.verbose {
            for ev in &evals {
                if !ev.pids.is_empty() {
                    println!(
                        "tick {tick}: {} — {} processes, {} working set",
                        ev.name,
                        ev.pids.len(),
                        human(ev.working_set)
                    );
                }
            }
        }
        run_pass(&evals, args.dry_run, false, true);
        if let Some(d) = args.duration {
            if start.elapsed() >= d {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(interval_ms));
    }
}
