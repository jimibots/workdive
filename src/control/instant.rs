//! Recognizes exact local commands and hands their updates to the control gate.
//!
//! A matched phrase bypasses the model, not the safety gate: it becomes the
//! same `Update` a model turn would propose and passes the same admission.
//! Anything that could be a task ("type a reply to Anna", "open the settings
//! and turn on dark mode") returns `None` and goes to the model.
use std::time::Instant;

use url::Url;

use super::{Action, NormPoint, Target, Update};
use crate::desktop::WindowInfo;

/// Upper bound for `type <text>`; longer input is treated as a task.
const MAX_TYPE_CHARS: usize = 400;
/// Upper bound for a bare domain in `open <domain>`.
const MAX_OPEN_CHARS: usize = 60;
/// A repeated scroll is honoured for this long after the previous one.
const REPEAT_WINDOW: std::time::Duration = std::time::Duration::from_secs(15);
/// A page is this many notches.
const PAGE_NOTCHES: i32 = 8;

/// The last scroll that ran, for `again` / `a little more` / `another page`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LastScroll {
    pub at: Instant,
    pub delta: i32,
}

/// A matched instant command. `browser` marks the shortcuts whose keys mean
/// something else outside a browser: the step rechecks the foreground window
/// before the chord is sent.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Parsed {
    pub update: Update,
    pub browser: bool,
}

impl Parsed {
    fn plain(update: Update) -> Self {
        Self {
            update,
            browser: false,
        }
    }
}

/// Browser-only shortcuts checked against a freshly captured foreground
/// window: the model-prompt fallback re-checks after its capture.
pub(super) fn parse_browser(
    text: &str,
    active_window: Option<&WindowInfo>,
    commands: crate::config::InstantCommands,
) -> Option<Update> {
    parse_commands(text, active_window, None, Instant::now(), commands)
        .filter(|parsed| parsed.browser)
        .map(|parsed| parsed.update)
}

/// The default (extended) instant command set, for the unit tests.
#[cfg(test)]
pub(super) fn parse_with(
    text: &str,
    window: Option<&WindowInfo>,
    last_scroll: Option<LastScroll>,
    now: Instant,
) -> Option<Parsed> {
    parse_commands(
        text,
        window,
        last_scroll,
        now,
        crate::config::InstantCommands::Extended,
    )
}

/// The unified entry point: `text`, the already-known window (from the last
/// frame or a fresh capture; never captured here), the last scroll and now.
///
/// `window` is the foreground app window or any window title. Browser-only
/// shortcuts match only when it is a known browser; with `None` they do not
/// match and the phrase goes to the model. `commands` selects the phrase set:
/// `off` bypasses the matcher entirely, `core` keeps the original
/// scroll/zoom/press/type/open-URL/browser phrases, and `extended` adds
/// `open <app>`, `switch to <app>` and `search <site> for <query>`.
pub(super) fn parse_commands(
    text: &str,
    window: Option<&WindowInfo>,
    last_scroll: Option<LastScroll>,
    now: Instant,
    commands: crate::config::InstantCommands,
) -> Option<Parsed> {
    use crate::config::InstantCommands as Mode;
    if commands == Mode::Off {
        return None;
    }
    let extended = commands == Mode::Extended;
    // `type <text>` slices the literal from the raw input (trailing spaces are
    // part of what was said), so it runs before the sentence-level trim.
    if let Some(update) = typed_text(text.trim_start()) {
        return Some(Parsed::plain(update));
    }
    let text = text.trim();
    if text.is_empty() || text.contains('\n') {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    if text.chars().count() > 80
        // A compound request is a task for the model, never a local command.
        || [" and ", " then ", "然后", "接着", "并且", ";", "，", ","]
            .iter()
            .any(|connector| lower.contains(connector))
    {
        return None;
    }
    let phrase = lower.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
    let phrase = phrase.trim_end_matches(['.', '!', '。', '！']);

    if lower.starts_with("open ") {
        let rest = text["open ".len()..].trim();
        if let Some(update) = open_target(rest) {
            return Some(Parsed::plain(update));
        }
        return extended
            .then(|| open_app(rest, "launch_app"))
            .flatten()
            .map(Parsed::plain);
    }
    if extended {
        if let Some(rest) = switch_target(text) {
            return open_app(rest, "launch_app").map(Parsed::plain);
        }
        if let Some(update) = search_site(text) {
            return Some(Parsed::plain(update));
        }
    }
    if let Some(update) = browser_shortcut(phrase, window) {
        return Some(Parsed {
            update,
            browser: true,
        });
    }
    if let Some(chord) = zoom_chord(phrase) {
        return Some(Parsed::plain(Update::Ready(Action::Key { chord })));
    }
    if let Some(update) = pressed_chord(phrase) {
        return Some(Parsed::plain(update));
    }
    if let Some(delta) = scroll_delta(phrase) {
        return Some(Parsed::plain(scroll_update(delta)));
    }
    if let Some(update) = repeat_scroll(phrase, last_scroll, now) {
        return Some(Parsed::plain(update));
    }
    (phrase == "clear"
        || phrase == "clear screen"
        || phrase == "clear annotations"
        || phrase == "clear overlay"
        || phrase == "清除标注"
        || phrase == "清空标注")
        .then_some(Parsed::plain(Update::Ready(Action::Clear)))
}

fn scroll_update(delta: i32) -> Update {
    Update::Ready(Action::Scroll {
        target: Target::Point(NormPoint { x: 0.5, y: 0.5 }),
        delta,
    })
}

fn browser_shortcut(phrase: &str, window: Option<&WindowInfo>) -> Option<Update> {
    if !is_browser(window) {
        return None;
    }
    let (modifier, back, forward) = crate::desktop::BROWSER_SHORTCUTS;
    let keys: &[&str] = match phrase {
        "next tab" | "下一个标签页" => &["Ctrl", "Tab"],
        "previous tab" | "prev tab" | "上一个标签页" => &["Ctrl", "Shift", "Tab"],
        "select all" | "全选" => &[modifier, "a"],
        "reload" | "refresh" | "刷新" | "刷新页面" | "重新加载" => &[modifier, "r"],
        "back" | "go back" | "后退" | "返回上一页" => &back,
        "forward" | "go forward" | "前进" => &forward,
        "find" | "查找" | "页内查找" => &[modifier, "f"],
        "new tab" | "新标签页" => &[modifier, "t"],
        _ => return None,
    };
    let chord = keys.iter().map(|key| (*key).to_owned()).collect();
    Some(Update::Ready(Action::Key { chord }))
}

fn primary_modifier() -> &'static str {
    if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    }
}

