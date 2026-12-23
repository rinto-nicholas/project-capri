use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use clap::Parser;
use sentinel_cli::fast_router::DEFAULT_IPC_PORT;
use sentinel_cli::ipc::{IpcServerHandle, SharedBrainContext};
use sentinel_cli::llm::InferenceEngine;
use sentinel_cli::signals::ShutdownGuard;
use sentinel_cli::tools::{execute_tool_call, parse_tool_call, ToolCallRequest};
use sentinel_memory::{
    current_os_tag, format_utc_ms, reconcile_with_vault, resolve_host_db_path,
    resolve_portable_model_path, resolve_usb_vault_path, MemoryStore,
};
use sentinel_observer::{ObserverHandle, DEFAULT_SAMPLE_INTERVAL_SECS};

#[cfg(feature = "llm")]
use sentinel_cli::llm::{LlamaConfig, LlamaCppEngine};

const DEFAULT_MODEL_FILENAME: &str = "qwen2.5-3b-instruct-q4_k_m.gguf";

#[derive(Debug, Parser)]
#[command(
    name = "sentinel-cli",
    version,
    about = "Sentinel Core: Portable Memory + Fast Intent Router + Telemetry + Security + Local LLM"
)]
struct Cli {
    /// Reconcile host SQLite store bidirectionally with ./usb_vault/vault_sync.bin.zst on startup.
    #[arg(long)]
    resume: bool,

    /// Path to quantized GGUF weights (defaults to <exe_dir>/models/qwen2.5-3b-instruct-q4_k_m.gguf).
    #[arg(long)]
    model: Option<PathBuf>,

    /// Override host SQLite database path (defaults to OS-native LocalAppData / XDG share path).
    #[arg(long)]
    db_path: Option<PathBuf>,

    /// Override portable USB sync archive path (defaults to <exe_dir>/usb_vault/vault_sync.bin.zst).
    #[arg(long)]
    vault_path: Option<PathBuf>,

    /// Context window size in tokens.
    #[arg(long, default_value_t = 4096)]
    ctx_size: u32,

    /// Number of transformer layers to offload to GPU (0 = pure RAM/CPU).
    #[arg(long, default_value_t = 0)]
    gpu_layers: u32,

    /// Maximum tokens generated per turn.
    #[arg(long, default_value_t = 512)]
    max_tokens: u32,

    /// Sampling temperature (0.0 = greedy deterministic).
    #[arg(long, default_value_t = 0.2)]
    temperature: f32,

    /// Run a single non-interactive prompt and exit after flushing vault state.
    #[arg(long)]
    prompt: Option<String>,

    /// Start without loading GGUF model weights (allows Tier-1 router, /tasks, /memories, /habits, /audit, /tool, /sync).
    #[arg(long)]
    memory_only: bool,

    /// Disable the 30-second background telemetry & habit-learning thread.
    #[arg(long)]
    no_observer: bool,

    /// Enable in-RAM Voice I/O mode (Whisper STT + OS native TTS).
    #[arg(long)]
    voice: bool,

    /// Loopback TCP port for sentinel-overlay NDJSON IPC (default: 47821).
    #[arg(long, default_value_t = DEFAULT_IPC_PORT)]
    ipc_port: u16,

    /// Disable the loopback IPC server for sentinel-overlay.
    #[arg(long)]
    no_ipc: bool,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let os_tag = current_os_tag().to_string();

    let db_path = match cli.db_path.as_ref() {
        Some(p) => p.clone(),
        None => resolve_host_db_path()?,
    };
    let vault_path = match cli.vault_path.as_ref() {
        Some(p) => p.clone(),
        None => resolve_usb_vault_path()?,
    };
    let model_path = match cli.model.as_ref() {
        Some(p) => p.clone(),
        None => resolve_portable_model_path(DEFAULT_MODEL_FILENAME)?,
    };

    let mut store = MemoryStore::open(&db_path)?;
    let (sqlite_ver, vec_ver) = store.versions()?;
    println!(
        "[sentinel] host={} db={} (sqlite={}, sqlite-vec={})",
        os_tag,
        db_path.display(),
        sqlite_ver,
        vec_ver
    );
    println!("[sentinel] usb_vault={}", vault_path.display());

    if cli.resume {
        let report = reconcile_with_vault(&mut store, &vault_path, &os_tag)?;
        println!(
            "[sentinel] --resume sync complete (vault_existed={}): pulled [episodic={}, tasks={}, telemetry={}, habits={}, security={}], conflicts [vault_won={}, host_won={}], total_vault_records={}",
            report.vault_existed,
            report.episodic_pulled_from_vault,
            report.tasks_pulled_from_vault,
            report.telemetry_pulled_from_vault,
            report.habits_pulled_from_vault,
            report.security_pulled_from_vault,
            report.conflicts_vault_won,
            report.conflicts_host_won,
            report.total_vault_records_written
        );
    }

