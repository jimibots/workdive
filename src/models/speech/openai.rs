//! Split live audio into bounded WAVs. Only a confirmed pause commits the
//! joined utterance. File transcription also flushes its last WAV on EOF.
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use futures::{FutureExt, StreamExt};
use tokio::time::{Duration, Instant, timeout_at};
use uuid::Uuid;

use super::{Ctx, Input, ModelError, Output, Pcm, ProfileConfig, Speech, SpeechEvent};
use crate::models::brain::transport::{Events, Transport, invalid_response, output};
use crate::models::exchange::{
    bounded::{BoundedWire, Reports},
    usage::Billing,
};

const RATE: usize = 16_000;
const BLOCK: usize = RATE / 50;
const PRE_ROLL: usize = 4 * BLOCK; // 80 ms, including the first loud block
/// Silero reports speech about 100-150 ms after the acoustic onset; keep
/// enough lead-in so the first syllable is never clipped.
const VAD_PREROLL: usize = RATE * 2 / 5;
const MIN_FLOOR: f32 = 160.0;
const MAX_FLOOR: f32 = 512.0;
pub(super) const MAX_SAMPLES: usize = RATE * 30;
const SILENCE: usize = RATE * 2 / 5;
const PREVIEW_CHARS: usize = 512;
const PREVIEW_INTERVAL: Duration = Duration::from_millis(100);
/// While someone is still speaking, a local recognizer is asked for a fresh
/// snapshot each time this much new audio has arrived, so the HUD can show
/// words before the first pause instead of waiting for `early_asr_ms` quiet.
const TALK_PREVIEW_SAMPLES: usize = RATE / 2;

fn stream_rejected(message: &str) -> bool {
    let status = message
        .split_once(" (")
        .map_or(message, |(status, _)| status);
    matches!(status, "HTTP 400" | "HTTP 422" | "HTTP 501")
}

#[derive(Clone)]
pub(super) struct Transcriber {
    billing: Billing,
    local: bool,
    timeout_secs: Option<u64>,
    transport: Transport,
    model: String,
    /// Style and vocabulary hint for the recognizer. Whisper defaults to
    /// traditional characters and drops domain nouns (记录/纪要/截图); a
    /// simplified-Chinese hint plus the operator's own word list fixes most
    /// of that without touching the acoustics.
    prompt: Option<String>,
    streaming: Arc<AtomicBool>,
}

