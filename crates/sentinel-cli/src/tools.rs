use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sentinel_memory::{format_utc_ms, parse_flexible_timestamp_ms, MemoryStore};
use sentinel_security::audit_running_processes;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tool", content = "arguments")]
pub enum ToolCallRequest {
    #[serde(rename = "upsert_task")]
    UpsertTask {
        title: String,
        due_timestamp: Option<Value>,
        priority: Option<Value>,
        status: Option<String>,
        learned_best_hour: Option<i32>,
    },
    #[serde(rename = "query_schedule")]
    QuerySchedule {
        filter_status: Option<String>,
    },
    #[serde(rename = "search_episodic_memory")]
    SearchEpisodicMemory {
        query_text: String,
        top_k: Option<usize>,
    },
    #[serde(rename = "get_habit_insights")]
    GetHabitInsights {
        top_n: Option<usize>,
    },
    #[serde(rename = "audit_running_apps")]
    AuditRunningApps {
        only_unverified: Option<bool>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolExecutionResult {
    pub tool: String,
    pub ok: bool,
    pub payload: Value,
}

/// Builds the system prompt advertising all Phase 1 & Phase 2 tools to the local GGUF model.
pub fn build_system_prompt(os_tag: &str, now_iso: &str) -> String {
    format!(
        "You are Sentinel Core, a private, local-first personal AI running in RAM on {os_tag}. \
Current UTC time: {now_iso}.\n\n\
You have access to five tools backed by persistent cross-OS memory and host security telemetry:\n\
1. upsert_task(title, due_timestamp, priority): Create or update a task in task_ledger. \
`due_timestamp` may be an ISO-8601 UTC string or Unix timestamp (or null). `priority` is 1..4 (1=low, 2=medium, 3=high, 4=critical).\n\
2. query_schedule(filter_status): List tasks from task_ledger. `filter_status` may be \"pending\", \"in_progress\", \"completed\", \"cancelled\", or \"all\".\n\
3. search_episodic_memory(query_text, top_k): Semantic KNN search over past memories across Windows and Arch Linux.\n\
4. get_habit_insights(top_n): Return top learned (hour_of_day, app_name) EMA productivity scores and learned_best_hour schedule hints.\n\
5. audit_running_apps(only_unverified): Run Tier 1 provenance (WinVerifyTrust / pacman -Qo) and Tier 2 static PE/ELF entropy & import triage on active processes.\n\n\
When you need a tool, respond ONLY with a single JSON object wrapped in <tool_call> tags:\n\
<tool_call>{{\"tool\": \"<tool_name>\", \"arguments\": {{...}}}}</tool_call>\n\
After receiving the tool result, answer the user concisely and accurately."
    )
}

/// Extracts and parses a JSON tool call from model output.
/// Supports `<tool_call>{...}</tool_call>`, ```json fenced blocks, or raw JSON objects
/// using either `{"tool": ..., "arguments": ...}` or `{"name": ..., "arguments": ...}`.
pub fn parse_tool_call(raw_output: &str) -> Option<ToolCallRequest> {
    let candidate = extract_json_candidate(raw_output)?;
    let val: Value = serde_json::from_str(&candidate).ok()?;
    parse_tool_value(&val)
}

fn extract_json_candidate(raw: &str) -> Option<String> {
    if let Some(start) = raw.find("<tool_call>") {
        let rest = &raw[start + "<tool_call>".len()..];
        let end = rest.find("</tool_call>").unwrap_or(rest.len());
        return Some(rest[..end].trim().to_string());
    }

    if let Some(start) = raw.find("```json") {
        let rest = &raw[start + "```json".len()..];
        if let Some(end) = rest.find("```") {
            return Some(rest[..end].trim().to_string());
        }
    }

    let open = raw.find('{')?;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;

    for (offset, ch) in raw[open..].char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }

        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(raw[open..=open + offset].trim().to_string());
                }
            }
            _ => {}
        }
    }

    None
}