    let shutdown_guard = ShutdownGuard::new(store, vault_path.clone(), os_tag);
    shutdown_guard.install_signal_handler()?;

    #[cfg(target_os = "windows")]
    let _usb_watcher = sentinel_cli::signals::spawn_usb_removal_watcher(shutdown_guard.clone());

    let engine: Option<Box<dyn InferenceEngine>> = if cli.memory_only {
        println!("[sentinel] running in --memory-only mode (LLM weights not loaded; Tier-1 FastIntentRouter active).");
        None
    } else {
        load_llm_engine(&cli, &model_path)?
    };

    // Spawn passive 30s foreground + idle habit-learning observer in interactive mode (unless disabled).
    let observer_handle = if !cli.no_observer && cli.prompt.is_none() {
        println!(
            "[sentinel] passive habit observer active ({}s interval, idle skip >180s).",
            DEFAULT_SAMPLE_INTERVAL_SECS
        );
        Some(ObserverHandle::spawn(
            shutdown_guard.shared_store(),
            Duration::from_secs(DEFAULT_SAMPLE_INTERVAL_SECS),
        ))
    } else {
        None
    };

    let ctx = SharedBrainContext::new(shutdown_guard.clone(), engine);

    let ipc_handle = if !cli.no_ipc && cli.prompt.is_none() {
        match IpcServerHandle::spawn(cli.ipc_port, ctx.clone()) {
            Ok(h) => {
                println!(
                    "[sentinel] overlay IPC listening on 127.0.0.1:{}",
                    h.local_addr().port()
                );
                Some(h)
            }
            Err(err) => {
                eprintln!("[sentinel] warning: failed to bind IPC port {}: {err}", cli.ipc_port);
                None
            }
        }
    } else {
        None
    };

    let mut voice_state = VoiceSession::new(cli.voice);

    if let Some(ref prompt_text) = cli.prompt {
        handle_user_line(&ctx, &mut voice_state, prompt_text)?;
    } else {
        println!("[sentinel] ready. Type a message or /help for commands.");
        let stdin = io::stdin();
        let mut stdout = io::stdout();

        loop {
            if shutdown_guard.is_shutdown_requested() {
                break;
            }
            print!("sentinel> ");
            stdout.flush()?;

            let mut line = String::new();
            let bytes = stdin.lock().read_line(&mut line)?;
            if bytes == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed == "/exit" || trimmed == "/quit" {
                break;
            }

            handle_user_line(&ctx, &mut voice_state, trimmed)?;
        }
    }

    if let Some(ipc) = ipc_handle {
        ipc.stop();
    }
    if let Some(observer) = observer_handle {
        observer.stop();
    }
    ctx.drop_engine();

    if let Some(report) = shutdown_guard.flush_and_release()? {
        println!(
            "[sentinel] flushed {} records to {} before exit.",
            report.total_vault_records_written,
            vault_path.display()
        );
    }

    Ok(())
}

struct VoiceSession {
    enabled: bool,
    #[cfg(feature = "voice")]
    tts: sentinel_voice::OsTtsEngine,
}

impl VoiceSession {
    fn new(enabled: bool) -> Self {
        if enabled {
            #[cfg(not(feature = "voice"))]
            eprintln!(
                "[sentinel] --voice requested, but binary compiled without `voice` feature; text replies only."
            );
        }
        Self {
            enabled,
            #[cfg(feature = "voice")]
            tts: sentinel_voice::OsTtsEngine,
        }
    }

    fn toggle(&mut self) {
        self.enabled = !self.enabled;
        println!(
            "[sentinel] voice I/O is now {}",
            if self.enabled { "ENABLED" } else { "DISABLED" }
        );
    }

    fn speak_if_enabled(&mut self, text: &str) {
        if !self.enabled {
            return;
        }
        #[cfg(feature = "voice")]
        {
            use sentinel_voice::TextToSpeechEngine;
            if let Err(err) = self.tts.speak(text) {
                eprintln!("[sentinel-voice] TTS error: {err}");
            }
        }
        #[cfg(not(feature = "voice"))]
        {
            let _ = text;
        }
    }
}

fn load_llm_engine(cli: &Cli, model_path: &PathBuf) -> Result<Option<Box<dyn InferenceEngine>>> {
    #[cfg(feature = "llm")]
    {
        if !model_path.exists() {
            anyhow::bail!(
                "GGUF model not found at {}. Place weights under ./models/ or pass --model <PATH> (or use --memory-only).",
                model_path.display()
            );
        }
        println!(
            "[sentinel] mmap-loading model {} into RAM (ctx={}, gpu_layers={})...",
            model_path.display(),
            cli.ctx_size,
            cli.gpu_layers
        );
        let engine = LlamaCppEngine::load(LlamaConfig {
            model_path: model_path.clone(),
            n_ctx: cli.ctx_size,
            n_gpu_layers: cli.gpu_layers,
            max_tokens: cli.max_tokens,
            temperature: cli.temperature,
        })?;
        Ok(Some(Box::new(engine)))
    }
    #[cfg(not(feature = "llm"))]
    {
        let _ = (cli, model_path);
        println!("[sentinel] compiled without `llm` feature; running in memory-only mode.");
        Ok(None)
    }
}

