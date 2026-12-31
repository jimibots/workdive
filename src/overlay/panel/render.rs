//! Shape at device scale, lay out the rows, then crop pixels and hits to one viewport.
use cosmic_text::{
    Attrs, Buffer, Color, Ellipsize, EllipsizeHeightLimit, FontSystem, Metrics, Shaping,
    SwashCache, Weight, Wrap,
};
use tiny_skia::{PathBuilder, Pixmap, PixmapPaint, Transform};

use super::*;
use crate::{
    daemon::{WatchState, WatchStatus},
    i18n::measure::measure_width,
    overlay::{
        OverlayError,
        render::{draw_buffer, face, fill, rounded, stroke, voice_bars},
    },
    recording::{RecordingErrorCode, RecordingState, RecordingStatus},
};

const INK: Color = Color::rgb(244, 241, 234);
const SECONDARY: Color = Color::rgb(194, 191, 184);
/// Accent rows and selected marks share the HUD's vermilion.
const VERMILION: Color = Color::rgb(217, 78, 40);
const PAUSE: Color = Color::rgb(255, 255, 255);

impl WatchStatus {
    pub(crate) fn ui_state(&self) -> Option<MsgKey> {
        Some(match self.state {
            WatchState::Idle if self == &Self::default() => return None,
            WatchState::Idle => MsgKey::WatchIdle,
            WatchState::Watching => MsgKey::WatchActive,
            WatchState::Matched => MsgKey::WatchMatched,
            WatchState::LocalOnly => MsgKey::WatchLocalOnly,
            WatchState::Unavailable => MsgKey::WatchUnavailable,
        })
    }
}

// The popover and console share status semantics, including the ASCII catalog.
impl RecordingStatus {
    pub(crate) fn ui_status(&self, text: impl Fn(MsgKey) -> &'static str) -> String {
        if self.is_active() {
            text(MsgKey::RecActive).replace("{elapsed}", &self.formatted_elapsed())
        } else if self.state == RecordingState::Unavailable {
            text(MsgKey::RecUnavailable).into()
        } else {
            text(MsgKey::RecOff).into()
        }
    }

    pub(crate) fn ui_notice(&self) -> Option<MsgKey> {
        use MsgKey::*;
        match self.error_code {
            Some(RecordingErrorCode::DiskFull) => Some(RecDiskFull),
            Some(RecordingErrorCode::NoFfmpeg) => Some(RecNoFfmpeg),
            Some(RecordingErrorCode::CleanUnsupported) => Some(RecCleanUnsupported),
            _ if self.state == RecordingState::ProtectedPaused => Some(RecProtectedPaused),
            Some(_) => Some(RecNoticeFailed),
            None if self.state == RecordingState::Failed => Some(RecNoticeFailed),
            None => None,
        }
    }
}

impl QuickPanel {
    /// Bind the label and the explicit action to the same menu snapshot.
    pub fn recording_action(&self) -> Option<(&'static str, PanelAction)> {
        let catalog = I18nCatalog::new(self.settings.locale);
        if self.recording.is_active() {
            Some((catalog.text(MsgKey::RecStop), PanelAction::StopRecording))
        } else if self.recording.state == RecordingState::Unavailable {
            None
        } else {
            Some((catalog.text(MsgKey::RecStart), PanelAction::StartRecording))
        }
    }
}

pub fn render(
    panel: &QuickPanel,
    locale: Locale,
    anchor: Rect,
    workspace: Rect,
    scale: f32,
    fonts: &mut FontSystem,
) -> Result<PanelView, OverlayError> {
    let mut model = panel.clone();
    model.settings.locale = locale;
    Popover::default().render(
        &model,
        model.settings.hud_style,
        anchor,
        workspace,
        scale,
        fonts,
    )
}

#[derive(Clone, Copy)]
enum Type {
    Body,
    Value,
    Hint,
    Route,
}

struct Label {
    buffer: Buffer,
    width: f32,
    height: f32,
}

impl Label {
    fn shape(fonts: &mut FontSystem, text: &str, kind: Type, max: f32, s: f32) -> Self {
        let (size, line, weight) = match kind {
            Type::Body => (14., 20., Weight::NORMAL),
            Type::Value => (14., 20., Weight::SEMIBOLD),
            Type::Hint | Type::Route => (13., 18., Weight::MEDIUM),
        };
        let mut buffer = Buffer::new_empty(Metrics::new(size * s, line * s));
        buffer.set_size(Some((max * s).floor().max(1.)), None);
        buffer.set_wrap(Wrap::WordOrGlyph);
        if matches!(kind, Type::Route) {
            buffer.set_ellipsize(Ellipsize::Middle(EllipsizeHeightLimit::Lines(1)));
        }
        buffer.set_text(text, &Attrs::new().weight(weight), Shaping::Advanced, None);
        buffer.shape_until_scroll(fonts, false);
        let (width, height) = buffer.layout_runs().fold((0_f32, 0_f32), |(w, _), r| {
            (w.max(r.line_w), r.line_top + r.line_height)
        });
        Self {
            buffer,
            width: width.ceil() / s,
            height: height.ceil() / s,
        }
    }
}

#[derive(Clone, Copy)]
enum Symbol {
    Status(SessionState),
    Pending,
    Pause,
    Resume,
    Mic(bool),
    Check,
    Forward,
    Back,
    Gear,
}

enum Content {
    Target(PanelTarget, bool),
    Text(Box<Buffer>, Color),
    Icon(Symbol),
    Divider,
}

struct Item {
    // Logical edges are rounded once, using the same transform for paint and input.
    rect: [f32; 4],
    content: Content,
}

struct Sheet<'a> {
    fonts: &'a mut FontSystem,
    locale: I18nCatalog,
    s: f32,
    width: f32,
    right: f32,
    y: f32,
    items: Vec<Item>,
    /// Header gear rect `[x, y, w, h]`; `None` on picker sheets and the tray.
    gear: Option<[f32; 4]>,
}

