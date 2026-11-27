use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;

use prost::Message;
use sentinel_proto::{
    BehaviorTelemetryRecord, EpisodicMemoryRecord, HabitScoreRecord, SecurityBaselineRecord,
    TaskLedgerRecord, VaultSnapshot, VAULT_SCHEMA_VERSION,
};

use crate::embedding::validate_embedding;
use crate::error::MemoryError;
use crate::models::{
    now_utc_ms, BehaviorTelemetry, EpisodicMemory, HabitScore, SecurityBaseline, SyncReport,
    TaskRecord,
};
use crate::store::MemoryStore;

/// Zstandard compression level used for `vault_sync.bin.zst`.
pub const VAULT_ZSTD_LEVEL: i32 = 3;

/// Reads and decodes `vault_sync.bin.zst` if it exists; returns `Ok(None)` if missing.
pub fn read_vault_snapshot(vault_path: &Path) -> Result<Option<VaultSnapshot>, MemoryError> {
    if !vault_path.exists() {
        return Ok(None);
    }

    let mut file = File::open(vault_path)?;
    let mut compressed = Vec::new();
    file.read_to_end(&mut compressed)?;

    let raw_proto = zstd::stream::decode_all(compressed.as_slice())?;
    let snapshot = VaultSnapshot::decode(raw_proto.as_slice())?;
    Ok(Some(snapshot))
}

/// Encodes `snapshot` with Prost, compresses with Zstandard, and writes atomically into
/// the same directory as `vault_path` (never touching host `/tmp` or `%TEMP%`).
pub fn write_vault_snapshot(vault_path: &Path, snapshot: &VaultSnapshot) -> Result<(), MemoryError> {
    let parent = vault_path.parent().ok_or_else(|| {
        MemoryError::PathResolution(format!(
            "vault path has no parent directory: {}",
            vault_path.display()
        ))
    })?;
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent)?;
    }

    let encoded = snapshot.encode_to_vec();
    let compressed = zstd::stream::encode_all(encoded.as_slice(), VAULT_ZSTD_LEVEL)?;

    // Stage temporary write strictly inside the USB vault directory (zero host temp writes).
    let file_name = vault_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("vault_sync.bin.zst");
    let staging_path = parent.join(format!(".{file_name}.tmp"));

    {
        let mut tmp_file = File::create(&staging_path)?;
        tmp_file.write_all(&compressed)?;
        tmp_file.sync_all()?;
    }

    fs::rename(&staging_path, vault_path)?;
    Ok(())
}

