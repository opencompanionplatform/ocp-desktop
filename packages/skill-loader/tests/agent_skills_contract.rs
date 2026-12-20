use ocp_skill_loader::{load_metadata, SkillCatalog, SkillLoadError};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct TestDir(PathBuf);

impl TestDir {
    fn new(label: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ocp-skill-loader-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp root");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn skill(&self, name: &str, source: &[u8]) -> PathBuf {
        let root = self.0.join(name);
        fs::create_dir_all(&root).expect("create skill dir");
        fs::write(root.join("SKILL.md"), source).expect("write SKILL.md");
        root
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn discovers_only_metadata_then_activates_instructions_on_demand() {
    let temp = TestDir::new("progressive");
    temp.skill(
        "weather",
        br#"---
name: weather
description: Check weather and forecasts when the user asks about current conditions.
license: Apache-2.0
compatibility: Requires brokered network access.
metadata:
  author: example-org
  version: "1.0"
allowed-tools: Web Search
---
# Weather

Use the weather capability only after the runtime authorizes it.
"#,
    );

    let report = SkillCatalog::discover([temp.path()]);
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);
    assert_eq!(report.skills.len(), 1);
    let metadata = &report.skills[0];
    assert_eq!(metadata.name, "weather");
    assert!(metadata.description.contains("current conditions"));
    assert_eq!(metadata.license.as_deref(), Some("Apache-2.0"));
    assert_eq!(
        metadata.metadata.get("author").map(String::as_str),
        Some("example-org")
    );
    assert_eq!(metadata.allowed_tools_hint.as_deref(), Some("Web Search"));

    let catalog = SkillCatalog::from_report(&report).expect("catalog");
    let activated = catalog.activate("weather").expect("activate");
    assert!(activated.instructions.starts_with("# Weather"));
    assert!(activated.instructions.contains("runtime authorizes it"));
}

#[test]
fn discovery_does_not_read_the_markdown_body() {
    let temp = TestDir::new("lazy-body");
    let mut bytes = b"---\nname: lazy-body\ndescription: Proves metadata discovery stops after frontmatter.\n---\n".to_vec();
    bytes.extend_from_slice(&[0xff, 0xfe, 0xfd]);
    temp.skill("lazy-body", &bytes);

    let report = SkillCatalog::discover([temp.path()]);
    assert_eq!(
        report.skills.len(),
        1,
        "metadata discovery must not decode body"
    );
    let catalog = SkillCatalog::from_report(&report).expect("catalog");
    assert_eq!(
        catalog.activate("lazy-body"),
        Err(SkillLoadError::InvalidUtf8)
    );
}

#[test]
fn rejects_non_spec_frontmatter_and_name_mismatch_without_poisoning_catalog() {
    let temp = TestDir::new("rejections");
    temp.skill(
        "good-skill",
        b"---\nname: good-skill\ndescription: A valid portable skill used for the catalog test.\n---\n# Good\n",
    );
    temp.skill(
        "wrong-dir",
        b"---\nname: another-name\ndescription: This must be rejected because the folder and name differ.\n---\n# Bad\n",
    );
    temp.skill(
        "unknown-field",
        b"---\nname: unknown-field\ndescription: This must be rejected because vendor security fields do not belong here.\npermissions: all\n---\n# Bad\n",
    );

    let report = SkillCatalog::discover([temp.path()]);
    assert_eq!(report.skills.len(), 1);
    assert_eq!(report.skills[0].name, "good-skill");
    assert_eq!(report.rejected.len(), 2);
    assert!(report
        .rejected
        .iter()
        .any(|item| matches!(item.error, SkillLoadError::NameDirectoryMismatch { .. })));
    assert!(report
        .rejected
        .iter()
        .any(|item| matches!(item.error, SkillLoadError::InvalidFrontmatter(_))));
}

#[test]
fn allowed_tools_is_descriptive_only_and_never_becomes_a_capability() {
    let temp = TestDir::new("tool-hint");
    let root = temp.skill(
        "tool-hint",
        b"---\nname: tool-hint\ndescription: Carries an experimental allowed-tools hint without authorizing anything.\nallowed-tools: Bash(git:*) Read\n---\n# Tool Hint\n",
    );

    let metadata = load_metadata(root).expect("metadata");
    assert_eq!(
        metadata.allowed_tools_hint.as_deref(),
        Some("Bash(git:*) Read")
    );
    // There intentionally is no `capabilities`, `grants`, or execution API on
    // SkillMetadata. Phase 6.1 cannot authorize this hint by construction.
}

#[test]
fn duplicate_names_across_roots_are_rejected_deterministically() {
    let first = TestDir::new("dup-a");
    let second = TestDir::new("dup-b");
    first.skill(
        "same-skill",
        b"---\nname: same-skill\ndescription: First copy of a duplicate skill.\n---\n# First\n",
    );
    second.skill(
        "same-skill",
        b"---\nname: same-skill\ndescription: Second copy of a duplicate skill.\n---\n# Second\n",
    );

    let report = SkillCatalog::discover([first.path(), second.path()]);
    assert_eq!(report.skills.len(), 1);
    assert_eq!(report.rejected.len(), 1);
    assert_eq!(
        report.rejected[0].error,
        SkillLoadError::DuplicateName("same-skill".into())
    );
}

#[test]
fn rejects_name_description_and_compatibility_outside_spec_limits() {
    let temp = TestDir::new("limits");
    let invalid_name = temp.skill(
        "BadName",
        b"---\nname: BadName\ndescription: Invalid uppercase name.\n---\n# Bad\n",
    );
    assert_eq!(
        load_metadata(invalid_name),
        Err(SkillLoadError::InvalidName)
    );

    let long_description = "x".repeat(1025);
    let description_root = temp.path().join("long-description");
    fs::create_dir_all(&description_root).unwrap();
    fs::write(
        description_root.join("SKILL.md"),
        format!("---\nname: long-description\ndescription: '{long_description}'\n---\n# Bad\n"),
    )
    .unwrap();
    assert_eq!(
        load_metadata(description_root),
        Err(SkillLoadError::InvalidDescription)
    );

    let long_compatibility = "x".repeat(501);
    let compatibility_root = temp.path().join("long-compatibility");
    fs::create_dir_all(&compatibility_root).unwrap();
    fs::write(
        compatibility_root.join("SKILL.md"),
        format!(
            "---\nname: long-compatibility\ndescription: Valid description.\ncompatibility: '{long_compatibility}'\n---\n# Bad\n"
        ),
    )
    .unwrap();
    assert_eq!(
        load_metadata(compatibility_root),
        Err(SkillLoadError::InvalidCompatibility)
    );
}