fn mode_label(mode: ExecutionMode) -> MsgKey {
    match mode {
        ExecutionMode::Guide => MsgKey::ModeGuide,
        ExecutionMode::DryRun => MsgKey::ModeDryRun,
        ExecutionMode::StepConfirm => MsgKey::ModeStepConfirm,
        ExecutionMode::Standard => MsgKey::ModeStandard,
    }
}

fn pacing_label(pacing: ActionPacing) -> MsgKey {
    match pacing {
        ActionPacing::Calm => MsgKey::PacingCalm,
        ActionPacing::Standard => MsgKey::PacingStandard,
        ActionPacing::Fast => MsgKey::PacingFast,
    }
}

fn strip(panel: &QuickPanel) -> [(MsgKey, Symbol, PanelAction); 2] {
    [
        if panel.state() == SessionState::Paused {
            (MsgKey::BtnResume, Symbol::Resume, PanelAction::Resume)
        } else {
            (MsgKey::BtnPause, Symbol::Pause, PanelAction::Pause)
        },
        (
            if panel.settings.muted {
                MsgKey::PanelMicOff
            } else {
                MsgKey::PanelMicOn
            },
            Symbol::Mic(panel.settings.muted),
            PanelAction::ToggleMute,
        ),
    ]
}

impl Sheet<'_> {
    fn label(&mut self, value: &str, kind: Type, width: f32) -> Label {
        Label::shape(self.fonts, value, kind, width, self.s)
    }

    fn add(&mut self, rect: [f32; 4], content: Content) {
        self.items.push(Item { rect, content });
    }

    fn text(&mut self, label: Label, left: f32, top: f32, ink: Color) {
        self.add(
            [left, top, label.width + 2., label.height],
            Content::Text(Box::new(label.buffer), ink),
        );
    }

    fn icon(&mut self, icon: Symbol, left: f32, center: f32) {
        self.add([left, center - 8., 16., 16.], Content::Icon(icon));
    }

    fn header(&mut self, panel: &QuickPanel) {
        let right = self.width - 16.;
        // The gear sits where the ACP job counter used to: that counter only
        // ever read "ACP 0", so the corner now opens the settings window.
        let gear_w = 28.;
        let gear_x = right - gear_w;
        let gap = if panel.permission_pending { 24. } else { 12. };
        let status = self.label(panel.status_label(), Type::Value, gear_x - 38. - gap);
        let height = status.height;
        let center = 14. + height / 2.;
        self.icon(Symbol::Status(panel.state()), 16., center);
        self.text(status, 38., 14., INK);
        if panel.permission_pending {
            self.icon(Symbol::Pending, gear_x - 18., center);
        }
        self.add(
            [gear_x, 8., gear_w, 28.],
            Content::Target(PanelTarget::Settings, false),
        );
        self.add([gear_x + 6., 14., 16., 16.], Content::Icon(Symbol::Gear));
        self.gear = Some([gear_x, 8., gear_w, 28.]);
        self.y = 18. + height;
        // The header carries the status and watch state only. The active
        // model/route is shown further down in the Models row, never twice.
        // The watch line (when a watcher is active) shares the old route
        // baseline; the active model lives only in the Models row below.
        let room = right - 38.;
        if let Some(key) = panel.watch.ui_state() {
            let state = self.locale.text(key);
            let full = format!("{} · {state}", self.locale.text(MsgKey::WatchRow));
            let max = room * 0.7;
            let mut watch = self.label(&full, Type::Hint, room);
            if watch.width > max || watch.height > 20. {
                watch = self.label(state, Type::Route, max);
            }
            let top = self.y;
            self.text(watch, 38., top, SECONDARY);
        }
        self.y += 8.;
        self.quote(panel);
    }

    /// The last utterance, indented under the header and wrapped over as many
    /// lines as it needs. The sheet height already accounts for it.
    fn quote(&mut self, panel: &QuickPanel) {
        const LINE: f32 = 18.;
        let Some(transcript) = panel.transcript() else {
            return;
        };
        let column = self.right - 54.;
        let mut label = self.label(transcript, Type::Body, column);
        label
            .buffer
            .set_metrics(Metrics::new(14. * self.s, LINE * self.s));
        label
            .buffer
            .set_size(Some((column * self.s).floor().max(1.)), None);
        label.buffer.shape_until_scroll(self.fonts, false);
        let lines: Vec<(String, f32)> = label
            .buffer
            .layout_runs()
            .enumerate()
            .map(|(i, run)| {
                (
                    run.text.to_owned(),
                    self.y + i as f32 * LINE + (run.line_top / self.s),
                )
            })
            .collect();
        let width = label.width.min(column);
        self.y += lines.len() as f32 * LINE + 6.;
        for (text, top) in lines {
            let line = self.label(&text, Type::Body, column);
            self.text(
                Label {
                    width: width.min(line.width),
                    ..line
                },
                46.,
                top,
                SECONDARY,
            );
        }
        self.y += 4.;
    }

    fn immediate(&mut self, panel: &QuickPanel, labels: [Label; 2]) {
        // Pause/Resume and the microphone share the row evenly; Stop lives on
        // the HUD itself, which hands the session to the text editor.
        let room = self.width - 48.;
        let mut height = 40_f32;
        let mut left = 16.;
        for (mut label, (key, icon, action)) in labels.into_iter().zip(strip(panel)) {
            let width = (room - 8.) / 2.;
            if label.width + 24. > width {
                label = self.label(self.locale.text(key), Type::Value, width - 24.);
            }
            height = height.max(label.height + 12.);
            self.add(
                [left, self.y, width, height],
                Content::Target(PanelTarget::Action(action), false),
            );
            let x = left + (width - label.width - 20.) / 2.;
            self.icon(icon, x, self.y + height / 2.);
            let top = self.y + (height - label.height) / 2.;
            self.text(label, x + 20., top, INK);
            left += width + 8.;
        }
        self.y += height;
    }

    fn divider(&mut self) {
        // Reuse 12 LU of padding per group for the 36 LU recording row.
        // Keep every hit at full height and the nominal sheet at 336 × 424.
        self.add([24., self.y + 2., self.right - 32., 1.], Content::Divider);
        self.y += 4.;
    }

    fn row(
        &mut self,
        title: &str,
        value: Option<&str>,
        target: Option<PanelTarget>,
        selected: bool,
        detail: Option<&str>,
    ) {
        let back = target == Some(PanelTarget::Back);
        let disclosure = matches!(
            target,
            Some(
                PanelTarget::Mode
                    | PanelTarget::Pacing
                    | PanelTarget::Language
                    | PanelTarget::Skin
                    | PanelTarget::Models
                    | PanelTarget::Model(_)
                    | PanelTarget::SessionLog
            )
        );
        let x = if back { 44. } else { 24. };
        let right = self.right - if selected || disclosure { 24. } else { 8. };
        let room = right - x;
        let title_label = self.label(title, Type::Body, room);
        let value = value.map(|s| self.label(s, Type::Value, room));
        let stack = value.as_ref().is_some_and(|v| {
            title_label.height > 21.
                || v.height > 21.
                || measure_width(self.fonts, title, 14. * self.s).ceil() / self.s + 12. + v.width
                    > room
        });
        let mut height = title_label.height;
        if let Some(v) = &value {
            height = if stack {
                height + v.height
            } else {
                height.max(v.height)
            };
        }
        let detail = detail.map(|s| self.label(s, Type::Hint, room));
        let h = (height + detail.as_ref().map_or(0., |d| d.height + 2.) + 12.).max(36.);
        let center = self.y + h / 2.;
        let top = if detail.is_none() {
            center - height / 2.
        } else {
            self.y + 6.
        };
        let ink = if target.is_some() { INK } else { SECONDARY };
        if let Some(target) = target {
            self.add(
                [16., self.y, self.right - 16., h],
                Content::Target(target, selected),
            );
        }
        if selected || disclosure {
            self.icon(
                if selected {
                    Symbol::Check
                } else {
                    Symbol::Forward
                },
                self.right - 20.,
                center,
            );
        }
        if back {
            self.icon(Symbol::Back, 22., center);
        }
        if let Some(value) = value {
            let left = right - value.width;
            let y = if stack { top + title_label.height } else { top };
            self.text(value, left, y, ink);
        }
        self.text(title_label, x, top, ink);
        if let Some(detail) = detail {
            self.text(detail, x, top + height + 2., SECONDARY);
        }
        self.y += h;
    }

    fn footer(&mut self) {
        let quit = self.label(
            self.locale.text(MsgKey::PanelQuit),
            Type::Value,
            self.right * 0.4,
        );
        let quit_left = self.right - quit.width - 16.;
        let console = self.label(
            self.locale.text(MsgKey::PanelOpenConsole),
            Type::Value,
            quit_left - 44.,
        );
        let h = (console.height.max(quit.height) + 12.).max(40.);
        for (label, x, action) in [
            (console, 16., PanelAction::OpenConsole),
            (quit, quit_left, PanelAction::Quit),
        ] {
            self.add(
                [x, self.y, label.width + 16., h],
                Content::Target(PanelTarget::Action(action), false),
            );
            let top = self.y + (h - label.height) / 2.;
            self.text(label, x + 8., top, INK);
        }
        self.y += h;
    }

    /// The session-log sheet header: a back target on the left and the
    /// clear button at the top right.
    fn back_and_clear(&mut self) {
        let back = self.label(self.locale.text(MsgKey::TuiBack), Type::Body, 120.);
        let clear = self.label(self.locale.text(MsgKey::SessionLogClear), Type::Value, 120.);
        let h = (back.height.max(clear.height) + 12.).max(36.);
        let center = self.y + h / 2.;
        self.add(
            [16., self.y, 44. + back.width, h],
            Content::Target(PanelTarget::Back, false),
        );
        self.icon(Symbol::Back, 22., center);
        let back_top = center - back.height / 2.;
        self.text(back, 44., back_top, INK);
        let clear_w = clear.width + 20.;
        let x = self.right - clear_w;
        self.add(
            [x, self.y, clear_w, h],
            Content::Target(PanelTarget::Action(PanelAction::ClearSessionLog), false),
        );
        let clear_top = center - clear.height / 2.;
        self.text(clear, x + 10., clear_top, INK);
        self.y += h;
    }

    /// One session-log line: the text in ink, its source tag after it (same
    /// line when both fit, below otherwise).
    fn entry_row(&mut self, title: &str, tag: &str, tag_ink: Color) {
        let x = 24.;
        let room = self.right - 8. - x;
        let tag_label = self.label(tag, Type::Value, room);
        let title_label = self.label(title, Type::Body, room);
        let title_w = title_label.width;
        let title_h = title_label.height;
        let tag_w = tag_label.width;
        let tag_h = tag_label.height;
        let inline = title_h <= 21. && title_w + tag_w + 14. <= room;
        self.y += 6.;
        let top = self.y;
        if inline {
            self.text(title_label, x, top, INK);
            self.text(tag_label, self.right - 8. - tag_w, top, tag_ink);
            self.y = top + title_h;
        } else {
            self.text(title_label, x, top, INK);
            self.text(tag_label, x, top + title_h + 1., tag_ink);
            self.y = top + title_h + 1. + tag_h;
        }
        self.y += 6.;
    }

    fn main(&mut self, model: &QuickPanel, style: HudStyle, last_visible: HudStyle) {
        use PanelTarget::*;
        let l = self.locale;
        let settings = &model.settings;
        if model.permission_pending {
            self.row(
                l.text(MsgKey::PanelOpenPerm),
                None,
                Some(Action(PanelAction::ShowAgentPermission)),
                false,
                None,
            );
        }
        if model.permission_needed && model.state() == SessionState::Paused {
            self.row(
                l.text(MsgKey::PanelOpenInputMonitoring),
                None,
                Some(Action(PanelAction::OpenInputMonitoring)),
                false,
                None,
            );
        }
        if model.state() == SessionState::Paused
            && let Some(error) = model
                .pause_error
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            self.row(
                l.text(MsgKey::StatusPausedShort),
                None,
                None,
                false,
                Some(error),
            );
        }
        self.divider();
        self.row(
            l.text(MsgKey::PanelMode),
            Some(l.text(mode_label(settings.mode))),
            Some(Mode),
            false,
            None,
        );
        self.row(
            l.text(MsgKey::PanelPacing),
            Some(l.text(pacing_label(settings.pacing))),
            Some(Pacing),
            false,
            None,
        );
        if let Some(summary) = model.model_summary() {
            self.row(
                l.text(MsgKey::TabModels),
                Some(&summary),
                Some(Models),
                false,
                None,
            );
        }
        let replay = model.replay_action().map(Action);
        let reason = if model.replay_busy() {
            MsgKey::PanelReplayBusy
        } else {
            MsgKey::PanelNoTrace
        };
        let reason = replay.is_none().then(|| l.text(reason));
        self.row(l.text(MsgKey::BtnReplay), reason, replay, false, None);
        self.row(
            l.text(MsgKey::RecRow),
            Some(&model.recording.ui_status(|key| l.text(key))),
            model.recording_action().map(|(_, action)| Action(action)),
            false,
            model.recording.ui_notice().map(|key| l.text(key)),
        );
        self.divider();
        self.row(
            l.text(MsgKey::PanelLanguage),
            Some(l.locale.native_name()),
            Some(Language),
            false,
            None,
        );
        let builtin = SkinId::default();
        if style == HudStyle::Companion
            && (settings.skin != builtin || model.available_skins.iter().any(|id| id != &builtin))
        {
            let name = if settings.skin == builtin {
                l.text(MsgKey::PanelSkinDefault)
            } else {
                settings.skin.as_str()
            };
            self.row(
                l.text(MsgKey::PanelSkin),
                Some(name),
                Some(Skin),
                false,
                None,
            );
        }
        let (key, style) = if settings.hud_style == HudStyle::TrayOnly {
            (MsgKey::PanelShowHud, last_visible)
        } else {
            (MsgKey::PanelTrayOnly, HudStyle::TrayOnly)
        };
        self.row(
            l.text(key),
            (style == HudStyle::TrayOnly).then(|| l.text(MsgKey::TuiOff)),
            Some(Action(PanelAction::SetHudStyle(style))),
            false,
            None,
        );
        let entries = model.session_log.len();
        let count = entries.to_string();
        self.row(
            l.text(MsgKey::SessionLog),
            (entries > 0).then_some(count.as_str()),
            Some(SessionLog),
            false,
            None,
        );
        self.divider();
        self.footer();
    }

    fn choices(&mut self, model: &QuickPanel, picker: &PanelTarget, notice: Option<MsgKey>) {
        use PanelAction::*;
        use PanelTarget::*;
        let l = self.locale;
        let settings = &model.settings;
        match picker {
            Mode => {
                for (mode, desc) in [
                    (ExecutionMode::Guide, MsgKey::ModeGuideDesc),
                    (ExecutionMode::DryRun, MsgKey::ModeDryRunDesc),
                    (ExecutionMode::StepConfirm, MsgKey::ModeStepDesc),
                    (ExecutionMode::Standard, MsgKey::ModeStdDesc),
                ] {
                    self.row(
                        l.text(mode_label(mode)),
                        None,
                        Some(Action(SetMode(mode))),
                        mode == settings.mode,
                        Some(l.text(desc)),
                    );
                }
            }
            Pacing => {
                for pacing in [
                    ActionPacing::Calm,
                    ActionPacing::Standard,
                    ActionPacing::Fast,
                ] {
                    self.row(
                        l.text(pacing_label(pacing)),
                        None,
                        Some(Action(SetPacing(pacing))),
                        pacing == settings.pacing,
                        None,
                    );
                }
            }
            Language => {
                for locale in Locale::ALL {
                    self.row(
                        locale.native_name(),
                        None,
                        Some(Action(SetLocale(locale))),
                        l.locale == locale,
                        None,
                    );
                }
            }
            Models => {
                for group in &model.models {
                    let value = model.role_value(group);
                    self.row(
                        l.text(group.role.label()),
                        Some(&value),
                        Some(Model(group.role)),
                        false,
                        None,
                    );
                }
            }
            Model(role) => {
                if let Some(group) = model.models.iter().find(|group| group.role == *role) {
                    for option in &group.options {
                        let title = model.option_title(option);
                        let selected =
                            option.name == group.current && option.override_model == group.model;
                        self.row(
                            &title,
                            option.display_model.as_deref(),
                            Some(Action(SetModel(group.role, option.clone()))),
                            selected,
                            None,
                        );
                    }
                }
            }
            Skin => {
                let builtin = SkinId::default();
                if let Some(key) = notice {
                    self.row(l.text(key), None, None, false, None);
                }
                self.row(
                    l.text(MsgKey::PanelSkinDefault),
                    None,
                    Some(Action(SelectSkin(builtin.clone()))),
                    settings.skin == builtin,
                    None,
                );
                for skin in model.available_skins.iter().filter(|s| **s != builtin) {
                    self.row(
                        skin.as_str(),
                        None,
                        Some(Action(SelectSkin(skin.clone()))),
                        skin == &settings.skin,
                        None,
                    );
                }
            }
            SessionLog => {
                // Typed and spoken commands, oldest first, each with its
                // source tag; the clear button sits in the sheet header.
                if model.session_log.is_empty() {
                    self.row(l.text(MsgKey::SessionLogEmpty), None, None, false, None);
                }
                for entry in model.session_log.iter().rev() {
                    let (tag_key, ink) = match entry.source {
                        crate::session_log::Source::Text => (MsgKey::SessionLogText, SECONDARY),
                        crate::session_log::Source::Voice => (MsgKey::SessionLogVoice, VERMILION),
                    };
                    let line = entry.text.replace(['\n', '\r', '\t'], " ");
                    let title = format!("{}  {}", entry.time_label(), line);
                    self.entry_row(&title, l.text(tag_key), ink);
                }
            }
            // The companion always docks at the top right; there is no picker.
            _ => {}
        }
    }
}

