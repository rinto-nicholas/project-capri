use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Returns the current UTC timestamp in Unix epoch milliseconds.
pub fn now_utc_ms() -> i64 {
    Utc::now().timestamp_millis()
}

/// Formats UTC epoch milliseconds as an ISO-8601 / RFC 3339 string.
pub fn format_utc_ms(ts_ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ts_ms)
        .map(|dt| dt.to_rfc3339())
        .unwrap_or_else(|| ts_ms.to_string())
}

/// Parses a timestamp from either an integer (seconds or milliseconds) or RFC 3339 string.
/// Heuristic: integers smaller than 10_000_000_000 (~year 2286 in seconds) are treated as
/// Unix seconds and converted to milliseconds.
pub fn parse_flexible_timestamp_ms(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Number(num) => num.as_i64().map(|raw| {
            if raw.abs() < 10_000_000_000 {
                raw * 1_000
            } else {
                raw
            }
        }),
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            if let Ok(raw) = trimmed.parse::<i64>() {
                return Some(if raw.abs() < 10_000_000_000 {
                    raw * 1_000
                } else {
                    raw
                });
            }
            DateTime::parse_from_rfc3339(trimmed)
                .ok()
                .map(|dt| dt.timestamp_millis())
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EpisodicMemory {
    pub id: String,
    pub timestamp: i64,
    pub os_source: String,
    pub summary: String,
    pub embedding: Vec<f32>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EpisodicSearchHit {
    pub id: String,
    pub timestamp: i64,
    pub os_source: String,
    pub summary: String,
    pub updated_at: i64,
    pub distance: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRecord {
    pub id: String,
    pub title: String,
    pub due_timestamp: Option<i64>,
    pub priority: i32,
    pub status: String,
    pub learned_best_hour: Option<i32>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BehaviorTelemetry {
    pub id: String,
    pub window_class: String,
    pub app_name: String,
    pub duration_sec: i64,
    pub productive_score: f64,
    pub recorded_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HabitScore {
    pub id: String,
    pub hour_of_day: i32,
    pub app_name: String,
    pub ema_productivity: f64,
    pub sample_count: u64,
    pub updated_at: i64,
}

impl HabitScore {
    /// Canonical deterministic ID for `(hour_of_day, app_name)`.
    pub fn canonical_id(hour_of_day: i32, app_name: &str) -> String {
        format!(
            "{:02}::{}",
            hour_of_day.clamp(0, 23),
            app_name.trim().to_ascii_lowercase()
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SecurityBaseline {
    pub exe_sha256: String,
    pub app_name: String,
    pub exe_path: String,
    pub os_source: String,
    pub provenance_verified: bool,
    pub provenance_reason: String,
    pub risk_score: f64,
    pub max_section_entropy: f64,
    pub suspicious_import_count: u32,
    pub last_seen_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    pub vault_existed: bool,
    pub episodic_pulled_from_vault: usize,
    pub tasks_pulled_from_vault: usize,
    pub telemetry_pulled_from_vault: usize,
    pub habits_pulled_from_vault: usize,
    pub security_pulled_from_vault: usize,
    pub episodic_kept_from_host: usize,
    pub tasks_kept_from_host: usize,
    pub telemetry_kept_from_host: usize,
    pub habits_kept_from_host: usize,
    pub security_kept_from_host: usize,
    pub conflicts_vault_won: usize,
    pub conflicts_host_won: usize,
    pub total_vault_records_written: usize,
}
