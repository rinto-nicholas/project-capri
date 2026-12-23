use std::time::{Duration, Instant};

use anyhow::Result;
use clap::Parser;
use dpi::{LogicalPosition, LogicalSize};
use sentinel_overlay::ipc_client::{
    send_chat_prompt, spawn_command_subscriber, OverlayCommand, OverlayEvent, DEFAULT_IPC_PORT,
};
use sentinel_overlay::roaming::{
    Anchor, AnimState, RoamingStateMachine, WindowLayout, COMPACT_WINDOW_H, COMPACT_WINDOW_W,
};
use sentinel_overlay::ui::{
    handle_sentinel_protocol, resolve_portable_avatar_root, resolve_portable_webview_dir,
    UiMessage,
};
use serde_json::json;
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId, WindowLevel};
use wry::{Rect, WebContext, WebView, WebViewBuilder};

#[derive(Debug, Parser)]
#[command(
    name = "sentinel-overlay",
    version,
    about = "Project Capri: Compact 7-Anchor Aurora Cyber-HUD Desktop Overlay"
)]
struct OverlayCli {
    /// Loopback IPC TCP port to reach sentinel-cli (default: 47821).
    #[arg(long, default_value_t = DEFAULT_IPC_PORT)]
    ipc_port: u16,

    /// Start with autonomous roaming disabled (stays at MidLeft anchor until moved).
    #[arg(long)]
    no_roam: bool,
}

struct CapriOverlayApp {
    ipc_port: u16,
    proxy: EventLoopProxy<OverlayEvent>,
    window: Option<Window>,
    webview: Option<WebView>,
    web_context: WebContext,
    roaming: RoamingStateMachine,
    alert_badge: Option<u32>,
    ipc_connected: bool,
    last_latency_ms: Option<u64>,
    monitor_origin: (f64, f64),
    screen_size: (f64, f64),
    last_window_size: (f64, f64),
    last_window_pos: (i32, i32),
    last_visual_sync: Instant,
}

impl CapriOverlayApp {
    fn new(ipc_port: u16, roam_enabled: bool, proxy: EventLoopProxy<OverlayEvent>) -> Self {
        let now = Instant::now();
        let web_dir = resolve_portable_webview_dir();
        Self {
            ipc_port,
            proxy,
            window: None,
            webview: None,
            web_context: WebContext::new(Some(web_dir)),
            roaming: RoamingStateMachine::new(Anchor::MidLeft, roam_enabled, now),
            alert_badge: None,
            ipc_connected: false,
            last_latency_ms: None,
            monitor_origin: (0.0, 0.0),
            screen_size: (1920.0, 1080.0),
            last_window_size: (COMPACT_WINDOW_W, COMPACT_WINDOW_H),
            last_window_pos: (i32::MIN, i32::MIN),
            last_visual_sync: now,
        }
    }

    fn current_layout(&self) -> WindowLayout {
        self.roaming
            .compute_window_layout(self.screen_size.0, self.screen_size.1)
    }

    fn apply_z_order(&self, on_top: bool) {
        let Some(window) = self.window.as_ref() else {
            return;
        };
        if on_top {
            window.set_window_level(WindowLevel::AlwaysOnTop);
            #[cfg(target_os = "windows")]
            win32_window::send_to_top(window);
        } else {
            window.set_window_level(WindowLevel::AlwaysOnBottom);
            #[cfg(target_os = "windows")]
            win32_window::send_to_bottom(window);
        }
    }