impl Transcriber {
    pub fn new(
        profile: &ProfileConfig,
        key: Option<&str>,
        billing: Billing,
    ) -> Result<Self, ModelError> {
        let endpoint = profile.endpoint_url()?;
        let transport = Transport::new(endpoint, key, "authorization")?;
        if transport.websocket() {
            return Err(ModelError::Config(
                "Transcription requires an HTTP endpoint".into(),
            ));
        }
        let model = profile
            .model_id()
            .ok_or_else(|| ModelError::Config("Transcription requires a model".into()))?;
        let prompt = profile
            .prompt
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_owned);
        Ok(Self {
            billing,
            timeout_secs: profile.timeout_secs,
            local: url::Url::parse(endpoint)
                .ok()
                .is_some_and(|url| super::loopback(&url)),
            transport,
            streaming: Arc::new(AtomicBool::new(model != "whisper-1")),
            model,
            prompt,
        })
    }

    async fn transcribe(
        &self,
        ctx: &Ctx,
        pcm: Pcm,
        previews: Option<&Events<SpeechEvent>>,
        controlled: bool,
    ) -> Result<String, ModelError> {
        let try_stream = self.streaming.load(Ordering::Relaxed);
        let send = async |stream| {
            let boundary = Uuid::new_v4().simple().to_string();
            let request = self
                .transport
                .post("/audio/transcriptions")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(multipart(
                    &boundary,
                    &self.model,
                    self.prompt.as_deref(),
                    &pcm,
                    stream,
                ));
            BoundedWire::start(
                ctx,
                &self.billing,
                self.timeout_secs,
                Reports::Cumulative(None),
                || request,
            )
            .await
            .map_err(|e| e.error)
        };
        let (mut records, retried_without_streaming) = match send(try_stream).await {
            Ok(records) => (records, false),
            Err(ModelError::Transport(ref msg)) if try_stream && stream_rejected(msg) => {
                (send(false).await?, true)
            }
            Err(error) => return Err(error),
        };
        let mut text = String::new();
        let mut due = None;
        let mut dirty = false;
        loop {
            let mut next = std::pin::pin!(records.next());
            // Coalesce each burst without cancelling the pending record read.
            let record = match (controlled, previews, due) {
                (true, Some(events), Some(at)) => match timeout_at(at, &mut next).await {
                    Ok(record) => record,
                    Err(_) => {
                        emit_preview(events, &text).await?;
                        due = None;
                        next.await
                    }
                },
                _ => next.await,
            };
            let Some(record) = record.map_err(|e| e.error)? else {
                break;
            };
            match record["type"].as_str() {
                Some("transcript.text.delta") => {
                    let delta = record["delta"].as_str().ok_or_else(invalid_response)?;
                    if let Some(events) = previews
                        && !delta.is_empty()
                    {
                        text.push_str(delta);
                        if text.len() > PREVIEW_CHARS * 4 {
                            text = preview(&text);
                        }
                        let now = Instant::now();
                        if controlled {
                            due.get_or_insert(now + PREVIEW_INTERVAL);
                        } else if due.is_none_or(|at| now >= at) {
                            emit_preview(events, &text).await?;
                            due = Some(now + PREVIEW_INTERVAL);
                            dirty = false;
                        } else {
                            dirty = true;
                        }
                    }
                }
                Some("transcript.text.done") | None => {
                    let final_text = record["text"].as_str().ok_or_else(invalid_response)?;
                    if retried_without_streaming {
                        self.streaming.store(false, Ordering::Relaxed);
                    }
                    if let Some(events) = previews
                        && dirty
                    {
                        emit_preview(events, &text).await?;
                    }
                    return Ok(if super::meaningful_transcript(final_text) {
                        final_text.into()
                    } else {
                        String::new()
                    });
                }
                _ => {}
            }
        }
        Err(ModelError::Protocol(
            "Transcription ended without final text".into(),
        ))
    }
}

async fn emit_preview(events: &Events<SpeechEvent>, text: &str) -> Result<(), ModelError> {
    let shown = preview(text);
    if super::meaningful_transcript(&shown) {
        events.emit(SpeechEvent::Partial(shown)).await?;
    }
    Ok(())
}

fn preview(text: &str) -> String {
    if let Some((index, ch)) = text.char_indices().rev().nth(PREVIEW_CHARS - 1)
        && index > 0
    {
        format!("…{}", &text[index + ch.len_utf8()..])
    } else {
        text.into()
    }
}

pub(super) fn append_segment(text: &mut String, segment: &str) {
    if !text.is_empty()
        && !segment.is_empty()
        && !text.ends_with(char::is_whitespace)
        && !segment.starts_with(char::is_whitespace)
    {
        text.push(' ');
    }
    text.push_str(segment);
}

// Zero padding can share a block with a short clip. Keep it in the WAV
// and count the trailing samples toward the pause without diluting the RMS.
fn block_level(block: &[i16]) -> (f32, usize) {
    let Some(last) = block.iter().rposition(|&s| s != 0) else {
        return (0.0, block.len());
    };
    let first = block.iter().take_while(|&&s| s == 0).count();
    let signal = &block[first..=last];
    let energy: i64 = signal.iter().map(|&s| i64::from(s).pow(2)).sum();
    let rms = (energy as f32 / signal.len() as f32).sqrt();
    (rms, block.len() - last - 1)
}

struct VoiceGate {
    floor: f32,
    pre_roll: VecDeque<i16>,
    controlled: bool,
    pending_samples: usize,
    in_speech: bool,
    quiet: usize,
    samples: Vec<i16>,
    vad: Option<super::vad::SileroVad>,
}

impl VoiceGate {
    fn new(use_vad: bool) -> Self {
        let vad = if use_vad {
            super::vad::SileroVad::create()
        } else {
            None
        };
        if use_vad && vad.is_none() {
            tracing::warn!("Silero VAD unavailable; using the energy gate");
        }
        Self {
            floor: MIN_FLOOR,
            controlled: false,
            pre_roll: VecDeque::with_capacity(PRE_ROLL),
            pending_samples: 0,
            in_speech: false,
            quiet: 0,
            samples: Vec::new(),
            vad,
        }
    }

