use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};

use anyhow::Result;
use sentinel_memory::{flush_store_to_vault, MemoryStore, SyncReport};

/// Coordinates graceful shutdown and single-shot vault flushing across
/// normal exit, `SIGINT`, `SIGTERM`, Windows console close events, and USB pre-removal events.
#[derive(Clone)]
pub struct ShutdownGuard {
    store: Arc<Mutex<Option<MemoryStore>>>,
    vault_path: PathBuf,
    os_tag: String,
    shutdown_requested: Arc<AtomicBool>,
    flushed_once: Arc<Once>,
}

impl ShutdownGuard {
    pub fn new(store: MemoryStore, vault_path: PathBuf, os_tag: String) -> Self {
        Self {
            store: Arc::new(Mutex::new(Some(store))),
            vault_path,
            os_tag,
            shutdown_requested: Arc::new(AtomicBool::new(false)),
            flushed_once: Arc::new(Once::new()),
        }
    }

    pub fn is_shutdown_requested(&self) -> bool {
        self.shutdown_requested.load(Ordering::SeqCst)
    }

    pub fn request_shutdown(&self) {
        self.shutdown_requested.store(true, Ordering::SeqCst);
    }

    pub fn shared_store(&self) -> Arc<Mutex<Option<MemoryStore>>> {
        Arc::clone(&self.store)
    }

    pub fn vault_path(&self) -> &Path {
        &self.vault_path
    }

    pub fn with_store<F, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&mut MemoryStore) -> Result<T>,
    {
        let mut guard = self
            .store
            .lock()
            .map_err(|_| anyhow::anyhow!("memory store mutex poisoned"))?;
        let store = guard
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("memory store has already been closed"))?;
        f(store)
    }

    /// Registers OS signal handlers (`SIGINT`/`SIGTERM` on Linux, `SetConsoleCtrlHandler` on Windows)
    /// that flush updated state to `vault_sync.bin.zst` before exit.
    pub fn install_signal_handler(&self) -> Result<()> {
        let guard_clone = self.clone();

        ctrlc::set_handler(move || {
            guard_clone.request_shutdown();
            eprintln!("\n[sentinel] termination signal received; flushing vault_sync.bin.zst...");
            match guard_clone.flush_and_release() {
                Ok(Some(report)) => {
                    eprintln!(
                        "[sentinel] flushed {} records to {} (pulled {}, host_kept {}).",
                        report.total_vault_records_written,
                        guard_clone.vault_path.display(),
                        report.episodic_pulled_from_vault + report.tasks_pulled_from_vault,
                        report.episodic_kept_from_host + report.tasks_kept_from_host,
                    );
                }
                Ok(None) => {}
                Err(err) => {
                    eprintln!("[sentinel] error flushing vault on signal: {err}");
                }
            }
            // Exit immediately after flushing so blocking stdin/socket waits don't hang unmount.
            std::process::exit(0);
        })?;

        Ok(())
    }

    /// Flushes the store to `vault_sync.bin.zst` without releasing it (for `/sync` mid-session).
    pub fn sync_now(&self) -> Result<SyncReport> {
        self.with_store(|store| {
            let report = flush_store_to_vault(store, &self.vault_path, &self.os_tag)?;
            Ok(report)
        })
    }

    /// Flushes updated state to `vault_sync.bin.zst` once and drops the SQLite handle.
    pub fn flush_and_release(&self) -> Result<Option<SyncReport>> {
        let mut out: Result<Option<SyncReport>> = Ok(None);
        self.flushed_once.call_once(|| {
            if let Ok(mut guard) = self.store.lock() {
                if let Some(mut store) = guard.take() {
                    out = flush_store_to_vault(&mut store, &self.vault_path, &self.os_tag)
                        .map(Some)
                        .map_err(anyhow::Error::from);
                    // `store` drops here, closing SQLite cleanly before process exit.
                }
            }
        });
        out
    }
}

