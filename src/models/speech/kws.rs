//! Streaming keyword spotter (acoustic wake word) backed by sherpa-onnx.
//!
//! The KWS model is small (~5.5 MB, four files) and ships in the repository
//! under `assets/models/kws/`; it is compiled into the binary and unpacked to
//! `~/.config/workdive/models/kws/` on first use so no download is needed.
//! The spotter only answers "was one of the wake words spoken?": it never
//! transcribes, never sends audio anywhere and drops every frame it has seen
//! once the gate is dropped.
//!
//! Keywords are limited to a fixed built-in list, because the model needs
//! phoneme tokens (`ppinyin` for Chinese, CMU phones for English) that cannot
//! be generated on device.

use std::{
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    time::Duration,
};

use futures::StreamExt;
use tokio::sync::mpsc;

use crate::config::{EffectiveWake, WakeEngine};
use crate::models::brain::transport::output;
use crate::models::{Ctx, Input, ModelError, Output, Pcm, Speech, SpeechEvent};

/// Directory under `models/` that holds the keyword-spotter checkpoint.
pub const MODEL_DIR: &str = "kws";
/// Files the spotter loads, in `assets/models/kws/` and the config directory.
pub const FILES: [&str; 4] = [
    "encoder-epoch-13-avg-2-chunk-16-left-64.int8.onnx",
    "decoder-epoch-13-avg-2-chunk-16-left-64.onnx",
    "joiner-epoch-13-avg-2-chunk-16-left-64.int8.onnx",
    "tokens.txt",
];

/// Built-in wake phrases: `(display text, keyword token line)`.
///
/// Each line ends in `@...` with the display text the spotter reports; the
/// text is what `WakeWord` carries and what `wake.words` must contain. Chinese
/// lines use `ppinyin` tokens (initial + final with tone), the English line
/// uses CMU phones, both checked against `tokens.txt`.
pub const BUILTIN: [(&str, &str); 7] = [
    ("你好小迪", "n ǐ h ǎo x iǎo d í @你好小迪"),
    ("嗨小迪", "h āi x iǎo d í @嗨小迪"),
    ("小迪小迪", "x iǎo d í x iǎo d í @小迪小迪"),
    ("你好助手", "n ǐ h ǎo zh ù sh ǒu @你好助手"),
    ("你好戴夫", "n ǐ h ǎo d ài f ū @你好戴夫"),
    ("嗨戴夫", "h āi d ài f ū @嗨戴夫"),
    ("Hey Dive", "HH EY1 D AY1 V @Hey Dive"),
];

/// Whether `word` is one of the built-in wake phrases (the KWS model can only
/// be asked for those; custom words need tokens that cannot be made on device).
pub fn is_builtin(word: &str) -> bool {
    let word = word.trim();
    BUILTIN
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case(word))
}

/// The `keywords.txt` content for a set of configured words, or an error when
/// a word is not in the built-in list. Every configured word must exist so a
/// typo is reported instead of silently listening for nothing; duplicates
/// collapse to one line.
pub fn keyword_lines(words: &[String]) -> Result<String, String> {
    let mut lines: Vec<&str> = Vec::with_capacity(words.len());
    for word in words {
        let word = word.trim();
        let Some((_, line)) = BUILTIN
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(word))
        else {
            return Err(format!("Unknown wake word: {word}"));
        };
        if !lines.contains(line) {
            lines.push(line);
        }
    }
    if lines.is_empty() {
        return Err("No wake words configured".into());
    }
    Ok(lines.join("\n") + "\n")
}

/// Display name of a configured word as the spotter reports it.
pub fn display_name(word: &str) -> String {
    BUILTIN
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(word.trim()))
        .map(|(name, _)| (*name).to_owned())
        .unwrap_or_else(|| word.trim().to_owned())
}

/// Where the unpacked checkpoint lives: the same directory as the speech
/// models (`~/.config/workdive/models/kws/`).
pub fn model_dir() -> PathBuf {
    crate::config::default_config_dir()
        .unwrap_or_default()
        .join("models")
        .join(MODEL_DIR)
}

const ENCODER: &[u8] =
    include_bytes!("../../../assets/models/kws/encoder-epoch-13-avg-2-chunk-16-left-64.int8.onnx");
const DECODER: &[u8] =
    include_bytes!("../../../assets/models/kws/decoder-epoch-13-avg-2-chunk-16-left-64.onnx");
const JOINER: &[u8] =
    include_bytes!("../../../assets/models/kws/joiner-epoch-13-avg-2-chunk-16-left-64.int8.onnx");
