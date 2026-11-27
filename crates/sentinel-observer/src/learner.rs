use chrono::{DateTime, Local, Timelike, Utc};
use serde::{Deserialize, Serialize};
use sentinel_memory::{now_utc_ms, HabitScore, MemoryStore};

use crate::error::ObserverError;
use crate::sampler::ForegroundSample;

pub const DEFAULT_EMA_ALPHA: f64 = 0.25;
pub const DEFAULT_IDLE_THRESHOLD_SECS: u64 = 180;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HabitOutcome {
    pub habit: HabitScore,
    pub sample_score: f64,
    pub best_learned_hour: Option<i32>,
}

/// Heuristic productivity classifier (`0.0..=1.0`) for foreground window telemetry.
pub fn classify_app_productivity(process_name: &str, window_title: &str) -> f64 {
    let app = process_name.to_ascii_lowercase();
    let title = window_title.to_ascii_lowercase();

    // Engineering IDEs, terminals, compilers, docs
    let deep_work_apps = [
        "code", "cursor", "rustrover", "clion", "idea", "nvim", "vim", "emacs",
        "alacritty", "kitty", "wezterm", "windowsterminal", "wt", "powershell",
        "pwsh", "bash", "zsh", "fish", "obsidian", "zathura", "sentinel-cli",
    ];
    if deep_work_apps.iter().any(|k| app.contains(k)) {
        return 0.92;
    }

    // Entertainment / social / distraction indicators
    let distraction_keywords = [
        "youtube", "netflix", "twitch", "tiktok", "reddit", "instagram",
        "steam", "epicgames", "discord", "spotify", "vlc",
    ];
    if distraction_keywords
        .iter()
        .any(|k| app.contains(k) || title.contains(k))
    {
        // Exception: technical documentation / tutorials on YouTube or GitHub
        if title.contains("rust")
            || title.contains("tutorial")
            || title.contains("documentation")
            || title.contains("architecture")
        {
            return 0.72;
        }
        return 0.20;
    }

    // Browsers: inspect window title for technical / research vs leisure
    if app.contains("chrome")
        || app.contains("firefox")
        || app.contains("brave")
        || app.contains("msedge")
        || app.contains("zen")
    {
        if title.contains("github")
            || title.contains("docs.rs")
            || title.contains("crates.io")
            || title.contains("stackoverflow")
            || title.contains("arxiv")
            || title.contains("localhost")
        {
            return 0.85;
        }
        return 0.55;
    }

    0.60
}

/// Online Exponential Moving Average (EMA) habit learner backed by `MemoryStore`.
#[derive(Debug, Clone)]
pub struct HabitLearner {
    pub alpha: f64,
    pub idle_threshold_secs: u64,
}

impl Default for HabitLearner {
    fn default() -> Self {
        Self {
            alpha: DEFAULT_EMA_ALPHA,
            idle_threshold_secs: DEFAULT_IDLE_THRESHOLD_SECS,
        }
    }
}

impl HabitLearner {
    pub fn new(alpha: f64, idle_threshold_secs: u64) -> Self {
        Self {
            alpha: alpha.clamp(0.01, 1.0),
            idle_threshold_secs,
        }
    }

    /// Processes one foreground window sample:
    /// - Skips samples where `idle_secs > idle_threshold_secs`
    /// - Inserts a row into `behavior_telemetry`
    /// - Updates the online EMA productivity score for `(hour_of_day, app_name)`
    /// - Refreshes `task_ledger.learned_best_hour`
    pub fn process_sample(
        &self,
        store: &mut MemoryStore,
        sample: &ForegroundSample,
        duration_sec: i64,
    ) -> Result<Option<HabitOutcome>, ObserverError> {
        if sample.idle_secs > self.idle_threshold_secs {
            return Ok(None);
        }

        let score = classify_app_productivity(&sample.process_name, &sample.window_title);
        store.record_telemetry(
            &sample.window_class,
            &sample.process_name,
            duration_sec.max(1),
            score,
            Some(sample.sampled_at_ms),
        )?;

        let hour_of_day = local_hour_from_ms(sample.sampled_at_ms);
        let existing = store.get_habit_score(hour_of_day, &sample.process_name)?;
        let now = now_utc_ms();

        let updated_habit = match existing {
            Some(prev) => {
                let ema = self.alpha * score + (1.0 - self.alpha) * prev.ema_productivity;
                HabitScore {
                    id: prev.id,
                    hour_of_day,
                    app_name: sample.process_name.clone(),
                    ema_productivity: ema,
                    sample_count: prev.sample_count.saturating_add(1),
                    updated_at: now,
                }
            }
            None => HabitScore {
                id: HabitScore::canonical_id(hour_of_day, &sample.process_name),
                hour_of_day,
                app_name: sample.process_name.clone(),
                ema_productivity: score,
                sample_count: 1,
                updated_at: now,
            },
        };

        store.upsert_habit_score(&updated_habit)?;
        let best_learned_hour = store.update_best_hours_from_habits()?;

        Ok(Some(HabitOutcome {
            habit: updated_habit,
            sample_score: score,
            best_learned_hour,
        }))
    }
}

fn local_hour_from_ms(ts_ms: i64) -> i32 {
    DateTime::<Utc>::from_timestamp_millis(ts_ms)
        .map(|dt| dt.with_timezone(&Local).hour() as i32)
        .unwrap_or(0)
}
