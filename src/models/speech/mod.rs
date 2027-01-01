mod eot;
mod keyword;
pub mod kws;
pub mod local;
mod openai;
mod vad;

pub use eot::with_eot;
pub use vad::SileroVad;

use std::sync::Arc;

use futures::{StreamExt, stream};

use super::{
    Ctx, Input, ModelError, Output, Pcm, ProfileConfig, Speech, SpeechEvent,
    exchange::usage::Billing,
};

/// Already-transcribed input bypasses STT. Speech::open accepts only PCM, so
/// passthrough also forwards raw audio unchanged for an audio-capable brain.
pub fn passthrough(text: impl Into<String>) -> SpeechEvent {
    SpeechEvent::Final(text.into())
}

impl SpeechEvent {
    /// The frozen event contract uses SpeechStarted to interrupt local playback.
    #[allow(non_upper_case_globals)]
    pub const BargeIn: Self = Self::SpeechStarted;
}

/// Stop / cancel phrases must always pass, even when they are a single
/// character ("停") or a short word. They arrive as `Partial` or `Final`.
const CONTROL_WORDS: &[&str] = &[
    "stop",
    "stop it",
    "stop now",
    "stop please",
    "emergency stop",
    "停止",
    "停",
    "停下",
    "停下来",
    "停一下",
    "停停",
    "快停",
    "别动",
    "住手",
    "先停",
    "стоп",
    "остановись",
    "экстренная остановка",
    "cancel",
    "cancel that",
    "never mind",
    "forget it",
    "取消",
    "取消吧",
    "算了",
    "不用了",
    "不要了",
    "先不用了",
    "отмена",
    "отмени",
    "отменить",
];

/// Filler words both Whisper and SenseVoice hallucinate on silence, breath or
/// room noise (after punctuation and whitespace are stripped, lowercased).
const FILLER_WORDS: &[&str] = &[
    "ok",
    "okay",
    "okey",
    "okey dokey",
    "okeydokey",
    "okok",
    "yes",
    "yeah",
    "yep",
    "yup",
    "no",
    "nope",
    "nah",
    "uh",
    "um",
    "hmm",
    "hm",
    "mm",
    "mmm",
    "ah",
    "oh",
    "eh",
    "bye",
    "goodbye",
    "thanks",
    "thank you",
    "thank you very much",
    "hello",
    "hi",
    "hey",
    "the",
    "you",
    "so",
    "and",
    "i",
    "it",
    "a",
    "test",
    "testing",
    "你好",
    "您好",
    "喂",
    "嗯",
    "嗯嗯",
    "啊",
    "啊啊",
    "呃",
    "哦",
    "哦哦",
    "噢",
    "好",
    "好的",
    "好吧",
    "好好",
    "是",
    "是的",
    "是是",
    "对",
    "对的",
    "行",
    "可以",
    "谢谢",
    "谢谢你",
    "谢谢大家",
    "再见",
    "拜拜",
    "测试",
    "字幕",
    "字幕由",
    "谢谢观看",
    "谢谢收看",
    "感谢观看",
    "请不吝点赞",
    "点赞",
    "订阅",
    "转发",
    "да",
    "нет",
    "привет",
    "спасибо",
    "хорошо",
    "ладно",
    "угу",
];

/// Whether a recognised transcript carries an instruction worth acting on.
///
/// SenseVoice and Whisper hallucinate punctuation-only text ("。") and short
/// fillers ("okay", "okey", "yes", "thank you") on silence or noise. Those
/// never become an instruction or a spoken caption: at least two
/// alphanumeric characters are required, except for known stop/cancel words.
pub fn meaningful_transcript(text: &str) -> bool {
    let mut normalized = String::new();
    for ch in text.to_lowercase().chars() {
        if ch.is_alphanumeric() {
            normalized.push(ch);
        } else if ch.is_whitespace() && !normalized.is_empty() && !normalized.ends_with(' ') {
            normalized.push(' ');
        }
    }
    let normalized = normalized.trim();
    if normalized.is_empty() {
        return false;
    }
    let compact: String = normalized.chars().filter(|c| !c.is_whitespace()).collect();
    if CONTROL_WORDS.contains(&normalized) || CONTROL_WORDS.contains(&compact.as_str()) {
        return true;
    }
    if FILLER_WORDS.contains(&normalized) || FILLER_WORDS.contains(&compact.as_str()) {
        return false;
    }
    compact.chars().count() > 1
}

/// How a short spoken control word should act, without asking a model.
/// Matching is on the whole utterance after punctuation/case cleanup, so
/// "取消订阅后打开设置" stays an ordinary command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpokenControl {
    None,
    Stop,
    Cancel,
}

