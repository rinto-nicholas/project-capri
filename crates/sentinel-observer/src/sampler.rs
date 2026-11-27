use serde::{Deserialize, Serialize};
use sentinel_memory::now_utc_ms;

use crate::error::ObserverError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForegroundSample {
    pub process_name: String,
    pub window_title: String,
    pub window_class: String,
    pub pid: u32,
    pub idle_secs: u64,
    pub sampled_at_ms: i64,
}

pub trait WindowSampler: Send + Sync {
    fn sample(&self) -> Result<ForegroundSample, ObserverError>;
}

/// Cross-platform active window & idle sampler.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsWindowSampler;

impl WindowSampler for OsWindowSampler {
    fn sample(&self) -> Result<ForegroundSample, ObserverError> {
        #[cfg(target_os = "windows")]
        {
            sample_windows_foreground()
        }
        #[cfg(target_os = "linux")]
        {
            sample_linux_hyprland()
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            Ok(ForegroundSample {
                process_name: "unknown".to_string(),
                window_title: String::new(),
                window_class: std::env::consts::OS.to_string(),
                pid: 0,
                idle_secs: 0,
                sampled_at_ms: now_utc_ms(),
            })
        }
    }
}

/// Parses JSON output from `hyprctl activewindow -j`.
/// Kept platform-independent so Hyprland JSON parsing can be unit-tested on any OS.
pub fn parse_hyprctl_activewindow_json(json_str: &str) -> Result<ForegroundSample, ObserverError> {
    let trimmed = json_str.trim();
    if trimmed.is_empty() || trimmed == "{}" {
        return Ok(ForegroundSample {
            process_name: "desktop".to_string(),
            window_title: String::new(),
            window_class: "hyprland-empty".to_string(),
            pid: 0,
            idle_secs: 0,
            sampled_at_ms: now_utc_ms(),
        });
    }

    let val: serde_json::Value = serde_json::from_str(trimmed)?;
    let class = val
        .get("class")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let title = val
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let pid = val.get("pid").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    let process_name = if class.is_empty() {
        "unknown".to_string()
    } else {
        class.clone()
    };

    Ok(ForegroundSample {
        process_name,
        window_title: title,
        window_class: class,
        pid,
        idle_secs: 0,
        sampled_at_ms: now_utc_ms(),
    })
}

#[cfg(target_os = "linux")]
fn sample_linux_hyprland() -> Result<ForegroundSample, ObserverError> {
    let output = std::process::Command::new("hyprctl")
        .args(["activewindow", "-j"])
        .output();

    match output {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let mut sample = parse_hyprctl_activewindow_json(&stdout)?;
            if sample.pid > 0 {
                if let Ok(comm) = std::fs::read_to_string(format!("/proc/{}/comm", sample.pid)) {
                    let proc_name = comm.trim();
                    if !proc_name.is_empty() {
                        sample.process_name = proc_name.to_string();
                    }
                }
            }
            Ok(sample)
        }
        _ => {
            // Graceful fallback when not running under Hyprland (e.g., TTY / headless CI).
            Ok(ForegroundSample {
                process_name: "tty-or-non-hyprland".to_string(),
                window_title: String::new(),
                window_class: "linux-fallback".to_string(),
                pid: 0,
                idle_secs: 0,
                sampled_at_ms: now_utc_ms(),
            })
        }
    }
}

#[cfg(target_os = "windows")]
fn sample_windows_foreground() -> Result<ForegroundSample, ObserverError> {
    use std::path::Path;
    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
    };

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    unsafe {
        let mut lii = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        let idle_secs = if GetLastInputInfo(&mut lii).as_bool() {
            let now_ticks = GetTickCount();
            (now_ticks.wrapping_sub(lii.dwTime) as u64) / 1000
        } else {
            0
        };

        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return Ok(ForegroundSample {
                process_name: "idle-desktop".to_string(),
                window_title: String::new(),
                window_class: "no-foreground-window".to_string(),
                pid: 0,
                idle_secs,
                sampled_at_ms: now_utc_ms(),
            });
        }

        let mut pid: u32 = 0;
        let _tid = GetWindowThreadProcessId(hwnd, Some(&mut pid));

        let mut title_buf = vec![0u16; 512];
        let title_len = GetWindowTextW(hwnd, &mut title_buf);
        let window_title = if title_len > 0 {
            String::from_utf16_lossy(&title_buf[..title_len as usize])
        } else {
            String::new()
        };

        let mut class_buf = vec![0u16; 256];
        let class_len = GetClassNameW(hwnd, &mut class_buf);
        let window_class = if class_len > 0 {
            String::from_utf16_lossy(&class_buf[..class_len as usize])
        } else {
            "unknown-class".to_string()
        };

        let mut process_name = "unknown".to_string();
        if pid > 0 {
            if let Ok(proc_handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                let _guard = HandleGuard(proc_handle);
                let mut path_buf = vec![0u16; 1024];
                let mut len = path_buf.len() as u32;
                if QueryFullProcessImageNameW(
                    proc_handle,
                    PROCESS_NAME_FORMAT(0),
                    PWSTR(path_buf.as_mut_ptr()),
                    &mut len,
                )
                .is_ok()
                {
                    let full_path = String::from_utf16_lossy(&path_buf[..len as usize]);
                    if let Some(name) = Path::new(&full_path).file_name().and_then(|s| s.to_str()) {
                        process_name = name.to_string();
                    }
                }
            }
        }

        Ok(ForegroundSample {
            process_name,
            window_title,
            window_class,
            pid,
            idle_secs,
            sampled_at_ms: now_utc_ms(),
        })
    }
}
