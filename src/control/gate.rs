//! Destructive proposals are held before any desktop input or native launch.
use super::*;

impl ControlConfig {
    /// Apply a more restrictive override before handing the configuration to
    /// the owner. No model update or client envelope can change this floor.
    pub fn restrict_execution_mode(&mut self, proposed: ExecutionMode) {
        if proposed.is_stricter_than(self.execution_mode) {
            self.execution_mode = proposed;
        }
    }
}

pub(super) const INEFFECTIVE_REASON: &str =
    "Paused after three actions without screen or focus progress";

#[derive(Default)]
pub(super) struct ProgressGuard {
    ineffective: u8,
    pending: Option<Observation>,
}

pub(super) enum ActionProgress {
    Compared(bool),
    AwaitingCapture(Box<Observation>),
}

impl ProgressGuard {
    pub fn can_defer(&self) -> bool {
        self.ineffective < 2 && self.pending.is_none()
    }

    pub fn captured(&mut self, frame: &Observation) {
        if self
            .pending
            .as_ref()
            .is_some_and(|before| before.observation_id != frame.observation_id)
            && let Some(before) = self.pending.take()
        {
            // Only the first two samples may wait for the next capture.
            self.record(ActionProgress::Compared(progressed(&before, frame)));
        }
    }

    pub fn observe(&mut self, before: &Observation, after: &Observation) {
        if self.ineffective > 0 && progressed(before, after) {
            self.ineffective = 0;
        }
    }

    pub fn record(&mut self, sample: ActionProgress) -> bool {
        let progress = match sample {
            ActionProgress::Compared(value) => value,
            ActionProgress::AwaitingCapture(before) => {
                self.pending = Some(*before);
                return false;
            }
        };
        self.ineffective = if progress {
            0
        } else {
            self.ineffective.saturating_add(1)
        };
        self.ineffective >= 3
    }
}

pub(super) fn progressed_for(is_move: bool, before: &Observation, after: &Observation) -> bool {
    if is_move
        && let (Some(prev), Some(next)) = (before.pointer, after.pointer)
        && (prev.point.x - next.point.x).hypot(prev.point.y - next.point.y) > 1e-3
    {
        return true;
    }
    progressed(before, after)
}

pub(super) fn progressed(before: &Observation, after: &Observation) -> bool {
    use crate::frame::{FrameGate, OsDelta, RoiComparison};
    // FrameGate owns the 256x160 signatures. Check actual pixels as well:
    // a caret can change a bin, and a small edit can vanish in its average.
    let mut frames = FrameGate::default();
    frames.observe(before);
    frames.mark_sent(before.observation_id);
    let delta = frames.observe(after);
    delta.os_delta != OsDelta::default()
        || before.monitors != after.monitors
        || matches!(
            frames.compare_roi(before, after, delta.dirty_rect.unwrap_or(before.bounds)),
            RoiComparison::MeaningfulChange
        )
}

const REPEAT_ACTION_LIMIT: usize = 4;
const REPEAT_CLICK_TOLERANCE: f64 = 0.008 + 1e-9;

#[derive(Default)]
pub(super) struct RepeatGuard {
    last: Option<Update>,
    streak: usize,
}

impl RepeatGuard {
    pub(super) fn blocks(&mut self, update: &Update) -> bool {
        if self
            .last
            .as_ref()
            .is_some_and(|last| identical(last, update))
        {
            self.streak = self.streak.saturating_add(1);
        } else {
            self.streak = 1;
        }
        self.last = Some(update.clone());
        self.streak >= REPEAT_ACTION_LIMIT
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }
}

fn identical(a: &Update, b: &Update) -> bool {
    match (a, b) {
        (
            Update::Ready(Action::Click {
                target: Target::Point(a),
                button: a_button,
                count: a_count,
            }),
            Update::Ready(Action::Click {
                target: Target::Point(b),
                button: b_button,
                count: b_count,
            }),
        ) => {
            a_button == b_button
                && a_count == b_count
                && (a.x - b.x).abs() <= REPEAT_CLICK_TOLERANCE
                && (a.y - b.y).abs() <= REPEAT_CLICK_TOLERANCE
        }
        _ => a == b,
    }
}

/// Local control verbs are never forwarded as remote prompts. Authority for
/// the memory store still comes exclusively from the stamped ingress origin.
pub(super) fn local_command(text: &str) -> bool {
    let mut words = text.split_whitespace();
    let Some(verb) = words.next() else {
        return false;
    };
    match verb
        .trim_start_matches('/')
        .trim_end_matches(':')
        .to_ascii_lowercase()
        .as_str()
    {
        "remember" | "reset_session" | "resetsession" | "reset-session" | "reset_safety" => true,
        "reset" => words
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("session") || s.eq_ignore_ascii_case("safety")),
        "write" | "append" => words
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("memory.md")),
        _ => false,
    }
}

