//! The local panel and tray may reveal a pending card, never authorize it.
use crate::{
    config::{HudAnchor, HudStyle, SkinId},
    control::{ActionPacing, ExecutionMode, SessionState},
    daemon::RuntimeSettings,
    desktop::Rect,
    i18n::{I18nCatalog, Locale, MsgKey},
};

mod models;
mod render;
pub use models::{ModelOption, ModelRole, RoleModels, builtin_key, is_builtin, models_from_config};
pub use render::render;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelAction {
    TogglePanel,
    /// Open the graphical settings window (Models, Speech, Permissions).
    OpenSettings,
    OpenConsole,
    Pause,
    Resume,
    Stop,
    ToggleMute,
    ResetSession,
    /// Clear every entry of the session log (the sheet's top-right button).
    ClearSessionLog,
    ShowAgentPermission,
    /// Open the System Settings pane for a permission the pause complains about.
    OpenInputMonitoring,
    SelectSkin(SkinId),
    SetLocale(Locale),
    SetHudStyle(HudStyle),
    SetHudAnchor(HudAnchor),
    /// Free HUD placement relative to the work area, from a drag.
    SetHudPosition(crate::config::HudPosition),
    SetMode(ExecutionMode),
    SetPacing(ActionPacing),
    /// Bind a role to a provider or built-in route, keeping the current model
    /// override when the chosen provider carries one.
    SetModel(ModelRole, ModelOption),
    StartRecording,
    StopRecording,
    ReplayHistory {
        session_id: uuid::Uuid,
        timestamp_ms: u64,
    },
    Quit,
}

/// Read-only view. No credentials, permission options, or desktop handles.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuickPanel {
    pub settings: RuntimeSettings,
    pub active_route: Option<String>,
    pub active_jobs: usize,
    pub permission_pending: bool,
    pub available_skins: Vec<SkinId>,
    pub last_trace: Option<(uuid::Uuid, u64)>,
    pub session_state: Option<SessionState>,
    /// Why the session paused, shown in the panel as the complete reason.
    pub pause_error: Option<String>,
    /// The pause names a missing OS permission; offer a direct settings link.
    pub permission_needed: bool,
    /// The last words the microphone heard, quoted under the status row.
    pub transcript: Option<String>,
    pub recording: crate::recording::RecordingStatus,
    pub watch: crate::daemon::WatchStatus,
    pub uplink_progress: Option<String>,
    /// Candidate bindings the panel can switch to, per role. Empty when the
    /// host has not supplied a configuration (previews and tests).
    pub models: Vec<RoleModels>,
    /// Typed (`text`) and spoken (`voice`) commands, oldest first, shown in
    /// the Session log sheet.
    pub session_log: Vec<crate::session_log::Entry>,
}

impl QuickPanel {
    fn state(&self) -> SessionState {
        self.session_state.unwrap_or(SessionState::Ready)
    }

