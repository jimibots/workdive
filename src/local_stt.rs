//! Start the bundled local speech recognizer with the app.
//!
//! WorkDive talks to a transcription server over the OpenAI contract, but
//! nothing guarantees that server is running. When the routing names a loopback
//! endpoint that nothing answers, `run` and the resident daemon start the
//! bundled whisper.cpp launcher (`tools/stt/whisper.sh`) themselves and stop it
//! again when the process exits, so launching the app is enough.
//!
//! The DMG carries the whisper-server binary and its dylibs but not the model.
//! SenseVoice's checkpoint (228 MB ONNX) is fetched in the background the
//! first time a `sensevoice` route is bound, with no user action; Whisper's
//! GGUF is fetched only when the user clicks Download in the settings window
//! (or runs the launcher by hand), then both are reused offline afterwards.
//! The setup wizard lets the user pick between whisper (multilingual) and
//! SenseVoice (faster, better Mandarin/Cantonese); the chosen engine is
//! remembered as the speech provider's model name (`whisper-1` selects
//! `whisper.sh`, `sensevoice` selects `sensevoice.sh`). A remote endpoint, a
//! disabled route, a missing launcher, or a server that is already listening
//! all leave the app alone: this is a convenience, never a requirement.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

/// How long a launched server may take to answer before the app stops waiting.
/// It loads a checkpoint on first use, so this is generous; the caller runs on
/// a worker thread and never blocks the HUD on it.
const READY_TIMEOUT: Duration = Duration::from_secs(120);
const PROBE: Duration = Duration::from_millis(120);
/// Warm-up bounds. The request is local and silent, so its own timeout only
/// has to cover the model load it triggers.
const WARMUP_CONNECT: Duration = Duration::from_secs(5);
const WARMUP_TIMEOUT: Duration = Duration::from_secs(120);

/// Which local recognizer the speech route asks for. The provider's model
/// name is the switch: `sensevoice` runs FunASR's SenseVoice server (better
/// and faster for Chinese), `whisper-1` runs the bundled whisper.cpp server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Whisper,
    SenseVoice,
}

impl Engine {
    pub fn from_model(model: &str) -> Self {
        if model.eq_ignore_ascii_case("sensevoice") {
            Self::SenseVoice
        } else {
            Self::Whisper
        }
    }

    /// Stable identifier used by the settings window.
    pub fn id(self) -> &'static str {
        match self {
            Self::Whisper => "whisper",
            Self::SenseVoice => "sensevoice",
        }
    }

    /// The `model` form field the server expects on `/v1/audio/transcriptions`.
    pub fn request_model(self) -> &'static str {
        match self {
            Self::Whisper => "whisper-1",
            Self::SenseVoice => "sensevoice",
        }
    }

    fn script_name(self) -> &'static str {
        match self {
            Self::Whisper => "whisper.sh",
            Self::SenseVoice => "sensevoice.sh",
        }
    }
}

pub struct LocalStt {
    /// Behind a lock because the readiness watcher polls the child while the
    /// owner may still be reporting progress from the main thread.
    child: Mutex<Child>,
    port: u16,
    script: String,
    /// Model name used for the readiness probe: each server rejects the other
    /// engine's name (`whisper-1` is not a FunASR model, `sensevoice` is not a
    /// whisper.cpp model).
    warmup_model: &'static str,
}

