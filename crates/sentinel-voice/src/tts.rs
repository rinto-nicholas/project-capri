use std::io::Write;
use std::process::{Command, Stdio};

use crate::error::VoiceError;

/// Abstract Text-to-Speech engine operating strictly in RAM / stdin pipes (zero `.wav` temp files).
pub trait TextToSpeechEngine: Send {
    fn speak(&mut self, text: &str) -> Result<(), VoiceError>;
}

/// Cross-OS native speech synthesizer:
/// - Windows 11: `System.Speech.Synthesis.SpeechSynthesizer` fed via stdin
/// - Arch Linux: `piper` (if present) or `espeak-ng --stdin` fed via stdin
#[derive(Debug, Default)]
pub struct OsTtsEngine;

impl TextToSpeechEngine for OsTtsEngine {
    fn speak(&mut self, text: &str) -> Result<(), VoiceError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(());
        }

        #[cfg(target_os = "windows")]
        {
            speak_windows_sapi(trimmed)
        }

        #[cfg(target_os = "linux")]
        {
            speak_linux_stdin(trimmed)
        }

        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            Err(VoiceError::Tts("unsupported OS for native TTS".to_string()))
        }
    }
}

#[cfg(target_os = "windows")]
fn speak_windows_sapi(text: &str) -> Result<(), VoiceError> {
    let script = "Add-Type -AssemblyName System.Speech; \
        $synth = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
        $synth.Speak([Console]::In.ReadToEnd())";
    let mut child = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(VoiceError::Tts(format!("Windows SAPI failed: {err}")));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn speak_linux_stdin(text: &str) -> Result<(), VoiceError> {
    // Prefer espeak-ng piped via stdin (zero temp files).
    let mut child = Command::new("espeak-ng")
        .arg("--stdin")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| VoiceError::Tts(format!("espeak-ng unavailable: {e}")))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(VoiceError::Tts(format!("espeak-ng failed: {err}")));
    }
    Ok(())
}
