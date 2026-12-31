//! Dated workspace recording: one folder per task under
//! `~/.workdive/workspace/YYYY/MM/DD/HHMM-<topic>/` holding `session.jsonl`
//! (conversation + actions) and `run.md` (a readable digest).
use super::*;
use crate::agent::Workspace;

impl Owner {
    /// Start a new dated session in the workspace for a task command.
    /// Failures are logged, never fatal: recording must not break control.
    /// `record` is false for one-shot instant commands (`clear`, `scroll`,
    /// `next tab`…): they would otherwise create a folder per keypress.
    /// Plain conversation (`record` true, no instant match) always records.
    pub(super) fn workspace_begin(&mut self, topic: &str, record: bool) {
        if !record {
            self.workspace = None;
            self.workspace_reply.clear();
            return;
        }
        let Some(root) = self
            .config
            .workspace_root
            .clone()
            .or_else(Workspace::default_root)
        else {
            return;
        };
        let ws = Workspace::new(root);
        match ws.session_dir(chrono::Local::now(), topic) {
            Ok(dir) => {
                self.workspace = Some(dir);
                self.workspace_reply.clear();
            }
            Err(error) => tracing::warn!(%error, "Workspace session could not be created"),
        }
    }

    fn workspace_append(&mut self, line: serde_json::Value) {
        let Some(dir) = &self.workspace else {
            return;
        };
        let ws = Workspace::new(dir.clone());
        if let Err(error) = ws.append(dir, &line) {
            tracing::warn!(%error, "Workspace record could not be written");
        }
    }

    fn workspace_line(role: &str, kind: &str, text: &str) -> serde_json::Value {
        let ts = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        serde_json::json!({"ts": ts, "role": role, "kind": kind, "text": text})
    }

    /// Record the user's command text.
    pub(super) fn workspace_user(&mut self, text: &str) {
        let line = Self::workspace_line("user", "command", text);
        self.workspace_append(line);
    }

    /// Buffer assistant reply text; flushed when the turn finishes.
    pub(super) fn workspace_reply_delta(&mut self, delta: &str) {
        self.workspace_reply.push_str(delta);
    }

    /// Flush the buffered assistant reply (if any) into the session log.
    pub(super) fn workspace_flush_reply(&mut self) {
        if self.workspace.is_none() {
            self.workspace_reply.clear();
            return;
        }
        let text = std::mem::take(&mut self.workspace_reply);
        if text.trim().is_empty() {
            return;
        }
        let line = Self::workspace_line("assistant", "text", &text);
        self.workspace_append(line);
    }

    /// Record one executed step (action name + disposition).
    pub(super) fn workspace_action(&mut self, action: &str, disposition: &str, confirmed: bool) {
        if self.workspace.is_none() {
            return;
        }
        let ts = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let line = serde_json::json!({
            "ts": ts,
            "role": "tool",
            "kind": "action",
            "tool": action,
            "text": disposition,
            "confirmed": confirmed,
        });
        self.workspace_append(line);
    }
}

/// Human label for the recorded action.
pub(super) fn action_label(action: crate::telemetry::history::HistoryAction) -> &'static str {
    use crate::telemetry::history::HistoryAction as A;
    match action {
        A::Move => "move",
        A::Click => "click",
        A::Drag => "drag",
        A::Scroll => "scroll",
        A::Key => "key",
        A::Text => "text",
        A::Wait => "wait",
        A::Inspect => "inspect",
        A::Launch => "launch",
        A::Focus => "focus",
    }
}