impl LocalStt {
    /// Launch the recognizer for `endpoint` when it is a loopback address with
    /// no listener and the bundled launcher exists. `model` is the speech
    /// provider's model name; `sensevoice` selects the SenseVoice launcher,
    /// anything else (including `whisper-1`) selects whisper.cpp. `None` means
    /// "nothing to do", including every case where the user already runs their
    /// own server.
    pub fn spawn_for(endpoint: &str, model: &str) -> Option<Self> {
        let port = loopback_port(endpoint)?;
        let engine = Engine::from_model(model);
        // SenseVoice runs in-process through sherpa-onnx, so there is no server
        // to start. Its checkpoint is fetched automatically in the background
        // the first time the route is bound (see `auto_download`); a missing
        // model never falls back to the whisper launcher.
        if engine == Engine::SenseVoice {
            if crate::models::speech::local::installed() {
                tracing::debug!("SenseVoice runs in-process; no launcher needed");
            } else {
                tracing::debug!("SenseVoice model missing; the first bind downloads it");
            }
            return None;
        }
        if listening(port) {
            tracing::debug!("Local speech server already answers on port {port}");
            return None;
        }
        let script = launcher(engine)?;
        tracing::info!(
            "Starting the local speech server with {} ({engine:?})",
            script.display()
        );
        // Say it up front: the load takes a while and a silent start reads as
        // a broken microphone. Speaking before "ready" simply misses a turn.
        note("语音识别服务正在加载模型，稍后提示就绪后即可说话…");
        let mut child = Command::new(&script)
            .env("PORT", port.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| tracing::warn!("Cannot start {}: {e}", script.display()))
            .ok()?;
        // A model in memory costs ~700 MB. `Drop` covers an orderly exit, but
        // a crash or SIGKILL never runs it, and a parentless recognizer would
        // keep that memory until logout. Tie its life to ours at the kernel.
        let stt_pid = child.id();
        let parent_pid = std::process::id();
        thread::spawn(move || reap_with_parent(stt_pid, parent_pid));
        // Drain the server log on a thread: a full pipe would block the child.
        if let Some(stderr) = child.stderr.take() {
            thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    // Keep the launcher's own diagnostics visible: a failed
                    // model load is the usual reason the port stays closed.
                    let line = line.trim();
                    if !line.is_empty() {
                        tracing::info!(target: "workdive::stt", "{line}");
                    }
                }
            });
        }
        tracing::info!("Local speech launcher pid={}", child.id());
        Some(Self {
            child: Mutex::new(child),
            port,
            script: script.display().to_string(),
            warmup_model: engine.request_model(),
        })
    }

    /// Wait until the server is serving, then say so. Called on a worker
    /// thread so the first `listen()` can start while the model loads.
    ///
    /// `funasr-server` preloads its model before it binds the port, so a
    /// listening socket already means the weights are resident and the first
    /// sentence costs only the ~0.25 s inference. One tiny request confirms
    /// that instead of assuming it.
    pub fn await_ready(&self) {
        if !self.wait_for_listener() {
            return;
        }
        let started = Instant::now();
        match transcribe_silence(self.port, self.warmup_model) {
            Ok(()) => {
                tracing::info!(
                    "Local speech server ready in {:?}: {} on port {}",
                    started.elapsed(),
                    self.script,
                    self.port
                );
                note(&format!("语音识别服务已就绪（端口 {}）", self.port));
            }
            Err(error) => {
                tracing::warn!("Local speech server failed its readiness check: {error}");
                note(&format!(
                    "语音识别服务未正常响应（{error}）。首句可能失败，排查：{}",
                    self.script
                ));
            }
        }
    }

    /// Poll until the port accepts connections, or report why it never did.
    fn wait_for_listener(&self) -> bool {
        let start = Instant::now();
        while start.elapsed() < READY_TIMEOUT {
            if listening(self.port) {
                return true;
            }
            // A launcher that died is reported at once, not after the timeout:
            // that is the usual reason the port never opens.
            match self.child.lock().unwrap().try_wait() {
                Ok(Some(status)) => {
                    tracing::error!(
                        "Local speech launcher exited ({status}) before opening port {}: {}",
                        self.port,
                        self.script
                    );
                    note(&format!(
                        "语音识别服务启动失败（{status}）。语音输入不可用，文字输入不受影响。\n\
                         排查：{}",
                        self.script
                    ));
                    return false;
                }
                Ok(None) => thread::sleep(Duration::from_millis(250)),
                Err(error) => {
                    tracing::warn!("Cannot inspect the local speech launcher: {error}");
                    return false;
                }
            }
        }
        tracing::warn!(
            "Local speech server did not answer within {READY_TIMEOUT:?}: {}",
            self.script
        );
        note(&format!(
            "语音识别服务 {READY_TIMEOUT:?} 内未就绪，语音输入暂不可用。排查：{}",
            self.script
        ));
        false
    }
}

