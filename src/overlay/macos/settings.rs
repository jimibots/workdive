//! Host side of the graphical settings window on macOS.
//!
//! The AppKit window comes from `wizard.m` (same pixel-presenting view the
//! setup wizard uses). This module owns the [`SettingsWindow`] state, keeps
//! it on a worker thread, and pumps rendered frames to the main run loop.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use crate::i18n::Locale;
use crate::overlay::settings::{self, SettingsEvent, SettingsWindow};
use crate::overlay::{NativeOverlay, OverlayError};
use crate::permissions;

const EVENT_MOVE: c_int = 1;
const EVENT_DOWN: c_int = 2;
const EVENT_EXIT: c_int = 3;
const EVENT_KEY: c_int = 4;
const EVENT_SCROLL: c_int = 5;
const EVENT_CLOSE: c_int = 6;
const EVENT_PASTE: c_int = 7;
const EVENT_COPY: c_int = 8;

/// macOS virtual key codes that carry no text (`event.characters` is a control
/// character or empty). Arrow/Home/End/Forward-Delete map to editor motions.
pub(super) fn named_key(code: i32) -> Option<crossterm::event::KeyCode> {
    use crossterm::event::KeyCode;
    Some(match code {
        51 => KeyCode::Backspace,
        117 => KeyCode::Delete,
        123 => KeyCode::Left,
        124 => KeyCode::Right,
        125 => KeyCode::Down,
        126 => KeyCode::Up,
        115 => KeyCode::Home,
        119 => KeyCode::End,
        36 | 76 => KeyCode::Enter,
        48 => KeyCode::Tab,
        53 => KeyCode::Esc,
        _ => return None,
    })
}

type RawCallback = extern "C" fn(c_int, f64, f64, *const c_char, c_int, c_int);

unsafe extern "C" {
    fn dd_wizard_open(
        title: *const c_char,
        width: c_int,
        height: c_int,
        callback: RawCallback,
        scale_out: *mut f64,
    ) -> *mut c_void;
    fn dd_wizard_present(handle: *mut c_void, rgba: *const u8, width: c_int, height: c_int);
    fn dd_wizard_close(handle: *mut c_void);
    fn dd_wizard_set_clipboard(utf8: *const c_char);
}

pub(super) fn set_clipboard(text: &str) {
    let Ok(text) = CString::new(text) else {
        return;
    };
    let _ = NativeOverlay::dispatch_appkit(move || unsafe {
        dd_wizard_set_clipboard(text.as_ptr());
    });
}

struct RawEvent {
    kind: c_int,
    x: f64,
    y: f64,
    text: String,
    key: c_int,
}

static EVENTS: Mutex<Option<mpsc::Sender<RawEvent>>> = Mutex::new(None);

extern "C" fn on_event(
    kind: c_int,
    x: f64,
    y: f64,
    text: *const c_char,
    key: c_int,
    _flags: c_int,
) {
    let text = if text.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    };
    if let Some(tx) = EVENTS.lock().unwrap().as_ref() {
        let _ = tx.send(RawEvent {
            kind,
            x,
            y,
            text,
            key,
        });
    }
}

struct WindowHandle(*mut c_void);
unsafe impl Send for WindowHandle {}

struct Frame {
    pixels: Vec<u8>,
    width: i32,
    height: i32,
}

fn open_window(title: &str, width: i32, height: i32) -> Result<(WindowHandle, f64), OverlayError> {
    let title = CString::new(title).map_err(|_| OverlayError::Backend("settings title".into()))?;
    let mut scale = 0f64;
    let raw = unsafe {
        dd_wizard_open(
            title.as_ptr(),
            width,
            height,
            on_event,
            &mut scale as *mut f64,
        )
    };
    if raw.is_null() {
        return Err(OverlayError::Unavailable("settings window".into()));
    }
    if !scale.is_finite() || scale <= 0. {
        scale = 1.;
    }
    Ok((WindowHandle(raw), scale))
}

fn present_frame(handle: &WindowHandle, frame: Frame) {
    let ptr = handle.0 as usize;
    let _ = NativeOverlay::dispatch_appkit(move || {
        let ptr = ptr as *mut c_void;
        unsafe {
            dd_wizard_present(ptr, frame.pixels.as_ptr(), frame.width, frame.height);
        }
    });
}

fn close_window(handle: &WindowHandle) {
    let ptr = handle.0 as usize;
    let _ = NativeOverlay::dispatch_appkit(move || unsafe {
        dd_wizard_close(ptr as *mut c_void);
    });
}

fn frame_of(window: &mut SettingsWindow, scale: f32) -> Frame {
    let screen = window.render(scale);
    Frame {
        pixels: screen.pixels.data().to_vec(),
        width: screen.pixels.width() as i32,
        height: screen.pixels.height() as i32,
    }
}