/// `zoom in` / `zoom out`: the platform's zoom shortcut for any app.
fn zoom_chord(phrase: &str) -> Option<Vec<String>> {
    let key = match phrase {
        "zoom in" | "放大" => "=",
        "zoom out" | "缩小" => "-",
        _ => return None,
    };
    Some(vec![primary_modifier().into(), key.into()])
}

/// `press <chord>`, e.g. `press cmd+t`, `press enter`, `press ctrl+shift+tab`.
/// Unknown key names fail the parse so "press the button" stays with the model.
fn pressed_chord(phrase: &str) -> Option<Update> {
    let rest = phrase.strip_prefix("press ")?.trim();
    if rest.is_empty() || rest.chars().count() > 40 {
        return None;
    }
    let mut parts: Vec<&str> = rest.split('+').map(str::trim).collect();
    // "cmd++" means cmd and the plus key: the trailing empty part is "+".
    if parts.len() >= 2 && parts.last() == Some(&"") && rest.ends_with("++") {
        parts.pop();
        parts.pop();
        parts.push("+");
    }
    if parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    let mut chord = Vec::new();
    for raw in parts {
        let key = canonical_key(raw)?;
        // A literal plus can only be the last key of a chord.
        if key == "+" {
            chord.push(key);
            break;
        }
        chord.push(key);
    }
    Some(Update::Ready(Action::Key { chord }))
}

/// Only known key names pass; the chord is sent with the platform spelling.
fn canonical_key(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    let key = match lower.as_str() {
        "cmd" | "command" | "meta" | "super" | "win" | "windows" => "Cmd",
        "ctrl" | "control" => "Ctrl",
        "alt" | "option" => "Alt",
        "shift" => "Shift",
        "enter" | "return" => "Enter",
        "esc" | "escape" => "Escape",
        "tab" => "Tab",
        "space" => "Space",
        "backspace" | "bksp" => "Backspace",
        "delete" | "del" => "Delete",
        "up" | "arrowup" => "Up",
        "down" | "arrowdown" => "Down",
        "left" | "arrowleft" => "Left",
        "right" | "arrowright" => "Right",
        "home" => "Home",
        "end" => "End",
        "pageup" | "page_up" => "PageUp",
        "pagedown" | "page_down" => "PageDown",
        s if s.chars().count() == 1
            && (s.chars().all(|c| c.is_ascii_alphanumeric()) || "-=+[]\\;'`,./".contains(s)) =>
        {
            return Some(s.to_owned());
        }
        s if s.starts_with('f') && s.len() <= 3 && s[1..].chars().all(|c| c.is_ascii_digit()) => {
            return Some(s.to_owned());
        }
        _ => return None,
    };
    Some(key.into())
}