fn position(style: HudStyle, anchor: Rect, host: Rect, width: u32, height: u32, s: f32) -> Rect {
    let gap = (8. * s).round() as i32;
    let right = host.x + host.width as i32;
    let bottom = host.y + host.height as i32;
    let center = anchor.x + (anchor.width / 2) as i32;
    let mut x = center - (width / 2) as i32;
    let mut y;
    let mut height = height.min(host.height);
    let left_side = anchor.x - gap - width as i32;
    let right_side = anchor.x + anchor.width as i32 + gap;
    if style == HudStyle::TrayOnly {
        let inset = (12. * s).round() as i32;
        x = right - width as i32 - inset;
        y = host.y + inset;
    } else if style == HudStyle::Companion
        && (left_side >= host.x || right_side + width as i32 <= right)
    {
        x = if center < host.x + host.width as i32 / 2 {
            right_side
        } else {
            left_side
        };
        y = anchor.y + anchor.height as i32 / 2 - height as i32 / 2;
    } else {
        let under = anchor.y + anchor.height as i32 + gap;
        let above = anchor.y - gap - host.y;
        let below = bottom - under;
        let up = below < height as i32 && above > below;
        let space = above.max(below);
        if space as f32 >= 160. * s {
            height = height.min(space as u32);
        }
        y = if up {
            anchor.y - gap - height as i32
        } else {
            under
        };
    }
    y = y.clamp(host.y, bottom - height as i32);
    Rect {
        x: x.clamp(host.x, right - width as i32),
        y,
        width,
        height,
    }
}