impl Drop for LocalStt {
    fn drop(&mut self) {
        // The launcher execs the real server, so this is that process.
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// The installed launcher for the chosen engine, searched from the config
/// directory and from the directory the app itself lives in, so a `cargo run`
/// and an installed copy both find it. The DMG bundles both `whisper.sh`
/// (whisper.cpp runtime, model downloaded on first use) and `sensevoice.sh`
/// (Python FunASR runtime). An absent script simply means the user runs their
/// own server.
pub fn launcher(engine: Engine) -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Some(config) = crate::config::default_config_dir() {
        roots.push(config);
    }
    if let Some(bin) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        roots.extend([bin.clone(), bin.join(".."), bin.join("../..")]);
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    // Prefer the requested engine; if only the other launcher is installed
    // (e.g. an older install), fall back to it rather than leaving voice off.
    let requested = engine.script_name();
    let other = match engine {
        Engine::Whisper => "sensevoice.sh",
        Engine::SenseVoice => "whisper.sh",
    };
    for name in [requested, other] {
        if let Some(script) = roots.iter().find_map(|root| {
            let script = root
                .join("tools")
                .join("stt")
                .join(name)
                .canonicalize()
                .ok()?;
            script.is_file().then_some(script)
        }) {
            return Some(script);
        }
    }
    None
}

/// Pay for the model load now, not on the first spoken sentence. A short
/// silent WAV exercises the same multipart route and the same code path the
/// microphone will, so it warms exactly what a real request needs.
fn transcribe_silence(port: u16, model: &str) -> Result<(), String> {
    const RATE: usize = 16_000;
    // A third of a second of silence is enough to pass the server's own VAD
    // gate and return an empty transcript; it never reaches the recognizer as
    // speech, but it does force the weights to load.
    let samples = vec![0_i16; RATE / 3];
    let boundary = "----workdive-warmup";
    let mut body = Vec::new();
    let field = |name: &str| {
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n")
    };
    body.extend(field("model").into_bytes());
    body.extend(model.as_bytes());
    body.extend(b"\r\n");
    body.extend(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"warmup.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
        )
        .into_bytes(),
    );
    let data_len = (samples.len() * 2) as u32;
    body.extend(b"RIFF");
    body.extend((36 + data_len).to_le_bytes());
    body.extend(b"WAVEfmt ");
    body.extend(16_u32.to_le_bytes());
    body.extend(1_u16.to_le_bytes());
    body.extend(1_u16.to_le_bytes());
    body.extend((RATE as u32).to_le_bytes());
    body.extend((RATE as u32 * 2).to_le_bytes());
    body.extend(2_u16.to_le_bytes());
    body.extend(16_u16.to_le_bytes());
    body.extend(b"data");
    body.extend(data_len.to_le_bytes());
    body.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    body.extend(format!("\r\n--{boundary}--\r\n").into_bytes());

    let mut stream = TcpStream::connect_timeout(
        &SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        WARMUP_CONNECT,
    )
    .map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(WARMUP_TIMEOUT))
        .map_err(|e| e.to_string())?;
    let head = format!(
        "POST /v1/audio/transcriptions HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
         Content-Type: multipart/form-data; boundary={boundary}\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(head.as_bytes())
        .and_then(|_| stream.write_all(&body))
        .and_then(|_| stream.flush())
        .map_err(|e| e.to_string())?;
    let mut reply = String::new();
    stream
        .read_to_string(&mut reply)
        .map_err(|e| e.to_string())?;
    let status = reply.split_whitespace().nth(1).unwrap_or("");
    if status.starts_with('2') {
        Ok(())
    } else {
        Err(format!("HTTP {status}"))
    }
}

