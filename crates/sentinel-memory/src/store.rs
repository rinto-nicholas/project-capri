use std::path::Path;
use std::sync::Once;

use rusqlite::{params, Connection, OptionalExtension};
use sentinel_proto::EMBEDDING_DIM;
use sqlite_vec::sqlite3_vec_init;
use uuid::Uuid;
use zerocopy::IntoBytes;

use crate::embedding::{embed_text_384, validate_embedding};
use crate::error::MemoryError;
use crate::models::{
    now_utc_ms, BehaviorTelemetry, EpisodicMemory, EpisodicSearchHit, HabitScore,
    SecurityBaseline, TaskRecord,
};

static REGISTER_SQLITE_VEC: Once = Once::new();

/// Registers `sqlite-vec` globally as a SQLite auto-extension once per process.
pub fn ensure_sqlite_vec_registered() {
    REGISTER_SQLITE_VEC.call_once(|| unsafe {
        #[allow(clippy::missing_transmute_annotations)]
        rusqlite::ffi::sqlite3_auto_extension(Some(std::mem::transmute(
            sqlite3_vec_init as *const (),
        )));
    });
}

/// Persistent SQLite + `sqlite-vec` storage engine for Sentinel Core.
pub struct MemoryStore {
    conn: Connection,
}

impl MemoryStore {
    /// Opens (or creates) the SQLite database at `path`, creates parent directories if needed,
    /// ensures `sqlite-vec` is loaded, and initializes the Phase 1 schema.
    pub fn open(path: &Path) -> Result<Self, MemoryError> {
        ensure_sqlite_vec_registered();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        let store = Self { conn };
        store.configure_pragmas(false)?;
        store.init_schema()?;
        Ok(store)
    }

    /// Opens an in-memory SQLite + `sqlite-vec` database (primarily for tests).
    pub fn open_in_memory() -> Result<Self, MemoryError> {
        ensure_sqlite_vec_registered();
        let conn = Connection::open_in_memory()?;
        let store = Self { conn };
        store.configure_pragmas(true)?;
        store.init_schema()?;
        Ok(store)
    }

    fn configure_pragmas(&self, in_memory: bool) -> Result<(), MemoryError> {
        // Keep SQLite temporary tables and sort buffers strictly in RAM; never touch host /tmp or %TEMP%.
        self.conn.execute_batch(
            "
            PRAGMA foreign_keys = ON;
            PRAGMA temp_store = MEMORY;
            PRAGMA busy_timeout = 5000;
            ",
        )?;

        if !in_memory {
            self.conn.execute_batch(
                "
                PRAGMA journal_mode = WAL;
                PRAGMA synchronous = NORMAL;
                ",
            )?;
        }
        Ok(())
    }

