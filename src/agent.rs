//! The agent's own documents, skills directory and dated workspace.
//!
//! The repository ships templates (`AGENTS.md`, `TOOLS.md`, `PROMPT.md`).
//! On first run they are seeded into `~/.workdive/`, where the operator may
//! edit them; loading reads the operator copy and falls back to the template.
//! Workspace sessions live under `~/.workdive/workspace/YYYY/MM/DD/HHMM-<topic>/`.
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use chrono::Local;

/// Bundled templates (compiled in from the repository root).
pub const TEMPLATE_AGENTS: &str = include_str!("../AGENTS.md");
pub const TEMPLATE_TOOLS: &str = include_str!("../TOOLS.md");
pub const TEMPLATE_PROMPT: &str = include_str!("../PROMPT.md");

/// Session directories kept per workspace before the oldest are pruned.
pub const MAX_SESSIONS: usize = 200;

/// `~/.workdive` — the agent's own home, separate from `~/.config/workdive`.
pub fn home() -> Option<PathBuf> {
    std::env::home_dir().map(|home| home.join(".workdive"))
}

/// `~/.workdive` under an explicit home directory (tests isolate HOME).
pub fn home_under(user_home: &Path) -> PathBuf {
    user_home.join(".workdive")
}

/// One skill card parsed from `<skills>/<name>/SKILL.md` front matter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillCard {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

/// Everything the model sees about itself: three documents plus skills.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentDocs {
    /// `AGENTS.md` — how to work in this project.
    pub agents: String,
    /// `PROMPT.md` — role, task and output format.
    pub prompt: String,
    /// `TOOLS.md` — the tool catalogue (kept short in the prompt).
    pub tools: String,
    pub skills: Vec<SkillCard>,
}

impl AgentDocs {
    pub fn is_empty(&self) -> bool {
        self.agents.is_empty()
            && self.prompt.is_empty()
            && self.tools.is_empty()
            && self.skills.is_empty()
    }

    /// The system-prompt section layered before existing instructions.
    /// `TOOLS.md` is sent as a pointer, not a copy: tool schemas already
    /// travel in the request, and the file exists for humans and hosts.
    pub fn render(&self) -> String {
        let mut out = String::from(
            "WorkDive agent documents. Follow AGENTS.md and PROMPT.md as working instructions; \
             tool schemas are supplied separately.\n",
        );
        if !self.agents.trim().is_empty() {
            out.push_str("\n# AGENTS.md\n");
            out.push_str(self.agents.trim());
            out.push('\n');
        }
        if !self.prompt.trim().is_empty() {
            out.push_str("\n# PROMPT.md\n");
            out.push_str(self.prompt.trim());
            out.push('\n');
        }
        if !self.tools.trim().is_empty() {
            out.push_str(
                "\n# TOOLS.md\nThe tool catalogue lives in ~/.workdive/TOOLS.md; \
                 call the declared tools only.\n",
            );
        }
        if !self.skills.is_empty() {
            out.push_str("\n# Skills (read skills/<name>/SKILL.md when one applies)\n");
            for skill in &self.skills {
                out.push_str(&format!("- {}: {}\n", skill.name, skill.description));
            }
        }
        out
    }
}

/// What seeding created.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeedReport {
    pub root: PathBuf,
    pub created: Vec<String>,
}

/// Create `~/.workdive/`, copy each template that does not exist yet, and make
/// the `skills/` and `workspace/` directories. Existing files are never
/// overwritten: the operator copy is authoritative after the first run.
pub fn seed_at(root: &Path) -> io::Result<SeedReport> {
    for dir in [
        root.to_path_buf(),
        root.join("skills"),
        root.join("workspace"),
    ] {
        fs::create_dir_all(&dir)?;
    }
    let mut created = Vec::new();
    for (name, body) in [
        ("AGENTS.md", TEMPLATE_AGENTS),
        ("TOOLS.md", TEMPLATE_TOOLS),
        ("PROMPT.md", TEMPLATE_PROMPT),
    ] {
        let path = root.join(name);
        if !path.exists() {
            fs::write(&path, body)?;
            created.push(name.to_string());
        }
    }
    Ok(SeedReport {
        root: root.to_path_buf(),
        created,
    })
}

