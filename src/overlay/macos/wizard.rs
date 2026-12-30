//! Host side of the graphical first-launch wizard on macOS.
//!
//! The AppKit window itself lives in `wizard.m` (rendered pixels in, pointer
//! and keyboard events out). This module owns the [`WizardWindow`] state,
//! marshals frames to the main run loop that `run_with_appkit` pumps, and
//! blocks the calling worker thread until the window either saves the
//! configuration or is closed.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::sync::{Mutex, mpsc};

use crate::config::{AppConfig, EnvFileStore};
use crate::i18n::{Locale, MsgKey};
use crate::overlay::wizard::{WizardEvent, WizardWindow};
use crate::overlay::{NativeOverlay, OverlayError};
use crate::permissions::{self, PermissionStatus};

const EVENT_MOVE: c_int = 1;
const EVENT_DOWN: c_int = 2;
const EVENT_EXIT: c_int = 3;
const EVENT_KEY: c_int = 4;
const EVENT_SCROLL: c_int = 5;
const EVENT_CLOSE: c_int = 6;
const EVENT_PASTE: c_int = 7;
const EVENT_COPY: c_int = 8;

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
}

/// Raw window event as delivered by the Objective-C view.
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

/// Opaque AppKit window pointer moving between threads by message only.
struct WindowHandle(*mut c_void);
// SAFETY: the pointer is only dereferenced on the main run loop by AppKit.
unsafe impl Send for WindowHandle {}

/// A rendered frame ready for the main thread to upload.
struct Frame {
    pixels: Vec<u8>,
    width: i32,
    height: i32,
}

fn open_window(title: &str, width: i32, height: i32) -> Result<(WindowHandle, f64), OverlayError> {
    let title = CString::new(title).map_err(|_| OverlayError::Backend("wizard title".into()))?;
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
        return Err(OverlayError::Unavailable("wizard window".into()));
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

fn frame_of(window: &mut WizardWindow, scale: f32) -> Frame {
    let screen = window.render(scale);
    Frame {
        pixels: screen.pixels.data().to_vec(),
        width: screen.pixels.width() as i32,
        height: screen.pixels.height() as i32,
    }
}

/// Run the first-launch setup window. Blocks the calling worker thread until
/// the window either saves a configuration (returns `Some`) or is closed
/// without one (returns `None`). Must be called while `run_with_appkit` is
/// pumping the main run loop.
pub fn run(
    root: &Path,
    config_path: &Path,
    locale: Locale,
    permissions: Vec<PermissionStatus>,
) -> Result<Option<AppConfig>, OverlayError> {
    let store = EnvFileStore::new(root.join("env"));
    run_with_store(root, config_path, locale, permissions, &store)
}

/// Same as [`run`], with the credential store injected for tests.
pub fn run_with_store(
    root: &Path,
    config_path: &Path,
    locale: Locale,
    permissions: Vec<PermissionStatus>,
    store: &EnvFileStore,
) -> Result<Option<AppConfig>, OverlayError> {
    let (tx, rx) = mpsc::channel::<RawEvent>();
    *EVENTS.lock().unwrap() = Some(tx);

    let mut window = WizardWindow::with_permissions(root, permissions);
    window.set_locale(locale);
    let (w, h) = window.size();

    // Open on the main run loop and fetch the backing scale.
    let (tx_open, rx_open) = mpsc::channel::<Result<(WindowHandle, f64), OverlayError>>();
    let title = window.wizard().gui_text(MsgKey::SetupTitle).to_owned();
    if !NativeOverlay::dispatch_appkit(move || {
        let _ = tx_open.send(open_window(&title, w, h));
    }) {
        *EVENTS.lock().unwrap() = None;
        return Err(OverlayError::Unavailable("main run loop".into()));
    }
    let opened = rx_open
        .recv()
        .map_err(|_| OverlayError::Backend("wizard open".into()))?;
    let (handle, scale) = match opened {
        Ok(open) => open,
        Err(error) => {
            *EVENTS.lock().unwrap() = None;
            return Err(error);
        }
    };
    let scale = scale as f32;

    // First frame.
    let first = frame_of(&mut window, scale);
    present_frame(&handle, first);

    let mut result = None;
    loop {
        let Ok(event) = rx.recv() else {
            break;
        };
        let mut changed = false;
        let mut event_out = WizardEvent::None;
        match event.kind {
            EVENT_MOVE | EVENT_EXIT => {
                let point = if event.kind == EVENT_EXIT {
                    None
                } else {
                    Some((event.x.round() as i32, event.y.round() as i32))
                };
                match point {
                    Some((x, y)) => changed = window.hover_at(x, y),
                    None => {
                        // Leaving the window clears hover.
                        changed = window.hover_at(-1, -1);
                    }
                }
            }
            EVENT_DOWN => {
                let (x, y) = (event.x.round() as i32, event.y.round() as i32);
                window.hover_at(x, y);
                event_out = window.click(x, y);
                changed = true;
            }
            EVENT_SCROLL => {
                // AppKit positive delta scrolls content up; the model list
                // moves its viewport the opposite way.
                changed = window.scroll_by(-(event.y * 24.) as i32);
            }
            EVENT_KEY => {
                use crossterm::event::KeyCode;
                let mapped =
                    super::settings::named_key(event.key).or_else(|| match event.text.as_str() {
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
                    super::settings::set_clipboard(text);
                }
            }
            EVENT_CLOSE => {
                event_out = WizardEvent::Quit;
            }
            _ => {}
        }
        match event_out {
            WizardEvent::None => {}
            WizardEvent::Quit => {
                result = None;
                break;
            }
            WizardEvent::RequestPermission(permission) => {
                let outcome = permissions::request(permission);
                window.permission_requested(outcome);
                changed = true;
            }
            WizardEvent::OpenSettings(permission) => {
                permissions::open_settings(permission);
                window.set_notice_text(
                    window
                        .wizard()
                        .gui_text(MsgKey::SetupPermitRequested)
                        .to_owned(),
                );
                changed = true;
            }
            WizardEvent::Save => match window.save(config_path, &store) {
                Ok(config) => {
                    result = Some(config);
                    break;
                }
                Err(error) => {
                    let key = if error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::AlreadyExists)
                    {
                        MsgKey::SetupConflict
                    } else {
                        MsgKey::TuiSaveFailed
                    };
                    window.save_failed(key);
                    changed = true;
                }
            },
        }
        if changed {
            let frame = frame_of(&mut window, scale);
            present_frame(&handle, frame);
        }
    }

    close_window(&handle);
    *EVENTS.lock().unwrap() = None;
    Ok(result)
}

/// Start the graphical first-launch wizard for `config_path`. Returns
/// `Some(config)` after a successful save, `None` if the user closed the
/// window. The caller only invokes this while `run_with_appkit` is pumping.
pub fn run_setup_wizard(
    root: &Path,
    config_path: &Path,
) -> Result<Option<AppConfig>, OverlayError> {
    let permissions = permissions::probe_all();
    run(root, config_path, Locale::detect_system(), permissions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_events_are_queued_for_the_blocking_loop() {
        let (tx, rx) = mpsc::channel();
        *EVENTS.lock().unwrap() = Some(tx);
        let text = CString::new("hello").unwrap();
        on_event(EVENT_PASTE, 1., 2., text.as_ptr(), 0, 0);
        *EVENTS.lock().unwrap() = None;
        let event = rx.try_recv().unwrap();
        assert_eq!(event.kind, EVENT_PASTE);
        assert_eq!(event.text, "hello");
        assert_eq!((event.x, event.y), (1., 2.));
    }
}
