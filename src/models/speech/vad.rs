//! Silero VAD gate for live microphone segmentation.
//!
//! The 1.8 MB ONNX model is compiled into the binary so desktop installers
//! never download anything at first use. It is unpacked to the same config
//! directory as the speech models and then driven through sherpa-onnx's
//! `VoiceActivityDetector`; when the engine cannot be created the caller keeps
//! the energy gate, so speech capture still works on unsupported hosts.

use std::path::PathBuf;
use std::sync::OnceLock;

use sherpa_onnx::{SileroVadModelConfig, VadModelConfig, VoiceActivityDetector};

/// Bundled Silero VAD model (MIT, Silero Team).
pub const MODEL_BYTES: &[u8] = include_bytes!("../../../assets/models/silero-vad/silero_vad.onnx");
const MODEL_FILE: &str = "silero_vad.onnx";
const MODEL_DIR: &str = "silero-vad";

/// Persist the embedded model under the config directory and return its path.
/// A same-sized file is reused; anything else is rewritten atomically so a
/// half-written file can never be handed to onnxruntime. Serialized once per
/// process so concurrent microphone sessions (and tests) cannot race on the
/// temporary file name.
fn model_path() -> Result<PathBuf, String> {
    static INSTALLED: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    INSTALLED.get_or_init(install_model).clone()
}

fn install_model() -> Result<PathBuf, String> {
    let base = crate::config::default_config_dir()
        .ok_or_else(|| "No home directory for the VAD model".to_string())?;
    let dir = base.join("models").join(MODEL_DIR);
    let path = dir.join(MODEL_FILE);
    if std::fs::metadata(&path)
        .map(|meta| meta.len() as usize == MODEL_BYTES.len())
        .unwrap_or(false)
    {
        return Ok(path);
    }
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("Cannot create {}: {error}", dir.display()))?;
    let tmp = dir.join(format!(".{MODEL_FILE}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, MODEL_BYTES)
        .map_err(|error| format!("Cannot write {}: {error}", tmp.display()))?;
    std::fs::rename(&tmp, &path)
        .map_err(|error| format!("Cannot install {}: {error}", path.display()))?;
    Ok(path)
}

/// Streaming voice activity detector. One instance per microphone stream.
pub struct SileroVad {
    detector: VoiceActivityDetector,
    scratch: Vec<f32>,
    speaking: bool,
}

impl SileroVad {
    /// Build a detector sized for 16 kHz mono speech. Returns `None` if the
    /// model cannot be unpacked or sherpa refuses the configuration.
    pub fn create() -> Option<Self> {
        let path = match model_path() {
            Ok(path) => path,
            Err(message) => {
                tracing::warn!("Silero VAD unavailable: {message}");
                return None;
            }
        };
        let config = VadModelConfig {
            silero_vad: SileroVadModelConfig {
                model: Some(path.display().to_string()),
                // Speech starts after 50 ms of confirmed voice; the segmenter
                // owns the longer pause policy (early_asr_ms / min_silence_ms).
                threshold: 0.5,
                min_silence_duration: 0.05,
                min_speech_duration: 0.05,
                window_size: 512,
                max_speech_duration: 30.0,
            },
            sample_rate: 16_000,
            num_threads: 1,
            provider: Some("cpu".into()),
            debug: false,
            ..Default::default()
        };
        let Some(detector) = VoiceActivityDetector::create(&config, 30.0) else {
            tracing::warn!("Silero VAD refused the configuration");
            return None;
        };
        Some(Self {
            detector,
            scratch: Vec::with_capacity(640),
            speaking: false,
        })
    }

    /// Feed one PCM block and return whether speech is currently detected.
    pub fn push(&mut self, block: &[i16]) -> bool {
        self.scratch.clear();
        self.scratch
            .extend(block.iter().map(|&sample| f32::from(sample) / 32_768.0));
        self.detector.accept_waveform(&self.scratch);
        self.speaking = self.detector.detected();
        if self.speaking {
            // Keep the internal segment queue bounded during long speech.
            while !self.detector.is_empty() {
                self.detector.pop();
            }
        }
        self.speaking
    }

    /// Forget acoustic state between utterances so a trailing breath cannot
    /// leak into the next command.
    pub fn reset(&mut self) {
        self.detector.reset();
        self.detector.clear();
        self.speaking = false;
    }

    pub fn is_speaking(&self) -> bool {
        self.speaking
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_bundled_zh() -> Vec<i16> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/android/app/src/main/assets/asr/sample-zh.wav"
        );
        let wave = sherpa_onnx::Wave::read(path).expect("bundled zh wav");
        wave.samples()
            .iter()
            .map(|&s| (s * 32_768.0).round() as i16)
            .collect()
    }

    #[test]
    fn the_bundled_model_is_present_and_nonempty() {
        assert!(MODEL_BYTES.len() > 1_000_000);
        assert!(MODEL_DIR.ends_with("vad"));
    }

    #[test]
    fn real_speech_is_detected_and_digital_silence_is_not() {
        let mut vad = SileroVad::create().expect("Silero VAD model should load");
        let quiet = [0i16; 320];
        for _ in 0..50 {
            assert!(!vad.push(&quiet));
        }
        let speech = read_bundled_zh();
        let hits = speech.chunks(320).filter(|block| vad.push(block)).count();
        assert!(hits > 50, "expected speech hits, got {hits}");
    }

    #[test]
    fn reset_clears_the_speaking_state() {
        let mut vad = SileroVad::create().expect("Silero VAD model should load");
        let speech = read_bundled_zh();
        let mut saw_speech = false;
        for block in speech[16_000..48_000].chunks(320) {
            saw_speech |= vad.push(block);
        }
        assert!(saw_speech, "expected speech inside 1.0-3.0 s");
        vad.reset();
        assert!(!vad.is_speaking());
        assert!(!vad.push(&[0i16; 320]));
    }
}
