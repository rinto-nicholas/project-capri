//! Unit tests for the sentinel-voice pipeline — compiles with default features `[]`.
//! No `cpal`, `whisper-rs`, or native audio APIs are needed.

use sentinel_voice::{
    frame_rms, resample_mono, AudioRingBuffer, EnergyVad, OsTtsEngine, SpeechToTextEngine,
    TextToSpeechEngine, UnavailableSttEngine, VadConfig,
};

// ───────────────────────────────────────────────
// AudioRingBuffer
// ───────────────────────────────────────────────

#[test]
fn ring_buffer_starts_empty() {
    let rb = AudioRingBuffer::new(16);
    assert_eq!(rb.len(), 0);
    assert!(rb.is_empty());
    assert_eq!(rb.capacity(), 16);
}

#[test]
fn ring_buffer_push_and_drain() {
    let mut rb = AudioRingBuffer::new(8);
    rb.push_samples(&[0.1, 0.2, 0.3, 0.4]);
    assert_eq!(rb.len(), 4);
    let drained = rb.drain_chronological();
    assert_eq!(drained.len(), 4);
    assert!((drained[0] - 0.1).abs() < 1e-6);
    assert!((drained[3] - 0.4).abs() < 1e-6);
    assert!(rb.is_empty(), "must be empty after drain");
}

#[test]
fn ring_buffer_overwrite_oldest_when_full() {
    let mut rb = AudioRingBuffer::new(4);
    // Push 4 samples to fill it
    rb.push_samples(&[1.0, 2.0, 3.0, 4.0]);
    // Push 2 more — overwrites oldest 1.0, 2.0
    rb.push_samples(&[5.0, 6.0]);
    assert_eq!(rb.len(), 4, "capacity stays at 4");
    let drained = rb.drain_chronological();
    // Chronological order: 3.0, 4.0, 5.0, 6.0
    assert_eq!(drained, vec![3.0, 4.0, 5.0, 6.0]);
}

#[test]
fn ring_buffer_clear_resets_state() {
    let mut rb = AudioRingBuffer::new(8);
    rb.push_samples(&[1.0, 2.0]);
    rb.clear();
    assert!(rb.is_empty());
    assert_eq!(rb.len(), 0);
    // Push again after clear — should work normally
    rb.push_samples(&[7.0, 8.0]);
    let drained = rb.drain_chronological();
    assert_eq!(drained, vec![7.0, 8.0]);
}

#[test]
fn ring_buffer_drain_empty_returns_empty_vec() {
    let mut rb = AudioRingBuffer::new(8);
    let drained = rb.drain_chronological();
    assert!(drained.is_empty());
}

#[test]
fn ring_buffer_capacity_one() {
    let mut rb = AudioRingBuffer::new(1);
    rb.push_samples(&[0.5, 0.9]);
    // Only the last sample should remain
    let drained = rb.drain_chronological();
    assert_eq!(drained.len(), 1);
    assert!((drained[0] - 0.9).abs() < 1e-6);
}

// ───────────────────────────────────────────────
// resample_mono
// ───────────────────────────────────────────────

#[test]
fn resample_identity_when_rates_equal() {
    let samples: Vec<f32> = (0..64).map(|i| i as f32 / 64.0).collect();
    let out = resample_mono(&samples, 16_000, 16_000);
    assert_eq!(out, samples);
}

#[test]
fn resample_empty_input() {
    let out = resample_mono(&[], 48_000, 16_000);
    assert!(out.is_empty());
}

#[test]
fn resample_48k_to_16k_output_length() {
    // 48000 samples at 48 kHz → 16000 output samples at 16 kHz (1 second)
    let samples = vec![0.5f32; 48_000];
    let out = resample_mono(&samples, 48_000, 16_000);
    // Expected: 48000 / 3 = 16000
    assert_eq!(out.len(), 16_000);
}

#[test]
fn resample_dc_signal_preserves_amplitude() {
    // DC signal (all 0.5) should resample identically
    let samples = vec![0.5f32; 480];
    let out = resample_mono(&samples, 48_000, 16_000);
    for &s in &out {
        assert!((s - 0.5).abs() < 1e-5, "DC amplitude drifted: {s}");
    }
}

#[test]
fn resample_upsample_doubles_length() {
    let samples = vec![0.3f32; 100];
    let out = resample_mono(&samples, 8_000, 16_000);
    // 100 / 0.5 = 200
    assert_eq!(out.len(), 200);
}

// ───────────────────────────────────────────────
// frame_rms
// ───────────────────────────────────────────────

#[test]
fn frame_rms_zero_on_silence() {
    let silence = vec![0.0f32; 320];
    assert_eq!(frame_rms(&silence), 0.0);
}

#[test]
fn frame_rms_known_value() {
    // Unit step: all samples = 1.0 → RMS = 1.0
    let loud = vec![1.0f32; 320];
    let rms = frame_rms(&loud);
    assert!((rms - 1.0).abs() < 1e-6, "rms = {rms}");
}

#[test]
fn frame_rms_mixed_signal() {
    // Alternating +1 / -1 → RMS = 1.0
    let alternating: Vec<f32> = (0..320).map(|i| if i % 2 == 0 { 1.0 } else { -1.0 }).collect();
    let rms = frame_rms(&alternating);
    assert!((rms - 1.0).abs() < 1e-5, "rms = {rms}");
}