/// One line the operator can see without turning on debug logging: the HUD
/// has no room for it, and a silent port is otherwise indistinguishable from a
/// recogniser that is still loading.
fn note(message: &str) {
    eprintln!("workdive: {message}");
}

/// Only loopback endpoints are ours to start: a remote server is somebody
/// else's, and a local one would not stand in for it.
fn loopback_port(endpoint: &str) -> Option<u16> {
    let url = url::Url::parse(endpoint).ok()?;
    let port = url.port_or_known_default()?;
    match url.host()? {
        url::Host::Ipv4(ip) if ip.is_loopback() => Some(port),
        url::Host::Ipv6(ip) if ip.is_loopback() => Some(port),
        url::Host::Domain("localhost") => Some(port),
        _ => None,
    }
}

fn listening(port: u16) -> bool {
    TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), PROBE).is_ok()
}

/// Whether the port already answers with the given engine's model name. A
/// deliberately tiny request: the server's presence is what the settings
/// window reports, not its output.
pub fn serving(port: u16, engine: Engine) -> bool {
    transcribe_silence(port, engine.request_model()).is_ok()
}

/// Whether an engine's model payload is on disk. Whisper keeps one GGUF under
/// `~/.config/workdive/models`; SenseVoice's in-process ONNX checkpoint lives
/// in `~/.config/workdive/models/sense-voice/`.
pub fn model_present(engine: Engine) -> bool {
    match engine {
        Engine::Whisper => {
            let root = crate::config::default_config_dir().unwrap_or_default();
            let model = root.join("models").join("ggml-medium-q5_0.bin");
            if model.is_file() {
                return true;
            }
            // A developer checkout reuses .workbuddy-data; upstream tools do
            // the same so a cargo run does not re-download 539 MB.
            if let Ok(cwd) = std::env::current_dir() {
                for dir in [cwd.join("tools/stt"), cwd.join("../.."), cwd.clone()] {
                    if dir
                        .join(".workbuddy-data/stt-models/ggml-medium-q5_0.bin")
                        .is_file()
                    {
                        return true;
                    }
                }
            }
            false
        }
        Engine::SenseVoice => crate::models::speech::local::installed(),
    }
}

/// Which local engine fetches its model without asking.
///
/// SenseVoice's checkpoint is one 228 MB ONNX file, small enough to download
/// automatically the first time the route is bound; Whisper's medium GGUF is
/// 539 MB, so it is only fetched when the user clicks Download in the settings
/// window (or runs the launcher with `WORKDIVE_STT_DOWNLOAD=1`).
pub fn auto_download_enabled(engine: Engine) -> bool {
    match engine {
        Engine::SenseVoice => true,
        Engine::Whisper => false,
    }
}

/// Kick off a background download for an engine whose payload is missing.
///
/// SenseVoice's checkpoint (228 MB) is fetched automatically the first time a
/// `sensevoice` route is bound, with no user action; Whisper stays manual
/// (settings window Download button) because its medium GGUF is 539 MB.
/// Returns `true` when this call actually started a download. The launcher's
/// own lock file stops a second copy, and this guard keeps one attempt per
/// process until it finishes; a failed attempt clears it so the next bind can
/// retry.
pub fn auto_download(engine: Engine) -> bool {
    if !auto_download_enabled(engine) {
        return false;
    }
    if model_present(engine) {
        return false;
    }
    {
        let mut started = AUTO.lock().unwrap_or_else(|e| e.into_inner());
        if started.contains(&engine.id()) {
            return false;
        }
        started.push(engine.id());
    }
    match download(engine) {
        Ok(mut child) => {
            tracing::info!(
                "Downloading the {:?} speech model in the background (first use)",
                engine
            );
            note("首次使用 SenseVoice：正在后台下载语音模型（约 228 MB），下载完成后自动生效…");
            // Reap the launcher on a detached thread so its exit status and
            // failure are surfaced in the log; the runtime keeps running.
            let label = engine.id();
            thread::spawn(move || {
                match child.wait() {
                    Ok(status) if status.success() => {
                        tracing::info!("{label} speech model downloaded");
                        note("SenseVoice 语音模型下载完成，语音识别已就绪。");
                    }
                    Ok(status) => {
                        tracing::warn!("{label} speech model download exited with {status}");
                        note("SenseVoice 语音模型下载失败，请稍后重试或在设置窗口重新下载。");
                    }
                    Err(error) => {
                        tracing::warn!("Cannot wait for {label} speech model download: {error}");
                    }
                }
                // A later bind may retry when the payload is still missing
                // (a network drop leaves a partial `.part` that resumes).
                let mut started = AUTO.lock().unwrap_or_else(|e| e.into_inner());
                started.retain(|id| *id != engine.id());
            });
            true
        }
        Err(error) => {
            tracing::warn!(
                "Cannot start the {:?} speech model download: {error}",
                engine
            );
            let mut started = AUTO.lock().unwrap_or_else(|e| e.into_inner());
            started.retain(|id| *id != engine.id());
            false
        }
    }
}

