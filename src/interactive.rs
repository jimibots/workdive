use std::io::{self, BufRead, IsTerminal, Write};

use tokio::sync::mpsc;
use workdive::{
    control::{CommandOutcome, ControlError, ControlHandle, SessionEvent, SessionState},
    daemon::IpcRequest,
    host::{Host, IpcHost},
    i18n::{I18nCatalog, MsgKey},
    session_log::{Entry, Source},
    ui_copy::*,
};

use super::Error;

// A pending Tokio stdin read can keep runtime shutdown waiting for Enter
// after Stop or double-Escape. The console reader owns no session resources.
fn console() -> io::Result<mpsc::Receiver<io::Result<String>>> {
    let (tx, rx) = mpsc::channel(8);
    std::thread::Builder::new()
        .name("workdive-stdin".into())
        .spawn(move || {
            for line in io::stdin().lock().lines() {
                let failed = line.is_err();
                if tx.blocking_send(line).is_err() || failed {
                    break;
                }
            }
        })?;
    Ok(rx)
}

fn show(state: SessionState) {
    let text = match state {
        SessionState::Ready => STATUS_READY,
        SessionState::Listening => STATUS_LISTENING,
        SessionState::Running => STATUS_RUNNING,
        SessionState::Paused => STATUS_PAUSED,
        SessionState::Editing => STATUS_EDITING,
        SessionState::Reviewing => STATUS_REVIEWING,
        SessionState::Terminated => STATUS_TERMINATED,
    };
    note(text);
}

/// How often an attached console checks the session log for newly accepted
/// typed or spoken commands to print in the terminal.
const INPUT_POLL: std::time::Duration = std::time::Duration::from_millis(250);

/// One printable console line per accepted command, tagged with its source
/// (`文字` / `语音` and their translations).
fn source_tag(source: Source) -> &'static str {
    let catalog = I18nCatalog::detect();
    match source {
        Source::Text => catalog.text(MsgKey::SessionLogText),
        Source::Voice => catalog.text(MsgKey::SessionLogVoice),
    }
}

/// One printable console row for a session-log entry with its source tag.
fn entry_line(entry: &Entry) -> String {
    let tag = source_tag(entry.source);
    workdive::session_log::row(entry, tag)
}

fn transcript_line(source: Source, text: &str) -> String {
    let tag = source_tag(source);
    let words: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    format!("[{tag}] {words}")
}

/// Write to stderr without letting a closed pipe (a parent that stopped
/// reading the log) kill the running session. `--transcript` uses the same
/// channel so a long-lived process survives `head`/`tail` exiting early.
fn note(text: &str) {
    let mut err = io::stderr().lock();
    if err.write_all(text.as_bytes()).is_err() || err.write_all(b"\n").is_err() {
        return;
    }
    let _ = err.flush();
}