/// `type <text>` (and the Chinese verbs): literal text is typed only when it
/// does not read like a task. A quoted string is taken literally unless its
/// own words form a request ("type \"please send it\"").
fn typed_text(text: &str) -> Option<Update> {
    let (verb, rest) = text.split_once(|c: char| c.is_whitespace() || matches!(c, ':' | '：'))?;
    if !["type", "dictate", "输入", "听写"]
        .iter()
        .any(|v| verb.eq_ignore_ascii_case(v))
    {
        return None;
    }
    // A colon form drops one separator space; a space form keeps the payload
    // as spoken (trailing whitespace stays, like the voice dictation slice).
    let rest = if text[verb.len()..].starts_with([':', '：']) {
        rest.strip_prefix(' ').unwrap_or(rest)
    } else {
        &text[verb.len() + 1..]
    };
    if rest.trim().is_empty() {
        return None;
    }
    let rest = rest.trim_start();
    // Explicit quotes mark literal text: "type \"a reply to Anna\"" types the
    // phrase. Only an obvious multi-request inside quotes still goes to the
    // model (an " and " / " then " / a comma), matching the voice dictation rule.
    let body = match unquote(rest) {
        Some(inner) if !multi_request(inner) => inner,
        Some(_) => return None,
        None if !task_like(rest) => rest,
        None => return None,
    };
    if body.is_empty()
        || body.chars().count() > MAX_TYPE_CHARS
        || body.chars().any(char::is_control)
    {
        return None;
    }
    Some(Update::Ready(Action::Text(body.into())))
}

fn unquote(rest: &str) -> Option<&str> {
    let first = rest.chars().next()?;
    let last = rest.chars().last()?;
    let paired = matches!((first, last), ('"', '"') | ('\'', '\'') | ('“', '”'));
    (paired && rest.chars().count() >= 2)
        .then(|| &rest[first.len_utf8()..rest.len() - last.len_utf8()])
}

/// A phrase that reads like a task rather than literal text: connectors, a
/// comma, or an article at the start ("a reply", "the form").
fn task_like(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    const CONNECTORS: &[&str] = &[
        " and ", " then ", " to ", " for ", " with ", " from ", " into ", " on ", " in ",
    ];
    if CONNECTORS.iter().any(|c| lower.contains(c))
        || lower.starts_with("please ")
        || lower.contains([',', ';', '?', '!'])
    {
        return true;
    }
    const ARTICLES: &[&str] = &["a ", "an ", "the ", "my ", "this ", "that ", "new "];
    ARTICLES.iter().any(|a| lower.starts_with(a))
}

/// Inside explicit quotes only a compound request ("say \"yes\" and \"no\"")
/// goes to the model; a plain quoted phrase is typed as said.
fn multi_request(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    lower.contains(" and ") || lower.contains(" then ") || lower.contains([',', ';'])
}

/// `open <url>` or `open <bare domain>`; a name that reads like an application
/// or a folder (no scheme, no dot-shaped domain) returns None so the model
/// decides how to open it.
fn open_target(target: &str) -> Option<Update> {
    if target.is_empty() || target.starts_with('-') || target.chars().any(char::is_control) {
        return None;
    }
    if target.contains(char::is_whitespace) {
        return None;
    }
    if let Ok(url) = Url::parse(target)
        && matches!(url.scheme(), "http" | "https")
        && url.has_host()
    {
        return Some(Update::SemanticAction {
            intent: "open_url".into(),
            target: target.into(),
            expected_effect: "Open URL".into(),
        });
    }
    // A dictated address may end in a full stop: "Open example.com."
    let bare = target.trim_end_matches('.');
    if bare.len() <= MAX_OPEN_CHARS
        && !bare.contains(char::is_whitespace)
        && looks_like_domain(bare)
    {
        return Some(Update::SemanticAction {
            intent: "open_url".into(),
            target: format!("https://{bare}"),
            expected_effect: "Open URL".into(),
        });
    }
    None
}

fn looks_like_domain(name: &str) -> bool {
    let Some((host, tld)) = name.rsplit_once('.') else {
        return false;
    };
    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || tld.len() > 12
        || !tld.chars().all(|c| c.is_ascii_alphabetic())
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
    {
        return false;
    }
    const TLDS: &[&str] = &[
        "com", "org", "net", "edu", "gov", "io", "ai", "app", "dev", "co", "cn", "uk", "de", "jp",
        "fr", "ru", "info", "me", "tv", "xyz", "tech", "cloud",
    ];
    TLDS.contains(&tld.to_ascii_lowercase().as_str())
}

