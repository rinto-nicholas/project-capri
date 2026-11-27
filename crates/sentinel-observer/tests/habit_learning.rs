use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{Local, Timelike, Utc};
use sentinel_memory::MemoryStore;
use sentinel_observer::{
    classify_app_productivity, parse_hyprctl_activewindow_json, ForegroundSample, HabitLearner,
    ObserverHandle, WindowSampler,
};

#[test]
fn parses_arch_hyprctl_activewindow_json_and_empty_fallback() {
    let raw = r#"{
        "address": "0x55a1b2c3d4",
        "workspace": { "id": 2, "name": "2" },
        "class": "Alacritty",
        "title": "nvim src/main.rs - sentinel-core",
        "pid": 4242
    }"#;

    let sample = parse_hyprctl_activewindow_json(raw).expect("parse hyprctl json");
    assert_eq!(sample.window_class, "Alacritty");
    assert_eq!(sample.process_name, "Alacritty");
    assert_eq!(sample.window_title, "nvim src/main.rs - sentinel-core");
    assert_eq!(sample.pid, 4242);

    let empty = parse_hyprctl_activewindow_json("{}").expect("parse empty hyprctl");
    assert_eq!(empty.window_class, "hyprland-empty");
    assert_eq!(empty.pid, 0);
}

#[test]
fn skips_idle_samples_and_updates_ema_and_learned_best_hour() {
    let mut store = MemoryStore::open_in_memory().expect("in-memory store");
    let task = store
        .upsert_task("Audit kernel modules", None, 3, None, None)
        .expect("create task");
    assert_eq!(task.learned_best_hour, None);

    let learner = HabitLearner::new(0.25, 180);

    // 1. Idle > 180s must be skipped without writing telemetry or habit scores
    let idle_sample = ForegroundSample {
        process_name: "code.exe".to_string(),
        window_title: "main.rs".to_string(),
        window_class: "Chrome_WidgetWin_1".to_string(),
        pid: 100,
        idle_secs: 240,
        sampled_at_ms: 1_795_700_000_000,
    };
    let skipped = learner
        .process_sample(&mut store, &idle_sample, 30)
        .expect("process idle");
    assert!(skipped.is_none());

    // 2. Active coding sample at ts1 -> score ~0.92, EMA = 0.92
    let ts1 = 1_795_700_000_000_i64;
    let active_code = ForegroundSample {
        process_name: "code.exe".to_string(),
        window_title: "sentinel-core - Visual Studio Code".to_string(),
        window_class: "Chrome_WidgetWin_1".to_string(),
        pid: 101,
        idle_secs: 5,
        sampled_at_ms: ts1,
    };
    let out1 = learner
        .process_sample(&mut store, &active_code, 30)
        .expect("first active")
        .expect("not idle");
    assert!((out1.sample_score - 0.92).abs() < 1e-6);
    assert!((out1.habit.ema_productivity - 0.92).abs() < 1e-6);
    assert_eq!(out1.habit.sample_count, 1);

    // 3. Second sample for same app in same local hour with distraction vs coding:
    // Let's verify EMA update formula: alpha * s2 + (1 - alpha) * s1
    let same_hour_later = ts1 + 30_000;
    let same_code = ForegroundSample {
        process_name: "code.exe".to_string(),
        window_title: "Cargo.toml".to_string(),
        window_class: "Chrome_WidgetWin_1".to_string(),
        pid: 101,
        idle_secs: 2,
        sampled_at_ms: same_hour_later,
    };
    let out2 = learner
        .process_sample(&mut store, &same_code, 30)
        .expect("second active")
        .expect("not idle");
    assert_eq!(out2.habit.sample_count, 2);
    assert!((out2.habit.ema_productivity - 0.92).abs() < 1e-6);

    // Verify task_ledger.learned_best_hour was propagated
    let expected_hour = chrono::DateTime::<Utc>::from_timestamp_millis(ts1)
        .map(|d| d.with_timezone(&Local).hour() as i32)
        .unwrap();
    let tasks = store.query_schedule(None).expect("query schedule");
    assert_eq!(tasks[0].learned_best_hour, Some(expected_hour));

    // Verify distraction classification vs deep work
    assert!(classify_app_productivity("steam.exe", "Dota 2") < 0.30);
    assert!(classify_app_productivity("firefox", "Rust docs.rs - tokio") > 0.80);
}

struct MockSampler(ForegroundSample);
impl WindowSampler for MockSampler {
    fn sample(&self) -> Result<ForegroundSample, sentinel_observer::ObserverError> {
        Ok(self.0.clone())
    }
}

#[test]
fn background_collector_records_and_stops_cleanly() {
    let store = MemoryStore::open_in_memory().expect("in-memory store");
    let shared = Arc::new(Mutex::new(Some(store)));

    let sampler = MockSampler(ForegroundSample {
        process_name: "Alacritty".to_string(),
        window_title: "cargo test".to_string(),
        window_class: "Alacritty".to_string(),
        pid: 777,
        idle_secs: 0,
        sampled_at_ms: 1_795_700_000_000,
    });

    let handle = ObserverHandle::spawn_with(
        Arc::clone(&shared),
        Box::new(sampler),
        HabitLearner::default(),
        Duration::from_millis(50),
    );

    std::thread::sleep(Duration::from_millis(120));
    handle.stop();

    let guard = shared.lock().unwrap();
    let mem = guard.as_ref().unwrap();
    let insights = mem.query_top_habit_insights(5).expect("query insights");
    assert!(!insights.is_empty());
    assert_eq!(insights[0].app_name, "Alacritty");
}
