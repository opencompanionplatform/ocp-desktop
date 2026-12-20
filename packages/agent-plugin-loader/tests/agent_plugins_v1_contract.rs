use ocp_agent_plugin_loader::{
    load_plugin, ComponentIssue, McpComponent, PluginLoadError, AGENT_PLUGINS_V1_SCHEMA,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct TestDir(PathBuf);

impl TestDir {
    fn new(label: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ocp-agent-plugin-loader-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp root");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write_manifest(&self, json: &str) {
        fs::write(self.0.join("plugin.json"), json).expect("write plugin.json");
    }

    fn skill(&self, name: &str, source: &str) {
        let root = self.0.join("skills").join(name);
        fs::create_dir_all(&root).expect("create skill dir");
        fs::write(root.join("SKILL.md"), source).expect("write SKILL.md");
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn minimal_manifest(name: &str) -> String {
    format!(r#"{{"$schema":"{AGENT_PLUGINS_V1_SCHEMA}","name":"{name}"}}"#)
}

#[test]
fn loads_v1_plugin_and_discovers_skills_from_fixed_location() {
    let temp = TestDir::new("skills");
    temp.write_manifest(&format!(
        r#"{{
          "$schema":"{AGENT_PLUGINS_V1_SCHEMA}",
          "name":"weather.plugin",
          "version":"1.2.0",
          "description":"Portable weather plugin",
          "author":{{"name":"Example"}},
          "license":"MIT",
          "keywords":["weather","forecast"]
        }}"#
    ));
    temp.skill(
        "weather",
        "---\nname: weather\ndescription: Check weather when the user asks for current conditions.\n---\n# Weather\n",
    );

    let plugin = load_plugin(temp.path()).expect("plugin");
    assert_eq!(plugin.manifest.name, "weather.plugin");
    assert_eq!(plugin.manifest.version.as_deref(), Some("1.2.0"));
    assert_eq!(plugin.skills.len(), 1);
    assert_eq!(plugin.skills[0].name, "weather");
    assert_eq!(plugin.mcp, McpComponent::Absent);
    assert!(plugin.issues.is_empty(), "{:?}", plugin.issues);
}

#[test]
fn missing_component_locations_are_not_errors() {
    let temp = TestDir::new("minimal");
    temp.write_manifest(&minimal_manifest("minimal-plugin"));

    let plugin = load_plugin(temp.path()).expect("minimal plugin");
    assert!(plugin.skills.is_empty());
    assert_eq!(plugin.mcp, McpComponent::Absent);
    assert!(plugin.issues.is_empty());
}

#[test]
fn unknown_manifest_fields_and_non_object_extensions_are_non_fatal() {
    let temp = TestDir::new("nonfatal");
    temp.write_manifest(&format!(
        r#"{{
          "$schema":"{AGENT_PLUGINS_V1_SCHEMA}",
          "name":"portable-plugin",
          "futureField":{{"ignored":true}},
          "extensions":"not-an-object"
        }}"#
    ));

    let plugin = load_plugin(temp.path()).expect("plugin remains loadable");
    assert!(plugin
        .issues
        .contains(&ComponentIssue::UnknownManifestField("futureField".into())));
    assert!(plugin
        .issues
        .contains(&ComponentIssue::ExtensionsIgnoredNonObject));
    assert!(plugin.manifest.extensions.is_empty());
}

#[test]
fn invalid_manifest_shape_is_fatal_before_component_discovery() {
    let temp = TestDir::new("fatal");
    temp.write_manifest(&format!(
        r#"{{
          "$schema":"{AGENT_PLUGINS_V1_SCHEMA}",
          "name":"bad-author",
          "author":{{"name":"Example","unexpected":"nope"}}
        }}"#
    ));
    temp.skill(
        "must-not-load",
        "---\nname: must-not-load\ndescription: This component must never be discovered after fatal manifest validation.\n---\n# No\n",
    );

    assert!(matches!(
        load_plugin(temp.path()),
        Err(PluginLoadError::ManifestParse(_))
    ));
}

#[test]
fn unsupported_schema_and_invalid_name_are_fatal() {
    let unsupported = TestDir::new("unsupported");
    unsupported.write_manifest(
        r#"{"$schema":"https://agent-plugins.org/schemas/1.1.0/plugin.schema.json","name":"future"}"#,
    );
    assert_eq!(
        load_plugin(unsupported.path()),
        Err(PluginLoadError::UnsupportedSchema(
            "https://agent-plugins.org/schemas/1.1.0/plugin.schema.json".into()
        ))
    );

    let bad_name = TestDir::new("bad-name");
    bad_name.write_manifest(&minimal_manifest("Bad_Name"));
    assert_eq!(
        load_plugin(bad_name.path()),
        Err(PluginLoadError::InvalidName)
    );
}

#[test]
fn invalid_skill_is_isolated_and_other_components_continue_loading() {
    let temp = TestDir::new("skill-isolation");
    temp.write_manifest(&minimal_manifest("isolated-plugin"));
    temp.skill(
        "good-skill",
        "---\nname: good-skill\ndescription: A valid skill that must survive a sibling failure.\n---\n# Good\n",
    );
    temp.skill(
        "bad-skill",
        "---\nname: another-name\ndescription: Invalid because name and directory differ.\n---\n# Bad\n",
    );
    fs::write(temp.path().join("mcp.json"), "{}").unwrap();

    let plugin = load_plugin(temp.path()).expect("plugin");
    assert_eq!(plugin.skills.len(), 1);
    assert_eq!(plugin.skills[0].name, "good-skill");
    assert!(matches!(plugin.mcp, McpComponent::Present(_)));
    assert!(plugin
        .issues
        .iter()
        .any(|issue| matches!(issue, ComponentIssue::SkillRejected { .. })));
}

#[test]
fn wrong_fixed_location_kind_invalidates_only_that_component_type() {
    let temp = TestDir::new("component-kind");
    temp.write_manifest(&minimal_manifest("kind-plugin"));
    fs::write(temp.path().join("skills"), "not a directory").unwrap();
    fs::create_dir(temp.path().join("mcp.json")).unwrap();

    let plugin = load_plugin(temp.path()).expect("plugin");
    assert!(plugin.skills.is_empty());
    assert_eq!(plugin.mcp, McpComponent::Invalid);
    assert!(plugin
        .issues
        .contains(&ComponentIssue::SkillsLocationInvalid));
    assert!(plugin.issues.contains(&ComponentIssue::McpLocationInvalid));
}

#[test]
fn mcp_is_discovered_but_not_parsed_or_started_in_phase_6_2() {
    let temp = TestDir::new("mcp-detect");
    temp.write_manifest(&minimal_manifest("mcp-plugin"));
    fs::write(
        temp.path().join("mcp.json"),
        "this is deliberately not valid JSON yet",
    )
    .unwrap();

    let plugin = load_plugin(temp.path()).expect("phase 6.2 only detects fixed location");
    match plugin.mcp {
        McpComponent::Present(path) => assert!(path.ends_with("mcp.json")),
        other => panic!("unexpected MCP state: {other:?}"),
    }
}