/// `open <app name>` and `switch to <app name>`: the name goes to the same
/// native launcher a model `launch_app` uses. Anything that reads like a
/// task, a path or a link returns None and stays with the model.
fn open_app(rest: &str, intent: &str) -> Option<Update> {
    let target = rest.trim().trim_end_matches(['.', '!', '。', '！']);
    open_app_name(target).map(|name| Update::SemanticAction {
        intent: intent.into(),
        target: name,
        expected_effect: "Open app".into(),
    })
}

/// `switch to <app>`: a browser tab phrase stays with the model, and the app
/// name follows the same conservative rule as `open <app>`.
fn switch_target(text: &str) -> Option<&str> {
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("switch to ") {
        Some(text["switch to ".len()..].trim())
    } else if lower.starts_with("switch ") {
        let rest = text["switch ".len()..].trim();
        rest.get(..3)
            .filter(|head| head.eq_ignore_ascii_case("to "))
            .map(|_| rest[3..].trim())
    } else {
        None
    }
}

/// Upper bound for an app name in `open <app>`.
const MAX_APP_CHARS: usize = 40;

/// Words that name a thing or a mode rather than an application: the model
/// decides what "open the window" or "switch to dark" means.
const NOT_AN_APP: &[&str] = &[
    "tab",
    "tabs",
    "window",
    "windows",
    "mode",
    "theme",
    "view",
    "account",
    "profile",
    "desktop",
    "space",
    "screen",
    "page",
    "list",
    "grid",
    "it",
    "this",
    "that",
    "them",
    "him",
    "her",
    "here",
    "there",
    "new",
    "a",
    "an",
    "the",
    "my",
    "some",
    "to",
    "for",
    "with",
    "and",
    "then",
    "on",
    "off",
    "dark",
    "light",
    "full",
    "split",
    "private",
    "incognito",
    "background",
    "language",
    "keyboard",
    "layout",
    "settings",
];

/// A spoken app name: short, no path, link or file punctuation, no article or
/// mode word, and written as a name (it starts with a capital letter or a
/// non-Latin character). A lowercase word such as "open notes" or "open
/// inbox" is far more often the start of a task ("open notes app and type…")
/// than an app named exactly that, so it stays with the model; a real app name
/// still reaches the same launcher, just with one planner round-trip. The
/// native launcher has the final say on whether such an application exists.
fn open_app_name(name: &str) -> Option<String> {
    let name = name.trim();
    // An explicit bundle suffix is fine ("Safari.app"); any other dot or a
    // slash reads as a file path or a link and stays with the model.
    let name = match name
        .strip_suffix(".app")
        .or_else(|| name.strip_suffix(".APP"))
    {
        Some(base) => base,
        None if name.contains(['.', '/', '\\', ':']) => return None,
        None => name,
    };
    if name.is_empty()
        || name.chars().count() > MAX_APP_CHARS
        || name.starts_with('-')
        || name.chars().any(char::is_control)
    {
        return None;
    }
    if !name
        .chars()
        .next()
        .is_some_and(|c| c.is_uppercase() || !c.is_ascii())
    {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    let words: Vec<&str> = lower.split_whitespace().collect();
    if words.len() > 3 || words.iter().any(|word| NOT_AN_APP.contains(word)) {
        return None;
    }
    if !name
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '+' | '\'' | '&' | '~'))
    {
        return None;
    }
    // Keep the spoken spelling: the launcher resolves localized names.
    Some(name.to_owned())
}

/// `search <site> for <query>`: only the query is user text; the origin and
/// path are fixed. A query that reads like a follow-up request stays with the
/// model so a compound instruction is never split.
fn search_site(text: &str) -> Option<Update> {
    let lower = text.to_ascii_lowercase();
    let rest = lower.strip_prefix("search ")?;
    let (site, query_lower) = rest.split_once(" for ")?;
    // `to_ascii_lowercase` never changes the byte length, so the query's
    // length locates the same slice in the original spelling.
    let query = text[text.len() - query_lower.len()..].trim();
    let prefix = match site.trim() {
        "youtube" => "https://www.youtube.com/results?search_query=",
        "google" => "https://www.google.com/search?q=",
        "github" => "https://github.com/search?q=",
        "wikipedia" => "https://en.wikipedia.org/wiki/Special:Search?search=",
        _ => return None,
    };
    if query.is_empty() || query.chars().count() > 120 || query.chars().any(char::is_control) {
        return None;
    }
    let query_lower = query.to_ascii_lowercase();
    if [
        " then ",
        " and open ",
        " and click ",
        " and play ",
        " and send ",
        " and type ",
    ]
    .iter()
    .any(|tail| query_lower.contains(tail))
    {
        return None;
    }
    let encoded = url::form_urlencoded::byte_serialize(query.as_bytes()).collect::<String>();
    Some(Update::SemanticAction {
        intent: "open_url".into(),
        target: format!("{prefix}{encoded}"),
        expected_effect: "Open URL".into(),
    })
}