impl Popover {
    pub(in crate::overlay) fn render(
        &mut self,
        model: &QuickPanel,
        style: HudStyle,
        anchor: Rect,
        host: Rect,
        scale: f32,
        fonts: &mut FontSystem,
    ) -> Result<PanelView, OverlayError> {
        let s = if scale.is_finite() {
            scale.clamp(0.5, 3.)
        } else {
            1.
        };
        let px = |v: f32| (v * s).round() as u32;
        let locale = I18nCatalog::new(model.settings.locale);
        let labels = strip(model)
            .map(|(key, _, _)| Label::shape(fonts, locale.text(key), Type::Value, 384., s));
        let natural = 48. + labels.iter().map(|label| label.width + 32.).sum::<f32>();
        let width = px(natural.clamp(336., 384.)).min(host.width);
        let mut sheet = Sheet {
            fonts,
            locale,
            s,
            width: width as f32 / s,
            right: width as f32 / s - 16.,
            y: 0.,
            items: Vec::new(),
            gear: None,
        };
        if let Some((picker, _, _)) = &self.picker {
            sheet.y = 12.;
            if matches!(picker, PanelTarget::SessionLog) {
                sheet.back_and_clear();
            } else {
                sheet.row(
                    locale.text(MsgKey::TuiBack),
                    None,
                    Some(PanelTarget::Back),
                    false,
                    None,
                );
            }
        } else {
            sheet.header(model);
            sheet.immediate(model, labels);
        }
        let split = sheet.items.len();
        let top = sheet.y;
        let mut bounds;
        loop {
            if let Some((picker, _, _)) = &self.picker {
                sheet.choices(model, picker, self.skin_notice);
            } else {
                sheet.main(model, style, self.last_visible);
            }
            let height = px(sheet.y + 16.);
            bounds = position(style, anchor, host, width, height, s);
            if let Some((_, old_y, _)) = self.picker {
                let bottom = host.y + host.height as i32;
                let min_height = px(128.).min(bounds.height);
                bounds.y = old_y.clamp(host.y, bottom - min_height as i32);
                bounds.height = bounds.height.min((bottom - bounds.y) as u32);
            }
            if bounds.height >= height || sheet.right < sheet.width - 16. {
                break;
            }
            // Make room for the thumb's 24 LU hit track only on overflow.
            sheet.right = sheet.width - 24.;
            sheet.items.truncate(split);
            sheet.y = top;
        }
        let pixels = Pixmap::new(width, bounds.height)
            .ok_or_else(|| OverlayError::Backend(format!("panel pixmap {bounds:?}")))?;
        let radius_px = px(18.).min(width.min(bounds.height) / 2);
        let mut view = PanelView {
            pixels,
            bounds,
            radius_px,
            hits: Vec::new(),
            scroll: None,
        };
        face(&mut view.pixels, radius_px, s, 245);
        let first = px(top).min(bounds.height);
        let last = bounds.height.saturating_sub(px(16.)).max(first);
        let visible = last - first;
        let content = px(sheet.y).saturating_sub(first);
        let max = content.saturating_sub(visible);
        self.offset = self.offset.min(max);
        let cache = self.cache.get_or_insert_with(SwashCache::new);
        let mut painter = Painter {
            fonts: sheet.fonts,
            cache,
            s,
            hits: &mut view.hits,
            hovered: self.hovered.as_ref(),
        };
        let (header, body) = sheet.items.split_at_mut(split);
        painter.paint(&mut view.pixels, header, 0, 0);
        if let Some(mut viewport) = Pixmap::new(width, visible) {
            painter.paint(&mut viewport, body, first, self.offset);
            view.pixels.draw_pixmap(
                0,
                first as i32,
                viewport.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        }
        if max > 0 && visible > 0 {
            let h = ((visible as f32 * visible as f32 / content as f32).round() as u32)
                .max(px(24.))
                .min(visible.saturating_sub(1));
            let dy = ((visible - h) as f32 * self.offset as f32 / max as f32).round() as i32;
            let track = Rect {
                x: width as i32 - px(24.) as i32,
                y: first as i32,
                width: px(24.),
                height: visible,
            };
            let thumb = Rect {
                y: track.y + dy,
                height: h,
                ..track
            };
            let visual = Rect {
                x: width as i32 - px(14.) as i32,
                width: px(5.),
                ..thumb
            };
            if let Some(path) = rounded(visual, 3. * s) {
                fill(&mut view.pixels, &path, SECONDARY);
            }
            view.scroll = Some(Scrollbar {
                track,
                thumb,
                max,
                step: px(36.),
            });
        }
        Ok(view)
    }
}

struct Painter<'a> {
    fonts: &'a mut FontSystem,
    cache: &'a mut SwashCache,
    s: f32,
    hits: &'a mut Vec<(Rect, PanelTarget)>,
    hovered: Option<&'a PanelTarget>,
}

