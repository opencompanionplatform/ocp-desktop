use ocp_skill_capability::{
    Access, BrowserAccess, CapabilityManifest, CapabilityRequest, ExecutionBackend,
    FilesystemScope, ManifestError, NetworkProtocol, PolicyDeny, RiskClass,
};

fn parse(json: &str, id: &str) -> CapabilityManifest {
    CapabilityManifest::parse(json, id).expect("capability manifest")
}

#[test]
fn minimal_manifest_is_deny_by_default() {
    let manifest = parse(
        r#"{
          "schema":"ocp.skill/1",
          "skillId":"calculator",
          "execution":{"backend":"wasm"}
        }"#,
        "calculator",
    );

    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::Execute {
            backend: ExecutionBackend::Wasm,
        }),
        Ok(RiskClass::Low)
    );
    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::Execute {
            backend: ExecutionBackend::PromptOnly,
        }),
        Err(PolicyDeny::NotDeclared)
    );
    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::ClipboardRead),
        Err(PolicyDeny::NotDeclared)
    );
    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::Network {
            host: "api.example.com".into(),
            port: 443,
            protocol: NetworkProtocol::Https,
        }),
        Err(PolicyDeny::NotDeclared)
    );
}

#[test]
fn network_policy_is_exact_host_port_protocol_and_no_wildcards() {
    let manifest = parse(
        r#"{
          "schema":"ocp.skill/1",
          "skillId":"weather",
          "execution":{"backend":"wasm"},
          "capabilities":{
            "network":[{"host":"api.open-meteo.com","port":443,"protocol":"https"}]
          }
        }"#,
        "weather",
    );

    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::Network {
            host: "api.open-meteo.com".into(),
            port: 443,
            protocol: NetworkProtocol::Https,
        }),
        Ok(RiskClass::Medium)
    );
    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::Network {
            host: "evil.open-meteo.com".into(),
            port: 443,
            protocol: NetworkProtocol::Https,
        }),
        Err(PolicyDeny::NotDeclared)
    );

    let wildcard = CapabilityManifest::parse(
        r#"{
          "schema":"ocp.skill/1",
          "skillId":"weather",
          "execution":{"backend":"wasm"},
          "capabilities":{"network":[{"host":"*.open-meteo.com","port":443,"protocol":"https"}]}
        }"#,
        "weather",
    );
    assert!(matches!(
        wildcard,
        Err(ManifestError::InvalidNetworkGrant(_))
    ));
}

#[test]
fn filesystem_uses_broker_scopes_not_raw_paths() {
    let manifest = parse(
        r#"{
          "schema":"ocp.skill/1",
          "skillId":"document-helper",
          "execution":{"backend":"prompt-only"},
          "capabilities":{
            "filesystem":[
              {"scope":"plugin-data","access":"read-write"},
              {"scope":"user-selected","access":"read"}
            ]
          }
        }"#,
        "document-helper",
    );

    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::Filesystem {
            scope: FilesystemScope::PluginData,
            access: Access::Read,
        }),
        Ok(RiskClass::Low)
    );
    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::Filesystem {
            scope: FilesystemScope::UserSelected,
            access: Access::ReadWrite,
        }),
        Err(PolicyDeny::NotDeclared)
    );
}

#[test]
fn clipboard_browser_and_computer_are_denied_unless_explicit() {
    let manifest = parse(
        r#"{
          "schema":"ocp.skill/1",
          "skillId":"browser-helper",
          "execution":{"backend":"prompt-only"},
          "capabilities":{
            "clipboard":{"read":true},
            "browser":[{"origin":"https://example.com","access":"open"}],
            "computer":{"observeScreen":true}
          }
        }"#,
        "browser-helper",
    );

    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::ClipboardRead),
        Ok(RiskClass::Medium)
    );
    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::ClipboardWrite),
        Err(PolicyDeny::NotDeclared)
    );
    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::Browser {
            origin: "https://example.com".into(),
            access: BrowserAccess::Open,
        }),
        Ok(RiskClass::Medium)
    );
    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::Browser {
            origin: "https://example.com".into(),
            access: BrowserAccess::Automate,
        }),
        Err(PolicyDeny::NotDeclared)
    );
    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::ComputerObserveScreen),
        Ok(RiskClass::High)
    );
    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::ComputerControlInput),
        Err(PolicyDeny::NotDeclared)
    );
}