/// `again` / `a little more` reuse the last scroll inside the repeat window;
/// `another page` repeats it, or scrolls one page down with nothing recent.
/// Everything else returns None.
fn repeat_scroll(phrase: &str, last: Option<LastScroll>, now: Instant) -> Option<Update> {
    if matches!(
        phrase,
        "another page" | "one more page" | "next page" | "another" | "下一页"
    ) {
        if let Some(last) = last
            && now.saturating_duration_since(last.at) <= REPEAT_WINDOW
            && last.delta != 0
        {
            return Some(scroll_update(last.delta));
        }
        return Some(scroll_update(-PAGE_NOTCHES));
    }
    let scale = match phrase {
        "again" | "once more" | "one more time" | "再滚一次" | "再来一次" => 1.0,
        "a little more" | "a bit more" | "多滚一点" => 0.5,
        _ => return None,
    };
    let last = last?;
    if now.saturating_duration_since(last.at) > REPEAT_WINDOW || last.delta == 0 {
        return None;
    }
    let delta = (f64::from(last.delta) * scale).round() as i32;
    Some(scroll_update(if delta == 0 {
        last.delta.signum()
    } else {
        delta
    }))
}

fn scroll_delta(phrase: &str) -> Option<i32> {
    // The desktop backends use positive for up (X11 button 4) and negative
    // for down (X11 button 5).
    match phrase {
        "scroll up" | "向上滚" => Some(3),
        "scroll down" | "向下滚" => Some(-3),
        "page up" => Some(8),
        "page down" => Some(-8),
        _ => {
            let (direction, count) = phrase.strip_prefix("scroll ")?.split_once(' ')?;
            let sign = match direction {
                "up" => 1,
                "down" => -1,
                _ => return None,
            };
            match count {
                "a page" | "one page" | "full page" => Some(sign * PAGE_NOTCHES),
                "half a page" | "half page" => Some(sign * (PAGE_NOTCHES / 2)),
                "a little" | "a bit" => Some(sign),
                _ => {
                    let (number, pages) = match count.split_once(' ') {
                        Some((number, "page" | "pages")) => (number, true),
                        None => (count, false),
                        _ => return None,
                    };
                    if !number.bytes().all(|c| c.is_ascii_digit()) || number.is_empty() {
                        return None;
                    }
                    let steps = number.bytes().fold(0, |steps, digit| {
                        (steps * 10 + i32::from(digit - b'0')).min(20)
                    });
                    if steps == 0 {
                        return None;
                    }
                    Some(
                        sign * if pages {
                            (steps * PAGE_NOTCHES).min(20)
                        } else {
                            steps
                        },
                    )
                }
            }
        }
    }
}

