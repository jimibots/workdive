//! Quartz desktop. Screen capture, input monitoring and posting have separate
//! macOS permissions. Construction never opens a permission prompt.
use super::*;
use core_graphics::{
    access::ScreenCaptureAccess,
    display::{CGPoint, CGRect},
    event::{
        CGEvent, CGEventFlags as Flags, CGEventTapLocation as Tap, CGEventType as Event,
        CGMouseButton as Button, EventField as Field, KeyCode, ScrollEventUnit,
    },
    event_source::{CGEventSource, CGEventSourceStateID as Source},
    sys::{CGEventRef, CGEventSourceRef},
};
use std::sync::{Mutex, RwLock, atomic::AtomicBool};

mod filter;
mod monitor;
pub(crate) mod objc;
pub(crate) mod protected;
mod screen;
pub(crate) use filter::valid_hud;
pub(crate) use screen::Screen;
pub(crate) use screen::{capture_capabilities, screens};

#[derive(Clone, Copy)]
pub(crate) struct Hud {
    pub(crate) ids: [u32; 3],
    pub(crate) ids_complete: bool,
    pub(crate) pill: Option<CGRect>,
    pub(crate) pill_surface: Option<CGRect>,
    pub(crate) pill_ignoring: bool,
    pub(crate) panel: Option<CGRect>,
}

#[derive(Default)]
pub(crate) struct HudState {
    pub(crate) visible: Option<Hud>,
    generation: u64,
    // Keep the IDs published at the start of this generation as windows hide.
    shown_ids: [u32; 3],
    show_pending: bool,
}

impl HudState {
    pub(crate) fn begin_show(&mut self) {
        self.show_pending = true;
        self.generation = self.generation.wrapping_add(1);
    }

    pub(crate) fn publish(&mut self, visible: Option<Hud>) {
        let previous = self.visible.as_ref().map_or([0; 3], |hud| hud.ids);
        let next = visible.as_ref().map_or([0; 3], |hud| hud.ids);
        if self.show_pending
            || visible.as_ref().is_some_and(|hud| !hud.ids_complete)
            || !filter::covers_ids(previous, next)
        {
            if !self.show_pending {
                self.generation = self.generation.wrapping_add(1);
            }
            self.shown_ids = next;
        }
        self.visible = visible;
        self.show_pending = false;
    }

    fn post_capture_covered(&self, before: ([u32; 3], u64)) -> bool {
        self.snapshot().is_some_and(|(ids, generation)| {
            generation == before.1 && filter::covers_ids(before.0, ids)
        })
    }

    fn window_retired(&self, generation: u64, id: u32) -> bool {
        id != 0
            && self.shown_ids.contains(&id)
            && self
                .snapshot()
                .is_some_and(|(visible, current)| current == generation && !visible.contains(&id))
    }

    fn snapshot(&self) -> Option<([u32; 3], u64)> {
        let visible = self.visible.as_ref();
        if self.show_pending || visible.is_some_and(|hud| !hud.ids_complete) {
            return None;
        }
        Some((visible.map_or([0; 3], |hud| hud.ids), self.generation))
    }
}

pub(crate) static HUD: Mutex<HudState> = Mutex::new(HudState {
    visible: None,
    generation: 0,
    shown_ids: [0; 3],
    show_pending: false,
});

unsafe extern "C" {
    fn CGPreflightPostEventAccess() -> bool;
    fn CGPreflightListenEventAccess() -> bool;
    fn CGEventSourceButtonState(source: Source, button: Button) -> bool;
    // CGEvent::new_scroll_event is behind core-graphics' optional highsierra feature.
    fn CGEventCreateScrollWheelEvent2(
        source: CGEventSourceRef,
        units: u32,
        count: u32,
        y: i32,
        x: i32,
        z: i32,
    ) -> CGEventRef;
    fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
    fn CGEventSetLocation(event: CGEventRef, location: CGPoint);
    fn CGEventPost(tap: Tap, event: CGEventRef);
}