const TOKENS: &[u8] = include_bytes!("../../../assets/models/kws/tokens.txt");

fn embedded(name: &str) -> Option<&'static [u8]> {
    match name {
        "encoder-epoch-13-avg-2-chunk-16-left-64.int8.onnx" => Some(ENCODER),
        "decoder-epoch-13-avg-2-chunk-16-left-64.onnx" => Some(DECODER),
        "joiner-epoch-13-avg-2-chunk-16-left-64.int8.onnx" => Some(JOINER),
        "tokens.txt" => Some(TOKENS),
        _ => None,
    }
}

/// Persist the embedded checkpoint under `dir`. A same-sized file is reused;
/// anything else is rewritten atomically so a half-written file never reaches
/// onnxruntime.
pub fn install(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("Cannot create {}: {error}", dir.display()))?;
    for name in FILES {
        let bytes = embedded(name).ok_or_else(|| format!("Unknown KWS file: {name}"))?;
        let path = dir.join(name);
        if std::fs::metadata(&path)
            .map(|meta| meta.len() == bytes.len() as u64)
            .unwrap_or(false)
        {
            continue;
        }
        let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
        std::fs::write(&tmp, bytes)
            .map_err(|error| format!("Cannot write {}: {error}", tmp.display()))?;
        std::fs::rename(&tmp, &path)
            .map_err(|error| format!("Cannot install {}: {error}", path.display()))?;
    }
    Ok(())
}

/// Whether every KWS file is on disk with the expected size.
pub fn installed(dir: &Path) -> bool {
    FILES.iter().all(|name| {
        embedded(name).is_some_and(|bytes| {
            std::fs::metadata(dir.join(name))
                .map(|meta| meta.len() == bytes.len() as u64)
                .unwrap_or(false)
        })
    })
}

/// One streaming keyword spotter instance plus its stream.
struct Spotter {
    spotter: sherpa_onnx::KeywordSpotter,
    stream: sherpa_onnx::OnlineStream,
}

impl Spotter {
    fn create(dir: &Path, keywords: &str, threshold: f32, score: f32) -> Result<Self, String> {
        let mut config = sherpa_onnx::KeywordSpotterConfig::default();
        config.model_config.transducer.encoder = Some(dir.join(FILES[0]).display().to_string());
        config.model_config.transducer.decoder = Some(dir.join(FILES[1]).display().to_string());
        config.model_config.transducer.joiner = Some(dir.join(FILES[2]).display().to_string());
        config.model_config.tokens = Some(dir.join(FILES[3]).display().to_string());
        config.model_config.num_threads = 1;
        config.model_config.debug = false;
        config.max_active_paths = 4;
        config.num_trailing_blanks = 1;
        config.keywords_score = score;
        config.keywords_threshold = threshold;
        config.keywords_buf = Some(keywords.to_owned());
        let spotter = sherpa_onnx::KeywordSpotter::create(&config)
            .ok_or_else(|| "sherpa-onnx refused the KWS configuration".to_string())?;
        let stream = spotter.create_stream();
        Ok(Self { spotter, stream })
    }

    /// Feed PCM; returns the display text of a hit, or `None`. After a hit the
    /// stream is reset so the same keyword cannot trigger again inside the
    /// following instruction.
    fn push(&mut self, pcm: &[i16]) -> Option<String> {
        let samples: Vec<f32> = pcm
            .iter()
            .map(|&sample| f32::from(sample) / 32_768.0)
            .collect();
        let mut hit = None;
        for chunk in samples.chunks(1024).filter(|chunk| !chunk.is_empty()) {
            self.stream.accept_waveform(16_000, chunk);
            while self.spotter.is_ready(&self.stream) {
                self.spotter.decode(&self.stream);
                if let Some(result) = self.spotter.get_result(&self.stream) {
                    let keyword = result.keyword.trim().to_owned();
                    if !keyword.is_empty() {
                        hit = Some(keyword);
                        self.spotter.reset(&self.stream);
                    }
                }
            }
        }
        hit
    }
}

/// One command window opened by a wake-word hit. Audio is handed to the real
/// recognizer through a bounded channel; the window owns the recognizer stream
/// and the cancellation token that ends it.
struct Window {
    audio: mpsc::Sender<Pcm>,
    recognizer: Output<SpeechEvent>,
    cancel: tokio_util::sync::CancellationToken,
    /// True once the recognizer reported speech onset; the idle deadline
    /// applies only before that.
    started: bool,
    deadline: tokio::time::Instant,
}