    // A clip consisting of just one loud block can also be confirmed by
    // digital silence or EOF. A lone spike amid mic noise doesn't qualify.
    fn isolated_burst(&self) -> bool {
        self.pending_samples != 0 && self.pending_samples == self.pre_roll.len()
    }

    /// Whether `block` carries speech. With Silero the acoustic model decides;
    /// without it the adaptive RMS floor does, exactly as before.
    fn speech(&mut self, block: &[i16], level: f32) -> bool {
        match self.vad.as_mut() {
            Some(vad) => vad.push(block),
            None => level >= 2.0 * self.floor,
        }
    }

    fn starts(&mut self, block: &[i16], level: f32, speech: bool) -> bool {
        let vad = self.vad.is_some();
        let loud = if vad {
            speech
        } else {
            level >= 3.0 * self.floor
        };
        if (loud && self.pending_samples != 0) || (!vad && level == 0.0 && self.isolated_burst()) {
            self.pending_samples = 0;
            return true;
        }

        self.pending_samples = if loud { block.len() } else { 0 };
        // At startup the onset threshold can be below MAX_FLOOR. Let even
        // an unconfirmed peak in the ambient range inform the next block.
        if !loud || level <= MAX_FLOOR {
            // Adapt upward quickly within the ambient cap so a short warm-up noise
            // raises the noise floor before speech starts, while decaying slowly.
            let alpha = if level > self.floor { 0.40 } else { 0.05 };
            self.floor = (self.floor + alpha * (level - self.floor)).clamp(MIN_FLOOR, MAX_FLOOR);
        }
        if level == 0.0 && !self.controlled && !vad {
            self.pre_roll.clear();
        } else {
            let excess = (self.pre_roll.len() + block.len()).saturating_sub(if vad {
                VAD_PREROLL
            } else if self.controlled {
                RATE / 10 + BLOCK
            } else {
                PRE_ROLL
            });
            self.pre_roll.drain(..excess);
            self.pre_roll.extend(block);
        }
        false
    }
}

pub(super) enum Segment {
    Start,
    /// Pause candidate before a commit; its transcript can be reused by the
    /// upload that commits the same audio.
    Early(Pcm),
    /// Talk-time snapshot while speech is still arriving. Shown as a partial
    /// but never reused for a commit.
    Preview(Pcm),
    Retract,
    Upload {
        samples: Pcm,
        finish: bool,
    },
}