#[derive(Default)]
struct Input {
    flags: Flags,
    held: Vec<MouseButton>,
    clicks: u8,
}

#[derive(Clone)]
pub struct MacDesktop {
    core: Arc<DesktopCore>,
    screens: Arc<RwLock<Vec<Screen>>>,
    input: Arc<Mutex<Input>>,
}

impl MacDesktop {
    fn initial_capabilities() -> Capabilities {
        let (capture, capture_exclusion) = capture_capabilities();
        let monitoring = unsafe { CGPreflightListenEventAccess() };
        Capabilities {
            capture,
            capture_exclusion,
            input_injection: unsafe { CGPreflightPostEventAccess() },
            physical_input_monitoring: monitoring,
            // A listen-only event tap cannot consume Ctrl+Enter or prove its origin.
            keyboard_confirmation: false,
            intervention: monitoring.then_some(crate::desktop::InterventionCapability {
                source: crate::desktop::InterventionSource::QuartzEventTap,
                relinquishment_bound: std::time::Duration::from_millis(100),
            }),
        }
    }

    pub fn new() -> Result<Self, DesktopError> {
        Ok(Self {
            core: Arc::default(),
            screens: Arc::new(RwLock::new(screens()?)),
            input: Arc::default(),
        })
    }
}

/// Set from `[control] unknown_text_focus` at startup. `false` (default)
/// keeps the strict fail-closed rule: no positive focus evidence, no typing.
static ALLOW_UNKNOWN_TEXT_FOCUS: AtomicBool = AtomicBool::new(false);

pub fn set_unknown_text_focus(policy: crate::config::UnknownTextFocus) {
    ALLOW_UNKNOWN_TEXT_FOCUS.store(
        policy == crate::config::UnknownTextFocus::Confirm,
        std::sync::atomic::Ordering::Relaxed,
    );
}

pub(crate) fn marker() -> i64 {
    0x4453_4b44_0000_0000 | i64::from(std::process::id())
}

fn event_error(_: ()) -> DesktopError {
    DesktopError::Backend("CGEventCreate".into())
}

fn require_permission(granted: bool, setting: &str) -> Result<(), DesktopError> {
    if !granted {
        return Err(DesktopError::Unavailable(format!(
            "Enable {setting} for the app running WorkDive in System Settings > Privacy & Security"
        )));
    }
    Ok(())
}

fn check_access() -> Result<(), DesktopError> {
    require_permission(unsafe { CGPreflightPostEventAccess() }, "Accessibility")
}

