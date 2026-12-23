use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};

use anyhow::Result;
use sentinel_cli::brain::run_conversational_turn;
use sentinel_cli::fast_router::{
    ChatRequest, ChatResponse, FastIntentRouter, FastRouteOutcome, OverlayAnchor, OverlayCommand,
    OverlayRuntimeState,
};
use sentinel_cli::ipc::{IpcServerHandle, SharedBrainContext};
use sentinel_cli::llm::{ChatTurn, InferenceEngine};
use sentinel_cli::signals::{
    exe_drive_letter_from_path, is_usb_removal_event, volume_mask_matches_drive, ShutdownGuard,
};
use sentinel_cli::tools::{execute_tool_call, parse_tool_call, ToolCallRequest};
use sentinel_memory::{HabitScore, MemoryStore};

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

    let habit_call = r#"<tool_call>{"tool": "get_habit_insights", "arguments": {"top_n": 5}}</tool_call>"#;
    assert_eq!(
        parse_tool_call(habit_call).expect("parse habit insights"),
        ToolCallRequest::GetHabitInsights { top_n: Some(5) }
    );

    let audit_call = r#"{"tool": "audit_running_apps", "arguments": {"only_unverified": true}}"#;
    assert_eq!(
        parse_tool_call(audit_call).expect("parse audit running apps"),
        ToolCallRequest::AuditRunningApps {
            only_unverified: Some(true)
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
    store
        .upsert_habit_score(&HabitScore {
            id: HabitScore::canonical_id(9, "alacritty"),
            hour_of_day: 9,
            app_name: "alacritty".to_string(),
            ema_productivity: 0.92,
            sample_count: 10,
            updated_at: 1_700_000_000_000,
        })
        .expect("seed habit score");

    let mut engine = ScriptedMockEngine::new(vec![
        r#"<tool_call>{"tool": "upsert_task", "arguments": {"title": "Compile Arch release binary", "due_timestamp": "2026-11-26T09:00:00Z", "priority": 4}}</tool_call>"#,
        r#"<tool_call>{"tool": "get_habit_insights", "arguments": {"top_n": 3}}</tool_call>"#,
        r#"<tool_call>{"tool": "search_episodic_memory", "arguments": {"query_text": "Rust coding Arch Linux", "top_k": 2}}</tool_call>"#,
        "Scheduled 'Compile Arch release binary' with priority 4 at your peak 09:00 hour.",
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
    assert_eq!(tasks[0].learned_best_hour, Some(9));

    let audit_res = execute_tool_call(
        &mut store,
        &ToolCallRequest::AuditRunningApps {
            only_unverified: Some(false),
        },
    );
    assert!(audit_res.ok);
    assert!(!store.list_security_baselines().unwrap().is_empty());
}

#[test]
fn fast_intent_router_handles_tier1a_tier1b_and_falls_through_tier2() {
    let mut store = MemoryStore::open_in_memory().unwrap();
    let mut overlay = OverlayRuntimeState::default();

    // Tier 1B direct task creation
    let create = FastIntentRouter::route(&mut store, &mut overlay, "Remind me to Pack SentinelUSB drive")
        .unwrap();
    match create {
        FastRouteOutcome::Handled(res) => {
            assert!(res.reply.contains("Pack SentinelUSB drive"));
            assert_eq!(res.emotion, "happy");
        }
        FastRouteOutcome::NeedsLlm => panic!("expected Tier 1B handling"),
    }

    // Tier 1A schedule query
    let sched = FastIntentRouter::route(&mut store, &mut overlay, "list tasks").unwrap();
    match sched {
        FastRouteOutcome::Handled(res) => assert!(res.reply.contains("Pack SentinelUSB drive")),
        FastRouteOutcome::NeedsLlm => panic!("expected Tier 1A schedule"),
    }

    // Tier 1A overlay movement commands
    let move_top = FastIntentRouter::route(&mut store, &mut overlay, "go to top").unwrap();
    match move_top {
        FastRouteOutcome::Handled(res) => {
            assert_eq!(
                res.overlay_command,
                Some(OverlayCommand::MoveToAnchor(OverlayAnchor::Top))
            );
            assert_eq!(overlay.active_anchor, OverlayAnchor::Top);
            assert!(!overlay.roaming);
        }
        FastRouteOutcome::NeedsLlm => panic!("expected move top command"),
    }

    let roam = FastIntentRouter::route(&mut store, &mut overlay, "roam").unwrap();
    match roam {
        FastRouteOutcome::Handled(res) => {
            assert_eq!(res.overlay_command, Some(OverlayCommand::SetRoaming(true)));
            assert!(overlay.roaming);
        }
        FastRouteOutcome::NeedsLlm => panic!("expected roam command"),
    }

    // Tier 1A habits
    let habits = FastIntentRouter::route(&mut store, &mut overlay, "best hour").unwrap();
    assert!(matches!(habits, FastRouteOutcome::Handled(_)));

    // Tier 2 ambiguous conversational question -> falls through cleanly to LLM
    let llm_needed = FastIntentRouter::route(
        &mut store,
        &mut overlay,
        "Can you compare the tradeoffs between Win32 layered windows and WebKitGTK?",
    )
    .unwrap();
    assert_eq!(llm_needed, FastRouteOutcome::NeedsLlm);
}

#[test]
fn loopback_ipc_server_executes_tier1_and_tier2_over_ndjson() {
    let store = MemoryStore::open_in_memory().unwrap();
    let guard = ShutdownGuard::new(
        store,
        PathBuf::from("usb_vault/test_ipc_vault.bin.zst"),
        "test".to_string(),
    );
    let mock_llm = ScriptedMockEngine::new(vec!["Tier 2 mock reply from RAM LLM."]);
    let ctx = SharedBrainContext::new(guard, Some(Box::new(mock_llm)));

    let ipc = IpcServerHandle::spawn(0, ctx).expect("bind ephemeral loopback IPC");
    let addr = ipc.local_addr();

    let mut stream = TcpStream::connect(addr).expect("connect to IPC");
    let reader_stream = stream.try_clone().unwrap();
    let mut reader = BufReader::new(reader_stream);

    // Tier 1 overlay movement via IPC
    let req1 = ChatRequest {
        text: "move right".to_string(),
        subscribe: false,
    };
    writeln!(stream, "{}", serde_json::to_string(&req1).unwrap()).unwrap();
    stream.flush().unwrap();

    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let resp1: ChatResponse = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(resp1.tier, "tier1");
    assert_eq!(resp1.active_anchor, OverlayAnchor::Right);
    assert_eq!(
        resp1.overlay_command,
        Some(OverlayCommand::MoveToAnchor(OverlayAnchor::Right))
    );

    // Tier 2 fallback via IPC
    line.clear();
    let req2 = ChatRequest {
        text: "Explain dual-layer sync".to_string(),
        subscribe: false,
    };
    writeln!(stream, "{}", serde_json::to_string(&req2).unwrap()).unwrap();
    stream.flush().unwrap();

    reader.read_line(&mut line).unwrap();
    let resp2: ChatResponse = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(resp2.tier, "tier2");
    assert_eq!(resp2.reply, "Tier 2 mock reply from RAM LLM.");

    ipc.stop();
}

#[test]
fn usb_removal_event_filtering_and_drive_matching() {
    assert_eq!(
        exe_drive_letter_from_path(Path::new(r"E:\SentinelUSB\sentinel_win.exe")),
        Some('E')
    );
    assert_eq!(
        exe_drive_letter_from_path(Path::new(r"\\?\f:\SentinelUSB\sentinel_win.exe")),
        Some('F')
    );
    assert_eq!(
        exe_drive_letter_from_path(Path::new("/run/media/user/SentinelUSB/sentinel_arch")),
        None
    );

    // Bit 4 = 'E' (1 << 4 = 16)
    assert!(volume_mask_matches_drive(1 << 4, 'E'));
    assert!(volume_mask_matches_drive(1 << 4, 'e'));
    assert!(!volume_mask_matches_drive(1 << 4, 'D'));

    assert!(is_usb_removal_event(0x8001)); // DBT_DEVICEQUERYREMOVE
    assert!(is_usb_removal_event(0x8004)); // DBT_DEVICEREMOVECOMPLETE
    assert!(!is_usb_removal_event(0x8000)); // DBT_DEVICEARRIVAL
}

#[test]
fn deployment_templates_contain_expected_serial_and_triggers() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir.parent().unwrap().parent().unwrap();

    let win_xml =
        std::fs::read_to_string(repo_root.join("deploy/windows/SentinelUSBTask.xml")).unwrap();
    assert!(win_xml.contains("{{SERIAL_NUMBER}}"));
    assert!(win_xml.contains("EventID=20001"));

    let udev_rules =
        std::fs::read_to_string(repo_root.join("deploy/arch/99-sentinel-usb.rules")).unwrap();
    assert!(udev_rules.contains("ATTRS{serial}==\"{{SERIAL}}\""));
    assert!(udev_rules.contains("TAG+=\"systemd\""));
    assert!(udev_rules.contains("sentinel-usb@"));
}
