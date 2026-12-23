use std::time::{Duration, Instant};

use rand::Rng;
use serde::{Deserialize, Serialize};

pub const COMPACT_WINDOW_W: f64 = 200.0;
pub const COMPACT_WINDOW_H: f64 = 260.0;
pub const EXPANDED_WINDOW_W: f64 = 540.0;
pub const EXPANDED_WINDOW_H: f64 = 380.0;
pub const CHAT_CARD_W: f64 = 328.0;
pub const CHAT_CARD_H: f64 = 368.0;

pub const ROAM_INTERVAL_MIN_SECS: u64 = 45;
pub const ROAM_INTERVAL_MAX_SECS: u64 = 60;
pub const ROAM_INTERVAL: Duration = Duration::from_secs(ROAM_INTERVAL_MAX_SECS);
pub const ROAM_TRANSITION_DURATION: Duration = Duration::from_millis(2500);

/// Seven normalized screen anchors covering all four corners plus top-center and side edges.
/// Serde aliases preserve compatibility with `sentinel-cli`'s `left` / `top` / `right` tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    TopLeft,
    #[serde(alias = "top")]
    TopCenter,
    TopRight,
    #[default]
    #[serde(alias = "left")]
    MidLeft,
    #[serde(alias = "right")]
    MidRight,
    BottomLeft,
    BottomRight,
}

impl Anchor {
    /// Returns normalized `(x, y)` coordinates in `0.0..=1.0`.
    pub const fn normalized_coords(self) -> (f64, f64) {
        match self {
            Self::TopLeft => (0.04, 0.06),
            Self::TopCenter => (0.48, 0.05),
            Self::TopRight => (0.90, 0.06),
            Self::MidLeft => (0.04, 0.45),
            Self::MidRight => (0.90, 0.45),
            Self::BottomLeft => (0.04, 0.78),
            Self::BottomRight => (0.90, 0.78),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TopLeft => "top-left",
            Self::TopCenter => "top-center",
            Self::TopRight => "top-right",
            Self::MidLeft => "mid-left",
            Self::MidRight => "mid-right",
            Self::BottomLeft => "bottom-left",
            Self::BottomRight => "bottom-right",
        }
    }

    pub const fn is_right_side(self) -> bool {
        matches!(self, Self::TopRight | Self::MidRight | Self::BottomRight)
    }

    pub const fn is_top_edge(self) -> bool {
        matches!(self, Self::TopLeft | Self::TopCenter | Self::TopRight)
    }

    pub const fn is_bottom_edge(self) -> bool {
        matches!(self, Self::BottomLeft | Self::BottomRight)
    }

    pub const fn all() -> [Self; 7] {
        [
            Self::TopLeft,
            Self::TopCenter,
            Self::TopRight,
            Self::MidLeft,
            Self::MidRight,
            Self::BottomLeft,
            Self::BottomRight,
        ]
    }