use protected::ProtectedEntryReason;
use protected::ProtectedEntryReason::UnknownFocus;
use std::ffi::{CStr, c_char, c_void};
type CFRef = *const c_void;
#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementCreateSystemWide() -> CFRef;
    fn AXUIElementGetTypeID() -> usize;
    fn AXUIElementCopyAttributeValue(element: CFRef, key: CFRef, value: *mut CFRef) -> i32;
    fn AXUIElementSetMessagingTimeout(element: CFRef, timeout: f32) -> i32;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(value: CFRef);
    fn CFGetTypeID(value: CFRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFStringCreateWithCString(allocator: CFRef, bytes: *const c_char, encoding: u32) -> CFRef;
    fn CFStringGetCString(value: CFRef, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
}

struct OwnedCF(CFRef);
impl Drop for OwnedCF {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}
const UTF8: u32 = 0x08000100;
impl OwnedCF {
    fn attribute(&self, name: &CStr) -> Result<Option<Self>, ProtectedEntryReason> {
        unsafe {
            let key = CFStringCreateWithCString(std::ptr::null(), name.as_ptr(), UTF8);
            if key.is_null() {
                return Err(UnknownFocus);
            }
            let key = OwnedCF(key);
            let mut value = std::ptr::null();
            let status = AXUIElementCopyAttributeValue(self.0, key.0, &mut value);
            protected::ax_attribute(status, (!value.is_null()).then(|| Self(value)))
        }
    }
    /// Like `attribute`, but also reports whether the element *lacks* the
    /// attribute (`-25205`) or has it with no value (`-25212`). Both are
    /// absence of evidence; the distinction is for diagnostics and for the
    /// `unknown_text_focus = confirm` path.
    fn attribute_classified(
        &self,
        name: &CStr,
    ) -> Result<(Option<Self>, Option<protected::UnsupportedAttribute>), i32> {
        unsafe {
            let key = CFStringCreateWithCString(std::ptr::null(), name.as_ptr(), UTF8);
            if key.is_null() {
                return Err(-1);
            }
            let key = OwnedCF(key);
            let mut value = std::ptr::null();
            let status = AXUIElementCopyAttributeValue(self.0, key.0, &mut value);
            let class = protected::attribute_status(status);
            if status == 0 && value.is_null() {
                return Ok((None, None));
            }
            if let Some(class) = class {
                return Ok((None, Some(class)));
            }
            if status != 0 {
                return Err(status);
            }
            Ok((Some(Self(value)), None))
        }
    }

    fn string(&self, name: &CStr) -> Result<Option<String>, ProtectedEntryReason> {
        let Some(value) = self.attribute(name)? else {
            return Ok(None);
        };
        let mut buf = [0; 256];
        unsafe {
            if CFGetTypeID(value.0) != CFStringGetTypeID()
                || CFStringGetCString(value.0, buf.as_mut_ptr(), buf.len() as isize, UTF8) == 0
            {
                return Err(UnknownFocus);
            }
            let text = CStr::from_ptr(buf.as_ptr())
                .to_str()
                .map_err(|_| UnknownFocus)?;
            Ok(Some(text.to_owned()))
        }
    }
}
fn check_protected_entry() -> Result<(), DesktopError> {
    const AX_TIMEOUT_SECS: f32 = 0.15;
    let secure = unsafe { IsSecureEventInputEnabled() != 0 };
    let trusted = unsafe { AXIsProcessTrusted() != 0 };
    let focused = if !secure && trusted {
        unsafe {
            let system = AXUIElementCreateSystemWide();
            if system.is_null() {
                None
            } else {
                AXUIElementSetMessagingTimeout(system, AX_TIMEOUT_SECS);
                let element = OwnedCF(system)
                    .attribute(c"AXFocusedUIElement")
                    .ok()
                    .flatten()
                    .filter(|v| CFGetTypeID(v.0) == AXUIElementGetTypeID());
                if let Some(el) = &element {
                    AXUIElementSetMessagingTimeout(el.0, AX_TIMEOUT_SECS);
                }
                element
            }
        }
    } else {
        None
    };
    // Strict entry blocks on any missing focus evidence. `confirm` still
    // blocks every positive signal (secure input, untrusted AX, secure field)
    // and only lets the operator confirm the absence of evidence.
    let read = |key: &CStr| focused.as_ref().ok_or(UnknownFocus)?.string(key);
    let role = read(c"AXRole").ok().flatten();
    let subrole = read(c"AXSubrole");
    let allow_unknown = ALLOW_UNKNOWN_TEXT_FOCUS.load(std::sync::atomic::Ordering::Relaxed);
    match protected::evaluate_text_entry(
        allow_unknown,
        secure,
        trusted,
        role.as_deref(),
        subrole
            .as_ref()
            .map(|s| s.as_deref())
            .map_err(|_| UnknownFocus),
    ) {
        Ok(()) | Err(protected::TextEntryVerdict::Review) => Ok(()),
        Err(protected::TextEntryVerdict::Blocked(reason)) => Err(DesktopError::Unavailable(
            format!("Text entry blocked ({reason:?})"),
        )),
    }
}

/// True when macOS cannot positively identify the focused field. The
/// admission layer turns this into a review request under `confirm`.
pub(crate) fn text_entry_unknown_focus() -> bool {
    const AX_TIMEOUT_SECS: f32 = 0.15;
    let secure = unsafe { IsSecureEventInputEnabled() != 0 };
    let trusted = unsafe { AXIsProcessTrusted() != 0 };
    if secure || !trusted {
        return false;
    }
    unsafe {
        let system = AXUIElementCreateSystemWide();
        if system.is_null() {
            return true;
        }
        AXUIElementSetMessagingTimeout(system, AX_TIMEOUT_SECS);
        let (element, class) = match OwnedCF(system).attribute_classified(c"AXFocusedUIElement") {
            Ok((value, class)) => (value, class),
            Err(_) => (None, None),
        };
        let element = element.filter(|v| CFGetTypeID(v.0) == AXUIElementGetTypeID());
        let Some(el) = element else {
            // Distinguish "the attribute is unsupported" from "it has no value"
            // so a log or doctor line can say which kind of absence this is.
            if let Some(class) = class {
                tracing::debug!(
                    ?class,
                    "macOS focus evidence unavailable; treating text entry as unknown focus"
                );
            }
            return true;
        };
        AXUIElementSetMessagingTimeout(el.0, AX_TIMEOUT_SECS);
        let read = |key: &CStr| el.string(key);
        let role = read(c"AXRole").ok().flatten();
        let subrole = read(c"AXSubrole");
        matches!(
            protected::evaluate_protected_entry(
                secure,
                trusted,
                role.as_deref(),
                subrole
                    .as_ref()
                    .map(|s| s.as_deref())
                    .map_err(|_| UnknownFocus),
            ),
            Err(protected::ProtectedEntryReason::UnknownFocus)
        )
    }
}

/// Whether the system-focused control is a plain text field: an AX text
/// role (or a known editable control) and not a secure field, with secure
/// input off and AX trusted. `None` whenever the evidence is missing or
/// ambiguous, so callers never mistake "unknown" for "editable".
fn focused_text_editable() -> Option<bool> {
    const AX_TIMEOUT_SECS: f32 = 0.15;
    if unsafe { IsSecureEventInputEnabled() != 0 } || unsafe { AXIsProcessTrusted() == 0 } {
        return None;
    }
    unsafe {
        let system = AXUIElementCreateSystemWide();
        if system.is_null() {
            return None;
        }
        AXUIElementSetMessagingTimeout(system, AX_TIMEOUT_SECS);
        let system = OwnedCF(system);
        let element = system
            .attribute(c"AXFocusedUIElement")
            .ok()
            .flatten()
            .filter(|v| CFGetTypeID(v.0) == AXUIElementGetTypeID())?;
        AXUIElementSetMessagingTimeout(element.0, AX_TIMEOUT_SECS);
        let read = |key: &CStr| element.string(key).ok().flatten();
        let role = read(c"AXRole")?;
        let subrole = read(c"AXSubrole");
        Some(protected::editable_text_role(
            role.as_str(),
            subrole.as_deref(),
        ))
    }
}

/// The text of the system-focused control, when it is a plain text field and
/// AX is readable. Used only for local screen-text proofs (wait_for /
/// wait_gone and the local verify predicates); never logged or sent. A secure
/// field, secure input, untrusted AX or a non-text role yields `None`.
pub fn focused_text_value() -> Option<String> {
    const AX_TIMEOUT_SECS: f32 = 0.15;
    if unsafe { IsSecureEventInputEnabled() != 0 } || unsafe { AXIsProcessTrusted() == 0 } {
        return None;
    }
    unsafe {
        let system = AXUIElementCreateSystemWide();
        if system.is_null() {
            return None;
        }
        AXUIElementSetMessagingTimeout(system, AX_TIMEOUT_SECS);
        let system = OwnedCF(system);
        let element = system
            .attribute(c"AXFocusedUIElement")
            .ok()
            .flatten()
            .filter(|v| CFGetTypeID(v.0) == AXUIElementGetTypeID())?;
        AXUIElementSetMessagingTimeout(element.0, AX_TIMEOUT_SECS);
        let role = element.string(c"AXRole").ok().flatten()?;
        let subrole = element.string(c"AXSubrole").ok().flatten();
        if !protected::editable_text_role(role.as_str(), subrole.as_deref()) {
            return None;
        }
        // AXValue is the field text; a text field always carries one. CFString
        // is read through the same bounded buffer as `OwnedCF::string`.
        element.string(c"AXValue").ok().flatten()
    }
}

fn source() -> Result<CGEventSource, DesktopError> {
    check_access()?;
    CGEventSource::new(Source::Private).map_err(event_error)
}

fn post(event: &CGEvent) {
    event.set_integer_value_field(Field::EVENT_SOURCE_USER_DATA, marker());
    event.post(Tap::HID);
}

pub(crate) fn hud_pointer() -> Result<Option<(i32, i32)>, DesktopError> {
    let p = cursor()?;
    Ok(screens()?
        .into_iter()
        .find(|s| s.points.contains(&p))
        .map(|s| s.to_pixels(p)))
}

pub(crate) fn current_pointer() -> Option<CGPoint> {
    cursor().ok()
}

fn cursor() -> Result<CGPoint, DesktopError> {
    let source = CGEventSource::new(Source::CombinedSessionState).map_err(event_error)?;
    Ok(CGEvent::new(source).map_err(event_error)?.location())
}

fn button_events(button: MouseButton) -> (Button, Event, Event, Event) {
    use Event::*;
    match button {
        MouseButton::Left => (Button::Left, LeftMouseDown, LeftMouseUp, LeftMouseDragged),
        MouseButton::Right => (
            Button::Right,
            RightMouseDown,
            RightMouseUp,
            RightMouseDragged,
        ),
        MouseButton::Middle => (
            Button::Center,
            OtherMouseDown,
            OtherMouseUp,
            OtherMouseDragged,
        ),
    }
}

fn modifier(code: u16) -> Flags {
    match code {
        KeyCode::COMMAND | KeyCode::RIGHT_COMMAND => Flags::CGEventFlagCommand,
        KeyCode::SHIFT | KeyCode::RIGHT_SHIFT => Flags::CGEventFlagShift,
        KeyCode::OPTION | KeyCode::RIGHT_OPTION => Flags::CGEventFlagAlternate,
        KeyCode::CONTROL | KeyCode::RIGHT_CONTROL => Flags::CGEventFlagControl,
        KeyCode::FUNCTION => Flags::CGEventFlagSecondaryFn,
        KeyCode::CAPS_LOCK => Flags::CGEventFlagAlphaShift,
        _ => Flags::empty(),
    }
}

fn keycode(key: &str) -> Result<u16, DesktopError> {
    use KeyCode as K;
    let name = key.to_ascii_lowercase();
    // ANSI positions from Carbon Events.h. Text uses Unicode events below.
    const ANSI: &str = "asdfhgzxcv\0bqweryt123465=97-80]ou[ip\0lj'k;\\,/nm.";
    if name.len() == 1
        && key != "\0"
        && let Some(code) = ANSI.find(&name)
    {
        return Ok(code as u16);
    }
    Ok(match name.as_str() {
        "cmd" | "command" | "meta" | "super" | "win" => K::COMMAND,
        "shift" => K::SHIFT,
        "option" | "alt" => K::OPTION,
        "ctrl" | "control" => K::CONTROL,
        "fn" => K::FUNCTION,
        "return" | "enter" => K::RETURN,
        "space" | " " => K::SPACE,
        "tab" => K::TAB,
        "backspace" => K::DELETE,
        "delete" | "del" => K::FORWARD_DELETE,
        "esc" | "escape" => K::ESCAPE,
        "home" => K::HOME,
        "end" => K::END,
        "pageup" | "page_up" => K::PAGE_UP,
        "pagedown" | "page_down" => K::PAGE_DOWN,
        "up" | "arrowup" => K::UP_ARROW,
        "down" | "arrowdown" => K::DOWN_ARROW,
        "left" | "arrowleft" => K::LEFT_ARROW,
        "right" | "arrowright" => K::RIGHT_ARROW,
        "\x60" => K::ANSI_GRAVE,
        _ => name
            .strip_prefix('f')
            .and_then(|s| s.parse::<usize>().ok())
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| {
                [
                    K::F1,
                    K::F2,
                    K::F3,
                    K::F4,
                    K::F5,
                    K::F6,
                    K::F7,
                    K::F8,
                    K::F9,
                    K::F10,
                    K::F11,
                    K::F12,
                ]
                .get(i)
                .copied()
            })
            .ok_or_else(|| DesktopError::InvalidInput(format!("key {key}")))?,
    })
}

