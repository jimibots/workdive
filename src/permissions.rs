//! System permissions needed for desktop control.
//!
//! The first launch asks for each permission in turn: `probe` reports the
//! current state without prompting, `request` asks the operating system so the
//! user can confirm, and `open_settings` jumps straight to the matching
//! settings pane for users who prefer to grant it by hand.
//!
//! Probing never opens a permission prompt. `request` is the only place the
//! prompting APIs are invoked.
//!
//! All three permissions are required: a missing Input Monitoring grant makes
//! the physical-input monitor unavailable, which pauses the session.

use serde::{Deserialize, Serialize};

/// One system permission that WorkDive may need.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SystemPermission {
    /// Capture the screen (macOS: Screen Recording).
    ScreenCapture,
    /// Inject pointer and keyboard input (macOS: Accessibility).
    InputInjection,
    /// Observe physical pointer and keyboard input (macOS: Input Monitoring).
    InputMonitoring,
}

impl SystemPermission {
    pub const ALL: [Self; 3] = [
        Self::ScreenCapture,
        Self::InputInjection,
        Self::InputMonitoring,
    ];

    /// Whether the permission is required before the first launch can leave
    /// the permission step. Input Monitoring is required too: without it the
    /// monitor cannot be installed and every session starts paused, so the
    /// wizard no longer lets it pass as an optional warning.
    pub fn required(self) -> bool {
        true
    }

    /// Localization key for this permission's display name.
    pub fn label_key(self) -> crate::i18n::MsgKey {
        use crate::i18n::MsgKey::*;
        match self {
            Self::ScreenCapture => SetupPermitScreenCapture,
            Self::InputInjection => SetupPermitAccessibility,
            Self::InputMonitoring => SetupPermitInputMonitoring,
        }
    }

    /// Localization key describing why WorkDive asks for this permission.
    pub fn reason_key(self) -> crate::i18n::MsgKey {
        use crate::i18n::MsgKey::*;
        match self {
            Self::ScreenCapture => SetupPermitScreenCaptureWhy,
            Self::InputInjection => SetupPermitAccessibilityWhy,
            Self::InputMonitoring => SetupPermitInputMonitoringWhy,
        }
    }
}

/// Current state of one permission, as reported by the operating system.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionState {
    /// The user has granted this permission.
    Granted,
    /// The user has not granted it yet, and may still be asked.
    Denied,
    /// The platform never asks for this permission.
    Unsupported,
}

impl PermissionState {
    pub fn granted(self) -> bool {
        matches!(self, Self::Granted)
    }

