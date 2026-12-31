//! Keeps TOOLS.md, skills/ and the bundled agent templates in step with the
//! code they describe.

use std::fs;
use std::path::Path;

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/");

fn read(path: &str) -> String {
    fs::read_to_string(format!("{ROOT}{path}")).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn brain_tool_names() -> Vec<String> {
    let source = read("src/models/brain/tools.rs");
    let start = source
        .find("pub(in crate::models) fn declarations")
        .unwrap();
    let end = source[start..].find("\n}").unwrap() + start;
    let body = &source[start..end];
    let mut names = Vec::new();
    for chunk in body.split("function(").skip(1) {
        // Each declaration starts with a quoted name, optionally after a draw
        // helper call `&drawing(...)`. The name is the next string literal.
        let Some(open) = chunk.find('"') else {
            continue;
        };
        let rest = &chunk[open + 1..];
        let Some(close) = rest.find('"') else {
            continue;
        };
        let name = &rest[..close];
        if !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
            names.push(name.to_string());
        }
    }
    names
}

#[test]
fn tools_md_lists_every_brain_tool_from_the_schema() {
    let tools = read("TOOLS.md");
    let names = brain_tool_names();
    assert!(names.len() >= 20, "read {} tool names", names.len());
    for name in &names {
        // annotate shapes are grouped as `circle` / `ellipse` / ... on one row,
        // but every name still appears in backticks.
        assert!(
            tools.contains(&format!("`{name}`")),
            "TOOLS.md is missing brain tool `{name}`"
        );
    }
}

#[test]
fn tools_md_lists_every_mcp_tool_from_the_server() {
    let tools = read("TOOLS.md");
    for name in [
        "desktop_observe",
        "desktop_act",
        "overlay_annotate",
        "session_status",
        "session_resume",
        "session_stop",
    ] {
        assert!(
            tools.contains(&format!("`{name}`")),
            "missing MCP tool {name}"
        );
    }
}

#[test]
fn agent_templates_exist_and_are_bundled() {
    for (file, marker) in [
        ("AGENTS.md", "在这个项目里应该怎么工作"),
        ("TOOLS.md", "工具清单"),
        ("PROMPT.md", "角色"),
        ("skills/README.md", "skills/"),
        ("skills/manifest.json", "\"schema\""),
        ("skills/calculator-input/SKILL.md", "name: calculator-input"),
    ] {
        let text = read(file);
        assert!(text.contains(marker), "{file} is missing `{marker}`");
    }
    let bundled = [
        workdive::agent::TEMPLATE_AGENTS,
        workdive::agent::TEMPLATE_TOOLS,
        workdive::agent::TEMPLATE_PROMPT,
    ];
    for (text, file) in bundled.iter().zip(["AGENTS.md", "TOOLS.md", "PROMPT.md"]) {
        assert_eq!(
            *text,
            read(file),
            "{file} drifted from the compiled template"
        );
    }
}

#[test]
fn every_skill_directory_has_a_front_matter_card() {
    let dir = Path::new(ROOT).join("skills");
    let mut found = 0;
    for entry in fs::read_dir(&dir).unwrap().flatten() {
        let skill = entry.path().join("SKILL.md");
        if !skill.is_file() {
            continue;
        }
        let text = fs::read_to_string(&skill).unwrap();
        assert!(
            text.starts_with("---\n"),
            "{} lacks front matter",
            skill.display()
        );
        let card = workdive::agent::parse_card(&text, skill.clone())
            .unwrap_or_else(|| panic!("{} has no name", skill.display()));
        assert!(
            !card.description.is_empty(),
            "{} has no description",
            skill.display()
        );
        assert_eq!(
            card.name,
            entry.file_name().to_string_lossy(),
            "{} name must equal its directory",
            skill.display()
        );
        found += 1;
    }
    assert!(found >= 1, "skills/ has no SKILL.md");
}