/// Extracts an uppercase Windows drive letter (e.g., `'E'`) from an executable path like `E:\SentinelUSB\sentinel_win.exe`.
pub fn exe_drive_letter_from_path(path: &Path) -> Option<char> {
    let raw = path.to_str()?;
    let trimmed = raw.strip_prefix(r"\\?\").unwrap_or(raw);
    let mut chars = trimmed.chars();
    let first = chars.next()?;
    let second = chars.next()?;
    if first.is_ascii_alphabetic() && second == ':' {
        Some(first.to_ascii_uppercase())
    } else {
        None
    }
}

/// Checks whether a Win32 `DEV_BROADCAST_VOLUME::dbcv_unitmask` bitmask includes `drive_letter`.
pub fn volume_mask_matches_drive(unitmask: u32, drive_letter: char) -> bool {
    let upper = drive_letter.to_ascii_uppercase();
    if !('A'..='Z').contains(&upper) {
        return false;
    }
    let bit_index = (upper as u32) - ('A' as u32);
    (unitmask & (1u32 << bit_index)) != 0
}

/// Returns `true` if a `WM_DEVICECHANGE` `wParam` represents safe USB removal (`DBT_DEVICEQUERYREMOVE` or `DBT_DEVICEREMOVECOMPLETE`).
pub fn is_usb_removal_event(wparam: usize) -> bool {
    const QUERY_REMOVE: usize = 0x8001;
    const REMOVE_COMPLETE: usize = 0x8004;
    wparam == QUERY_REMOVE || wparam == REMOVE_COMPLETE
}

#[cfg(target_os = "windows")]
mod win_usb_watch {
    use std::ffi::c_void;
    use std::sync::OnceLock;

    use windows::core::{w, GUID};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW,
        RegisterDeviceNotificationW, TranslateMessage, DBT_DEVICEQUERYREMOVE,
        DBT_DEVICEREMOVECOMPLETE, DBT_DEVTYP_VOLUME, DEVICE_NOTIFY_WINDOW_HANDLE,
        DEV_BROADCAST_HDR, DEV_BROADCAST_VOLUME, HWND_MESSAGE, MSG, WINDOW_EX_STYLE, WINDOW_STYLE,
        WM_DEVICECHANGE, WNDCLASSW,
    };

    use super::{exe_drive_letter_from_path, volume_mask_matches_drive, ShutdownGuard};

    static WATCH_STATE: OnceLock<(ShutdownGuard, Option<char>)> = OnceLock::new();

    #[allow(dead_code)]
    const GUID_DEVINTERFACE_VOLUME: GUID = GUID::from_u128(0x53f5630d_b6bf_11d0_94f2_00a0c91efb8b);

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_DEVICECHANGE {
            let code = wparam.0 as u32;
            if (code == DBT_DEVICEQUERYREMOVE || code == DBT_DEVICEREMOVECOMPLETE) && lparam.0 != 0
            {
                let hdr = &*(lparam.0 as *const DEV_BROADCAST_HDR);
                if hdr.dbch_devicetype == DBT_DEVTYP_VOLUME {
                    let vol = &*(lparam.0 as *const DEV_BROADCAST_VOLUME);
                    if let Some((guard, target_drive)) = WATCH_STATE.get() {
                        let matches = target_drive
                            .map(|d| volume_mask_matches_drive(vol.dbcv_unitmask, d))
                            .unwrap_or(true);
                        if matches {
                            guard.request_shutdown();
                            eprintln!(
                                "\n[sentinel] USB volume removal detected; flushing vault_sync.bin.zst..."
                            );
                            let _ = guard.flush_and_release();
                            std::process::exit(0);
                        }
                    }
                }
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    pub fn spawn(guard: ShutdownGuard) -> std::thread::JoinHandle<()> {
        let exe_drive = std::env::current_exe()
            .ok()
            .and_then(|p| exe_drive_letter_from_path(&p));
        let _ = WATCH_STATE.set((guard, exe_drive));

        std::thread::Builder::new()
            .name("sentinel-usb-watch".to_string())
            .spawn(move || unsafe {
                let hinstance = match GetModuleHandleW(None) {
                    Ok(h) => h,
                    Err(_) => return,
                };
                let class_name = w!("SentinelUsbWatchWindow");
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: hinstance.into(),
                    lpszClassName: class_name,
                    ..Default::default()
                };
                RegisterClassW(&wc);

                let hwnd = match CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class_name,
                    w!("SentinelUsbWatch"),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    None,
                    hinstance,
                    None,
                ) {
                    Ok(h) => h,
                    Err(_) => return,
                };

                let filter = DEV_BROADCAST_HDR {
                    dbch_size: std::mem::size_of::<DEV_BROADCAST_HDR>() as u32,
                    dbch_devicetype: DBT_DEVTYP_VOLUME,
                    dbch_reserved: 0,
                };
                let _notify = RegisterDeviceNotificationW(
                    hwnd,
                    (&filter as *const DEV_BROADCAST_HDR).cast::<c_void>(),
                    DEVICE_NOTIFY_WINDOW_HANDLE,
                );

                let mut msg = MSG::default();
                while GetMessageW(&mut msg, HWND(std::ptr::null_mut()), 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            })
            .expect("failed to spawn USB removal watcher thread")
    }
}

/// Spawns a hidden Windows `HWND_MESSAGE` window listening for `WM_DEVICECHANGE`
/// (`DBT_DEVICEQUERYREMOVE` / `DBT_DEVICEREMOVECOMPLETE`) on the executable's drive.
#[cfg(target_os = "windows")]
pub fn spawn_usb_removal_watcher(guard: ShutdownGuard) -> std::thread::JoinHandle<()> {
    win_usb_watch::spawn(guard)
}