pub async fn run(
    control: &ControlHandle,
    prompt: Option<String>,
    transcript: bool,
) -> Result<(), Error> {
    let mut events = control.events().await?;
    let interactive = io::stdin().is_terminal();
    let mut lines = console()?;
    let state = control.status().await?.state;
    let mut eof = false;
    let mut writing = false;
    let mut failed = false;
    let mut pending = false;
    note(&format!(
        "Type a command, /resume or quit. {HINT_DOUBLE_ESC}."
    ));
    show(state);
    if state == SessionState::Terminated {
        return Ok(());
    }
    if let Some(text) = prompt {
        control.command(text).await?;
        pending = matches!(
            control.status().await?.state,
            SessionState::Running | SessionState::Reviewing
        );
    }
    // Drain a command already accepted from stdin or --prompt. Continuous
    // voice input alone must never keep a closed terminal session running.
    while !eof || pending {
        tokio::select! {
            biased;
            event = events.recv() => match event? {
                SessionEvent::State(state) => {
                    if writing {
                        println!();
                        writing = false;
                    }
                    show(state);
                    if state == SessionState::Terminated {
                        break;
                    }
                    if !matches!(state, SessionState::Running | SessionState::Reviewing) {
                        pending = false;
                    }
                }
                SessionEvent::Text(delta) => {
                    let mut stdout = io::stdout().lock();
                    // A closed stdout must not abort a running turn; the turn
                    // is still stopped by Escape, the HUD or stdin `quit`.
                    if stdout.write_all(delta.as_bytes()).is_ok() {
                        let _ = stdout.flush();
                    }
                    if transcript {
                        let mut err = io::stderr().lock();
                        if err.write_all(delta.as_bytes()).is_ok() {
                            let _ = err.flush();
                        }
                    }
                    writing = true;
                }
                // Echo what the microphone heard, prefixed so it never reads
                // as the model's reply.
                SessionEvent::Hearing(transcript) => {
                    note(&format!("🎤 {transcript}"));
                }
                // Print every accepted input (typed in the terminal, spoken
                // into the microphone, or sent over IPC) with its source tag.
                SessionEvent::Input(source, text) => {
                    note(&transcript_line(source, &text));
                }
                SessionEvent::WakeWord(word) => {
                    note(&format!("[wake] {word}"));
                }
                SessionEvent::Error(reason) if !interactive => return Err(reason.into()),
                SessionEvent::Error(reason) => {
                    note(&reason);
                    failed = true;
                }
            },
            line = lines.recv(), if !eof => {
                let Some(line) = line else {
                    eof = true;
                    continue;
                };
                let line = line?;
                let text = line.trim();
                if text.is_empty() {
                    continue;
                }
                if text.eq_ignore_ascii_case("quit") || matches!(text, "/quit" | "/stop") {
                    // The operator has already seen any recoverable error.
                    if interactive {
                        failed = false;
                    }
                    break;
                }
                let reconnect = text == "/reconnect";
                let resume = text == "/resume";
                let result = if reconnect {
                    control.reconnect_monitor().await
                } else if resume {
                    control.resume().await
                } else {
                    control.command(line).await
                };
                match result {
                    Ok(()) => {
                        if reconnect {
                            note("Physical input monitor reconnected. Press or move on desktop, then run /resume.");
                        } else {
                            if !resume {
                                pending = matches!(control.status().await?.state, SessionState::Running | SessionState::Reviewing);
                            }
                            failed = false;
                        }
                    }
                    Err(ControlError::Blocked(_)) if interactive => {
                        failed = true;
                        note("Use /reconnect if the monitor disconnected, /resume after a pause, or finish the current review.");
                    }
                    Err(ControlError::Desktop(e)) if interactive => {
                        failed = true;
                        note(&format!("{e}. Use /reconnect after restoring physical input."));
                    }
                    Err(error) => return Err(error.into()),
                }
            }
        }
    }
    if writing {
        println!();
    }
    if failed {
        return Err("The command did not finish.".into());
    }
    Ok(())
}

/// IPC v2 returns a terminal acknowledgement per prompt. Closing the console
/// detaches without stopping the resident session.
pub async fn attached(
    host: &IpcHost,
    prompt: Option<String>,
    transcript: bool,
) -> Result<(), Error> {
    let mut lines = console()?;
    let mut first = prompt;
    show(host.status().await?.state);
    // Print inputs the resident session accepts (typed here or spoken into the
    // microphone) as they appear in its session log. Existing entries are the
    // history of an earlier run and are not replayed.
    let mut seen = host.session_log().await.map(|e| e.len()).unwrap_or(0);
    let mut tick = tokio::time::interval(INPUT_POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if let Ok(entries) = host.session_log().await {
                    if entries.len() < seen {
                        seen = entries.len();
                    }
                    for entry in entries.iter().skip(seen) {
                        note(&entry_line(entry));
                    }
                    seen = entries.len();
                }
                continue;
            }
            line = async {
                match first.take() {
                    Some(prompt) => Some(Ok(prompt)),
                    None => lines.recv().await,
                }
            } => {
                let Some(line) = line else { return Ok(()) };
                let line = line?;
                if matches!(handle_attached(host, line, transcript).await?, Attached::Quit) {
                    return Ok(());
                }
            }
        }
    }
}

/// What one typed line at an attached console asks the loop to do next.
enum Attached {
    KeepGoing,
    Quit,
}

/// One line typed at an attached console: slash controls act on the resident
/// session, anything else is submitted as a prompt.
async fn handle_attached(
    host: &IpcHost,
    line: String,
    transcript: bool,
) -> Result<Attached, Error> {
    match line.trim() {
        "/quit" => return Ok(Attached::Quit),
        text if text.eq_ignore_ascii_case("quit") => return Ok(Attached::Quit),
        "/stop" => host.stop().await?,
        "/pause" => host.pause().await?,
        "/resume" => host.resume().await?,
        "/reconnect" => {
            return Err("Reconnect the monitor at the resident desktop".into());
        }
        "" => return Ok(Attached::KeepGoing),
        _ => match host.command(IpcRequest::Prompt { text: line }).await? {
            Some(CommandOutcome::Failed) => return Err("Command failed".into()),
            Some(CommandOutcome::Cancelled | CommandOutcome::Stopped) => {
                return Err("Command cancelled".into());
            }
            Some(CommandOutcome::Planned) => {
                if transcript {
                    note("Planned");
                }
            }
            Some(CommandOutcome::AppliedUnverified) => {
                if transcript {
                    note("Applied without verification");
                }
            }
            Some(CommandOutcome::Completed) | None => {}
        },
    }
    show(host.status().await?.state);
    Ok(Attached::KeepGoing)
}
