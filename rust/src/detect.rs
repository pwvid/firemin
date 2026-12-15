//! Browser detection and process grouping.
//!
//! The original AutoIt version only looked at a single process name and a
//! single `ProcessGetStats` call, which badly undercounts modern
//! multi-process browsers. Here a *profile* is an executable path, and its
//! process set is: every process running from that exact image, plus
//! eligible children (same install directory, or listed as extended
//! processes) — e.g. Firefox's `plugin-container.exe`.

use crate::processes::ProcInfo;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct DetectedBrowser {
    pub name: String,
    pub exe: PathBuf,
    pub running: bool,
}

struct Known {
    name: &'static str,
    exe: &'static str,
    /// Candidate locations relative to a root (Program Files, PF(x86), LocalAppData).
    rel_paths: &'static [&'static str],
}

const KNOWN: &[Known] = &[
    Known {
        name: "Firefox",
        exe: "firefox.exe",
        rel_paths: &[
            r"Mozilla Firefox\firefox.exe",
            r"Firefox Developer Edition\firefox.exe",
            r"Nightly\firefox.exe",
        ],
    },
    Known {
        name: "Chrome",
        exe: "chrome.exe",
        rel_paths: &[r"Google\Chrome\Application\chrome.exe"],
    },
    Known {
        name: "Chromium",
        exe: "chrome.exe",
        rel_paths: &[r"Chromium\Application\chrome.exe"],
    },
    Known {
        name: "Edge",
        exe: "msedge.exe",
        rel_paths: &[r"Microsoft\Edge\Application\msedge.exe"],
    },
    Known {
        name: "Brave",
        exe: "brave.exe",
        rel_paths: &[r"BraveSoftware\Brave-Browser\Application\brave.exe"],
    },
    Known {
        name: "Opera",
        exe: "opera.exe",
        rel_paths: &[r"Opera\opera.exe", r"Opera Stable\opera.exe"],
    },
    Known {
        name: "Vivaldi",
        exe: "vivaldi.exe",
        rel_paths: &[r"Vivaldi\Application\vivaldi.exe"],
    },
    Known {
        name: "Waterfox",
        exe: "waterfox.exe",
        rel_paths: &[r"Waterfox\waterfox.exe"],
    },
    Known {
        name: "LibreWolf",
        exe: "librewolf.exe",
        rel_paths: &[r"LibreWolf\librewolf.exe"],
    },
    Known {
        name: "Zen",
        exe: "zen.exe",
        rel_paths: &[r"Zen Browser\zen.exe"],
    },
];

/// Children that are often spawned by browsers but must never be trimmed.
const EXCLUDED_CHILDREN: &[&str] = &[
    "crashpad_handler.exe",
    "crashpad_handler64.exe",
    "googleupdate.exe",
    "msedgeupdate.exe",
];

/// Lowercase, forward-slash-free, `\\?\` prefix stripped comparison form.
pub fn normalize_path(p: &str) -> String {
    let mut s = p.replace('/', "\\").to_lowercase();
    if let Some(rest) = s.strip_prefix("\\\\?\\unc\\") {
        s = format!("\\\\{rest}");
    } else if let Some(rest) = s.strip_prefix("\\\\?\\") {
        s = rest.to_string();
    }
    s
}

fn dir_of(normalized: &str) -> &str {
    match normalized.rfind('\\') {
        Some(i) => &normalized[..i],
        None => "",
    }
}

fn base_of(normalized: &str) -> &str {
    match normalized.rfind('\\') {
        Some(i) => &normalized[i + 1..],
        None => normalized,
    }
}

/// Probe the usual install locations for known browsers.
pub fn known_installed() -> Vec<DetectedBrowser> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(v) = std::env::var_os(var) {
            roots.push(PathBuf::from(v));
        }
    }
    let mut out: Vec<DetectedBrowser> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for known in KNOWN {
        for root in &roots {
            for rel in known.rel_paths {
                let candidate = root.join(rel);
                if candidate.is_file() {
                    let key = normalize_path(&candidate.to_string_lossy());
                    if seen.insert(key) {
                        out.push(DetectedBrowser {
                            name: known.name.to_string(),
                            exe: candidate,
                            running: false,
                        });
                    }
                }
            }
        }
    }
    out
}

/// Browsers recognisable from currently running processes, even when their
/// install location is unusual (per-user, portable, MSIX, ...).
pub fn from_running(procs: &[ProcInfo]) -> Vec<DetectedBrowser> {
    let mut name_by_exe: HashMap<&str, &str> = HashMap::new();
    for known in KNOWN {
        name_by_exe.entry(known.exe).or_insert(known.name);
    }
    let mut by_path: BTreeMap<String, DetectedBrowser> = BTreeMap::new();
    for p in procs {
        let Some(image) = &p.image_path else { continue };
        let norm = normalize_path(image);
        let exe_lc = base_of(&norm).to_string();
        let Some(name) = name_by_exe.get(exe_lc.as_str()) else {
            continue;
        };
        by_path
            .entry(norm)
            .or_insert_with(|| DetectedBrowser {
                name: name.to_string(),
                exe: PathBuf::from(image),
                running: true,
            })
            .running = true;
    }
    by_path.into_values().collect()
}

