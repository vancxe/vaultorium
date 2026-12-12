use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
#[cfg(not(target_os = "linux"))]
use std::process::Command;
use std::time::Duration;

#[cfg(target_os = "linux")]
use std::fs;

use serde_json::Value;

#[derive(Clone, Copy, Debug)]
pub struct Memory {
    pub rss_kib: u64,
    pub peak_kib: Option<u64>,
}

pub fn default_config_path() -> PathBuf {
    if let Some(path) = std::env::var_os("VAULTORIUM_CONFIG") {
        return PathBuf::from(path);
    }
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata)
                .join("Vaultorium")
                .join("config.toml");
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(config) = std::env::var_os("XDG_CONFIG_HOME") {
            return PathBuf::from(config).join("vaultorium").join("config.toml");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join(".config")
                .join("vaultorium")
                .join("config.toml");
        }
    }
    PathBuf::from("vaultorium.toml")
}

pub fn default_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(local).join("Vaultorium");
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(data) = std::env::var_os("XDG_DATA_HOME") {
            return PathBuf::from(data).join("vaultorium");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("vaultorium");
        }
    }
    PathBuf::from(".vaultorium")
}

pub fn find_service_pid(config: &Path) -> Option<u32> {
    let current = std::process::id();
    #[cfg(target_os = "linux")]
    {
        let entries = fs::read_dir("/proc").ok()?;
        for entry in entries.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            if pid == current {
                continue;
            }
            let comm = fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
            if comm.trim() != "vaultorium" {
                continue;
            }
            let cmdline = fs::read(entry.path().join("cmdline")).unwrap_or_default();
            let cmdline = String::from_utf8_lossy(&cmdline).replace('\0', " ");
            if cmdline.contains(&config.to_string_lossy().to_string()) {
                return Some(pid);
            }
        }
        None
    }
    #[cfg(windows)]
    {
        let config = config.to_string_lossy().replace('\'', "''");
        let script = format!(
            "$p = Get-CimInstance Win32_Process -Filter \"Name='vaultorium.exe'\" |              Where-Object {{ $_.ProcessId -ne $PID -and $_.CommandLine -and $_.CommandLine.Contains('{config}') }} |              Select-Object -First 1; if ($p) {{ $p.ProcessId }}"
        );
        let output = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
            .ok()?;
        let _ = current;
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse::<u32>()
            .ok()
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        let output = Command::new("ps")
            .args(["-axo", "pid=,comm="])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&output.stdout);
        for line in text.lines() {
            let mut fields = line.split_whitespace();
            let Some(pid) = fields.next().and_then(|value| value.parse::<u32>().ok()) else {
                continue;
            };
            let Some(name) = fields.next() else {
                continue;
            };
            if pid != current && name.ends_with("vaultorium") {
                return Some(pid);
            }
        }
        None
    }
    #[cfg(not(any(target_os = "linux", windows, unix)))]
    {
        let _ = (current, config);
        None
    }
}

pub fn read_memory(pid: u32) -> Option<Memory> {
    #[cfg(target_os = "linux")]
    {
        let text = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let mut rss = 0;
        let mut peak = None;
        for line in text.lines() {
            if let Some(value) = line.strip_prefix("VmRSS:") {
                rss = kib(value)?;
            } else if let Some(value) = line.strip_prefix("VmHWM:") {
                peak = kib(value);
            }
        }
        if rss == 0 {
            None
        } else {
            Some(Memory {
                rss_kib: rss,
                peak_kib: peak,
            })
        }
    }
    #[cfg(windows)]
    {
        windows_memory::read(pid)
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        let output = Command::new("ps")
            .args(["-o", "rss=", "-p", &pid.to_string()])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let rss = String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .ok()?;
        Some(Memory {
            rss_kib: rss,
            peak_kib: None,
        })
    }
    #[cfg(not(any(target_os = "linux", windows, unix)))]
    {
        let _ = pid;
        None
    }
}

#[cfg(target_os = "linux")]
fn kib(value: &str) -> Option<u64> {
    value.split_whitespace().next()?.parse().ok()
}

pub fn read_health(bind: &str) -> Option<Value> {
    let address: SocketAddr = bind.parse().ok()?;
    let address = if address.ip().is_unspecified() {
        match address.ip() {
            IpAddr::V4(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), address.port()),
            IpAddr::V6(_) => SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), address.port()),
        }
    } else {
        address
    };
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(500)).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_millis(1_000)))
        .ok()?;
    let host = match address {
        SocketAddr::V4(value) => format!("{}:{}", value.ip(), value.port()),
        SocketAddr::V6(value) => format!("[{}]:{}", value.ip(), value.port()),
    };
    let request = format!("GET /health HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).ok()?;
    let mut response = String::new();
    stream.read_to_string(&mut response).ok()?;
    let (head, body) = response.split_once("\r\n\r\n")?;
    // A rejected Host header or another service on the port returns JSON too;
    // only a 200 describes this process.
    if !head.starts_with("HTTP/1.1 200") && !head.starts_with("HTTP/1.0 200") {
        return None;
    }
    serde_json::from_str(body).ok()
}

#[cfg(windows)]
mod windows_memory {
    use std::ffi::c_void;
    use std::mem::size_of;

    use super::Memory;

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    #[repr(C)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    #[link(name = "psapi")]
    unsafe extern "system" {
        fn GetProcessMemoryInfo(
            process: *mut c_void,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }

    pub(super) fn read(pid: u32) -> Option<Memory> {
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return None;
            }
            let mut counters = ProcessMemoryCounters {
                cb: size_of::<ProcessMemoryCounters>() as u32,
                page_fault_count: 0,
                peak_working_set_size: 0,
                working_set_size: 0,
                quota_peak_paged_pool_usage: 0,
                quota_paged_pool_usage: 0,
                quota_peak_non_paged_pool_usage: 0,
                quota_non_paged_pool_usage: 0,
                pagefile_usage: 0,
                peak_pagefile_usage: 0,
            };
            let ok = GetProcessMemoryInfo(handle, &mut counters, counters.cb);
            CloseHandle(handle);
            if ok == 0 {
                return None;
            }
            Some(Memory {
                rss_kib: (counters.working_set_size / 1024) as u64,
                peak_kib: Some((counters.peak_working_set_size / 1024) as u64),
            })
        }
    }
}
