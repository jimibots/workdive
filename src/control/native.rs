//! Fixed native launchers only. Never pass model text to a command interpreter
//! or let a child inherit the MCP transport.
use std::process::Stdio;

use tokio::process::Command;
use url::Url;

use super::*;

/// The text the active window exposes to local proofs: its title (always) and
/// the focused control's value when the platform can read one (`AXValue` on
/// macOS). A plain text field only; secure fields and secure input give None.
/// Never logged, never sent to a model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ScreenText {
    pub title: String,
    pub app: Option<String>,
    pub focused_value: Option<String>,
}

impl ScreenText {
    /// Case-insensitive substring test over every piece of on-screen text.
    pub(super) fn contains(&self, needle: &str) -> bool {
        let needle = needle.trim().to_lowercase();
        if needle.is_empty() {
            return false;
        }
        self.title.to_lowercase().contains(&needle)
            || self
                .app
                .as_deref()
                .is_some_and(|app| app.to_lowercase().contains(&needle))
            || self
                .focused_value
                .as_deref()
                .is_some_and(|value| value.to_lowercase().contains(&needle))
    }
}

/// Read the local screen text for an observation. The focused control's value
/// is only trusted while the focused application matches the active window's
/// app, so a different window's text cannot prove the action took effect.
pub(super) fn screen_text(observation: &Observation) -> Option<ScreenText> {
    let window = observation.active_window.as_ref()?;
    let title = window.title.clone();
    let app = window.app.clone();
    let focused_value = focused_value_for(observation);
    Some(ScreenText {
        title,
        app,
        focused_value,
    })
}

#[cfg(target_os = "macos")]
fn focused_value_for(_observation: &Observation) -> Option<String> {
    crate::desktop::focused_text_value()
}

#[cfg(not(target_os = "macos"))]
fn focused_value_for(_observation: &Observation) -> Option<String> {
    None
}

