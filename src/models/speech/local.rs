//! In-process SenseVoice speech recognition through sherpa-onnx.
//!
//! This is the same engine the Android build uses, so both platforms share one
//! model and one set of results. It replaces the FunASR route, which needed a
//! Python virtualenv, a 936 MB PyTorch checkpoint and a loopback HTTP server
//! started as a child process: here the recogniser is a linked library and the
//! weights are a single 228 MB ONNX file.
//!
//! The model is not bundled with the app. `sherpa-onnx-sense-voice-*-int8-2024-07-17.tar.bz2`
//! is unpacked into `~/.config/workdive/models/sense-voice/` on first use and
//! reused offline afterwards.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use futures::StreamExt;
use sherpa_onnx::{OfflineRecognizer, OfflineRecognizerConfig, OfflineSenseVoiceModelConfig, Wave};

use super::openai::Segment;
use crate::models::brain::transport::output;
use crate::models::{
    Ctx, Input, Output, Pcm, ProfileConfig, Speech, SpeechEvent, speech::passthrough,
};

/// Directory name under `models/` holding the exported checkpoint.
pub const MODEL_DIR: &str = "sense-voice";

/// Files the recogniser loads. `model.int8.onnx` is the quantised graph.
const MODEL_FILE: &str = "model.int8.onnx";
const TOKENS_FILE: &str = "tokens.txt";

/// The engine loaded once per process: a fresh recogniser would re-read 228 MB
/// and re-create the onnxruntime session for every utterance.
///
/// Only a successful load is cached. A failure (typically the checkpoint is
/// still being downloaded on first use) returns an error each time without
/// poisoning the slot, so the very next utterance succeeds once the download
/// has finished. The successful `Arc` is stored in a separate `OnceLock`,
/// which also means concurrent callers do not each load a recogniser.
pub fn recognizer() -> Result<Arc<OfflineRecognizer>, String> {
    static LOADED: std::sync::OnceLock<Arc<OfflineRecognizer>> = std::sync::OnceLock::new();
    static LOAD: std::sync::Mutex<()> = std::sync::Mutex::new(());
    if let Some(ready) = LOADED.get() {
        return Ok(ready.clone());
    }
    let _guard = LOAD.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(ready) = LOADED.get() {
        return Ok(ready.clone());
    }
    let dir = model_dir();
    if !files_present(&dir) {
        return Err(format!(
            "SenseVoice model is not installed in {}",
            dir.display()
        ));
    }
    let started = Instant::now();
    let mut config = OfflineRecognizerConfig::default();
    config.model_config.sense_voice = OfflineSenseVoiceModelConfig {
        model: Some(dir.join(MODEL_FILE).display().to_string()),
        // "auto" lets the model pick Mandarin/Cantonese/English/Japanese/Korean.
        language: Some("auto".into()),
        // Inverse text normalisation adds punctuation and digits.
        use_itn: true,
    };
    config.model_config.tokens = Some(dir.join(TOKENS_FILE).display().to_string());
    config.model_config.num_threads = 2;
    let Some(recognizer) = OfflineRecognizer::create(&config) else {
        return Err("sherpa-onnx refused the SenseVoice configuration".into());
    };
    tracing::info!(
        "SenseVoice ready in {:.1}s",
        started.elapsed().as_secs_f64()
    );
    let loaded = LOADED.get_or_init(|| Arc::new(recognizer));
    Ok(loaded.clone())
}

/// Whether this profile asks for the local SenseVoice engine: model name
/// `sensevoice` on a loopback endpoint, which is how the wizard writes it.
pub fn is_local_sense_voice(profile: &ProfileConfig) -> bool {
    let model = profile.model.as_deref().unwrap_or_default();
    if !model.eq_ignore_ascii_case("sensevoice") {
        return false;
    }
    profile
        .endpoint
        .as_deref()
        .and_then(|e| url::Url::parse(e).ok())
        .as_ref()
        .is_some_and(|u| match u.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            Some(url::Host::Domain("localhost")) => true,
            _ => false,
        })
}

/// Whether the checkpoint is on disk. A missing model falls back to the HTTP
/// route so the existing download path still works.
pub fn installed() -> bool {
    files_present(&model_dir())
}