    pub fn status_label(&self) -> &'static str {
        use MsgKey::*;
        I18nCatalog::new(self.settings.locale).text(match self.state() {
            SessionState::Ready => StatusReady,
            SessionState::Listening => StatusListening,
            SessionState::Running => StatusRunning,
            SessionState::Paused => StatusPausedShort,
            SessionState::Editing => StatusEditing,
            SessionState::Reviewing => StatusReviewing,
            SessionState::Terminated => StatusStopped,
        })
    }

    fn route(&self) -> &str {
        self.active_route
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| I18nCatalog::new(self.settings.locale).text(MsgKey::PanelRouteNone))
    }

    /// One trimmed line of the last utterance, trimmed again so the row never
    /// quotes a decision shortcut instead of the words.
    pub fn transcript(&self) -> Option<&str> {
        const SUMMARY: usize = 96;
        let text = self.transcript.as_deref()?.trim();
        if text.is_empty() {
            return None;
        }
        match text.char_indices().nth(SUMMARY) {
            Some((index, _)) => Some(&text[..index]),
            None => Some(text),
        }
    }

    fn jobs(&self) -> String {
        I18nCatalog::new(self.settings.locale)
            .text(MsgKey::PanelJobs)
            .replace("{count}", &self.active_jobs.to_string())
    }

    pub fn tray_tooltip(&self) -> String {
        let catalog = I18nCatalog::new(self.settings.locale);
        let mut parts = vec![self.status_label(), self.route()];
        let rec;
        // The tray shows the last thing said, so it never trails the HUD.
        if let Some(transcript) = self.transcript() {
            parts.push(transcript);
        }
        if self.recording.is_active() {
            rec = catalog
                .text(MsgKey::RecActive)
                .replace("{elapsed}", &self.recording.formatted_elapsed());
            parts.push(&rec);
        }
        if self.settings.muted {
            parts.push(catalog.text(MsgKey::StatusMicMuted));
        }
        let jobs;
        if self.active_jobs > 0 || self.permission_pending {
            jobs = self.jobs();
            parts.push(&jobs);
        }
        if self.state() == SessionState::Paused
            && let Some(error) = self
                .pause_error
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            parts.push(error);
        }
        parts.join(" · ")
    }

    fn replay_busy(&self) -> bool {
        self.permission_pending
            || !matches!(
                self.state(),
                SessionState::Ready | SessionState::Listening | SessionState::Paused
            )
    }

    pub fn replay_action(&self) -> Option<PanelAction> {
        let (session_id, timestamp_ms) = self.last_trace?;
        (!self.replay_busy()).then_some(PanelAction::ReplayHistory {
            session_id,
            timestamp_ms,
        })
    }
}

/// Navigation stays with the surface. Only Action crosses the command boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelTarget {
    /// The gear icon in the panel header opens the settings window.
    Settings,
    Mode,
    Pacing,
    Language,
    Skin,
    Anchor,
    Models,
    Model(ModelRole),
    /// The sheet listing typed and spoken commands, oldest first.
    SessionLog,
    Back,
    Action(PanelAction),
}

pub struct PanelView {
    pub pixels: tiny_skia::Pixmap,
    /// Desktop coordinates in physical pixels, including the monitor offset.
    pub bounds: Rect,
    pub radius_px: u32,
    hits: Vec<(Rect, PanelTarget)>,
    scroll: Option<Scrollbar>,
}

impl PanelView {
    /// Only visible, enabled targets in local pixel coordinates.
    pub fn targets(&self) -> impl Iterator<Item = (Rect, &PanelTarget)> {
        self.hits.iter().map(|(rect, target)| (*rect, target))
    }

    fn target_at(&self, x: i32, y: i32) -> Option<&PanelTarget> {
        self.targets()
            .find(|(rect, _)| rect.contains(x, y))
            .map(|(_, target)| target)
    }