pub fn spoken_control(text: &str) -> SpokenControl {
    let mut normalized = String::new();
    for ch in text.to_lowercase().chars() {
        if ch.is_alphanumeric() {
            normalized.push(ch);
        } else if ch.is_whitespace() && !normalized.is_empty() && !normalized.ends_with(' ') {
            normalized.push(' ');
        }
    }
    let normalized = normalized.trim();
    let compact: String = normalized.chars().filter(|c| !c.is_whitespace()).collect();
    let matches = |words: &[&str]| words.contains(&normalized) || words.contains(&compact.as_str());
    const STOP: &[&str] = &[
        "stop",
        "stop it",
        "stopnow",
        "stopplease",
        "pleasestop",
        "stopstop",
        "emergencystop",
        "停止",
        "停",
        "停下",
        "停下来",
        "停一下",
        "停停",
        "快停",
        "别动",
        "住手",
        "先停",
        "先停一下",
        "стоп",
        "остановись",
        "экстреннаяостановка",
    ];
    const CANCEL: &[&str] = &[
        "cancel",
        "cancelthat",
        "nevermind",
        "nevermindthat",
        "forgetit",
        "取消",
        "取消吧",
        "算了",
        "不用了",
        "不要了",
        "先不用了",
        "算了不用了",
        "отмена",
        "отмени",
        "отменить",
    ];
    if matches(STOP) {
        SpokenControl::Stop
    } else if matches(CANCEL) {
        SpokenControl::Cancel
    } else {
        SpokenControl::None
    }
}

struct Disabled;
pub(super) struct Passthrough;

impl Speech for Disabled {
    fn open(&self, _: Ctx, _: Input<Pcm>) -> Output<SpeechEvent> {
        stream::empty().boxed()
    }
}

impl Speech for Passthrough {
    fn open(&self, ctx: Ctx, pcm: Input<Pcm>) -> Output<SpeechEvent> {
        capture(ctx, pcm, false, |ctx, pcm, _| {
            futures::stream::unfold(Some((ctx.cancellation_token, pcm)), |state| async move {
                let (cancel, mut pcm) = state?;
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Some((Err(ModelError::Cancelled), None)),
                    frame = pcm.next() => {
                        frame.map(|audio| (Ok(SpeechEvent::Audio(audio)), Some((cancel, pcm))))
                    }
                }
            })
            .boxed()
        })
    }
}

pub fn build(
    profile: &ProfileConfig,
    api_key: Option<&str>,
) -> Result<Arc<dyn Speech>, ModelError> {
    bind(profile, api_key, Billing::default())
}

pub(super) fn bind(
    profile: &ProfileConfig,
    api_key: Option<&str>,
    billing: Billing,
) -> Result<Arc<dyn Speech>, ModelError> {
    match profile.adapter.as_str() {
        "disabled" => Ok(Arc::new(Disabled)),
        "passthrough" => Ok(Arc::new(Passthrough)),
        "gemini-live" => Ok(Arc::new(
            super::brain::gemini_live::Live::new(profile, api_key)?.routed(billing, false),
        )),
        "openai-realtime" => Ok(Arc::new(
            super::wire::realtime::OpenAiRealtime::client(
                profile,
                api_key,
                super::brain::MotorMode::Unspecified,
                true,
            )?
            .routed(billing, false),
        )),
        "openai-transcription" | "openai-transcribe" | "openai-stt" => {
            // A local `sensevoice` route always runs in-process instead of
            // calling a loopback server: no Python, no child process, no HTTP
            // hop. Its checkpoint is downloaded automatically on first use
            // (background, no user action); until it lands the first
            // utterance reports "not installed" instead of hanging.
            if local::is_local_sense_voice(profile) {
                if !local::installed() {
                    crate::local_stt::auto_download(crate::local_stt::Engine::SenseVoice);
                }
                tracing::info!("Speech: SenseVoice in-process (sherpa-onnx)");
                return Ok(Arc::new(local::SenseVoice));
            }
            Ok(Arc::new(openai::Transcriber::new(
                profile, api_key, billing,
            )?))
        }
        _ => Err(ModelError::Config("Unknown speech adapter".into())),
    }
}

// Speech::open is shared with streaming duplex adapters. Bind the per-owner
// policy only while constructing a stream, never globally across sessions.
pub type TurnCheck = fn(&[i16]) -> bool;

fn loopback(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain("localhost")) => true,
        _ => false,
    }
}

pub(super) struct CapturePolicy {
    eot: Option<eot::Sidecar>,
    early: usize,
    silence: usize,
    minimum: usize,
    check: Option<TurnCheck>,
    vad: crate::config::SpeechVad,
    // When wake is required, only a verified local recognizer can take PCM.
    local_only: Option<Input<Pcm>>,
}

tokio::task_local! {
    static POLICY: std::cell::RefCell<Option<CapturePolicy>>;
}