/// Seed into `~/.workdive`. A missing home directory is reported as NotFound.
pub fn seed() -> io::Result<SeedReport> {
    let root = home().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "home unavailable"))?;
    seed_at(&root)
}

/// Read the effective documents from `root`, falling back to the bundled
/// template when the operator copy is missing or empty.
pub fn load_at(root: &Path) -> AgentDocs {
    let read = |name: &str, fallback: &str| -> String {
        match fs::read_to_string(root.join(name)) {
            Ok(text) if !text.trim().is_empty() => text,
            _ => fallback.to_owned(),
        }
    };
    AgentDocs {
        agents: read("AGENTS.md", TEMPLATE_AGENTS),
        prompt: read("PROMPT.md", TEMPLATE_PROMPT),
        tools: read("TOOLS.md", TEMPLATE_TOOLS),
        skills: skills_at(&root.join("skills")),
    }
}

/// Load from `~/.workdive`; `None` when the process has no home directory.
pub fn load() -> Option<AgentDocs> {
    home().map(|root| load_at(&root))
}

/// Every `<dir>/<name>/SKILL.md` whose front matter names it.
pub fn skills_at(dir: &Path) -> Vec<SkillCard> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut cards = Vec::new();
    for entry in entries.flatten() {
        let skill = entry.path().join("SKILL.md");
        let Ok(text) = fs::read_to_string(&skill) else {
            continue;
        };
        if let Some(card) = parse_card(&text, skill) {
            cards.push(card);
        }
    }
    cards.sort_by(|a, b| a.name.cmp(&b.name));
    cards
}

/// Parse the leading `--- name / description ---` block of a SKILL.md.
pub fn parse_card(text: &str, path: PathBuf) -> Option<SkillCard> {
    let mut lines = text.lines().map(str::trim);
    if lines.next()? != "---" {
        return None;
    }
    let mut name = String::new();
    let mut description = String::new();
    for line in lines {
        if line == "---" {
            break;
        }
        if let Some(value) = line.strip_prefix("name:") {
            name = value.trim().trim_matches('"').to_owned();
        } else if let Some(value) = line.strip_prefix("description:") {
            description = value.trim().trim_matches('"').to_owned();
        }
    }
    (!name.is_empty()).then_some(SkillCard {
        name,
        description,
        path,
    })
}

/// A dated workspace session directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace {
    pub root: PathBuf,
}

impl Workspace {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// `~/.workdive/workspace`.
    pub fn default_root() -> Option<PathBuf> {
        home().map(|root| root.join("workspace"))
    }

    /// `YYYY/MM/DD/HHMM-<topic>` for the given local time. The topic is
    /// reduced to a short safe folder name; an existing directory gets `-2`,
    /// `-3`, … so two sessions in the same minute never share files.
    pub fn session_dir(&self, now: chrono::DateTime<Local>, topic: &str) -> io::Result<PathBuf> {
        let day = self.root.join(now.format("%Y/%m/%d").to_string());
        let stem = format!("{}-{}", now.format("%H%M"), topic_slug(topic));
        let mut candidate = day.join(&stem);
        let mut n = 2;
        while candidate.exists() {
            candidate = day.join(format!("{stem}-{n}"));
            n += 1;
        }
        fs::create_dir_all(candidate.join("artifacts"))?;
        Ok(candidate)
    }

    /// Append one JSON line to `<session>/session.jsonl` and refresh `run.md`.
    pub fn append(&self, session: &Path, line: &serde_json::Value) -> io::Result<()> {
        fs::create_dir_all(session)?;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(session.join("session.jsonl"))?;
        writeln!(file, "{}", serde_json::to_string(line).unwrap_or_default())?;
        self.refresh_summary(session)
    }