impl Window {
    fn open(
        speech: Arc<dyn Speech>,
        ctx: &Ctx,
        wake: &EffectiveWake,
        config: &crate::control::ControlConfig,
    ) -> Self {
        let (audio, mut rx) = mpsc::channel::<Pcm>(16);
        let cancel = ctx.cancellation_token.child_token();
        let mut inner = config.clone();
        // The gate already decided which frames are heard; the legacy
        // `wake_enabled` local-only lock would otherwise hide them again.
        inner.wake_enabled = false;
        let mut inner_ctx = ctx.clone();
        inner_ctx.cancellation_token = cancel.clone();
        let pcm = futures::stream::poll_fn(move |cx| Pin::new(&mut rx).poll_recv(cx)).boxed();
        let recognizer = super::open_with_turncheck(speech.as_ref(), inner_ctx, pcm, &inner, None);
        let span = Duration::from_millis(wake.command_window_ms.max(1));
        Self {
            audio,
            recognizer,
            cancel,
            started: false,
            deadline: tokio::time::Instant::now() + span,
        }
    }
}

/// Acoustic gate in front of the real recognizer.
///
/// While no wake word has been heard the microphone frames only feed the
/// spotter; nothing reaches any recognizer and nothing leaves the machine.
/// A hit emits [`SpeechEvent::WakeWord`], opens a command window of
/// `wake.command_window_ms`, and from then on every frame (and every
/// recognizer event) belongs to the ordinary controlled capture pipeline. If
/// no speech starts before the deadline the recognizer is cancelled, a
/// `SpeechEnded` clears the HUD, and the gate goes back to waiting.
///
/// The fallback to plain `open_controlled` on a configuration problem keeps a
/// broken spotter from silencing voice input entirely.
pub fn open_gated(
    speech: Arc<dyn Speech>,
    ctx: Ctx,
    pcm: Input<Pcm>,
    wake: &EffectiveWake,
    config: &crate::control::ControlConfig,
) -> Output<SpeechEvent> {
    if wake.engine != WakeEngine::Kws || !wake.enabled {
        return super::open_controlled(speech.as_ref(), ctx, pcm, config);
    }
    let keywords = match keyword_lines(&wake.words) {
        Ok(keywords) => keywords,
        Err(error) => {
            tracing::warn!("Wake gate disabled: {error}");
            return super::open_controlled(speech.as_ref(), ctx, pcm, config);
        }
    };
    let dir = model_dir();
    if let Err(error) = install(&dir) {
        tracing::warn!("Wake model unavailable: {error}");
        return super::open_controlled(speech.as_ref(), ctx, pcm, config);
    }
    let spotter = match Spotter::create(&dir, &keywords, wake.threshold, wake.score) {
        Ok(spotter) => spotter,
        Err(error) => {
            tracing::warn!("Wake spotter unavailable: {error}");
            return super::open_controlled(speech.as_ref(), ctx, pcm, config);
        }
    };
    let wake_for_window = wake.clone();
    let config = Arc::new(config.clone());
    output(ctx.clone(), move |events| async move {
        let events = events;
        let mut pcm = pcm;
        let mut spotter = spotter;
        loop {
            // Waiting for the wake word: only the spotter sees the audio.
            // The stop cue (three claps) is acoustic and independent of the
            // spotter, but it only matters to an active turn, which cannot
            // exist while the gate is waiting.
            let Some(word) = wait_for_word(&mut spotter, &mut pcm, &ctx).await? else {
                return Ok(());
            };
            tracing::info!(keyword = %word, "Wake word detected");
            events.emit(SpeechEvent::WakeWord(word)).await?;
            let mut window = Window::open(speech.clone(), &ctx, &wake_for_window, &config);
            // The command window: recognizer events and frames until the
            // instruction completes, the window expires, or the mic ends.
            loop {
                tokio::select! {
                    biased;
                    _ = ctx.cancellation_token.cancelled() => {
                        window.cancel.cancel();
                        return Err(ModelError::Cancelled);
                    }
                    _ = tokio::time::sleep_until(window.deadline), if !window.started => {
                        window.cancel.cancel();
                        events.emit(SpeechEvent::SpeechEnded).await?;
                        break;
                    }
                    event = window.recognizer.next() => {
                        match event {
                            Some(Ok(SpeechEvent::SpeechStarted)) => {
                                window.started = true;
                                events.emit(SpeechEvent::SpeechStarted).await?;
                            }
                            Some(Ok(SpeechEvent::Final(text))) => {
                                window.cancel.cancel();
                                events.emit(SpeechEvent::Final(text)).await?;
                                break;
                            }
                            Some(Ok(SpeechEvent::SpeechEnded)) if !window.started => {
                                window.cancel.cancel();
                                events.emit(SpeechEvent::SpeechEnded).await?;
                                break;
                            }
                            Some(Ok(event @ (SpeechEvent::Partial(_) | SpeechEvent::Audio(_)
                                | SpeechEvent::EmergencyStop | SpeechEvent::SpeechEnded))) => {
                                events.emit(event).await?;
                            }
                            Some(Ok(SpeechEvent::WakeWord(_))) => {}
                            Some(Err(ModelError::Cancelled)) => {
                                window.cancel.cancel();
                                break;
                            }
                            Some(Err(error)) => {
                                window.cancel.cancel();
                                return Err(error);
                            }
                            None => {
                                window.cancel.cancel();
                                break;
                            }
                        }
                    }
                    frame = pcm.next() => {
                        let Some(frame) = frame else {
                            window.cancel.cancel();
                            return Ok(());
                        };
                        // A full queue means the recognizer is behind: skip
                        // the newest frame rather than block the microphone.
                        let _ = window.audio.try_send(frame);
                    }
                }
            }
        }
    })
}