impl Painter<'_> {
    fn paint(&mut self, pixels: &mut Pixmap, items: &mut [Item], top: u32, offset: u32) {
        let s = self.s;
        let px = |v: f32| (v * s).round() as i32;
        for Item {
            rect: [x, y, w, h],
            content,
        } in items
        {
            let b = Rect {
                x: px(*x),
                y: px(*y) - (top + offset) as i32,
                width: (px(*x + *w) - px(*x)).max(0) as u32,
                height: (px(*y + *h) - px(*y)).max(0) as u32,
            };
            let bottom = (b.y + b.height as i32).min(pixels.height() as i32);
            if bottom <= b.y.max(0) {
                continue;
            }
            match content {
                Content::Target(target, selected) => {
                    let hit = Rect {
                        y: b.y.max(0) + top as i32,
                        height: (bottom - b.y.max(0)) as u32,
                        ..b
                    };
                    self.hits.push((hit, target.clone()));
                    if let Some(path) = rounded(b, 9. * s) {
                        if *selected {
                            fill(pixels, &path, Color::rgb(53, 53, 57));
                        }
                        if self.hovered == Some(target) {
                            fill(pixels, &path, Color::rgba(244, 241, 234, 16));
                        }
                    }
                }
                Content::Text(buffer, ink) => {
                    draw_buffer((self.fonts, self.cache), pixels, b, *ink, buffer)
                }
                Content::Icon(icon) => icon.draw(pixels, b, s),
                Content::Divider => {
                    if let Some(path) = rounded(Rect { height: 1, ..b }, 0.) {
                        fill(pixels, &path, Color::rgba(244, 241, 234, 36));
                    }
                }
            }
        }
    }
}