impl Driver for MacDesktop {
    fn core(&self) -> &DesktopCore {
        &self.core
    }

    fn monitors(&self) -> Result<Vec<MonitorInfo>, DesktopError> {
        let current = screens()?;
        let monitors: Vec<MonitorInfo> = current.iter().map(Screen::info).collect();
        *self.screens.write().unwrap() = current;
        Ok(monitors)
    }

    fn capture(&self, bounds: Rect) -> Result<RgbaImage, DesktopError> {
        let current = self.screens.read().unwrap().clone();
        screen::capture(&current, bounds, None)
    }

    fn capture_scaled(&self, bounds: Rect, target: (u32, u32)) -> Result<RgbaImage, DesktopError> {
        let current = self.screens.read().unwrap().clone();
        screen::capture(&current, bounds, Some(target))
    }

    fn text_entry_uncertain(&self) -> bool {
        text_entry_unknown_focus()
    }

    fn active_window(&self) -> Result<Option<WindowInfo>, DesktopError> {
        let current = self.screens.read().unwrap().clone();
        let mut window = screen::active_window(&current);
        if let Some(window) = &mut window
            && window.editable.is_none()
        {
            // The active window's title/app comes from Quartz, which does not
            // know the focused control; the AX focus gives that one fact.
            window.editable = focused_text_editable();
        }
        Ok(window)
    }