/// Feed microphone frames to the spotter until one of the wake words hits or
/// the microphone ends. Returns `None` on end of stream.
async fn wait_for_word(
    spotter: &mut Spotter,
    pcm: &mut Input<Pcm>,
    ctx: &Ctx,
) -> Result<Option<String>, ModelError> {
    loop {
        let frame = tokio::select! {
            biased;
            _ = ctx.cancellation_token.cancelled() => return Err(ModelError::Cancelled),
            frame = pcm.next() => match frame {
                Some(frame) => frame,
                None => return Ok(None),
            },
        };
        if let Some(word) = spotter.push(&frame) {
            return Ok(Some(word));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_words_are_spelled_out_in_tokens_and_each_line_ends_in_a_display_name() {
        let words: Vec<String> = BUILTIN.iter().map(|(name, _)| (*name).to_owned()).collect();
        let lines = keyword_lines(&words).unwrap();
        assert!(lines.ends_with('\n'));
        assert_eq!(lines.lines().count(), BUILTIN.len());
        for line in lines.lines() {
            let (tokens, display) = line.split_once('@').expect("display suffix");
            assert!(!tokens.trim().is_empty(), "{line}");
            assert!(!display.trim().is_empty(), "{line}");
        }
    }

    #[test]
    fn unknown_words_and_empty_lists_are_refused() {
        assert!(keyword_lines(&[]).is_err());
        assert!(keyword_lines(&["not a builtin word".into()]).is_err());
        assert!(is_builtin("你好小迪"));
        assert!(is_builtin("hey dive"));
        assert!(!is_builtin("你好世界"));
        assert_eq!(display_name("hey dive"), "Hey Dive");
    }

    #[test]
    fn duplicate_words_produce_one_line() {
        let words = vec!["你好小迪".to_owned(), "你好小迪".to_owned()];
        assert_eq!(keyword_lines(&words).unwrap().lines().count(), 1);
    }

    #[test]
    fn install_writes_every_file_and_installed_reports_it() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!installed(dir.path()));
        install(dir.path()).unwrap();
        assert!(installed(dir.path()));
        for name in FILES {
            assert!(dir.path().join(name).is_file(), "{name}");
        }
    }

    #[test]
    fn builtin_word_detects_in_a_bundled_recording() {
        // Pragmatic end-to-end check with the bundled model: the recording
        // says "你好小迪" and the bundled spotter must report that word.
        let dir = tempfile::tempdir().unwrap();
        install(dir.path()).unwrap();
        let keywords = keyword_lines(&["你好小迪".to_owned()]).unwrap();
        let mut spotter = Spotter::create(dir.path(), &keywords, 0.25, 1.0).unwrap();
        let wave = sherpa_onnx::Wave::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/kws/wake-zh.wav"
        ))
        .expect("bundled wake recording");
        let pcm: Vec<i16> = wave
            .samples()
            .iter()
            .map(|&sample| (sample * 32_768.0).round() as i16)
            .collect();
        let mut hit = None;
        for chunk in pcm.chunks(1024) {
            if let Some(word) = spotter.push(chunk) {
                hit = Some(word);
                break;
            }
        }
        // Trailing silence flushes the decoder's look-ahead.
        if hit.is_none() {
            hit = spotter.push(&vec![0i16; 16_000]);
        }
        assert_eq!(hit.as_deref(), Some("你好小迪"));
    }
}

#[cfg(test)]
mod gate_tests {
    use super::*;
    use crate::control::ControlConfig;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::mpsc;