fn handle_user_line(
    ctx: &SharedBrainContext,
    voice: &mut VoiceSession,
    input: &str,
) -> Result<()> {
    if input == "/help" {
        println!(
            "Commands:\n  /sync               Bidirectionally merge and flush to vault_sync.bin.zst\n  /tasks [status]     Query task_ledger (all, pending, in_progress, completed)\n  /memories <query>   Search episodic_memory via 384-dim sqlite-vec KNN\n  /habits [top_n]     Show learned (hour, app) EMA productivity insights\n  /audit [unverified] Audit active processes (WinVerifyTrust/pacman + PE/ELF triage)\n  /voice              Toggle OS native TTS voice output\n  /tool <json>        Execute a raw JSON tool call directly\n  /exit | /quit       Stop observer, flush vault_sync.bin.zst, and exit"
        );
        return Ok(());
    }

    if input == "/voice" {
        voice.toggle();
        return Ok(());
    }

    if input == "/sync" {
        let report = ctx.guard.sync_now()?;
        println!(
            "[sync] total_vault_records={}, pulled [episodic={}, tasks={}, telemetry={}, habits={}, security={}]",
            report.total_vault_records_written,
            report.episodic_pulled_from_vault,
            report.tasks_pulled_from_vault,
            report.telemetry_pulled_from_vault,
            report.habits_pulled_from_vault,
            report.security_pulled_from_vault
        );
        return Ok(());
    }

    if let Some(rest) = input.strip_prefix("/tasks") {
        let filter = rest.trim();
        let filter_opt = (!filter.is_empty()).then_some(filter);
        let tasks = ctx.guard.with_store(|store| Ok(store.query_schedule(filter_opt)?))?;
        if tasks.is_empty() {
            println!("(no tasks matching filter)");
        } else {
            for t in tasks {
                let due = t
                    .due_timestamp
                    .map(format_utc_ms)
                    .unwrap_or_else(|| "none".to_string());
                let best_hr = t
                    .learned_best_hour
                    .map(|h| format!("{h:02}:00"))
                    .unwrap_or_else(|| "unset".to_string());
                println!(
                    "- [{}] {} (priority={}, due={}, best_hour={}, id={})",
                    t.status, t.title, t.priority, due, best_hr, t.id
                );
            }
        }
        return Ok(());
    }

    if let Some(query) = input.strip_prefix("/memories") {
        let q = query.trim();
        if q.is_empty() {
            println!("Usage: /memories <query_text>");
            return Ok(());
        }
        let hits = ctx
            .guard
            .with_store(|store| Ok(store.search_episodic_memory(q, 5)?))?;
        if hits.is_empty() {
            println!("(no episodic memories recorded yet)");
        } else {
            for h in hits {
                println!(
                    "- [dist={:.4} | {} | {}] {}",
                    h.distance,
                    h.os_source,
                    format_utc_ms(h.timestamp),
                    h.summary
                );
            }
        }
        return Ok(());
    }

    if let Some(rest) = input.strip_prefix("/habits") {
        let top_n = rest.trim().parse::<usize>().ok();
        let res = ctx.guard.with_store(|store| {
            Ok(execute_tool_call(
                store,
                &ToolCallRequest::GetHabitInsights { top_n },
            ))
        })?;
        println!("{}", serde_json::to_string_pretty(&res)?);
        return Ok(());
    }

    if let Some(rest) = input.strip_prefix("/audit") {
        let only_unverified = rest.trim().eq_ignore_ascii_case("unverified");
        let res = ctx.guard.with_store(|store| {
            Ok(execute_tool_call(
                store,
                &ToolCallRequest::AuditRunningApps {
                    only_unverified: Some(only_unverified),
                },
            ))
        })?;
        println!("{}", serde_json::to_string_pretty(&res)?);
        return Ok(());
    }

    if let Some(raw_json) = input.strip_prefix("/tool") {
        match parse_tool_call(raw_json.trim()) {
            Some(req) => {
                let result = ctx.guard.with_store(|store| Ok(execute_tool_call(store, &req)))?;
                println!("{}", serde_json::to_string_pretty(&result)?);
            }
            None => {
                println!("Invalid tool call JSON. Expected {{\"tool\": \"...\", \"arguments\": {{...}}}}");
            }
        }
        return Ok(());
    }

    let response = ctx.handle_prompt(input)?;
    println!("[{}] {}", response.tier, response.reply);
    voice.speak_if_enabled(&response.reply);

    Ok(())
}
