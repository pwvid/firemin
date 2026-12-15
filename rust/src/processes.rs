//! Thin Windows FFI layer: process snapshot, memory metrics, and trimming.
//!
//! Everything else in the crate works on the plain [`ProcInfo`] structs
//! collected here, which keeps the grouping/detection logic unit-testable
//! without touching live processes.

use std::io;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::ProcessStatus::{
    EmptyWorkingSet, GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_VM_READ,
};

/// One process as seen in a single snapshot.
#[derive(Debug, Clone, Default)]
pub struct ProcInfo {
    pub pid: u32,
    pub parent_pid: u32,
    pub exe_name: String,
    /// Full image path, if we had permission to query it.
    pub image_path: Option<String>,
    /// Working set size in bytes (0 when metrics were inaccessible).
    pub working_set: u64,
    /// Private bytes in bytes (0 when metrics were inaccessible).
    pub private_bytes: u64,
    /// Whether we could open the process at all.
    pub accessible: bool,
}

const INVALID_HANDLE: HANDLE = -1_isize as HANDLE;

/// Enumerate all processes (Toolhelp snapshot) and enrich each with its
/// image path and memory counters.
pub fn snapshot() -> Vec<ProcInfo> {
    let mut raw: Vec<ProcInfo> = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE || snap.is_null() {
            return raw;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                raw.push(ProcInfo {
                    pid: entry.th32ProcessID,
                    parent_pid: entry.th32ParentProcessID,
                    exe_name: String::from_utf16_lossy(&entry.szExeFile[..len]),
                    ..Default::default()
                });
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    raw.into_iter().map(enrich).collect()
}

fn enrich(mut p: ProcInfo) -> ProcInfo {
    let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_QUERY_INFORMATION | PROCESS_VM_READ;
    let h = unsafe { OpenProcess(access, 0, p.pid) };
    if h.is_null() {
        return p;
    }
    p.accessible = true;
    unsafe {
        // Image path.
        let mut buf = [0u16; 1024];
        let mut len: u32 = buf.len() as u32;
        if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) != 0 && len > 0 {
            p.image_path = Some(String::from_utf16_lossy(&buf[..len as usize]));
        }
        // Memory counters. The EX variant adds PrivateUsage; passing its
        // larger cb is the documented way to have it filled in.
        let mut counters: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        if GetProcessMemoryInfo(
            h,
            &mut counters as *mut PROCESS_MEMORY_COUNTERS_EX
                as *mut windows_sys::Win32::System::ProcessStatus::PROCESS_MEMORY_COUNTERS,
            counters.cb,
        ) != 0
        {
            p.working_set = counters.WorkingSetSize as u64;
            p.private_bytes = counters.PrivateUsage as u64;
        }
        CloseHandle(h);
    }
    p
}

/// Force the process to release its unused pages back to the system,
/// exactly like the original AutoIt `_WinAPI_EmptyWorkingSet` call.
pub fn trim_pid(pid: u32) -> Result<(), String> {
    let h = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        return Err(format!(
            "OpenProcess(pid {pid}): {}",
            io::Error::last_os_error()
        ));
    }
    let ok = unsafe { EmptyWorkingSet(h) };
    let err = if ok == 0 {
        Some(format!(
            "EmptyWorkingSet(pid {pid}): {}",
            io::Error::last_os_error()
        ))
    } else {
        None
    };
    unsafe { CloseHandle(h) };
    match err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}
