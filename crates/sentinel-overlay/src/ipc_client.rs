use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::roaming::Anchor;

pub const DEFAULT_IPC_PORT: u16 = 47821;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", content = "value", rename_all = "snake_case")]
pub enum OverlayCommand {
    MoveToAnchor(Anchor),
    SetRoaming(bool),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatRequest {
    pub text: String,
    #[serde(default)]
    pub subscribe: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatResponse {
    pub reply: String,
    pub emotion: String,
    pub active_anchor: Anchor,
    pub alert_badge: Option<u32>,
    #[serde(default)]
    pub overlay_command: Option<OverlayCommand>,
    #[serde(default)]
    pub tier: String,
}

/// Events pushed into the `winit` event loop from background IPC or UI threads.
#[derive(Debug, Clone)]
pub enum OverlayEvent {
    ChatReply {
        response: ChatResponse,
        latency_ms: u64,
    },
    RemoteCommand(OverlayCommand),
    SetChatOpen(bool),
    ConnectionStatus(bool),
    ConnectionNotice(String),
}

/// Sends a single prompt over loopback TCP (`127.0.0.1:<port>`) to `sentinel-cli`
/// and awaits the newline-delimited JSON `ChatResponse`, returning `(response, latency_ms)`.
pub fn send_chat_prompt(port: u16, text: &str) -> Result<(ChatResponse, u64)> {
    let started = std::time::Instant::now();
    let mut stream = TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}").parse()?,
        Duration::from_secs(2),
    )?;
    stream.set_read_timeout(Some(Duration::from_secs(60)))?;

    let req = ChatRequest {
        text: text.to_string(),
        subscribe: false,
    };
    let line = serde_json::to_string(&req)?;
    writeln!(stream, "{line}")?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    let n = reader.read_line(&mut resp_line)?;
    if n == 0 {
        anyhow::bail!("sentinel-cli closed IPC connection without a response");
    }

    let resp: ChatResponse = serde_json::from_str(resp_line.trim())?;
    let latency_ms = started.elapsed().as_millis() as u64;
    Ok((resp, latency_ms))
}

/// Spawns a persistent loopback subscriber thread listening for async `OverlayCommand`
/// broadcasts triggered from `sentinel-cli`'s interactive terminal prompt.
/// Reconnects every 2s and reports connection transitions via `OverlayEvent::ConnectionStatus`.
pub fn spawn_command_subscriber(
    port: u16,
    proxy: winit::event_loop::EventLoopProxy<OverlayEvent>,
) {
    std::thread::Builder::new()
        .name("sentinel-overlay-ipc-sub".to_string())
        .spawn(move || {
            let mut last_connected: Option<bool> = None;
            let addr = match format!("127.0.0.1:{port}").parse() {
                Ok(a) => a,
                Err(_) => return,
            };

            loop {
                match TcpStream::connect_timeout(&addr, Duration::from_secs(2)) {
                    Ok(mut stream) => {
                        let sub_req = ChatRequest {
                            text: String::new(),
                            subscribe: true,
                        };
                        if let Ok(json_line) = serde_json::to_string(&sub_req) {
                            if writeln!(stream, "{json_line}").is_err() {
                                if last_connected != Some(false) {
                                    last_connected = Some(false);
                                    let _ = proxy.send_event(OverlayEvent::ConnectionStatus(false));
                                }
                                std::thread::sleep(Duration::from_secs(2));
                                continue;
                            }
                        }

                        if last_connected != Some(true) {
                            last_connected = Some(true);
                            let _ = proxy.send_event(OverlayEvent::ConnectionStatus(true));
                        }

                        let mut reader = BufReader::new(stream);
                        let mut line = String::new();
                        while let Ok(n) = reader.read_line(&mut line) {
                            if n == 0 {
                                break;
                            }
                            if let Ok(cmd) = serde_json::from_str::<OverlayCommand>(line.trim()) {
                                let _ = proxy.send_event(OverlayEvent::RemoteCommand(cmd));
                            }
                            line.clear();
                        }

                        if last_connected != Some(false) {
                            last_connected = Some(false);
                            let _ = proxy.send_event(OverlayEvent::ConnectionStatus(false));
                        }
                    }
                    Err(_) => {
                        if last_connected != Some(false) {
                            last_connected = Some(false);
                            let _ = proxy.send_event(OverlayEvent::ConnectionStatus(false));
                        }
                    }
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        })
        .ok();
}