    fn sync_window_geometry(&mut self, layout: &WindowLayout) {
        let Some(window) = self.window.as_ref() else {
            return;
        };

        let size_changed = (self.last_window_size.0 - layout.window.width).abs() > 0.5
            || (self.last_window_size.1 - layout.window.height).abs() > 0.5;
        if size_changed {
            self.last_window_size = (layout.window.width, layout.window.height);
            let _ = window.request_inner_size(LogicalSize::new(
                layout.window.width,
                layout.window.height,
            ));
            if let Some(webview) = self.webview.as_ref() {
                let _ = webview.set_bounds(Rect {
                    position: LogicalPosition::new(0.0, 0.0).into(),
                    size: LogicalSize::new(layout.window.width, layout.window.height).into(),
                });
            }
        }

        let target_x = (self.monitor_origin.0 + layout.window.x).round() as i32;
        let target_y = (self.monitor_origin.1 + layout.window.y).round() as i32;
        if self.last_window_pos != (target_x, target_y) {
            self.last_window_pos = (target_x, target_y);
            window.set_outer_position(LogicalPosition::new(target_x, target_y));
        }
    }

    fn sync_ui_state(&mut self) {
        let layout = self.current_layout();
        self.sync_window_geometry(&layout);

        let Some(webview) = self.webview.as_ref() else {
            return;
        };

        let payload = json!({
            "anchor": self.roaming.current_anchor.as_str(),
            "roaming": self.roaming.roaming_enabled,
            "chat_open": self.roaming.chat_open,
            "anim": match self.roaming.anim_state {
                AnimState::Idle => "idle",
                AnimState::Floating => "floating",
            },
            "alert_badge": self.alert_badge,
            "ipc_connected": self.ipc_connected,
            "latency_ms": self.last_latency_ms,
            "avatar": {
                "x": layout.avatar.x,
                "y": layout.avatar.y,
                "w": layout.avatar.width,
                "h": layout.avatar.height,
            },
            "popover": layout.popover.map(|p| json!({
                "x": p.x,
                "y": p.y,
                "w": p.width,
                "h": p.height,
            })),
        });
        let script = format!("if (window.__CAPRI_UPDATE__) window.__CAPRI_UPDATE__({payload});");
        let _ = webview.evaluate_script(&script);
    }
}