    fn init_schema(&self) -> Result<(), MemoryError> {
        let schema_sql = format!(
            "
            CREATE TABLE IF NOT EXISTS episodic_memory (
                id TEXT PRIMARY KEY,
                timestamp INTEGER NOT NULL,
                os_source TEXT NOT NULL,
                summary TEXT NOT NULL,
                embedding BLOB NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS episodic_memory_vec USING vec0(
                embedding float[{dim}]
            );

            CREATE TABLE IF NOT EXISTS task_ledger (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                due_timestamp INTEGER,
                priority INTEGER NOT NULL DEFAULT 2,
                status TEXT NOT NULL DEFAULT 'pending',
                learned_best_hour INTEGER,
                updated_at INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_task_ledger_title
                ON task_ledger(title);

            CREATE INDEX IF NOT EXISTS idx_task_ledger_status
                ON task_ledger(status);

            CREATE TABLE IF NOT EXISTS behavior_telemetry (
                id TEXT PRIMARY KEY,
                window_class TEXT NOT NULL,
                app_name TEXT NOT NULL,
                duration_sec INTEGER NOT NULL,
                productive_score REAL NOT NULL,
                recorded_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS habit_scores (
                id TEXT PRIMARY KEY,
                hour_of_day INTEGER NOT NULL,
                app_name TEXT NOT NULL,
                ema_productivity REAL NOT NULL,
                sample_count INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_habit_scores_hour
                ON habit_scores(hour_of_day);

            CREATE TABLE IF NOT EXISTS security_baselines (
                exe_sha256 TEXT PRIMARY KEY,
                app_name TEXT NOT NULL,
                exe_path TEXT NOT NULL,
                os_source TEXT NOT NULL,
                provenance_verified INTEGER NOT NULL,
                provenance_reason TEXT NOT NULL,
                risk_score REAL NOT NULL,
                max_section_entropy REAL NOT NULL,
                suspicious_import_count INTEGER NOT NULL,
                last_seen_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            ",
            dim = EMBEDDING_DIM
        );
        self.conn.execute_batch(&schema_sql)?;
        Ok(())
    }

    /// Returns `(sqlite_version, vec_version)` for diagnostics.
    pub fn versions(&self) -> Result<(String, String), MemoryError> {
        let res = self.conn.query_row(
            "SELECT sqlite_version(), vec_version()",
            [],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )?;
        Ok(res)
    }

    /// Inserts a new episodic memory, computing a 384-dim embedding automatically if `None`.
    pub fn insert_episodic_memory(
        &mut self,
        os_source: &str,
        summary: &str,
        embedding: Option<Vec<f32>>,
        timestamp_ms: Option<i64>,
    ) -> Result<EpisodicMemory, MemoryError> {
        let now = now_utc_ms();
        let ts = timestamp_ms.unwrap_or(now);
        let emb = embedding.unwrap_or_else(|| embed_text_384(summary));
        validate_embedding(&emb)?;

        let record = EpisodicMemory {
            id: Uuid::new_v4().to_string(),
            timestamp: ts,
            os_source: os_source.to_string(),
            summary: summary.to_string(),
            embedding: emb,
            updated_at: now,
        };
        self.upsert_episodic_record(&record)?;
        Ok(record)
    }

    /// Inserts or updates an `EpisodicMemory` row and refreshes its `vec0` index entry.
    pub fn upsert_episodic_record(&mut self, record: &EpisodicMemory) -> Result<(), MemoryError> {
        validate_embedding(&record.embedding)?;
        let tx = self.conn.transaction()?;
        upsert_episodic_in_tx(&tx, record)?;
        tx.commit()?;
        Ok(())
    }

    /// Performs a 384-dim KNN search over `episodic_memory_vec` using `sqlite-vec`.
    pub fn search_episodic_memory(
        &self,
        query_text: &str,
        top_k: usize,
    ) -> Result<Vec<EpisodicSearchHit>, MemoryError> {
        if top_k == 0 {
            return Ok(Vec::new());
        }

        let total_rows: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM episodic_memory", [], |r| r.get(0))?;
        if total_rows == 0 {
            return Ok(Vec::new());
        }

        let k = (top_k as i64).min(total_rows);
        let query_vec = embed_text_384(query_text);
        let query_bytes = query_vec.as_slice().as_bytes();

        let mut stmt = self.conn.prepare(
            "
            WITH knn_matches AS (
                SELECT rowid, distance
                FROM episodic_memory_vec
                WHERE embedding MATCH ?1 AND k = ?2
            )
            SELECT
                e.id,
                e.timestamp,
                e.os_source,
                e.summary,
                e.updated_at,
                m.distance
            FROM knn_matches m
            INNER JOIN episodic_memory e ON e.rowid = m.rowid
            ORDER BY m.distance ASC
            ",
        )?;

        let rows = stmt.query_map(params![query_bytes, k], |row| {
            Ok(EpisodicSearchHit {
                id: row.get(0)?,
                timestamp: row.get(1)?,
                os_source: row.get(2)?,
                summary: row.get(3)?,
                updated_at: row.get(4)?,
                distance: row.get(5)?,
            })
        })?;

        let mut hits = Vec::new();
        for hit in rows {
            hits.push(hit?);
        }
        Ok(hits)
    }

    /// Upserts a task by case-insensitive `title` (updating `due_timestamp`, `priority`,
    /// optional `status`, optional `learned_best_hour`, and `updated_at`), or creates a new UUID task.
    pub fn upsert_task(
        &mut self,
        title: &str,
        due_timestamp: Option<i64>,
        priority: i32,
        status: Option<&str>,
        learned_best_hour: Option<i32>,
    ) -> Result<TaskRecord, MemoryError> {
        let existing: Option<(String, String, Option<i32>)> = self
            .conn
            .query_row(
                "SELECT id, status, learned_best_hour FROM task_ledger WHERE LOWER(title) = LOWER(?1) LIMIT 1",
                params![title.trim()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;

        let now = now_utc_ms();
        let record = match existing {
            Some((id, old_status, old_hour)) => TaskRecord {
                id,
                title: title.trim().to_string(),
                due_timestamp,
                priority,
                status: status.unwrap_or(&old_status).to_string(),
                learned_best_hour: learned_best_hour.or(old_hour),
                updated_at: now,
            },
            None => TaskRecord {
                id: Uuid::new_v4().to_string(),
                title: title.trim().to_string(),
                due_timestamp,
                priority,
                status: status.unwrap_or("pending").to_string(),
                learned_best_hour,
                updated_at: now,
            },
        };

        self.upsert_task_record(&record)?;
        Ok(record)
    }

    /// Inserts or updates a `TaskRecord` directly by its `id`.
    pub fn upsert_task_record(&mut self, record: &TaskRecord) -> Result<(), MemoryError> {
        let tx = self.conn.transaction()?;
        upsert_task_in_tx(&tx, record)?;
        tx.commit()?;
        Ok(())
    }

    /// Queries `task_ledger`, optionally filtering by `status` (e.g., `"pending"`, `"completed"`).
    /// Passing `None` or `"all"` returns all tasks ordered by priority descending, then due timestamp.
    pub fn query_schedule(
        &self,
        filter_status: Option<&str>,
    ) -> Result<Vec<TaskRecord>, MemoryError> {
        let normalized_filter = filter_status
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"));

        let mut results = Vec::new();
        match normalized_filter {
            Some(status) => {
                let mut stmt = self.conn.prepare(
                    "
                    SELECT id, title, due_timestamp, priority, status, learned_best_hour, updated_at
                    FROM task_ledger
                    WHERE LOWER(status) = LOWER(?1)
                    ORDER BY priority DESC, COALESCE(due_timestamp, 9223372036854775807) ASC, updated_at DESC
                    ",
                )?;
                let rows = stmt.query_map(params![status], map_task_row)?;
                for row in rows {
                    results.push(row?);
                }
            }
            None => {
                let mut stmt = self.conn.prepare(
                    "
                    SELECT id, title, due_timestamp, priority, status, learned_best_hour, updated_at
                    FROM task_ledger
                    ORDER BY priority DESC, COALESCE(due_timestamp, 9223372036854775807) ASC, updated_at DESC
                    ",
                )?;
                let rows = stmt.query_map([], map_task_row)?;
                for row in rows {
                    results.push(row?);
                }
            }
        }
        Ok(results)
    }

    /// Records a single window/application behavior telemetry sample.
    pub fn record_telemetry(
        &mut self,
        window_class: &str,
        app_name: &str,
        duration_sec: i64,
        productive_score: f64,
        recorded_at_ms: Option<i64>,
    ) -> Result<BehaviorTelemetry, MemoryError> {
        let record = BehaviorTelemetry {
            id: Uuid::new_v4().to_string(),
            window_class: window_class.to_string(),
            app_name: app_name.to_string(),
            duration_sec,
            productive_score,
            recorded_at: recorded_at_ms.unwrap_or_else(now_utc_ms),
        };
        let tx = self.conn.transaction()?;
        upsert_telemetry_in_tx(&tx, &record)?;
        tx.commit()?;
        Ok(record)
    }

    /// Inserts or updates a `BehaviorTelemetry` row directly by its `id`.
    pub fn upsert_telemetry_record(
        &mut self,
        record: &BehaviorTelemetry,
    ) -> Result<(), MemoryError> {
        let tx = self.conn.transaction()?;
        upsert_telemetry_in_tx(&tx, record)?;
        tx.commit()?;
        Ok(())
    }

    /// Retrieves an existing `HabitScore` for `(hour_of_day, app_name)`.
    pub fn get_habit_score(
        &self,
        hour_of_day: i32,
        app_name: &str,
    ) -> Result<Option<HabitScore>, MemoryError> {
        let id = HabitScore::canonical_id(hour_of_day, app_name);
        self.conn
            .query_row(
                "SELECT id, hour_of_day, app_name, ema_productivity, sample_count, updated_at
                 FROM habit_scores WHERE id = ?1",
                params![id],
                map_habit_row,
            )
            .optional()
            .map_err(MemoryError::from)
    }

    /// Inserts or updates a `HabitScore` record.
    pub fn upsert_habit_score(&mut self, record: &HabitScore) -> Result<(), MemoryError> {
        let tx = self.conn.transaction()?;
        upsert_habit_in_tx(&tx, record)?;
        tx.commit()?;
        Ok(())
    }

    /// Returns the top `top_n` learned `(hour_of_day, app_name)` productivity insights.
    pub fn query_top_habit_insights(&self, top_n: usize) -> Result<Vec<HabitScore>, MemoryError> {
        if top_n == 0 {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "
            SELECT id, hour_of_day, app_name, ema_productivity, sample_count, updated_at
            FROM habit_scores
            ORDER BY ema_productivity DESC, sample_count DESC, hour_of_day ASC
            LIMIT ?1
            ",
        )?;
        let rows = stmt.query_map(params![top_n as i64], map_habit_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Computes the overall highest-productivity hour from `habit_scores` and propagates it
    /// to active (`pending` / `in_progress`) tasks in `task_ledger`.
    pub fn update_best_hours_from_habits(&mut self) -> Result<Option<i32>, MemoryError> {
        let best_hour: Option<i32> = self
            .conn
            .query_row(
                "
                SELECT hour_of_day
                FROM habit_scores
                GROUP BY hour_of_day
                ORDER BY (SUM(ema_productivity * sample_count) / SUM(sample_count)) DESC,
                         SUM(sample_count) DESC,
                         hour_of_day ASC
                LIMIT 1
                ",
                [],
                |row| row.get(0),
            )
            .optional()?;

        if let Some(hour) = best_hour {
            let now = now_utc_ms();
            self.conn.execute(
                "
                UPDATE task_ledger
                SET learned_best_hour = ?1, updated_at = ?2
                WHERE status IN ('pending', 'in_progress')
                  AND (learned_best_hour IS NULL OR learned_best_hour != ?1)
                ",
                params![hour, now],
            )?;
        }

        Ok(best_hour)
    }

    /// Inserts or updates a `SecurityBaseline` record keyed by `exe_sha256`.
    pub fn upsert_security_baseline(
        &mut self,
        record: &SecurityBaseline,
    ) -> Result<(), MemoryError> {
        let tx = self.conn.transaction()?;
        upsert_security_in_tx(&tx, record)?;
        tx.commit()?;
        Ok(())
    }

    /// Lists all persisted security baseline hashes ordered by risk score descending.
    pub fn list_security_baselines(&self) -> Result<Vec<SecurityBaseline>, MemoryError> {
        let mut stmt = self.conn.prepare(
            "
            SELECT exe_sha256, app_name, exe_path, os_source, provenance_verified,
                   provenance_reason, risk_score, max_section_entropy,
                   suspicious_import_count, last_seen_at, updated_at
            FROM security_baselines
            ORDER BY risk_score DESC, last_seen_at DESC
            ",
        )?;
        let rows = stmt.query_map([], map_security_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Exports all rows from all five tables (`episodic_memory`, `task_ledger`,
    /// `behavior_telemetry`, `habit_scores`, `security_baselines`).
    #[allow(clippy::type_complexity)]
    pub fn export_all(
        &self,
    ) -> Result<
        (
            Vec<EpisodicMemory>,
            Vec<TaskRecord>,
            Vec<BehaviorTelemetry>,
            Vec<HabitScore>,
            Vec<SecurityBaseline>,
        ),
        MemoryError,
    > {
        let mut episodic = Vec::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT id, timestamp, os_source, summary, embedding, updated_at FROM episodic_memory ORDER BY timestamp ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                let blob: Vec<u8> = row.get(4)?;
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    blob,
                    row.get::<_, i64>(5)?,
                ))
            })?;
            for row in rows {
                let (id, timestamp, os_source, summary, blob, updated_at) = row?;
                let embedding = bytes_to_f32_vec(&blob)?;
                episodic.push(EpisodicMemory {
                    id,
                    timestamp,
                    os_source,
                    summary,
                    embedding,
                    updated_at,
                });
            }
        }

        let tasks = self.query_schedule(None)?;

        let mut telemetry = Vec::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT id, window_class, app_name, duration_sec, productive_score, recorded_at FROM behavior_telemetry ORDER BY recorded_at ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(BehaviorTelemetry {
                    id: row.get(0)?,
                    window_class: row.get(1)?,
                    app_name: row.get(2)?,
                    duration_sec: row.get(3)?,
                    productive_score: row.get(4)?,
                    recorded_at: row.get(5)?,
                })
            })?;
            for row in rows {
                telemetry.push(row?);
            }
        }

        let habits = {
            let mut stmt = self.conn.prepare(
                "SELECT id, hour_of_day, app_name, ema_productivity, sample_count, updated_at FROM habit_scores ORDER BY id ASC",
            )?;
            let rows = stmt.query_map([], map_habit_row)?;
            let mut list = Vec::new();
            for row in rows {
                list.push(row?);
            }
            list
        };

        let baselines = self.list_security_baselines()?;

        Ok((episodic, tasks, telemetry, habits, baselines))
    }

    /// Applies a batch of reconciled rows inside a single atomic SQLite transaction.
    pub(crate) fn apply_reconciled_writes(
        &mut self,
        episodic: &[EpisodicMemory],
        tasks: &[TaskRecord],
        telemetry: &[BehaviorTelemetry],
        habits: &[HabitScore],
        baselines: &[SecurityBaseline],
    ) -> Result<(), MemoryError> {
        if episodic.is_empty()
            && tasks.is_empty()
            && telemetry.is_empty()
            && habits.is_empty()
            && baselines.is_empty()
        {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        for rec in episodic {
            upsert_episodic_in_tx(&tx, rec)?;
        }
        for task in tasks {
            upsert_task_in_tx(&tx, task)?;
        }
        for tel in telemetry {
            upsert_telemetry_in_tx(&tx, tel)?;
        }
        for habit in habits {
            upsert_habit_in_tx(&tx, habit)?;
        }
        for sec in baselines {
            upsert_security_in_tx(&tx, sec)?;
        }
        tx.commit()?;
        Ok(())
    }
}

fn map_task_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskRecord> {
    Ok(TaskRecord {
        id: row.get(0)?,
        title: row.get(1)?,
        due_timestamp: row.get(2)?,
        priority: row.get(3)?,
        status: row.get(4)?,
        learned_best_hour: row.get(5)?,
        updated_at: row.get(6)?,
    })
}

fn upsert_episodic_in_tx(
    tx: &rusqlite::Transaction<'_>,
    record: &EpisodicMemory,
) -> Result<(), MemoryError> {
    validate_embedding(&record.embedding)?;
    let emb_bytes = record.embedding.as_slice().as_bytes();

    tx.execute(
        "
        INSERT INTO episodic_memory (id, timestamp, os_source, summary, embedding, updated_at)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6)
        ON CONFLICT(id) DO UPDATE SET
            timestamp = excluded.timestamp,
            os_source = excluded.os_source,
            summary = excluded.summary,
            embedding = excluded.embedding,
            updated_at = excluded.updated_at
        ",
        params![
            record.id,
            record.timestamp,
            record.os_source,
            record.summary,
            emb_bytes,
            record.updated_at,
        ],
    )?;

    let rowid: i64 = tx.query_row(
        "SELECT rowid FROM episodic_memory WHERE id = ?1",
        params![record.id],
        |row| row.get(0),
    )?;

    // vec0 tables do not support ON CONFLICT; delete+insert inside the same transaction is atomic.
    tx.execute(
        "DELETE FROM episodic_memory_vec WHERE rowid = ?1",
        params![rowid],
    )?;
    tx.execute(
        "INSERT INTO episodic_memory_vec (rowid, embedding) VALUES (?1, ?2)",
        params![rowid, emb_bytes],
    )?;

    Ok(())
}

fn upsert_task_in_tx(
    tx: &rusqlite::Transaction<'_>,
    record: &TaskRecord,
) -> Result<(), MemoryError> {
    tx.execute(
        "
        INSERT INTO task_ledger (id, title, due_timestamp, priority, status, learned_best_hour, updated_at)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
        ON CONFLICT(id) DO UPDATE SET
            title = excluded.title,
            due_timestamp = excluded.due_timestamp,
            priority = excluded.priority,
            status = excluded.status,
            learned_best_hour = excluded.learned_best_hour,
            updated_at = excluded.updated_at
        ",
        params![
            record.id,
            record.title,
            record.due_timestamp,
            record.priority,
            record.status,
            record.learned_best_hour,
            record.updated_at,
        ],
    )?;
    Ok(())
}

fn upsert_telemetry_in_tx(
    tx: &rusqlite::Transaction<'_>,
    record: &BehaviorTelemetry,
) -> Result<(), MemoryError> {
    tx.execute(
        "
        INSERT INTO behavior_telemetry (id, window_class, app_name, duration_sec, productive_score, recorded_at)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6)
        ON CONFLICT(id) DO UPDATE SET
            window_class = excluded.window_class,
            app_name = excluded.app_name,
            duration_sec = excluded.duration_sec,
            productive_score = excluded.productive_score,
            recorded_at = excluded.recorded_at
        ",
        params![
            record.id,
            record.window_class,
            record.app_name,
            record.duration_sec,
            record.productive_score,
            record.recorded_at,
        ],
    )?;
    Ok(())
}

fn map_habit_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<HabitScore> {
    let count: i64 = row.get(4)?;
    Ok(HabitScore {
        id: row.get(0)?,
        hour_of_day: row.get(1)?,
        app_name: row.get(2)?,
        ema_productivity: row.get(3)?,
        sample_count: count.max(0) as u64,
        updated_at: row.get(5)?,
    })
}

fn upsert_habit_in_tx(
    tx: &rusqlite::Transaction<'_>,
    record: &HabitScore,
) -> Result<(), MemoryError> {
    tx.execute(
        "
        INSERT INTO habit_scores (id, hour_of_day, app_name, ema_productivity, sample_count, updated_at)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6)
        ON CONFLICT(id) DO UPDATE SET
            hour_of_day = excluded.hour_of_day,
            app_name = excluded.app_name,
            ema_productivity = excluded.ema_productivity,
            sample_count = excluded.sample_count,
            updated_at = excluded.updated_at
        ",
        params![
            record.id,
            record.hour_of_day,
            record.app_name,
            record.ema_productivity,
            record.sample_count as i64,
            record.updated_at,
        ],
    )?;
    Ok(())
}

fn map_security_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SecurityBaseline> {
    let verified: i64 = row.get(4)?;
    let suspicious_count: i64 = row.get(8)?;
    Ok(SecurityBaseline {
        exe_sha256: row.get(0)?,
        app_name: row.get(1)?,
        exe_path: row.get(2)?,
        os_source: row.get(3)?,
        provenance_verified: verified != 0,
        provenance_reason: row.get(5)?,
        risk_score: row.get(6)?,
        max_section_entropy: row.get(7)?,
        suspicious_import_count: suspicious_count.max(0) as u32,
        last_seen_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn upsert_security_in_tx(
    tx: &rusqlite::Transaction<'_>,
    record: &SecurityBaseline,
) -> Result<(), MemoryError> {
    tx.execute(
        "
        INSERT INTO security_baselines (
            exe_sha256, app_name, exe_path, os_source, provenance_verified,
            provenance_reason, risk_score, max_section_entropy,
            suspicious_import_count, last_seen_at, updated_at
        )
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
        ON CONFLICT(exe_sha256) DO UPDATE SET
            app_name = excluded.app_name,
            exe_path = excluded.exe_path,
            os_source = excluded.os_source,
            provenance_verified = excluded.provenance_verified,
            provenance_reason = excluded.provenance_reason,
            risk_score = excluded.risk_score,
            max_section_entropy = excluded.max_section_entropy,
            suspicious_import_count = excluded.suspicious_import_count,
            last_seen_at = excluded.last_seen_at,
            updated_at = excluded.updated_at
        ",
        params![
            record.exe_sha256,
            record.app_name,
            record.exe_path,
            record.os_source,
            if record.provenance_verified { 1i64 } else { 0i64 },
            record.provenance_reason,
            record.risk_score,
            record.max_section_entropy,
            record.suspicious_import_count as i64,
            record.last_seen_at,
            record.updated_at,
        ],
    )?;
    Ok(())
}

fn bytes_to_f32_vec(bytes: &[u8]) -> Result<Vec<f32>, MemoryError> {
    let expected_bytes = EMBEDDING_DIM * std::mem::size_of::<f32>();
    if bytes.len() != expected_bytes {
        return Err(MemoryError::InvalidEmbeddingDimension {
            expected: EMBEDDING_DIM,
            actual: bytes.len() / std::mem::size_of::<f32>(),
        });
    }
    let floats: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect();
    validate_embedding(&floats)?;
    Ok(floats)
}
