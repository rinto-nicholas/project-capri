use crate::error::VoiceError;

/// Abstract in-RAM Speech-to-Text engine accepting 16 kHz mono `f32` PCM samples.
pub trait SpeechToTextEngine: Send {
    fn transcribe_pcm_16khz(&mut self, samples: &[f32]) -> Result<String, VoiceError>;
}

/// Fallback STT engine when compiled without `whisper-backend` or when model weights are absent.
#[derive(Debug, Default)]
pub struct UnavailableSttEngine;

impl SpeechToTextEngine for UnavailableSttEngine {
    fn transcribe_pcm_16khz(&mut self, _samples: &[f32]) -> Result<String, VoiceError> {
        Err(VoiceError::Stt(
            "Whisper STT backend not enabled or ggml-base.en.bin not loaded".to_string(),
        ))
    }
}

#[cfg(feature = "whisper-backend")]
pub mod whisper_impl {
    use std::path::Path;
    use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

    use super::SpeechToTextEngine;
    use crate::error::VoiceError;

    /// In-RAM Whisper.cpp STT engine loading `./models/ggml-base.en.bin`.
    pub struct WhisperCppEngine {
        ctx: WhisperContext,
    }

    impl WhisperCppEngine {
        pub fn load(model_path: &Path) -> Result<Self, VoiceError> {
            let path_str = model_path.to_str().ok_or_else(|| {
                VoiceError::Stt("invalid non-UTF8 whisper model path".to_string())
            })?;
            let ctx = WhisperContext::new_with_params(path_str, WhisperContextParameters::default())
                .map_err(|e| VoiceError::Stt(format!("failed to load whisper model: {e}")))?;
            Ok(Self { ctx })
        }
    }

    impl SpeechToTextEngine for WhisperCppEngine {
        fn transcribe_pcm_16khz(&mut self, samples: &[f32]) -> Result<String, VoiceError> {
            if samples.is_empty() {
                return Ok(String::new());
            }
            let mut state = self
                .ctx
                .create_state()
                .map_err(|e| VoiceError::Stt(e.to_string()))?;
            let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
            params.set_language(Some("en"));
            params.set_print_special(false);
            params.set_print_progress(false);
            params.set_print_realtime(false);
            params.set_print_timestamps(false);

            state
                .full(params, samples)
                .map_err(|e| VoiceError::Stt(e.to_string()))?;

            let num_segments = state.full_n_segments();
            let mut text = String::new();
            for i in 0..num_segments {
                if let Some(seg) = state.get_segment(i) {
                    if let Ok(s) = seg.to_str_lossy() {
                        text.push_str(s.as_ref());
                        text.push(' ');
                    }
                }
            }
            Ok(text.trim().to_string())
        }
    }
}
