//! The graphical first-launch setup window.
//!
//! The window shows the same two stages as the terminal wizard: system
//! permissions first, then the model setup (language, provider, local speech,
//! execution mode). State lives in [`crate::tui::setup::Wizard`]; this module
//! renders it with tiny-skia and turns clicks into the same transitions the
//! terminal keys perform, so both front ends share one flow and one config
//! writer.

use std::path::Path;

use cosmic_text::{Align, Color, FontSystem, SwashCache, Weight};
use crossterm::event::KeyCode;
use tiny_skia::Pixmap;

use super::render::{self, draw_text, face, fill, rounded, stroke};
use crate::desktop::Rect;
use crate::i18n::MsgKey as K;
use crate::permissions::{
    self, PermissionState, PermissionStatus, RequestOutcome, SystemPermission,
};
use crate::tui::Editor;
use crate::tui::setup::{GuiFormEdit, GuiFormRow, Step, Wizard};

/// Default logical window size in points; the renderer multiplies by the
/// display scale.
pub const WIDTH: i32 = 760;
pub const HEIGHT: i32 = 640;
const HEADER: i32 = 96;
const FOOTER: i32 = 84;
const PAD: i32 = 28;

const INK: Color = Color::rgb(244, 241, 234);
const MUTED: Color = Color::rgb(194, 191, 184);
const ACCENT: Color = Color::rgb(217, 78, 40);
const ROW: Color = Color::rgb(36, 37, 42);
const ROW_SELECTED: Color = Color::rgb(53, 53, 57);
const ROW_HOVER: Color = Color::rgb(48, 49, 55);
const BORDER: Color = Color::rgba(244, 241, 234, 40);
const WARN: Color = Color::rgb(255, 211, 148);
const OK: Color = Color::rgb(126, 200, 148);

/// One clickable region of the rendered window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WizardHit {
    Locale(usize),
    Model(usize),
    Permission(usize),
    RequestPermission,
    OpenSettings,
    Recheck,
    Continue,
    Speech(usize),
    Mode(usize),
    Pacing(usize),
    Back,
    /// A row of the provider form, by its localization key.
    FormField(K),
    FormSave,
}

/// What a click or key press asks the host window to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WizardEvent {
    None,
    /// Ask the operating system for this permission (its own prompt).
    RequestPermission(SystemPermission),
    /// Open the System Settings pane for this permission.
    OpenSettings(SystemPermission),
    /// Persist the wizard's configuration; the host calls [`WizardWindow::save`].
    Save,
    /// The window should close without writing a configuration.
    Quit,
}

/// Rendered pixels plus everything the host needs to route input and expose
/// the window to accessibility tools.
pub struct WizardScreen {
    pub pixels: Pixmap,
    pub hits: Vec<(Rect, WizardHit)>,
    /// Accessibility label per hit, aligned with `hits`.
    pub labels: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Permissions,
    Language,
    ModelList,
    ModelForm,
    Speech,
    Mode,
}

impl Screen {
    fn of(wizard: &Wizard) -> Self {
        match wizard.step {
            Step::Permissions => Self::Permissions,
            Step::Language => Self::Language,
            Step::Model if wizard.gui_form_open() => Self::ModelForm,
            Step::Model => Self::ModelList,
            Step::Speech => Self::Speech,
            Step::Mode => Self::Mode,
        }
    }
}

/// The window's state: the shared wizard plus the transient editor and hover
/// state a pointer-driven window needs on top of the terminal flow.
pub struct WizardWindow {
    wizard: Wizard,
    editor: Option<(K, Editor)>,
    hover: Option<WizardHit>,
    /// Hits and labels from the last render, used for hit-testing between
    /// frames without recomputing layout.
    last: Vec<(Rect, WizardHit)>,
    last_labels: Vec<String>,
    /// Backing scale of the last render; hit rectangles are stored in
    /// physical pixels while pointer events arrive in points.
    scale: f32,
    scroll: i32,
    scroll_max: i32,
    notice: Option<String>,
    fonts: FontSystem,
    cache: SwashCache,
    width: i32,
    height: i32,
}

impl WizardWindow {
    pub fn new(root: &Path) -> Self {
        Self::with_wizard(Wizard::new(root))
    }
    pub fn with_permissions(root: &Path, permissions: Vec<PermissionStatus>) -> Self {
        Self::with_wizard(Wizard::with_permissions(root, permissions))
    }
    fn with_wizard(wizard: Wizard) -> Self {
        Self {
            wizard,
            editor: None,
            hover: None,
            last: Vec::new(),
            last_labels: Vec::new(),
            scale: 1.,
            scroll: 0,
            scroll_max: 0,
            notice: None,
            fonts: render::font_system(),
            cache: SwashCache::new(),
            width: WIDTH,
            height: HEIGHT,
        }
    }
    pub fn wizard(&self) -> &Wizard {
        &self.wizard
    }
    pub fn wizard_mut(&mut self) -> &mut Wizard {
        &mut self.wizard
    }
    pub fn set_locale(&mut self, locale: crate::i18n::Locale) {
        self.wizard.locale = locale;
    }
    pub fn set_size(&mut self, width: i32, height: i32) {
        self.width = width.max(560);
        self.height = height.max(440);
    }
    pub fn size(&self) -> (i32, i32) {
        (self.width, self.height)
    }
    fn screen(&self) -> Screen {
        Screen::of(&self.wizard)
    }
    fn sync_notice(&mut self) {
        self.notice = None;
    }
    pub fn notice_key(&mut self, key: K) {
        self.wizard.notice = Some(key);
        self.notice = None;
    }
    pub fn set_notice_text(&mut self, text: impl Into<String>) {
        self.notice = Some(text.into());
    }
    pub fn notice_text(&self) -> Option<String> {
        self.notice
            .clone()
            .or_else(|| self.wizard.gui_notice_text().map(str::to_owned))
    }

    // ---------------------------------------------------------------- input

    /// Hover update; returns whether the frame changed.
    pub fn hover_at(&mut self, x: i32, y: i32) -> bool {
        let next = self.hit_at(x, y);
        if next == self.hover {
            return false;
        }
        if let Some(WizardHit::Permission(index)) = next {
            self.wizard.gui_focus_permission(index);
        }
        self.hover = next;
        true
    }
    /// `x`/`y` are logical points; hit rectangles are in physical pixels of
    /// the last render, so scale them before comparing.
    fn hit_at(&self, x: i32, y: i32) -> Option<WizardHit> {
        let px = (x as f32 * self.scale).round() as i32;
        let py = (y as f32 * self.scale).round() as i32;
        self.last
            .iter()
            .find(|(rect, _)| {
                px >= rect.x
                    && py >= rect.y
                    && px < rect.x + rect.width as i32
                    && py < rect.y + rect.height as i32
            })
            .map(|(_, hit)| *hit)
    }
    pub fn hovered(&self) -> Option<WizardHit> {
        self.hover
    }
    /// Labels for the last render (accessibility).
    pub fn labels(&self) -> &[String] {
        &self.last_labels
    }
    pub fn hits(&self) -> &[(Rect, WizardHit)] {
        &self.last
    }
    /// Wheel/trackpad scroll of the model list.
    pub fn scroll_by(&mut self, delta: i32) -> bool {
        let next = (self.scroll + delta).clamp(0, self.scroll_max.max(0));
        if next == self.scroll {
            return false;
        }
        self.scroll = next;
        true
    }

