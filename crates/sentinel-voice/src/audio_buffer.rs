/// Fixed-capacity volatile RAM circular ring buffer for mono `f32` PCM samples.
/// Never allocates or writes `.wav`/`.pcm` temporary files to host disks.
#[derive(Debug, Clone)]
pub struct AudioRingBuffer {
    buf: Vec<f32>,
    capacity: usize,
    write_pos: usize,
    len: usize,
}

impl AudioRingBuffer {
    pub fn new(capacity_samples: usize) -> Self {
        let cap = capacity_samples.max(1);
        Self {
            buf: vec![0.0; cap],
            capacity: cap,
            write_pos: 0,
            len: 0,
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.write_pos = 0;
        self.len = 0;
    }

    /// Pushes mono PCM samples into the ring buffer, overwriting the oldest samples if full.
    pub fn push_samples(&mut self, samples: &[f32]) {
        for &s in samples {
            self.buf[self.write_pos] = s;
            self.write_pos = (self.write_pos + 1) % self.capacity;
            if self.len < self.capacity {
                self.len += 1;
            }
        }
    }

    /// Drains all currently buffered samples in chronological order into a `Vec<f32>` in RAM.
    pub fn drain_chronological(&mut self) -> Vec<f32> {
        let mut out = Vec::with_capacity(self.len);
        if self.len == 0 {
            return out;
        }
        let start = (self.write_pos + self.capacity - self.len) % self.capacity;
        for i in 0..self.len {
            let idx = (start + i) % self.capacity;
            out.push(self.buf[idx]);
        }
        self.clear();
        out
    }
}

/// Linearly resamples mono PCM from `src_rate` Hz to `dst_rate` Hz (e.g., 48kHz -> 16kHz for Whisper).
pub fn resample_mono(samples: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    if samples.is_empty() || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    if src_rate == dst_rate {
        return samples.to_vec();
    }
    let ratio = src_rate as f64 / dst_rate as f64;
    let out_len = ((samples.len() as f64) / ratio).floor().max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);

    for i in 0..out_len {
        let src_pos = i as f64 * ratio;
        let idx = src_pos.floor() as usize;
        let frac = (src_pos - idx as f64) as f32;
        let s0 = samples[idx.min(samples.len() - 1)];
        let s1 = samples[(idx + 1).min(samples.len() - 1)];
        out.push(s0 + (s1 - s0) * frac);
    }
    out
}

#[cfg(feature = "audio-hardware")]
pub mod cpal_capture {
    use std::sync::{Arc, Mutex};

    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

    use super::{resample_mono, AudioRingBuffer};
    use crate::error::VoiceError;

    /// Captures microphone audio into a volatile RAM `AudioRingBuffer` for `duration`.
    pub fn capture_in_ram(duration: std::time::Duration) -> Result<Vec<f32>, VoiceError> {
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or_else(|| VoiceError::AudioDevice("no default input device".to_string()))?;
        let config = device
            .default_input_config()
            .map_err(|e| VoiceError::AudioDevice(e.to_string()))?;

        let sample_rate = config.sample_rate().0;
        let channels = config.channels() as usize;
        let max_samples = (sample_rate as usize) * (duration.as_secs() as usize + 2);
        let ring = Arc::new(Mutex::new(AudioRingBuffer::new(max_samples)));
        let ring_writer = Arc::clone(&ring);

        let stream = device
            .build_input_stream(
                &config.into(),
                move |data: &[f32], _| {
                    let mono: Vec<f32> = data
                        .chunks(channels.max(1))
                        .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32)
                        .collect();
                    if let Ok(mut guard) = ring_writer.lock() {
                        guard.push_samples(&mono);
                    }
                },
                |err| eprintln!("[sentinel-voice] input stream error: {err}"),
                None,
            )
            .map_err(|e| VoiceError::AudioDevice(e.to_string()))?;

        stream
            .play()
            .map_err(|e| VoiceError::AudioDevice(e.to_string()))?;
        std::thread::sleep(duration);
        drop(stream);

        let raw = ring
            .lock()
            .map_err(|_| VoiceError::AudioDevice("ring buffer lock poisoned".to_string()))?
            .drain_chronological();
        Ok(resample_mono(&raw, sample_rate, 16_000))
    }
}
