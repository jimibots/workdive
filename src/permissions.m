// System permission prompts for the first-launch setup on macOS.
// Each request function shows the system's own prompt (or brings the user to
// the prompt) and returns 1 when the permission is already granted.
#include <ApplicationServices/ApplicationServices.h>
#include <stdlib.h>

int dd_permission_preflight_screen_capture(void) {
    return CGPreflightScreenCaptureAccess() ? 1 : 0;
}

int dd_permission_preflight_accessibility(void) {
    return CGPreflightPostEventAccess() ? 1 : 0;
}

int dd_permission_preflight_input_monitoring(void) {
    return CGPreflightListenEventAccess() ? 1 : 0;
}

int dd_permission_request_screen_capture(void) {
    if (CGPreflightScreenCaptureAccess()) return 1;
    CGRequestScreenCaptureAccess();
    return CGPreflightScreenCaptureAccess() ? 1 : 0;
}

int dd_permission_request_accessibility(void) {
    if (CGPreflightPostEventAccess()) return 1;
    CGRequestPostEventAccess();
    return CGPreflightPostEventAccess() ? 1 : 0;
}

int dd_permission_request_input_monitoring(void) {
    if (CGPreflightListenEventAccess()) return 1;
    CGRequestListenEventAccess();
    return CGPreflightListenEventAccess() ? 1 : 0;
}