    /// Rebuild `run.md` from `session.jsonl`: a human-readable digest of the
    /// session (who said what, which actions ran).
    pub fn refresh_summary(&self, session: &Path) -> io::Result<()> {
        let body = fs::read_to_string(session.join("session.jsonl")).unwrap_or_default();
        let mut out = String::from("# Session\n\n");
        for line in body.lines() {
            let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let ts = value["ts"].as_str().unwrap_or_default();
            let role = value["role"].as_str().unwrap_or("event");
            let text = value["text"].as_str().unwrap_or_default();
            let tool = value["tool"].as_str().unwrap_or_default();
            if !tool.is_empty() {
                out.push_str(&format!("- `{ts}` **{role}** `{tool}`\n"));
            } else {
                out.push_str(&format!("- `{ts}` **{role}**: {text}\n"));
            }
        }
        fs::write(session.join("run.md"), out)
    }

    /// Keep the newest `MAX_SESSIONS` session directories (by path, which is
    /// chronological), removing older ones. Returns how many were removed.
    pub fn prune(&self, keep: usize) -> io::Result<usize> {
        let mut sessions = Vec::new();
        collect_sessions(&self.root, &self.root, &mut sessions)?;
        sessions.sort();
        let excess = sessions.len().saturating_sub(keep);
        for dir in sessions.into_iter().take(excess) {
            fs::remove_dir_all(&dir)?;
        }
        Ok(excess)
    }
}

fn collect_sessions(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        // A session leaf holds `session.jsonl`; year/month/day levels do not.
        if path.join("session.jsonl").exists() {
            out.push(
                path.strip_prefix(root)
                    .map(|_| path.clone())
                    .unwrap_or(path),
            );
        } else {
            collect_sessions(root, &path, out)?;
        }
    }
    Ok(())
}

