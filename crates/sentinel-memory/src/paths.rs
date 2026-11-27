use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::error::MemoryError;

/// Canonical OS source tags recorded in `episodic_memory.os_source` and `VaultSnapshot.source_os`.
pub fn current_os_tag() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        std::env::consts::OS
    }
}

/// Resolves the host OS-native SQLite database path:
/// - Windows 11: `%LOCALAPPDATA%\SentinelAI\memory.db`
/// - Arch Linux: `~/.local/share/sentinel_ai/memory.db` (or `$XDG_DATA_HOME/sentinel_ai/memory.db`)
pub fn resolve_host_db_path() -> Result<PathBuf, MemoryError> {
    #[cfg(target_os = "windows")]
    {
        let local_app_data = std::env::var_os("LOCALAPPDATA");
        let user_profile = std::env::var_os("USERPROFILE");
        resolve_windows_db_path(local_app_data.as_deref(), user_profile.as_deref())
    }

    #[cfg(not(target_os = "windows"))]
    {
        let xdg_data_home = std::env::var_os("XDG_DATA_HOME");
        let home = std::env::var_os("HOME");
        resolve_linux_db_path(xdg_data_home.as_deref(), home.as_deref())
    }
}

/// Pure resolver for Windows host store path (`%LOCALAPPDATA%\SentinelAI\memory.db`).
pub fn resolve_windows_db_path(
    local_app_data: Option<&OsStr>,
    user_profile: Option<&OsStr>,
) -> Result<PathBuf, MemoryError> {
    let base = match local_app_data {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => match user_profile {
            Some(home) if !home.is_empty() => PathBuf::from(home).join("AppData").join("Local"),
            _ => {
                return Err(MemoryError::PathResolution(
                    "neither LOCALAPPDATA nor USERPROFILE is set".to_string(),
                ));
            }
        },
    };

    Ok(base.join("SentinelAI").join("memory.db"))
}

/// Pure resolver for Arch Linux / XDG host store path (`~/.local/share/sentinel_ai/memory.db`).
pub fn resolve_linux_db_path(
    xdg_data_home: Option<&OsStr>,
    home: Option<&OsStr>,
) -> Result<PathBuf, MemoryError> {
    let base = match xdg_data_home {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => match home {
            Some(h) if !h.is_empty() => PathBuf::from(h).join(".local").join("share"),
            _ => {
                return Err(MemoryError::PathResolution(
                    "neither XDG_DATA_HOME nor HOME is set".to_string(),
                ));
            }
        },
    };

    Ok(base.join("sentinel_ai").join("memory.db"))
}

/// Resolves `./usb_vault/vault_sync.bin.zst` relative to the directory containing the running executable.
pub fn resolve_usb_vault_path() -> Result<PathBuf, MemoryError> {
    let exe_dir = executable_dir()?;
    Ok(usb_vault_path_from_base(&exe_dir))
}

/// Resolves `<base_dir>/usb_vault/vault_sync.bin.zst`.
pub fn usb_vault_path_from_base(base_dir: &Path) -> PathBuf {
    base_dir.join("usb_vault").join("vault_sync.bin.zst")
}

/// Resolves `<exe_dir>/models/<filename>` for portable GGUF weights on the exFAT USB drive.
pub fn resolve_portable_model_path(model_filename: &str) -> Result<PathBuf, MemoryError> {
    let exe_dir = executable_dir()?;
    Ok(exe_dir.join("models").join(model_filename))
}

fn executable_dir() -> Result<PathBuf, MemoryError> {
    let exe = std::env::current_exe()
        .map_err(|e| MemoryError::PathResolution(format!("current_exe failed: {e}")))?;
    exe.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| MemoryError::PathResolution("executable has no parent directory".to_string()))
}
