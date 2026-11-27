use anyhow::Result;
use sentinel_memory::{current_os_tag, format_utc_ms, now_utc_ms, MemoryStore};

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

    let summary = format!("User asked: '{}' | Sentinel replied: '{}'",
        truncate_for_memory(user_input, 160),
        truncate_for_memory(&final_reply, 200)
    );
    store.insert_episodic_memory(current_os_tag(), &summary, None, None)?;

    Ok(final_reply)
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