impl Symbol {
    fn draw(self, dst: &mut Pixmap, b: Rect, s: f32) {
        let x = b.x as f32;
        let y = b.y as f32;
        let line = |dst: &mut Pixmap, points: &[(f32, f32)], color, width| {
            let mut path = PathBuilder::new();
            path.move_to(x + points[0].0 * s, y + points[0].1 * s);
            for &(u, v) in &points[1..] {
                path.line_to(x + u * s, y + v * s);
            }
            if let Some(path) = path.finish() {
                stroke(dst, &path, color, width * s);
            }
        };
        let circle = |r| PathBuilder::from_circle(x + 8. * s, y + 8. * s, r * s).unwrap();
        match self {
            Self::Status(SessionState::Paused) | Self::Pause => {
                for x in [5., 11.] {
                    line(dst, &[(x, 3.), (x, 13.)], PAUSE, 2.8);
                }
            }
            Self::Status(SessionState::Listening) => {
                // Shared voice-input glyph: tall orange centre bar between
                // two shorter ink bars, fitted into the 16-unit icon box.
                voice_bars(dst, x + 8. * s, y + 8. * s, 0.9 * s, None);
            }
            Self::Status(SessionState::Running) => {
                fill(dst, &circle(6.), VERMILION);
                line(dst, &[(8., 6.), (8., 10.)], INK, 2.);
            }
            Self::Status(_) => stroke(dst, &circle(5.), INK, 1.6 * s),
            Self::Pending => fill(dst, &circle(3.), VERMILION),
            Self::Resume => line(dst, &[(4., 2.), (13., 8.), (4., 14.), (4., 2.)], INK, 1.8),
            Self::Forward => line(dst, &[(6., 4.), (10., 8.), (6., 12.)], SECONDARY, 1.6),
            Self::Back => line(dst, &[(10., 4.), (6., 8.), (10., 12.)], SECONDARY, 1.6),
            Self::Check => line(dst, &[(2., 8.), (6., 12.), (14., 4.)], INK, 2.),
            Self::Gear => {
                // Eight teeth around a hollow hub.
                for (dx, dy) in [
                    (0., -6.2),
                    (4.4, -4.4),
                    (6.2, 0.),
                    (4.4, 4.4),
                    (0., 6.2),
                    (-4.4, 4.4),
                    (-6.2, 0.),
                    (-4.4, -4.4),
                ] {
                    let (x0, y0) = (8. + dx * 0.78, 8. + dy * 0.78);
                    let (x1, y1) = (8. + dx, 8. + dy);
                    line(dst, &[(x0, y0), (x1, y1)], SECONDARY, 2.2);
                }
                stroke(dst, &circle(4.), SECONDARY, 1.8 * s);
                fill(dst, &circle(1.4), SECONDARY);
            }
            Self::Mic(muted) => {
                line(dst, &[(8., 3.), (8., 7.)], INK, 4.);
                line(
                    dst,
                    &[(3., 7.), (4., 10.), (8., 12.), (12., 10.), (13., 7.)],
                    INK,
                    1.6,
                );
                line(dst, &[(8., 12.), (8., 15.)], INK, 1.6);
                if muted {
                    line(dst, &[(2., 2.), (14., 14.)], Color::rgb(20, 21, 24), 4.);
                    line(dst, &[(2., 2.), (14., 14.)], INK, 1.6);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panel(transcript: Option<&str>) -> QuickPanel {
        QuickPanel {
            transcript: transcript.map(str::to_owned),
            ..QuickPanel::default()
        }
    }

    fn height(model: &QuickPanel) -> u32 {
        let mut fonts = crate::overlay::render::font_system();
        Popover::default()
            .render(
                model,
                HudStyle::Pill,
                PANEL_TEST,
                SCREEN_TEST,
                1.,
                &mut fonts,
            )
            .unwrap()
            .bounds
            .height
    }

    const SCREEN_TEST: Rect = Rect {
        x: 0,
        y: 0,
        width: 1440,
        height: 900,
    };
    const PANEL_TEST: Rect = Rect {
        x: 600,
        y: 40,
        width: 96,
        height: 96,
    };

    #[test]
    fn a_longer_utterance_adds_rows_and_every_line_is_drawn() {
        let plain = height(&panel(None));
        let short = height(&panel(Some("open the inbox")));
        let long = height(&panel(Some(
            "please open the calendar, move the meeting to four, and tell the team",
        )));
        assert!(short > plain, "a quote adds a row");
        assert!(long > short, "a wrapping quote adds rows");
    }

    #[test]
    fn the_panel_no_longer_offers_a_companion_position_picker() {
        // The companion always docks at the top right; the old anchor picker
        // is gone from the panel list and the choices sheet.
        let mut fonts = crate::overlay::render::font_system();
        let mut popover = Popover::default();
        let mut model = QuickPanel::default();
        model.settings.hud_anchor = crate::config::HudAnchor::BottomLeft;
        let main = popover
            .render(
                &model,
                HudStyle::Companion,
                PANEL_TEST,
                SCREEN_TEST,
                1.,
                &mut fonts,
            )
            .unwrap();
        assert!(
            !main.targets().any(|(_, t)| *t == PanelTarget::Anchor),
            "the companion position row must not be shown"
        );
        let mut sheet = Sheet {
            fonts: &mut fonts,
            locale: I18nCatalog::new(Locale::En),
            s: 1.,
            width: 336.,
            right: 320.,
            y: 0.,
            items: Vec::new(),
            gear: None,
        };
        sheet.choices(&model, &PanelTarget::Anchor, None);
        assert!(
            sheet.items.iter().all(|item| !matches!(
                &item.content,
                Content::Target(PanelTarget::Action(PanelAction::SetHudAnchor(_)), _)
            )),
            "no anchor choices may be offered"
        );
        assert_eq!(
            crate::config::HudAnchor::default(),
            crate::config::HudAnchor::TopRight
        );
    }

    #[test]
    fn the_quote_is_a_single_trimmed_summary() {
        assert_eq!(panel(Some("  hello \n")).transcript(), Some("hello"));
        assert_eq!(panel(Some("   ")).transcript(), None);
        let long = "字".repeat(400);
        assert_eq!(panel(Some(&long)).transcript().unwrap().chars().count(), 96);
    }

    fn model_panel() -> QuickPanel {
        use crate::config::{AppConfig, ProviderConfig, RoleRoute};
        let mut app = AppConfig::default();
        app.providers.insert(
            "alpha".into(),
            ProviderConfig {
                kind: "deepseek-chat".into(),
                ..Default::default()
            },
        );
        app.providers.insert(
            "whisper".into(),
            ProviderConfig {
                kind: "openai-transcribe".into(),
                model: Some("whisper-1".into()),
                ..Default::default()
            },
        );
        app.routing.brain = RoleRoute::WithModel {
            provider: "alpha".into(),
            model: "deepseek-reasoner".into(),
        };
        QuickPanel {
            settings: crate::daemon::RuntimeSettings {
                locale: Locale::En,
                ..Default::default()
            },
            models: crate::overlay::panel::models_from_config(&app),
            ..QuickPanel::default()
        }
    }

    #[test]
    fn the_main_list_offers_models_only_when_the_host_supplies_them() {
        let mut fonts = crate::overlay::render::font_system();
        let plain = Popover::default()
            .render(
                &QuickPanel::default(),
                HudStyle::Pill,
                PANEL_TEST,
                SCREEN_TEST,
                1.,
                &mut fonts,
            )
            .unwrap();
        assert!(plain.targets().all(|(_, t)| *t != PanelTarget::Models));

        let model = model_panel();
        let view = Popover::default()
            .render(
                &model,
                HudStyle::Pill,
                PANEL_TEST,
                SCREEN_TEST,
                1.,
                &mut fonts,
            )
            .unwrap();
        let models = view
            .targets()
            .find(|(_, t)| **t == PanelTarget::Models)
            .expect("Models row must be in the main list");
        assert!(models.0.width > 0 && models.0.height >= 36);
        // The value next to the row is the brain binding.
        assert_eq!(
            model.model_summary().as_deref(),
            Some("alpha / deepseek-reasoner")
        );
    }

    #[test]
    fn models_picker_lists_all_four_roles_and_steps_into_one() {
        let mut fonts = crate::overlay::render::font_system();
        let model = model_panel();
        let mut popover = Popover::default();
        let mut draw = |popover: &mut Popover, target: Option<PanelTarget>, offset: u32| {
            popover.picker = target.map(|t| (t, PANEL_TEST.y, offset));
            popover
                .render(
                    &model,
                    HudStyle::Pill,
                    PANEL_TEST,
                    SCREEN_TEST,
                    1.,
                    &mut fonts,
                )
                .unwrap()
        };
        // Step 1: role list.
        let roles = draw(&mut popover, Some(PanelTarget::Models), 0);
        let listed: Vec<_> = roles
            .targets()
            .filter_map(|(_, t)| match t {
                PanelTarget::Model(role) => Some(*role),
                _ => None,
            })
            .collect();
        assert_eq!(
            listed,
            [
                ModelRole::Brain,
                ModelRole::Motor,
                ModelRole::Verify,
                ModelRole::Speech
            ],
            "role list keeps the canonical order"
        );
        assert!(roles.targets().any(|(_, t)| *t == PanelTarget::Back));

        // Step 2: one role's candidate bindings.
        let brain = draw(&mut popover, Some(PanelTarget::Model(ModelRole::Brain)), 0);
        let offered: Vec<_> = brain
            .targets()
            .filter_map(|(_, t)| match t {
                PanelTarget::Action(PanelAction::SetModel(role, option)) => {
                    Some((*role, option.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            offered
                .iter()
                .map(|(r, o)| (*r, o.name.as_str()))
                .collect::<Vec<_>>(),
            [(ModelRole::Brain, "disabled"), (ModelRole::Brain, "alpha")]
        );
        // Selecting the bound provider keeps its model override so the
        // current entry stays marked.
        assert_eq!(
            offered[1].1.override_model.as_deref(),
            Some("deepseek-reasoner")
        );
        assert!(offered[0].1.override_model.is_none());
        // The role's own value is shown even without its picker open.
        let speech = draw(&mut popover, Some(PanelTarget::Model(ModelRole::Speech)), 0);
        let speech_options: Vec<_> = speech
            .targets()
            .filter_map(|(_, t)| match t {
                PanelTarget::Action(PanelAction::SetModel(_, option)) => Some(option.name.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(speech_options, ["disabled", "whisper"]);
    }

    #[test]
    fn back_from_a_role_returns_to_the_roles_then_to_the_main_offset() {
        let mut fonts = crate::overlay::render::font_system();
        let model = model_panel();
        let mut popover = Popover::default();
        let host = Rect {
            width: 336,
            height: 1500,
            x: 600,
            y: 0,
        };
        let mut draw = |popover: &mut Popover| {
            popover
                .render(&model, HudStyle::Pill, PANEL_TEST, host, 1., &mut fonts)
                .unwrap()
        };
        let main = draw(&mut popover);
        let row = main
            .targets()
            .find(|(_, t)| **t == PanelTarget::Models)
            .unwrap()
            .0;
        // Open the role list from the main sheet.
        let (changed, action) = popover.click(&main, row.x + 4, row.y + row.height as i32 / 2);
        assert!(changed && action.is_none());
        let roles = draw(&mut popover);
        // Step into one role.
        let role = roles
            .targets()
            .find(|(_, t)| **t == PanelTarget::Model(ModelRole::Brain))
            .unwrap()
            .0;
        let (changed, action) = popover.click(&roles, role.x + 4, role.y + role.height as i32 / 2);
        assert!(changed && action.is_none());
        let options = draw(&mut popover);
        assert!(
            options
                .targets()
                .any(|(_, t)| matches!(t, PanelTarget::Action(PanelAction::SetModel(..))))
        );
        // Back returns to the role list, not the main sheet.
        let back = options
            .targets()
            .find(|(_, t)| **t == PanelTarget::Back)
            .unwrap()
            .0;
        let (changed, action) =
            popover.click(&options, back.x + 4, back.y + back.height as i32 / 2);
        assert!(changed && action.is_none());
        let roles_again = draw(&mut popover);
        assert!(
            roles_again
                .targets()
                .any(|(_, t)| *t == PanelTarget::Model(ModelRole::Speech))
        );
        // Back again closes the picker and restores the main sheet.
        let back = roles_again
            .targets()
            .find(|(_, t)| **t == PanelTarget::Back)
            .unwrap()
            .0;
        let (changed, action) =
            popover.click(&roles_again, back.x + 4, back.y + back.height as i32 / 2);
        assert!(changed && action.is_none());
        let main_again = draw(&mut popover);
        assert!(main_again.targets().any(|(_, t)| *t == PanelTarget::Models));
        assert_eq!(main_again.pixels.data(), main.pixels.data());
    }
    #[test]
    fn paused_panel_offers_the_input_monitoring_settings_link_only_when_needed() {
        use crate::overlay::panel::PanelAction::OpenInputMonitoring;
        let mut fonts = crate::overlay::render::font_system();
        let mut model = QuickPanel {
            session_state: Some(SessionState::Paused),
            pause_error: Some("Physical input monitor unavailable: CGEventTapCreate".into()),
            permission_needed: true,
            ..QuickPanel::default()
        };
        model.settings.locale = Locale::En;
        let view = Popover::default()
            .render(
                &model,
                HudStyle::Pill,
                PANEL_TEST,
                SCREEN_TEST,
                1.,
                &mut fonts,
            )
            .unwrap();
        assert!(
            view.targets()
                .any(|(_, t)| *t == PanelTarget::Action(OpenInputMonitoring)),
            "paused-by-permission panel must link to Input Monitoring settings"
        );
        // Without the flag (ordinary pause) or outside Paused, the row is hidden.
        model.permission_needed = false;
        let view = Popover::default()
            .render(
                &model,
                HudStyle::Pill,
                PANEL_TEST,
                SCREEN_TEST,
                1.,
                &mut fonts,
            )
            .unwrap();
        assert!(
            view.targets()
                .all(|(_, t)| *t != PanelTarget::Action(OpenInputMonitoring))
        );
        model.permission_needed = true;
        model.session_state = Some(SessionState::Listening);
        let view = Popover::default()
            .render(
                &model,
                HudStyle::Pill,
                PANEL_TEST,
                SCREEN_TEST,
                1.,
                &mut fonts,
            )
            .unwrap();
        assert!(
            view.targets()
                .all(|(_, t)| *t != PanelTarget::Action(OpenInputMonitoring))
        );
        // The row is clickable: hit_test at its center yields the action.
        model.session_state = Some(SessionState::Paused);
        let view = Popover::default()
            .render(
                &model,
                HudStyle::Pill,
                PANEL_TEST,
                SCREEN_TEST,
                1.,
                &mut fonts,
            )
            .unwrap();
        let (rect, _) = view
            .targets()
            .find(|(_, t)| **t == PanelTarget::Action(OpenInputMonitoring))
            .expect("settings link target");
        assert_eq!(
            view.hit_test(rect.x + 4, rect.y + rect.height as i32 / 2),
            Some(OpenInputMonitoring)
        );
    }

    #[test]
    fn listening_status_icon_uses_the_shared_voice_glyph_with_orange_centre() {
        let mut fonts = crate::overlay::render::font_system();
        let model = QuickPanel {
            session_state: Some(SessionState::Listening),
            ..QuickPanel::default()
        };
        let view = Popover::default()
            .render(
                &model,
                HudStyle::Pill,
                PANEL_TEST,
                SCREEN_TEST,
                2.,
                &mut fonts,
            )
            .unwrap();
        let pixels = &view.pixels;
        let orange =
            |p: tiny_skia::PremultipliedColorU8| (p.red(), p.green(), p.blue()) == (255, 149, 0);
        let ink =
            |p: tiny_skia::PremultipliedColorU8| (p.red(), p.green(), p.blue()) == (244, 241, 234);
        let has_orange = pixels.pixels().iter().any(|p| orange(*p));
        let has_ink = pixels.pixels().iter().any(|p| ink(*p));
        assert!(
            has_orange,
            "listening glyph must keep its orange centre bar"
        );
        assert!(has_ink, "listening glyph must keep its ink side bars");
    }
}
