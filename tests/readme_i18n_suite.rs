//! Keeps the localized READMEs in step with the English source.
//!
//! `README.md` is the source of truth. Every other language ships the same
//! document: the Simplified Chinese copy at the repository root and the five
//! translations under `docs/i18n/`. This suite fails when one of them drifts
//! on structure (headings, images, code fences), on the release the badge and
//! the prebuilt-archive summary point at, or on the relative paths a file in a
//! nested directory needs.

use std::fs;

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/");

/// (path, prefix that root-relative links and assets need inside that file)
const LOCALIZED: [(&str, &str); 6] = [
    ("README.zh-CN.md", ""),
    ("docs/i18n/README.ja.md", "../../"),
    ("docs/i18n/README.ko.md", "../../"),
    ("docs/i18n/README.es.md", "../../"),
    ("docs/i18n/README.pt-BR.md", "../../"),
    ("docs/i18n/README.ru.md", "../../"),
];

/// Files the translations link to inside the repository. Each must exist.
const INTERNAL_TARGETS: [&str; 8] = [
    "android/README.md",
    "docs/architecture.md",
    "docs/configuration.md",
    "docs/cli-and-tui.md",
    "docs/benchmarks.md",
    "docs/macos.md",
    "docs/wayland.md",
    "docs/system-design.zh-CN.md",
];

fn read(path: &str) -> String {
    fs::read_to_string(format!("{ROOT}{path}")).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn headings(text: &str) -> usize {
    text.lines()
        .filter(|line| {
            let t = line.trim_start();
            t.starts_with("# ")
                || t.starts_with("## ")
                || t.starts_with("### ")
                || t.starts_with("#### ")
        })
        .count()
}

fn images(text: &str) -> usize {
    text.matches("<img").count()
}

fn fences(text: &str) -> usize {
    text.lines()
        .filter(|line| line.trim_start().starts_with("```"))
        .count()
        / 2
}

/// The release the header badge and the prebuilt-archive summary point at.
fn badge_release(text: &str) -> Option<String> {
    let marker = "releases/tag/v";
    let start = text.find(marker)? + marker.len();
    let version = text[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect::<String>();
    (!version.is_empty()).then_some(version)
}

/// Release versions the document names (v0.7.7 in badges, or 0.7.4 in prose).
fn versions(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i + 4 < chars.len() {
        let boundary = i == 0 || !(chars[i - 1].is_ascii_alphanumeric() || chars[i - 1] == '.');
        let with_v = chars[i] == 'v' && chars.get(i + 1) == Some(&'0');
        let plain = chars[i] == '0' && chars.get(i + 1) == Some(&'.');
        if boundary && (with_v || plain) {
            let from = if with_v { i + 1 } else { i };
            let version: String = chars[from..]
                .iter()
                .take_while(|c| c.is_ascii_digit() || **c == '.')
                .collect();
            let trimmed = version.trim_end_matches('.').to_string();
            let parts: Vec<&str> = trimmed.split('.').collect();
            if parts.len() == 3 && parts.iter().all(|p| !p.is_empty()) {
                if !out.contains(&trimmed) {
                    out.push(trimmed.clone());
                }
                i = from + trimmed.len();
                continue;
            }
        }
        i += 1;
    }
    out.sort();
    out
}

#[test]
fn localized_readmes_match_the_source_structure() {
    let source = read("README.md");
    let badge = badge_release(&source).expect("README.md has a release badge");
    for (path, _) in LOCALIZED {
        let text = read(path);
        assert_eq!(
            headings(&text),
            headings(&source),
            "{path}: heading count differs from README.md"
        );
        assert_eq!(
            images(&text),
            images(&source),
            "{path}: <img> count differs from README.md"
        );
        assert_eq!(
            fences(&text),
            fences(&source),
            "{path}: code block count differs from README.md"
        );
        assert_eq!(
            badge_release(&text).as_deref(),
            Some(badge.as_str()),
            "{path}: release badge differs from README.md"
        );
    }
}

#[test]
fn localized_readmes_name_the_same_release_versions() {
    let source = read("README.md");
    let want = versions(&source);
    let badge = badge_release(&source).expect("README.md has a release badge");
    assert!(
        want.contains(&badge),
        "README.md should name its badge release {badge}: {want:?}"
    );
    assert!(
        want.len() >= 2,
        "README.md should keep the measured-release reference: {want:?}"
    );
    for (path, _) in LOCALIZED {
        assert_eq!(
            versions(&read(path)),
            want,
            "{path}: release versions differ from README.md"
        );
    }
}

#[test]
fn localized_readmes_link_existing_files_with_the_right_prefix() {
    for (path, prefix) in LOCALIZED {
        let text = read(path);
        for target in INTERNAL_TARGETS {
            // A nested file reaches docs/ either through ../../docs/... or, for
            // its own directory, through ../....
            let mut links = vec![format!("]({prefix}{target})")];
            if let Some(name) = target.strip_prefix("docs/") {
                if prefix == "../../" {
                    links.push(format!("](../{name})"));
                }
            }
            assert!(
                links.iter().any(|link| text.contains(link.as_str())),
                "{path}: expected one of {links:?} for {target}"
            );
            assert!(
                fs::metadata(format!("{ROOT}{target}")).is_ok(),
                "{path}: linked file {target} does not exist"
            );
        }
        if !prefix.is_empty() {
            assert!(
                !text.contains("src=\"assets/"),
                "{path}: bare assets/ image path in a nested file"
            );
            assert!(
                !text.contains("srcset=\"assets/"),
                "{path}: bare assets/ srcset path in a nested file"
            );
            assert!(!text.contains("](docs/"), "{path}: bare docs/ link");
            assert!(!text.contains("](skills/"), "{path}: bare skills/ link");
            assert!(!text.contains("](android/"), "{path}: bare android/ link");
        }
    }
}

#[test]
fn every_readme_shows_a_link_to_every_language() {
    let files = [
        "README.md",
        "README.zh-CN.md",
        "docs/i18n/README.ja.md",
        "docs/i18n/README.ko.md",
        "docs/i18n/README.es.md",
        "docs/i18n/README.pt-BR.md",
        "docs/i18n/README.ru.md",
    ];
    for file in files {
        let text = read(file);
        let nested = file.starts_with("docs/");
        let dir = if nested { "../../" } else { "" };
        for target in ["README.md", "README.zh-CN.md"] {
            // The current language is plain text in its own file, not a link.
            if file.ends_with(target) {
                continue;
            }
            assert!(
                text.contains(&format!("href=\"{dir}{target}\"")),
                "{file}: language bar is missing {target}"
            );
        }
        for other in [
            "README.ja.md",
            "README.ko.md",
            "README.es.md",
            "README.pt-BR.md",
            "README.ru.md",
        ] {
            if file.ends_with(other) {
                continue;
            }
            // Nested files link their siblings directly; the root READMEs point
            // into docs/i18n/.
            let expected = if nested {
                other.to_string()
            } else {
                format!("docs/i18n/{other}")
            };
            assert!(
                text.contains(&format!("href=\"{expected}\"")),
                "{file}: language bar is missing {other} ({expected})"
            );
        }
    }
}