    /// Picks a random anchor strictly different from `self`.
    pub fn pick_different_random<R: Rng + ?Sized>(self, rng: &mut R) -> Self {
        let all = Self::all();
        let idx = rng.gen_range(0..all.len() - 1);
        let mut seen = 0usize;
        for candidate in all {
            if candidate == self {
                continue;
            }
            if seen == idx {
                return candidate;
            }
            seen += 1;
        }
        Self::MidLeft
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AnimState {
    #[default]
    Idle,
    Floating,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl ScreenRect {
    pub fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x
            && px <= self.x + self.width
            && py >= self.y
            && py <= self.y + self.height
    }
}

/// Complete compact or expanded OS window geometry.
/// `window` is in logical monitor coordinates; `avatar` and `popover` are window-local.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowLayout {
    pub window: ScreenRect,
    pub avatar: ScreenRect,
    pub popover: Option<ScreenRect>,
}

/// Smoothstep / cubic ease-in-out over `t` clamped to `0.0..=1.0`.
pub fn ease_in_out_cubic(t: f64) -> f64 {
    let u = t.clamp(0.0, 1.0);
    if u < 0.5 {
        4.0 * u * u * u
    } else {
        1.0 - (-2.0 * u + 2.0).powi(3) / 2.0
    }
}

/// Seven-anchor autonomous roaming state machine for Capri.
#[derive(Debug, Clone)]
pub struct RoamingStateMachine {
    pub current_anchor: Anchor,
    pub target_anchor: Anchor,
    pub roaming_enabled: bool,
    pub chat_open: bool,
    pub anim_state: AnimState,
    from_norm: (f64, f64),
    to_norm: (f64, f64),
    current_norm: (f64, f64),
    transition_started_at: Option<Instant>,
    last_roam_pick_at: Instant,
    next_roam_delay: Duration,
}

impl Default for RoamingStateMachine {
    fn default() -> Self {
        Self::new(Anchor::MidLeft, true, Instant::now())
    }
}

impl RoamingStateMachine {
    pub fn new(initial_anchor: Anchor, roaming_enabled: bool, now: Instant) -> Self {
        let coords = initial_anchor.normalized_coords();
        Self {
            current_anchor: initial_anchor,
            target_anchor: initial_anchor,
            roaming_enabled,
            chat_open: false,
            anim_state: AnimState::Idle,
            from_norm: coords,
            to_norm: coords,
            current_norm: coords,
            transition_started_at: None,
            last_roam_pick_at: now,
            next_roam_delay: ROAM_INTERVAL,
        }
    }

    pub fn current_normalized_pos(&self) -> (f64, f64) {
        self.current_norm
    }

    pub fn is_transitioning(&self) -> bool {
        self.transition_started_at.is_some()
    }

    pub fn set_chat_open(&mut self, open: bool, now: Instant) {
        self.chat_open = open;
        if !open {
            self.last_roam_pick_at = now;
        }
    }

    pub fn set_roaming(&mut self, enabled: bool, now: Instant) {
        self.roaming_enabled = enabled;
        if enabled {
            self.last_roam_pick_at = now;
        }
    }

    /// Starts a smooth 2.5s eased move to `target`.
    pub fn move_to(&mut self, target: Anchor, now: Instant) {
        if self.target_anchor == target && self.current_anchor == target && !self.is_transitioning()
        {
            return;
        }
        self.from_norm = self.current_norm;
        self.target_anchor = target;
        self.to_norm = target.normalized_coords();
        self.transition_started_at = Some(now);
        self.anim_state = AnimState::Floating;
        self.last_roam_pick_at = now;
    }

    /// Advances active ease interpolation and checks the 45–60s autonomous roam timer.
    /// Returns `true` if visual state (position or anim_state) changed on this tick.
    pub fn tick_at<R: Rng + ?Sized>(&mut self, now: Instant, rng: &mut R) -> bool {
        let mut changed = false;

        if let Some(started) = self.transition_started_at {
            let elapsed = now.saturating_duration_since(started).as_secs_f64();
            let total = ROAM_TRANSITION_DURATION.as_secs_f64();
            let raw_t = (elapsed / total).clamp(0.0, 1.0);
            let eased = ease_in_out_cubic(raw_t);

            self.current_norm = (
                self.from_norm.0 + (self.to_norm.0 - self.from_norm.0) * eased,
                self.from_norm.1 + (self.to_norm.1 - self.from_norm.1) * eased,
            );
            changed = true;

            if raw_t >= 1.0 {
                self.current_norm = self.to_norm;
                self.current_anchor = self.target_anchor;
                self.transition_started_at = None;
                self.anim_state = AnimState::Idle;
                self.last_roam_pick_at = now;
                let secs = rng.gen_range(ROAM_INTERVAL_MIN_SECS..=ROAM_INTERVAL_MAX_SECS);
                self.next_roam_delay = Duration::from_secs(secs);
            }
        } else if self.roaming_enabled
            && !self.chat_open
            && now.saturating_duration_since(self.last_roam_pick_at) >= self.next_roam_delay
        {
            let next = self.current_anchor.pick_different_random(rng);
            self.move_to(next, now);
            changed = true;
        }

        changed
    }