/// Undo shell obfuscation for the deny checks only; the typed text is never
/// rewritten. `$IFS`/`${IFS}` become a space, a backslash-newline continues
/// the line (kept as a space and, in a second reading, joined), quotes and
/// carets drop out (`r''m`, `d^el`), and a backslash before any character
/// goes (`\\rm`, `s\\udo`). Every reading is checked, so an obfuscated form
/// can only add a deny, never remove one.
fn unfold_shell(text: &str) -> Vec<String> {
    let lower = text.to_ascii_lowercase();
    let mut spaced = String::with_capacity(lower.len());
    let mut joined = String::with_capacity(lower.len());
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &lower[i..];
        if rest.starts_with("${ifs}") {
            spaced.push(' ');
            joined.push(' ');
            i += 6;
            continue;
        }
        if rest.starts_with("$ifs") {
            spaced.push(' ');
            joined.push(' ');
            i += 4;
            continue;
        }
        let c = bytes[i];
        if c == b'\\' {
            // Backslash-newline is a line continuation: a space when the two
            // lines are read apart, nothing when the shell joins them.
            let next = bytes.get(i + 1).copied();
            if next == Some(b'\n') {
                spaced.push(' ');
                i += 2;
                continue;
            }
            if next == Some(b'\r') {
                spaced.push(' ');
                i += if bytes.get(i + 2) == Some(&b'\n') {
                    3
                } else {
                    2
                };
                continue;
            }
            // Any other escaped character keeps the character (the backslash
            // is dropped), so `\rm` still reads as `rm`.
            i += 1;
            continue;
        }
        if c == b'\'' || c == b'"' || c == b'^' || c == b'`' {
            i += 1;
            continue;
        }
        let ch = rest.chars().next().unwrap_or_default();
        spaced.push(ch);
        joined.push(ch);
        i += ch.len_utf8();
    }
    vec![lower, spaced, joined]
}

fn shell_words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .filter(|word| !word.is_empty())
}

fn shell(text: &str) -> bool {
    unfold_shell(text).iter().any(|reading| {
        shell_words(reading).any(|word| {
            matches!(
                word,
                "rm" | "rmdir"
                    | "del"
                    | "erase"
                    | "shred"
                    | "unlink"
                    | "mkfs"
                    | "dd"
                    | "wipefs"
                    | "truncate"
                    | "chmod"
                    | "chown"
                    | "chgrp"
                    | "setfacl"
                    | "remove-item"
                    | "diskpart"
                    | "icacls"
                    | "revoke"
                    | "grant"
            )
        })
    })
}

/// Power and session control: a lock, sleep, log out, restart, shut down or
/// force quit. These always need the operator's own confirmation, whatever the
/// risk advice says. Named command words only, so ordinary prose ("sleep",
/// "halt" inside a variable name) does not trip it.
fn system_power(text: &str) -> bool {
    unfold_shell(text).iter().any(|reading| {
        shell_words(reading).any(|word| {
            matches!(
                word,
                "shutdown"
                    | "poweroff"
                    | "reboot"
                    | "halt"
                    | "logoff"
                    | "logout"
                    | "suspend"
                    | "sleepnow"
            )
        })
    })
}

pub(super) fn destructive(label: &str) -> bool {
    // These labels are often embedded in unsegmented button text.
    if [
        "删除", "刪除", "移除", "清空", "支付", "付款", "转账", "轉帳", "发送", "發送", "确认",
        "確認", "提交", "覆盖", "覆蓋", "购买", "購買", "授权", "授權", "削除", "送信", "支払",
        "購入", "삭제", "전송", "결제",
    ]
    .iter()
    .any(|word| label.contains(word))
    {
        return true;
    }
    label
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() || matches!(c, '\u{3400}'..='\u{9fff}'))
        .any(|word| {
            matches!(
                word,
                "delete"
                    | "eliminar"
                    | "borrar"
                    | "enviar"
                    | "pagar"
                    | "comprar"
                    | "supprimer"
                    | "effacer"
                    | "envoyer"
                    | "payer"
                    | "acheter"
                    | "löschen"
                    | "senden"
                    | "bezahlen"
                    | "kaufen"
                    | "excluir"
                    | "apagar"
                    | "удалить"
                    | "отправить"
                    | "оплатить"
                    | "очистить"
                    | "купить"
                    | "подтвердить"
                    | "разрешить"
                    | "перевести"
                    | "опубликовать"
                    | "перезаписать"
                    | "remove"
                    | "trash"
                    | "erase"
                    | "send"
                    | "submit"
                    | "purchase"
                    | "buy"
                    | "pay"
                    | "checkout"
                    | "publish"
                    | "grant"
                    | "revoke"
                    | "permissions"
                    | "permission"
                    | "approve"
                    | "allow"
                    | "filedelete"
                    | "externalsend"
                    | "terminalexec"
                    | "exec"
                    | "execute"
                    | "shell"
                    | "terminal"
            )
        })
}