/// A folder-safe topic from the user's first words: on user characters kept,
/// whitespace and separators collapsed to `-`, at most 12 characters.
pub fn topic_slug(text: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = true;
    for ch in text.trim().chars().filter(|c| !c.is_control()) {
        if slug.chars().count() >= 12 {
            break;
        }
        if ch.is_alphanumeric() || ch.is_ascii_digit() || ch == '_' {
            slug.push(ch);
            last_dash = false;
        } else if !last_dash {
            slug.push('-');
            last_dash = true;
        }
    }
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() { "task".into() } else { slug }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(hour: u32, minute: u32) -> chrono::DateTime<Local> {
        use chrono::TimeZone as _;
        Local
            .with_ymd_and_hms(2026, 12, 31, hour, minute, 0)
            .single()
            .unwrap()
    }

    #[test]
    fn seed_copies_templates_once_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("workdive");
        let first = seed_at(&root).unwrap();
        assert_eq!(first.created, ["AGENTS.md", "TOOLS.md", "PROMPT.md"]);
        assert!(root.join("skills").is_dir());
        assert!(root.join("workspace").is_dir());
        assert!(
            fs::read_to_string(root.join("AGENTS.md"))
                .unwrap()
                .contains("在这个项目里")
        );
        // Operator edits survive a second seed.
        fs::write(root.join("AGENTS.md"), "custom rules\n").unwrap();
        let second = seed_at(&root).unwrap();
        assert!(second.created.is_empty());
        assert_eq!(
            fs::read_to_string(root.join("AGENTS.md")).unwrap(),
            "custom rules\n"
        );
    }

    #[test]
    fn load_falls_back_to_the_template_when_the_copy_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let docs = load_at(dir.path());
        assert!(docs.agents.contains("AGENTS.md"));
        assert!(docs.prompt.contains("PROMPT.md"));
        assert!(docs.tools.contains("TOOLS.md"));
        let rendered = docs.render();
        assert!(rendered.contains("# AGENTS.md"));
        assert!(rendered.contains("# PROMPT.md"));
        assert!(rendered.contains("TOOLS.md"));
    }

    #[test]
    fn load_reads_the_operator_copy_and_skill_cards() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("workdive");
        seed_at(&root).unwrap();
        fs::write(root.join("PROMPT.md"), "operator prompt\n").unwrap();
        let skill = root.join("skills/calc/SKILL.md");
        fs::create_dir_all(skill.parent().unwrap()).unwrap();
        fs::write(
            &skill,
            "---\nname: calc\ndescription: 计算器输入\n---\n\nsteps\n",
        )
        .unwrap();
        // A directory without SKILL.md is ignored.
        fs::create_dir_all(root.join("skills/empty")).unwrap();
        let docs = load_at(&root);
        assert!(docs.prompt.contains("operator prompt"));
        assert_eq!(
            docs.skills
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            ["calc"]
        );
        assert!(docs.render().contains("- calc: 计算器输入"));
    }

    #[test]
    fn session_dir_uses_local_date_and_time_and_never_collides() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path().join("workspace"));
        let first = ws.session_dir(at(16, 30), "打开计算器并输入算式").unwrap();
        let expected = dir
            .path()
            .join("workspace/2026/12/31/1630-打开计算器并输入算式");
        assert_eq!(first, expected);
        assert!(first.join("artifacts").is_dir());
        let second = ws.session_dir(at(16, 30), "打开计算器并输入算式").unwrap();
        assert_eq!(
            second,
            dir.path()
                .join("workspace/2026/12/31/1630-打开计算器并输入算式-2")
        );
    }

    #[test]
    fn topic_slug_is_short_safe_and_never_empty() {
        assert_eq!(topic_slug("打开计算器并输入算式"), "打开计算器并输入算式");
        assert_eq!(topic_slug("  hello   world  "), "hello-world");
        assert_eq!(topic_slug("a/b\\c:d?e"), "a-b-c-d-e");
        assert_eq!(topic_slug(""), "task");
        assert!(topic_slug(&"x".repeat(100)).chars().count() <= 12);
    }

    #[test]
    fn append_writes_session_jsonl_and_refreshes_run_md() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path().join("ws"));
        let session = ws.session_dir(at(9, 5), "总结这份文档").unwrap();
        ws.append(
            &session,
            &serde_json::json!({"ts":"2026-12-31T09:05:00+08:00","role":"user","kind":"command","text":"总结这份文档"}),
        )
        .unwrap();
        ws.append(
            &session,
            &serde_json::json!({"ts":"2026-12-31T09:05:03+08:00","role":"assistant","kind":"text","text":"已总结"}),
        )
        .unwrap();
        ws.append(
            &session,
            &serde_json::json!({"ts":"2026-12-31T09:05:04+08:00","role":"tool","kind":"action","tool":"click","text":"Executed"}),
        )
        .unwrap();
        let lines = fs::read_to_string(session.join("session.jsonl")).unwrap();
        assert_eq!(lines.lines().count(), 3);
        let md = fs::read_to_string(session.join("run.md")).unwrap();
        assert!(md.contains("**user**: 总结这份文档"));
        assert!(md.contains("**assistant**: 已总结"));
        assert!(md.contains("**tool** `click`"));
    }

    #[test]
    fn prune_keeps_the_newest_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path().join("ws"));
        for minute in 0..4 {
            let session = ws.session_dir(at(10, minute), "task").unwrap();
            ws.append(
                &session,
                &serde_json::json!({"ts":"t","role":"user","text":"x"}),
            )
            .unwrap();
        }
        assert_eq!(ws.prune(2).unwrap(), 2);
        let mut left = Vec::new();
        collect_sessions(&dir.path().join("ws"), &dir.path().join("ws"), &mut left).unwrap();
        assert_eq!(left.len(), 2);
        assert!(
            left.iter()
                .all(|p| p.file_name().unwrap().to_string_lossy().as_ref() >= "1002")
        );
    }
}