#[test]
fn frame_rms_empty_frame() {
    assert_eq!(frame_rms(&[]), 0.0);
}

// ───────────────────────────────────────────────
// VadConfig
// ───────────────────────────────────────────────

#[test]
fn vad_config_default_values() {
    let cfg = VadConfig::default();
    assert_eq!(cfg.sample_rate_hz, 16_000);
    assert_eq!(cfg.frame_ms, 20);
    assert!(cfg.rms_threshold > 0.0 && cfg.rms_threshold < 1.0);
    assert!(cfg.min_speech_frames >= 1);
    assert!(cfg.hangover_silence_frames >= 1);
}

// ───────────────────────────────────────────────
// EnergyVad
// ───────────────────────────────────────────────

#[test]
fn vad_pure_silence_produces_no_segments() {
    let vad = EnergyVad::new(VadConfig::default());
    let silence = vec![0.0f32; 16_000]; // 1 second silence
    let segs = vad.extract_speech_segments(&silence);
    assert!(segs.is_empty(), "silence should yield no segments");
}

#[test]
fn vad_loud_signal_produces_one_segment() {
    let cfg = VadConfig {
        sample_rate_hz: 16_000,
        frame_ms: 20,
        rms_threshold: 0.01,
        min_speech_frames: 2,
        hangover_silence_frames: 3,
    };
    let vad = EnergyVad::new(cfg);

    // 1 second of 0.5 amplitude sine wave (clearly above threshold)
    let loud: Vec<f32> = (0..16_000)
        .map(|i| 0.5 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 16_000.0).sin())
        .collect();

    let segs = vad.extract_speech_segments(&loud);
    assert_eq!(segs.len(), 1, "one continuous utterance expected; got {}", segs.len());
    // The segment must contain substantial audio
    assert!(segs[0].len() > 8_000, "segment too short: {} samples", segs[0].len());
}

#[test]
fn vad_speech_silence_speech_produces_two_segments() {
    let cfg = VadConfig {
        sample_rate_hz: 16_000,
        frame_ms: 20,
        rms_threshold: 0.01,
        min_speech_frames: 3,
        hangover_silence_frames: 5,
    };
    let vad = EnergyVad::new(cfg);

    // Pattern: 0.3s loud | 0.4s silence | 0.3s loud
    let mut samples = Vec::new();
    for i in 0..(16_000 / 10 * 3) {
        // 0.3s @16kHz = 4800 samples
        samples.push(0.5 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 16_000.0).sin());
    }
    for _ in 0..(16_000 / 10 * 4) {
        // 0.4s silence = 6400 samples
        samples.push(0.0);
    }
    for i in 0..(16_000 / 10 * 3) {
        samples.push(0.5 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 16_000.0).sin());
    }

    let segs = vad.extract_speech_segments(&samples);
    assert_eq!(segs.len(), 2, "expected 2 utterances; got {}", segs.len());
}

#[test]
fn vad_too_short_speech_filtered_out() {
    let cfg = VadConfig {
        sample_rate_hz: 16_000,
        frame_ms: 20,
        min_speech_frames: 20, // require 20 frames (~400ms)
        rms_threshold: 0.01,
        hangover_silence_frames: 3,
    };
    let vad = EnergyVad::new(cfg);

    // Only 3 frames (60ms) of speech — below min_speech_frames threshold
    let frame_len = 320; // 20ms @ 16kHz
    let mut samples = vec![0.5f32; frame_len * 3];
    samples.extend_from_slice(&vec![0.0; frame_len * 10]);
    let segs = vad.extract_speech_segments(&samples);
    assert!(segs.is_empty(), "short blip should be filtered: {} segs", segs.len());
}

// ───────────────────────────────────────────────
// EnergyVad::frame_size
// ───────────────────────────────────────────────

#[test]
fn vad_frame_size_matches_config() {
    let cfg = VadConfig {
        sample_rate_hz: 16_000,
        frame_ms: 20,
        ..VadConfig::default()
    };
    let vad = EnergyVad::new(cfg);
    // 16000 * 20 / 1000 = 320
    assert_eq!(vad.frame_size(), 320);
}

// ───────────────────────────────────────────────
// UnavailableSttEngine (no-feature fallback)
// ───────────────────────────────────────────────

#[test]
fn unavailable_stt_returns_error() {
    let mut engine = UnavailableSttEngine;
    let result = engine.transcribe_pcm_16khz(&[0.5; 320]);
    assert!(result.is_err(), "UnavailableSttEngine must always return Err");
}

// ───────────────────────────────────────────────
// OsTtsEngine — dry-run / no subprocess
// ───────────────────────────────────────────────

#[test]
fn os_tts_engine_constructs_without_panic() {
    // Just verify construction doesn't panic; actual subprocess is not invoked in test.
    let _engine = OsTtsEngine::default();
}

#[test]
fn tts_speak_empty_string_is_noop() {
    let mut engine = OsTtsEngine::default();
    // Speaking an empty string should return Ok without spawning a subprocess that could fail.
    // This relies on our implementation guarding `text.is_empty()`.
    let result = engine.speak("");
    assert!(result.is_ok(), "empty speak should be Ok, got: {:?}", result);
}