fn parse_tool_value(val: &Value) -> Option<ToolCallRequest> {
    let obj = val.as_object()?;
    let tool_name = obj
        .get("tool")
        .or_else(|| obj.get("name"))
        .and_then(|v| v.as_str())?
        .trim();

    let args = obj
        .get("arguments")
        .or_else(|| obj.get("parameters"))
        .or_else(|| obj.get("params"))
        .cloned()
        .unwrap_or_else(|| Value::Object(obj.clone()));

    let args_obj = args.as_object()?;

    match tool_name {
        "upsert_task" => {
            let title = args_obj
                .get("title")
                .and_then(|v| v.as_str())?
                .trim()
                .to_string();
            if title.is_empty() {
                return None;
            }
            let due_timestamp = args_obj.get("due_timestamp").cloned();
            let priority = args_obj.get("priority").cloned();
            let status = args_obj
                .get("status")
                .and_then(|v| v.as_str())
                .map(ToString::to_string);
            let learned_best_hour = args_obj
                .get("learned_best_hour")
                .and_then(|v| v.as_i64())
                .map(|h| h as i32);

            Some(ToolCallRequest::UpsertTask {
                title,
                due_timestamp,
                priority,
                status,
                learned_best_hour,
            })
        }
        "query_schedule" => {
            let filter_status = args_obj
                .get("filter_status")
                .and_then(|v| v.as_str())
                .map(ToString::to_string);
            Some(ToolCallRequest::QuerySchedule { filter_status })
        }
        "search_episodic_memory" => {
            let query_text = args_obj
                .get("query_text")
                .and_then(|v| v.as_str())?
                .trim()
                .to_string();
            if query_text.is_empty() {
                return None;
            }
            let top_k = args_obj
                .get("top_k")
                .and_then(|v| v.as_u64())
                .map(|k| k as usize);
            Some(ToolCallRequest::SearchEpisodicMemory { query_text, top_k })
        }
        "get_habit_insights" => {
            let top_n = args_obj
                .get("top_n")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize);
            Some(ToolCallRequest::GetHabitInsights { top_n })
        }
        "audit_running_apps" => {
            let only_unverified = args_obj
                .get("only_unverified")
                .and_then(|v| v.as_bool());
            Some(ToolCallRequest::AuditRunningApps { only_unverified })
        }
        _ => None,
    }
}

fn parse_priority(val: Option<&Value>) -> i32 {
    match val {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(2).clamp(1, 4) as i32,
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "low" | "1" => 1,
            "medium" | "normal" | "2" => 2,
            "high" | "3" => 3,
            "critical" | "urgent" | "4" => 4,
            _ => 2,
        },
        _ => 2,
    }
}

