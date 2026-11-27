use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use sentinel_memory::MemoryStore;

use crate::learner::HabitLearner;
use crate::sampler::{OsWindowSampler, WindowSampler};

pub const DEFAULT_SAMPLE_INTERVAL_SECS: u64 = 30;

/// Handle for the background 30-second passive telemetry & habit-learning thread.
pub struct ObserverHandle {
    stop_flag: Arc<AtomicBool>,
    join_handle: Option<JoinHandle<()>>,
}

impl ObserverHandle {
    /// Spawns the background observer thread using `OsWindowSampler` and `HabitLearner::default()`.
    pub fn spawn(
        store: Arc<Mutex<Option<MemoryStore>>>,
        sample_interval: Duration,
    ) -> Self {
        Self::spawn_with(store, Box::new(OsWindowSampler), HabitLearner::default(), sample_interval)
    }

    /// Spawns the background observer thread with custom sampler/learner (for tests).
    pub fn spawn_with(
        store: Arc<Mutex<Option<MemoryStore>>>,
        sampler: Box<dyn WindowSampler>,
        learner: HabitLearner,
        sample_interval: Duration,
    ) -> Self {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop_flag);
        let duration_sec = sample_interval.as_secs().max(1) as i64;

        let handle = thread::Builder::new()
            .name("sentinel-observer".to_string())
            .spawn(move || {
                // Sleep in short slices so shutdown signals terminate promptly.
                let slice = Duration::from_millis(500);
                while !thread_stop.load(Ordering::SeqCst) {
                    if let Ok(sample) = sampler.sample() {
                        if let Ok(mut guard) = store.lock() {
                            if let Some(mem) = guard.as_mut() {
                                let _ = learner.process_sample(mem, &sample, duration_sec);
                            } else {
                                // Store has been released for shutdown.
                                break;
                            }
                        }
                    }

                    let mut elapsed = Duration::ZERO;
                    while elapsed < sample_interval && !thread_stop.load(Ordering::SeqCst) {
                        let step = (sample_interval - elapsed).min(slice);
                        thread::sleep(step);
                        elapsed += step;
                    }
                }
            })
            .expect("failed to spawn sentinel-observer thread");

        Self {
            stop_flag,
            join_handle: Some(handle),
        }
    }

    /// Signals the background collector thread to exit and joins it cleanly.
    pub fn stop(mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ObserverHandle {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}