    /// Whether this permission is in a state the wizard can move on from:
    /// granted, or not applicable on this platform.
    pub fn satisfied(self) -> bool {
        matches!(self, Self::Granted | Self::Unsupported)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionStatus {
    pub permission: SystemPermission,
    pub state: PermissionState,
}

/// Result of a permission request. `Pending` means the operating system
/// showed its prompt or opened System Settings; the user must act there and
/// the caller should `probe` again to see the outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestOutcome {
    Granted,
    Pending,
    Unsupported,
}

/// Probe every permission this platform supports, in asking order. Never prompts.
pub fn probe_all() -> Vec<PermissionStatus> {
    SystemPermission::ALL
        .into_iter()
        .map(|permission| PermissionStatus {
            permission,
            state: probe(permission),
        })
        .collect()
}

/// True when every permission WorkDive needs is granted or not applicable on
/// this platform (all three are required on macOS).
pub fn all_required_granted(statuses: &[PermissionStatus]) -> bool {
    statuses
        .iter()
        .all(|s| s.state.satisfied() || !s.permission.required())
}

/// Probe the current state of one permission without prompting.
pub fn probe(permission: SystemPermission) -> PermissionState {
    platform::probe(permission)
}

/// Ask the operating system for one permission. The user sees the system's
/// own prompt; when the system will not ask again, the matching System
/// Settings pane opens instead.
pub fn request(permission: SystemPermission) -> RequestOutcome {
    platform::request(permission)
}

/// Open the system settings pane for one permission, for users who prefer to
/// grant it by hand rather than through the prompt.
pub fn open_settings(permission: SystemPermission) {
    platform::open_settings(permission);
}

/// Ask once for a permission that is missing at start-up (for example Input
/// Monitoring when the resident daemon launches outside the first-run wizard).
/// Returns true when it was already granted or the platform asked. On macOS
/// the system only shows its prompt while the grant decision is undetermined;
/// afterwards this is a silent no-op and the pause message points at the
/// settings pane.
pub fn request_if_denied(permission: SystemPermission) -> bool {
    if probe(permission) == PermissionState::Granted {
        return true;
    }
    matches!(
        request(permission),
        RequestOutcome::Granted | RequestOutcome::Pending
    )
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{PermissionState, RequestOutcome, SystemPermission};
    use std::os::raw::c_int;

    // Implemented in src/permissions.m, compiled by build.rs.
    unsafe extern "C" {
        fn dd_permission_preflight_screen_capture() -> c_int;
        fn dd_permission_preflight_accessibility() -> c_int;
        fn dd_permission_preflight_input_monitoring() -> c_int;
        fn dd_permission_request_screen_capture() -> c_int;
        fn dd_permission_request_accessibility() -> c_int;
        fn dd_permission_request_input_monitoring() -> c_int;
    }

    pub fn probe(permission: SystemPermission) -> PermissionState {
        let granted = unsafe {
            match permission {
                SystemPermission::ScreenCapture => dd_permission_preflight_screen_capture(),
                SystemPermission::InputInjection => dd_permission_preflight_accessibility(),
                SystemPermission::InputMonitoring => dd_permission_preflight_input_monitoring(),
            }
        };
        if granted != 0 {
            PermissionState::Granted
        } else {
            PermissionState::Denied
        }
    }

    pub fn request(permission: SystemPermission) -> RequestOutcome {
        let granted = unsafe {
            match permission {
                SystemPermission::ScreenCapture => dd_permission_request_screen_capture(),
                SystemPermission::InputInjection => dd_permission_request_accessibility(),
                SystemPermission::InputMonitoring => dd_permission_request_input_monitoring(),
            }
        };
        if granted != 0 {
            RequestOutcome::Granted
        } else {
            RequestOutcome::Pending
        }
    }

    pub fn open_settings(permission: SystemPermission) {
        let anchor = match permission {
            SystemPermission::ScreenCapture => "Privacy_ScreenCapture",
            SystemPermission::InputInjection => "Privacy_Accessibility",
            SystemPermission::InputMonitoring => "Privacy_ListenEvent",
        };
        let url = format!("x-apple.systempreferences:com.apple.preference.security?{anchor}");
        let _ = std::process::Command::new("open").arg(url).status();
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use super::{PermissionState, RequestOutcome, SystemPermission};

    pub fn probe(_permission: SystemPermission) -> PermissionState {
        // Linux Wayland portals and Windows UAC are handled by their own
        // backends; there is no per-process permission list to ask for.
        PermissionState::Unsupported
    }

    pub fn request(_permission: SystemPermission) -> RequestOutcome {
        RequestOutcome::Unsupported
    }

    pub fn open_settings(_permission: SystemPermission) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probing_lists_one_status_per_permission_and_never_panics() {
        let statuses = probe_all();
        assert_eq!(statuses.len(), SystemPermission::ALL.len());
        for status in &statuses {
            assert!(matches!(
                status.state,
                PermissionState::Granted | PermissionState::Denied | PermissionState::Unsupported
            ));
        }
    }

    #[test]
    fn readiness_requires_every_permission_including_input_monitoring() {
        let status = |permission, state| PermissionStatus { permission, state };
        assert!(!all_required_granted(&[status(
            SystemPermission::ScreenCapture,
            PermissionState::Denied
        )]));
        // Unsupported (non-macOS) means there is nothing to grant here.
        assert!(all_required_granted(&[status(
            SystemPermission::ScreenCapture,
            PermissionState::Unsupported
        )]));
        assert!(!all_required_granted(&[
            status(SystemPermission::ScreenCapture, PermissionState::Granted),
            status(SystemPermission::InputInjection, PermissionState::Granted),
            status(SystemPermission::InputMonitoring, PermissionState::Denied),
        ]));
        assert!(all_required_granted(&[
            status(SystemPermission::ScreenCapture, PermissionState::Granted),
            status(SystemPermission::InputInjection, PermissionState::Granted),
            status(SystemPermission::InputMonitoring, PermissionState::Granted),
        ]));
        assert!(!all_required_granted(&[
            status(SystemPermission::ScreenCapture, PermissionState::Granted),
            status(SystemPermission::InputInjection, PermissionState::Denied),
        ]));
    }

    #[test]
    fn every_permission_has_a_distinct_label_and_reason() {
        use std::collections::HashSet;
        let labels: HashSet<_> = SystemPermission::ALL
            .iter()
            .map(|p| p.label_key())
            .collect();
        let reasons: HashSet<_> = SystemPermission::ALL
            .iter()
            .map(|p| p.reason_key())
            .collect();
        assert_eq!(labels.len(), SystemPermission::ALL.len());
        assert_eq!(reasons.len(), SystemPermission::ALL.len());
    }
}