/// Engines whose background auto-download is currently in flight.
static AUTO: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Whether `auto_download` has a download in flight for this engine. The
/// settings window reads it to show the same progress state as a manual one.
pub fn auto_download_active(engine: Engine) -> bool {
    AUTO.lock()
        .map(|started| started.contains(&engine.id()))
        .unwrap_or(false)
}

/// Start downloading an engine's payload in the background by running its
/// launcher with `WORKDIVE_STT_DOWNLOAD=1`. The launcher keeps the existing
/// download path (resume, checksum, lock) and exits once the files are in
/// place instead of starting the server.
pub fn download(engine: Engine) -> std::io::Result<std::process::Child> {
    // SenseVoice's ONNX checkpoint is fetched by `tools/stt/sensevoice.sh`,
    // which now downloads only the sherpa-onnx tarball: no Python, no venv.
    let script = launcher(engine).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "speech launcher not found")
    })?;
    let root = crate::config::default_config_dir().unwrap_or_default();
    let mut cmd = Command::new(&script);
    cmd.env("WORKDIVE_STT_DOWNLOAD", "1")
        .env("WORKDIVE_CONFIG_DIR", root)
        .env("PORT", port_of(engine).to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    cmd.spawn()
}

/// Loopback port of the local server this engine's launcher starts.
pub fn port_of(engine: Engine) -> u16 {
    match engine {
        Engine::Whisper => 18180,
        Engine::SenseVoice => 18190,
    }
}

/// The endpoint and model the speech role resolves to, when it is an HTTP
/// transcription server. Anything else means "no opinion", so nothing is
/// started.
pub fn endpoint_of(app: &crate::config::AppConfig) -> Option<(String, String)> {
    let provider = app.active_provider("speech", &app.routing.speech).ok()??;
    if !matches!(
        provider.profile().adapter.as_str(),
        "openai-transcription" | "openai-transcribe" | "openai-stt"
    ) {
        return None;
    }
    let model = provider
        .model
        .clone()
        .or_else(|| crate::config::effective_model_id(&provider).map(str::to_owned))
        .unwrap_or_else(|| "whisper-1".into());
    Some((provider.endpoint.clone()?, model))
}

#[cfg(test)]
mod tests {
    use super::{Engine, auto_download, auto_download_enabled, loopback_port};

    #[test]
    fn only_loopback_endpoints_are_started() {
        assert_eq!(loopback_port("http://127.0.0.1:18190/v1"), Some(18190));
        assert_eq!(loopback_port("http://localhost:9000/v1"), Some(9000));
        assert_eq!(loopback_port("http://[::1]:18190/v1"), Some(18190));
        assert_eq!(loopback_port("https://api.siliconflow.cn/v1"), None);
        assert_eq!(loopback_port("http://10.0.0.5:18190/v1"), None);
        assert_eq!(loopback_port("not a url"), None);
    }

