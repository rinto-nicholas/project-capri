use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};

use anyhow::Result;
use sentinel_memory::{flush_store_to_vault, MemoryStore, SyncReport};

/// Coordinates graceful shutdown and single-shot vault flushing across
/// normal exit, `SIGINT`, `SIGTERM`, and Windows console close events.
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

    pub fn shared_store(&self) -> Arc<Mutex<Option<MemoryStore>>> {
        Arc::clone(&self.store)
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
        let flag = Arc::clone(&self.shutdown_requested);
        let guard_clone = self.clone();

        ctrlc::set_handler(move || {
            flag.store(true, Ordering::SeqCst);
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
            // Exit immediately after flushing so blocking stdin reads don't hang shutdown.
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