/// Where the unpacked checkpoint lives.
pub fn model_dir() -> PathBuf {
    crate::config::default_config_dir()
        .unwrap_or_default()
        .join("models")
        .join(MODEL_DIR)
}

/// Whether every file the recogniser needs is already on disk.
pub fn files_present(dir: &Path) -> bool {
    [MODEL_FILE, TOKENS_FILE]
        .iter()
        .all(|name| dir.join(name).is_file())
}

/// Transcribe 16 kHz mono samples.
pub fn transcribe(samples: &[f32]) -> Result<String, String> {
    if samples.is_empty() {
        return Ok(String::new());
    }
    let recognizer = recognizer()?;
    let started = Instant::now();
    let stream = recognizer.create_stream();
    stream.accept_waveform(16_000, samples);
    recognizer.decode(&stream);
    let text = stream
        .get_result()
        .map(|r| r.text.trim().to_string())
        .unwrap_or_default();
    tracing::debug!(
        "SenseVoice transcribed {} samples in {:.2}s",
        samples.len(),
        started.elapsed().as_secs_f64()
    );
    Ok(text)
}

/// The speech adapter backed by SenseVoice.
///
/// Segmentation is shared with the HTTP transcriber: the microphone stream is
/// cut at the same pauses (`min_silence_ms` / `early_asr_ms`), so a command is
/// transcribed and submitted when the speaker stops instead of accumulating
/// until the 30 s cap. Decoding runs on a blocking worker so the async runtime
/// keeps draining the microphone while a sentence is transcribed.
pub struct SenseVoice;

impl Speech for SenseVoice {
    fn open(&self, ctx: Ctx, pcm: Input<Pcm>) -> Output<SpeechEvent> {
        super::capture(ctx, pcm, true, |ctx, pcm, policy| {
            self.recognize(ctx, pcm, policy)
        })
    }
}

impl SenseVoice {
    fn recognize(
        &self,
        ctx: Ctx,
        pcm: Input<Pcm>,
        policy: Option<super::CapturePolicy>,
    ) -> Output<SpeechEvent> {
        // Warm the engine on a worker so the first spoken sentence is not late.
        let warm = ctx.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(message) = recognizer() {
                tracing::warn!("SenseVoice unavailable: {message}");
            }
            drop(warm);
        });
        let controlled = policy.is_some();
        let chunks = super::openai::segments(ctx.clone(), pcm, policy, false);
        let chunks = if controlled {
            super::openai::continuous(chunks)
        } else {
            chunks
        };
        output(ctx.clone(), move |events| async move {
            let mut chunks = chunks;
            let mut prefix = String::new();
            loop {
                let segment = match chunks.next().await {
                    None => return Ok(()),
                    Some(Err(error)) => return Err(error),
                    Some(Ok(segment)) => segment,
                };
                match segment {
                    Segment::Start => events.emit(SpeechEvent::SpeechStarted).await?,
                    Segment::Retract => {
                        prefix.clear();
                        events.emit(SpeechEvent::Partial(String::new())).await?;
                    }
                    Segment::Upload { samples, finish } => {
                        if !samples.is_empty() {
                            let samples: Vec<f32> =
                                samples.iter().map(|s| *s as f32 / 32_768.0).collect();
                            match tokio::task::spawn_blocking(move || transcribe(&samples)).await {
                                Ok(Ok(text)) => {
                                    // SenseVoice hallucinates "。" / "okay" / "yes" on short
                                    // noise clips; only attach real instructions to the utterance.
                                    if super::meaningful_transcript(&text) {
                                        super::openai::append_segment(&mut prefix, &text);
                                        if !finish {
                                            events
                                                .emit(SpeechEvent::Partial(prefix.clone()))
                                                .await?;
                                        }
                                    }
                                }
                                Ok(Err(message)) => {
                                    tracing::warn!("SenseVoice transcription failed: {message}")
                                }
                                Err(error) => {
                                    tracing::warn!("SenseVoice worker failed: {error}")
                                }
                            }
                        }
                        if finish {
                            events
                                .emit(SpeechEvent::Final(std::mem::take(&mut prefix)))
                                .await?;
                            events.emit(SpeechEvent::SpeechEnded).await?;
                        }
                    }
                    Segment::Early(_) | Segment::Preview(_) => {}
                }
            }
        })
    }
}