#[test]
fn process_mcp_and_credentials_require_exact_machine_policy() {
    let manifest = parse(
        r#"{
          "schema":"ocp.skill/1",
          "skillId":"coding-helper",
          "execution":{"backend":"privileged-worker"},
          "capabilities":{
            "process":[{"command":"git"}],
            "mcp":[{"server":"serena","tools":["find_symbol","find_referencing_symbols"]}],
            "credentials":[{"provider":"github"}]
          }
        }"#,
        "coding-helper",
    );

    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::ProcessSpawn {
            command: "git".into()
        }),
        Ok(RiskClass::Critical)
    );
    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::ProcessSpawn {
            command: "powershell".into()
        }),
        Err(PolicyDeny::NotDeclared)
    );
    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::McpTool {
            server: "serena".into(),
            tool: "find_symbol".into(),
        }),
        Ok(RiskClass::High)
    );
    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::McpTool {
            server: "serena".into(),
            tool: "execute_shell_command".into(),
        }),
        Err(PolicyDeny::NotDeclared)
    );
    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::CredentialUse {
            provider: "github".into()
        }),
        Ok(RiskClass::High)
    );
}

#[test]
fn memory_access_is_exact_and_write_is_stricter_than_read() {
    let manifest = parse(
        r#"{
          "schema":"ocp.skill/1",
          "skillId":"memory-reader",
          "execution":{"backend":"prompt-only"},
          "capabilities":{"memory":[{"scope":"companion:current","access":"read"}]}
        }"#,
        "memory-reader",
    );

    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::Memory {
            scope: "companion:current".into(),
            access: Access::Read,
        }),
        Ok(RiskClass::Medium)
    );
    assert_eq!(
        manifest.check_ceiling(&CapabilityRequest::Memory {
            scope: "companion:current".into(),
            access: Access::ReadWrite,
        }),
        Err(PolicyDeny::NotDeclared)
    );
}

#[test]
fn skill_id_is_bound_to_the_policy_file() {
    let result = CapabilityManifest::parse(
        r#"{
          "schema":"ocp.skill/1",
          "skillId":"weather",
          "execution":{"backend":"wasm"}
        }"#,
        "calculator",
    );
    assert!(matches!(result, Err(ManifestError::SkillIdMismatch { .. })));
}

#[test]
fn unknown_auto_approval_fields_are_rejected() {
    let result = CapabilityManifest::parse(
        r#"{
          "schema":"ocp.skill/1",
          "skillId":"weather",
          "execution":{"backend":"wasm"},
          "autoApprove":true
        }"#,
        "weather",
    );
    assert!(matches!(result, Err(ManifestError::Json(_))));
}

#[test]
fn bounded_execution_limits_are_enforced() {
    let valid = parse(
        r#"{
          "schema":"ocp.skill/1",
          "skillId":"weather",
          "execution":{"backend":"wasm"},
          "limits":{
            "memoryMb":32,
            "timeoutMs":3000,
            "maxOutputBytes":65536,
            "maxConcurrency":1,
            "maxEventsPerSecond":10
          }
        }"#,
        "weather",
    );
    assert_eq!(valid.limits.memory_mb, 32);

    let too_much_memory = CapabilityManifest::parse(
        r#"{
          "schema":"ocp.skill/1",
          "skillId":"weather",
          "execution":{"backend":"wasm"},
          "limits":{"memoryMb":1024}
        }"#,
        "weather",
    );
    assert!(matches!(
        too_much_memory,
        Err(ManifestError::InvalidLimits(_))
    ));
}

#[test]
fn wildcards_and_duplicate_privileged_grants_are_rejected() {
    let wildcard_mcp = CapabilityManifest::parse(
        r#"{
          "schema":"ocp.skill/1",
          "skillId":"coding-helper",
          "execution":{"backend":"prompt-only"},
          "capabilities":{"mcp":[{"server":"serena","tools":["*"]}]}
        }"#,
        "coding-helper",
    );
    assert!(matches!(
        wildcard_mcp,
        Err(ManifestError::InvalidMcpTool(_))
    ));

    let duplicate_process = CapabilityManifest::parse(
        r#"{
          "schema":"ocp.skill/1",
          "skillId":"coding-helper",
          "execution":{"backend":"privileged-worker"},
          "capabilities":{"process":[{"command":"git"},{"command":"git"}]}
        }"#,
        "coding-helper",
    );
    assert!(matches!(
        duplicate_process,
        Err(ManifestError::DuplicateGrant(_))
    ));
}