/// Installed ∪ running, de-duplicated by executable path.
pub fn resolve_all(procs: &[ProcInfo]) -> Vec<DetectedBrowser> {
    let mut by_path: BTreeMap<String, DetectedBrowser> = BTreeMap::new();
    for b in known_installed().into_iter().chain(from_running(procs)) {
        let key = normalize_path(&b.exe.to_string_lossy());
        let entry = by_path.entry(key).or_insert_with(|| DetectedBrowser {
            name: b.name.clone(),
            exe: b.exe.clone(),
            running: b.running,
        });
        entry.running = entry.running || b.running;
    }
    let mut v: Vec<DetectedBrowser> = by_path.into_values().collect();
    v.sort_by(|a, b| a.name.cmp(&b.name).then(a.exe.cmp(&b.exe)));
    v
}

/// All processes belonging to the browser at `target`:
///
/// * processes whose image path is exactly the target executable, plus
/// * their descendants that live in the same directory **or** are listed in
///   `extended` (exe names, case-insensitive) — minus excluded helpers.
///
/// If no image path matches at all (e.g. the configured path went stale),
/// falls back to matching by executable name.
pub fn group_processes<'a>(
    procs: &'a [ProcInfo],
    target: &Path,
    extended: &[String],
) -> Vec<&'a ProcInfo> {
    let target_norm = normalize_path(&target.to_string_lossy());
    let target_dir = dir_of(&target_norm).to_string();
    let target_base = base_of(&target_norm).to_string();
    let extended_lc: HashSet<String> = extended.iter().map(|s| s.to_lowercase()).collect();
    let excluded: HashSet<String> = EXCLUDED_CHILDREN.iter().map(|s| s.to_string()).collect();

    let mut members: HashSet<u32> = HashSet::new();
    for p in procs {
        if let Some(image) = &p.image_path {
            if normalize_path(image) == target_norm {
                members.insert(p.pid);
            }
        }
    }
    if members.is_empty() {
        for p in procs {
            if p.exe_name.to_lowercase() == target_base {
                members.insert(p.pid);
            }
        }
    }

    // Expand through eligible children until fixpoint (handles grandchildren,
    // e.g. browser -> plugin-container -> content helpers).
    loop {
        let mut added = false;
        for p in procs {
            if members.contains(&p.pid) || !members.contains(&p.parent_pid) {
                continue;
            }
            let exe_lc = p.exe_name.to_lowercase();
            if excluded.contains(&exe_lc) {
                continue;
            }
            let same_dir = match &p.image_path {
                Some(image) => dir_of(&normalize_path(image)) == target_dir,
                None => false,
            };
            if same_dir || extended_lc.contains(&exe_lc) {
                members.insert(p.pid);
                added = true;
            }
        }
        if !added {
            break;
        }
    }

    procs.iter().filter(|p| members.contains(&p.pid)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, parent: u32, exe: &str, path: Option<&str>) -> ProcInfo {
        ProcInfo {
            pid,
            parent_pid: parent,
            exe_name: exe.to_string(),
            image_path: path.map(|s| s.to_string()),
            working_set: 1024,
            private_bytes: 512,
            accessible: true,
        }
    }

    #[test]
    fn groups_direct_children_and_extended() {
        let ff = r"C:\Program Files\Mozilla Firefox\firefox.exe";
        let procs = vec![
            proc(10, 1, "firefox.exe", Some(ff)),
            proc(11, 1, "firefox.exe", Some(ff)), // multi-process main exe
            proc(12, 10, "plugin-container.exe", Some(r"C:\Program Files\Mozilla Firefox\plugin-container.exe")),
            proc(13, 12, "helper.exe", Some(r"C:\Program Files\Mozilla Firefox\helper.exe")), // grandchild, same dir
            proc(14, 10, "crashpad_handler.exe", Some(r"C:\Program Files\Mozilla Firefox\crashpad_handler.exe")),
            proc(15, 10, "other.exe", Some(r"C:\Elsewhere\other.exe")),
            proc(16, 15, "plugin-container.exe", Some(r"C:\Elsewhere\plugin-container.exe")), // ext. name but parent not a member
            proc(20, 1, "chrome.exe", Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe")),
        ];
        let got = group_processes(
            &procs,
            Path::new(ff),
            &["plugin-container.exe".to_string()],
        );
        let pids: Vec<u32> = got.iter().map(|p| p.pid).collect();
        assert_eq!(pids, vec![10, 11, 12, 13]);
    }

    #[test]
    fn normalize_handles_prefix_case_and_slashes() {
        assert_eq!(
            normalize_path(r"\\?\C:\Program Files\Mozilla Firefox\firefox.exe"),
            r"c:\program files\mozilla firefox\firefox.exe"
        );
        assert_eq!(normalize_path("C:/Program Files/firefox.exe"), r"c:\program files\firefox.exe");
    }

    #[test]
    fn falls_back_to_exe_name_when_path_stale() {
        let procs = vec![proc(7, 1, "firefox.exe", Some(r"D:\Portable\firefox.exe"))];
        let got = group_processes(&procs, Path::new(r"C:\Old\firefox.exe"), &[]);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].pid, 7);
    }
}
