use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceVerdict {
    pub verified: bool,
    pub suspicious_path: bool,
    pub path_flag_reason: Option<String>,
    pub authority: String,
    pub reason: String,
}

/// Checks whether `exe_path` resides in a high-risk user-writable staging directory
/// (`AppData\Local\Temp`, `Downloads`, `/tmp`, `/dev/shm`, `/var/tmp`).
pub fn is_suspicious_execution_path(exe_path: &Path) -> Option<String> {
    let normalized = exe_path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();

    let risk_markers = [
        ("/appdata/local/temp/", "executed from AppData\\Local\\Temp"),
        ("/downloads/", "executed directly from Downloads directory"),
        ("/tmp/", "executed from /tmp"),
        ("/dev/shm/", "executed from /dev/shm"),
        ("/var/tmp/", "executed from /var/tmp"),
    ];

    for (marker, reason) in risk_markers {
        if normalized.contains(marker) || normalized.starts_with(marker.trim_start_matches('/')) {
            return Some(reason.to_string());
        }
    }
    None
}

/// Evaluates Tier 1 deterministic provenance for an executable on the current OS.
pub fn verify_process_provenance(exe_path: &Path) -> ProvenanceVerdict {
    let path_flag_reason = is_suspicious_execution_path(exe_path);
    let suspicious_path = path_flag_reason.is_some();

    #[cfg(target_os = "windows")]
    {
        let mut verdict = verify_windows_authenticode(exe_path);
        verdict.suspicious_path = suspicious_path;
        verdict.path_flag_reason = path_flag_reason;
        verdict
    }

    #[cfg(target_os = "linux")]
    {
        let mut verdict = verify_arch_pacman_ownership(exe_path);
        verdict.suspicious_path = suspicious_path;
        verdict.path_flag_reason = path_flag_reason;
        verdict
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        ProvenanceVerdict {
            verified: false,
            suspicious_path,
            path_flag_reason,
            authority: "unsupported-os".to_string(),
            reason: "no native provenance verifier for target OS".to_string(),
        }
    }
}

/// Parses `pacman -Qo <path>` stdout (`"<path> is owned by <pkg> <ver>"`).
pub fn parse_pacman_qo_output(stdout: &str) -> Option<String> {
    let trimmed = stdout.trim();
    if let Some((_, owner)) = trimmed.split_once(" is owned by ") {
        let pkg = owner.trim();
        if !pkg.is_empty() {
            return Some(pkg.to_string());
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn verify_arch_pacman_ownership(exe_path: &Path) -> ProvenanceVerdict {
    let candidate = std::fs::canonicalize(exe_path).unwrap_or_else(|_| exe_path.to_path_buf());
    let path_str = candidate.to_string_lossy().to_string();

    match std::process::Command::new("pacman")
        .args(["-Qo", &path_str])
        .output()
    {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let pkg = parse_pacman_qo_output(&stdout)
                .unwrap_or_else(|| stdout.trim().to_string());
            ProvenanceVerdict {
                verified: true,
                suspicious_path: false,
                path_flag_reason: None,
                authority: "pacman".to_string(),
                reason: format!("owned by {pkg}"),
            }
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            ProvenanceVerdict {
                verified: false,
                suspicious_path: false,
                path_flag_reason: None,
                authority: "pacman".to_string(),
                reason: if stderr.is_empty() {
                    "unowned by any pacman package".to_string()
                } else {
                    format!("unowned: {stderr}")
                },
            }
        }
        Err(err) => ProvenanceVerdict {
            verified: false,
            suspicious_path: false,
            path_flag_reason: None,
            authority: "pacman".to_string(),
            reason: format!("pacman invocation unavailable: {err}"),
        },
    }
}

#[cfg(target_os = "windows")]
fn verify_windows_authenticode(exe_path: &Path) -> ProvenanceVerdict {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{HANDLE, HWND};
    use windows::Win32::Security::WinTrust::{
        WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
        WINTRUST_DATA_PROVIDER_FLAGS, WINTRUST_DATA_UICONTEXT, WINTRUST_FILE_INFO, WTD_CHOICE_FILE,
        WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    };

    let wide_path: Vec<u16> = OsStr::new(exe_path.as_os_str())
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide_path.as_ptr()),
        hFile: HANDLE(ptr::null_mut()),
        pgKnownSubject: ptr::null_mut(),
    };

    let mut wintrust_data = WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        pPolicyCallbackData: ptr::null_mut(),
        pSIPClientData: ptr::null_mut(),
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 {
            pFile: &mut file_info,
        },
        dwStateAction: WTD_STATEACTION_VERIFY,
        hWVTStateData: HANDLE(ptr::null_mut()),
        pwszURLReference: PWSTR(ptr::null_mut()),
        dwProvFlags: WINTRUST_DATA_PROVIDER_FLAGS(0),
        dwUIContext: WINTRUST_DATA_UICONTEXT(0),
        pSignatureSettings: ptr::null_mut(),
    };

    let mut action_id = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let status = unsafe {
        WinVerifyTrust(
            HWND(ptr::null_mut()),
            &mut action_id,
            (&mut wintrust_data as *mut WINTRUST_DATA).cast(),
        )
    };

    // Always close the WinTrust state handle to prevent handle leaks.
    wintrust_data.dwStateAction = WTD_STATEACTION_CLOSE;
    unsafe {
        let _ = WinVerifyTrust(
            HWND(ptr::null_mut()),
            &mut action_id,
            (&mut wintrust_data as *mut WINTRUST_DATA).cast(),
        );
    }

    match status {
        0 => ProvenanceVerdict {
            verified: true,
            suspicious_path: false,
            path_flag_reason: None,
            authority: "WinVerifyTrust".to_string(),
            reason: "valid Authenticode signature".to_string(),
        },
        code => ProvenanceVerdict {
            verified: false,
            suspicious_path: false,
            path_flag_reason: None,
            authority: "WinVerifyTrust".to_string(),
            reason: format!("untrusted or unsigned (status=0x{:08X})", code as u32),
        },
    }
}
