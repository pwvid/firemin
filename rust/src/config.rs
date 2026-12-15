//! Configuration: a small, dependency-free TOML subset.
//!
//! We write and read exactly the shape we emit (scalars, strings, one array
//! of strings, repeated `[[browser]]` tables), so no serde/toml dependency is
//! needed. A legacy importer maps the original `Firemin.ini` keys
//! (`BrowserPath`, `Boost`, `ReduceLimit`, `ExtendedProcs`) onto this shape.

use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct BrowserCfg {
    pub name: String,
    pub exe: String,
    pub enabled: bool,
    pub threshold_mb: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// Tick interval for the trim loop, in milliseconds. The AutoIt original
    /// called this "Boost" and defaulted to 500 ms.
    pub interval_ms: u64,
    /// Only trim a browser profile whose summed working set exceeds this.
    /// The original default (5-10 MB) is meaningless for modern browsers,
    /// hence 256 MB here.
    pub threshold_mb: u64,
    pub browsers: Vec<BrowserCfg>,
    pub extended_processes: Vec<String>,
    /// Automatically check GitHub Releases for a newer version at startup.
    pub check_updates: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            interval_ms: 1000,
            threshold_mb: 256,
            browsers: Vec::new(),
            extended_processes: vec!["plugin-container.exe".to_string()],
            check_updates: true,
        }
    }
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Read a `"..."` TOML basic string (handling `\\` and `\"` escapes).
fn unquote(v: &str) -> String {
    let v = v.trim();
    let inner = v
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(v);
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some(n) => out.push(n),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn parse_string_array(v: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_str = false;
    let mut escaped = false;
    for c in v.chars() {
        if in_str {
            if escaped {
                current.push(c);
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                out.push(std::mem::take(&mut current));
                in_str = false;
            } else {
                current.push(c);
            }
        } else if c == '"' {
            in_str = true;
        }
    }
    out
}

#[derive(PartialEq)]
enum Mode {
    Global,
    Browser(usize),
    Extended,
    Other,
}

impl Config {
    pub fn parse(text: &str) -> Config {
        let mut cfg = Config::default();
        cfg.browsers.clear();
        let mut mode = Mode::Global;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line == "[[browser]]" {
                cfg.browsers.push(BrowserCfg {
                    name: String::new(),
                    exe: String::new(),
                    enabled: true,
                    threshold_mb: None,
                });
                mode = Mode::Browser(cfg.browsers.len() - 1);
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                let section = line.trim_matches(|c| c == '[' || c == ']').trim();
                mode = match section {
                    "extended" | "extended_processes" => Mode::Extended,
                    _ => Mode::Other,
                };
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            match mode {
                Mode::Global => match key {
                    "interval_ms" => {
                        if let Ok(n) = value.parse() {
                            cfg.interval_ms = n;
                        }
                    }
                    "threshold_mb" => {
                        if let Ok(n) = value.parse() {
                            cfg.threshold_mb = n;
                        }
                    }
                    "check_updates" => {
                        cfg.check_updates = value == "true" || value == "1";
                    }
                    _ => {}
                },
                Mode::Browser(i) => {
                    let b = &mut cfg.browsers[i];
                    match key {
                        "name" => b.name = unquote(value),
                        "exe" | "path" => b.exe = unquote(value),
                        "enabled" => b.enabled = value == "true" || value == "1",
                        "threshold_mb" => b.threshold_mb = value.parse().ok(),
                        _ => {}
                    }
                }
                Mode::Extended => {
                    if key == "processes" {
                        cfg.extended_processes = parse_string_array(value);
                    }
                }
                Mode::Other => {}
            }
        }
        cfg
    }

    pub fn to_toml(&self) -> String {
        let mut s = String::new();
        s.push_str("# Firemin (Rust rewrite) configuration.\n");
        s.push_str(&format!("interval_ms = {}\n", self.interval_ms));
        s.push_str(&format!("threshold_mb = {}\n", self.threshold_mb));
        s.push_str(&format!("check_updates = {}\n\n", self.check_updates));
        for b in &self.browsers {
            s.push_str("[[browser]]\n");
            s.push_str(&format!("name = \"{}\"\n", escape(&b.name)));
            s.push_str(&format!("exe = \"{}\"\n", escape(&b.exe)));
            s.push_str(&format!("enabled = {}\n", b.enabled));
            if let Some(t) = b.threshold_mb {
                s.push_str(&format!("threshold_mb = {t}\n"));
            }
            s.push('\n');
        }
        s.push_str("[extended]\n");
        let arr: Vec<String> = self
            .extended_processes
            .iter()
            .map(|p| format!("\"{}\"", escape(p)))
            .collect();
        s.push_str(&format!("processes = [{}]\n", arr.join(", ")));
        s
    }

    /// Map the original AutoIt `Firemin.ini` onto this config, in place.
    pub fn import_legacy_ini(&mut self, text: &str) {
        let mut section = String::new();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                section = line.trim_matches(|c| c == '[' || c == ']').trim().to_lowercase();
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim().to_lowercase(), value.trim());
            if section != "firemin" {
                continue;
            }
            match key.as_str() {
                "browserpath" if !value.is_empty() => {
                    let name = Path::new(value)
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "Browser".to_string());
                    self.browsers = vec![BrowserCfg {
                        name,
                        exe: value.to_string(),
                        enabled: true,
                        threshold_mb: None,
                    }];
                }
                "boost" => {
                    if let Ok(n) = value.parse::<u64>() {
                        if n > 0 {
                            self.interval_ms = n;
                        }
                    }
                }
                "reducelimit" => {
                    if let Ok(n) = value.parse::<u64>() {
                        if n > 0 {
                            self.threshold_mb = n;
                        }
                    }
                }
                "extendedprocs" => {
                    self.extended_processes = value
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_roundtrip() {
        let cfg = Config {
            interval_ms: 500,
            threshold_mb: 128,
            browsers: vec![BrowserCfg {
                name: "Firefox".to_string(),
                exe: r"C:\Program Files\Mozilla Firefox\firefox.exe".to_string(),
                enabled: true,
                threshold_mb: Some(64),
            }],
            extended_processes: vec![
                "plugin-container.exe".to_string(),
                "helper.exe".to_string(),
            ],
            check_updates: false,
        };
        let parsed = Config::parse(&cfg.to_toml());
        assert_eq!(parsed, cfg);
    }

    #[test]
    fn legacy_ini_import() {
        let ini = "[Firemin]\r\nBrowserPath=C:\\Program Files\\Firefox Developer Edition\\firefox.exe\r\nBoost=750\r\nReduceLimit=42\r\nExtendedProcs=plugin-container.exe, thunderbird.exe\r\n";
        let mut cfg = Config::default();
        cfg.import_legacy_ini(ini);
        assert_eq!(cfg.interval_ms, 750);
        assert_eq!(cfg.threshold_mb, 42);
        assert_eq!(cfg.browsers.len(), 1);
        assert_eq!(cfg.browsers[0].name, "firefox");
        assert_eq!(
            cfg.extended_processes,
            vec!["plugin-container.exe".to_string(), "thunderbird.exe".to_string()]
        );
    }
}