/// Executes a validated `ToolCallRequest` against `MemoryStore` and host security/telemetry subsystems.
pub fn execute_tool_call(
    store: &mut MemoryStore,
    request: &ToolCallRequest,
) -> ToolExecutionResult {
    match request {
        ToolCallRequest::UpsertTask {
            title,
            due_timestamp,
            priority,
            status,
            learned_best_hour,
        } => {
            let parsed_due = due_timestamp.as_ref().and_then(parse_flexible_timestamp_ms);
            let parsed_priority = parse_priority(priority.as_ref());

            match store.upsert_task(
                title,
                parsed_due,
                parsed_priority,
                status.as_deref(),
                *learned_best_hour,
            ) {
                Ok(task) => ToolExecutionResult {
                    tool: "upsert_task".to_string(),
                    ok: true,
                    payload: json!({
                        "id": task.id,
                        "title": task.title,
                        "due_timestamp": task.due_timestamp,
                        "due_utc": task.due_timestamp.map(format_utc_ms),
                        "priority": task.priority,
                        "status": task.status,
                        "learned_best_hour": task.learned_best_hour,
                        "updated_at": task.updated_at,
                    }),
                },
                Err(err) => ToolExecutionResult {
                    tool: "upsert_task".to_string(),
                    ok: false,
                    payload: json!({ "error": err.to_string() }),
                },
            }
        }
        ToolCallRequest::QuerySchedule { filter_status } => {
            match store.query_schedule(filter_status.as_deref()) {
                Ok(tasks) => {
                    let formatted: Vec<Value> = tasks
                        .into_iter()
                        .map(|t| {
                            json!({
                                "id": t.id,
                                "title": t.title,
                                "due_timestamp": t.due_timestamp,
                                "due_utc": t.due_timestamp.map(format_utc_ms),
                                "priority": t.priority,
                                "status": t.status,
                                "learned_best_hour": t.learned_best_hour,
                                "updated_at": t.updated_at,
                            })
                        })
                        .collect();
                    ToolExecutionResult {
                        tool: "query_schedule".to_string(),
                        ok: true,
                        payload: json!({ "tasks": formatted }),
                    }
                }
                Err(err) => ToolExecutionResult {
                    tool: "query_schedule".to_string(),
                    ok: false,
                    payload: json!({ "error": err.to_string() }),
                },
            }
        }
        ToolCallRequest::SearchEpisodicMemory { query_text, top_k } => {
            let k = top_k.unwrap_or(5).clamp(1, 50);
            match store.search_episodic_memory(query_text, k) {
                Ok(hits) => {
                    let formatted: Vec<Value> = hits
                        .into_iter()
                        .map(|h| {
                            json!({
                                "id": h.id,
                                "timestamp": h.timestamp,
                                "timestamp_utc": format_utc_ms(h.timestamp),
                                "os_source": h.os_source,
                                "summary": h.summary,
                                "distance": h.distance,
                            })
                        })
                        .collect();
                    ToolExecutionResult {
                        tool: "search_episodic_memory".to_string(),
                        ok: true,
                        payload: json!({ "matches": formatted }),
                    }
                }
                Err(err) => ToolExecutionResult {
                    tool: "search_episodic_memory".to_string(),
                    ok: false,
                    payload: json!({ "error": err.to_string() }),
                },
            }
        }
        ToolCallRequest::GetHabitInsights { top_n } => {
            let n = top_n.unwrap_or(10).clamp(1, 50);
            match store.query_top_habit_insights(n) {
                Ok(habits) => {
                    let best_hour = store.update_best_hours_from_habits().ok().flatten();
                    let formatted: Vec<Value> = habits
                        .into_iter()
                        .map(|h| {
                            json!({
                                "id": h.id,
                                "hour_of_day": h.hour_of_day,
                                "app_name": h.app_name,
                                "ema_productivity": (h.ema_productivity * 1000.0).round() / 1000.0,
                                "sample_count": h.sample_count,
                                "updated_at_utc": format_utc_ms(h.updated_at),
                            })
                        })
                        .collect();
                    ToolExecutionResult {
                        tool: "get_habit_insights".to_string(),
                        ok: true,
                        payload: json!({
                            "recommended_best_hour": best_hour,
                            "insights": formatted,
                        }),
                    }
                }
                Err(err) => ToolExecutionResult {
                    tool: "get_habit_insights".to_string(),
                    ok: false,
                    payload: json!({ "error": err.to_string() }),
                },
            }
        }
        ToolCallRequest::AuditRunningApps { only_unverified } => {
            let filter_unverified = only_unverified.unwrap_or(false);
            match audit_running_processes(filter_unverified, Some(store)) {
                Ok(report) => ToolExecutionResult {
                    tool: "audit_running_apps".to_string(),
                    ok: true,
                    payload: json!(report),
                },
                Err(err) => ToolExecutionResult {
                    tool: "audit_running_apps".to_string(),
                    ok: false,
                    payload: json!({ "error": err.to_string() }),
                },
            }
        }
    }
}
