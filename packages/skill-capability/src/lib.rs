//! OCP Phase 6.4 capability manifest and deny-by-default policy ceiling.
//!
//! `ocp.skill.json` is machine-readable security policy. It is intentionally
//! separate from `SKILL.md`: skill instructions and Agent Plugin metadata are
//! untrusted descriptive inputs and never grant capabilities by themselves.
//!
//! This crate does not execute skills and does not implement user consent. It
//! validates an approved capability ceiling and answers whether a requested
//! operation is inside or outside that ceiling. The Capability Broker (Phase
//! 6.6) must still apply user consent, runtime grants, revocation and auditing.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;

pub const OCP_SKILL_POLICY_SCHEMA: &str = "ocp.skill/1";

const MAX_MEMORY_MB: u32 = 256;
const MAX_TIMEOUT_MS: u32 = 30_000;
const MAX_OUTPUT_BYTES: u32 = 1_048_576;
const MAX_CONCURRENCY: u16 = 4;
const MAX_EVENTS_PER_SECOND: u16 = 60;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CapabilityManifest {
    pub schema: String,
    pub skill_id: String,
    pub execution: ExecutionPolicy,
    #[serde(default)]
    pub capabilities: Capabilities,
    #[serde(default)]
    pub limits: Limits,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecutionPolicy {
    pub backend: ExecutionBackend,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ExecutionBackend {
    PromptOnly,
    Wasm,
    PrivilegedWorker,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Capabilities {
    #[serde(default)]
    pub network: Vec<NetworkGrant>,
    #[serde(default)]
    pub filesystem: Vec<FilesystemGrant>,
    #[serde(default)]
    pub memory: Vec<MemoryGrant>,
    #[serde(default)]
    pub clipboard: ClipboardCapabilities,
    #[serde(default)]
    pub browser: Vec<BrowserGrant>,
    #[serde(default)]
    pub computer: ComputerCapabilities,
    #[serde(default)]
    pub process: Vec<ProcessGrant>,
    #[serde(default)]
    pub mcp: Vec<McpGrant>,
    #[serde(default)]
    pub credentials: Vec<CredentialGrant>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NetworkGrant {
    pub host: String,
    pub port: u16,
    pub protocol: NetworkProtocol,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum NetworkProtocol {
    Http,
    Https,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FilesystemGrant {
    pub scope: FilesystemScope,
    pub access: Access,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum FilesystemScope {
    PluginData,
    UserSelected,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemoryGrant {
    pub scope: String,
    pub access: Access,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum Access {
    Read,
    ReadWrite,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClipboardCapabilities {
    #[serde(default)]
    pub read: bool,
    #[serde(default)]
    pub write: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserGrant {
    /// Exact web origin only, e.g. `https://example.com` or
    /// `http://localhost:3000`. Paths, queries, fragments and credentials are
    /// rejected so the Broker can perform exact-origin checks.
    pub origin: String,
    pub access: BrowserAccess,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum BrowserAccess {
    Open,
    Automate,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComputerCapabilities {
    #[serde(default)]
    pub observe_screen: bool,
    #[serde(default)]
    pub control_input: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProcessGrant {
    /// OCP-owned command id, never an arbitrary filesystem path.
    pub command: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpGrant {
    pub server: String,
    pub tools: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CredentialGrant {
    /// Logical provider id. The skill never receives raw secrets; a future
    /// Credential Broker performs the operation on its behalf.
    pub provider: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Limits {
    #[serde(default = "default_memory_mb")]
    pub memory_mb: u32,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u32,
    #[serde(default = "default_output_bytes")]
    pub max_output_bytes: u32,
    #[serde(default = "default_concurrency")]
    pub max_concurrency: u16,
    #[serde(default = "default_events_per_second")]
    pub max_events_per_second: u16,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            memory_mb: default_memory_mb(),
            timeout_ms: default_timeout_ms(),
            max_output_bytes: default_output_bytes(),
            max_concurrency: default_concurrency(),
            max_events_per_second: default_events_per_second(),
        }
    }
}

const fn default_memory_mb() -> u32 {
    64
}
const fn default_timeout_ms() -> u32 {
    5_000
}
const fn default_output_bytes() -> u32 {
    262_144
}
const fn default_concurrency() -> u16 {
    1
}
const fn default_events_per_second() -> u16 {
    20
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapabilityRequest {
    /// Authorizes starting the Skill's declared execution backend. This is a
    /// one-shot runtime gate, separate from any resource capabilities the
    /// backend may request later.
    Execute {
        backend: ExecutionBackend,
    },
    Network {
        host: String,
        port: u16,
        protocol: NetworkProtocol,
    },
    Filesystem {
        scope: FilesystemScope,
        access: Access,
    },
    Memory {
        scope: String,
        access: Access,
    },
    ClipboardRead,
    ClipboardWrite,
    Browser {
        origin: String,
        access: BrowserAccess,
    },
    ComputerObserveScreen,
    ComputerControlInput,
    ProcessSpawn {
        command: String,
    },
    McpTool {
        server: String,
        tool: String,
    },
    CredentialUse {
        provider: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RiskClass {
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDeny {
    NotDeclared,
    InvalidRequest(String),
}

impl fmt::Display for PolicyDeny {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotDeclared => write!(f, "capability is outside the approved manifest"),
            Self::InvalidRequest(message) => write!(f, "invalid capability request: {message}"),
        }
    }
}

impl std::error::Error for PolicyDeny {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    Json(String),
    UnsupportedSchema(String),
    SkillIdMismatch { expected: String, actual: String },
    InvalidSkillId,
    InvalidNetworkGrant(String),
    InvalidMemoryScope(String),
    InvalidBrowserOrigin(String),
    InvalidProcessCommand(String),
    InvalidMcpServer(String),
    InvalidMcpTool(String),
    EmptyMcpTools(String),
    InvalidCredentialProvider(String),
    DuplicateGrant(String),
    InvalidLimits(String),
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(message) => write!(f, "invalid ocp.skill.json: {message}"),
            Self::UnsupportedSchema(schema) => write!(f, "unsupported capability schema: {schema}"),
            Self::SkillIdMismatch { expected, actual } => {
                write!(
                    f,
                    "skill id mismatch: expected '{expected}', got '{actual}'"
                )
            }
            Self::InvalidSkillId => write!(f, "invalid skill id"),
            Self::InvalidNetworkGrant(value) => write!(f, "invalid network grant: {value}"),
            Self::InvalidMemoryScope(value) => write!(f, "invalid memory scope: {value}"),
            Self::InvalidBrowserOrigin(value) => write!(f, "invalid browser origin: {value}"),
            Self::InvalidProcessCommand(value) => write!(f, "invalid process command id: {value}"),
            Self::InvalidMcpServer(value) => write!(f, "invalid MCP server id: {value}"),
            Self::InvalidMcpTool(value) => write!(f, "invalid MCP tool id: {value}"),
            Self::EmptyMcpTools(server) => write!(f, "MCP server '{server}' has no allowed tools"),
            Self::InvalidCredentialProvider(value) => {
                write!(f, "invalid credential provider id: {value}")
            }
            Self::DuplicateGrant(value) => write!(f, "duplicate capability grant: {value}"),
            Self::InvalidLimits(value) => write!(f, "invalid execution limits: {value}"),
        }
    }
}

impl std::error::Error for ManifestError {}

impl CapabilityManifest {
    /// Parse and validate an OCP machine-policy file for one known Agent Skill.
    /// Unknown fields are rejected by serde. The `expected_skill_id` binding
    /// prevents a policy prepared for one skill from being attached to another.
    pub fn parse(json: &str, expected_skill_id: &str) -> Result<Self, ManifestError> {
        let manifest: Self =
            serde_json::from_str(json).map_err(|error| ManifestError::Json(error.to_string()))?;
        manifest.validate(expected_skill_id)?;
        Ok(manifest)
    }

    pub fn validate(&self, expected_skill_id: &str) -> Result<(), ManifestError> {
        if self.schema != OCP_SKILL_POLICY_SCHEMA {
            return Err(ManifestError::UnsupportedSchema(self.schema.clone()));
        }
        if !valid_skill_id(&self.skill_id) {
            return Err(ManifestError::InvalidSkillId);
        }
        if self.skill_id != expected_skill_id {
            return Err(ManifestError::SkillIdMismatch {
                expected: expected_skill_id.to_owned(),
                actual: self.skill_id.clone(),
            });
        }
        validate_limits(&self.limits)?;
        validate_capabilities(&self.capabilities)
    }

    /// Check only the static OCP policy ceiling. `Ok(RiskClass)` means the
    /// operation is declared by the approved manifest; it is **not** final
    /// runtime authorization. The Phase 6.6 Broker must still apply user
    /// consent, runtime grants, revocation, credentials and auditing.
    pub fn check_ceiling(&self, request: &CapabilityRequest) -> Result<RiskClass, PolicyDeny> {
        validate_request(request)?;
        let caps = &self.capabilities;
        let declared = match request {
            CapabilityRequest::Execute { backend } => self.execution.backend == *backend,
            CapabilityRequest::Network {
                host,
                port,
                protocol,
            } => caps.network.iter().any(|grant| {
                grant.host == *host && grant.port == *port && grant.protocol == *protocol
            }),
            CapabilityRequest::Filesystem { scope, access } => caps
                .filesystem
                .iter()
                .any(|grant| grant.scope == *scope && access_covers(grant.access, *access)),
            CapabilityRequest::Memory { scope, access } => caps
                .memory
                .iter()
                .any(|grant| grant.scope == *scope && access_covers(grant.access, *access)),
            CapabilityRequest::ClipboardRead => caps.clipboard.read,
            CapabilityRequest::ClipboardWrite => caps.clipboard.write,
            CapabilityRequest::Browser { origin, access } => caps.browser.iter().any(|grant| {
                grant.origin == *origin && browser_access_covers(grant.access, *access)
            }),
            CapabilityRequest::ComputerObserveScreen => caps.computer.observe_screen,
            CapabilityRequest::ComputerControlInput => caps.computer.control_input,
            CapabilityRequest::ProcessSpawn { command } => {
                caps.process.iter().any(|grant| grant.command == *command)
            }
            CapabilityRequest::McpTool { server, tool } => caps.mcp.iter().any(|grant| {
                grant.server == *server && grant.tools.iter().any(|item| item == tool)
            }),
            CapabilityRequest::CredentialUse { provider } => caps
                .credentials
                .iter()
                .any(|grant| grant.provider == *provider),
        };

        if declared {
            Ok(risk_for(request))
        } else {
            Err(PolicyDeny::NotDeclared)
        }
    }
}

fn access_covers(granted: Access, requested: Access) -> bool {
    granted == Access::ReadWrite || granted == requested
}

fn browser_access_covers(granted: BrowserAccess, requested: BrowserAccess) -> bool {
    granted == BrowserAccess::Automate || granted == requested
}

#[must_use]
pub fn risk_for(request: &CapabilityRequest) -> RiskClass {
    match request {
        CapabilityRequest::Execute {
            backend: ExecutionBackend::PromptOnly | ExecutionBackend::Wasm,
        } => RiskClass::Low,
        CapabilityRequest::Execute {
            backend: ExecutionBackend::PrivilegedWorker,
        } => RiskClass::Critical,
        CapabilityRequest::Filesystem {
            scope: FilesystemScope::PluginData,
            access: Access::Read,
        } => RiskClass::Low,
        CapabilityRequest::Filesystem {
            scope: FilesystemScope::PluginData,
            access: Access::ReadWrite,
        } => RiskClass::Medium,
        CapabilityRequest::Filesystem {
            scope: FilesystemScope::UserSelected,
            access: Access::Read,
        }
        | CapabilityRequest::Network { .. }
        | CapabilityRequest::Memory {
            access: Access::Read,
            ..
        }
        | CapabilityRequest::ClipboardRead
        | CapabilityRequest::Browser {
            access: BrowserAccess::Open,
            ..
        } => RiskClass::Medium,
        CapabilityRequest::Filesystem {
            scope: FilesystemScope::UserSelected,
            access: Access::ReadWrite,
        }
        | CapabilityRequest::Memory {
            access: Access::ReadWrite,
            ..
        }
        | CapabilityRequest::ClipboardWrite
        | CapabilityRequest::Browser {
            access: BrowserAccess::Automate,
            ..
        }
        | CapabilityRequest::ComputerObserveScreen
        | CapabilityRequest::McpTool { .. }
        | CapabilityRequest::CredentialUse { .. } => RiskClass::High,
        CapabilityRequest::ComputerControlInput | CapabilityRequest::ProcessSpawn { .. } => {
            RiskClass::Critical
        }
    }
}

fn validate_capabilities(caps: &Capabilities) -> Result<(), ManifestError> {
    let mut seen = BTreeSet::new();
    for grant in &caps.network {
        if !valid_host(&grant.host) || grant.port == 0 {
            return Err(ManifestError::InvalidNetworkGrant(format!(
                "{}:{}",
                grant.host, grant.port
            )));
        }
        let key = format!("net:{:?}:{}:{}", grant.protocol, grant.host, grant.port);
        if !seen.insert(key.clone()) {
            return Err(ManifestError::DuplicateGrant(key));
        }
    }

    for grant in &caps.filesystem {
        let key = format!("fs:{:?}:{:?}", grant.scope, grant.access);
        if !seen.insert(key.clone()) {
            return Err(ManifestError::DuplicateGrant(key));
        }
    }

    for grant in &caps.memory {
        if !valid_logical_id(&grant.scope, 128, true) {
            return Err(ManifestError::InvalidMemoryScope(grant.scope.clone()));
        }
        let key = format!("mem:{}:{:?}", grant.scope, grant.access);
        if !seen.insert(key.clone()) {
            return Err(ManifestError::DuplicateGrant(key));
        }
    }

    for grant in &caps.browser {
        if !valid_origin(&grant.origin) {
            return Err(ManifestError::InvalidBrowserOrigin(grant.origin.clone()));
        }
        let key = format!("browser:{}:{:?}", grant.origin, grant.access);
        if !seen.insert(key.clone()) {
            return Err(ManifestError::DuplicateGrant(key));
        }
    }

    for grant in &caps.process {
        if !valid_logical_id(&grant.command, 96, false) {
            return Err(ManifestError::InvalidProcessCommand(grant.command.clone()));
        }
        let key = format!("process:{}", grant.command);
        if !seen.insert(key.clone()) {
            return Err(ManifestError::DuplicateGrant(key));
        }
    }

    for grant in &caps.mcp {
        if !valid_logical_id(&grant.server, 96, false) {
            return Err(ManifestError::InvalidMcpServer(grant.server.clone()));
        }
        if grant.tools.is_empty() {
            return Err(ManifestError::EmptyMcpTools(grant.server.clone()));
        }
        let mut tools = BTreeSet::new();
        for tool in &grant.tools {
            if !valid_tool_id(tool) {
                return Err(ManifestError::InvalidMcpTool(tool.clone()));
            }
            if !tools.insert(tool) {
                return Err(ManifestError::DuplicateGrant(format!(
                    "mcp:{}:{}",
                    grant.server, tool
                )));
            }
        }
        let key = format!("mcp-server:{}", grant.server);
        if !seen.insert(key.clone()) {
            return Err(ManifestError::DuplicateGrant(key));
        }
    }

    for grant in &caps.credentials {
        if !valid_logical_id(&grant.provider, 96, false) {
            return Err(ManifestError::InvalidCredentialProvider(
                grant.provider.clone(),
            ));
        }
        let key = format!("credential:{}", grant.provider);
        if !seen.insert(key.clone()) {
            return Err(ManifestError::DuplicateGrant(key));
        }
    }
    Ok(())
}

fn validate_limits(limits: &Limits) -> Result<(), ManifestError> {
    if limits.memory_mb == 0 || limits.memory_mb > MAX_MEMORY_MB {
        return Err(ManifestError::InvalidLimits(format!(
            "memoryMb must be 1..={MAX_MEMORY_MB}"
        )));
    }
    if limits.timeout_ms == 0 || limits.timeout_ms > MAX_TIMEOUT_MS {
        return Err(ManifestError::InvalidLimits(format!(
            "timeoutMs must be 1..={MAX_TIMEOUT_MS}"
        )));
    }
    if limits.max_output_bytes == 0 || limits.max_output_bytes > MAX_OUTPUT_BYTES {
        return Err(ManifestError::InvalidLimits(format!(
            "maxOutputBytes must be 1..={MAX_OUTPUT_BYTES}"
        )));
    }
    if limits.max_concurrency == 0 || limits.max_concurrency > MAX_CONCURRENCY {
        return Err(ManifestError::InvalidLimits(format!(
            "maxConcurrency must be 1..={MAX_CONCURRENCY}"
        )));
    }
    if limits.max_events_per_second == 0 || limits.max_events_per_second > MAX_EVENTS_PER_SECOND {
        return Err(ManifestError::InvalidLimits(format!(
            "maxEventsPerSecond must be 1..={MAX_EVENTS_PER_SECOND}"
        )));
    }
    Ok(())
}

fn validate_request(request: &CapabilityRequest) -> Result<(), PolicyDeny> {
    let invalid = |message: &str| Err(PolicyDeny::InvalidRequest(message.to_owned()));
    match request {
        CapabilityRequest::Network { host, port, .. } => {
            if !valid_host(host) || *port == 0 {
                invalid("network host/port")
            } else {
                Ok(())
            }
        }
        CapabilityRequest::Memory { scope, .. } => {
            if valid_logical_id(scope, 128, true) {
                Ok(())
            } else {
                invalid("memory scope")
            }
        }
        CapabilityRequest::Browser { origin, .. } => {
            if valid_origin(origin) {
                Ok(())
            } else {
                invalid("browser origin")
            }
        }
        CapabilityRequest::ProcessSpawn { command } => {
            if valid_logical_id(command, 96, false) {
                Ok(())
            } else {
                invalid("process command")
            }
        }
        CapabilityRequest::McpTool { server, tool } => {
            if !valid_logical_id(server, 96, false) || !valid_tool_id(tool) {
                invalid("MCP server/tool")
            } else {
                Ok(())
            }
        }
        CapabilityRequest::CredentialUse { provider } => {
            if valid_logical_id(provider, 96, false) {
                Ok(())
            } else {
                invalid("credential provider")
            }
        }
        CapabilityRequest::Execute { .. }
        | CapabilityRequest::Filesystem { .. }
        | CapabilityRequest::ClipboardRead
        | CapabilityRequest::ClipboardWrite
        | CapabilityRequest::ComputerObserveScreen
        | CapabilityRequest::ComputerControlInput => Ok(()),
    }
}

fn valid_skill_id(value: &str) -> bool {
    if value.is_empty() || value.len() > 64 || value.starts_with('-') || value.ends_with('-') {
        return false;
    }
    if value.contains("--") {
        return false;
    }
    value
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn valid_host(value: &str) -> bool {
    if value.is_empty()
        || value.len() > 253
        || value.contains(['*', '?', '/', '\\', '@'])
        || value.chars().any(char::is_whitespace)
        || value.starts_with('.')
        || value.ends_with('.')
    {
        return false;
    }
    value.bytes().all(|byte| {
        byte.is_ascii_lowercase()
            || byte.is_ascii_digit()
            || byte == b'.'
            || byte == b'-'
            || byte == b':'
    })
}

fn valid_origin(value: &str) -> bool {
    let rest = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"));
    let Some(authority) = rest else {
        return false;
    };
    if authority.is_empty()
        || authority.contains(['/', '?', '#', '@', '*', '\\'])
        || authority.chars().any(char::is_whitespace)
    {
        return false;
    }

    if let Some((host, port)) = authority.rsplit_once(':') {
        if host.contains(':') || !valid_host(host) {
            return false;
        }
        return port.parse::<u16>().is_ok_and(|value| value > 0);
    }
    valid_host(authority)
}

fn valid_logical_id(value: &str, max_len: usize, allow_colon: bool) -> bool {
    if value.is_empty()
        || value.len() > max_len
        || value.contains(['*', '?', '/', '\\'])
        || value.chars().any(char::is_whitespace)
    {
        return false;
    }
    value.bytes().all(|byte| {
        byte.is_ascii_alphanumeric()
            || matches!(byte, b'.' | b'_' | b'-')
            || (allow_colon && byte == b':')
    })
}

fn valid_tool_id(value: &str) -> bool {
    if value.is_empty()
        || value.len() > 128
        || value.contains(['*', '?', '\\'])
        || value.chars().any(char::is_control)
    {
        return false;
    }
    !value.trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_bounded() {
        let limits = Limits::default();
        assert!(validate_limits(&limits).is_ok());
        assert_eq!(limits.memory_mb, 64);
        assert_eq!(limits.timeout_ms, 5_000);
        assert_eq!(limits.max_concurrency, 1);
    }

    #[test]
    fn origin_validation_is_exact_origin_only() {
        assert!(valid_origin("https://example.com"));
        assert!(valid_origin("http://localhost:3000"));
        assert!(!valid_origin("https://example.com/path"));
        assert!(!valid_origin("https://user@example.com"));
        assert!(!valid_origin("https://*.example.com"));
    }
}
