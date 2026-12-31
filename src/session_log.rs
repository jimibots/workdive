//! Session log: what the operator said to WorkDive, typed or spoken.
//!
//! One JSON line per submitted command (`~/.config/workdive/session-log.jsonl`),
//! newest last, capped at [`MAX_ENTRIES`]. Each entry keeps the local time, the
//! source (`text` for typed input, `voice` for a spoken transcript) and the
//! words themselves. The HUD panel and the TUI show the list and can clear it;
//! clearing truncates the file and the in-memory list together.
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
};

use serde::{Deserialize, Serialize};

/// Entries kept in memory and on disk before the oldest are dropped.
pub const MAX_ENTRIES: usize = 500;

/// Where the words came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// Typed into the HUD, the TUI or the CLI.
    Text,
    /// Transcribed from the microphone.
    Voice,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Local RFC 3339 timestamp (`2026-12-31T17:14:00+08:00`).
    pub at: String,
    pub source: Source,
    pub text: String,
}

impl Entry {
    /// `HH:MM` of the local timestamp, empty when the stamp is malformed.
    pub fn time_label(&self) -> &str {
        self.at.get(11..16).unwrap_or("")
    }
}

/// One printable console row for an entry: the text with control characters
/// folded to spaces so a newline cannot break the line. The caller supplies
/// the localized source tag (`文字` / `语音`, or their translations).
pub fn row(entry: &Entry, tag: &str) -> String {
    let words: String = entry
        .text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    format!("{}  {}  {words}", entry.time_label(), tag.trim())
}

impl std::fmt::Debug for SessionLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionLog").finish_non_exhaustive()
    }
}

#[derive(Default)]
struct Inner {
    path: Option<PathBuf>,
    entries: Vec<Entry>,
}

/// Cheap to clone: every clone addresses the same list and file.
#[derive(Clone, Default)]
pub struct SessionLog {
    inner: Arc<Mutex<Inner>>,
}

impl SessionLog {
    /// Open a log backed by `path`, loading what is already there. `None`
    /// keeps the entries in memory only (used by tests and headless runs).
    pub fn open(path: Option<PathBuf>) -> Self {
        let entries = path.as_deref().map(load).unwrap_or_default();
        Self {
            inner: Arc::new(Mutex::new(Inner { path, entries })),
        }
    }

    /// Append one submitted command. Blank text is ignored.
    pub fn record(&self, source: Source, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        let entry = Entry {
            at: chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            source,
            text: text.to_owned(),
        };
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        inner.entries.push(entry.clone());
        let overflow = inner.entries.len().saturating_sub(MAX_ENTRIES);
        if overflow > 0 {
            inner.entries.drain(..overflow);
        }
        if let Some(path) = &inner.path {
            if overflow > 0 {
                rewrite(path, &inner.entries);
            } else if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
                let line = serde_json::to_string(&entry).unwrap_or_default();
                let _ = writeln!(file, "{line}");
            }
        }
    }

    /// Every entry, oldest first.
    pub fn entries(&self) -> Vec<Entry> {
        self.inner
            .lock()
            .map(|inner| inner.entries.clone())
            .unwrap_or_default()
    }

    /// Drop every entry from memory and from disk. Returns how many were removed.
    pub fn clear(&self) -> usize {
        let Ok(mut inner) = self.inner.lock() else {
            return 0;
        };
        let removed = inner.entries.len();
        inner.entries.clear();
        if let Some(path) = &inner.path
            && let Err(error) = fs::write(path, "")
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%error, "Session log could not be truncated");
        }
        removed
    }
}

fn load(path: &std::path::Path) -> Vec<Entry> {
    let Ok(body) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut entries: Vec<Entry> = body
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let overflow = entries.len().saturating_sub(MAX_ENTRIES);
    if overflow > 0 {
        entries.drain(..overflow);
    }
    entries
}

fn rewrite(path: &std::path::Path, entries: &[Entry]) {
    let body: String = entries
        .iter()
        .filter_map(|entry| serde_json::to_string(entry).ok())
        .map(|line| line + "\n")
        .collect();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Err(error) = fs::write(path, body) {
        tracing::warn!(%error, "Session log could not be rewritten");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_text_and_voice_entries_and_clear_removes_both() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session-log.jsonl");
        let log = SessionLog::open(Some(path.clone()));
        log.record(Source::Text, "打开计算器");
        log.record(Source::Voice, "scroll down");
        log.record(Source::Text, "   ");
        let entries = log.entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].source, Source::Text);
        assert_eq!(entries[0].text, "打开计算器");
        assert_eq!(entries[1].source, Source::Voice);
        assert_eq!(entries[0].time_label().len(), 5);

        // A fresh handle on the same file sees the same entries.
        let reopened = SessionLog::open(Some(path.clone()));
        assert_eq!(reopened.entries(), entries);

        assert_eq!(reopened.clear(), 2);
        assert!(reopened.entries().is_empty());
        assert_eq!(fs::read_to_string(&path).unwrap(), "");
        assert!(SessionLog::open(Some(path)).entries().is_empty());
    }

    #[test]
    fn a_console_row_tags_the_source_and_folds_control_characters() {
        let entry = Entry {
            at: "2026-12-31T19:01:02+08:00".into(),
            source: Source::Voice,
            text: "open\nSettings".into(),
        };
        let row = row(&entry, "语音");
        assert_eq!(row, "19:01  语音  open Settings");
    }

    #[test]
    fn the_oldest_entries_are_dropped_past_the_cap() {
        let log = SessionLog::open(None);
        for n in 0..(MAX_ENTRIES + 7) {
            log.record(Source::Text, &format!("line {n}"));
        }
        let entries = log.entries();
        assert_eq!(entries.len(), MAX_ENTRIES);
        assert_eq!(entries[0].text, "line 7");
        assert_eq!(
            entries[MAX_ENTRIES - 1].text,
            format!("line {}", MAX_ENTRIES + 6)
        );
    }
}