    pub fn hit_test(&self, x: i32, y: i32) -> Option<PanelAction> {
        match self.target_at(x, y)? {
            PanelTarget::Action(action) => Some(action.clone()),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
struct Scrollbar {
    track: Rect,
    thumb: Rect,
    max: u32,
    step: u32,
}

impl Scrollbar {
    fn offset(self, top: i32) -> u32 {
        let range = (self.track.height - self.thumb.height).max(1);
        let dy = top.saturating_sub(self.track.y).clamp(0, range as i32);
        (dy as f32 / range as f32 * self.max as f32).round() as u32
    }
}

#[derive(Default)]
pub(super) struct Popover {
    // In a picker, retain the main sheet's top edge and scroll position.
    picker: Option<(PanelTarget, i32, u32)>,
    offset: u32,
    hovered: Option<PanelTarget>,
    dragging: Option<(Scrollbar, i32)>,
    pub skin_notice: Option<MsgKey>,
    pub last_visible: HudStyle,
    cache: Option<cosmic_text::SwashCache>,
}

impl Popover {
    pub fn reset(&mut self) {
        self.picker = None;
        self.offset = 0;
        self.hovered = None;
        self.dragging = None;
    }

    /// Return whether the view changed and, on commit, the single host command.
    pub fn click(&mut self, view: &PanelView, x: i32, y: i32) -> (bool, Option<PanelAction>) {
        if let Some(bar) = view.scroll.filter(|b| b.track.contains(x, y)) {
            let grab = if bar.thumb.contains(x, y) {
                y - bar.thumb.y
            } else {
                bar.thumb.height as i32 / 2
            };
            self.dragging = Some((bar, grab));
            return (self.drag(y, false), None);
        }
        let Some(target) = view.target_at(x, y) else {
            return (false, None);
        };
        self.hovered = None;
        self.dragging = None;
        // The header gear opens the settings window and closes the panel;
        // it never steps into a picker view.
        if *target == PanelTarget::Settings {
            self.picker = None;
            return (true, Some(PanelAction::OpenSettings));
        }
        let previous = self.picker.take();
        match target {
            PanelTarget::Action(command) => {
                if previous.is_some() && matches!(command, PanelAction::ClearSessionLog) {
                    // Clearing redraws the same sheet instead of closing it.
                    self.picker = previous;
                } else if let Some((_, _, main_offset)) = previous {
                    // Closing a picker returns to the main sheet's scroll position.
                    self.offset = main_offset;
                }
            }
            PanelTarget::Back => {
                if let Some((PanelTarget::Model(_), y, main_offset)) = previous {
                    // Stepping back from a role's bindings returns to the role list.
                    self.picker = Some((PanelTarget::Models, y, main_offset));
                    self.offset = 0;
                } else if let Some((_, _, main_offset)) = previous {
                    self.offset = main_offset;
                }
            }
            _ => {
                // The stored offset always belongs to the main sheet, so a
                // nested picker can close straight back to it.
                let (y, main_offset) = match previous {
                    Some((_, y, main_offset)) => (y, main_offset),
                    None => (view.bounds.y, self.offset),
                };
                self.picker = Some((target.clone(), y, main_offset));
                self.offset = 0;
            }
        }
        let command = match target {
            PanelTarget::Action(command) => Some(command.clone()),
            _ => None,
        };
        (true, command)
    }

    pub fn hover(&mut self, view: &PanelView, point: Option<(i32, i32)>) -> bool {
        let next = point.and_then(|(x, y)| view.target_at(x, y)).cloned();
        if self.hovered == next || self.dragging.is_some() {
            return false;
        }
        self.hovered = next;
        true
    }

    pub fn scroll(&mut self, view: &PanelView, rows: i32) -> bool {
        let Some(bar) = view.scroll else {
            return false;
        };
        let next = self
            .offset
            .saturating_add_signed(rows.saturating_mul(bar.step as i32));
        self.set_offset(next.min(bar.max))
    }

    pub fn drag(&mut self, y: i32, end: bool) -> bool {
        let Some((bar, grab)) = self.dragging else {
            return false;
        };
        if end {
            self.dragging = None;
        }
        self.set_offset(bar.offset(y.saturating_sub(grab)))
    }

    fn set_offset(&mut self, offset: u32) -> bool {
        if self.offset == offset {
            return false;
        }
        self.offset = offset;
        self.hovered = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::render::font_system;
    use PanelAction::*;
    use PanelTarget::*;

    const SCREEN: Rect = Rect {
        x: -1920,
        y: 40,
        width: 1920,
        height: 1200,
    };
    const PILL: Rect = Rect {
        x: -1079,
        y: 58,
        width: 238,
        height: 44,
    };

    fn target(view: &PanelView, which: PanelTarget) -> Rect {
        view.targets()
            .find(|(_, hit)| **hit == which)
            .unwrap_or_else(|| panic!("missing {which:?}"))
            .0
    }

    fn activate(
        popover: &mut Popover,
        view: &PanelView,
        which: PanelTarget,
    ) -> Option<PanelAction> {
        let r = target(view, which);
        let (changed, action) =
            popover.click(view, r.x + r.width as i32 - 1, r.y + r.height as i32 / 2);
        assert!(changed);
        action
    }

    #[test]
    fn session_and_tray_share_the_busy_gate_and_exact_trace() {
        let session_id = uuid::Uuid::from_u128(39);
        let mut model = QuickPanel {
            active_route: Some("local / voice".into()),
            active_jobs: 2,
            last_trace: Some((session_id, 77)),
            ..Default::default()
        };
        let replay = ReplayHistory {
            session_id,
            timestamp_ms: 77,
        };
        let mut fonts = font_system();
        for locale in Locale::ALL {
            model.settings.locale = locale;
            model.settings.muted = true;
            model.session_state = Some(SessionState::Listening);
            let view = render(&model, locale, PILL, SCREEN, 1., &mut fonts).unwrap();
            assert_eq!(model.replay_action(), Some(replay.clone()));
            assert_eq!(
                activate(&mut Popover::default(), &view, Action(replay.clone())),
                Some(replay.clone())
            );
            let catalog = I18nCatalog::new(locale);
            let tooltip = model.tray_tooltip();
            for part in [
                catalog.text(MsgKey::StatusListening),
                catalog.text(MsgKey::StatusMicMuted),
                "local / voice",
                &model.jobs(),
            ] {
                assert!(tooltip.contains(part));
            }
        }

        model.session_state = Some(SessionState::Running);
        assert!(model.replay_action().is_none());
        model.session_state = Some(SessionState::Paused);
        model.permission_pending = true;
        let view = render(&model, Locale::En, PILL, SCREEN, 1., &mut fonts).unwrap();
        assert!(model.replay_action().is_none());
        assert!(view.targets().all(|(_, t)| t != &Action(replay.clone())));
        for cmd in [Resume, ToggleMute, ShowAgentPermission, OpenConsole, Quit] {
            assert_eq!(
                activate(&mut Popover::default(), &view, Action(cmd.clone())),
                Some(cmd)
            );
        }
        // Stop belongs to the HUD pill, not this panel.
        assert!(view.targets().all(|(_, t)| t != &Action(Stop)));
        // The corner where the ACP count used to sit is now the settings
        // gear: clicking it opens the settings window, never Stop.
        let (gear, _) = view
            .targets()
            .find(|(_, t)| **t == PanelTarget::Settings)
            .expect("settings gear");
        let mut probe = Popover::default();
        let (_, action) = probe.click(
            &view,
            gear.x + gear.width as i32 / 2,
            gear.y + gear.height as i32 / 2,
        );
        assert_eq!(action, Some(PanelAction::OpenSettings));
        assert_ne!(view.hit_test(view.bounds.width as i32 - 42, 24), Some(Stop));
    }

    #[test]
    fn header_gear_replaces_the_acp_counter_and_opens_settings_without_a_picker() {
        let mut fonts = font_system();
        let model = QuickPanel {
            active_jobs: 0,
            ..QuickPanel::default()
        };
        let view = render(&model, Locale::En, PILL, SCREEN, 1., &mut fonts).unwrap();
        let (rect, _) = view
            .targets()
            .find(|(_, t)| **t == PanelTarget::Settings)
            .expect("gear target");
        let mut popover = Popover::default();
        let (changed, action) = popover.click(
            &view,
            rect.x + rect.width as i32 / 2,
            rect.y + rect.height as i32 / 2,
        );
        assert!(changed);
        assert_eq!(action, Some(PanelAction::OpenSettings));
        let again = popover
            .render(&model, HudStyle::Pill, PILL, SCREEN, 1., &mut fonts)
            .unwrap();
        assert!(again.targets().any(|(_, t)| *t == PanelTarget::Settings));
        assert!(again.targets().all(|(_, t)| *t != PanelTarget::Back));
    }

    #[test]
    fn picking_is_local_until_one_exact_choice_and_does_not_assume_an_ack() {
        let mut fonts = font_system();
        let mut panel = Popover::default();
        let mut model = QuickPanel::default();
        model.settings.hud_style = HudStyle::Companion;
        let skin: SkinId = "reef".parse().unwrap();
        model.available_skins = vec![SkinId::default(), skin.clone()];
        let anchor = Rect {
            x: -76,
            y: 60,
            width: 56,
            height: 56,
        };
        let mut draw = |popup: &mut Popover, model: &QuickPanel| {
            popup
                .render(model, HudStyle::Companion, anchor, SCREEN, 1., &mut fonts)
                .unwrap()
        };
        for (picker, commands) in [
            (
                Mode,
                vec![
                    SetMode(ExecutionMode::Guide),
                    SetMode(ExecutionMode::DryRun),
                    SetMode(ExecutionMode::StepConfirm),
                    SetMode(ExecutionMode::Standard),
                ],
            ),
            (
                Pacing,
                vec![
                    SetPacing(ActionPacing::Calm),
                    SetPacing(ActionPacing::Standard),
                    SetPacing(ActionPacing::Fast),
                ],
            ),
            (Language, Locale::ALL.into_iter().map(SetLocale).collect()),
            (Skin, vec![SelectSkin(SkinId::default()), SelectSkin(skin)]),
        ] {
            let main = draw(&mut panel, &model);
            assert!(main.bounds.x + main.bounds.width as i32 <= anchor.x - 8);
            assert!(activate(&mut panel, &main, picker).is_none());
            let choices = draw(&mut panel, &model);
            assert_eq!(choices.bounds.y, main.bounds.y);
            let shown: Vec<_> = choices
                .targets()
                .filter_map(|(_, t)| match t {
                    Action(cmd) => Some(cmd.clone()),
                    _ => None,
                })
                .collect();
            assert_eq!(shown, commands);
            model.settings.locale = if model.settings.locale == Locale::En {
                Locale::ZhCn
            } else {
                Locale::En
            };
            let translated = draw(&mut panel, &model);
            assert_ne!(choices.pixels.data(), translated.pixels.data());
            let cmd = commands.last().unwrap().clone();
            assert_eq!(
                activate(&mut panel, &translated, Action(cmd.clone())),
                Some(cmd)
            );
            let returned = draw(&mut panel, &model);
            assert!(returned.targets().any(|(_, t)| t == &Mode));
            assert_eq!(model.settings.skin, SkinId::default());
        }
    }

    #[test]
    fn paused_reason_is_rendered_only_while_paused_and_reaches_the_tooltip() {
        let mut fonts = font_system();
        let mut panel = Popover::default();
        let reason = "Model transport failed: HTTP request failed (timed out)";
        let mut model = QuickPanel {
            session_state: Some(SessionState::Paused),
            pause_error: Some(reason.into()),
            ..Default::default()
        };
        let plain = QuickPanel {
            session_state: Some(SessionState::Paused),
            ..Default::default()
        };
        let detailed = panel
            .render(&model, HudStyle::Pill, PILL, SCREEN, 1., &mut fonts)
            .unwrap();
        let plain_view = Popover::default()
            .render(&plain, HudStyle::Pill, PILL, SCREEN, 1., &mut fonts)
            .unwrap();
        assert!(detailed.bounds.height > plain_view.bounds.height);
        assert!(model.tray_tooltip().contains(reason));
        for state in [
            SessionState::Ready,
            SessionState::Listening,
            SessionState::Running,
            SessionState::Terminated,
        ] {
            model.session_state = Some(state);
            let hidden = Popover::default()
                .render(&model, HudStyle::Pill, PILL, SCREEN, 1., &mut fonts)
                .unwrap();
            assert_eq!(hidden.bounds.height, plain_view.bounds.height, "{state:?}");
            assert!(!model.tray_tooltip().contains(reason), "{state:?}");
        }
        model.session_state = Some(SessionState::Paused);
        model.pause_error = Some("   ".into());
        let blank = Popover::default()
            .render(&model, HudStyle::Pill, PILL, SCREEN, 1., &mut fonts)
            .unwrap();
        assert_eq!(blank.bounds.height, plain_view.bounds.height);
        assert!(!model.tray_tooltip().contains("   "));
    }

    #[test]
    fn clipped_picker_scrolls_by_wheel_and_thumb_and_back_restores_the_main_offset() {
        let mut fonts = font_system();
        let mut panel = Popover::default();
        let mut model = QuickPanel::default();
        model.settings.hud_style = HudStyle::Companion;
        model.available_skins = (0..64)
            .map(|n| format!("pack{n:02}").parse().unwrap())
            .collect();
        let last = Action(SelectSkin(model.available_skins.last().unwrap().clone()));
        let host = Rect {
            width: 280,
            height: 360,
            ..SCREEN
        };
        let anchor = Rect {
            x: host.x + 20,
            y: host.y + 20,
            width: 56,
            height: 56,
        };
        let mut draw = |panel: &mut Popover| {
            panel
                .render(&model, HudStyle::Companion, anchor, host, 1., &mut fonts)
                .unwrap()
        };
        let first = draw(&mut panel);
        let pause = target(&first, Action(Pause));
        assert!(panel.scroll(&first, 3));
        let scrolled = draw(&mut panel);
        assert_eq!(pause, target(&scrolled, Action(Pause)));
        let old = panel.offset;
        assert!(activate(&mut panel, &scrolled, Skin).is_none());
        let choices = draw(&mut panel);
        assert!(choices.targets().all(|(_, t)| *t != last));
        let bar = choices.scroll.unwrap();
        let grab = bar.thumb.y + 6;
        assert_eq!(panel.click(&choices, bar.thumb.x + 2, grab).1, None);
        assert!(panel.drag(bar.track.y + bar.track.height as i32, true));
        let end = draw(&mut panel);
        let end_bar = end.scroll.unwrap();
        assert_eq!(
            end_bar.thumb.y + end_bar.thumb.height as i32,
            end_bar.track.y + end_bar.track.height as i32
        );
        let hit = target(&end, last);
        assert!(hit.y + hit.height as i32 <= end_bar.track.y + end_bar.track.height as i32);
        assert!(activate(&mut panel, &end, Back).is_none());
        assert_eq!(panel.offset, old);
        assert_eq!(draw(&mut panel).pixels.data(), scrolled.pixels.data());
    }

    #[test]
    fn header_no_longer_repeats_the_active_model() {
        // The top model/route line is gone: active_route must not change the
        // header pixels, while the Models row below still carries the model.
        let mut fonts = font_system();
        let plain = QuickPanel::default();
        let with_route = QuickPanel {
            active_route: Some("Studio / deepseek-reasoner".into()),
            ..Default::default()
        };
        let a = render(&plain, Locale::En, PILL, SCREEN, 1., &mut fonts).unwrap();
        let b = render(&with_route, Locale::En, PILL, SCREEN, 1., &mut fonts).unwrap();
        assert_eq!(a.bounds, b.bounds);
        assert!(
            a.pixels.data() == b.pixels.data(),
            "the header must not render the active route/model"
        );
        // The route still reaches the tray tooltip, just not the panel header.
        assert!(
            with_route
                .tray_tooltip()
                .contains("Studio / deepseek-reasoner")
        );
    }

    #[test]
    fn scaled_views_stay_on_the_work_area_and_hit_only_visible_controls() {
        let mut fonts = font_system();
        let model = QuickPanel {
            active_route: Some("model".repeat(100)),
            ..Default::default()
        };
        for locale in Locale::ALL {
            for scale in [0.5, 1., 1.5, 2., 3.] {
                let view = render(&model, locale, PILL, SCREEN, scale, &mut fonts).unwrap();
                let b = view.bounds;
                assert!(SCREEN.contains(b.x, b.y));
                assert!(SCREEN.contains(b.x + b.width as i32 - 1, b.y + b.height as i32 - 1));
                assert_eq!(
                    b.y,
                    PILL.y + PILL.height as i32 + (8. * scale).round() as i32
                );
                assert_eq!(view.pixels.pixel(0, 0).unwrap().alpha(), 0);
                assert_eq!(view.pixels.pixel(b.width / 2, 0).unwrap().alpha(), 255);
                assert_eq!(
                    view.pixels
                        .pixel(b.width / 2, (5. * scale) as u32)
                        .unwrap()
                        .alpha(),
                    245
                );
                assert!(
                    view.targets()
                        .all(|(_, t)| !matches!(t, Skin | Action(ReplayHistory { .. })))
                );
                let pause = target(&view, Action(Pause));
                assert!(view.hit_test(pause.x - 1, pause.y).is_none());
                assert_eq!(view.hit_test(pause.x, pause.y), Some(Pause));
                assert_eq!(view.hit_test(pause.x + pause.width as i32, pause.y), None);
                if locale == Locale::En && scale == 1. {
                    assert_eq!(b.width, 336);
                    // The companion-position row was removed, so the nominal
                    // panel is one row shorter than it used to be (406 px).
                    assert!(b.height >= 406);
                }
            }
        }
    }
}
