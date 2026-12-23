use anyhow::Result;
use sentinel_memory::MemoryStore;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::tools::{execute_tool_call, ToolCallRequest};

pub const DEFAULT_IPC_PORT: u16 = 47821;

/// Normalized desktop screen anchors for the Capri Live2D overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OverlayAnchor {
    #[default]
    Left,
    Top,
    Right,
}

impl OverlayAnchor {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Top => "top",
            Self::Right => "right",
        }
    }
}

/// Overlay movement / roaming control commands emitted by the Tier-1 FastIntentRouter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", content = "value", rename_all = "snake_case")]
pub enum OverlayCommand {
    MoveToAnchor(OverlayAnchor),
    SetRoaming(bool),
}

/// Newline-delimited JSON request received on `127.0.0.1:<ipc-port>` from `sentinel-overlay`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatRequest {
    pub text: String,
    #[serde(default)]
    pub subscribe: bool,
}

/// Newline-delimited JSON response sent back to `sentinel-overlay`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatResponse {
    pub reply: String,
    pub emotion: String,
    pub active_anchor: OverlayAnchor,
    pub alert_badge: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlay_command: Option<OverlayCommand>,
    pub tier: String,
}

/// Shared runtime state tracked across CLI and IPC turns for the Live2D overlay.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayRuntimeState {
    pub active_anchor: OverlayAnchor,
    pub roaming: bool,
    pub alert_badge: Option<u32>,
}