impl ApplicationHandler<OverlayEvent> for CapriOverlayApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        let monitor = event_loop
            .primary_monitor()
            .or_else(|| event_loop.available_monitors().next());
        let (origin, phys_size, scale) = match monitor {
            Some(m) => (m.position(), m.size(), m.scale_factor().max(1.0)),
            None => (
                winit::dpi::PhysicalPosition::new(0, 0),
                winit::dpi::PhysicalSize::new(1920, 1080),
                1.0,
            ),
        };
        self.monitor_origin = (origin.x as f64 / scale, origin.y as f64 / scale);
        self.screen_size = (
            phys_size.width as f64 / scale,
            phys_size.height as f64 / scale,
        );

        let initial_layout = self.current_layout();
        let init_x = (self.monitor_origin.0 + initial_layout.window.x).round() as i32;
        let init_y = (self.monitor_origin.1 + initial_layout.window.y).round() as i32;
        self.last_window_size = (initial_layout.window.width, initial_layout.window.height);
        self.last_window_pos = (init_x, init_y);

        let mut attrs = Window::default_attributes()
            .with_title("Sentinel Capri Overlay")
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_window_level(WindowLevel::AlwaysOnBottom)
            .with_position(LogicalPosition::new(init_x, init_y))
            .with_inner_size(LogicalSize::new(
                initial_layout.window.width,
                initial_layout.window.height,
            ));

        #[cfg(target_os = "windows")]
        {
            use winit::platform::windows::WindowAttributesExtWindows;
            attrs = attrs
                .with_skip_taskbar(true)
                .with_undecorated_shadow(false)
                .with_no_redirection_bitmap(true);
        }

        let window = event_loop
            .create_window(attrs)
            .expect("failed to create compact Capri overlay window");

        #[cfg(target_os = "windows")]
        {
            win32_window::strip_window_chrome(&window);
            win32_window::extend_dwm_glass_transparency(&window);
            win32_window::send_to_bottom(&window);
        }

        let avatar_root = resolve_portable_avatar_root();
        let ipc_port = self.ipc_port;
        let proxy = self.proxy.clone();

        let builder = WebViewBuilder::new_with_web_context(&mut self.web_context)
            .with_transparent(true)
            .with_background_color((0, 0, 0, 0))
            .with_bounds(Rect {
                position: LogicalPosition::new(0.0, 0.0).into(),
                size: LogicalSize::new(initial_layout.window.width, initial_layout.window.height)
                    .into(),
            })
            .with_custom_protocol("sentinel".to_string(), move |_id, req| {
                handle_sentinel_protocol(&avatar_root, req)
            })
            .with_ipc_handler(move |req| {
                let body = req.body();
                if let Ok(ui_msg) = serde_json::from_str::<UiMessage>(body) {
                    match ui_msg {
                        UiMessage::ToggleChat { open } => {
                            let _ = proxy.send_event(OverlayEvent::SetChatOpen(open));
                        }
                        UiMessage::ToggleRoam { enabled } => {
                            let _ = proxy.send_event(OverlayEvent::RemoteCommand(
                                OverlayCommand::SetRoaming(enabled),
                            ));
                        }
                        UiMessage::Chat { text } => {
                            let port_inner = ipc_port;
                            let proxy_inner = proxy.clone();
                            std::thread::spawn(move || {
                                match send_chat_prompt(port_inner, &text) {
                                    Ok((response, latency_ms)) => {
                                        let _ = proxy_inner.send_event(OverlayEvent::ChatReply {
                                            response,
                                            latency_ms,
                                        });
                                    }
                                    Err(err) => {
                                        let _ = proxy_inner.send_event(
                                            OverlayEvent::ConnectionNotice(format!(
                                                "sentinel-cli IPC unreachable on 127.0.0.1:{port_inner} ({err})"
                                            )),
                                        );
                                    }
                                }
                            });
                        }
                    }
                }
            })
            .with_url("sentinel://localhost/index.html");

        let webview = builder
            .build_as_child(&window)
            .expect("failed to build compact WebView overlay");

        self.window = Some(window);
        self.webview = Some(webview);
        self.sync_ui_state();
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: OverlayEvent) {
        let now = Instant::now();
        match event {
            OverlayEvent::ChatReply {
                response,
                latency_ms,
            } => {
                self.ipc_connected = true;
                self.last_latency_ms = Some(latency_ms);
                self.alert_badge = response.alert_badge;
                if let Some(cmd) = response.overlay_command.clone() {
                    match cmd {
                        OverlayCommand::MoveToAnchor(anchor) => {
                            self.roaming.set_roaming(false, now);
                            self.roaming.move_to(anchor, now);
                        }
                        OverlayCommand::SetRoaming(enabled) => {
                            self.roaming.set_roaming(enabled, now);
                        }
                    }
                }
                if let Some(webview) = self.webview.as_ref() {
                    if let Ok(json_str) = serde_json::to_string(&response) {
                        let _ = webview.evaluate_script(&format!(
                            "if (window.__CAPRI_CHAT_REPLY__) window.__CAPRI_CHAT_REPLY__({json_str}, {latency_ms});"
                        ));
                    }
                }
                self.sync_ui_state();
            }
            OverlayEvent::RemoteCommand(cmd) => {
                match cmd {
                    OverlayCommand::MoveToAnchor(anchor) => {
                        self.roaming.set_roaming(false, now);
                        self.roaming.move_to(anchor, now);
                    }
                    OverlayCommand::SetRoaming(enabled) => {
                        self.roaming.set_roaming(enabled, now);
                    }
                }
                self.sync_ui_state();
            }
            OverlayEvent::SetChatOpen(open) => {
                self.roaming.set_chat_open(open, now);
                self.sync_ui_state();
                self.apply_z_order(open);
            }
            OverlayEvent::ConnectionStatus(connected) => {
                if self.ipc_connected != connected {
                    self.ipc_connected = connected;
                    self.sync_ui_state();
                }
            }
            OverlayEvent::ConnectionNotice(msg) => {
                self.ipc_connected = false;
                if let Some(webview) = self.webview.as_ref() {
                    let escaped = serde_json::to_string(&msg).unwrap_or_default();
                    let _ = webview.evaluate_script(&format!(
                        "if (window.__CAPRI_NOTICE__) window.__CAPRI_NOTICE__({escaped});"
                    ));
                }
                self.sync_ui_state();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::Resized(size) => {
                if let (Some(window), Some(webview)) =
                    (self.window.as_ref(), self.webview.as_ref())
                {
                    let logical = size.to_logical::<f64>(window.scale_factor().max(1.0));
                    let _ = webview.set_bounds(Rect {
                        position: LogicalPosition::new(0.0, 0.0).into(),
                        size: LogicalSize::new(logical.width, logical.height).into(),
                    });
                }
            }
            WindowEvent::CloseRequested => {
                event_loop.exit();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        #[cfg(target_os = "linux")]
        {
            while gtk::events_pending() {
                gtk::main_iteration_do(false);
            }
        }

        let now = Instant::now();
        let mut rng = rand::thread_rng();
        let moved = self.roaming.tick_at(now, &mut rng);

        if moved && now.saturating_duration_since(self.last_visual_sync) >= Duration::from_millis(16)
        {
            self.last_visual_sync = now;
            self.sync_ui_state();
        } else if moved && !self.roaming.is_transitioning() {
            self.sync_ui_state();
        }

        let sleep_ms = if self.roaming.is_transitioning() {
            16
        } else {
            120
        };
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            now + Duration::from_millis(sleep_ms),
        ));
    }
}