    /// On-screen window list for `focus_window` ranking. Without it the
    /// handler falls back to `open -a <target>`, which can only launch an app
    /// and cannot select one existing window among several.
    fn list_windows(
        &self,
    ) -> impl Future<Output = Result<Option<Vec<FocusCandidate>>, DesktopError>> + Send {
        async { Ok(screen::window_candidates()) }
    }

    fn focus_window_by_id(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<bool, DesktopError>> + Send {
        let id = id.to_owned();
        async move { screen::activate_window(&id) }
    }

    fn pointer(&self) -> Result<Option<(i32, i32, bool, bool)>, DesktopError> {
        let p = cursor()?;
        Ok(self
            .screens
            .read()
            .unwrap()
            .iter()
            .find(|s| s.points.contains(&p))
            .map(|s| {
                let (x, y) = s.to_pixels(p);
                let down = |b| unsafe { CGEventSourceButtonState(Source::CombinedSessionState, b) };
                (x, y, down(Button::Left), down(Button::Right))
            }))
    }

    fn move_to(&self, x: i32, y: i32) -> Result<(), DesktopError> {
        let p = self
            .screens
            .read()
            .unwrap()
            .iter()
            .find(|s| s.pixels.contains(x, y))
            .ok_or_else(|| DesktopError::InvalidInput(format!("display gap ({x}, {y})")))?
            .to_point(x, y);
        let state = self.input.lock().unwrap();
        let (button, kind) = match state.held.last() {
            Some(&button) => {
                let (b, _, _, drag) = button_events(button);
                (b, drag)
            }
            None => (Button::Left, Event::MouseMoved),
        };
        let event = CGEvent::new_mouse_event(source()?, kind, p, button).map_err(event_error)?;
        post(&event);
        Ok(())
    }

    fn click_count(&self, count: u8) {
        self.input.lock().unwrap().clicks = count;
    }

    fn button(&self, button: MouseButton, pressed: bool) -> Result<(), DesktopError> {
        let mut state = self.input.lock().unwrap();
        let (b, down, up, _) = button_events(button);
        let p = cursor()?;
        let event = CGEvent::new_mouse_event(source()?, if pressed { down } else { up }, p, b)
            .map_err(event_error)?;
        event.set_integer_value_field(Field::MOUSE_EVENT_CLICK_STATE, state.clicks.max(1).into());
        post(&event);
        state.held.retain(|&held| held != button);
        if pressed {
            state.held.push(button);
        }
        Ok(())
    }

    fn wheel(&self, delta: i32) -> Result<(), DesktopError> {
        let p = cursor()?;
        check_access()?;
        // The create-rule event is released after posting, just as CGEvent::drop does.
        unsafe {
            let wheel = CGEventCreateScrollWheelEvent2(
                std::ptr::null_mut(),
                ScrollEventUnit::LINE,
                1,
                delta,
                0,
                0,
            );
            if wheel.is_null() {
                return Err(event_error(()));
            }
            CGEventSetLocation(wheel, p);
            CGEventSetIntegerValueField(wheel, Field::EVENT_SOURCE_USER_DATA, marker());
            CGEventPost(Tap::HID, wheel);
            CFRelease(wheel.cast());
        }
        Ok(())
    }

    fn paste_chord(&self) -> Vec<String> {
        vec!["Meta".into(), "v".into()]
    }

    fn before_key(&self, key: &str, pressed: bool) -> Result<(), DesktopError> {
        if pressed {
            let cmd_held = self
                .input
                .lock()
                .unwrap()
                .flags
                .contains(Flags::CGEventFlagCommand);
            if protected::is_protected_key_down(key, cmd_held) {
                check_protected_entry()?;
            }
        }
        Ok(())
    }

    fn key(&self, key: &str, pressed: bool) -> Result<(), DesktopError> {
        let code = keycode(key)?;
        let event = CGEvent::new_keyboard_event(source()?, code, pressed).map_err(event_error)?;
        let mut state = self.input.lock().unwrap();
        let flag = modifier(code);
        if !flag.is_empty() {
            state.flags.set(flag, pressed);
            event.set_type(Event::FlagsChanged);
        }
        event.set_flags(state.flags);
        post(&event);
        Ok(())
    }

    async fn type_text(&self, text: &str) -> Result<(), DesktopError> {
        // A line break is a real Return key, not a control character in a
        // Unicode string event: most apps ignore "\n" in setString but every
        // editor (Notes, TextEdit, a browser textarea) inserts a line on
        // Return. CRLF and a lone CR both type one line break.
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        driver::type_chars(&text, |ch| {
            check_protected_entry()?;
            let source = source()?;
            if ch == '\n' {
                let down = CGEvent::new_keyboard_event(source.clone(), KeyCode::RETURN, true)
                    .map_err(event_error)?;
                let up = CGEvent::new_keyboard_event(source, KeyCode::RETURN, false)
                    .map_err(event_error)?;
                let state = self.input.lock().unwrap();
                for event in [down, up] {
                    event.set_flags(state.flags);
                    post(&event);
                }
                return Ok(());
            }
            let down = CGEvent::new_keyboard_event(source.clone(), 0, true).map_err(event_error)?;
            let up = CGEvent::new_keyboard_event(source, 0, false).map_err(event_error)?;
            let mut buf = [0; 2];
            let text = ch.encode_utf16(&mut buf);
            for event in [down, up] {
                event.set_string_from_utf16_unchecked(text);
                post(&event);
            }
            Ok(())
        })
        .await
    }

    fn input_events(&self) -> BoxStream<'static, Result<InputEvent, DesktopError>> {
        monitor::events(self.screens.clone())
    }

