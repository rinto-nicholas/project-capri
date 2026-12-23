use std::path::Path;
use std::time::{Duration, Instant};

use rand::rngs::StdRng;
use rand::SeedableRng;
use sentinel_overlay::roaming::{
    ease_in_out_cubic, Anchor, AnimState, RoamingStateMachine, COMPACT_WINDOW_H, COMPACT_WINDOW_W,
    EXPANDED_WINDOW_H, EXPANDED_WINDOW_W, ROAM_INTERVAL, ROAM_TRANSITION_DURATION,
};
use sentinel_overlay::ui::handle_sentinel_protocol;
use wry::http::{Request, StatusCode};

#[test]
fn seven_anchor_normalized_coordinates_match_desktop_layout() {
    assert_eq!(Anchor::all().len(), 7);
    assert_eq!(Anchor::TopLeft.normalized_coords(), (0.04, 0.06));
    assert_eq!(Anchor::TopCenter.normalized_coords(), (0.48, 0.05));
    assert_eq!(Anchor::TopRight.normalized_coords(), (0.90, 0.06));
    assert_eq!(Anchor::MidLeft.normalized_coords(), (0.04, 0.45));
    assert_eq!(Anchor::MidRight.normalized_coords(), (0.90, 0.45));
    assert_eq!(Anchor::BottomLeft.normalized_coords(), (0.04, 0.78));
    assert_eq!(Anchor::BottomRight.normalized_coords(), (0.90, 0.78));
}

#[test]
fn legacy_three_anchor_json_aliases_deserialize_cleanly() {
    let left: Anchor = serde_json::from_str("\"left\"").unwrap();
    let top: Anchor = serde_json::from_str("\"top\"").unwrap();
    let right: Anchor = serde_json::from_str("\"right\"").unwrap();
    assert_eq!(left, Anchor::MidLeft);
    assert_eq!(top, Anchor::TopCenter);
    assert_eq!(right, Anchor::MidRight);
}

#[test]
fn roaming_picks_different_anchor_after_interval_and_eases_over_2500ms() {
    let start = Instant::now();
    let mut rng = StdRng::seed_from_u64(42);
    let mut sm = RoamingStateMachine::new(Anchor::MidLeft, true, start);

    // Before roam interval -> still idle at MidLeft
    sm.tick_at(start + Duration::from_secs(30), &mut rng);
    assert_eq!(sm.current_anchor, Anchor::MidLeft);
    assert_eq!(sm.anim_state, AnimState::Idle);
    assert!(!sm.is_transitioning());

    // At 60s -> starts smooth 2.5s roam to a strictly different anchor
    let roam_t0 = start + ROAM_INTERVAL;
    let changed = sm.tick_at(roam_t0, &mut rng);
    assert!(changed);
    assert_ne!(sm.target_anchor, Anchor::MidLeft);
    assert_eq!(sm.anim_state, AnimState::Floating);
    assert!(sm.is_transitioning());

    // Mid-flight at 1.25s
    sm.tick_at(roam_t0 + Duration::from_millis(1250), &mut rng);
    assert_eq!(sm.anim_state, AnimState::Floating);

    // Arrival at +2.5s -> landed at target, returned to Idle
    let target = sm.target_anchor;
    sm.tick_at(roam_t0 + ROAM_TRANSITION_DURATION, &mut rng);
    assert_eq!(sm.current_anchor, target);
    assert_eq!(sm.current_normalized_pos(), target.normalized_coords());
    assert_eq!(sm.anim_state, AnimState::Idle);
    assert!(!sm.is_transitioning());
}

#[test]
fn roaming_pauses_when_chat_open_or_stay_mode_active() {
    let start = Instant::now();
    let mut rng = StdRng::seed_from_u64(7);
    let mut sm = RoamingStateMachine::new(Anchor::TopCenter, true, start);

    sm.set_chat_open(true, start);
    sm.tick_at(start + Duration::from_secs(120), &mut rng);
    assert_eq!(sm.current_anchor, Anchor::TopCenter);
    assert!(!sm.is_transitioning());

    sm.set_chat_open(false, start);
    sm.set_roaming(false, start);
    sm.tick_at(start + Duration::from_secs(120), &mut rng);
    assert_eq!(sm.current_anchor, Anchor::TopCenter);
    assert!(!sm.is_transitioning());
}

