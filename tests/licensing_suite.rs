//! Guards the repository's licensing paperwork.
//!
//! `NOTICE` must account for every text under `THIRD_PARTY_LICENSES/`, the
//! project's own MIT notice carries the current name, and the upstream projects
//! WorkDive builds on (SayHand, DeskDive and Skyphone) keep both their entry in
//! `NOTICE` and their license text on disk.

use std::{fs, path::Path};

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/");

fn read(path: &str) -> String {
    fs::read_to_string(format!("{ROOT}{path}")).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[test]
fn notice_accounts_for_every_third_party_license_text() {
    let notice = read("NOTICE");
    let dir = Path::new(ROOT).join("THIRD_PARTY_LICENSES");
    let mut texts: Vec<String> = fs::read_dir(&dir)
        .expect("THIRD_PARTY_LICENSES directory")
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".txt"))
        .collect();
    texts.sort();
    assert!(!texts.is_empty(), "THIRD_PARTY_LICENSES has no texts");
    for name in &texts {
        assert!(
            notice.contains(name.as_str()),
            "NOTICE does not mention THIRD_PARTY_LICENSES/{name}"
        );
        let body = fs::read_to_string(dir.join(name)).unwrap_or_default();
        assert!(
            body.contains("Copyright") || name.starts_with("Apache") || name.starts_with("OFL"),
            "THIRD_PARTY_LICENSES/{name} has no copyright line"
        );
    }
}

#[test]
fn mit_notice_names_workdive() {
    let mit = read("LICENSE-MIT");
    assert!(
        mit.contains("Copyright (c) 2026 WorkDive contributors"),
        "LICENSE-MIT must carry the current project name"
    );
    assert!(
        !mit.contains("DeskDive"),
        "LICENSE-MIT still carries the old project name"
    );
    assert!(mit.contains("Permission is hereby granted"));

    let notice = read("NOTICE");
    assert!(
        notice.lines().next().is_some_and(|line| line == "WorkDive"),
        "NOTICE must be titled after the current project"
    );
    assert!(
        !notice.contains("DeskDive's interfaces"),
        "NOTICE still says DeskDive's interfaces"
    );
}

#[test]
fn upstream_projects_keep_notice_entries_and_license_texts() {
    let notice = read("NOTICE");
    for (project, file, copyright) in [
        ("SayHand", "sayhand-MIT.txt", "Copyright (c) 2026 Lenfaa"),
        (
            "DeskDive",
            "deskdive-MIT.txt",
            "Copyright (c) 2026 DeskDive contributors",
        ),
        (
            "Skyphone",
            "skyphone-MIT.txt",
            "Copyright (c) skyphone contributors",
        ),
    ] {
        assert!(
            notice.contains(project),
            "NOTICE has no entry for {project}"
        );
        let text = read(&format!("THIRD_PARTY_LICENSES/{file}"));
        assert!(
            text.starts_with("MIT License"),
            "{file} is not an MIT license text"
        );
        assert!(
            text.contains(copyright),
            "{file} lost its copyright line `{copyright}`"
        );
        assert!(
            notice.contains(file),
            "NOTICE does not point at THIRD_PARTY_LICENSES/{file}"
        );
    }
    // The SayHand entry names the repository it came from.
    assert!(notice.contains("github.com/Lenfaa/SayHand"));
    assert!(notice.contains("github.com/lymvista/DeskDive"));
    assert!(notice.contains("github.com/qybaihe/skyphone"));
}
