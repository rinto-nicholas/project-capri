use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::Result;

use crate::brain::run_routed_turn;
use crate::fast_router::{ChatRequest, OverlayCommand, OverlayRuntimeState};
use crate::llm::{ChatTurn, InferenceEngine};
use crate::signals::ShutdownGuard;

/// Shared mutable state accessed concurrently by CLI REPL and loopback overlay IPC threads.
#[derive(Clone)]
pub struct SharedBrainContext {
    pub guard: ShutdownGuard,
    pub engine: Arc<Mutex<Option<Box<dyn InferenceEngine>>>>,
    pub history: Arc<Mutex<Vec<ChatTurn>>>,
    pub overlay_state: Arc<Mutex<OverlayRuntimeState>>,
    pub subscribers: Arc<Mutex<Vec<TcpStream>>>,
}

impl SharedBrainContext {
    pub fn new(
        guard: ShutdownGuard,
        engine: Option<Box<dyn InferenceEngine>>,
    ) -> Self {
        Self {
            guard,
            engine: Arc::new(Mutex::new(engine)),
            history: Arc::new(Mutex::new(Vec::new())),
            overlay_state: Arc::new(Mutex::new(OverlayRuntimeState::default())),
            subscribers: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Processes a user turn through Tier-1 FastIntentRouter first, falling back to Tier-2 LLM.
    /// Broadcasts any emitted `OverlayCommand` to subscribed overlay TCP streams.
    pub fn handle_prompt(&self, user_input: &str) -> Result<crate::fast_router::ChatResponse> {
        let mut engine_guard = self
            .engine
            .lock()
            .map_err(|_| anyhow::anyhow!("LLM engine mutex poisoned"))?;
        let mut history_guard = self
            .history
            .lock()
            .map_err(|_| anyhow::anyhow!("chat history mutex poisoned"))?;
        let mut overlay_guard = self
            .overlay_state
            .lock()
            .map_err(|_| anyhow::anyhow!("overlay state mutex poisoned"))?;

        let response = self.guard.with_store(|store| {
            run_routed_turn(
                engine_guard.as_deref_mut(),
                store,
                &mut history_guard,
                &mut overlay_guard,
                user_input,
            )
        })?;

        if let Some(ref cmd) = response.overlay_command {
            self.broadcast_overlay_command(cmd);
        }

        Ok(response)
    }

    /// Broadcasts an `OverlayCommand` as newline-delimited JSON to all connected overlay subscribers.
    pub fn broadcast_overlay_command(&self, cmd: &OverlayCommand) {
        let Ok(line) = serde_json::to_string(cmd) else {
            return;
        };
        let mut guard = match self.subscribers.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        guard.retain_mut(|stream| writeln!(stream, "{line}").is_ok());
    }

    pub fn drop_engine(&self) {
        if let Ok(mut guard) = self.engine.lock() {
            *guard = None;
        }
    }
}

/// Handle managing the loopback NDJSON IPC TCP server (`127.0.0.1:<port>`).
pub struct IpcServerHandle {
    addr: SocketAddr,
    stop_flag: Arc<AtomicBool>,
    join_handle: Option<JoinHandle<()>>,
}

impl IpcServerHandle {
    pub fn spawn(port: u16, ctx: SharedBrainContext) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);

        let join_handle = thread::Builder::new()
            .name("sentinel-ipc-server".to_string())
            .spawn(move || {
                while !stop_clone.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _peer)) => {
                            let ctx_conn = ctx.clone();
                            let stop_conn = Arc::clone(&stop_clone);
                            thread::spawn(move || {
                                handle_ipc_connection(stream, ctx_conn, stop_conn);
                            });
                        }
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(25));
                        }
                        Err(err) => {
                            eprintln!("[sentinel-ipc] accept error: {err}");
                            break;
                        }
                    }
                }
            })?;

        Ok(Self {
            addr,
            stop_flag,
            join_handle: Some(join_handle),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn stop(mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for IpcServerHandle {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_ipc_connection(
    mut stream: TcpStream,
    ctx: SharedBrainContext,
    stop_flag: Arc<AtomicBool>,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));

    let reader_stream = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut reader = BufReader::new(reader_stream);
    let mut line = String::new();

    while !stop_flag.load(Ordering::SeqCst) {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }

                let req: ChatRequest = match serde_json::from_str(trimmed) {
                    Ok(r) => r,
                    Err(err) => {
                        let _ = writeln!(
                            stream,
                            "{{\"reply\":\"Invalid JSON request: {}\",\"emotion\":\"alert\",\"active_anchor\":\"left\",\"alert_badge\":null,\"tier\":\"error\"}}",
                            err.to_string().replace('"', "'")
                        );
                        continue;
                    }
                };

                if req.subscribe {
                    if let Ok(push_clone) = stream.try_clone() {
                        if let Ok(mut subs) = ctx.subscribers.lock() {
                            subs.push(push_clone);
                        }
                    }
                    if req.text.trim().is_empty() {
                        continue;
                    }
                }

                match ctx.handle_prompt(&req.text) {
                    Ok(resp) => {
                        if let Ok(json_line) = serde_json::to_string(&resp) {
                            if writeln!(stream, "{json_line}").is_err() {
                                break;
                            }
                            let _ = stream.flush();
                        }
                    }
                    Err(err) => {
                        let _ = writeln!(
                            stream,
                            "{{\"reply\":\"Error: {}\",\"emotion\":\"alert\",\"active_anchor\":\"left\",\"alert_badge\":null,\"tier\":\"error\"}}",
                            err.to_string().replace('"', "'")
                        );
                    }
                }
            }
            Err(ref e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(_) => break,
        }
    }
}