#[test]
fn ease_curve_is_monotonic_with_exact_endpoints() {
    assert_eq!(ease_in_out_cubic(0.0), 0.0);
    assert!((ease_in_out_cubic(0.5) - 0.5).abs() < 1e-6);
    assert_eq!(ease_in_out_cubic(1.0), 1.0);
    assert!(ease_in_out_cubic(0.75) > ease_in_out_cubic(0.25));
}

#[test]
fn compact_and_expanded_layouts_stay_on_screen_and_open_inward_for_all_7_anchors() {
    let now = Instant::now();
    let (w, h) = (1920.0, 1080.0);

    for anchor in Anchor::all() {
        let mut sm = RoamingStateMachine::new(anchor, false, now);

        // Compact mode: exact 200x260 window
        let compact = sm.compute_window_layout(w, h);
        assert_eq!(compact.window.width, COMPACT_WINDOW_W);
        assert_eq!(compact.window.height, COMPACT_WINDOW_H);
        assert!(compact.popover.is_none());
        assert!(compact.window.x >= 0.0 && compact.window.x + compact.window.width <= w);
        assert!(compact.window.y >= 0.0 && compact.window.y + compact.window.height <= h);

        // Expanded mode: 540x380 window, clamped inside screen, popover opens inward
        sm.set_chat_open(true, now);
        let expanded = sm.compute_window_layout(w, h);
        assert_eq!(expanded.window.width, EXPANDED_WINDOW_W);
        assert_eq!(expanded.window.height, EXPANDED_WINDOW_H);
        assert!(expanded.window.x >= 0.0 && expanded.window.x + expanded.window.width <= w);
        assert!(expanded.window.y >= 0.0 && expanded.window.y + expanded.window.height <= h);

        let pop = expanded.popover.expect("popover open");
        assert!(pop.x >= 0.0 && pop.x + pop.width <= EXPANDED_WINDOW_W);
        assert!(pop.y >= 0.0 && pop.y + pop.height <= EXPANDED_WINDOW_H);

        if anchor.is_right_side() {
            assert!(
                pop.x + pop.width <= expanded.avatar.x,
                "{anchor:?} should open popover to the LEFT (inward)"
            );
        } else {
            assert!(
                pop.x >= expanded.avatar.x + expanded.avatar.width,
                "{anchor:?} should open popover to the RIGHT (inward)"
            );
        }
    }
}

#[test]
fn custom_protocol_serves_aurora_hud_and_blocks_traversal() {
    let req_ok = Request::builder()
        .uri("sentinel://localhost/index.html")
        .body(Vec::new())
        .unwrap();
    let resp_ok = handle_sentinel_protocol(Path::new("avatar"), req_ok);
    assert_eq!(resp_ok.status(), StatusCode::OK);
    let body = String::from_utf8_lossy(resp_ok.body());
    assert!(body.contains("CAPRI // SENTINEL"));
    for pose in ["idle", "roaming", "listening", "thinking", "speaking", "alert"] {
        assert!(body.contains(&format!("\"{pose}\"")), "missing pose: {pose}");
    }
    assert!(body.contains("#FF165D"));
    assert!(body.contains("#10F560"));
    assert!(body.contains("#9B1FE8"));
    assert!(body.contains("id=\"aurora-canvas\""));
    assert!(body.contains("VOICE // AUTO-LISTEN"));
    assert!(body.contains("id=\"latency-val\""));

    let req_bad = Request::builder()
        .uri("sentinel://localhost/../../etc/passwd")
        .body(Vec::new())
        .unwrap();
    let resp_bad = handle_sentinel_protocol(Path::new("avatar"), req_bad);
    assert_eq!(resp_bad.status(), StatusCode::FORBIDDEN);
}
