use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VadConfig {
    pub sample_rate_hz: u32,
    pub frame_ms: u32,
    pub rms_threshold: f32,
    pub min_speech_frames: usize,
    pub hangover_silence_frames: usize,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            sample_rate_hz: 16_000,
            frame_ms: 20,
            rms_threshold: 0.015,
            min_speech_frames: 5,
            hangover_silence_frames: 15,
        }
    }
}

/// Computes Root-Mean-Square (RMS) energy of a PCM frame.
pub fn frame_rms(frame: &[f32]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    let sum_sq: f32 = frame.iter().map(|&s| s * s).sum();
    (sum_sq / frame.len() as f32).sqrt()
}

/// Energy-based Voice Activity Detector (VAD) that segments continuous mono PCM
/// into speech utterances strictly in RAM.
#[derive(Debug, Clone)]
pub struct EnergyVad {
    cfg: VadConfig,
}

impl EnergyVad {
    pub fn new(cfg: VadConfig) -> Self {
        Self { cfg }
    }

    pub fn frame_size(&self) -> usize {
        ((self.cfg.sample_rate_hz as usize) * (self.cfg.frame_ms as usize) / 1000).max(1)
    }

    /// Segments `samples` into voiced utterances using energy threshold + hangover smoothing.
    pub fn extract_speech_segments(&self, samples: &[f32]) -> Vec<Vec<f32>> {
        let frame_len = self.frame_size();
        let mut segments = Vec::new();
        let mut current: Vec<f32> = Vec::new();
        let mut speech_frames = 0usize;
        let mut trailing_silence = 0usize;
        let mut in_speech = false;

        for frame in samples.chunks(frame_len) {
            let active = frame_rms(frame) >= self.cfg.rms_threshold;

            if active {
                in_speech = true;
                speech_frames += 1;
                trailing_silence = 0;
                current.extend_from_slice(frame);
            } else if in_speech {
                trailing_silence += 1;
                current.extend_from_slice(frame);
                if trailing_silence >= self.cfg.hangover_silence_frames {
                    if speech_frames >= self.cfg.min_speech_frames {
                        segments.push(std::mem::take(&mut current));
                    } else {
                        current.clear();
                    }
                    in_speech = false;
                    speech_frames = 0;
                    trailing_silence = 0;
                }
            }
        }

        if in_speech && speech_frames >= self.cfg.min_speech_frames && !current.is_empty() {
            segments.push(current);
        }

        segments
    }
}