pub fn open_controlled(
    speech: &dyn Speech,
    ctx: Ctx,
    pcm: Input<Pcm>,
    config: &crate::control::ControlConfig,
) -> Output<SpeechEvent> {
    open_with_turncheck(speech, ctx, pcm, config, None)
}

/// Open the controlled microphone through the optional acoustic wake gate.
/// With `wake.engine == "kws"` the frames first feed the keyword spotter and
/// only a command window after a hit reaches the recognizer; every other
/// configuration behaves like [`open_controlled`].
pub fn open_microphone(
    speech: std::sync::Arc<dyn Speech>,
    ctx: Ctx,
    pcm: Input<Pcm>,
    config: &crate::control::ControlConfig,
) -> Output<SpeechEvent> {
    let wake = config.effective_wake();
    kws::open_gated(speech, ctx, pcm, &wake, config)
}

/// A local end-of-turn check may extend a pause, never shorten it.
pub fn open_with_turncheck(
    speech: &dyn Speech,
    ctx: Ctx,
    pcm: Input<Pcm>,
    config: &crate::control::ControlConfig,
    check: Option<TurnCheck>,
) -> Output<SpeechEvent> {
    let (pcm, local_only) = if config.wake_enabled {
        (stream::pending().boxed(), Some(pcm))
    } else {
        (pcm, None)
    };
    let samples = |ms: u64| (ms as usize).saturating_mul(16);
    let policy = CapturePolicy {
        early: samples(config.early_asr_ms),
        silence: samples(config.min_silence_ms),
        minimum: samples(config.min_speech_ms),
        check,
        vad: config.speech_vad,
        eot: None,
        local_only,
    };
    POLICY.sync_scope(std::cell::RefCell::new(Some(policy)), || {
        speech.open(ctx, pcm)
    })
}

/// Only built-in live microphone streams outlive the caller's request
/// deadline. Files and third-party Speech implementations keep their context.
pub(super) fn capture(
    mut ctx: Ctx,
    pcm: Input<Pcm>,
    loopback_stt: bool,
    open: impl FnOnce(Ctx, Input<Pcm>, Option<CapturePolicy>) -> Output<SpeechEvent>,
) -> Output<SpeechEvent> {
    let Some(mut policy) = POLICY.try_with(|slot| slot.take()).ok().flatten() else {
        return open(ctx, pcm, None);
    };
    let pcm = match policy.local_only.take() {
        Some(local) if loopback_stt => local,
        Some(_) => {
            return stream::once(async {
                Err(ModelError::Config(
                    "Wake words require local transcription".into(),
                ))
            })
            .boxed();
        }
        None => pcm,
    };
    // Match the owner's warm dialogue horizon. Cancellation owns capture,
    // and each HTTP upload gets a fresh deadline in BoundedWire.
    ctx.deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(u32::MAX.into());
    keyword::monitor(pcm, |pcm| open(ctx, pcm, Some(policy)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spoken_stop_and_cancel_words_are_recognised_without_a_model() {
        for text in [
            "停",
            "停一下",
            "停下",
            "别动",
            "停。",
            "Stop!",
            "stop now",
            "стоп",
            "остановись",
        ] {
            assert_eq!(spoken_control(text), SpokenControl::Stop, "{text}");
        }
        for text in ["取消", "算了", "不用了", "Cancel", "never mind", "取消吧。"] {
            assert_eq!(spoken_control(text), SpokenControl::Cancel, "{text}");
        }
    }

    #[test]
    fn sentences_that_merely_contain_a_control_word_stay_commands() {
        for text in [
            "取消订阅后打开设置",
            "停用蓝牙",
            "不要了这个小窗口，改成全屏",
            "stop the music then open settings",
            "打开设置",
        ] {
            assert_eq!(spoken_control(text), SpokenControl::None, "{text}");
        }
    }

    #[test]
    fn text_passthrough_preserves_whitespace_and_unicode() {
        assert_eq!(
            passthrough("  你好\n"),
            SpeechEvent::Final("  你好\n".into())
        );
    }

    #[test]
    fn punctuation_only_and_filler_hallucinations_are_dropped() {
        for noise in [
            "",
            " ",
            "。",
            ".",
            "…",
            "，。！",
            "okay",
            "Okay.",
            "okey",
            "ok",
            "yes",
            "Yes!",
            "no",
            "hmm",
            "Thank you.",
            "谢谢",
            "嗯",
            "好的",
            "你",
            "o k a y",
        ] {
            assert!(
                !meaningful_transcript(noise),
                "{noise:?} should be treated as a hallucination"
            );
        }
    }

    #[test]
    fn real_commands_and_stop_words_are_kept() {
        for real in [
            "打开设置",
            "open settings",
            "点击保存",
            "停",
            "停止",
            "stop",
            "取消",
            "cancel",
            "Dive, hello",
            "打开 Wi-Fi 开关",
        ] {
            assert!(meaningful_transcript(real), "{real:?} should pass");
        }
    }
}
