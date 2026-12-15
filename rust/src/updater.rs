//! Update checking against GitHub Releases, via WinHTTP (no HTTP-stack
//! dependency, so the binary stays small and the GNU toolchain builds it).
//!
//! Flow: query `repos/pwvid/firemin/releases/latest`, compare the tag with
//! our own version, and — only after the user agrees (answering "Yes" to the
//! update prompt, or clicking "Install update" in the tray menu) — download
//! the `_Setup.exe` asset to a temp file. Installing is launched by the
//! caller; nothing is executed silently here.

use std::io::{self, Write};
use std::path::Path;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const LATEST_RELEASE_API: &str = "https://api.github.com/repos/pwvid/firemin/releases/latest";

#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub tag: String,
    pub name: String,
    pub page_url: String,
    pub installer_url: Option<String>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_err(ctx: &str) -> String {
    format!("{ctx}: {}", io::Error::last_os_error())
}

/// `"v0.2.1"` / `"0.2.1-beta"` -> `(0, 2, 1)`.
pub fn parse_version_tuple(s: &str) -> (u64, u64, u64) {
    let s = s.trim().trim_start_matches('v').trim_start_matches('V');
    let mut parts = [0u64; 3];
    for (i, part) in s.split('.').take(3).enumerate() {
        let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
        parts[i] = digits.parse().unwrap_or(0);
    }
    (parts[0], parts[1], parts[2])
}

/// True when `latest` (a release tag like `v0.3.0`) is newer than `current`.
pub fn is_newer(current: &str, latest: &str) -> bool {
    parse_version_tuple(latest) > parse_version_tuple(current)
}