    fn caps(&self) -> Capabilities {
        Self::initial_capabilities()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denied_permissions_name_the_setting_and_can_be_rechecked() {
        for setting in ["Accessibility", "Input Monitoring", "Screen Recording"] {
            assert!(matches!(
                require_permission(false, setting),
                Err(DesktopError::Unavailable(message)) if message.contains(setting)
            ));
            require_permission(true, setting).unwrap();
        }
    }

    #[test]
    fn hud_snapshot_detects_transient_visibility_and_requires_both_ids() {
        let mut state = HudState::default();
        assert_eq!(state.snapshot(), Some(([0; 3], 0)));
        state.begin_show();
        assert_eq!(state.snapshot(), None);
        state.publish(Some(Hud {
            ids: [1, 0, 0],
            ids_complete: false,
            panel: None,
            pill: Some(CGRect::default()),
            pill_surface: Some(CGRect::default()),
            pill_ignoring: false,
        }));
        assert_eq!(state.snapshot(), None);
        let hud = Hud {
            ids: [1, 2, 0],
            ids_complete: true,
            panel: None,
            pill: Some(CGRect::default()),
            pill_surface: Some(CGRect::default()),
            pill_ignoring: false,
        };
        state.publish(Some(hud));
        let shown = state.snapshot().unwrap();
        assert!(state.post_capture_covered(shown));
        state.publish(Some(Hud {
            ids: [1, 0, 0],
            ids_complete: true,
            panel: None,
            pill: None,
            pill_surface: None,
            pill_ignoring: false,
        }));
        assert!(state.post_capture_covered(shown));
        assert!(state.window_retired(shown.1, 2));
        assert!(!state.window_retired(shown.1, 1));
        assert!(!state.window_retired(shown.1, 3));
        state.publish(Some(Hud {
            ids: [1, 2, 3],
            ids_complete: true,
            panel: Some(CGRect::default()),
            pill: Some(CGRect::default()),
            pill_surface: Some(CGRect::default()),
            pill_ignoring: false,
        }));
        assert!(!state.post_capture_covered(shown));
        state.publish(None);
        assert!(!state.post_capture_covered(shown));
        state.publish(Some(hud));
        let before = state.snapshot().unwrap();
        state.publish(None);
        assert!(state.post_capture_covered(before));
        assert!(!state.window_retired(shown.1, 2));
        assert!(state.window_retired(before.1, 2));
        state.begin_show();
        assert!(state.snapshot().is_none());
        assert!(!state.window_retired(before.1, 2));
        assert!(!state.post_capture_covered(before));
    }

    #[test]
    fn tray_only_panel_geometry_does_not_block_capture() {
        let mut state = HudState::default();
        let ids = [1, 0, 3];
        state.publish(Some(Hud {
            ids,
            ids_complete: valid_hud(ids, false, true),
            pill: None,
            pill_surface: Some(CGRect::default()),
            pill_ignoring: false,
            panel: None,
        }));
        assert!(state.snapshot().is_some());
    }

    #[test]
    fn incomplete_visible_ids_invalidate_a_capture_even_if_the_hud_hides() {
        let mut state = HudState::default();
        let hud = Hud {
            ids: [1, 2, 0],
            ids_complete: true,
            pill: None,
            pill_surface: None,
            pill_ignoring: false,
            panel: None,
        };
        state.publish(Some(hud));
        let before = state.snapshot().unwrap();
        state.publish(Some(Hud {
            ids: [1, 0, 0],
            ids_complete: false,
            ..hud
        }));
        state.publish(None);
        assert!(!state.post_capture_covered(before));
    }

    #[test]
    fn command_chords_distinguish_backspace_from_forward_delete() {
        assert_eq!(keycode("Cmd").unwrap(), KeyCode::COMMAND);
        assert_eq!(keycode("C").unwrap(), KeyCode::ANSI_C);
        assert_eq!(keycode("Backspace").unwrap(), KeyCode::DELETE);
        assert_eq!(keycode("Delete").unwrap(), KeyCode::FORWARD_DELETE);
        assert_eq!(keycode("F12").unwrap(), KeyCode::F12);
        assert!(keycode("F0").is_err());
        assert!(keycode("unknown").is_err());
    }
}