impl Default for OverlayRuntimeState {
    fn default() -> Self {
        Self {
            active_anchor: OverlayAnchor::Left,
            roaming: true,
            alert_badge: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FastActionResult {
    pub reply: String,
    pub emotion: String,
    pub alert_badge: Option<u32>,
    pub overlay_command: Option<OverlayCommand>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FastRouteOutcome {
    Handled(FastActionResult),
    NeedsLlm,
}

/// Deterministic zero-LLM pre-router for instant (<10 ms) system, UI, habit, and task commands.
pub struct FastIntentRouter;

impl FastIntentRouter {
    /// Classifies `user_input` deterministically.
    /// - Tier 1A: audit, tasks/schedule, habit insights, overlay anchor/roam commands.
    /// - Tier 1B: explicit `"remind me to <title>"` or `"add task <title>"` fast-path creation.
    /// - Tier 2: returns `NeedsLlm` so conversational or complex multi-hop prompts invoke the LLM.
    pub fn route(
        store: &mut MemoryStore,
        overlay_state: &mut OverlayRuntimeState,
        user_input: &str,
    ) -> Result<FastRouteOutcome> {
        let trimmed = user_input.trim();
        if trimmed.is_empty() {
            return Ok(FastRouteOutcome::Handled(FastActionResult {
                reply: "Waiting for your command.".to_string(),
                emotion: "calm".to_string(),
                alert_badge: overlay_state.alert_badge,
                overlay_command: None,
            }));
        }

        let norm = normalize_intent(trimmed);

        if let Some(cmd) = match_overlay_command(&norm) {
            let reply = match &cmd {
                OverlayCommand::MoveToAnchor(anchor) => {
                    overlay_state.active_anchor = *anchor;
                    overlay_state.roaming = false;
                    format!("Moving Capri to the {} anchor.", anchor.as_str())
                }
                OverlayCommand::SetRoaming(enabled) => {
                    overlay_state.roaming = *enabled;
                    if *enabled {
                        "Autonomous roaming enabled across desktop anchors.".to_string()
                    } else {
                        format!(
                            "Roaming paused; staying at {} anchor.",
                            overlay_state.active_anchor.as_str()
                        )
                    }
                }
            };
            return Ok(FastRouteOutcome::Handled(FastActionResult {
                reply,
                emotion: "happy".to_string(),
                alert_badge: overlay_state.alert_badge,
                overlay_command: Some(cmd),
            }));
        }

        if is_security_audit_intent(&norm) {
            let res = execute_tool_call(
                store,
                &ToolCallRequest::AuditRunningApps {
                    only_unverified: Some(true),
                },
            );
            let (reply, unverified_count) = format_audit_summary(&res.payload, res.ok);
            let badge = (unverified_count > 0).then_some(unverified_count);
            overlay_state.alert_badge = badge;
            return Ok(FastRouteOutcome::Handled(FastActionResult {
                reply,
                emotion: if unverified_count > 0 {
                    "alert".to_string()
                } else {
                    "calm".to_string()
                },
                alert_badge: badge,
                overlay_command: None,
            }));
        }

        if is_schedule_query_intent(&norm) {
            let res = execute_tool_call(
                store,
                &ToolCallRequest::QuerySchedule {
                    filter_status: Some("pending".to_string()),
                },
            );
            let reply = format_schedule_summary(&res.payload, res.ok);
            return Ok(FastRouteOutcome::Handled(FastActionResult {
                reply,
                emotion: "happy".to_string(),
                alert_badge: overlay_state.alert_badge,
                overlay_command: None,
            }));
        }

        if is_habit_insights_intent(&norm) {
            let res = execute_tool_call(
                store,
                &ToolCallRequest::GetHabitInsights { top_n: Some(5) },
            );
            let reply = format_habit_summary(&res.payload, res.ok);
            return Ok(FastRouteOutcome::Handled(FastActionResult {
                reply,
                emotion: "happy".to_string(),
                alert_badge: overlay_state.alert_badge,
                overlay_command: None,
            }));
        }

        if let Some(title) = extract_direct_task_title(trimmed) {
            let task = store.upsert_task(&title, None, 2, Some("pending"), None)?;
            return Ok(FastRouteOutcome::Handled(FastActionResult {
                reply: format!("Added pending task: \"{}\" (id={}).", task.title, task.id),
                emotion: "happy".to_string(),
                alert_badge: overlay_state.alert_badge,
                overlay_command: None,
            }));
        }

        Ok(FastRouteOutcome::NeedsLlm)
    }
}

fn normalize_intent(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let collapsed: Vec<&str> = lower.split_whitespace().collect();
    collapsed
        .join(" ")
        .trim_end_matches(|c| matches!(c, '.' | '!' | '?'))
        .trim()
        .to_string()
}

fn match_overlay_command(norm: &str) -> Option<OverlayCommand> {
    match norm {
        "move left" | "go left" | "go to left" | "move to left" | "anchor left" => {
            Some(OverlayCommand::MoveToAnchor(OverlayAnchor::Left))
        }
        "move top" | "go top" | "go to top" | "move to top" | "anchor top" => {
            Some(OverlayCommand::MoveToAnchor(OverlayAnchor::Top))
        }
        "move right" | "go right" | "go to right" | "move to right" | "anchor right" => {
            Some(OverlayCommand::MoveToAnchor(OverlayAnchor::Right))
        }
        "roam" | "start roaming" | "resume roaming" | "enable roam" => {
            Some(OverlayCommand::SetRoaming(true))
        }
        "stay" | "stop roaming" | "pause roaming" | "disable roam" => {
            Some(OverlayCommand::SetRoaming(false))
        }
        _ => None,
    }
}

fn is_security_audit_intent(norm: &str) -> bool {
    matches!(
        norm,
        "audit" | "audit apps" | "scan apps" | "check virus" | "suspicious apps"
    ) || norm.contains("scan apps")
        || norm.contains("check virus")
        || norm.contains("suspicious apps")
        || norm == "audit running apps"
}

fn is_schedule_query_intent(norm: &str) -> bool {
    matches!(
        norm,
        "list tasks" | "my schedule" | "pending tasks" | "what's due" | "whats due" | "tasks"
    )
}

fn is_habit_insights_intent(norm: &str) -> bool {
    matches!(
        norm,
        "habits" | "productivity" | "best hour" | "habit insights" | "my habits"
    )
}

/// Extracts `<title>` from explicit `"remind me to <title>"` or `"add task <title>"` prefixes,
/// preserving the caller's original casing.
fn extract_direct_task_title(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    for prefix in ["remind me to ", "add task "] {
        if lower.starts_with(prefix) {
            let tail = raw[prefix.len()..].trim();
            if !tail.is_empty() {
                return Some(tail.to_string());
            }
        }
    }
    None
}

fn format_audit_summary(payload: &Value, ok: bool) -> (String, u32) {
    if !ok {
        let err = payload
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown security audit error");
        return (format!("Security audit failed: {err}"), 0);
    }

    let total = payload
        .get("total_processes_scanned")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let unverified = payload
        .get("unverified_count")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u32;
    let high_risk = payload
        .get("high_risk_count")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);

    let findings = payload
        .get("findings")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    if unverified == 0 && findings.is_empty() {
        return (
            format!("Security audit clean: scanned {total} active processes, 0 unverified binaries."),
            0,
        );
    }

    let preview: Vec<String> = findings
        .iter()
        .take(3)
        .filter_map(|f| {
            let name = f.get("app_name")?.as_str()?;
            let risk = f.get("risk_score").and_then(|v| v.as_f64()).unwrap_or(0.0);
            Some(format!("{name} (risk={risk:.2})"))
        })
        .collect();

    let suffix = if preview.is_empty() {
        String::new()
    } else {
        format!(" Flagged: {}", preview.join(", "))
    };

    (
        format!(
            "Security audit: scanned {total} processes, {unverified} unverified, {high_risk} high-risk.{suffix}"
        ),
        unverified,
    )
}

fn format_schedule_summary(payload: &Value, ok: bool) -> String {
    if !ok {
        let err = payload
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("unable to query schedule");
        return format!("Schedule lookup failed: {err}");
    }

    let tasks = payload
        .get("tasks")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    if tasks.is_empty() {
        return "No pending tasks right now.".to_string();
    }

    let lines: Vec<String> = tasks
        .iter()
        .take(5)
        .filter_map(|t| {
            let title = t.get("title")?.as_str()?;
            let prio = t.get("priority").and_then(|v| v.as_i64()).unwrap_or(2);
            Some(format!("- {title} (P{prio})"))
        })
        .collect();

    format!("Pending tasks ({}):\n{}", tasks.len(), lines.join("\n"))
}

fn format_habit_summary(payload: &Value, ok: bool) -> String {
    if !ok {
        let err = payload
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("unable to read habit insights");
        return format!("Habit insights failed: {err}");
    }

    let best_hour = payload
        .get("recommended_best_hour")
        .and_then(|v| v.as_i64())
        .map(|h| format!("{h:02}:00 UTC"))
        .unwrap_or_else(|| "unset".to_string());

    let insights = payload
        .get("insights")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    if insights.is_empty() {
        return format!("Best focus hour: {best_hour}. No foreground app samples recorded yet.");
    }

    let top: Vec<String> = insights
        .iter()
        .take(3)
        .filter_map(|h| {
            let app = h.get("app_name")?.as_str()?;
            let hr = h.get("hour_of_day").and_then(|v| v.as_i64()).unwrap_or(0);
            let score = h
                .get("ema_productivity")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            Some(format!("{app}@{hr:02}:00 ({score:.2})"))
        })
        .collect();

    format!("Best focus hour: {best_hour}. Top habits: {}", top.join(", "))
}