pub(super) fn segments(
    ctx: Ctx,
    mut pcm: Input<Pcm>,
    mut policy: Option<super::CapturePolicy>,
    local: bool,
) -> Output<Segment> {
    output(ctx, move |events| async move {
        let use_vad = policy
            .as_ref()
            .is_some_and(|p| p.vad == crate::config::SpeechVad::Silero);
        let mut gate = VoiceGate::new(use_vad);
        gate.controlled = policy.is_some();
        let eot = policy.as_mut().and_then(|p| p.eot.take());
        let mut previous_tail = Vec::new();
        let mut extended = false;
        let (early, silence, minimum, check) = policy.map_or((SILENCE, SILENCE, 0, None), |cfg| {
            (cfg.early, cfg.silence, cfg.minimum, cfg.check)
        });
        let mut block = Vec::with_capacity(BLOCK);
        let mut speculative = false;
        let mut rolled = false;
        let mut voiced = 0;
        // Audio length covered by the last talk-time preview of this utterance.
        let mut previewed = 0usize;
        let mut frame = Vec::new().into_iter();
        loop {
            let mut eof = false;
            while block.len() < BLOCK {
                if let Some(sample) = frame.next() {
                    block.push(sample);
                    if gate.samples.len() + block.len() == MAX_SAMPLES {
                        break;
                    }
                    if gate.vad.is_none()
                        && gate.in_speech
                        && [
                            early,
                            if extended {
                                silence.saturating_mul(2)
                            } else {
                                silence
                            },
                        ]
                        .contains(&(gate.quiet + block.len()))
                        && block_level(&block).0 < 2.0 * gate.floor
                    {
                        break;
                    }
                } else if let Some(next) = pcm.next().await {
                    tokio::task::consume_budget().await;
                    frame = next.into_iter();
                } else {
                    eof = true;
                    break;
                }
            }
            let (level, padding) = block_level(&block);
            let speech = gate.speech(&block, level);
            if !gate.in_speech {
                let pending = gate.pending_samples;
                if !gate.starts(&block, level, speech) {
                    gate.quiet = padding;
                    block.clear();
                    if !eof {
                        continue;
                    }
                    if !gate.isolated_burst() || minimum > 0 {
                        break;
                    }
                }
                voiced = pending;
                gate.samples.extend(gate.pre_roll.drain(..));
                if voiced >= minimum {
                    events.emit(Segment::Start).await?;
                }
            }
            gate.samples.extend_from_slice(&block);
            if !speech {
                gate.quiet += block.len();
            } else {
                let previous = voiced;
                voiced += block.len() - padding;
                if previous < minimum && voiced >= minimum {
                    events.emit(Segment::Start).await?;
                }
                gate.quiet = padding;
                extended = false;
                if speculative {
                    events.emit(Segment::Retract).await?;
                    speculative = false;
                }
            }
            block.clear();
            let full = gate.samples.len() >= MAX_SAMPLES;
            let mut pause = gate.quiet >= silence && check.is_none_or(|test| test(&gate.samples));
            if pause
                && voiced >= minimum
                && let Some(sidecar) = &eot
            {
                // A low probability can extend this pause once, never shorten
                // the configured silence or defer an utterance indefinitely.
                if !extended {
                    extended = !sidecar.complete(&previous_tail, &gate.samples).await;
                }
                pause = !extended || gate.quiet >= silence.saturating_mul(2);
            }
            gate.in_speech = !pause;
            if gate.controlled && full && !pause {
                if eot.is_some() {
                    previous_tail =
                        gate.samples[MAX_SAMPLES - crate::models::wire::turn::WINDOW..].to_vec();
                }
                events
                    .emit(Segment::Upload {
                        samples: std::mem::take(&mut gate.samples),
                        finish: false,
                    })
                    .await?;
                rolled = true;
                speculative = false;
                previewed = 0;
            } else if eof || full || pause {
                if gate.controlled && pause {
                    let keep = gate.quiet.min(RATE / 10).min(gate.samples.len());
                    gate.pre_roll
                        .extend(&gate.samples[gate.samples.len() - keep..]);
                }
                // Only a real pause can commit a live utterance. A quiet tail
                // across the WAV boundary needs no additional transcription.
                let has_voice = gate.samples.len() > gate.quiet;
                if (!gate.controlled || pause) && (rolled || has_voice) && voiced >= minimum {
                    if !has_voice {
                        gate.samples.clear();
                    }
                    events
                        .emit(Segment::Upload {
                            samples: std::mem::take(&mut gate.samples),
                            finish: true,
                        })
                        .await?;
                } else if speculative || rolled {
                    events.emit(Segment::Retract).await?;
                }
                gate.samples.clear();
                speculative = false;
                rolled = false;
                extended = false;
                previous_tail.clear();
                previewed = 0;
                if let Some(vad) = gate.vad.as_mut() {
                    // Forget the finished utterance so its decay cannot judge
                    // the next command.
                    vad.reset();
                }
            } else if !speculative
                && local
                && early < silence
                && gate.quiet >= early.max(1)
                && voiced >= minimum
                && gate.samples.len() > gate.quiet
            {
                speculative = true;
                previewed = gate.samples.len();
                events.emit(Segment::Early(gate.samples.clone())).await?;
            } else if local
                && gate.controlled
                && gate.in_speech
                && early < silence
                && voiced >= minimum
                && gate.samples.len() > gate.quiet
                && gate.samples.len().saturating_sub(previewed) >= TALK_PREVIEW_SAMPLES
            {
                previewed = gate.samples.len();
                events.emit(Segment::Preview(gate.samples.clone())).await?;
            }
            if eof {
                break;
            }
        }
        Ok(())
    })
}