    /// Computes compact (`200 × 260`) or expanded (`540 × 380`) OS window placement and
    /// window-local Capri + chat card positions, always opening inward from corners/edges
    /// and clamped strictly inside the screen bounds.
    pub fn compute_window_layout(&self, screen_w: f64, screen_h: f64) -> WindowLayout {
        let margin = 12.0;
        let gap = 12.0;

        let raw_cx = self.current_norm.0 * screen_w;
        let raw_cy = self.current_norm.1 * screen_h;

        let compact_x = (raw_cx - COMPACT_WINDOW_W * 0.5)
            .max(margin)
            .min((screen_w - COMPACT_WINDOW_W - margin).max(margin));
        let compact_y = (raw_cy - COMPACT_WINDOW_H * 0.5)
            .max(margin)
            .min((screen_h - COMPACT_WINDOW_H - margin).max(margin));

        if !self.chat_open {
            let avatar = ScreenRect {
                x: 0.0,
                y: 0.0,
                width: COMPACT_WINDOW_W,
                height: COMPACT_WINDOW_H,
            };
            return WindowLayout {
                window: ScreenRect {
                    x: compact_x,
                    y: compact_y,
                    width: COMPACT_WINDOW_W,
                    height: COMPACT_WINDOW_H,
                },
                avatar,
                popover: None,
            };
        }

        let open_left = self.current_anchor.is_right_side();

        let (win_x, avatar_local_x, popover_local_x) = if open_left {
            let desired_x = (compact_x + COMPACT_WINDOW_W) - EXPANDED_WINDOW_W;
            let clamped_x = desired_x
                .max(margin)
                .min((screen_w - EXPANDED_WINDOW_W - margin).max(margin));
            let ax = EXPANDED_WINDOW_W - COMPACT_WINDOW_W;
            let px = (ax - CHAT_CARD_W - gap).max(0.0);
            (clamped_x, ax, px)
        } else {
            let clamped_x = compact_x
                .max(margin)
                .min((screen_w - EXPANDED_WINDOW_W - margin).max(margin));
            let ax = 0.0;
            let px = COMPACT_WINDOW_W + gap;
            (clamped_x, ax, px)
        };

        let (desired_y, avatar_local_y) = if self.current_anchor.is_top_edge() {
            (compact_y, 0.0)
        } else if self.current_anchor.is_bottom_edge() {
            let wy = (compact_y + COMPACT_WINDOW_H) - EXPANDED_WINDOW_H;
            (wy, EXPANDED_WINDOW_H - COMPACT_WINDOW_H)
        } else {
            let wy = compact_y - (EXPANDED_WINDOW_H - COMPACT_WINDOW_H) * 0.5;
            (wy, (EXPANDED_WINDOW_H - COMPACT_WINDOW_H) * 0.5)
        };

        let win_y = desired_y
            .max(margin)
            .min((screen_h - EXPANDED_WINDOW_H - margin).max(margin));

        let popover_local_y = (EXPANDED_WINDOW_H - CHAT_CARD_H) * 0.5;

        WindowLayout {
            window: ScreenRect {
                x: win_x,
                y: win_y,
                width: EXPANDED_WINDOW_W,
                height: EXPANDED_WINDOW_H,
            },
            avatar: ScreenRect {
                x: avatar_local_x,
                y: avatar_local_y,
                width: COMPACT_WINDOW_W,
                height: COMPACT_WINDOW_H,
            },
            popover: Some(ScreenRect {
                x: popover_local_x,
                y: popover_local_y.max(0.0),
                width: CHAT_CARD_W,
                height: CHAT_CARD_H,
            }),
        }
    }
}
