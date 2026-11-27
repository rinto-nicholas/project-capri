//! In-RAM cross-OS voice I/O pipeline (volatile ring buffer, energy VAD, STT, TTS).

pub mod audio_buffer;
pub mod error;
pub mod stt;
pub mod tts;
pub mod vad;

pub use audio_buffer::{resample_mono, AudioRingBuffer};
pub use error::VoiceError;
pub use stt::{SpeechToTextEngine, UnavailableSttEngine};
pub use tts::{OsTtsEngine, TextToSpeechEngine};
pub use vad::{frame_rms, EnergyVad, VadConfig};