/// Open the settings window and block until it closes. Must be called while
/// `run_with_appkit` is pumping the main run loop.
pub fn run(root: &Path, config_path: &Path) -> Result<(), OverlayError> {
    let (tx, rx) = mpsc::channel::<RawEvent>();
    *EVENTS.lock().unwrap() = Some(tx);
    let mut window = SettingsWindow::new(root, config_path);
    window.set_locale(Locale::detect_system());
    let (w, h) = window.size();
    let title = settings::window_title(window.locale);

    let (tx_open, rx_open) = mpsc::channel::<Result<(WindowHandle, f64), OverlayError>>();
    if !NativeOverlay::dispatch_appkit(move || {
        let _ = tx_open.send(open_window(&title, w, h));
    }) {
        *EVENTS.lock().unwrap() = None;
        return Err(OverlayError::Unavailable("main run loop".into()));
    }
    let opened = rx_open
        .recv()
        .map_err(|_| OverlayError::Backend("settings open".into()))?;
    let (handle, scale) = match opened {
        Ok(open) => open,
        Err(error) => {
            *EVENTS.lock().unwrap() = None;
            return Err(error);
        }
    };
    let scale = scale as f32;
    present_frame(&handle, frame_of(&mut window, scale));

    loop {
        let event = if window.download_active() {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(event) => event,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // A download is running: re-render to pick up its state.
                    present_frame(&handle, frame_of(&mut window, scale));
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            let Ok(event) = rx.recv() else {
                break;
            };
            event
        };
        let mut changed = false;
        let mut event_out = SettingsEvent::None;
        match event.kind {
            EVENT_MOVE | EVENT_EXIT => {
                if event.kind == EVENT_EXIT {
                    changed = window.hover_at(-1, -1);
                } else {
                    changed = window.hover_at(event.x.round() as i32, event.y.round() as i32);
                }
            }
            EVENT_DOWN => {
                let (x, y) = (event.x.round() as i32, event.y.round() as i32);
                window.hover_at(x, y);
                event_out = window.click(x, y);
                changed = true;
            }
            EVENT_SCROLL => {
                changed = window.scroll_by(-(event.y * 24.) as i32);
            }
            EVENT_KEY => {
                use crossterm::event::KeyCode;
                let mapped = named_key(event.key).or_else(|| match event.text.as_str() {
                    "\r" | "\n" => Some(KeyCode::Enter),
                    "\u{1b}" => Some(KeyCode::Esc),
                    "\u{7f}" | "\u{8}" => Some(KeyCode::Backspace),
                    s if s.chars().count() == 1
                        && !s.chars().next().is_some_and(char::is_control) =>
                    {
                        s.chars().next().map(KeyCode::Char)
                    }
                    _ => None,
                });
                if let Some(key) = mapped {
                    event_out = window.key(key);
                    changed = true;
                }
            }
            EVENT_PASTE => {
                changed = window.paste(&event.text);
            }
            EVENT_COPY => {
                if let Some(text) = window.copy_text() {
                    set_clipboard(text);
                }
            }
            EVENT_CLOSE => {
                event_out = SettingsEvent::Close;
            }
            _ => {}
        }
        match event_out {
            SettingsEvent::None => {}
            SettingsEvent::Close => break,
            SettingsEvent::RequestPermission(permission) => {
                let outcome = permissions::request(permission);
                window.permission_requested(outcome);
                changed = true;
            }
            SettingsEvent::OpenSettings(permission) => {
                permissions::open_settings(permission);
                changed = true;
            }
            SettingsEvent::DownloadEngine(_) | SettingsEvent::Save => {
                changed = true;
            }
        }
        if changed {
            present_frame(&handle, frame_of(&mut window, scale));
        }
    }
    close_window(&handle);
    *EVENTS.lock().unwrap() = None;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVENTS_KEY: i32 = 4;

    #[test]
    fn raw_events_keep_the_key_code() {
        let (tx, rx) = mpsc::channel();
        *EVENTS.lock().unwrap() = Some(tx);
        on_event(EVENTS_KEY, 0., 0., std::ptr::null(), 51, 0);
        *EVENTS.lock().unwrap() = None;
        let event = rx.try_recv().unwrap();
        assert_eq!(event.kind, EVENTS_KEY);
        assert_eq!(event.key, 51);
        assert_eq!(event.text, "");
    }

    #[test]
    fn editing_keys_without_text_map_to_editor_motions() {
        use crossterm::event::KeyCode;
        assert_eq!(named_key(51), Some(KeyCode::Backspace));
        assert_eq!(named_key(117), Some(KeyCode::Delete));
        assert_eq!(named_key(123), Some(KeyCode::Left));
        assert_eq!(named_key(124), Some(KeyCode::Right));
        assert_eq!(named_key(48), Some(KeyCode::Tab));
        assert_eq!(named_key(36), Some(KeyCode::Enter));
        assert_eq!(named_key(53), Some(KeyCode::Esc));
        assert_eq!(named_key(0), None);
    }
}