pub(super) fn is_browser(window: Option<&WindowInfo>) -> bool {
    const NAMES: &[&str] = &[
        "firefox", "chrome", "chromium", "brave", "safari", "vivaldi", "opera",
    ];
    const TITLE_EXACT: &[&str] = &[
        "firefox",
        "mozilla firefox",
        "google chrome",
        "chromium",
        "brave",
        "safari",
        "vivaldi",
        "opera",
        "microsoft edge",
    ];
    const TITLE_BROWSERS: &[&str] = &[
        "google chrome",
        "chrome",
        "chromium",
        "mozilla firefox",
        "firefox",
        "brave",
        "microsoft edge",
        "edge",
        "vivaldi",
        "opera",
        "safari",
    ];
    let Some(window) = window else { return false };
    let boundary = |c: char| !c.is_alphanumeric();
    let app = window
        .app
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    // Windows reports window classes here. Electron shares Chromium's classes.
    let generic = app.starts_with("chrome_widgetwin_")
        || matches!(
            app.as_str(),
            "chrome_renderwidgethosthwnd" | "mozillawindowclass"
        );
    if !app.is_empty() && !generic {
        // Hyphenated app IDs such as google-chrome and microsoft-edge split into tokens.
        return app
            .split(boundary)
            .any(|token| NAMES.contains(&token) || matches!(token, "msedge" | "edge" | "arc"));
    }
    let title = window.title.trim().to_ascii_lowercase();
    TITLE_EXACT.contains(&title.as_str())
        || TITLE_BROWSERS.iter().any(|browser| {
            title.ends_with(&format!(" - {browser}"))
                || title.ends_with(&format!(" — {browser}"))
                || title.ends_with(&format!(" | {browser}"))
                || title.ends_with(&format!(" ({browser})"))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Option<Update> {
        parse_with(text, None, None, Instant::now()).map(|parsed| parsed.update)
    }

    fn window(app: &str, title: &str) -> WindowInfo {
        WindowInfo {
            editable: None,
            id: String::new(),
            title: title.into(),
            app: Some(app.into()),
            bounds: None,
        }
    }

    fn now() -> Instant {
        Instant::now()
    }

    #[test]
    fn exact_clear_and_scroll_phrases_follow_the_desktop_scroll_sign() {
        for text in [
            "clear",
            "  CLEAR\t SCREEN!  ",
            "clear annotations.",
            "clear overlay",
            "清除标注。",
            "清空标注！",
        ] {
            assert_eq!(parse(text), Some(Update::Ready(Action::Clear)), "{text}");
        }
        for (text, delta) in [
            ("scroll up", 3),
            ("向上滚", 3),
            ("scroll up 5", 5),
            ("scroll up 100000000000000000000", 20),
            ("page up", 8),
            ("scroll down", -3),
            ("向下滚", -3),
            ("scroll down 25", -20),
            ("page down", -8),
            ("scroll down a page", -8),
            ("scroll up half a page", 4),
            ("scroll down 2 pages", -16),
            ("scroll down a little", -1),
            ("scroll down 3 pages", -20),
        ] {
            assert_eq!(
                parse(text),
                Some(Update::Ready(Action::Scroll {
                    target: Target::Point(NormPoint { x: 0.5, y: 0.5 }),
                    delta,
                })),
                "{text}"
            );
        }
    }

    #[test]
    fn rejects_composite_and_unrecognized_commands() {
        for text in [
            "",
            "   ",
            "clear screen AND scroll up",
            "clear THEN next tab",
            "清除标注然后向上滚",
            "清除标注接着向上滚",
            "清除标注并且向上滚",
            "clear;scroll down",
            "clear,scroll down",
            "清除标注，向上滚",
            "scroll down 0",
            "scroll up -5",
            "scroll down 1.5 pages",
            "click here",
            "again",
            "open the settings",
            "open a web page",
            "press the button",
            "zoom the page",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
        let long = format!("open https://example.com/{}", "界".repeat(60));
        assert_eq!(parse(&long), None);
    }

    #[test]
    fn zoom_and_press_parse_to_platform_chords() {
        let primary = primary_modifier();
        assert_eq!(
            parse("zoom in"),
            Some(Update::Ready(Action::Key {
                chord: vec![primary.into(), "=".into()]
            }))
        );
        assert_eq!(
            parse("zoom out"),
            Some(Update::Ready(Action::Key {
                chord: vec![primary.into(), "-".into()]
            }))
        );
        assert_eq!(
            parse("press cmd+t"),
            Some(Update::Ready(Action::Key {
                chord: vec!["Cmd".into(), "t".into()]
            }))
        );
        assert_eq!(
            parse("press control+shift+Tab"),
            Some(Update::Ready(Action::Key {
                chord: vec!["Ctrl".into(), "Shift".into(), "Tab".into()]
            }))
        );
        assert_eq!(
            parse("press enter"),
            Some(Update::Ready(Action::Key {
                chord: vec!["Enter".into()]
            }))
        );
        assert_eq!(
            parse("press cmd++"),
            Some(Update::Ready(Action::Key {
                chord: vec!["Cmd".into(), "+".into()]
            }))
        );
        for text in [
            "press",
            "press ",
            "press  ",
            "press foo+bar",
            "press cmd+",
            "press +t",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn type_types_literal_text_and_leaves_tasks_to_the_model() {
        assert_eq!(
            parse("type hello"),
            Some(Update::Ready(Action::Text("hello".into())))
        );
        assert_eq!(
            parse("Type: MiXeD  字！  "),
            Some(Update::Ready(Action::Text("MiXeD  字！  ".into())))
        );
        assert_eq!(
            parse("type \"a reply to Anna\""),
            Some(Update::Ready(Action::Text("a reply to Anna".into())))
        );
        assert_eq!(
            parse("输入 你好"),
            Some(Update::Ready(Action::Text("你好".into())))
        );
        assert_eq!(
            parse("type \"please send it\""),
            Some(Update::Ready(Action::Text("please send it".into())))
        );
        for text in [
            "type a reply to Anna",
            "type the form",
            "type please send it",
            "type",
            "type   ",
            "type hello, world",
            "type one and two",
            "type \"say yes\" and \"no\"",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
        let long = format!("type {}", "x".repeat(MAX_TYPE_CHARS + 1));
        assert_eq!(parse(&long), None);
    }

    #[test]
    fn open_accepts_urls_and_bare_domains_only() {
        for target in ["https://example.com/Mixed?q=2", "http://localhost:8080"] {
            assert_eq!(
                parse(&format!("  OpEn  {target}  ")),
                Some(Update::SemanticAction {
                    intent: "open_url".into(),
                    target: target.into(),
                    expected_effect: "Open URL".into(),
                })
            );
        }
        assert_eq!(
            parse("open example.com"),
            Some(Update::SemanticAction {
                intent: "open_url".into(),
                target: "https://example.com".into(),
                expected_effect: "Open URL".into(),
            })
        );
        assert_eq!(
            parse("open example.com."),
            Some(Update::SemanticAction {
                intent: "open_url".into(),
                target: "https://example.com".into(),
                expected_effect: "Open URL".into(),
            })
        );
        for text in [
            "open ",
            "open https://",
            "open -https://example.com",
            "open ftp://example.com/",
            "open file:///tmp/example",
            "open https://example.com/ next please",
            "open https://exam\tple.com",
            "open https://example.com/\0abc",
            "open example.com and search",
            "open notes.txt",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn open_and_switch_to_an_app_name_launch_it_while_tasks_stay_with_the_model() {
        let launch = |name: &str| {
            Some(Update::SemanticAction {
                intent: "launch_app".into(),
                target: name.into(),
                expected_effect: "Open app".into(),
            })
        };
        for (text, name) in [
            ("open Safari", "Safari"),
            ("OPEN Notes.", "Notes"),
            ("open Visual Studio Code", "Visual Studio Code"),
            ("switch to Notes", "Notes"),
            ("switch to Safari", "Safari"),
            ("Switch  to  Google Chrome", "Google Chrome"),
        ] {
            assert_eq!(parse(text), launch(name), "{text}");
        }
        for text in [
            "open the settings",
            "open a web page",
            "open notes.txt",
            "open ~/Documents",
            "open /Applications/Safari.app",
            "open the window",
            "open notes",
            "open inbox",
            "open new tab",
            "open my notes",
            "open a new tab",
            "open Settings and turn on dark mode",
            "switch to the next tab",
            "switch to dark",
            "switch to a different window",
            "switch to",
            "switch to it",
            "switch to this",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
        // A quoted browser search is a follow-up task, not a local command.
        for text in [
            "search google for tokio runtime",
            "search google for rust 2024",
            "search github for tokio",
            "search wikipedia for Alan Turing",
            "search youtube for lofi beats",
        ] {
            assert_eq!(
                parse(text),
                Some(Update::SemanticAction {
                    intent: "open_url".into(),
                    target: match text.split_once(" for ").unwrap().0 {
                        "search google" => "https://www.google.com/search?q=".to_owned(),
                        "search github" => "https://github.com/search?q=".to_owned(),
                        "search wikipedia" => {
                            "https://en.wikipedia.org/wiki/Special:Search?search=".to_owned()
                        }
                        _ => "https://www.youtube.com/results?search_query=".to_owned(),
                    } + &url::form_urlencoded::byte_serialize(
                        text.split_once(" for ").unwrap().1.as_bytes(),
                    )
                    .collect::<String>(),
                    expected_effect: "Open URL".into(),
                }),
                "{text}"
            );
        }
        for text in [
            "search google for",
            "search amazon for books",
            "search google",
            "search google for cats then open the top result",
            "search google for cats and open the first link",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
    }

    #[test]
    fn instant_command_modes_gate_extended_phrases() {
        use crate::config::InstantCommands as Mode;
        let now = now();
        let extended = parse_commands("open Safari", None, None, now, Mode::Extended);
        assert!(extended.is_some());
        // `open <app>` is an extended phrase: the core set leaves it to the
        // model, which is how earlier releases behaved.
        assert_eq!(
            parse_commands("open Safari", None, None, now, Mode::Core),
            None
        );
        assert_eq!(
            parse_commands("open Safari", None, None, now, Mode::Off),
            None
        );
        assert_eq!(
            parse_commands("scroll down", None, None, now, Mode::Core).map(|p| p.update),
            parse("scroll down")
        );
        assert_eq!(
            parse_commands("scroll down", None, None, now, Mode::Off),
            None
        );
    }

    #[test]
    fn browser_shortcuts_are_exact_and_require_browser_focus() {
        let mut window = window("Firefox", "Inbox");
        let now = now();
        for text in [
            "select all and press delete",
            "find foo",
            "全选然后删除",
            "刷新并提交",
        ] {
            assert_eq!(parse_with(text, Some(&window), None, now), None, "{text}");
        }
        assert_eq!(
            parse_with("  SELECT   ALL！ ", Some(&window), None, now),
            parse_with("全选", Some(&window), None, now)
        );
        assert_eq!(
            parse_with("new tab", Some(&window), None, now),
            Some(Parsed {
                update: Update::Ready(Action::Key {
                    chord: vec![primary_modifier().into(), "t".into()],
                }),
                browser: true,
            })
        );
        assert_eq!(
            parse_with("新标签页", Some(&window), None, now),
            parse_with("new tab", Some(&window), None, now)
        );
        window.app = Some("Editor".into());
        for text in ["select all", "刷新", "back", "forward", "查找", "new tab"] {
            assert_eq!(parse_with(text, Some(&window), None, now), None);
            assert_eq!(parse_with(text, None, None, now), None);
        }
    }

    #[test]
    fn tab_switching_requires_a_browser_name_or_token() {
        let firefox = window("FireFox", "Inbox");
        let chrome = window("org.chromium.Chromium", "Draft");
        let safari = window("", "Inbox (Safari)");
        let editor = window("Editor", "Knowledge");
        let next = Some(Update::Ready(Action::Key {
            chord: vec!["Ctrl".into(), "Tab".into()],
        }));
        let previous = Some(Update::Ready(Action::Key {
            chord: vec!["Ctrl".into(), "Shift".into(), "Tab".into()],
        }));
        let now = now();
        let parses = |text: &str, w: Option<&WindowInfo>| {
            parse_with(text, w, None, now).map(|parsed| parsed.update)
        };
        for app in [
            "Chrome_WidgetWin_1",
            "chrome_widgetwin_0",
            "Chrome_WidgetWin_2",
            "Chrome_RenderWidgetHostHWND",
        ] {
            assert_eq!(
                parses(
                    "next tab",
                    Some(&window(app, "main.rs — Visual Studio Code"))
                ),
                None
            );
            for title in ["Inbox — Google Chrome", "Inbox — Microsoft Edge"] {
                assert_eq!(parses("next tab", Some(&window(app, title))), next);
            }
        }
        assert_eq!(
            parses(
                "next tab",
                Some(&window("MozillaWindowClass", "Docs — Mozilla Firefox"))
            ),
            next
        );
        assert_eq!(
            parses("next tab", Some(&window("MozillaWindowClass", "Notes"))),
            None
        );
        assert_eq!(parses("next tab", Some(&firefox)), next);
        assert_eq!(parses("下一个标签页", Some(&chrome)), next);
        for text in ["previous tab", "prev tab", "上一个标签页"] {
            assert_eq!(parses(text, Some(&safari)), previous);
        }
        assert_eq!(parses("next tab", Some(&editor)), None);
        assert_eq!(parses("next tab", None), None);
        assert_eq!(parse("next tab"), None);
        for w in [
            window("Editor", "Google Chrome"),
            window("", "Edge Case Handling — VS Code"),
            window("", "Arc"),
            window("", "Microsoft Edgeware"),
            window("", "firefox-notes.md"),
        ] {
            assert_eq!(parses("next tab", Some(&w)), None);
        }
        assert_eq!(
            parses("NEXT TAB!", Some(&window("", "Inbox — Microsoft Edge"))),
            next
        );
    }

    #[test]
    fn again_repeats_the_last_scroll_only_inside_the_window() {
        let now = now();
        let last = |delta: i32, ago: std::time::Duration| LastScroll {
            at: now - ago,
            delta,
        };
        let scroll = |delta: i32| {
            Some(Update::Ready(Action::Scroll {
                target: Target::Point(NormPoint { x: 0.5, y: 0.5 }),
                delta,
            }))
        };
        assert_eq!(
            parse_with(
                "again",
                None,
                Some(last(-5, std::time::Duration::from_secs(3))),
                now
            )
            .map(|p| p.update),
            scroll(-5)
        );
        assert_eq!(
            parse_with(
                "a little more",
                None,
                Some(last(-5, std::time::Duration::from_secs(3))),
                now
            )
            .map(|p| p.update),
            scroll(-3)
        );
        assert_eq!(
            parse_with(
                "again",
                None,
                Some(last(-5, std::time::Duration::from_secs(20))),
                now
            ),
            None
        );
        assert_eq!(parse_with("again", None, None, now), None);
        assert_eq!(
            parse_with("another page", None, None, now).map(|p| p.update),
            scroll(-PAGE_NOTCHES)
        );
        assert_eq!(
            parse_with(
                "another page",
                None,
                Some(last(-5, std::time::Duration::from_secs(3))),
                now
            )
            .map(|p| p.update),
            scroll(-5)
        );
    }
}