// Keep the microphone draining even while a committed upload or a Decider
// is pending. Bound the queue by utterance events, not by tiny PCM packets.
pub(super) fn continuous(mut segments: Output<Segment>) -> Output<Segment> {
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = tx.closed() => break,
                next = segments.next() => {
                    let Some(event) = next else { break };
                    if tx.send(event).await.is_err() { break; }
                }
            }
        }
    });
    futures::stream::poll_fn(move |cx| rx.poll_recv(cx)).boxed()
}

impl Speech for Transcriber {
    fn open(&self, ctx: Ctx, pcm: Input<Pcm>) -> Output<SpeechEvent> {
        super::capture(ctx, pcm, self.local, |ctx, pcm, policy| {
            self.recognize(ctx, pcm, policy)
        })
    }
}

impl Transcriber {
    fn recognize(
        &self,
        ctx: Ctx,
        pcm: Input<Pcm>,
        policy: Option<super::CapturePolicy>,
    ) -> Output<SpeechEvent> {
        let controlled = policy.is_some();
        let free = self.local
            && self
                .billing
                .route()
                .is_none_or(|r| matches!(r.tariff, None | Some(crate::models::Tariff::FreeLocal)));
        let chunks = segments(ctx.clone(), pcm, policy, free);
        let mut chunks = if controlled {
            continuous(chunks)
        } else {
            chunks
        };
        let client = self.clone();
        output(ctx.clone(), move |events| async move {
            let request = |samples, preview: bool| {
                client
                    .transcribe(&ctx, samples, preview.then_some(&events), controlled)
                    .boxed()
            };
            // Dropping this single speculative future cancels its HTTP request.
            let mut active = None;
            let mut text: Option<String> = None;
            let mut prefix = String::new();
            let mut discard = false;
            // Talk-time snapshots: one request in flight, newest snapshot
            // queued behind it. A pause candidate, retraction or upload ends
            // the chain so an older preview can never overwrite newer text.
            let mut previewing = None;
            let mut queued_preview: Option<Pcm> = None;
            loop {
                tokio::select! {
                    biased;
                    chunk = chunks.next() => match chunk.transpose()? {
                        None => return Ok(()),
                        Some(Segment::Start) => events.emit(SpeechEvent::SpeechStarted).await?,
                        Some(Segment::Early(samples)) => {
                            previewing = None;
                            queued_preview = None;
                            if !discard { active = Some(request(samples, prefix.is_empty())); }
                        }
                        Some(Segment::Preview(samples)) => {
                            if discard || samples.is_empty() {
                                // Nothing in this snapshot yet.
                            } else if previewing.is_some() {
                                queued_preview = Some(samples);
                            } else {
                                previewing = Some(request(samples, false));
                            }
                        }
                        Some(Segment::Retract) => {
                            active = None;
                            text = None;
                            previewing = None;
                            queued_preview = None;
                            events.emit(SpeechEvent::Partial(String::new())).await?;
                        }
                        Some(Segment::Upload { samples, finish }) => {
                            previewing = None;
                            queued_preview = None;
                            if let Some(done) = text.take() {
                                append_segment(&mut prefix, &done);
                            } else if !discard && !samples.is_empty() {
                                let show_preview = finish && prefix.is_empty();
                                let upload = active.take().unwrap_or_else(|| request(samples, show_preview));
                                match upload.await {
                                    Ok(done) => append_segment(&mut prefix, &done),
                                    Err(ModelError::DeadlineExceeded) if controlled => {
                                        // A missing segment invalidates the whole command.
                                        // Keep draining the same mic through its next pause.
                                        tracing::warn!("Speech upload timed out, dropping incomplete utterance");
                                        prefix.clear();
                                        discard = true;
                                    }
                                    Err(error) => return Err(error),
                                }
                            }
                            if finish {
                                if !discard {
                                    events.emit(SpeechEvent::Final(std::mem::take(&mut prefix))).await?;
                                }
                                discard = false;
                                events.emit(SpeechEvent::SpeechEnded).await?;
                            }
                        }
                    },
                    result = async { active.as_mut().unwrap().await }, if active.is_some() => {
                        active = None;
                        // Retry a failed speculative upload only at commit.
                        if let Ok(done) = result {
                            let mut hypothesis = preview(&prefix);
                            append_segment(&mut hypothesis, &done);
                            let hypothesis = preview(&hypothesis);
                            if super::meaningful_transcript(&hypothesis) {
                                events.emit(SpeechEvent::Partial(hypothesis)).await?;
                            }
                            text = Some(done);
                        }
                    }
                    result = async { previewing.as_mut().unwrap().await }, if previewing.is_some() => {
                        previewing = None;
                        // A failed snapshot is silent: the commit still owns errors.
                        if let Ok(done) = result && !discard && !done.trim().is_empty() {
                            let mut hypothesis = preview(&prefix);
                            append_segment(&mut hypothesis, &done);
                            let hypothesis = preview(&hypothesis);
                            if super::meaningful_transcript(&hypothesis) {
                                events.emit(SpeechEvent::Partial(hypothesis)).await?;
                            }
                        }
                        if !discard && let Some(samples) = queued_preview.take() {
                            previewing = Some(request(samples, false));
                        }
                    }
                }
            }
        })
    }
}