    #[test]
    fn the_speech_model_selects_the_engine_and_its_request_name() {
        assert_eq!(Engine::from_model("whisper-1"), Engine::Whisper);
        assert_eq!(Engine::from_model("sensevoice"), Engine::SenseVoice);
        assert_eq!(Engine::from_model("SenseVoice"), Engine::SenseVoice);
        assert_eq!(Engine::from_model(""), Engine::Whisper);
        assert_eq!(Engine::Whisper.request_model(), "whisper-1");
        assert_eq!(Engine::SenseVoice.request_model(), "sensevoice");
        assert_eq!(Engine::Whisper.script_name(), "whisper.sh");
        assert_eq!(Engine::SenseVoice.script_name(), "sensevoice.sh");
    }

    /// Product rule: SenseVoice's 228 MB checkpoint is fetched automatically
    /// on first bind; Whisper's 539 MB GGUF is manual (settings Download).
    #[test]
    fn only_sensevoice_downloads_its_model_automatically() {
        assert!(auto_download_enabled(Engine::SenseVoice));
        assert!(!auto_download_enabled(Engine::Whisper));
        // A Whisper request never starts a download, and a missing SenseVoice
        // checkpoint that cannot be fetched here (no bundled launcher in the
        // unit-test binary) still reports "not started" rather than panicking.
        assert!(!auto_download(Engine::Whisper));
    }

    /// The launcher scripts encode the same rule: whisper.sh refuses to fetch
    /// without `WORKDIVE_STT_DOWNLOAD=1`, sensevoice.sh fetches when asked.
    #[test]
    fn launcher_scripts_match_the_auto_download_rule() {
        let whisper = include_str!("../tools/stt/whisper.sh");
        let sensevoice = include_str!("../tools/stt/sensevoice.sh");
        assert!(
            whisper.contains("Whisper 模型尚未下载"),
            "whisper.sh must refuse an implicit fetch"
        );
        assert!(
            sensevoice.contains("WORKDIVE_STT_DOWNLOAD"),
            "sensevoice.sh honours the download flag"
        );
    }
}

/// Exit the recognizer when this process dies, however it dies.
///
/// `Drop` cannot run on SIGKILL, so a plain child would outlive a crashed app
/// and hold the model in memory. kqueue's `NOTE_EXIT` fires from the kernel
/// for any exit and needs no cooperating signal handler.
#[cfg(target_os = "macos")]
fn reap_with_parent(child_pid: u32, parent_pid: u32) {
    let kq = unsafe { libc::kqueue() };
    if kq < 0 {
        return;
    }
    let kq = OwnedFd(kq);
    let change = libc::kevent {
        ident: parent_pid as libc::uintptr_t,
        filter: libc::EVFILT_PROC,
        flags: libc::EV_ADD | libc::EV_ENABLE | libc::EV_ONESHOT,
        fflags: libc::NOTE_EXIT,
        data: 0,
        udata: std::ptr::null_mut(),
    };
    let queued = unsafe {
        libc::kevent(
            kq.as_fd(),
            &change,
            1,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
        )
    };
    if queued < 0 {
        return;
    }
    let mut event: libc::kevent = unsafe { std::mem::zeroed() };
    loop {
        let count = unsafe {
            libc::kevent(
                kq.as_fd(),
                std::ptr::null(),
                0,
                &mut event,
                1,
                std::ptr::null(),
            )
        };
        // EINTR is a signal during the wait, not a reason to give up.
        if count > 0 {
            break;
        }
        if count < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return;
        }
    }
    // The app is gone: take the model with it. SIGKILL so uvicorn cannot hang
    // on a graceful shutdown while nobody is waiting.
    unsafe { libc::kill(child_pid as libc::pid_t, libc::SIGKILL) };
}

#[cfg(not(target_os = "macos"))]
fn reap_with_parent(_child_pid: u32, _parent_pid: u32) {}

/// Close the descriptor on every path, including an early return.
struct OwnedFd(std::os::fd::RawFd);

impl OwnedFd {
    fn as_fd(&self) -> std::os::fd::RawFd {
        self.0
    }
}

impl Drop for OwnedFd {
    fn drop(&mut self) {
        unsafe { libc::close(self.0) };
    }
}