    /// A speech double that records whether it was opened and never produces
    /// events on its own, so the gate's "nothing reaches the recognizer before
    /// the wake word" rule can be observed directly.
    struct Counting {
        opened: AtomicUsize,
    }

    impl Counting {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                opened: AtomicUsize::new(0),
            })
        }
    }

    impl Speech for Counting {
        fn open(&self, _ctx: Ctx, _pcm: Input<Pcm>) -> Output<SpeechEvent> {
            self.opened.fetch_add(1, Ordering::SeqCst);
            futures::stream::pending().boxed()
        }
    }

    fn ctx() -> Ctx {
        Ctx {
            budget: None,
            execution_mode: Default::default(),
            command_origin: None,
            memory: Default::default(),
            session_id: "mic".into(),
            generation_id: 1,
            deadline: tokio::time::Instant::now() + Duration::from_secs(10),
            cancellation_token: tokio_util::sync::CancellationToken::new(),
            query_preview: None,
        }
    }

    fn wake_gate_config() -> ControlConfig {
        let mut cfg = ControlConfig::default();
        cfg.wake = crate::config::EffectiveWake {
            enabled: true,
            engine: WakeEngine::Kws,
            mode: crate::config::WakeMode::WakeThenCommand,
            words: vec!["你好小迪".into()],
            command_window_ms: 6_000,
            threshold: 0.25,
            score: 1.0,
        };
        cfg.wake_enabled = true;
        cfg
    }

    fn recv_stream(mut rx: mpsc::Receiver<Pcm>) -> Input<Pcm> {
        futures::stream::poll_fn(move |cx| Pin::new(&mut rx).poll_recv(cx)).boxed()
    }

    fn zh_pcm() -> Vec<i16> {
        let wave = sherpa_onnx::Wave::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/kws/wake-zh.wav"
        ))
        .expect("bundled wake recording");
        wave.samples()
            .iter()
            .map(|&sample| (sample * 32_768.0).round() as i16)
            .collect()
    }

    async fn next_event(
        stream: &mut Output<SpeechEvent>,
    ) -> Option<Result<SpeechEvent, ModelError>> {
        tokio::time::timeout(Duration::from_secs(10), stream.next())
            .await
            .expect("gate event within timeout")
    }

    #[tokio::test]
    async fn silence_never_opens_the_recognizer() {
        let speech = Counting::new();
        let (mic, rx) = mpsc::channel::<Pcm>(64);
        let config = wake_gate_config();
        let mut stream = super::open_gated(
            speech.clone(),
            ctx(),
            recv_stream(rx),
            &config.effective_wake(),
            &config,
        );
        // A second of quiet: only the spotter sees frames; nothing is emitted.
        for _ in 0..8 {
            mic.try_send(vec![0i16; 2048]).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(50), stream.next()).await
        {
            panic!("the gate must stay silent while only background noise arrives");
        }
        assert_eq!(speech.opened.load(Ordering::SeqCst), 0);
        drop(mic);
    }

    #[tokio::test]
    async fn a_spoken_wake_word_opens_one_command_window() {
        let speech = Counting::new();
        let (mic, rx) = mpsc::channel::<Pcm>(128);
        let config = wake_gate_config();
        let mut stream = super::open_gated(
            speech.clone(),
            ctx(),
            recv_stream(rx),
            &config.effective_wake(),
            &config,
        );
        for chunk in zh_pcm().chunks(1024) {
            mic.try_send(chunk.to_vec()).unwrap();
        }
        // A live microphone keeps streaming after the word; the trailing
        // silence lets the streaming decoder flush its look-ahead.
        for _ in 0..8 {
            mic.try_send(vec![0i16; 1024]).unwrap();
        }
        let first = next_event(&mut stream).await;
        assert!(
            matches!(&first, Some(Ok(SpeechEvent::WakeWord(word))) if word == "你好小迪"),
            "the gate must report the wake word first, got {first:?}"
        );
        // One hit opens exactly one recognizer.
        assert_eq!(speech.opened.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_legacy_transcript_wake_never_installs_the_gate() {
        let speech = Counting::new();
        let mut cfg = ControlConfig::default();
        cfg.wake_enabled = true;
        cfg.wake_words = vec!["Dive".into()];
        let stream = super::open_gated(
            speech.clone(),
            ctx(),
            futures::stream::empty().boxed(),
            &cfg.effective_wake(),
            &cfg,
        );
        drop(stream);
        // The recognizer opens straight away (old behaviour); the spotter is
        // not involved at all.
        assert_eq!(speech.opened.load(Ordering::SeqCst), 1);
    }
}