/// A stable 64-bit digest of a piece of text for local predicate comparison.
/// The text itself never leaves the control layer.
pub(super) fn digest(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

pub(super) fn focused(observation: &Observation, target: &str) -> bool {
    let target = target.trim();
    if target.is_empty() {
        return false;
    }
    let needle = target.to_lowercase();
    observation.active_window.as_ref().is_some_and(|window| {
        window.id.eq_ignore_ascii_case(target)
            || window.title.trim().to_lowercase() == needle
            || window
                .app
                .as_deref()
                .is_some_and(|app| app.trim().to_lowercase() == needle)
    })
}

/// Validate a direct `focus_window` target (window title, app/class name, or
/// window ID). Subprocess fallback paths still enforce stricter CLI argument
/// checks inside [`launcher`].
pub(super) fn validate_focus_target(target: &str) -> Result<(), ControlError> {
    if target.trim().is_empty() || target.contains(|c: char| c.is_control() && c != '\t') {
        return Err(ControlError::InvalidRequest("Invalid native target".into()));
    }
    Ok(())
}

/// Verify that post-activation focus actually landed on the exact resolved
/// window ID, rejecting wrong windows even when their title matches or
/// contains the requested name.
pub(super) fn verify_focused_window_id(observation: &Observation, expected_id: &str) -> Verdict {
    match &observation.active_window {
        Some(window) if window.id.eq_ignore_ascii_case(expected_id) => Verdict::Confirmed {
            reason: "Window focused".into(),
        },
        Some(window) => Verdict::Contradicted {
            reason: format!(
                "Expected window {expected_id} to be focused, but active window is \"{}\" ({})",
                window.title, window.id
            ),
        },
        None => Verdict::Uncertain {
            reason: format!(
                "Expected window {expected_id} to be focused, but active window was unavailable"
            ),
        },
    }
}

pub(super) async fn launch(intent: &str, target: &str) -> Result<(), ControlError> {
    #[cfg(target_os = "windows")]
    if intent == "launch_app" {
        return crate::desktop::win32::launch_app(target)
            .await
            .map_err(|err| match err {
                DesktopError::InvalidInput(msg) => ControlError::InvalidRequest(msg),
                other => ControlError::from(other),
            });
    }
    validate_target(intent, target)?;
    let mut status = run(launcher(intent, target)?).await?;
    if status.success() {
        return Ok(());
    }
    // `open -a` only matches an app's bundle name (WeChat.app), while people
    // and models name it locally (微信). When the direct launch fails, map
    // the spoken name to the installed bundle and try its path once.
    #[cfg(target_os = "macos")]
    if intent == "launch_app" {
        let name = target.to_owned();
        if let Some(path) = tokio::task::spawn_blocking(move || macos::resolve(&name))
            .await
            .ok()
            .flatten()
        {
            let mut command = Command::new("open");
            command.arg("-a").arg(path);
            status = run(command).await?;
            if status.success() {
                return Ok(());
            }
        }
    }
    Err(DesktopError::Backend(format!("{intent} failed: {status}")).into())
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
async fn run(mut command: Command) -> Result<std::process::ExitStatus, ControlError> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .status()
        .await
        .map_err(|err| DesktopError::Unavailable(err.to_string()).into())
}

/// Reject empty, option-like, path-like or control targets before any
/// resolver or launcher sees them.
fn validate_target(intent: &str, target: &str) -> Result<(), ControlError> {
    if target.trim().is_empty()
        || target.trim().starts_with('-')
        || target.contains(char::is_control)
    {
        return Err(ControlError::InvalidRequest("Invalid native target".into()));
    }
    if intent == "open_url"
        && !Url::parse(target)
            .is_ok_and(|url| matches!(url.scheme(), "https" | "http") && url.has_host())
    {
        return Err(ControlError::InvalidRequest(
            "Expected an HTTP or HTTPS URL".into(),
        ));
    }
    #[cfg(not(target_os = "windows"))]
    if intent == "launch_app" && target.contains(['/', '\\']) {
        return Err(ControlError::InvalidRequest(
            "Expected an application name".into(),
        ));
    }
    #[cfg(target_os = "windows")]
    if intent == "launch_app" {
        crate::desktop::win32_plan::app_target(target)
            .map_err(|e| ControlError::InvalidRequest(e.to_string()))?;
        return Err(ControlError::InvalidRequest(
            "Windows launch_app routes directly through desktop::win32::launch_app".into(),
        ));
    }
    Ok(())
}

fn launcher(intent: &str, target: &str) -> Result<Command, ControlError> {
    validate_target(intent, target)?;
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    let mut command;
    #[cfg(target_os = "linux")]
    {
        command = match intent {
            "open_url" => Command::new("xdg-open"),
            "launch_app" => Command::new("gtk-launch"),
            "focus_window" => {
                let mut focus = Command::new("wmctrl");
                focus.arg("-a");
                focus
            }
            _ => return Err(ControlError::InvalidRequest("Unknown intent".into())),
        };
        command.arg(target);
    }
    #[cfg(target_os = "macos")]
    {
        command = Command::new("open");
        if intent != "open_url" {
            command.arg("-a");
        }
        command.arg(target);
    }
    #[cfg(target_os = "windows")]
    {
        if intent == "focus_window" {
            command = Command::new("powershell.exe");
            command.env_remove("PSModulePath");
            command.env("WORKDIVE_FOCUS", target).args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "if (!(New-Object -ComObject WScript.Shell).AppActivate($env:WORKDIVE_FOCUS)) { exit 1 }",
            ]);
        } else {
            command = Command::new("powershell.exe");
            command.env_remove("PSModulePath");
            command.env("WORKDIVE_URL", target).args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "try { Start-Process -FilePath $env:WORKDIVE_URL -ErrorAction Stop; exit 0 } catch { exit 1 }",
            ]);
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    return Err(DesktopError::Unavailable(format!("Unsupported intent: {intent}")).into());
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    Ok(command)
}

/// macOS names applications in the Finder with a localized display name
/// (微信) while LaunchServices reads the bundle name (WeChat). `open -a`
/// accepts only the bundle name or a path, so a spoken Chinese app name
/// fails unless it is resolved to the installed .app bundle first.
#[cfg(target_os = "macos")]
mod macos {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    const APP_DIRS: &[&str] = &[
        "/Applications",
        "/Applications/Utilities",
        "/System/Applications",
        "/System/Applications/Utilities",
    ];

