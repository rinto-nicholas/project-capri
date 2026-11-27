//! Passive cross-OS foreground window & idle telemetry collector and online EMA habit learner.

pub mod collector;
pub mod error;
pub mod learner;
pub mod sampler;

pub use collector::{ObserverHandle, DEFAULT_SAMPLE_INTERVAL_SECS};
pub use error::ObserverError;
pub use learner::{
    classify_app_productivity, HabitLearner, HabitOutcome, DEFAULT_EMA_ALPHA,
    DEFAULT_IDLE_THRESHOLD_SECS,
};
pub use sampler::{parse_hyprctl_activewindow_json, ForegroundSample, OsWindowSampler, WindowSampler};