/// Read a WAV file into 16 kHz mono floats. Returns an error for any other rate
/// so a mismatch surfaces instead of decoding garbage.
pub fn read_wav(path: &Path) -> Result<Vec<f32>, String> {
    let wave = Wave::read(&path.display().to_string())
        .ok_or_else(|| format!("Cannot read {}", path.display()))?;
    if wave.sample_rate() != 16_000 {
        return Err(format!(
            "Expected 16 kHz audio, got {} Hz",
            wave.sample_rate()
        ));
    }
    Ok(wave.samples().to_vec())
}

/// Speech adapter used when the transcript is already known.
pub fn passthrough_speech(text: impl Into<String>) -> SpeechEvent {
    passthrough(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_files_are_reported_before_loading() {
        let dir = PathBuf::from("/nonexistent/sense-voice");
        assert!(!files_present(&dir));
    }

    #[test]
    fn the_model_lives_under_the_config_dir() {
        let dir = model_dir();
        assert!(dir.ends_with(MODEL_DIR));
        assert!(dir.starts_with(crate::config::default_config_dir().unwrap_or_default()));
    }

    /// Regression: the in-process route used to batch audio until 30 s or EOF,
    /// so the first spoken command stalled. It must cut at the same pause the
    /// HTTP transcriber uses (`min_silence_ms`, 600 ms default).
    #[tokio::test(flavor = "multi_thread")]
    async fn in_process_adapter_commits_after_a_pause_not_at_the_30s_cap() {
        if !installed() {
            eprintln!("skipping: SenseVoice checkpoint not installed");
            return;
        }
        let (tx, rx) = futures::channel::mpsc::unbounded::<Pcm>();
        let ctx = Ctx {
            budget: None,
            execution_mode: Default::default(),
            command_origin: None,
            memory: Default::default(),
            session_id: "regression".into(),
            generation_id: 1,
            deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(30),
            cancellation_token: Default::default(),

            query_preview: None,
        };
        let mut events = (SenseVoice).open(ctx, rx.boxed());
        // 1.2 s of a loud tone (treated as speech) then keep the mic open with
        // digital silence: before the fix nothing was emitted until 30 s.
        let tone: Pcm = (0..1_200 * 16)
            .map(|i| (7_000.0 * (std::f64::consts::TAU * i as f64 / 40.0).cos()).round() as i16)
            .collect();
        let silence = vec![0i16; 320];
        let started = std::time::Instant::now();
        tokio::spawn(async move {
            let _ = tx.unbounded_send(tone);
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                if tx.unbounded_send(silence.clone()).is_err() {
                    return;
                }
            }
        });
        let final_seen = tokio::time::timeout(std::time::Duration::from_secs(8), async {
            loop {
                match events.next().await {
                    Some(Ok(SpeechEvent::Final(_))) => return true,
                    Some(Ok(_)) => continue,
                    _ => return false,
                }
            }
        })
        .await
        .expect("in-process SenseVoice must commit within 8 s, not at the 30 s cap");
        assert!(final_seen);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(8),
            "took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn only_a_loopback_sensevoice_profile_runs_in_process() {
        let profile = |endpoint: &str, model: &str| ProfileConfig {
            cache: None,
            adapter: "openai-transcribe".into(),
            model: Some(model.into()),
            endpoint: Some(endpoint.into()),
            api_key_env: None,
            thinking: None,
            reasoning_effort: None,
            timeout_secs: None,
            vision_max_edge: None,
            prompt: None,
        };
        assert!(is_local_sense_voice(&profile(
            "http://127.0.0.1:18190/v1",
            "sensevoice"
        )));
        assert!(is_local_sense_voice(&profile(
            "http://localhost:18190/v1",
            "SenseVoice"
        )));
        // A remote endpoint stays on the HTTP path.
        assert!(!is_local_sense_voice(&profile(
            "https://api.siliconflow.cn/v1",
            "sensevoice"
        )));
        // Any other model name is somebody else's server.
        assert!(!is_local_sense_voice(&profile(
            "http://127.0.0.1:18190/v1",
            "whisper-1"
        )));
    }

    #[test]
    fn empty_samples_decode_to_no_text() {
        assert_eq!(transcribe(&[]).unwrap(), "");
    }
}