/// Whether an update acts on the desktop (moves or clicks the pointer, presses
/// keys, types, opens or focuses things) as opposed to looking at it, drawing on
/// the HUD or stopping. Matched exhaustively, so a new kind of update has to be
/// placed on one side or the other.
pub(super) fn acts_on_desktop(update: &Update) -> bool {
    match update {
        Update::SemanticAction { .. } | Update::Block(_) => true,
        Update::Ready(action) => match action {
            Action::Move { .. }
            | Action::Click { .. }
            | Action::Drag { .. }
            | Action::Scroll { .. }
            | Action::Key { .. }
            | Action::Text(_) => true,
            Action::Inspect { .. }
            | Action::Wait(_)
            | Action::WaitOn { .. }
            | Action::Task { .. }
            | Action::LookBack { .. }
            | Action::Stop
            | Action::Circle { .. }
            | Action::Ellipse { .. }
            | Action::Box { .. }
            | Action::Arrow { .. }
            | Action::Line { .. }
            | Action::Curve(_)
            | Action::Label { .. }
            | Action::Formula { .. }
            | Action::Clear => false,
        },
        Update::Begin(_) | Update::Delta(_) | Update::Cancelled(_) | Update::SceneDelta { .. } => {
            false
        }
    }
}

pub(super) fn single_backspace(update: &Update) -> bool {
    matches!(update, Update::Ready(Action::Key { chord }) if matches!(chord.as_slice(), [key] if key.eq_ignore_ascii_case("backspace")))
}

pub(super) fn editable(observation: &Observation) -> bool {
    observation
        .active_window
        .as_ref()
        .and_then(|window| window.editable)
        == Some(true)
}

/// Erasing keys embedded in typed text. A line break (`\n`, `\r`) is ordinary
/// multi-line text and never asks for a confirmation; a backspace or delete
/// character can silently erase what was already in the field and keeps the
/// review floor. Shell commands are still judged on the whole string by
/// `shell`, which splits on line breaks like any other whitespace.
fn has_control_key(text: &str) -> bool {
    text.contains(['\x08', '\x7f'])
}

pub(super) fn requires_review(update: &Update) -> bool {
    match update {
        Update::Ready(Action::Key { chord }) => {
            let chord = chord.join("+").to_ascii_lowercase();
            let keys = chord
                .split(['+', ' '])
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>();
            let command = keys.iter().any(|key| {
                matches!(
                    *key,
                    "ctrl" | "control" | "cmd" | "meta" | "command" | "super" | "win"
                )
            });
            keys.iter().any(|key| {
                matches!(
                    *key,
                    "delete" | "del" | "backspace" | "enter" | "return" | "kp_enter"
                ) || (command && matches!(*key, "w" | "q"))
                    || (keys.contains(&"alt") && *key == "f4")
            })
        }
        Update::Ready(Action::Text(text)) => {
            shell(text) || system_power(text) || has_control_key(text)
        }
        Update::Ready(
            Action::Click {
                target: Target::Query(label),
                ..
            }
            | Action::Drag {
                to: Target::Query(label),
                ..
            },
        ) => destructive(label) || system_power(label),
        Update::SemanticAction {
            intent,
            target,
            expected_effect,
        } => {
            destructive(intent)
                || shell(intent)
                || shell(target)
                || destructive(target)
                || destructive(expected_effect)
                || system_power(intent)
                || system_power(target)
                || (intent.eq_ignore_ascii_case("clipboard_paste") && has_control_key(target))
        }
        Update::Block(block) => block
            .steps()
            .iter()
            .any(|step| requires_review(&Update::Ready(step.clone().into()))),
        _ => false,
    }
}