// The frozen reqwest feature set omits multipart. Each upload has a fresh
// boundary, a model field, an optional stream field, and a little-endian PCM WAV.
fn multipart(
    boundary: &str,
    model: &str,
    prompt: Option<&str>,
    pcm: &[i16],
    stream: bool,
) -> Vec<u8> {
    let field =
        |name: &str| format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"");
    let mut bytes = format!("{}\r\n\r\n{model}\r\n", field("model")).into_bytes();
    if stream {
        bytes.extend(format!("{}\r\n\r\ntrue\r\n", field("stream")).bytes());
    }
    if let Some(prompt) = prompt {
        bytes.extend(format!("{}\r\n\r\n{prompt}\r\n", field("prompt")).bytes());
    }
    bytes.extend(
        format!(
            "{}; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n",
            field("file")
        )
        .bytes(),
    );

    let size = (pcm.len() * 2) as u32;
    bytes.extend(b"RIFF");
    bytes.extend((36 + size).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16_u32.to_le_bytes());
    bytes.extend(1_u16.to_le_bytes()); // PCM
    bytes.extend(1_u16.to_le_bytes()); // mono
    bytes.extend((RATE as u32).to_le_bytes());
    bytes.extend((RATE as u32 * 2).to_le_bytes());
    bytes.extend(2_u16.to_le_bytes());
    bytes.extend(16_u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(size.to_le_bytes());
    bytes.extend(pcm.iter().flat_map(|s| s.to_le_bytes()));
    bytes.extend(format!("\r\n--{boundary}--\r\n").bytes());
    bytes
}

#[cfg(test)]
mod tests {
    use super::{multipart, stream_rejected};

    #[test]
    fn retry_only_recognized_http_statuses_with_or_without_details() {
        for status in ["HTTP 400", "HTTP 422", "HTTP 501"] {
            assert!(stream_rejected(status));
            assert!(stream_rejected(&format!("{status} (unsupported stream)")));
        }
        for other in [
            "HTTP 4000",
            "HTTP 401",
            "HTTP 503 (HTTP 422)",
            "HTTP request failed",
        ] {
            assert!(!stream_rejected(other));
        }
    }

    #[test]
    fn prompt_field_is_optional_and_never_shifts_the_audio() {
        let pcm = [0_i16, 1, 2];
        let body = |prompt| {
            String::from_utf8_lossy(&multipart("b", "whisper-1", prompt, &pcm, false)).into_owned()
        };
        let plain = body(None);
        assert!(!plain.contains("name=\"prompt\""));
        assert!(plain.contains("name=\"file\"; filename=\"audio.wav\""));
        assert!(plain.ends_with("\r\n--b--\r\n"));
        let hinted = body(Some("以下是普通话的句子。"));
        assert!(hinted.contains("name=\"prompt\"\r\n\r\n以下是普通话的句子。\r\n"));
        // The hint precedes the file part, and the WAV bytes stay identical.
        assert!(hinted.find("name=\"prompt\"").unwrap() < hinted.find("filename=").unwrap());
        assert!(hinted.ends_with("\r\n--b--\r\n"));
    }
}
