use std::borrow::Cow;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use wry::http::{header::CONTENT_TYPE, Request, Response, StatusCode};

pub const OVERLAY_HTML: &str = include_str!("overlay.html");

/// Incoming IPC message sent from WebView UI via `window.ipc.postMessage(...)`.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiMessage {
    Chat { text: String },
    ToggleChat { open: bool },
    ToggleRoam { enabled: bool },
}

/// Resolves the portable USB `<exe_dir>/avatar/` asset directory (falling back to `./avatar/`).
pub fn resolve_portable_avatar_root() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join("avatar");
            if candidate.exists() {
                return candidate;
            }
        }
    }
    PathBuf::from("avatar")
}

/// Resolves a portable USB WebContext directory (`<exe_dir>/usb_vault/.webview_ram_cache`)
/// so WebView2 never uses host `%TEMP%`.
pub fn resolve_portable_webview_dir() -> PathBuf {
    let base = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("usb_vault").join(".webview_cache");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Handles `sentinel://` custom protocol requests strictly from binary RAM or `./avatar/...`.
pub fn handle_sentinel_protocol(
    avatar_root: &Path,
    request: Request<Vec<u8>>,
) -> Response<Cow<'static, [u8]>> {
    let raw_path = request.uri().path().trim_start_matches('/');
    if raw_path.is_empty() || raw_path == "index.html" {
        return Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, "text/html; charset=utf-8")
            .body(Cow::Borrowed(OVERLAY_HTML.as_bytes()))
            .unwrap();
    }

    // Serve only sanitized subpaths under `<avatar_root>` (blocking `..` traversal).
    let rel = raw_path.strip_prefix("avatar/").unwrap_or(raw_path);
    let rel_path = Path::new(rel);
    if rel_path
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
    {
        return Response::builder()
            .status(StatusCode::FORBIDDEN)
            .header(CONTENT_TYPE, "text/plain")
            .body(Cow::Borrowed(b"Forbidden path" as &[u8]))
            .unwrap();
    }

    let disk_path = avatar_root.join(rel_path);
    match std::fs::read(&disk_path) {
        Ok(bytes) => Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, mime_type_for(&disk_path))
            .body(Cow::Owned(bytes))
            .unwrap(),
        Err(_) => Response::builder()
            .status(StatusCode::NOT_FOUND)
            .header(CONTENT_TYPE, "text/plain")
            .body(Cow::Borrowed(b"Asset not found" as &[u8]))
            .unwrap(),
    }
}

fn mime_type_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "json" => "application/json",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "wasm" => "application/wasm",
        "moc3" | "bin" => "application/octet-stream",
        _ => "application/octet-stream",
    }
}