/// Read the string value that follows `"key":` in a JSON object (the small,
/// forgiving extraction our own config parser also uses — fine for the fixed
/// shape of the GitHub Releases API).
fn json_string_after(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let at = json.find(&needle)?;
    let rest = &json[at + needle.len()..];
    let colon = rest.find(':')?;
    let rest = rest[colon + 1..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// First `browser_download_url` whose target looks like our installer.
fn json_installer_url(json: &str) -> Option<String> {
    let mut first_exe: Option<String> = None;
    for chunk in json.split("\"browser_download_url\"") {
        let Some(rest) = chunk.trim_start().strip_prefix(':') else {
            continue;
        };
        let Some(rest) = rest.trim_start().strip_prefix('"') else {
            continue;
        };
        let Some(end) = rest.find('"') else {
            continue;
        };
        let url = &rest[..end];
        if url.ends_with("_Setup.exe") {
            return Some(url.to_string());
        }
        if first_exe.is_none() && url.ends_with(".exe") {
            first_exe = Some(url.to_string());
        }
    }
    first_exe
}

pub fn parse_latest_release(json: &str) -> Result<UpdateInfo, String> {
    let tag = json_string_after(json, "tag_name")
        .ok_or_else(|| "no tag_name in GitHub response".to_string())?;
    let page_url = json_string_after(json, "html_url")
        .ok_or_else(|| "no html_url in GitHub response".to_string())?;
    // The release title sits before the assets array in GitHub's payload;
    // searching only that head avoids picking up an asset's own "name".
    let head = json.split("\"assets\"").next().unwrap_or(json);
    let name = json_string_after(head, "name").unwrap_or_else(|| tag.clone());
    Ok(UpdateInfo {
        tag,
        name,
        page_url,
        installer_url: json_installer_url(json),
    })
}

/// Minimal HTTPS GET over WinHTTP. `on_chunk(bytes_so_far, total_or_0)`
/// reports download progress. Returns the HTTP status code.
fn http_get(
    url: &str,
    extra_headers: Option<&str>,
    on_chunk: &mut dyn FnMut(&[u8], u64, u64) -> Result<(), String>,
) -> Result<u16, String> {
    use windows_sys::Win32::Networking::WinHttp::*;
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| format!("only https URLs are supported: {url}"))?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let agent = wide(&format!("Firemin/{CURRENT_VERSION}"));
    let host_w = wide(host);
    let verb = wide("GET");
    let path_w = wide(path);
    let headers_w = extra_headers.map(wide);

    let mut run = |session: *mut std::ffi::c_void,
               connect: *mut std::ffi::c_void,
               request: *mut std::ffi::c_void|
     -> Result<u16, String> {
        unsafe {
            let (hptr, hlen) = match &headers_w {
                Some(h) => (h.as_ptr(), (h.len() - 1) as u32),
                None => (std::ptr::null(), 0),
            };
            if WinHttpSendRequest(request, hptr, hlen, std::ptr::null(), 0, 0, 0) == 0 {
                return Err(last_err("send request"));
            }
            if WinHttpReceiveResponse(request, std::ptr::null_mut()) == 0 {
                return Err(last_err("receive response"));
            }
            let query_number = |info: u32| -> u32 {
                let mut v: u32 = 0;
                let mut len = std::mem::size_of::<u32>() as u32;
                if WinHttpQueryHeaders(
                    request,
                    info | WINHTTP_QUERY_FLAG_NUMBER,
                    std::ptr::null(),
                    &mut v as *mut u32 as *mut std::ffi::c_void,
                    &mut len,
                    std::ptr::null_mut(),
                ) != 0
                {
                    v
                } else {
                    0
                }
            };
            let status = query_number(WINHTTP_QUERY_STATUS_CODE) as u16;
            let total = query_number(WINHTTP_QUERY_CONTENT_LENGTH) as u64;
            let mut downloaded: u64 = 0;
            loop {
                let mut avail: u32 = 0;
                if WinHttpQueryDataAvailable(request, &mut avail) == 0 {
                    return Err(last_err("query data available"));
                }
                if avail == 0 {
                    break;
                }
                let mut buf = vec![0u8; avail as usize];
                let mut read: u32 = 0;
                if WinHttpReadData(
                    request,
                    buf.as_mut_ptr() as *mut std::ffi::c_void,
                    avail,
                    &mut read,
                ) == 0
                {
                    return Err(last_err("read data"));
                }
                if read == 0 {
                    break;
                }
                downloaded += read as u64;
                on_chunk(&buf[..read as usize], downloaded, total)?;
            }
            let _ = (session, connect);
            Ok(status)
        }
    };

    unsafe {
        let session = WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        );
        if session.is_null() {
            return Err(last_err("WinHttpOpen"));
        }
        let connect = WinHttpConnect(session, host_w.as_ptr(), 443, 0);
        if connect.is_null() {
            WinHttpCloseHandle(session);
            return Err(last_err("WinHttpConnect"));
        }
        let request = WinHttpOpenRequest(
            connect,
            verb.as_ptr(),
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if request.is_null() {
            WinHttpCloseHandle(connect);
            WinHttpCloseHandle(session);
            return Err(last_err("WinHttpOpenRequest"));
        }
        let result = run(session, connect, request);
        WinHttpCloseHandle(request);
        WinHttpCloseHandle(connect);
        WinHttpCloseHandle(session);
        result
    }
}

/// Fetch the latest GitHub release info for this repository.
pub fn check_latest() -> Result<UpdateInfo, String> {
    let mut body: Vec<u8> = Vec::new();
    let status = http_get(
        LATEST_RELEASE_API,
        Some("Accept: application/vnd.github+json\r\n"),
        &mut |chunk, _, _| {
            body.extend_from_slice(chunk);
            Ok(())
        },
    )?;
    if status != 200 {
        return Err(format!("GitHub API returned HTTP {status}"));
    }
    parse_latest_release(&String::from_utf8_lossy(&body))
}

/// Download `url` to `dest`, reporting `(downloaded, total_or_0)` progress.
pub fn download_to(
    url: &str,
    dest: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), String> {
    let mut file = std::fs::File::create(dest)
        .map_err(|e| format!("cannot create {}: {e}", dest.display()))?;
    let status = http_get(url, None, &mut |chunk, downloaded, total| {
        file.write_all(chunk)
            .map_err(|e| format!("write {}: {e}", dest.display()))?;
        progress(downloaded, total);
        Ok(())
    })?;
    if status != 200 {
        let _ = std::fs::remove_file(dest);
        return Err(format!("download returned HTTP {status}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_compare() {
        assert!(is_newer("0.2.0", "v0.2.1"));
        assert!(is_newer("0.2.0", "v1.0.0"));
        assert!(!is_newer("0.2.0", "v0.2.0"));
        assert!(!is_newer("0.2.0", "v0.1.9"));
        assert!(!is_newer("1.0.0", "v0.9.9"));
        assert_eq!(parse_version_tuple("v1.2.3-beta"), (1, 2, 3));
    }

    #[test]
    fn parses_latest_release_fixture() {
        let json = r#"{
            "tag_name": "v0.3.0",
            "name": "Firemin 0.3.0 - New things",
            "html_url": "https://github.com/pwvid/firemin/releases/tag/v0.3.0",
            "assets": [
                {"name": "notes.txt",
                 "browser_download_url": "https://github.com/pwvid/firemin/releases/download/v0.3.0/notes.txt"},
                {"name": "Firemin_0.3.0_Setup.exe",
                 "browser_download_url": "https://github.com/pwvid/firemin/releases/download/v0.3.0/Firemin_0.3.0_Setup.exe"}
            ]
        }"#;
        let info = parse_latest_release(json).unwrap();
        assert_eq!(info.tag, "v0.3.0");
        assert_eq!(info.name, "Firemin 0.3.0 - New things");
        assert_eq!(
            info.page_url,
            "https://github.com/pwvid/firemin/releases/tag/v0.3.0"
        );
        assert_eq!(
            info.installer_url.as_deref(),
            Some("https://github.com/pwvid/firemin/releases/download/v0.3.0/Firemin_0.3.0_Setup.exe")
        );
    }
}
