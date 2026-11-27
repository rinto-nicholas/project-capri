use std::collections::VecDeque;

use anyhow::Result;
use sentinel_cli::brain::run_conversational_turn;
use sentinel_cli::llm::{ChatTurn, InferenceEngine};
use sentinel_cli::tools::{parse_tool_call, ToolCallRequest};
use sentinel_memory::MemoryStore;

struct ScriptedMockEngine {
    responses: VecDeque<String>,
}

impl ScriptedMockEngine {
    fn new(items: Vec<&str>) -> Self {
        Self {
            responses: items.into_iter().map(ToString::to_string).collect(),
        }
    }
}

impl InferenceEngine for ScriptedMockEngine {
    fn generate(&mut self, _history: &[ChatTurn]) -> Result<String> {
        Ok(self
            .responses
            .pop_front()
            .unwrap_or_else(|| "Done.".to_string()))
    }
}

#[test]
fn parses_tool_call_variants() {
    let qwen_wrapped = r#"<tool_call>{"tool": "upsert_task", "arguments": {"title": "Audit USB vault", "due_timestamp": "2026-12-01T09:00:00Z", "priority": 3}}</tool_call>"#;
    let parsed = parse_tool_call(qwen_wrapped).expect("parse wrapped");
    match parsed {
        ToolCallRequest::UpsertTask {
            title, priority, ..
        } => {
            assert_eq!(title, "Audit USB vault");
            assert_eq!(priority, Some(serde_json::json!(3)));
        }
        other => panic!("unexpected variant: {other:?}"),
    }

    let fenced = "Here is the call:\n```json\n{\"name\": \"query_schedule\", \"arguments\": {\"filter_status\": \"pending\"}}\n```";
    let parsed2 = parse_tool_call(fenced).expect("parse fenced");
    assert_eq!(
        parsed2,
        ToolCallRequest::QuerySchedule {
            filter_status: Some("pending".to_string())
        }
    );

    let raw = r#"{"tool": "search_episodic_memory", "arguments": {"query_text": "Arch Linux", "top_k": 3}}"#;
    let parsed3 = parse_tool_call(raw).expect("parse raw");
    assert_eq!(
        parsed3,
        ToolCallRequest::SearchEpisodicMemory {
            query_text: "Arch Linux".to_string(),
            top_k: Some(3)
        }
    );
}

#[test]
fn runs_multi_hop_tool_calling_loop_against_memory_store() {
    let mut store = MemoryStore::open_in_memory().expect("in-memory store");
    store
        .insert_episodic_memory(
            "linux",
            "User prefers deep Rust systems coding at 09:00 UTC on Arch Linux",
            None,
            Some(1_700_000_000_000),
        )
        .expect("seed episodic memory");

    let mut engine = ScriptedMockEngine::new(vec![
        r#"<tool_call>{"tool": "upsert_task", "arguments": {"title": "Compile Arch release binary", "due_timestamp": "2026-11-26T09:00:00Z", "priority": 4}}</tool_call>"#,
        r#"<tool_call>{"tool": "query_schedule", "arguments": {"filter_status": "pending"}}</tool_call>"#,
        r#"<tool_call>{"tool": "search_episodic_memory", "arguments": {"query_text": "Rust coding Arch Linux", "top_k": 2}}</tool_call>"#,
        "Scheduled 'Compile Arch release binary' with priority 4 and verified your Arch Linux preference.",
    ]);

    let mut history = Vec::new();
    let reply = run_conversational_turn(
        &mut engine,
        &mut store,
        &mut history,
        "Schedule compiling the Arch release binary tomorrow at 09:00 UTC.",
    )
    .expect("run turn");

    assert!(reply.contains("Compile Arch release binary"));

    let tasks = store.query_schedule(Some("pending")).expect("query tasks");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].title, "Compile Arch release binary");
    assert_eq!(tasks[0].priority, 4);

    // Conversational turn also records an episodic memory entry
    let hits = store
        .search_episodic_memory("Arch release binary", 5)
        .expect("search memories");
    assert!(hits.len() >= 2);
}
