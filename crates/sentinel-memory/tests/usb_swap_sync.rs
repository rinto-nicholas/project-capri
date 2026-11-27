use std::ffi::OsStr;
use std::path::PathBuf;

use sentinel_memory::{
    embed_text_384, read_vault_snapshot, reconcile_with_vault, resolve_linux_db_path,
    resolve_windows_db_path, usb_vault_path_from_base, BehaviorTelemetry, EpisodicMemory,
    HabitScore, MemoryStore, SecurityBaseline, TaskRecord,
};

struct TempTestDir {
    path: PathBuf,
}

impl TempTestDir {
    fn new(label: &str) -> Self {
        let dir = std::env::current_dir()
            .expect("cwd")
            .join("target")
            .join("test_artifacts")
            .join(format!("{}_{}", label, uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create test artifact dir");
        Self { path: dir }
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn resolves_cross_os_host_and_usb_paths() {
    let win = resolve_windows_db_path(
        Some(OsStr::new("C:\\Users\\Alice\\AppData\\Local")),
        None,
    )
    .expect("windows path");
    assert_eq!(
        win,
        PathBuf::from("C:\\Users\\Alice\\AppData\\Local")
            .join("SentinelAI")
            .join("memory.db")
    );

    let win_fallback = resolve_windows_db_path(None, Some(OsStr::new("C:\\Users\\Alice")))
        .expect("windows fallback");
    assert_eq!(
        win_fallback,
        PathBuf::from("C:\\Users\\Alice")
            .join("AppData")
            .join("Local")
            .join("SentinelAI")
            .join("memory.db")
    );

    let arch = resolve_linux_db_path(None, Some(OsStr::new("/home/alice"))).expect("linux path");
    assert_eq!(
        arch,
        PathBuf::from("/home/alice")
            .join(".local")
            .join("share")
            .join("sentinel_ai")
            .join("memory.db")
    );

    let xdg_arch = resolve_linux_db_path(
        Some(OsStr::new("/home/alice/.xdg_data")),
        Some(OsStr::new("/home/alice")),
    )
    .expect("xdg linux path");
    assert_eq!(
        xdg_arch,
        PathBuf::from("/home/alice/.xdg_data")
            .join("sentinel_ai")
            .join("memory.db")
    );

    let usb_vault = usb_vault_path_from_base(&PathBuf::from("/SentinelUSB"));
    assert_eq!(
        usb_vault,
        PathBuf::from("/SentinelUSB")
            .join("usb_vault")
            .join("vault_sync.bin.zst")
    );
}

#[test]
fn simulates_windows_to_arch_linux_usb_swap_and_conflict_resolution() {
    let sandbox = TempTestDir::new("win_arch_swap");
    let windows_db_path = sandbox.path.join("win_host").join("SentinelAI").join("memory.db");
    let arch_db_path = sandbox.path.join("arch_host").join("sentinel_ai").join("memory.db");
    let vault_path = usb_vault_path_from_base(&sandbox.path.join("SentinelUSB"));

    // --- Phase A: Boot on Windows 11 ---
    let mut win_store = MemoryStore::open(&windows_db_path).expect("open windows store");

    let shared_task_id = "task-shared-001".to_string();
    let win_only_task_id = "task-win-002".to_string();
    let shared_mem_id = "mem-shared-001".to_string();

    // Windows creates a shared task at t=1000 and a Windows-only task at t=1100
    win_store
        .upsert_task_record(&TaskRecord {
            id: shared_task_id.clone(),
            title: "Prepare Phase 1 Rust release".to_string(),
            due_timestamp: Some(1_795_700_000_000),
            priority: 2,
            status: "pending".to_string(),
            learned_best_hour: Some(9),
            updated_at: 1_000,
        })
        .expect("insert shared task on windows");

    win_store
        .upsert_task_record(&TaskRecord {
            id: win_only_task_id.clone(),
            title: "Verify MSVC static CRT linkage".to_string(),
            due_timestamp: None,
            priority: 3,
            status: "pending".to_string(),
            learned_best_hour: None,
            updated_at: 1_100,
        })
        .expect("insert win-only task");

    win_store
        .upsert_episodic_record(&EpisodicMemory {
            id: shared_mem_id.clone(),
            timestamp: 1_000,
            os_source: "windows".to_string(),
            summary: "Initialized Sentinel Core workspace on Windows 11".to_string(),
            embedding: embed_text_384("Initialized Sentinel Core workspace on Windows 11"),
            updated_at: 1_000,
        })
        .expect("insert shared memory on windows");

    win_store
        .upsert_telemetry_record(&BehaviorTelemetry {
            id: "tel-win-001".to_string(),
            window_class: "CASCADIA_HOSTING_WINDOW_CLASS".to_string(),
            app_name: "WindowsTerminal.exe".to_string(),
            duration_sec: 1800,
            productive_score: 0.92,
            recorded_at: 1_200,
        })
        .expect("insert telemetry on windows");

    // Windows flushes to USB vault before ejecting drive
    let win_sync = reconcile_with_vault(&mut win_store, &vault_path, "windows")
        .expect("windows flush to vault");
    assert!(!win_sync.vault_existed);
    assert_eq!(win_sync.total_vault_records_written, 4);
    assert!(vault_path.exists());

    // Verify compressed Zstd + Prost file round-trips cleanly
    let snapshot = read_vault_snapshot(&vault_path)
        .expect("read vault")
        .expect("vault present");
    assert_eq!(snapshot.source_os, "windows");
    assert_eq!(snapshot.task_ledger.len(), 2);
    assert_eq!(snapshot.episodic_memories.len(), 1);
    assert_eq!(snapshot.behavior_telemetry.len(), 1);

    // --- Phase B: Plug USB into Arch Linux and run `--resume` ---
    let mut arch_store = MemoryStore::open(&arch_db_path).expect("open arch store");

    // Simulate Arch Linux already having an OLDER local copy of `shared_mem_id` (t=500)
    // and a NEWER local update to `shared_task_id` (t=2000, status="in_progress", priority=4)
    arch_store
        .upsert_episodic_record(&EpisodicMemory {
            id: shared_mem_id.clone(),
            timestamp: 500,
            os_source: "linux".to_string(),
            summary: "Stale draft memory on Arch".to_string(),
            embedding: embed_text_384("Stale draft memory on Arch"),
            updated_at: 500,
        })
        .expect("insert stale memory on arch");

    arch_store
        .upsert_task_record(&TaskRecord {
            id: shared_task_id.clone(),
            title: "Prepare Phase 1 Rust release".to_string(),
            due_timestamp: Some(1_795_700_000_000),
            priority: 4,
            status: "in_progress".to_string(),
            learned_best_hour: Some(14),
            updated_at: 2_000,
        })
        .expect("insert newer task update on arch");

    // Arch creates its own new episodic memory about Hyprland / Wayland
    arch_store
        .insert_episodic_memory(
            "linux",
            "Configured Wayland Hyprland telemetry hook on Arch Linux",
            None,
            Some(2_100),
        )
        .expect("insert arch episodic memory");

    let arch_sync = reconcile_with_vault(&mut arch_store, &vault_path, "linux")
        .expect("arch bidirectional reconcile");

    // On Arch:
    // - `shared_mem_id`: Vault (t=1000) > Host (t=500) -> Vault wins!
    // - `win_only_task_id`: Vault-only -> pulled into Arch!
    // - `tel-win-001`: Vault-only -> pulled into Arch!
    // - `shared_task_id`: Host (t=2000) > Vault (t=1000) -> Host wins!
    assert!(arch_sync.vault_existed);
    assert_eq!(arch_sync.conflicts_vault_won, 1);
    assert_eq!(arch_sync.conflicts_host_won, 1);
    assert_eq!(arch_sync.episodic_pulled_from_vault, 1);
    assert_eq!(arch_sync.tasks_pulled_from_vault, 1);
    assert_eq!(arch_sync.telemetry_pulled_from_vault, 1);
    assert_eq!(arch_sync.total_vault_records_written, 5);

    // Verify vector search on Arch finds BOTH Windows and Arch memories via sqlite-vec KNN
    let hits = arch_store
        .search_episodic_memory("Windows 11 workspace", 5)
        .expect("vec search on arch");
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].id, shared_mem_id);
    assert_eq!(hits[0].os_source, "windows");
    assert!(hits[0].summary.contains("Windows 11"));

    // --- Phase C: Plug USB back into Windows 11 and run `--resume` ---
    let win_resume = reconcile_with_vault(&mut win_store, &vault_path, "windows")
        .expect("windows resume after arch");

    // Windows should pull the newer Arch update to `shared_task_id` and the new Arch episodic memory!
    assert_eq!(win_resume.tasks_pulled_from_vault, 1);
    assert_eq!(win_resume.episodic_pulled_from_vault, 1);
    assert_eq!(win_resume.conflicts_vault_won, 1);

    let win_tasks = win_store.query_schedule(None).expect("query win tasks");
    let synced_shared = win_tasks
        .iter()
        .find(|t| t.id == shared_task_id)
        .expect("shared task on windows");
    assert_eq!(synced_shared.status, "in_progress");
    assert_eq!(synced_shared.priority, 4);
    assert_eq!(synced_shared.learned_best_hour, Some(14));
    assert_eq!(synced_shared.updated_at, 2_000);

    let win_hits = win_store
        .search_episodic_memory("Hyprland Wayland Arch", 5)
        .expect("vec search on windows");
    assert_eq!(win_hits.len(), 2);
    assert_eq!(win_hits[0].os_source, "linux");
    assert!(win_hits[0].summary.contains("Hyprland"));

    // --- Phase D: Verify Phase 2 habit_scores + security_baselines v2 sync ---
    arch_store
        .upsert_habit_score(&HabitScore {
            id: HabitScore::canonical_id(9, "nvim"),
            hour_of_day: 9,
            app_name: "nvim".to_string(),
            ema_productivity: 0.94,
            sample_count: 18,
            updated_at: 3_000,
        })
        .expect("upsert arch habit");

    arch_store
        .upsert_security_baseline(&SecurityBaseline {
            exe_sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                .to_string(),
            app_name: "unknown_dropper".to_string(),
            exe_path: "/tmp/unknown_dropper".to_string(),
            os_source: "linux".to_string(),
            provenance_verified: false,
            provenance_reason: "unowned by any pacman package".to_string(),
            risk_score: 0.85,
            max_section_entropy: 7.75,
            suspicious_import_count: 3,
            last_seen_at: 3_100,
            updated_at: 3_100,
        })
        .expect("upsert arch security baseline");

    let arch_p2_sync = reconcile_with_vault(&mut arch_store, &vault_path, "linux")
        .expect("arch phase 2 flush");
    assert_eq!(arch_p2_sync.total_vault_records_written, 7);

    let win_p2_resume = reconcile_with_vault(&mut win_store, &vault_path, "windows")
        .expect("windows phase 2 resume");
    assert_eq!(win_p2_resume.habits_pulled_from_vault, 1);
    assert_eq!(win_p2_resume.security_pulled_from_vault, 1);

    let win_habits = win_store
        .query_top_habit_insights(5)
        .expect("query synced habits");
    assert_eq!(win_habits[0].app_name, "nvim");
    assert_eq!(win_habits[0].hour_of_day, 9);

    let win_baselines = win_store
        .list_security_baselines()
        .expect("query synced baselines");
    assert_eq!(win_baselines.len(), 1);
    assert!(!win_baselines[0].provenance_verified);
}