/// Performs bidirectional row-level `updated_at` UTC reconciliation between the host
/// SQLite `MemoryStore` and `./usb_vault/vault_sync.bin.zst`:
/// 1. Newer records in `vault_sync.bin.zst` are upserted into the host SQLite store.
/// 2. Newer (or host-only) records in SQLite are merged into the outgoing `VaultSnapshot`.
/// 3. The converged `VaultSnapshot` (schema v2) is written atomically back to `vault_path`.
pub fn reconcile_with_vault(
    store: &mut MemoryStore,
    vault_path: &Path,
    local_os: &str,
) -> Result<SyncReport, MemoryError> {
    let (host_episodic, host_tasks, host_telemetry, host_habits, host_baselines) =
        store.export_all()?;
    let maybe_vault = read_vault_snapshot(vault_path)?;

    let mut report = SyncReport {
        vault_existed: maybe_vault.is_some(),
        ..Default::default()
    };

    let mut merged_episodic: BTreeMap<String, EpisodicMemory> = host_episodic
        .into_iter()
        .map(|rec| (rec.id.clone(), rec))
        .collect();
    let mut merged_tasks: BTreeMap<String, TaskRecord> = host_tasks
        .into_iter()
        .map(|rec| (rec.id.clone(), rec))
        .collect();
    let mut merged_telemetry: BTreeMap<String, BehaviorTelemetry> = host_telemetry
        .into_iter()
        .map(|rec| (rec.id.clone(), rec))
        .collect();
    let mut merged_habits: BTreeMap<String, HabitScore> = host_habits
        .into_iter()
        .map(|rec| (rec.id.clone(), rec))
        .collect();
    let mut merged_baselines: BTreeMap<String, SecurityBaseline> = host_baselines
        .into_iter()
        .map(|rec| (rec.exe_sha256.clone(), rec))
        .collect();

    let mut host_episodic_updates = Vec::new();
    let mut host_task_updates = Vec::new();
    let mut host_telemetry_updates = Vec::new();
    let mut host_habit_updates = Vec::new();
    let mut host_baseline_updates = Vec::new();

    if let Some(snapshot) = maybe_vault {
        if snapshot.schema_version != 1 && snapshot.schema_version != VAULT_SCHEMA_VERSION {
            return Err(MemoryError::InvalidSnapshot(format!(
                "unsupported vault schema_version {} (expected 1 or {})",
                snapshot.schema_version, VAULT_SCHEMA_VERSION
            )));
        }

        // 1. Reconcile episodic_memory by `updated_at` UTC timestamp
        for v_rec in snapshot.episodic_memories {
            validate_embedding(&v_rec.embedding)?;
            let incoming = EpisodicMemory {
                id: v_rec.id,
                timestamp: v_rec.timestamp,
                os_source: v_rec.os_source,
                summary: v_rec.summary,
                embedding: v_rec.embedding,
                updated_at: v_rec.updated_at,
            };

            match merged_episodic.get(&incoming.id) {
                Some(existing) => {
                    if incoming.updated_at > existing.updated_at {
                        report.conflicts_vault_won += 1;
                        report.episodic_pulled_from_vault += 1;
                        host_episodic_updates.push(incoming.clone());
                        merged_episodic.insert(incoming.id.clone(), incoming);
                    } else if existing.updated_at > incoming.updated_at {
                        report.conflicts_host_won += 1;
                    }
                }
                None => {
                    report.episodic_pulled_from_vault += 1;
                    host_episodic_updates.push(incoming.clone());
                    merged_episodic.insert(incoming.id.clone(), incoming);
                }
            }
        }

        // 2. Reconcile task_ledger by `updated_at` UTC timestamp
        for v_task in snapshot.task_ledger {
            let incoming = TaskRecord {
                id: v_task.id,
                title: v_task.title,
                due_timestamp: v_task.due_timestamp,
                priority: v_task.priority,
                status: v_task.status,
                learned_best_hour: v_task.learned_best_hour,
                updated_at: v_task.updated_at,
            };

            match merged_tasks.get(&incoming.id) {
                Some(existing) => {
                    if incoming.updated_at > existing.updated_at {
                        report.conflicts_vault_won += 1;
                        report.tasks_pulled_from_vault += 1;
                        host_task_updates.push(incoming.clone());
                        merged_tasks.insert(incoming.id.clone(), incoming);
                    } else if existing.updated_at > incoming.updated_at {
                        report.conflicts_host_won += 1;
                    }
                }
                None => {
                    report.tasks_pulled_from_vault += 1;
                    host_task_updates.push(incoming.clone());
                    merged_tasks.insert(incoming.id.clone(), incoming);
                }
            }
        }

        // 3. Reconcile behavior_telemetry by `id` (newer `recorded_at` wins if duplicate ID)
        for v_tel in snapshot.behavior_telemetry {
            let incoming = BehaviorTelemetry {
                id: v_tel.id,
                window_class: v_tel.window_class,
                app_name: v_tel.app_name,
                duration_sec: v_tel.duration_sec,
                productive_score: v_tel.productive_score,
                recorded_at: v_tel.recorded_at,
            };

            match merged_telemetry.get(&incoming.id) {
                Some(existing) => {
                    if incoming.recorded_at > existing.recorded_at {
                        report.conflicts_vault_won += 1;
                        report.telemetry_pulled_from_vault += 1;
                        host_telemetry_updates.push(incoming.clone());
                        merged_telemetry.insert(incoming.id.clone(), incoming);
                    } else if existing.recorded_at > incoming.recorded_at {
                        report.conflicts_host_won += 1;
                    }
                }
                None => {
                    report.telemetry_pulled_from_vault += 1;
                    host_telemetry_updates.push(incoming.clone());
                    merged_telemetry.insert(incoming.id.clone(), incoming);
                }
            }
        }

        // 4. Reconcile habit_scores by `updated_at` UTC timestamp
        for v_habit in snapshot.habit_scores {
            let incoming = HabitScore {
                id: v_habit.id,
                hour_of_day: v_habit.hour_of_day,
                app_name: v_habit.app_name,
                ema_productivity: v_habit.ema_productivity,
                sample_count: v_habit.sample_count,
                updated_at: v_habit.updated_at,
            };

            match merged_habits.get(&incoming.id) {
                Some(existing) => {
                    if incoming.updated_at > existing.updated_at {
                        report.conflicts_vault_won += 1;
                        report.habits_pulled_from_vault += 1;
                        host_habit_updates.push(incoming.clone());
                        merged_habits.insert(incoming.id.clone(), incoming);
                    } else if existing.updated_at > incoming.updated_at {
                        report.conflicts_host_won += 1;
                    }
                }
                None => {
                    report.habits_pulled_from_vault += 1;
                    host_habit_updates.push(incoming.clone());
                    merged_habits.insert(incoming.id.clone(), incoming);
                }
            }
        }

        // 5. Reconcile security_baselines by `exe_sha256` & `updated_at`
        for v_sec in snapshot.security_baselines {
            let incoming = SecurityBaseline {
                exe_sha256: v_sec.exe_sha256,
                app_name: v_sec.app_name,
                exe_path: v_sec.exe_path,
                os_source: v_sec.os_source,
                provenance_verified: v_sec.provenance_verified,
                provenance_reason: v_sec.provenance_reason,
                risk_score: v_sec.risk_score,
                max_section_entropy: v_sec.max_section_entropy,
                suspicious_import_count: v_sec.suspicious_import_count,
                last_seen_at: v_sec.last_seen_at,
                updated_at: v_sec.updated_at,
            };

            match merged_baselines.get(&incoming.exe_sha256) {
                Some(existing) => {
                    if incoming.updated_at > existing.updated_at {
                        report.conflicts_vault_won += 1;
                        report.security_pulled_from_vault += 1;
                        host_baseline_updates.push(incoming.clone());
                        merged_baselines.insert(incoming.exe_sha256.clone(), incoming);
                    } else if existing.updated_at > incoming.updated_at {
                        report.conflicts_host_won += 1;
                    }
                }
                None => {
                    report.security_pulled_from_vault += 1;
                    host_baseline_updates.push(incoming.clone());
                    merged_baselines.insert(incoming.exe_sha256.clone(), incoming);
                }
            }
        }
    }

    store.apply_reconciled_writes(
        &host_episodic_updates,
        &host_task_updates,
        &host_telemetry_updates,
        &host_habit_updates,
        &host_baseline_updates,
    )?;

    report.episodic_kept_from_host =
        merged_episodic.len().saturating_sub(report.episodic_pulled_from_vault);
    report.tasks_kept_from_host =
        merged_tasks.len().saturating_sub(report.tasks_pulled_from_vault);
    report.telemetry_kept_from_host =
        merged_telemetry.len().saturating_sub(report.telemetry_pulled_from_vault);
    report.habits_kept_from_host =
        merged_habits.len().saturating_sub(report.habits_pulled_from_vault);
    report.security_kept_from_host =
        merged_baselines.len().saturating_sub(report.security_pulled_from_vault);
    report.total_vault_records_written = merged_episodic.len()
        + merged_tasks.len()
        + merged_telemetry.len()
        + merged_habits.len()
        + merged_baselines.len();

    let out_snapshot = VaultSnapshot {
        schema_version: VAULT_SCHEMA_VERSION,
        exported_at: now_utc_ms(),
        source_os: local_os.to_string(),
        episodic_memories: merged_episodic
            .into_values()
            .map(|r| EpisodicMemoryRecord {
                id: r.id,
                timestamp: r.timestamp,
                os_source: r.os_source,
                summary: r.summary,
                embedding: r.embedding,
                updated_at: r.updated_at,
            })
            .collect(),
        task_ledger: merged_tasks
            .into_values()
            .map(|t| TaskLedgerRecord {
                id: t.id,
                title: t.title,
                due_timestamp: t.due_timestamp,
                priority: t.priority,
                status: t.status,
                learned_best_hour: t.learned_best_hour,
                updated_at: t.updated_at,
            })
            .collect(),
        behavior_telemetry: merged_telemetry
            .into_values()
            .map(|b| BehaviorTelemetryRecord {
                id: b.id,
                window_class: b.window_class,
                app_name: b.app_name,
                duration_sec: b.duration_sec,
                productive_score: b.productive_score,
                recorded_at: b.recorded_at,
            })
            .collect(),
        habit_scores: merged_habits
            .into_values()
            .map(|h| HabitScoreRecord {
                id: h.id,
                hour_of_day: h.hour_of_day,
                app_name: h.app_name,
                ema_productivity: h.ema_productivity,
                sample_count: h.sample_count,
                updated_at: h.updated_at,
            })
            .collect(),
        security_baselines: merged_baselines
            .into_values()
            .map(|s| SecurityBaselineRecord {
                exe_sha256: s.exe_sha256,
                app_name: s.app_name,
                exe_path: s.exe_path,
                os_source: s.os_source,
                provenance_verified: s.provenance_verified,
                provenance_reason: s.provenance_reason,
                risk_score: s.risk_score,
                max_section_entropy: s.max_section_entropy,
                suspicious_import_count: s.suspicious_import_count,
                last_seen_at: s.last_seen_at,
                updated_at: s.updated_at,
            })
            .collect(),
    };

    write_vault_snapshot(vault_path, &out_snapshot)?;
    Ok(report)
}

/// Flushes updated state to `vault_sync.bin.zst` safely via bidirectional merge
/// so concurrent/newer records on the USB drive are never overwritten blindly.
pub fn flush_store_to_vault(
    store: &mut MemoryStore,
    vault_path: &Path,
    local_os: &str,
) -> Result<SyncReport, MemoryError> {
    reconcile_with_vault(store, vault_path, local_os)
}