pub(super) fn summary(update: &Update) -> String {
    let detail = match update {
        Update::Block(block) => format!("Run {} steps", block.steps().len()),
        Update::Ready(Action::Key { chord }) => chord.join("+"),
        Update::Ready(Action::Wait(delay)) => format!("Wait {} ms", delay.as_millis()),
        Update::Ready(Action::WaitOn { on, max_ms }) => match on {
            WaitOn::Screen => format!("Wait for screen (up to {max_ms} ms)"),
            WaitOn::Step => format!("Wait for user step (up to {max_ms} ms)"),
            WaitOn::User => format!("Wait for user (up to {max_ms} ms)"),
            WaitOn::WaitFor(text) => format!("Wait for {text} (up to {max_ms} ms)"),
            WaitOn::WaitGone(text) => format!("Wait until {text} is gone (up to {max_ms} ms)"),
        },
        Update::Ready(Action::LookBack { seconds_ago }) => {
            format!("Look back {seconds_ago} s")
        }
        Update::Ready(Action::Task { name, lasting }) => match name {
            Some(name) => format!("Task {name}{}", if *lasting { " (lasting)" } else { "" }),
            None => "End task".into(),
        },
        Update::Ready(Action::Text(text)) => format!("Type {text}"),
        Update::Ready(Action::Click {
            target: Target::Query(label),
            ..
        }) => format!("Click {label}"),
        Update::Ready(Action::Drag {
            to: Target::Query(label),
            ..
        }) => format!("Drag to {label}"),
        Update::SemanticAction {
            expected_effect, ..
        } if destructive(expected_effect) => expected_effect.clone(),
        Update::SemanticAction { intent, target, .. } => format!("{intent} {target}"),
        _ => crate::ui_copy::STATUS_REVIEWING.to_owned(),
    };
    detail.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn details(update: &Update) -> std::sync::Arc<crate::overlay::ReviewDetails> {
    use crate::overlay::{ReviewAction, ReviewDetails};
    let target_text = |t: &Target| match t {
        Target::Query(q) => Some(q.trim().to_owned()).filter(|s| !s.is_empty()),
        Target::Point(p) => Some(format!("{:.0}%, {:.0}%", p.x * 100., p.y * 100.)),
    };
    let d = match update {
        Update::Block(block) => ReviewDetails {
            action: ReviewAction::Block {
                steps: block.steps().len(),
            },
            target: None,
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Move { target }) => ReviewDetails {
            action: ReviewAction::Move,
            target: target_text(target),
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Click {
            target,
            button,
            count,
        }) => ReviewDetails {
            action: ReviewAction::Click {
                button: *button,
                count: *count,
            },
            target: target_text(target),
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Drag { from, to }) => ReviewDetails {
            action: ReviewAction::Drag,
            target: target_text(from)
                .zip(target_text(to))
                .map(|(a, b)| format!("{a} -> {b}")),
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Scroll { target, delta }) => ReviewDetails {
            action: ReviewAction::Scroll { delta: *delta },
            target: target_text(target),
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Key { chord }) => ReviewDetails {
            action: ReviewAction::Key {
                chord: chord.clone(),
            },
            target: None,
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Text(text)) => ReviewDetails {
            action: ReviewAction::Text {
                characters: text.chars().count(),
            },
            target: Some(text.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|s| !s.is_empty()),
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Wait(delay)) => ReviewDetails {
            action: ReviewAction::Wait {
                ms: delay.as_millis() as u64,
            },
            target: None,
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::WaitOn { max_ms, .. }) => ReviewDetails {
            action: ReviewAction::Wait { ms: *max_ms },
            target: None,
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::LookBack { .. }) => ReviewDetails {
            action: ReviewAction::Click {
                button: MouseButton::Left,
                count: 1,
            },
            target: Some("Look back".into()),
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Task { name, .. }) => ReviewDetails {
            action: ReviewAction::Click {
                button: MouseButton::Left,
                count: 1,
            },
            target: name.clone(),
            application: None,
            display: None,
            effect: None,
        },
        Update::SemanticAction {
            intent,
            target,
            expected_effect,
        } => {
            let action = match intent.to_ascii_lowercase().as_str() {
                "clipboard_paste" | "paste" => ReviewAction::Paste { characters: None },
                "launch_app" | "launch" => ReviewAction::LaunchApp,
                "open_url" => ReviewAction::OpenUrl,
                "focus_window" | "focus" => ReviewAction::FocusWindow,
                _ => ReviewAction::Click {
                    button: crate::desktop::MouseButton::Left,
                    count: 1,
                },
            };
            ReviewDetails {
                action,
                target: Some(target.trim().to_owned()).filter(|s| !s.is_empty()),
                application: None,
                display: None,
                effect: Some(expected_effect.trim().to_owned()).filter(|s| !s.is_empty()),
            }
        }
        _ => ReviewDetails {
            action: ReviewAction::Click {
                button: crate::desktop::MouseButton::Left,
                count: 1,
            },
            target: Some(summary(update)),
            application: None,
            display: None,
            effect: None,
        },
    };
    std::sync::Arc::new(d)
}

// The frozen observation has no element identity. Require the same focus,
// display layout and image, allowing only small per-channel capture noise or
// a strictly isolated vertical blinking text caret.
// The human pointer can move independently of the target during confirmation.
/// Height in logical points of the top system bar (the macOS menu bar and
/// other desktop top panels) that repaints on its own — the clock ticks, the
/// battery or network icon changes. A pixel change confined to that band is
/// noise, not an edit to the confirmed target, so it must not cancel a card
/// the user is still reading.
const SYSTEM_BAR_POINTS: f64 = 44.0;

fn in_system_bar(observation: &Observation, col: u32, row: u32) -> bool {
    if observation.monitors.is_empty()
        || observation.frame.width() == 0
        || observation.frame.height() == 0
    {
        return false;
    }
    let (w, h) = observation.frame.dimensions();
    let x = f64::from(observation.bounds.x)
        + f64::from(col) * f64::from(observation.bounds.width) / f64::from(w);
    let y = f64::from(observation.bounds.y)
        + f64::from(row) * f64::from(observation.bounds.height) / f64::from(h);
    observation.monitors.iter().any(|monitor| {
        let top = f64::from(monitor.bounds.y);
        let band = (SYSTEM_BAR_POINTS * monitor.scale_factor).round().max(1.0);
        x >= f64::from(monitor.bounds.x)
            && x < f64::from(monitor.bounds.x + monitor.bounds.width as i32)
            && y >= top
            && y < top + band
    })
}

pub(super) fn recheck(before: &Observation, after: &Observation) -> Gate {
    const MAX_CHANNEL_DRIFT: u8 = 8;
    if before.bounds != after.bounds
        || before.monitors != after.monitors
        || before.active_window != after.active_window
        || before.frame.dimensions() != after.frame.dimensions()
    {
        return Gate::Block(crate::ui_copy::ERR_DRIFT_CANCELLED.into());
    }
    if before.frame == after.frame {
        return Gate::Allow;
    }
    let (w, h) = before.frame.dimensions();
    let (mut left, mut top, mut right, mut bottom) = (w, h, 0, 0);
    let mut changed = 0u32;
    for row in 0..h {
        for col in 0..w {
            let a = before.frame.get_pixel(col, row).0;
            let b = after.frame.get_pixel(col, row).0;
            if (0..4).all(|i| a[i].abs_diff(b[i]) <= MAX_CHANNEL_DRIFT) {
                continue;
            }
            // A clock tick in the menu bar is unrelated to the action being
            // confirmed; ignore it instead of calling the screen changed.
            if in_system_bar(before, col, row) {
                continue;
            }
            changed += 1;
            left = left.min(col);
            right = right.max(col + 1);
            top = top.min(row);
            bottom = bottom.max(row + 1);
            if right - left > 2 || bottom - top > 48 {
                return Gate::Block(crate::ui_copy::ERR_DRIFT_CANCELLED.into());
            }
        }
    }
    if changed == 0 || (bottom - top >= 4 && changed == (right - left) * (bottom - top)) {
        Gate::Allow
    } else {
        Gate::Block(crate::ui_copy::ERR_DRIFT_CANCELLED.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::MonitorInfo;

    fn obs_with(frame: image::RgbaImage) -> Observation {
        Observation {
            observation_id: 1,
            captured_at: Instant::now(),
            bounds: Rect {
                x: 0,
                y: 0,
                width: frame.width(),
                height: frame.height(),
            },
            frame: Arc::new(frame),
            monitors: vec![],
            active_window: None,
            pointer: None,
        }
    }

    #[test]
    fn recheck_ignores_isolated_vertical_caret_blink_but_blocks_other_edits() {
        let base = image::RgbaImage::from_pixel(64, 48, image::Rgba([10, 10, 10, 255]));
        let before = obs_with(base.clone());

        let mut caret = base.clone();
        for y in 10..26 {
            caret.put_pixel(20, y, image::Rgba([240, 240, 240, 255]));
        }
        assert_eq!(recheck(&before, &obs_with(caret)), Gate::Allow);

        let mut dot = base.clone();
        dot.put_pixel(20, 10, image::Rgba([240, 240, 240, 255]));
        assert!(matches!(
            recheck(&before, &obs_with(dot)),
            Gate::Block(reason) if reason == crate::ui_copy::ERR_DRIFT_CANCELLED
        ));

        let mut wide = base;
        for y in 10..26 {
            for x in 20..23 {
                wide.put_pixel(x, y, image::Rgba([240, 240, 240, 255]));
            }
        }
        assert!(matches!(
            recheck(&before, &obs_with(wide)),
            Gate::Block(reason) if reason == crate::ui_copy::ERR_DRIFT_CANCELLED
        ));
    }

    #[test]
    fn line_breaks_do_not_prompt_but_erasing_controls_and_shell_still_do() {
        let text = |s: &str| Update::Ready(Action::Text(s.into()));
        for safe in [
            "第一题：一个圆柱形水桶，底面半径2分米，高5分米。",
            "1. 一个圆柱形水桶\n2. 甲乙两地相距300千米",
            "line one\r\nline two\rline three\n",
            "plain text",
        ] {
            assert!(!requires_review(&text(safe)), "{safe:?}");
        }
        for risky in [
            "erase\x08this",
            "erase\x7fthis",
            "rm -rf dir",
            "line one\nrm -rf dir",
            "shutdown\nnow",
        ] {
            assert!(requires_review(&text(risky)), "{risky:?}");
        }
        assert!(!high_impact_only(&text("line one\nline two")));
        assert!(high_impact_only(&text("rm -rf dir\nline")));
        assert!(high_impact_only(&text("cut\x08")));
    }

    fn obs_over_monitor(frame: image::RgbaImage, monitor: Option<MonitorInfo>) -> Observation {
        let bounds = Rect {
            x: 0,
            y: 0,
            width: frame.width(),
            height: frame.height(),
        };
        Observation {
            observation_id: 1,
            captured_at: Instant::now(),
            bounds,
            frame: Arc::new(frame),
            monitors: monitor.into_iter().collect(),
            active_window: None,
            pointer: None,
        }
    }

    #[test]
    fn recheck_ignores_menu_bar_clock_changes_but_not_edits_below_the_band() {
        let w = 400u32;
        let h = 300u32;
        let base = image::RgbaImage::from_pixel(w, h, image::Rgba([20, 20, 20, 255]));
        let monitor = MonitorInfo {
            id: "main".into(),
            bounds: Rect {
                x: 0,
                y: 0,
                width: w,
                height: h,
            },
            scale_factor: 1.0,
            primary: true,
            work_area: Some(Rect {
                x: 0,
                y: 44,
                width: w,
                height: h - 44,
            }),
        };
        let before = obs_over_monitor(base.clone(), Some(monitor.clone()));

        // Clock text in the top menu bar band (rows < 44 at 1x).
        let mut clock = base.clone();
        for x in 300..360 {
            clock.put_pixel(x, 8, image::Rgba([230, 230, 230, 255]));
        }
        assert_eq!(
            recheck(
                &before,
                &obs_over_monitor(clock.clone(), Some(monitor.clone()))
            ),
            Gate::Allow
        );

        // A real edit below the band is still drift and cancels the review.
        let mut body = base.clone();
        for x in 100..108 {
            body.put_pixel(x, 120, image::Rgba([230, 230, 230, 255]));
        }
        assert!(matches!(
            recheck(&before, &obs_over_monitor(body, Some(monitor.clone()))),
            Gate::Block(reason) if reason == crate::ui_copy::ERR_DRIFT_CANCELLED
        ));

        // Without monitor geometry there is no top band: the same clock
        // pixels are just a screen change (fail closed).
        assert!(matches!(
            recheck(&before, &obs_over_monitor(clock.clone(), None)),
            Gate::Block(reason) if reason == crate::ui_copy::ERR_DRIFT_CANCELLED
        ));
    }

    #[test]
    fn progress_counts_a_dot_edit_but_not_a_caret_blink() {
        // The progress guard trusts compare_roi: a 4x4 dot appearing is real
        // progress, a blinking caret is not, and a disconnected glyph edit
        // (dot over stem, like a typed i) is progress too.
        let base = image::RgbaImage::from_pixel(200, 200, image::Rgba([10, 10, 10, 255]));
        let before = obs_with(base.clone());
        let paint = |blocks: &[(u32, u32, u32, u32)]| {
            let mut frame = base.clone();
            for &(x, y, w, h) in blocks {
                for row in y..y + h {
                    for col in x..x + w {
                        frame.put_pixel(col, row, image::Rgba([240, 240, 240, 255]));
                    }
                }
            }
            obs_with(frame)
        };
        assert!(progressed(&before, &paint(&[(50, 40, 4, 4)])));
        assert!(progressed(
            &before,
            &paint(&[(50, 40, 2, 2), (50, 44, 2, 10)])
        ));
        assert!(!progressed(&before, &paint(&[(50, 40, 2, 16)])));
    }

    fn click(x: f64, y: f64, button: MouseButton, count: u8) -> Update {
        Update::Ready(Action::Click {
            target: Target::Point(NormPoint { x, y }),
            button,
            count,
        })
    }

    #[test]
    fn neighboring_point_clicks_keep_the_streak_even_after_a_block() {
        let mut guard = RepeatGuard::default();
        for step in 0..5 {
            let offset = f64::from(step) * 0.004;
            let update = click(0.25 + offset, 0.5 - offset, MouseButton::Left, 1);
            assert_eq!(guard.blocks(&update), step >= 3);
        }

        let mut boundary = RepeatGuard::default();
        for step in 0..4 {
            let x = if step < 3 { 0.25 } else { 0.258 };
            assert_eq!(
                boundary.blocks(&click(x, 0.5, MouseButton::Left, 1)),
                step == 3
            );
        }
    }

    #[test]
    fn either_axis_button_or_count_can_break_a_point_click_streak() {
        let original = click(0.25, 0.5, MouseButton::Left, 1);
        for different in [
            click(0.259, 0.5, MouseButton::Left, 1),
            click(0.25, 0.509, MouseButton::Left, 1),
            click(0.25, 0.5, MouseButton::Right, 1),
            click(0.25, 0.5, MouseButton::Left, 2),
        ] {
            let mut guard = RepeatGuard::default();
            for _ in 0..3 {
                assert!(!guard.blocks(&original));
            }
            assert!(!guard.blocks(&different));
            assert!(!guard.blocks(&original));
        }
    }
}

/// The public effect class a single action belongs to. Used for the policy
/// lists (`denied_actions` / `review_actions`); never for a read-only look.
pub(super) fn action_classes(update: &Update) -> Vec<crate::config::ActionClass> {
    use crate::config::ActionClass;
    match update {
        Update::Ready(Action::Move { .. }) => vec![ActionClass::Move],
        Update::Ready(Action::Click { .. }) => vec![ActionClass::Click],
        Update::Ready(Action::Drag { .. }) => vec![ActionClass::Drag],
        Update::Ready(Action::Scroll { .. }) => vec![ActionClass::Scroll],
        Update::Ready(Action::Key { .. }) => vec![ActionClass::Key],
        Update::Ready(Action::Text(_)) => vec![ActionClass::Text],
        Update::Ready(
            Action::Circle { .. }
            | Action::Ellipse { .. }
            | Action::Box { .. }
            | Action::Arrow { .. }
            | Action::Line { .. }
            | Action::Curve(_)
            | Action::Label { .. }
            | Action::Formula { .. }
            | Action::Clear,
        ) => vec![ActionClass::Annotate],
        Update::Ready(
            Action::Inspect { .. }
            | Action::Wait(_)
            | Action::WaitOn { .. }
            | Action::Task { .. }
            | Action::LookBack { .. }
            | Action::Stop,
        ) => Vec::new(),
        Update::SemanticAction { intent, .. } => match intent.to_ascii_lowercase().as_str() {
            "focus_window" => vec![ActionClass::FocusWindow],
            "launch_app" => vec![ActionClass::LaunchApp],
            "open_url" => vec![ActionClass::OpenUrl],
            "clipboard_paste" => vec![ActionClass::ClipboardPaste],
            "click" => vec![ActionClass::Click],
            _ => Vec::new(),
        },
        Update::SceneDelta { .. } => vec![ActionClass::Annotate],
        Update::Block(block) => {
            let mut classes = Vec::new();
            for step in block.steps() {
                classes.extend(action_classes(&Update::Ready(step.clone().into())));
            }
            classes
        }
        Update::Begin(_) | Update::Delta(_) | Update::Cancelled(_) => Vec::new(),
    }
}

/// The app identity a policy rule should check: for pointer/key/text effects
/// the foreground window, for `focus_window` the requested target, for an app
/// launch the resolved app name. `None` means the update acts on no app.
pub(super) fn targeted_app(update: &Update, active_app: Option<&str>) -> Option<String> {
    match update {
        Update::SemanticAction { intent, target, .. } => {
            let intent = intent.to_ascii_lowercase();
            if intent == "launch_app" || intent == "focus_window" {
                Some(target.trim().to_lowercase()).filter(|s| !s.is_empty())
            } else {
                active_app.map(str::to_lowercase)
            }
        }
        Update::Ready(
            Action::Inspect { .. }
            | Action::Wait(_)
            | Action::WaitOn { .. }
            | Action::Task { .. }
            | Action::LookBack { .. }
            | Action::Stop
            | Action::Clear,
        )
        | Update::Begin(_)
        | Update::Delta(_)
        | Update::Cancelled(_)
        | Update::SceneDelta { .. } => None,
        Update::Block(block) => block
            .steps()
            .iter()
            .find_map(|step| targeted_app(&Update::Ready(step.clone().into()), active_app)),
        _ => active_app.map(str::to_lowercase),
    }
}

/// Whether an app ID in the config matches the observed application name.
/// Exact match (case-insensitive) so a substring never widens a denial.
pub(super) fn app_matches(rule: &str, app: &str) -> bool {
    rule.trim().eq_ignore_ascii_case(app.trim())
}

/// A denied app wins over everything: the action never reaches review.
pub(super) fn app_denied(denied: &[String], app: Option<&str>) -> bool {
    app.is_some_and(|app| !app.is_empty() && denied.iter().any(|rule| app_matches(rule, app)))
}

/// Whether a review is needed under the configured policy for an action that
/// the mandatory floor (`requires_review`) did not already hold.
/// `Reduced` and `Unattended` skip routine editing prompts; high-impact
/// classes (shell, destructive labels) still require review unless
/// `Unattended` (which is only allowed via an explicit local launch flag).
pub(super) fn policy_requires_review(
    update: &Update,
    policy: crate::config::ReviewPolicy,
    review_actions: &[crate::config::ActionClass],
) -> bool {
    if action_classes(update)
        .iter()
        .any(|class| review_actions.contains(class))
    {
        return true;
    }
    match policy {
        crate::config::ReviewPolicy::Standard => requires_review(update),
        crate::config::ReviewPolicy::Reduced => high_impact_only(update),
        crate::config::ReviewPolicy::Unattended => false,
    }
}

/// The subset of prompts that survive under `Reduced`: risky chords, shell
/// text and destructive labels, but not routine Enter/Delete/Backspace.
pub(super) fn high_impact_only(update: &Update) -> bool {
    match update {
        Update::Ready(Action::Key { chord }) => {
            let joined = chord.join("+").to_ascii_lowercase();
            let keys: Vec<&str> = joined.split(['+', ' ']).filter(|s| !s.is_empty()).collect();
            let command = keys.iter().any(|key| {
                matches!(
                    *key,
                    "ctrl" | "control" | "cmd" | "meta" | "command" | "super" | "win"
                )
            });
            let delete = keys
                .iter()
                .any(|key| matches!(*key, "delete" | "del" | "backspace"));
            // Plain Enter/Delete/Backspace lose their prompt under Reduced;
            // a modified combination such as Ctrl+Backspace still prompts.
            (delete && command)
                || (command && matches!(keys.last(), Some(&"w" | &"q")))
                || (keys.contains(&"alt") && *keys.last().unwrap_or(&"") == "f4")
        }
        Update::Ready(Action::Text(text)) => {
            shell(text) || system_power(text) || has_control_key(text)
        }
        Update::Ready(
            Action::Click {
                target: Target::Query(label),
                ..
            }
            | Action::Drag {
                to: Target::Query(label),
                ..
            },
        ) => destructive(label) || system_power(label),
        Update::SemanticAction {
            intent,
            target,
            expected_effect,
        } => {
            destructive(intent)
                || shell(intent)
                || shell(target)
                || destructive(target)
                || destructive(expected_effect)
                || system_power(intent)
                || system_power(target)
        }
        Update::Block(block) => block
            .steps()
            .iter()
            .any(|step| high_impact_only(&Update::Ready(step.clone().into()))),
        _ => false,
    }
}

/// Text that goes into whatever control currently has keyboard focus:
/// literal typing and printable key presses (shortcuts always have their own
/// review rule and do not depend on focus evidence).
pub(super) fn is_text_entry(update: &Update) -> bool {
    match update {
        Update::Ready(Action::Text(_)) => true,
        Update::Ready(Action::Key { chord }) => {
            let chord_join = chord.join("+").to_ascii_lowercase();
            let keys: Vec<&str> = chord_join
                .split(['+', ' '])
                .filter(|s| !s.is_empty())
                .collect();
            let modifier = keys.iter().any(|key| {
                matches!(
                    *key,
                    "ctrl" | "control" | "cmd" | "meta" | "command" | "super" | "win"
                )
            });
            !modifier
                && keys
                    .last()
                    .is_some_and(|key| key.chars().all(|c| !c.is_control()) && key.len() <= 4)
        }
        Update::SemanticAction { intent, .. } => intent.eq_ignore_ascii_case("clipboard_paste"),
        _ => false,
    }
}

/// Whether this action's verification verdict is evidence that the action
/// failed, and so may consume the retry budget (`VerifyBudget`). Launches,
/// URL opens and focus requests are accepted-or-not native calls: a frame
/// comparison has no way to confirm them, so an `uncertain` verdict there
/// must not count as a missed attempt. Real loops are still caught by
/// `ProgressGuard`, which compares what actually changed on screen.
pub(super) fn counts_for_verify(update: &Update) -> bool {
    match update {
        Update::Ready(
            Action::Click { .. }
            | Action::Drag { .. }
            | Action::Scroll { .. }
            | Action::Key { .. }
            | Action::Text(_),
        ) => true,
        Update::SemanticAction { intent, .. } => !matches!(
            intent.to_ascii_lowercase().as_str(),
            "launch_app" | "open_url" | "focus_window"
        ),
        _ => false,
    }
}

#[cfg(test)]
mod verify_budget_rules {
    use super::*;

    #[test]
    fn only_actions_with_a_visual_verdict_count_toward_the_verify_budget() {
        use crate::models::Target;
        let point = NormPoint { x: 0.5, y: 0.5 };
        // Real desktop effects can be judged against the captured delta.
        assert!(counts_for_verify(&Update::Ready(Action::Click {
            target: Target::Point(point),
            button: MouseButton::Left,
            count: 1,
        })));
        assert!(counts_for_verify(&Update::Ready(Action::Text("hi".into()))));
        assert!(counts_for_verify(&Update::Ready(Action::Key {
            chord: vec!["Enter".into()],
        })));
        assert!(counts_for_verify(&Update::SemanticAction {
            intent: "click".into(),
            target: "Save".into(),
            expected_effect: "saved".into(),
        }));
        // Launches, URL opens and focus requests have no picture of success.
        for intent in ["launch_app", "open_url", "focus_window", "LAUNCH_APP"] {
            assert!(!counts_for_verify(&Update::SemanticAction {
                intent: intent.into(),
                target: "X".into(),
                expected_effect: "opened".into(),
            }));
        }
        // Actions that never reach the desktop or a verdict.
        assert!(!counts_for_verify(&Update::Ready(Action::Move {
            target: Target::Point(point),
        })));
        assert!(!counts_for_verify(&Update::Ready(Action::Inspect {
            target: None,
        })));
        assert!(!counts_for_verify(&Update::Ready(Action::Clear)));
    }
}

#[cfg(test)]
mod shell_unfold_tests {
    use super::*;

    #[test]
    fn shell_words_are_read_through_quotes_ifs_escapes_and_line_continuations() {
        // Plain words still match.
        for plain in ["rm -rf dir", "sudo dd if=x of=y", "chmod 777 f", "del /s x"] {
            assert!(shell(plain), "{plain:?}");
        }
        // Obfuscated forms that bash would run as a destructive command.
        for hidden in [
            "r''m -rf dir",
            "r\"m\" -rf dir",
            "\\rm -rf dir",
            "r\\m -rf dir",
            "$IFS rm$IFS -rf dir",
            "rm${IFS}-rf dir",
            "d^el /s x",
            "s\\hred file",
            "r\\\nm -rf dir",
            "ch\\\nmod 777 f",
        ] {
            assert!(shell(hidden), "{hidden:?}");
        }
        // Ordinary text stays ordinary.
        for safe in [
            "hello world",
            "form 1040",
            "perform the check",
            "the terminal is open",
            "normalize the report",
        ] {
            assert!(!shell(safe), "{safe:?}");
        }
    }

    #[test]
    fn power_and_session_commands_always_need_the_operators_own_review() {
        for power in [
            "shutdown -h now",
            "reboot",
            "poweroff",
            "sudo halt",
            "logoff",
            "pmset sleepnow",
            "shut\\\r\ndown -h",
            // A label naming a session action is a power action too.
            "Logout button",
        ] {
            assert!(system_power(power), "{power:?}");
        }
        for safe in ["sleep well", "the hat", "share the file", "the shut door"] {
            assert!(!system_power(safe), "{safe:?}");
        }
    }
}