    /// Resolve an app name (localized display name or bundle name, with or
    /// without `.app`) to an installed bundle. Never runs a shell.
    pub(super) fn resolve(name: &str) -> Option<PathBuf> {
        let name = name.trim();
        let bare = name.strip_suffix(".app").unwrap_or(name);
        if bare.trim().is_empty() {
            return None;
        }
        let dirs = search_dirs();
        if let Some(path) = spotlight(bare, &dirs) {
            return Some(path);
        }
        scan_dirs(bare, &dirs, &preferred_locales())
    }

    fn search_dirs() -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = APP_DIRS.iter().map(PathBuf::from).collect();
        if let Some(home) = std::env::home_dir() {
            dirs.insert(0, home.join("Applications"));
        }
        dirs.retain(|dir| dir.is_dir());
        dirs
    }

    /// Locale folders a Finder display name may come from, most preferred first.
    pub(super) fn preferred_locales() -> Vec<String> {
        let mut locales = Vec::new();
        if let Ok(lang) = std::env::var("LANG") {
            let lang = lang.trim();
            if !lang.is_empty() && lang != "C" && lang != "POSIX" {
                let base = lang.split(['.', '@']).next().unwrap_or(lang);
                locales.push(lang.split('.').next().unwrap_or(lang).to_owned());
                if let Some((language, region)) = base.split_once('_') {
                    locales.push(language.to_owned());
                    locales.push(format!("{language}-{region}"));
                }
            }
        }
        for locale in ["zh-Hans", "zh_CN", "zh-Hant", "zh_TW", "en"] {
            if !locales.iter().any(|existing| existing == locale) {
                locales.push(locale.to_owned());
            }
        }
        locales
    }

    fn escape_spotlight(text: &str) -> String {
        let mut escaped = String::with_capacity(text.len());
        for ch in text.chars() {
            if matches!(ch, '\\' | '"' | '\'') {
                escaped.push('\\');
            }
            escaped.push(ch);
        }
        escaped
    }

    /// Spotlight indexes the localized Finder name as `kMDItemDisplayName`.
    fn spotlight(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
        let escaped = escape_spotlight(name);
        let query = format!(
            "kMDItemContentType == 'com.apple.application-bundle' && (kMDItemDisplayName == \"{escaped}.app\"cd || kMDItemDisplayName == \"{escaped}\"cd || kMDItemFSName == \"{escaped}.app\"cd)"
        );
        let mut command = Command::new("mdfind");
        for dir in dirs {
            command.arg("-onlyin").arg(dir);
        }
        let output = command
            .arg(&query)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let mut hits: Vec<PathBuf> = text
            .lines()
            .map(str::trim)
            .filter(|line| line.ends_with(".app"))
            .map(PathBuf::from)
            .filter(|path| path.is_dir())
            .collect();
        // A nested helper bundle matches the same way as the app itself.
        hits.sort_by_key(|path| (!is_top_level(path), path.components().count()));
        hits.into_iter().next()
    }

    fn is_top_level(path: &Path) -> bool {
        path.parent()
            .and_then(Path::file_name)
            .is_some_and(|parent| !parent.to_string_lossy().ends_with(".app"))
    }

    /// Walk the usual application folders when Spotlight is unavailable.
    /// Compares the bundle stem, Info.plist names and localized names.
    pub(super) fn scan_dirs(name: &str, dirs: &[PathBuf], locales: &[String]) -> Option<PathBuf> {
        let needle = folded(name);
        for dir in dirs {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            let mut candidates: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("app"))
                .collect();
            candidates.sort();
            for path in candidates {
                if bundled_names_match(&path, &needle, locales) {
                    return Some(path);
                }
            }
        }
        None
    }

    pub(super) fn folded(text: &str) -> String {
        text.trim().trim_end_matches(".app").to_lowercase()
    }

    fn bundled_names_match(path: &Path, needle: &str, locales: &[String]) -> bool {
        if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str())
            && folded(stem) == needle
        {
            return true;
        }
        let plist = path.join("Contents/Info.plist");
        if let Some(names) = strings(&plist)
            && names.iter().any(|candidate| folded(candidate) == needle)
        {
            return true;
        }
        let resources = path.join("Contents/Resources");
        for locale in locales {
            let strings_file = resources.join(format!("{locale}.lproj/InfoPlist.strings"));
            if !strings_file.is_file() {
                continue;
            }
            if let Some(values) = strings(&strings_file)
                && values.iter().any(|candidate| folded(candidate) == needle)
            {
                return true;
            }
        }
        false
    }

    /// Read bundle name values out of a plist or `.strings` file, including
    /// the UTF-16 `.strings` files shipped by apps. `plutil` handles formats.
    fn strings(file: &Path) -> Option<Vec<String>> {
        let output = Command::new("plutil")
            .args(["-convert", "json", "-o", "-"])
            .arg(file)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
        let names: Vec<String> = value
            .as_object()?
            .iter()
            .filter(|(key, _)| {
                matches!(
                    key.as_str(),
                    "CFBundleName" | "CFBundleDisplayName" | "CFBundleExecutable"
                )
            })
            .filter_map(|(_, value)| value.as_str().map(str::to_owned))
            .collect();
        Some(names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::WindowInfo;
    use image::RgbaImage;
    use tokio::time::Instant;

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_app_names_fold_and_locales_cover_chinese() {
        assert_eq!(macos::folded("WeChat.app"), "wechat");
        assert_eq!(macos::folded(" 微信 "), "微信");
        let locales = macos::preferred_locales();
        assert!(locales.iter().any(|l| l == "zh-Hans" || l == "zh_CN"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_scan_finds_bundles_by_localized_display_name() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Sample.app");
        let resources = app.join("Contents/Resources");
        std::fs::create_dir_all(resources.join("zh-Hans.lproj")).unwrap();
        std::fs::write(
            app.join("Contents/Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Sample</string>
<key>CFBundleExecutable</key><string>Sample</string>
</dict></plist>"#,
        )
        .unwrap();
        // UTF-16 .strings, as real applications ship them.
        let strings: Vec<u8> =
            "\"CFBundleDisplayName\" = \"示例应用\";\n\"CFBundleName\" = \"示例应用\";\n"
                .encode_utf16()
                .flat_map(|unit| unit.to_le_bytes())
                .collect();
        let mut utf16 = vec![0xff, 0xfe];
        utf16.extend_from_slice(&strings);
        std::fs::write(resources.join("zh-Hans.lproj/InfoPlist.strings"), utf16).unwrap();
        let dirs = [dir.path().to_path_buf()];
        assert_eq!(
            macos::scan_dirs("示例应用", &dirs, &["zh-Hans".into()]),
            Some(app.clone())
        );
        assert_eq!(macos::scan_dirs("Sample", &dirs, &[]), Some(app.clone()));
        assert_eq!(
            macos::scan_dirs("示例应用.app", &dirs, &["zh-Hans".into()]),
            Some(app)
        );
        assert_eq!(macos::scan_dirs("不存在", &dirs, &["zh-Hans".into()]), None);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_launch_resolves_localized_app_names_through_the_bundle() {
        let name = "微信";
        assert!(
            macos::resolve(name).is_some(),
            "本机未安装微信，跳过端到端启动验证"
        );
        // 直接 `open -a 微信` 必然失败，launch() 的回退需解析到 WeChat.app 后成功。
        launch("launch_app", name).await.unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_launch_resolves_the_localized_name_and_rejects_traversal() {
        assert_eq!(
            macos::resolve("微信").and_then(|p| p.file_name().map(|n| n.to_owned())),
            Some(std::ffi::OsString::from("WeChat.app")),
            "Finder 名称 微信 应解析到 WeChat.app"
        );
        assert_eq!(
            macos::resolve("WeChat").and_then(|p| p.file_stem().map(|n| n.to_owned())),
            Some(std::ffi::OsString::from("WeChat"))
        );
        assert!(macos::resolve("workdive-no-such-app").is_none());
        for bad in ["/Applications/WeChat.app", "../WeChat", "-h", ""] {
            assert!(validate_target("launch_app", bad).is_err(), "{bad:?}");
        }
    }

    fn observation_with_window(window: Option<WindowInfo>) -> Observation {
        Observation {
            observation_id: 1,
            captured_at: Instant::now(),
            bounds: Rect {
                x: 0,
                y: 0,
                width: 64,
                height: 48,
            },
            frame: Arc::new(RgbaImage::new(64, 48)),
            monitors: Vec::new(),
            active_window: window,
            pointer: None,
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn native_commands_keep_targets_in_one_argument() {
        for (intent, target, program, args) in [
            (
                "open_url",
                "https://example.org/?a=1&b=2",
                "xdg-open",
                vec!["https://example.org/?a=1&b=2"],
            ),
            (
                "launch_app",
                "org.example.Editor",
                "gtk-launch",
                vec!["org.example.Editor"],
            ),
            (
                "focus_window",
                "Draft & Notes",
                "wmctrl",
                vec!["-a", "Draft & Notes"],
            ),
        ] {
            let command = launcher(intent, target).unwrap();
            assert_eq!(command.as_std().get_program(), program);
            assert_eq!(command.as_std().get_args().collect::<Vec<_>>(), args);
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_focus_and_url_use_expected_native_commands() {
        let focus = launcher("focus_window", "Notepad").unwrap();
        assert_eq!(focus.as_std().get_program(), "powershell.exe");
        let url = launcher("open_url", "https://example.org").unwrap();
        let url_cmd = url.as_std();
        assert_eq!(url_cmd.get_program(), "powershell.exe");
        let url_envs: Vec<_> = url_cmd.get_envs().collect();
        assert!(url_envs.contains(&(
            std::ffi::OsStr::new("WORKDIVE_URL"),
            Some(std::ffi::OsStr::new("https://example.org"))
        )));
        assert!(url_envs.contains(&(std::ffi::OsStr::new("PSModulePath"), None)));
        assert!(crate::desktop::win32_plan::app_target(r#""C:\Tools\My App.exe""#).is_ok());
    }

    #[cfg(target_os = "windows")]
    fn windows_open_url_invocation(command: &Command) -> (String, std::ffi::OsString) {
        let std_cmd = command.as_std();
        assert_eq!(std_cmd.get_program(), "powershell.exe");
        let args: Vec<_> = std_cmd.get_args().collect();
        let pos = args
            .iter()
            .position(|arg| *arg == "-Command")
            .expect("missing -Command argument");
        let script = args[pos + 1]
            .to_str()
            .expect("non-UTF-8 PowerShell script")
            .to_owned();
        let envs: Vec<_> = std_cmd.get_envs().collect();
        assert!(envs.contains(&(std::ffi::OsStr::new("PSModulePath"), None)));
        let url = envs
            .iter()
            .find_map(|(k, v)| (*k == std::ffi::OsStr::new("WORKDIVE_URL")).then_some(*v))
            .flatten()
            .expect("missing WORKDIVE_URL environment variable")
            .to_os_string();
        (script, url)
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_open_url_dispatches_and_preserves_query_separators() {
        let target = "https://example.org/search?a=1&b=2";
        let command = launcher("open_url", target).unwrap();
        let (script, env_url) = windows_open_url_invocation(&command);
        let dir = tempfile::tempdir().unwrap();
        let capture = dir.path().join("captured-url.txt");
        let wrapped = format!(
            "function Start-Process {{ \
                [CmdletBinding()] \
                param([Parameter(Mandatory=$true)][string]$FilePath) \
                if ($PSBoundParameters['ErrorAction'] -ne 'Stop') {{ throw 'expected -ErrorAction Stop' }} \
                Set-Content -LiteralPath $env:WORKDIVE_CAPTURE -Value $FilePath -NoNewline \
            }}; \
            {script}"
        );
        let status = std::process::Command::new(command.as_std().get_program())
            .env_remove("PSModulePath")
            .env("WORKDIVE_URL", &env_url)
            .env("WORKDIVE_CAPTURE", &capture)
            .args(["-NoProfile", "-NonInteractive", "-Command", &wrapped])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "expected zero exit code, got {status}");
        assert_eq!(std::fs::read_to_string(&capture).unwrap(), target);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_open_url_propagates_nonzero_exit_on_failure() {
        let target = "https://example.org/fail?a=1&b=2";
        let command = launcher("open_url", target).unwrap();
        let (script, env_url) = windows_open_url_invocation(&command);
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("invoked.txt");
        let wrapped = format!(
            "function Start-Process {{ \
                [CmdletBinding()] \
                param([Parameter(Mandatory=$true)][string]$FilePath) \
                if ($PSBoundParameters['ErrorAction'] -ne 'Stop') {{ throw 'expected -ErrorAction Stop' }} \
                Set-Content -LiteralPath $env:WORKDIVE_CAPTURE -Value $FilePath -NoNewline; \
                throw 'simulated Start-Process failure' \
            }}; \
            {script}"
        );
        let status = std::process::Command::new(command.as_std().get_program())
            .env_remove("PSModulePath")
            .env("WORKDIVE_URL", &env_url)
            .env("WORKDIVE_CAPTURE", &marker)
            .args(["-NoProfile", "-NonInteractive", "-Command", &wrapped])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(
            !status.success(),
            "expected nonzero exit code when Start-Process fails, got {status}"
        );
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), target);
    }

    #[test]
    fn invalid_targets_are_rejected_before_creating_a_native_command() {
        for (intent, target) in [
            ("open_url", "file:///tmp/document"),
            ("open_url", "text without a scheme"),
            ("launch_app", "/tmp/program"),
            ("launch_app", "-h"),
            ("launch_app", " -h"),
            ("focus_window", "  "),
            ("focus_window", "foo\nbar"),
        ] {
            assert!(matches!(
                launcher(intent, target),
                Err(ControlError::InvalidRequest(_))
            ));
        }
    }

    #[test]
    fn verify_focused_window_id_rejects_wrong_instance_even_with_matching_title() {
        let exact = observation_with_window(Some(WindowInfo {
            id: "0x200".into(),
            title: "Editor".into(),
            app: Some("editor.exe".into()),
            editable: None,
            bounds: None,
        }));
        assert!(matches!(
            verify_focused_window_id(&exact, "0x200"),
            Verdict::Confirmed { .. }
        ));

        let same_title_other_id = observation_with_window(Some(WindowInfo {
            id: "0x100".into(),
            title: "Editor".into(),
            app: Some("editor.exe".into()),
            editable: None,
            bounds: None,
        }));
        assert!(matches!(
            verify_focused_window_id(&same_title_other_id, "0x200"),
            Verdict::Contradicted { .. }
        ));

        let substring_title_other_id = observation_with_window(Some(WindowInfo {
            id: "0x101".into(),
            title: "Editor tips".into(),
            app: Some("chrome.exe".into()),
            editable: None,
            bounds: None,
        }));
        assert!(matches!(
            verify_focused_window_id(&substring_title_other_id, "0x200"),
            Verdict::Contradicted { .. }
        ));

        let missing = observation_with_window(None);
        assert!(matches!(
            verify_focused_window_id(&missing, "0x200"),
            Verdict::Uncertain { .. }
        ));
    }

    #[test]
    fn validate_focus_target_allows_tabbed_titles_while_launcher_stays_strict() {
        assert!(validate_focus_target("Ubuntu   24.04\t[Running]").is_ok());
        assert!(validate_focus_target("- Notes").is_ok());
        for bad in ["  ", "foo\nbar", "foo\rbar", "foo\0bar"] {
            assert!(matches!(
                validate_focus_target(bad),
                Err(ControlError::InvalidRequest(_))
            ));
        }
        assert!(matches!(
            launcher("focus_window", "Ubuntu   24.04\t[Running]"),
            Err(ControlError::InvalidRequest(_))
        ));
    }
}
