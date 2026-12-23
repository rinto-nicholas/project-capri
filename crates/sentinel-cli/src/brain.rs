use anyhow::Result;
use sentinel_memory::{current_os_tag, format_utc_ms, now_utc_ms, MemoryStore};

use crate::fast_router::{
    ChatResponse, FastIntentRouter, FastRouteOutcome, OverlayCommand, OverlayRuntimeState,
};
use crate::llm::{ChatTurn, InferenceEngine};
use crate::tools::{build_system_prompt, execute_tool_call, parse_tool_call};

const MAX_TOOL_HOPS: usize = 4;

/// Runs a single conversational user turn through the local LLM and JSON tool-calling router.
/// Also persists a concise episodic memory summary for substantive interactions.
pub fn run_conversational_turn(
    engine: &mut dyn InferenceEngine,
    store: &mut MemoryStore,
    history: &mut Vec<ChatTurn>,
    user_input: &str,
) -> Result<String> {
    if history.is_empty() {
        let sys = build_system_prompt(current_os_tag(), &format_utc_ms(now_utc_ms()));
        history.push(ChatTurn::system(sys));
    }

    history.push(ChatTurn::user(user_input));

    let mut final_reply = String::new();

    for _hop in 0..MAX_TOOL_HOPS {
        let raw_response = engine.generate(history)?;

        if let Some(tool_req) = parse_tool_call(&raw_response) {
            history.push(ChatTurn::assistant(raw_response));
            let exec_result = execute_tool_call(store, &tool_req);
            let obs_json = serde_json::to_string_pretty(&exec_result)?;
            history.push(ChatTurn::user(format!(
                "[TOOL_RESULT {}]\n{}",
                exec_result.tool, obs_json
            )));
            continue;
        }

        history.push(ChatTurn::assistant(&raw_response));
        final_reply = raw_response;
        break;
    }

    if final_reply.is_empty() {
        final_reply = "Tool execution limit reached without a final assistant reply.".to_string();
    }

    let summary = format!(
        "User asked: '{}' | Sentinel replied: '{}'",
        truncate_for_memory(user_input, 160),
        truncate_for_memory(&final_reply, 200)
    );
    store.insert_episodic_memory(current_os_tag(), &summary, None, None)?;

    Ok(final_reply)
}

/// Unified dual-tier entry point shared by CLI REPL and loopback IPC overlay server:
/// 1. Attempts Tier-1 deterministic fast routing (<10 ms, zero LLM wake-up).
/// 2. Falls through to Tier-2 `InferenceEngine` multi-hop loop when needed.
pub fn run_routed_turn(
    engine: Option<&mut (dyn InferenceEngine + '_)>,
    store: &mut MemoryStore,
    history: &mut Vec<ChatTurn>,
    overlay_state: &mut OverlayRuntimeState,
    user_input: &str,
) -> Result<ChatResponse> {
    match FastIntentRouter::route(store, overlay_state, user_input)? {
        FastRouteOutcome::Handled(action) => Ok(ChatResponse {
            reply: action.reply,
            emotion: action.emotion,
            active_anchor: overlay_state.active_anchor,
            alert_badge: action.alert_badge,
            overlay_command: action.overlay_command,
            tier: "tier1".to_string(),
        }),
        FastRouteOutcome::NeedsLlm => match engine {
            Some(llm) => {
                let reply = run_conversational_turn(llm, store, history, user_input)?;
                Ok(ChatResponse {
                    reply,
                    emotion: "happy".to_string(),
                    active_anchor: overlay_state.active_anchor,
                    alert_badge: overlay_state.alert_badge,
                    overlay_command: None,
                    tier: "tier2".to_string(),
                })
            }
            None => Ok(ChatResponse {
                reply: "[memory-only] LLM is disabled. Try instant commands like 'audit', 'list tasks', 'habits', 'move left', or 'remind me to <task>'.".to_string(),
                emotion: "calm".to_string(),
                active_anchor: overlay_state.active_anchor,
                alert_badge: overlay_state.alert_badge,
                overlay_command: None,
                tier: "tier1_fallback".to_string(),
            }),
        },
    }
}

/// Extracts an `OverlayCommand` if a Tier-1 routed turn emitted one.
pub fn extract_overlay_command(response: &ChatResponse) -> Option<&OverlayCommand> {
    response.overlay_command.as_ref()
}

fn truncate_for_memory(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim().replace('\n', " ");
    let mut chars = trimmed.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}...")
    } else {
        collected
    }
}