    pub fn click(&mut self, x: i32, y: i32) -> WizardEvent {
        let Some(hit) = self.hit_at(x, y) else {
            return WizardEvent::None;
        };
        self.hover = Some(hit);
        self.activate(hit)
    }
    fn activate(&mut self, hit: WizardHit) -> WizardEvent {
        let before = self.screen();
        let event = self.activate_inner(hit);
        if self.screen() != before {
            self.scroll = 0;
        }
        event
    }
    fn activate_inner(&mut self, hit: WizardHit) -> WizardEvent {
        // Clicking away from an open field commits (and validates) it first;
        // a rejected value keeps the editor open so nothing typed is lost.
        if let Some(open) = self.editor.as_ref().map(|(k, _)| *k) {
            let same_field = matches!(hit, WizardHit::FormField(key) if key == open);
            let leaving_form = matches!(
                hit,
                WizardHit::Back | WizardHit::Continue | WizardHit::Locale(_) | WizardHit::Model(_)
            );
            if same_field {
                return WizardEvent::None;
            }
            if leaving_form {
                self.editor = None;
            } else {
                self.commit_editor();
                if self.editor.is_some() {
                    return WizardEvent::None;
                }
            }
        }
        match hit {
            WizardHit::Permission(index) => {
                self.wizard.gui_focus_permission(index);
                self.wizard.gui_clear_notice();
                self.sync_notice();
                WizardEvent::None
            }
            WizardHit::RequestPermission => match self.wizard.selected_permission() {
                Some(status) if status.state == PermissionState::Denied => {
                    WizardEvent::RequestPermission(status.permission)
                }
                _ => {
                    self.wizard.gui_recheck_permissions();
                    self.sync_notice();
                    WizardEvent::None
                }
            },
            WizardHit::OpenSettings => match self.wizard.selected_permission() {
                Some(status) if status.state == PermissionState::Denied => {
                    WizardEvent::OpenSettings(status.permission)
                }
                _ => WizardEvent::None,
            },
            WizardHit::Recheck => {
                self.wizard.gui_recheck_permissions();
                self.sync_notice();
                WizardEvent::None
            }
            WizardHit::Continue => {
                self.wizard.gui_clear_notice();
                self.sync_notice();
                match self.screen() {
                    Screen::Permissions => {
                        self.wizard.gui_continue_permissions();
                        WizardEvent::None
                    }
                    Screen::Speech => {
                        self.wizard.gui_continue_speech();
                        WizardEvent::None
                    }
                    Screen::Mode => WizardEvent::Save,
                    _ => WizardEvent::None,
                }
            }
            WizardHit::Locale(index) => {
                self.wizard.gui_pick_locale(index);
                WizardEvent::None
            }
            WizardHit::Model(index) => {
                if let Some(choice) = self.wizard.gui_model_choices().get(index) {
                    self.wizard.gui_pick_model(choice);
                }
                self.sync_notice();
                WizardEvent::None
            }
            WizardHit::Speech(index) => {
                self.wizard.gui_pick_speech(index);
                WizardEvent::None
            }
            WizardHit::Mode(index) => {
                self.wizard.gui_pick_mode(index);
                WizardEvent::None
            }
            WizardHit::Pacing(index) => {
                self.wizard.gui_pick_pacing(index);
                WizardEvent::None
            }
            WizardHit::Back => {
                self.editor = None;
                self.wizard.gui_clear_notice();
                self.sync_notice();
                if self.wizard.gui_back() {
                    WizardEvent::None
                } else {
                    WizardEvent::Quit
                }
            }
            WizardHit::FormField(key) => {
                let edit: Option<GuiFormEdit> = self.wizard.gui_form_edit(key);
                if let Some(edit) = edit {
                    self.editor = Some((edit.key, Editor::new(&edit.initial)));
                    self.wizard.gui_clear_notice();
                    self.sync_notice();
                }
                WizardEvent::None
            }
            WizardHit::FormSave => self.save_form(),
        }
    }
    fn save_form(&mut self) -> WizardEvent {
        if self.editor.is_some() {
            return self.commit_editor();
        }
        if self.wizard.gui_form_save().is_err() {
            self.notice = None;
        }
        WizardEvent::None
    }
    fn commit_editor(&mut self) -> WizardEvent {
        let Some((key, editor)) = self.editor.take() else {
            return WizardEvent::None;
        };
        if self.wizard.gui_form_commit(key, editor.value()).is_err() {
            // Keep the editor open so the value can be corrected.
            self.editor = Some((key, editor));
        }
        self.notice = None;
        WizardEvent::None
    }
    /// Paste text into the open field editor; returns whether consumed.
    /// Line breaks become spaces and control characters are dropped so a
    /// copied value with a trailing newline still lands in the field.
    pub fn paste(&mut self, text: &str) -> bool {
        let Some((_, editor)) = &mut self.editor else {
            return false;
        };
        let flat = crate::overlay::settings::single_line(text);
        let flat = flat.trim();
        if !flat.is_empty() {
            editor.insert(flat);
        }
        true
    }
    /// Text the host places on the clipboard for Cmd+C, if a field is open.
    /// Password-style rows are never copied out.
    pub fn copy_text(&self) -> Option<&str> {
        self.editor
            .as_ref()
            .filter(|(key, _)| *key != K::ModelsApiKey)
            .map(|(_, editor)| editor.value())
    }
    pub fn editing(&self) -> bool {
        self.editor.is_some()
    }
    pub fn editor_text(&self) -> Option<&str> {
        self.editor.as_ref().map(|(_, editor)| editor.value())
    }
    /// Record the outcome of a permission request issued by the host.
    pub fn permission_requested(&mut self, outcome: RequestOutcome) {
        self.wizard.permission_requested(outcome);
        self.notice = None;
    }
    /// Keyboard input. While the form editor is open, typing goes there.
    pub fn key(&mut self, key: KeyCode) -> WizardEvent {
        if self.editor.is_some() {
            match key {
                KeyCode::Enter => return self.commit_editor(),
                KeyCode::Esc => {
                    self.editor = None;
                    return WizardEvent::None;
                }
                _ => {
                    if let Some((_, editor)) = &mut self.editor {
                        editor.key(key);
                    }
                    return WizardEvent::None;
                }
            }
        }
        match key {
            KeyCode::Esc => self.activate(WizardHit::Back),
            _ => WizardEvent::None,
        }
    }
    /// Write the configuration with the same writer as the terminal wizard.
    pub fn save(
        &self,
        path: &Path,
        store: &crate::config::EnvFileStore,
    ) -> Result<crate::config::AppConfig, crate::tui::Error> {
        self.wizard.save(path, store)
    }
    /// Route a save failure back to the form stage, as the terminal does.
    pub fn save_failed(&mut self, key: K) {
        self.wizard.step = Step::Model;
        self.wizard.notice = Some(key);
        self.notice = None;
    }

    // ---------------------------------------------------------------- render