fn main() -> Result<()> {
    let cli = OverlayCli::parse();

    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("GDK_BACKEND").is_none() {
            std::env::set_var("GDK_BACKEND", "x11");
        }
        let _ = gtk::init();
    }

    let event_loop = EventLoop::<OverlayEvent>::with_user_event().build()?;
    let proxy = event_loop.create_proxy();

    spawn_command_subscriber(cli.ipc_port, proxy.clone());

    let mut app = CapriOverlayApp::new(cli.ipc_port, !cli.no_roam, proxy);
    event_loop.run_app(&mut app)?;
    Ok(())
}

#[cfg(target_os = "windows")]
mod win32_window {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::DwmExtendFrameIntoClientArea;
    use windows::Win32::UI::Controls::MARGINS;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_STYLE, HWND_BOTTOM, HWND_TOPMOST,
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_CAPTION,
        WS_SYSMENU, WS_THICKFRAME,
    };
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::window::Window;

    fn extract_hwnd(window: &Window) -> Option<HWND> {
        let handle = window.window_handle().ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(h) => {
                Some(HWND(h.hwnd.get() as *mut core::ffi::c_void))
            }
            _ => None,
        }
    }

    pub fn strip_window_chrome(window: &Window) {
        let Some(hwnd) = extract_hwnd(window) else {
            return;
        };
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            let chrome_mask = (WS_CAPTION.0 | WS_THICKFRAME.0 | WS_SYSMENU.0) as isize;
            let cleaned = style & !chrome_mask;
            if cleaned != style {
                SetWindowLongPtrW(hwnd, GWL_STYLE, cleaned);
                let _ = SetWindowPos(
                    hwnd,
                    HWND(std::ptr::null_mut()),
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }

    pub fn extend_dwm_glass_transparency(window: &Window) {
        let Some(hwnd) = extract_hwnd(window) else {
            return;
        };
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        unsafe {
            let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        }
    }

    pub fn send_to_bottom(window: &Window) {
        let Some(hwnd) = extract_hwnd(window) else {
            return;
        };
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                HWND_BOTTOM,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    pub fn send_to_top(window: &Window) {
        let Some(hwnd) = extract_hwnd(window) else {
            return;
        };
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}