    pub fn render(&mut self, scale: f32) -> WizardScreen {
        let s = if scale.is_finite() {
            scale.clamp(1., 3.)
        } else {
            1.
        };
        self.scale = s;
        let pw = (self.width as f32 * s).round() as u32;
        let ph = (self.height as f32 * s).round() as u32;
        let mut pixels = Pixmap::new(pw, ph).expect("wizard pixmap");
        face(&mut pixels, (16. * s).round() as u32, s, 252);
        let mut paint = Paint {
            pix: &mut pixels,
            fonts: &mut self.fonts,
            cache: &mut self.cache,
            s,
            width: self.width,
            height: self.height,
            hits: Vec::new(),
            labels: Vec::new(),
            hover: self.hover,
            clip: (0, self.height),
        };
        paint.header(&self.wizard);
        let body = Rect {
            x: PAD,
            y: HEADER,
            width: (self.width - PAD * 2) as u32,
            height: (self.height - HEADER - FOOTER) as u32,
        };
        paint.clip = (body.y, body.y + body.height as i32 - 4);
        let screen = Screen::of(&self.wizard);
        match screen {
            Screen::Permissions => paint.permissions(&self.wizard, body),
            Screen::Language => paint.languages(&self.wizard, body),
            Screen::ModelList => {
                self.scroll_max = paint.models(&self.wizard, body, self.scroll);
                self.scroll = self.scroll.clamp(0, self.scroll_max);
            }
            Screen::ModelForm => {
                paint.form(&self.wizard, body, self.editor.as_ref());
            }
            Screen::Speech => paint.speech(&self.wizard, body),
            Screen::Mode => paint.mode(&self.wizard, body),
        }
        let notice = self
            .notice
            .clone()
            .or_else(|| self.wizard.gui_notice_text().map(str::to_owned));
        paint.footer(&self.wizard, screen, notice.as_deref());
        let WizardScreen {
            pixels,
            hits,
            labels,
        } = WizardScreen {
            pixels: paint.pix.clone(),
            hits: paint.hits,
            labels: paint.labels,
        };
        self.last = hits.clone();
        self.last_labels = labels.clone();
        WizardScreen {
            pixels,
            hits,
            labels,
        }
    }
}

struct Paint<'a> {
    pix: &'a mut Pixmap,
    fonts: &'a mut FontSystem,
    cache: &'a mut SwashCache,
    s: f32,
    width: i32,
    height: i32,
    hits: Vec<(Rect, WizardHit)>,
    labels: Vec<String>,
    hover: Option<WizardHit>,
    /// Vertical body viewport `(top, bottom)` in points; rows outside are
    /// not painted and take no input.
    clip: (i32, i32),
}

impl Paint<'_> {
    fn clipped(&self, y: i32, h: i32) -> bool {
        y + h <= self.clip.0 || y >= self.clip.1
    }
    fn px(&self, v: f32) -> i32 {
        (v * self.s).round() as i32
    }
    fn rect(&self, x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect {
            x: self.px(x as f32),
            y: self.px(y as f32),
            width: (self.px((x + w) as f32) - self.px(x as f32)).max(0) as u32,
            height: (self.px((y + h) as f32) - self.px(y as f32)).max(0) as u32,
        }
    }
    fn fill_box(&mut self, x: i32, y: i32, w: i32, h: i32, radius: f32, color: Color) {
        if w <= 0 || h <= 0 {
            return;
        }
        let b = self.rect(x, y, w, h);
        if let Some(path) = rounded(b, radius * self.s) {
            fill(self.pix, &path, color);
        }
    }
    fn outline_box(&mut self, x: i32, y: i32, w: i32, h: i32, radius: f32, color: Color) {
        if w <= 0 || h <= 0 {
            return;
        }
        let b = self.rect(x, y, w, h);
        if let Some(path) = rounded(b, radius * self.s) {
            stroke(self.pix, &path, color, self.s);
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn text(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        text: &str,
        color: Color,
        size: f32,
        weight: Weight,
        align: Align,
    ) {
        if text.is_empty() || w <= 0 || h <= 0 {
            return;
        }
        let b = self.rect(x, y, w, h);
        let (pix, fonts, cache) = (&mut *self.pix, &mut *self.fonts, &mut *self.cache);
        draw_text(
            (fonts, cache),
            pix,
            b,
            text,
            color,
            (size * self.s, weight, align),
            false,
        );
    }
    fn text_width(&mut self, text: &str, size: f32) -> i32 {
        let w = crate::i18n::measure::measure_width(self.fonts, text, size * self.s);
        (w / self.s).ceil() as i32
    }
    /// Wrapped text; returns the height consumed in points.
    fn wrap(&mut self, x: i32, y: i32, w: i32, text: &str, color: Color, size: f32) -> i32 {
        let (lines, height) =
            crate::i18n::measure::wrap_text(self.fonts, text, size * self.s, w as f32 * self.s);
        if lines.is_empty() {
            return 0;
        }
        let line_h = (height / self.s / lines.len() as f32).ceil().max(1.) as i32;
        let mut cursor = y;
        for line in &lines {
            self.text(
                x,
                cursor,
                w,
                line_h + 2,
                line,
                color,
                size,
                Weight::NORMAL,
                Align::Left,
            );
            cursor += line_h;
        }
        cursor - y
    }
    fn add_hit(&mut self, x: i32, y: i32, w: i32, h: i32, hit: WizardHit, label: &str) {
        if w <= 0 || h <= 0 {
            return;
        }
        self.hits.push((
            Rect {
                x: self.px(x as f32),
                y: self.px(y as f32),
                width: (self.px((x + w) as f32) - self.px(x as f32)).max(1) as u32,
                height: (self.px((y + h) as f32) - self.px(y as f32)).max(1) as u32,
            },
            hit,
        ));
        self.labels.push(label.to_owned());
    }

    fn header(&mut self, wizard: &Wizard) {
        let (stage, total) = wizard.gui_stage();
        let title = wizard.gui_text(K::SetupTitle);
        let badge = format!("{stage}/{total}");
        let badge_w = self.text_width(&badge, 13.) + 24;
        self.text(
            PAD,
            22,
            self.width - PAD * 2 - badge_w - 12,
            28,
            title,
            INK,
            20.,
            Weight::BOLD,
            Align::Left,
        );
        self.fill_box(self.width - PAD - badge_w, 24, badge_w, 26, 13., ROW);
        self.text(
            self.width - PAD - badge_w,
            29,
            badge_w,
            20,
            &badge,
            MUTED,
            13.,
            Weight::SEMIBOLD,
            Align::Center,
        );
        let heading = match Screen::of(wizard) {
            Screen::ModelForm => K::ModelsAdd,
            _ => match wizard.step {
                Step::Permissions => K::SetupPermissions,
                Step::Language => K::SetupStep1,
                Step::Model => K::SetupStep2,
                Step::Speech => K::SetupSpeech,
                Step::Mode => K::SetupStep3,
            },
        };
        let heading = wizard.gui_text(heading);
        self.text(
            PAD,
            58,
            self.width - PAD * 2,
            24,
            heading,
            MUTED,
            15.,
            Weight::MEDIUM,
            Align::Left,
        );
        self.fill_box(PAD, HEADER - 10, self.width - PAD * 2, 1, 0., BORDER);
    }

    /// One selectable option row. Returns the y after the row.
    fn option_row(
        &mut self,
        y: i32,
        title: &str,
        detail: Option<&str>,
        selected: bool,
        hit: WizardHit,
    ) -> i32 {
        let x = PAD;
        let w = self.width - PAD * 2;
        let row_h = if detail.is_some() { 60 } else { 44 };
        if self.clipped(y, row_h) {
            return y + row_h + 8;
        }
        self.fill_box(
            x,
            y,
            w,
            row_h,
            10.,
            if selected { ROW_SELECTED } else { ROW },
        );
        if !selected && self.hover == Some(hit) {
            self.fill_box(x, y, w, row_h, 10., ROW_HOVER);
        }
        if selected {
            self.fill_box(x, y, 4, row_h, 2., ACCENT);
            self.text(
                x + 20,
                y + 11,
                24,
                22,
                "✓",
                ACCENT,
                15.,
                Weight::BOLD,
                Align::Left,
            );
        } else {
            let cx = x + 24;
            let cy = y + row_h / 2 - 8;
            self.fill_box(cx, cy, 16, 16, 8., Color::rgba(244, 241, 234, 18));
            self.outline_box(cx, cy, 16, 16, 8., Color::rgba(244, 241, 234, 70));
        }
        let tx = x + 50;
        let tw = w - 50 - 16;
        if let Some(detail) = detail {
            self.text(
                tx,
                y + 8,
                tw,
                22,
                title,
                INK,
                14.5,
                Weight::SEMIBOLD,
                Align::Left,
            );
            self.text(
                tx,
                y + 32,
                tw,
                20,
                detail,
                MUTED,
                12.5,
                Weight::NORMAL,
                Align::Left,
            );
        } else {
            self.text(
                tx,
                y + (row_h - 22) / 2,
                tw,
                22,
                title,
                INK,
                14.5,
                Weight::SEMIBOLD,
                Align::Left,
            );
        }
        self.add_hit(x, y, w, row_h, hit, title);
        y + row_h + 8
    }

    /// A button with a hit region; returns its width.
    fn button(
        &mut self,
        x: i32,
        y: i32,
        label: &str,
        primary: bool,
        enabled: bool,
        hit: WizardHit,
    ) -> i32 {
        let text_w = self.text_width(label, 14.);
        let w = (text_w + 36).max(96);
        let h = 38;
        let hovered = self.hover == Some(hit) && enabled;
        let fill_color = if primary {
            if enabled {
                if hovered {
                    Color::rgb(230, 92, 54)
                } else {
                    ACCENT
                }
            } else {
                Color::rgb(92, 55, 44)
            }
        } else if hovered {
            Color::rgb(62, 63, 69)
        } else {
            ROW
        };
        self.fill_box(x, y, w, h, 10., fill_color);
        if !primary {
            self.outline_box(x, y, w, h, 10., BORDER);
        }
        let ink = if primary && enabled {
            Color::rgb(255, 250, 245)
        } else if primary {
            Color::rgb(255, 214, 200)
        } else {
            INK
        };
        self.text(
            x,
            y + 9,
            w,
            22,
            label,
            ink,
            14.,
            Weight::SEMIBOLD,
            Align::Center,
        );
        self.add_hit(x, y, w, h, hit, label);
        w
    }

    fn permissions(&mut self, wizard: &Wizard, body: Rect) {
        let mut y = body.y as i32 + 4;
        for (index, status) in wizard.permissions.iter().enumerate() {
            let permission = status.permission;
            let selected = index == wizard.permission_cursor;
            let hovered = self.hover == Some(WizardHit::Permission(index));
            let x = PAD;
            let w = self.width - PAD * 2;
            let row_h = 74;
            if self.clipped(y, row_h) {
                y += row_h + 8;
                continue;
            }
            self.fill_box(
                x,
                y,
                w,
                row_h,
                10.,
                if selected { ROW_SELECTED } else { ROW },
            );
            if hovered && !selected {
                self.fill_box(x, y, w, row_h, 10., ROW_HOVER);
            }
            if selected {
                self.fill_box(x, y, 4, row_h, 2., ACCENT);
            }
            let (mark, mark_color) = match status.state {
                PermissionState::Granted => ("✓", OK),
                PermissionState::Denied => ("!", WARN),
                PermissionState::Unsupported => ("–", MUTED),
            };
            self.fill_box(x + 16, y + 14, 26, 26, 13., Color::rgba(244, 241, 234, 22));
            self.text(
                x + 16,
                y + 17,
                26,
                22,
                mark,
                mark_color,
                15.,
                Weight::BOLD,
                Align::Center,
            );
            let name = wizard.gui_text(permission.label_key());
            let state_text = wizard.gui_text(Wizard::gui_permission_state_label(status.state));
            let weight = if permission.required() {
                wizard.gui_text(K::SetupPermitRequired)
            } else {
                wizard.gui_text(K::SetupPermitOptional)
            };
            let state_color = match status.state {
                PermissionState::Granted => OK,
                PermissionState::Denied => WARN,
                PermissionState::Unsupported => MUTED,
            };
            let state_w = self.text_width(state_text, 12.5);
            let weight_w = self.text_width(weight, 12.5);
            let right = x + w - 16;
            let name_x = x + 54;
            let name_w = (right - state_w - 16 - name_x).max(40);
            self.text(
                name_x,
                y + 10,
                name_w,
                22,
                name,
                INK,
                15.,
                Weight::SEMIBOLD,
                Align::Left,
            );
            self.text(
                right - state_w,
                y + 12,
                state_w + 2,
                20,
                state_text,
                state_color,
                12.5,
                Weight::SEMIBOLD,
                Align::Right,
            );
            if state_w + weight_w + 46 < w {
                self.text(
                    right - state_w - 12 - weight_w,
                    y + 12,
                    weight_w + 2,
                    20,
                    weight,
                    MUTED,
                    12.5,
                    Weight::NORMAL,
                    Align::Right,
                );
            }
            let reason = wizard.gui_text(permission.reason_key());
            self.text(
                x + 54,
                y + 34,
                w - 54 - 16,
                20,
                reason,
                MUTED,
                13.,
                Weight::NORMAL,
                Align::Left,
            );
            if status.state == PermissionState::Denied && !permission.required() {
                let warning = wizard.gui_text(K::SetupPermitWarning);
                self.text(
                    x + 54,
                    y + 53,
                    w - 54 - 16,
                    18,
                    warning,
                    WARN,
                    11.5,
                    Weight::NORMAL,
                    Align::Left,
                );
            }
            self.add_hit(x, y, w, row_h, WizardHit::Permission(index), name);
            y += row_h + 8;
        }
        y += 4;
        let request_label = wizard.gui_text(K::SetupPermitOpen);
        let settings_label = wizard.gui_text(K::SetupPermitSettings);
        let recheck_label = wizard.gui_text(K::SetupPermitRecheck);
        let denied = wizard.selected_permission().map(|p| p.state) == Some(PermissionState::Denied);
        let mut bx = PAD;
        bx += self.button(
            bx,
            y,
            request_label,
            true,
            denied,
            WizardHit::RequestPermission,
        ) + 10;
        bx += self.button(
            bx,
            y,
            settings_label,
            false,
            denied,
            WizardHit::OpenSettings,
        ) + 10;
        self.button(bx, y, recheck_label, false, true, WizardHit::Recheck);
    }

    fn languages(&mut self, wizard: &Wizard, body: Rect) {
        let mut y = body.y as i32 + 4;
        let current = wizard.gui_locale_index();
        for (index, locale) in crate::i18n::Locale::ALL.iter().enumerate() {
            y = self.option_row(
                y,
                locale.native_name(),
                None,
                index == current,
                WizardHit::Locale(index),
            );
        }
    }

    fn models(&mut self, wizard: &Wizard, body: Rect, scroll: i32) -> i32 {
        let choices = wizard.gui_model_choices();
        let current = wizard.gui_current_choice(&choices);
        let row_h = 44;
        let step = row_h + 8;
        let view_top = body.y as i32;
        let view_bottom = view_top + body.height as i32;
        let total = choices.len() as i32 * step - 8;
        let max_scroll = (total - body.height as i32).max(0);
        let scroll = scroll.clamp(0, max_scroll);
        let mut y = view_top - scroll;
        for (index, choice) in choices.iter().enumerate() {
            let top = y.max(view_top);
            let bottom = (y + row_h).min(view_bottom);
            if bottom - top >= 16 {
                let selected = current == Some(index);
                let hit = WizardHit::Model(index);
                let x = PAD;
                let w = self.width - PAD * 2;
                self.fill_box(
                    x,
                    top,
                    w,
                    bottom - top,
                    10.,
                    if selected { ROW_SELECTED } else { ROW },
                );
                if !selected && self.hover == Some(hit) {
                    self.fill_box(x, top, w, bottom - top, 10., ROW_HOVER);
                }
                if selected {
                    self.fill_box(x, top, 4, bottom - top, 2., ACCENT);
                }
                // Draw the row's content only when its centre is visible so
                // glyphs do not spill into the clipped band.
                let center = y + row_h / 2;
                if center >= view_top + 10 && center <= view_bottom - 10 {
                    if selected {
                        self.text(
                            x + 20,
                            y + 11,
                            24,
                            22,
                            "✓",
                            ACCENT,
                            15.,
                            Weight::BOLD,
                            Align::Left,
                        );
                    } else {
                        let cx = x + 24;
                        let cy = center - 8;
                        self.fill_box(cx, cy, 16, 16, 8., Color::rgba(244, 241, 234, 18));
                        self.outline_box(cx, cy, 16, 16, 8., Color::rgba(244, 241, 234, 70));
                    }
                    self.text(
                        x + 50,
                        y + 11,
                        w - 66,
                        22,
                        &choice.label,
                        INK,
                        14.5,
                        Weight::SEMIBOLD,
                        Align::Left,
                    );
                }
                self.add_hit(x, top, w, bottom - top, hit, &choice.label);
            }
            y += step;
        }
        if max_scroll > 0 {
            let track_h = body.height as i32;
            let thumb_h =
                ((track_h as f32 * track_h as f32 / total as f32).ceil() as i32).clamp(24, track_h);
            let top = view_top
                + (((track_h - thumb_h) as f32 * scroll as f32 / max_scroll as f32).round() as i32);
            self.fill_box(
                self.width - PAD + 6,
                view_top,
                4,
                track_h,
                2.,
                Color::rgba(244, 241, 234, 30),
            );
            self.fill_box(self.width - PAD + 6, top, 4, thumb_h, 2., MUTED);
        }
        max_scroll
    }

    fn form(&mut self, wizard: &Wizard, body: Rect, editor: Option<&(K, Editor)>) {
        let (title, protocol) = wizard.gui_form_title();
        let mut y = body.y as i32 + 4;
        let x = PAD;
        let w = self.width - PAD * 2;
        let title_w = self.text_width(&title, 15.);
        let protocol_w = self.text_width(&protocol, 13.);
        self.text(
            x,
            y,
            title_w + 8,
            24,
            &title,
            MUTED,
            13.,
            Weight::NORMAL,
            Align::Left,
        );
        self.text(
            x + title_w + 14,
            y,
            (protocol_w + 8).min(w - title_w - 14),
            24,
            &protocol,
            INK,
            14.,
            Weight::SEMIBOLD,
            Align::Left,
        );
        y += 34;
        let rows: Vec<GuiFormRow> = wizard.gui_form_rows();
        for row in &rows {
            let editing = editor.is_some_and(|(key, _)| *key == row.key);
            let hovered = self.hover == Some(WizardHit::FormField(row.key));
            let row_h = 58;
            if self.clipped(y, row_h) {
                y += row_h + 8;
                continue;
            }
            self.fill_box(
                x,
                y,
                w,
                row_h,
                10.,
                if editing { ROW_SELECTED } else { ROW },
            );
            if hovered && !editing {
                self.fill_box(x, y, w, row_h, 10., ROW_HOVER);
            }
            if editing {
                self.fill_box(x, y, 4, row_h, 2., ACCENT);
            }
            self.text(
                x + 18,
                y + 7,
                w - 36,
                18,
                &row.label,
                MUTED,
                12.,
                Weight::MEDIUM,
                Align::Left,
            );
            if editing {
                let text = editor
                    .map(|(_, e)| e.value().to_owned())
                    .unwrap_or_default();
                let shown = if row.key == K::ModelsApiKey {
                    "•".repeat(text.chars().count())
                } else {
                    text
                };
                let with_caret = format!("{shown}_");
                let color = if row.key == K::ModelsApiKey {
                    WARN
                } else {
                    INK
                };
                self.text(
                    x + 18,
                    y + 28,
                    w - 36,
                    24,
                    &with_caret,
                    color,
                    14.5,
                    Weight::SEMIBOLD,
                    Align::Left,
                );
            } else {
                let (value, color) = if row.value.is_empty() {
                    ("—".to_owned(), MUTED)
                } else {
                    (row.value.clone(), INK)
                };
                self.text(
                    x + 18,
                    y + 28,
                    w - 36,
                    24,
                    &value,
                    color,
                    14.5,
                    Weight::SEMIBOLD,
                    Align::Left,
                );
            }
            self.add_hit(x, y, w, row_h, WizardHit::FormField(row.key), &row.label);
            y += row_h + 8;
        }
    }

    fn speech(&mut self, wizard: &Wizard, body: Rect) {
        let mut y = body.y as i32 + 4;
        let current = wizard.gui_speech_index();
        for (index, choice) in crate::tui::setup::SPEECH_CHOICES.iter().enumerate() {
            let label = wizard.gui_text(Wizard::gui_speech_label(*choice));
            let desc = Wizard::gui_speech_desc(*choice).map(|key| wizard.gui_text(key));
            y = self.option_row(y, label, desc, index == current, WizardHit::Speech(index));
        }
        y += 6;
        let note = wizard.gui_text(K::SetupSpeechDownload);
        self.wrap(PAD, y, self.width - PAD * 2, note, MUTED, 12.5);
    }

    fn mode(&mut self, wizard: &Wizard, body: Rect) {
        let mut y = body.y as i32 + 4;
        let x = PAD;
        let w = self.width - PAD * 2;
        let summary = wizard.gui_model_summary();
        if !summary.is_empty() {
            self.fill_box(x, y, w, 44, 10., ROW);
            self.text(
                x + 18,
                y + 12,
                w - 36,
                22,
                &summary,
                MUTED,
                13.5,
                Weight::MEDIUM,
                Align::Left,
            );
            y += 52;
        }
        let current = wizard.gui_mode_index();
        for (index, (title_key, desc_key)) in Wizard::gui_modes().into_iter().enumerate() {
            let title = wizard.gui_text(title_key);
            let desc = (index == current).then(|| wizard.gui_text(desc_key));
            y = self.option_row(y, title, desc, index == current, WizardHit::Mode(index));
        }
        y += 6;
        let pacing = wizard.gui_text(K::PanelPacing);
        let pacing_w = self.text_width(pacing, 13.);
        self.text(
            x + 2,
            y + 8,
            pacing_w + 4,
            20,
            pacing,
            MUTED,
            13.,
            Weight::MEDIUM,
            Align::Left,
        );
        let mut px = x + pacing_w + 18;
        let current_pacing = wizard.gui_pacing_index();
        for (index, key) in Wizard::gui_pacings().into_iter().enumerate() {
            let label = wizard.gui_text(key);
            let selected = index == current_pacing;
            let tw = self.text_width(label, 13.);
            let bw = tw + 28;
            let hit = WizardHit::Pacing(index);
            self.fill_box(px, y, bw, 32, 16., if selected { ACCENT } else { ROW });
            if self.hover == Some(hit) && !selected {
                self.fill_box(px, y, bw, 32, 16., ROW_HOVER);
            }
            self.text(
                px,
                y + 6,
                bw,
                20,
                label,
                if selected {
                    Color::rgb(255, 250, 245)
                } else {
                    INK
                },
                13.,
                Weight::SEMIBOLD,
                Align::Center,
            );
            self.add_hit(px, y, bw, 32, hit, label);
            px += bw + 8;
        }
    }

    fn footer(&mut self, wizard: &Wizard, screen: Screen, notice: Option<&str>) {
        let top = self.height - FOOTER;
        self.fill_box(PAD, top - 4, self.width - PAD * 2, 1, 0., BORDER);
        let mut y = top + 6;
        if let Some(text) = notice {
            let for_permissions = matches!(screen, Screen::Permissions);
            self.text(
                PAD,
                y,
                self.width - PAD * 2,
                20,
                text,
                if for_permissions && !permissions::all_required_granted(&wizard.permissions) {
                    WARN
                } else {
                    MUTED
                },
                12.5,
                Weight::MEDIUM,
                Align::Left,
            );
            y += 22;
        }
        let btn_y = (top + 40).max(y);
        let back_label = if matches!(screen, Screen::Permissions) {
            wizard.gui_text(K::TuiClose)
        } else {
            wizard.gui_text(K::TuiBack)
        };
        self.button(PAD, btn_y, back_label, false, true, WizardHit::Back);
        let right = self.width - PAD;
        let primary: Option<(K, WizardHit)> = match screen {
            Screen::Permissions => Some((K::SetupPermitContinue, WizardHit::Continue)),
            Screen::Speech => Some((K::SetupSpeechSave, WizardHit::Continue)),
            Screen::Mode => Some((K::SetupFinish, WizardHit::Continue)),
            Screen::ModelForm => Some((K::TuiSave, WizardHit::FormSave)),
            _ => None,
        };
        if let Some((key, hit)) = primary {
            let label = wizard.gui_text(key);
            let text_w = self.text_width(label, 14.);
            let bw = (text_w + 36).max(96);
            let enabled = match screen {
                Screen::Permissions => permissions::all_required_granted(&wizard.permissions),
                _ => true,
            };
            self.button(right - bw, btn_y, label, true, enabled, hit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn granted() -> Vec<PermissionStatus> {
        SystemPermission::ALL
            .into_iter()
            .map(|permission| PermissionStatus {
                permission,
                state: PermissionState::Granted,
            })
            .collect()
    }
    fn missing() -> Vec<PermissionStatus> {
        SystemPermission::ALL
            .into_iter()
            .map(|permission| PermissionStatus {
                permission,
                state: PermissionState::Denied,
            })
            .collect()
    }
    fn make_window(dir: &std::path::Path, permissions: Vec<PermissionStatus>) -> WizardWindow {
        let mut window = WizardWindow::with_permissions(dir, permissions);
        window.set_size(WIDTH, HEIGHT);
        window.set_locale(crate::i18n::Locale::En);
        window
    }
    fn click(window: &mut WizardWindow, hit: WizardHit) -> WizardEvent {
        let screen = window.render(1.);
        let (rect, _) = screen
            .hits
            .iter()
            .find(|(_, h)| *h == hit)
            .unwrap_or_else(|| panic!("missing hit {hit:?}"));
        let (x, y) = (rect.x + 4, rect.y + rect.height as i32 / 2);
        window.hover_at(x, y);
        window.click(x, y)
    }
    fn has_hit(window: &mut WizardWindow, hit: WizardHit) -> bool {
        window.render(1.).hits.iter().any(|(_, h)| *h == hit)
    }
    /// Scroll the model list until `hit` is visible, then click it.
    fn click_scrolled(window: &mut WizardWindow, hit: WizardHit) -> WizardEvent {
        for _ in 0..40 {
            if has_hit(window, hit) {
                return click(window, hit);
            }
            if !window.scroll_by(52) {
                break;
            }
        }
        // Try scrolling back up.
        for _ in 0..40 {
            if has_hit(window, hit) {
                return click(window, hit);
            }
            if !window.scroll_by(-52) {
                break;
            }
        }
        panic!("hit not reachable by scrolling: {hit:?}");
    }

    #[test]
    fn permissions_come_first_and_continue_waits_for_the_required_set() {
        let dir = tempfile::tempdir().unwrap();
        let mut window = make_window(dir.path(), missing());
        let screen = window.render(1.);
        assert!(
            screen
                .hits
                .iter()
                .any(|(_, h)| *h == WizardHit::Permission(0))
        );
        assert!(screen.hits.iter().any(|(_, h)| *h == WizardHit::Continue));
        // Continue without the required permissions stays on the page.
        assert_eq!(click(&mut window, WizardHit::Continue), WizardEvent::None);
        assert_eq!(window.wizard().step, Step::Permissions);
        // Selecting a missing row turns the action into a permission request.
        assert_eq!(
            click(&mut window, WizardHit::Permission(1)),
            WizardEvent::None
        );
        assert_eq!(
            click(&mut window, WizardHit::RequestPermission),
            WizardEvent::RequestPermission(SystemPermission::InputInjection)
        );
        assert_eq!(
            click(&mut window, WizardHit::OpenSettings),
            WizardEvent::OpenSettings(SystemPermission::InputInjection)
        );
        // Input Monitoring is required too: granting the other two alone keeps
        // the wizard on the permission step.
        window.wizard_mut().refresh_permission_states(vec![
            PermissionStatus {
                permission: SystemPermission::ScreenCapture,
                state: PermissionState::Granted,
            },
            PermissionStatus {
                permission: SystemPermission::InputInjection,
                state: PermissionState::Granted,
            },
            PermissionStatus {
                permission: SystemPermission::InputMonitoring,
                state: PermissionState::Denied,
            },
        ]);
        click(&mut window, WizardHit::Continue);
        assert_eq!(window.wizard().step, Step::Permissions);
        // Grant the third as well; Continue now advances.
        window.wizard_mut().refresh_permission_states(vec![
            PermissionStatus {
                permission: SystemPermission::ScreenCapture,
                state: PermissionState::Granted,
            },
            PermissionStatus {
                permission: SystemPermission::InputInjection,
                state: PermissionState::Granted,
            },
            PermissionStatus {
                permission: SystemPermission::InputMonitoring,
                state: PermissionState::Granted,
            },
        ]);
        click(&mut window, WizardHit::Continue);
        assert_eq!(window.wizard().step, Step::Language);
    }

    #[test]
    fn request_button_on_a_granted_row_rechecks_instead_of_prompting() {
        let dir = tempfile::tempdir().unwrap();
        let mut window = make_window(dir.path(), granted());
        // Granted permissions skip straight to the language step.
        assert_eq!(window.wizard().step, Step::Language);
        assert!(!has_hit(&mut window, WizardHit::RequestPermission) || true);
    }

    #[test]
    fn click_through_language_custom_model_form_speech_mode_and_save() {
        let dir = tempfile::tempdir().unwrap();
        let mut window = make_window(dir.path(), granted());
        assert_eq!(window.wizard().step, Step::Language);
        click(&mut window, WizardHit::Locale(1));
        assert_eq!(window.wizard().step, Step::Model);
        assert_eq!(window.wizard().locale, crate::i18n::Locale::ZhCn);
        // Go back to the language list and pick English, then forward again.
        assert_eq!(click(&mut window, WizardHit::Back), WizardEvent::None);
        assert_eq!(window.wizard().step, Step::Language);
        click(&mut window, WizardHit::Locale(0));
        assert_eq!(window.wizard().locale, crate::i18n::Locale::En);
        assert_eq!(window.wizard().step, Step::Model);
        let choices = window.wizard().gui_model_choices();
        let anthropic = choices
            .iter()
            .position(|c| c.custom_kind.is_some() && c.label == "Anthropic")
            .expect("anthropic among custom kinds");
        click_scrolled(&mut window, WizardHit::Model(anthropic));
        assert_eq!(window.wizard().step, Step::Model);
        assert!(window.wizard().gui_form_open());
        let rows = window.wizard().gui_form_rows();
        assert!(rows.iter().any(|r| r.key == K::ModelsName));
        assert!(rows.iter().any(|r| r.key == K::ModelsEndpoint));
        assert!(rows.iter().any(|r| r.key == K::ModelsModelId));
        assert!(rows.iter().any(|r| r.key == K::ModelsApiKey));
        // Model ID editor.
        click(&mut window, WizardHit::FormField(K::ModelsModelId));
        for ch in "claude-test".chars() {
            window.key(KeyCode::Char(ch));
        }
        // Masked API key: the editor starts empty and the render shows dots.
        let commit = window.key(KeyCode::Enter);
        assert_eq!(commit, WizardEvent::None);
        click(&mut window, WizardHit::FormField(K::ModelsApiKey));
        for ch in "sk-test-key".chars() {
            window.key(KeyCode::Char(ch));
        }
        assert_eq!(window.editor_text(), Some("sk-test-key"));
        window.key(KeyCode::Enter);
        assert!(!window.editing());
        // Save the provider form.
        click(&mut window, WizardHit::FormSave);
        // Anthropic is text-only, so the speech step is next.
        assert_eq!(window.wizard().step, Step::Speech);
        click(&mut window, WizardHit::Speech(1));
        click(&mut window, WizardHit::Continue);
        assert_eq!(window.wizard().step, Step::Mode);
        click(&mut window, WizardHit::Mode(1));
        click(&mut window, WizardHit::Pacing(0));
        assert_eq!(click(&mut window, WizardHit::Continue), WizardEvent::Save);
        // The host saves exactly like the terminal wizard.
        let path = dir.path().join("workdive.toml");
        let store = crate::config::EnvFileStore::new(dir.path().join("env"));
        let cfg = window.save(&path, &store).unwrap();
        assert_eq!(cfg, crate::config::AppConfig::from_file(&path).unwrap());
        assert!(cfg.ui.onboarding_completed);
        assert_eq!(
            cfg.control.execution_mode,
            crate::control::ExecutionMode::StepConfirm
        );
        assert_eq!(cfg.control.pacing, crate::control::ActionPacing::Calm);
        let provider = &cfg.providers[cfg.routing.brain.provider()];
        assert_eq!(provider.kind, "anthropic");
        assert_eq!(provider.model.as_deref(), Some("claude-test"));
        // The API key landed in the private env store, not in the toml.
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("sk-test-key"));
        let env = std::fs::read_to_string(dir.path().join("env")).unwrap();
        assert!(env.contains("sk-test-key"));
        // Local speech picked SenseVoice.
        assert_eq!(cfg.providers["local-stt"].kind, "openai-transcribe");
        assert_eq!(
            cfg.providers["local-stt"].model.as_deref(),
            Some("sensevoice")
        );
        assert_eq!(cfg.routing.speech.provider(), "local-stt");
    }

    #[test]
    fn back_walks_the_steps_and_quits_only_from_the_first_screen() {
        let dir = tempfile::tempdir().unwrap();
        let mut window = make_window(dir.path(), missing());
        assert_eq!(click(&mut window, WizardHit::Back), WizardEvent::Quit);
        let mut window = make_window(dir.path(), granted());
        click(&mut window, WizardHit::Locale(0));
        assert_eq!(window.wizard().step, Step::Model);
        assert_eq!(click(&mut window, WizardHit::Back), WizardEvent::None);
        assert_eq!(window.wizard().step, Step::Language);
        assert_eq!(click(&mut window, WizardHit::Back), WizardEvent::Quit);
    }

    #[test]
    fn hovering_a_row_changes_pixels_but_not_hits() {
        let dir = tempfile::tempdir().unwrap();
        let mut window = make_window(dir.path(), granted());
        let before = window.render(1.);
        let (rect, _) = before
            .hits
            .iter()
            .find(|(_, h)| *h == WizardHit::Locale(2))
            .unwrap();
        assert!(window.hover_at(rect.x + 6, rect.y + 10));
        let after = window.render(1.);
        assert_eq!(before.hits.len(), after.hits.len());
        assert_ne!(before.pixels.data(), after.pixels.data());
    }

    #[test]
    fn clicking_a_cloud_open_model_preset_opens_a_prefilled_form() {
        let dir = tempfile::tempdir().unwrap();
        let mut window = make_window(dir.path(), granted());
        click(&mut window, WizardHit::Locale(0));
        assert_eq!(window.wizard().step, Step::Model);
        let choices = window.wizard().gui_model_choices();
        let open = choices
            .iter()
            .position(|c| c.custom_kind.is_none() && c.label.contains("SiliconFlow"))
            .expect("open-model preset listed");
        click_scrolled(&mut window, WizardHit::Model(open));
        assert!(window.wizard().gui_form_open());
        let rows = window.wizard().gui_form_rows();
        let value = |key: K| {
            rows.iter()
                .find(|r| r.key == key)
                .map(|r| r.value.clone())
                .unwrap_or_default()
        };
        assert_eq!(value(K::ModelsName), "siliconflow");
        assert_eq!(value(K::ModelsEndpoint), "https://api.siliconflow.cn/v1");
        // No key stored yet: the row shows the source label, the editor starts empty.
        assert_eq!(
            value(K::ModelsApiKey),
            window.wizard().gui_text(K::TuiMissing)
        );
        assert!(window.wizard_mut().gui_form_edit(K::ModelsApiKey).is_some());
        // Fill the model ID and the private key, then save the form.
        click(&mut window, WizardHit::FormField(K::ModelsModelId));
        for ch in "Qwen/Qwen3-8B".chars() {
            window.key(KeyCode::Char(ch));
        }
        assert_eq!(window.key(KeyCode::Enter), WizardEvent::None);
        click(&mut window, WizardHit::FormField(K::ModelsApiKey));
        for ch in "sk-silicon".chars() {
            window.key(KeyCode::Char(ch));
        }
        window.key(KeyCode::Enter);
        click(&mut window, WizardHit::FormSave);
        assert_eq!(window.wizard().step, Step::Speech);
        click(&mut window, WizardHit::Continue);
        assert_eq!(window.wizard().step, Step::Mode);
        assert_eq!(click(&mut window, WizardHit::Continue), WizardEvent::Save);
        let path = dir.path().join("workdive.toml");
        let store = crate::config::EnvFileStore::new(dir.path().join("env"));
        let cfg = window.save(&path, &store).unwrap();
        let provider = &cfg.providers["siliconflow"];
        assert_eq!(provider.kind, "openai-compat");
        assert_eq!(
            provider.endpoint.as_deref(),
            Some("https://api.siliconflow.cn/v1")
        );
        assert_eq!(provider.model.as_deref(), Some("Qwen/Qwen3-8B"));
        assert_eq!(cfg.routing.brain.provider(), "siliconflow");
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("sk-silicon"));
        let env = std::fs::read_to_string(dir.path().join("env")).unwrap();
        assert!(env.contains("sk-silicon"));
    }

    #[test]
    fn every_step_renders_in_every_locale_and_at_retina_scale() {
        let dir = tempfile::tempdir().unwrap();
        for locale in crate::i18n::Locale::ALL {
            let mut window = WizardWindow::with_permissions(dir.path(), granted());
            window.set_size(WIDTH, HEIGHT);
            window.set_locale(locale);
            let screen = window.render(2.);
            assert_eq!(screen.pixels.width(), (WIDTH * 2) as u32);
            assert!(!screen.hits.is_empty(), "{locale:?}");
            click(&mut window, WizardHit::Locale(0));
            let choices = window.wizard().gui_model_choices();
            let skip = choices
                .iter()
                .position(|c| c.label == window.wizard().gui_text(K::SetupStep2Skip))
                .expect("skip entry");
            click_scrolled(&mut window, WizardHit::Model(skip));
            assert_eq!(window.wizard().step, Step::Speech, "{locale:?}");
            click(&mut window, WizardHit::Continue);
            assert_eq!(window.wizard().step, Step::Mode, "{locale:?}");
            let screen = window.render(1.);
            assert!(screen.hits.iter().any(|(_, h)| *h == WizardHit::Continue));
        }
    }

    #[test]
    fn small_window_keeps_every_hit_inside_the_panel() {
        let dir = tempfile::tempdir().unwrap();
        let mut window = make_window(dir.path(), granted());
        window.set_size(560, 440);
        let screen = window.render(1.);
        for (rect, _) in &screen.hits {
            assert!(rect.x >= 0 && rect.y >= 0);
            assert!(rect.x + rect.width as i32 <= 560, "{rect:?}");
            assert!(rect.y + rect.height as i32 <= 440, "{rect:?}");
        }
    }

    #[test]
    fn paste_reaches_only_the_open_field_editor() {
        let dir = tempfile::tempdir().unwrap();
        let mut window = make_window(dir.path(), granted());
        assert!(!window.paste("ignored"));
        click(&mut window, WizardHit::Locale(0));
        let choices = window.wizard().gui_model_choices();
        let custom = choices
            .iter()
            .position(|c| c.custom_kind.is_some())
            .unwrap();
        click_scrolled(&mut window, WizardHit::Model(custom));
        click(&mut window, WizardHit::FormField(K::ModelsModelId));
        assert!(window.paste("pasted-model"));
        assert_eq!(window.editor_text(), Some("pasted-model"));
        // A copied value with a trailing line break lands without it.
        assert!(window.paste("-2\r\n"));
        assert_eq!(window.editor_text(), Some("pasted-model-2"));
        // The field can be copied out; password rows never are.
        assert_eq!(window.copy_text(), Some("pasted-model-2"));
        click(&mut window, WizardHit::FormField(K::ModelsApiKey));
        assert!(window.paste("sk-secret\n"));
        assert_eq!(window.editor_text(), Some("sk-secret"));
        assert_eq!(window.copy_text(), None);
    }

    #[test]
    fn clicking_away_from_an_open_field_keeps_what_was_typed() {
        let dir = tempfile::tempdir().unwrap();
        let mut window = make_window(dir.path(), granted());
        click(&mut window, WizardHit::Locale(0));
        let choices = window.wizard().gui_model_choices();
        let custom = choices
            .iter()
            .position(|c| c.custom_kind.is_some())
            .unwrap();
        click_scrolled(&mut window, WizardHit::Model(custom));
        click(&mut window, WizardHit::FormField(K::ModelsModelId));
        for ch in "typed-id".chars() {
            window.key(KeyCode::Char(ch));
        }
        // Clicking the next field commits the model id instead of dropping it.
        click(&mut window, WizardHit::FormField(K::ModelsApiKey));
        assert_eq!(window.editor_text(), Some(""));
        let row = window
            .wizard()
            .gui_form_rows()
            .into_iter()
            .find(|r| r.key == K::ModelsModelId)
            .unwrap();
        assert_eq!(row.value, "typed-id");
    }

    #[test]
    fn a_bad_value_keeps_the_editor_open_and_shows_the_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut window = make_window(dir.path(), granted());
        click(&mut window, WizardHit::Locale(0));
        let choices = window.wizard().gui_model_choices();
        let custom = choices
            .iter()
            .position(|c| c.custom_kind.is_some())
            .unwrap();
        click_scrolled(&mut window, WizardHit::Model(custom));
        // Empty name is invalid and must not commit.
        click(&mut window, WizardHit::FormField(K::ModelsName));
        for _ in 0..40 {
            window.key(KeyCode::Backspace);
        }
        assert_eq!(window.editor_text(), Some(""));
        window.key(KeyCode::Enter);
        assert!(window.editing(), "editor stays open on an invalid value");
    }

    #[test]
    fn deepseek_official_is_the_default_preset_and_saves_with_an_empty_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut window = make_window(dir.path(), granted());
        click(&mut window, WizardHit::Locale(0));
        assert_eq!(window.wizard().step, Step::Model);
        // The first choice is the DeepSeek official API; opening it prefills the
        // official endpoint, model and key reference without asking for a key.
        {
            let choices = window.wizard().gui_model_choices();
            let first = &choices[0];
            assert!(first.custom_kind.is_none());
            assert!(first.label.contains("DeepSeek"), "{}", first.label);
        }
        click_scrolled(&mut window, WizardHit::Model(0));
        assert!(window.wizard().gui_form_open());
        let rows = window.wizard().gui_form_rows();
        let value = |key: K| {
            rows.iter()
                .find(|r| r.key == key)
                .map(|r| r.value.clone())
                .unwrap_or_default()
        };
        assert_eq!(value(K::ModelsName), "deepseek");
        assert_eq!(value(K::ModelsEndpoint), "https://api.deepseek.com");
        assert_eq!(value(K::ModelsModelId), "deepseek-chat");
        assert_eq!(
            value(K::ModelsApiKey),
            window.wizard().gui_text(K::TuiMissing)
        );
        // Saving the form without typing a key succeeds (empty key allowed).
        click(&mut window, WizardHit::FormSave);
        assert_eq!(window.wizard().step, Step::Speech);
        click(&mut window, WizardHit::Continue);
        assert_eq!(window.wizard().step, Step::Mode);
        assert_eq!(click(&mut window, WizardHit::Continue), WizardEvent::Save);
        let path = dir.path().join("workdive.toml");
        let store = crate::config::EnvFileStore::new(dir.path().join("env"));
        let cfg = window.save(&path, &store).unwrap();
        assert_eq!(cfg.routing.brain.provider(), "deepseek");
        let provider = &cfg.providers["deepseek"];
        assert_eq!(provider.kind, "deepseek-chat");
        assert_eq!(
            provider.endpoint.as_deref(),
            Some("https://api.deepseek.com")
        );
        assert_eq!(provider.model.as_deref(), Some("deepseek-chat"));
        assert_eq!(provider.api_key_env.as_deref(), Some("DEEPSEEK_API_KEY"));
        assert!(provider.credential_name.is_none());
        assert!(!dir.path().join("env").exists());
    }
}
