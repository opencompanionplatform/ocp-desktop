//! OCP Phase 6.9 MCP Broker.
//!
//! This crate turns Agent Plugins v1 `mcp.json` into lazy MCP connections.
//! Configuration is not authority: every tool invocation must arrive as an
//! `AuthorizedCall` minted by `ocp-skill-broker` for the exact server/tool.
//! MCP output is returned as explicitly untrusted data and is never interpreted
//! as a capability grant or system instruction.

#![forbid(unsafe_code)]

use ocp_skill_broker::AuthorizedCall;
use ocp_skill_capability::CapabilityRequest;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};
use url::Url;

pub const AGENT_PLUGINS_MCP_V1_SCHEMA: &str =
    "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json";
pub const MCP_HANDSHAKE_PROTOCOL_VERSION: &str = "2025-11-25";

const MAX_MCP_CONFIG_BYTES: u64 = 256 * 1024;
const DEFAULT_MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_MAX_RESULT_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpConfigReport {
    pub servers: BTreeMap<String, McpServerConfig>,
    pub rejected: Vec<RejectedServer>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedServer {
    pub server_id: String,
    pub error: McpConfigError,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpServerConfig {
    Stdio(StdioServerConfig),
    StreamableHttp(RemoteServerConfig),
    LegacySse(RemoteServerConfig),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StdioServerConfig {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteServerConfig {
    pub url: String,
    pub headers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedServerConfig {
    Stdio(ResolvedStdioConfig),
    StreamableHttp(RemoteServerConfig),
    LegacySse(RemoteServerConfig),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedStdioConfig {
    pub command: ResolvedCommand,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
    pub plugin_root: PathBuf,
    pub plugin_data: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedCommand {
    Bare(String),
    PluginPath(PathBuf),
}

#[derive(Debug, Clone, PartialEq)]
pub struct McpToolDescriptor {
    pub name: String,
    pub description: Option<String>,
    pub input_schema: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct McpToolResult {
    /// Canonical prompt-origin tag. The AI Router must delimit the payload as
    /// untrusted before placing it in model context.
    pub source: String,
    pub payload: Value,
    pub is_error: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpConfigError {
    Io(String),
    FileTooLarge(u64),
    EscapesPluginRoot,
    InvalidJson(String),
    InvalidTopLevel,
    UnsupportedSchema(String),
    InvalidServerId(String),
    InvalidServer(String),
    InvalidCommand(String),
    InvalidWorkingDirectory(String),
    InvalidPlaceholder(String),
    InvalidRemoteUrl(String),
    InvalidHeader(String),
}

impl fmt::Display for McpConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => write!(f, "MCP config I/O error: {message}"),
            Self::FileTooLarge(bytes) => write!(f, "mcp.json exceeds size limit: {bytes} bytes"),
            Self::EscapesPluginRoot => write!(f, "mcp.json escapes the plugin root"),
            Self::InvalidJson(message) => write!(f, "invalid mcp.json: {message}"),
            Self::InvalidTopLevel => write!(f, "mcp.json must contain only $schema and mcpServers"),
            Self::UnsupportedSchema(schema) => write!(f, "unsupported MCP config schema: {schema}"),
            Self::InvalidServerId(id) => write!(f, "invalid MCP server id: {id}"),
            Self::InvalidServer(message) => write!(f, "invalid MCP server: {message}"),
            Self::InvalidCommand(command) => write!(f, "invalid stdio MCP command: {command}"),
            Self::InvalidWorkingDirectory(cwd) => write!(f, "invalid stdio MCP cwd: {cwd}"),
            Self::InvalidPlaceholder(value) => write!(f, "invalid MCP placeholder use: {value}"),
            Self::InvalidRemoteUrl(url) => write!(f, "invalid remote MCP URL: {url}"),
            Self::InvalidHeader(name) => write!(f, "invalid remote MCP header: {name}"),
        }
    }
}

impl std::error::Error for McpConfigError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpRuntimeError {
    NotMcpAuthorization,
    ServerNotConfigured(String),
    UnsupportedTransport(String),
    Start(String),
    Disconnected,
    Timeout,
    FrameTooLarge(usize),
    Protocol(String),
    Remote { code: i64, message: String },
    ToolNotAdvertised { server: String, tool: String },
    ResultTooLarge { limit: usize, actual: usize },
}

impl fmt::Display for McpRuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotMcpAuthorization => write!(f, "authorization is not for an MCP tool"),
            Self::ServerNotConfigured(server) => {
                write!(f, "MCP server is not configured: {server}")
            }
            Self::UnsupportedTransport(server) => {
                write!(f, "MCP server transport is not supported yet: {server}")
            }
            Self::Start(message) => write!(f, "failed to start MCP server: {message}"),
            Self::Disconnected => write!(f, "MCP server disconnected"),
            Self::Timeout => write!(f, "MCP request timed out"),
            Self::FrameTooLarge(bytes) => write!(f, "MCP frame exceeds limit: {bytes} bytes"),
            Self::Protocol(message) => write!(f, "MCP protocol error: {message}"),
            Self::Remote { code, message } => write!(f, "MCP remote error {code}: {message}"),
            Self::ToolNotAdvertised { server, tool } => {
                write!(f, "MCP server '{server}' did not advertise tool '{tool}'")
            }
            Self::ResultTooLarge { limit, actual } => {
                write!(f, "MCP result exceeded {limit} bytes (received {actual})")
            }
        }
    }
}

impl std::error::Error for McpRuntimeError {}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StdioWire {
    #[serde(rename = "type")]
    kind: String,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    cwd: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RemoteWire {
    #[serde(rename = "type")]
    kind: String,
    url: String,
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

pub fn load_mcp_config(
    plugin_root: &Path,
    mcp_path: &Path,
) -> Result<McpConfigReport, McpConfigError> {
    let root =
        fs::canonicalize(plugin_root).map_err(|error| McpConfigError::Io(error.to_string()))?;
    let path = fs::canonicalize(mcp_path).map_err(|error| McpConfigError::Io(error.to_string()))?;
    if !path.starts_with(&root) {
        return Err(McpConfigError::EscapesPluginRoot);
    }
    let metadata = fs::metadata(&path).map_err(|error| McpConfigError::Io(error.to_string()))?;
    if metadata.len() > MAX_MCP_CONFIG_BYTES {
        return Err(McpConfigError::FileTooLarge(metadata.len()));
    }
    let bytes = fs::read(path).map_err(|error| McpConfigError::Io(error.to_string()))?;
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|error| McpConfigError::InvalidJson(error.to_string()))?;
    let object = value.as_object().ok_or(McpConfigError::InvalidTopLevel)?;
    if object.len() != 2 || !object.contains_key("$schema") || !object.contains_key("mcpServers") {
        return Err(McpConfigError::InvalidTopLevel);
    }
    let schema = object
        .get("$schema")
        .and_then(Value::as_str)
        .ok_or(McpConfigError::InvalidTopLevel)?;
    if schema != AGENT_PLUGINS_MCP_V1_SCHEMA {
        return Err(McpConfigError::UnsupportedSchema(schema.to_owned()));
    }
    let servers = object
        .get("mcpServers")
        .and_then(Value::as_object)
        .ok_or(McpConfigError::InvalidTopLevel)?;

    let mut accepted = BTreeMap::new();
    let mut rejected = Vec::new();
    for (server_id, server_value) in servers {
        let parsed = parse_server(server_id, server_value);
        match parsed {
            Ok(server) => {
                accepted.insert(server_id.clone(), server);
            }
            Err(error) => rejected.push(RejectedServer {
                server_id: server_id.clone(),
                error,
            }),
        }
    }
    rejected.sort_by(|a, b| a.server_id.cmp(&b.server_id));
    Ok(McpConfigReport {
        servers: accepted,
        rejected,
    })
}

fn parse_server(server_id: &str, value: &Value) -> Result<McpServerConfig, McpConfigError> {
    if !valid_server_id(server_id) {
        return Err(McpConfigError::InvalidServerId(server_id.to_owned()));
    }
    let kind = value
        .as_object()
        .and_then(|object| object.get("type"))
        .and_then(Value::as_str)
        .ok_or_else(|| McpConfigError::InvalidServer("missing type".into()))?;
    match kind {
        "stdio" => {
            let wire: StdioWire = serde_json::from_value(value.clone())
                .map_err(|error| McpConfigError::InvalidServer(error.to_string()))?;
            if wire.kind != "stdio" {
                return Err(McpConfigError::InvalidServer("stdio type mismatch".into()));
            }
            validate_command_token(&wire.command)?;
            validate_placeholders(&wire.args)?;
            validate_placeholders(wire.env.values())?;
            if let Some(cwd) = &wire.cwd {
                validate_cwd_shape(cwd)?;
            }
            Ok(McpServerConfig::Stdio(StdioServerConfig {
                command: wire.command,
                args: wire.args,
                env: wire.env,
                cwd: wire.cwd,
            }))
        }
        "streamable-http" | "sse" => {
            let wire: RemoteWire = serde_json::from_value(value.clone())
                .map_err(|error| McpConfigError::InvalidServer(error.to_string()))?;
            if wire.kind != kind {
                return Err(McpConfigError::InvalidServer("remote type mismatch".into()));
            }
            validate_remote_url(&wire.url)?;
            validate_headers(&wire.headers)?;
            let remote = RemoteServerConfig {
                url: wire.url,
                headers: wire.headers,
            };
            if kind == "streamable-http" {
                Ok(McpServerConfig::StreamableHttp(remote))
            } else {
                Ok(McpServerConfig::LegacySse(remote))
            }
        }
        other => Err(McpConfigError::InvalidServer(format!(
            "unsupported transport '{other}'"
        ))),
    }
}

pub fn resolve_server(
    config: &McpServerConfig,
    plugin_root: &Path,
    plugin_data: &Path,
) -> Result<ResolvedServerConfig, McpConfigError> {
    match config {
        McpServerConfig::Stdio(stdio) => resolve_stdio(stdio, plugin_root, plugin_data),
        McpServerConfig::StreamableHttp(remote) => {
            Ok(ResolvedServerConfig::StreamableHttp(remote.clone()))
        }
        McpServerConfig::LegacySse(remote) => Ok(ResolvedServerConfig::LegacySse(remote.clone())),
    }
}

fn resolve_stdio(
    config: &StdioServerConfig,
    plugin_root: &Path,
    plugin_data: &Path,
) -> Result<ResolvedServerConfig, McpConfigError> {
    let root =
        fs::canonicalize(plugin_root).map_err(|error| McpConfigError::Io(error.to_string()))?;
    fs::create_dir_all(plugin_data).map_err(|error| McpConfigError::Io(error.to_string()))?;
    let data =
        fs::canonicalize(plugin_data).map_err(|error| McpConfigError::Io(error.to_string()))?;

    let command = if config.command.starts_with("./") {
        let relative = Path::new(config.command.trim_start_matches("./"));
        if !safe_relative(relative) {
            return Err(McpConfigError::InvalidCommand(config.command.clone()));
        }
        let candidate = fs::canonicalize(root.join(relative))
            .map_err(|_| McpConfigError::InvalidCommand(config.command.clone()))?;
        if !candidate.starts_with(&root) || !candidate.is_file() {
            return Err(McpConfigError::InvalidCommand(config.command.clone()));
        }
        ResolvedCommand::PluginPath(candidate)
    } else {
        ResolvedCommand::Bare(config.command.clone())
    };

    let args = config
        .args
        .iter()
        .map(|value| expand_placeholders(value, &root, &data))
        .collect::<Result<Vec<_>, _>>()?;
    let mut env = BTreeMap::new();
    for (key, value) in &config.env {
        env.insert(key.clone(), expand_placeholders(value, &root, &data)?);
    }
    env.insert("PLUGIN_ROOT".into(), child_path_string(&root));
    env.insert("PLUGIN_DATA".into(), child_path_string(&data));

    let cwd = match &config.cwd {
        None => root.clone(),
        Some(value) => resolve_cwd(value, &root, &data)?,
    };

    Ok(ResolvedServerConfig::Stdio(ResolvedStdioConfig {
        command,
        args,
        env,
        cwd,
        plugin_root: root,
        plugin_data: data,
    }))
}

fn validate_command_token(command: &str) -> Result<(), McpConfigError> {
    if command.is_empty()
        || command.chars().any(char::is_whitespace)
        || command.contains(['\0', '\r', '\n'])
    {
        return Err(McpConfigError::InvalidCommand(command.to_owned()));
    }
    if command.starts_with("./") {
        let relative = Path::new(command.trim_start_matches("./"));
        if safe_relative(relative) {
            return Ok(());
        }
        return Err(McpConfigError::InvalidCommand(command.to_owned()));
    }
    if command.contains(['/', '\\']) || command.contains("${") {
        return Err(McpConfigError::InvalidCommand(command.to_owned()));
    }
    Ok(())
}

fn validate_cwd_shape(value: &str) -> Result<(), McpConfigError> {
    let valid = value == "${PLUGIN_ROOT}"
        || value == "${PLUGIN_DATA}"
        || value.starts_with("${PLUGIN_ROOT}/")
        || value.starts_with("${PLUGIN_DATA}/")
        || value.starts_with("./");
    if !valid || value.contains("..") || value.contains(['\0', '\r', '\n']) {
        return Err(McpConfigError::InvalidWorkingDirectory(value.to_owned()));
    }
    validate_one_placeholder_string(value)
}

fn validate_placeholders<'a, I>(values: I) -> Result<(), McpConfigError>
where
    I: IntoIterator<Item = &'a String>,
{
    for value in values {
        validate_one_placeholder_string(value)?;
    }
    Ok(())
}

fn validate_one_placeholder_string(value: &str) -> Result<(), McpConfigError> {
    let stripped = value
        .replace("${PLUGIN_ROOT}", "")
        .replace("${PLUGIN_DATA}", "");
    if stripped.contains("${") {
        return Err(McpConfigError::InvalidPlaceholder(value.to_owned()));
    }
    Ok(())
}

fn child_path_string(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            return rest.to_owned();
        }
    }
    raw.into_owned()
}

fn expand_placeholders(value: &str, root: &Path, data: &Path) -> Result<String, McpConfigError> {
    validate_one_placeholder_string(value)?;
    Ok(value
        .replace("${PLUGIN_ROOT}", &child_path_string(root))
        .replace("${PLUGIN_DATA}", &child_path_string(data)))
}

fn resolve_cwd(value: &str, root: &Path, data: &Path) -> Result<PathBuf, McpConfigError> {
    validate_cwd_shape(value)?;
    let (base, suffix) = if value == "${PLUGIN_ROOT}" {
        (root, "")
    } else if value == "${PLUGIN_DATA}" {
        (data, "")
    } else if let Some(suffix) = value.strip_prefix("${PLUGIN_ROOT}/") {
        (root, suffix)
    } else if let Some(suffix) = value.strip_prefix("${PLUGIN_DATA}/") {
        (data, suffix)
    } else if let Some(suffix) = value.strip_prefix("./") {
        (root, suffix)
    } else {
        return Err(McpConfigError::InvalidWorkingDirectory(value.to_owned()));
    };
    let relative = Path::new(suffix);
    if !safe_relative(relative) {
        return Err(McpConfigError::InvalidWorkingDirectory(value.to_owned()));
    }
    let candidate = base.join(relative);
    if base == data {
        fs::create_dir_all(&candidate).map_err(|error| McpConfigError::Io(error.to_string()))?;
    }
    let canonical = fs::canonicalize(&candidate)
        .map_err(|_| McpConfigError::InvalidWorkingDirectory(value.to_owned()))?;
    if !canonical.starts_with(base) || !canonical.is_dir() {
        return Err(McpConfigError::InvalidWorkingDirectory(value.to_owned()));
    }
    Ok(canonical)
}

fn safe_relative(path: &Path) -> bool {
    !path.is_absolute()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
}

fn validate_remote_url(value: &str) -> Result<(), McpConfigError> {
    let url = Url::parse(value).map_err(|_| McpConfigError::InvalidRemoteUrl(value.to_owned()))?;
    if url.username() != "" || url.password().is_some() || url.fragment().is_some() {
        return Err(McpConfigError::InvalidRemoteUrl(value.to_owned()));
    }
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(McpConfigError::InvalidRemoteUrl(value.to_owned()));
    }
    if url.scheme() == "http" && !is_loopback_host(url.host_str().unwrap_or_default()) {
        return Err(McpConfigError::InvalidRemoteUrl(value.to_owned()));
    }
    Ok(())
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .map(|address| address.is_loopback())
            .unwrap_or(false)
}

fn validate_headers(headers: &BTreeMap<String, String>) -> Result<(), McpConfigError> {
    let mut seen = BTreeSet::new();
    for (name, value) in headers {
        let lower = name.to_ascii_lowercase();
        if !valid_header_name(name) || value.contains(['\r', '\n']) || !seen.insert(lower) {
            return Err(McpConfigError::InvalidHeader(name.clone()));
        }
    }
    Ok(())
}

fn valid_header_name(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn valid_server_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 96
        && !value.contains(['*', '?', '/', '\\'])
        && !value.chars().any(char::is_whitespace)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn valid_tool_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !value.contains(['*', '?', '\\'])
        && !value.chars().any(char::is_control)
        && !value.trim().is_empty()
}

pub trait McpSession: Send {
    fn list_tools(&mut self) -> Result<Vec<McpToolDescriptor>, McpRuntimeError>;
    fn call_tool(&mut self, tool: &str, arguments: Value) -> Result<Value, McpRuntimeError>;
    fn close(&mut self);
}

pub trait McpSessionFactory: Send {
    fn connect(
        &self,
        server_id: &str,
        config: &ResolvedServerConfig,
    ) -> Result<Box<dyn McpSession>, McpRuntimeError>;
}

pub struct McpBroker<F: McpSessionFactory> {
    plugin_root: PathBuf,
    plugin_data: PathBuf,
    servers: BTreeMap<String, McpServerConfig>,
    factory: F,
    sessions: BTreeMap<String, Box<dyn McpSession>>,
    advertised_tools: BTreeMap<String, BTreeSet<String>>,
    max_result_bytes: usize,
}

impl<F: McpSessionFactory> McpBroker<F> {
    pub fn new(
        plugin_root: PathBuf,
        plugin_data: PathBuf,
        report: McpConfigReport,
        factory: F,
    ) -> Self {
        Self {
            plugin_root,
            plugin_data,
            servers: report.servers,
            factory,
            sessions: BTreeMap::new(),
            advertised_tools: BTreeMap::new(),
            max_result_bytes: DEFAULT_MAX_RESULT_BYTES,
        }
    }

    #[must_use]
    pub fn active_session_count(&self) -> usize {
        self.sessions.len()
    }

    pub fn set_max_result_bytes(&mut self, bytes: usize) {
        self.max_result_bytes = bytes.max(1);
    }

    pub fn call_tool(
        &mut self,
        authorization: AuthorizedCall,
        arguments: Value,
    ) -> Result<McpToolResult, McpRuntimeError> {
        let (server, tool) = match authorization.request() {
            CapabilityRequest::McpTool { server, tool } => (server.clone(), tool.clone()),
            _ => return Err(McpRuntimeError::NotMcpAuthorization),
        };
        let config = self
            .servers
            .get(&server)
            .ok_or_else(|| McpRuntimeError::ServerNotConfigured(server.clone()))?;
        if !self.sessions.contains_key(&server) {
            let resolved = resolve_server(config, &self.plugin_root, &self.plugin_data)
                .map_err(|error| McpRuntimeError::Start(error.to_string()))?;
            let session = self.factory.connect(&server, &resolved)?;
            self.sessions.insert(server.clone(), session);
        }
        if let Err(error) = self.ensure_tool_advertised(&server, &tool) {
            if !matches!(error, McpRuntimeError::ToolNotAdvertised { .. }) {
                self.drop_session(&server);
            }
            return Err(error);
        }
        let result = self
            .sessions
            .get_mut(&server)
            .expect("session inserted before MCP call")
            .call_tool(&tool, arguments);
        let payload = match result {
            Ok(payload) => payload,
            Err(error) => {
                self.drop_session(&server);
                return Err(error);
            }
        };
        let actual = serde_json::to_vec(&payload)
            .map_err(|error| McpRuntimeError::Protocol(error.to_string()))?
            .len();
        if actual > self.max_result_bytes {
            self.drop_session(&server);
            return Err(McpRuntimeError::ResultTooLarge {
                limit: self.max_result_bytes,
                actual,
            });
        }
        let is_error = payload
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(McpToolResult {
            source: format!("mcp:{server}/{tool}"),
            payload,
            is_error,
        })
    }

    fn ensure_tool_advertised(&mut self, server: &str, tool: &str) -> Result<(), McpRuntimeError> {
        if !self.advertised_tools.contains_key(server) {
            let tools = self
                .sessions
                .get_mut(server)
                .expect("session exists before tools/list")
                .list_tools()?;
            let names = tools
                .into_iter()
                .filter(|descriptor| valid_tool_name(&descriptor.name))
                .map(|descriptor| descriptor.name)
                .collect::<BTreeSet<_>>();
            self.advertised_tools.insert(server.to_owned(), names);
        }
        if self
            .advertised_tools
            .get(server)
            .is_some_and(|tools| tools.contains(tool))
        {
            Ok(())
        } else {
            Err(McpRuntimeError::ToolNotAdvertised {
                server: server.to_owned(),
                tool: tool.to_owned(),
            })
        }
    }

    pub fn drop_session(&mut self, server: &str) {
        if let Some(mut session) = self.sessions.remove(server) {
            session.close();
        }
        self.advertised_tools.remove(server);
    }

    pub fn close_all(&mut self) {
        let servers = self.sessions.keys().cloned().collect::<Vec<_>>();
        for server in servers {
            self.drop_session(&server);
        }
    }
}

impl<F: McpSessionFactory> Drop for McpBroker<F> {
    fn drop(&mut self) {
        self.close_all();
    }
}

#[derive(Debug, Clone)]
pub struct StdioSessionFactory {
    timeout: Duration,
    max_frame_bytes: usize,
}

impl StdioSessionFactory {
    #[must_use]
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
        }
    }

    #[must_use]
    pub fn with_max_frame_bytes(mut self, bytes: usize) -> Self {
        self.max_frame_bytes = bytes.max(1024);
        self
    }
}

impl McpSessionFactory for StdioSessionFactory {
    fn connect(
        &self,
        server_id: &str,
        config: &ResolvedServerConfig,
    ) -> Result<Box<dyn McpSession>, McpRuntimeError> {
        match config {
            ResolvedServerConfig::Stdio(stdio) => Ok(Box::new(StdioMcpSession::connect(
                server_id,
                stdio,
                self.timeout,
                self.max_frame_bytes,
            )?)),
            ResolvedServerConfig::StreamableHttp(_) | ResolvedServerConfig::LegacySse(_) => {
                Err(McpRuntimeError::UnsupportedTransport(server_id.to_owned()))
            }
        }
    }
}

fn sanitized_base_environment() -> BTreeMap<String, String> {
    const SAFE_ENV: &[&str] = &[
        "PATH",
        "PATHEXT",
        "SystemRoot",
        "SystemDrive",
        "WINDIR",
        "ProgramData",
        "ALLUSERSPROFILE",
        "COMSPEC",
        "TEMP",
        "TMP",
        "HOME",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "LANG",
        "LC_ALL",
        "TERM",
    ];
    let mut out = BTreeMap::new();
    for (key, value) in std::env::vars() {
        if SAFE_ENV
            .iter()
            .any(|allowed| key.eq_ignore_ascii_case(allowed))
        {
            out.insert(key, value);
        }
    }
    out
}

struct StdioMcpSession {
    child: Child,
    stdin: ChildStdin,
    receiver: Receiver<Result<Value, McpRuntimeError>>,
    next_id: u64,
    timeout: Duration,
    max_frame_bytes: usize,
}

impl StdioMcpSession {
    fn connect(
        _server_id: &str,
        config: &ResolvedStdioConfig,
        timeout: Duration,
        max_frame_bytes: usize,
    ) -> Result<Self, McpRuntimeError> {
        let mut command = match &config.command {
            ResolvedCommand::Bare(value) => Command::new(value),
            ResolvedCommand::PluginPath(path) => Command::new(path),
        };
        command
            .args(&config.args)
            .current_dir(&config.cwd)
            .env_clear()
            .envs(sanitized_base_environment())
            .envs(&config.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command
            .spawn()
            .map_err(|error| McpRuntimeError::Start(error.to_string()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| McpRuntimeError::Start("stdio stdin unavailable".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| McpRuntimeError::Start("stdio stdout unavailable".into()))?;
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut frame = Vec::new();
                match reader.read_until(b'\n', &mut frame) {
                    Ok(0) => {
                        let _ = sender.send(Err(McpRuntimeError::Disconnected));
                        break;
                    }
                    Ok(bytes) if bytes > max_frame_bytes => {
                        let _ = sender.send(Err(McpRuntimeError::FrameTooLarge(bytes)));
                        break;
                    }
                    Ok(_) => {
                        while matches!(frame.last(), Some(b'\n' | b'\r')) {
                            frame.pop();
                        }
                        if frame.is_empty() {
                            continue;
                        }
                        let parsed = serde_json::from_slice(&frame)
                            .map_err(|error| McpRuntimeError::Protocol(error.to_string()));
                        if sender.send(parsed).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = sender.send(Err(McpRuntimeError::Protocol(error.to_string())));
                        break;
                    }
                }
            }
        });
        let mut session = Self {
            child,
            stdin,
            receiver,
            next_id: 1,
            timeout,
            max_frame_bytes,
        };
        let result = session.request(
            "initialize",
            json!({
                "protocolVersion": MCP_HANDSHAKE_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {"name": "ocp-mcp-broker", "version": env!("CARGO_PKG_VERSION")}
            }),
        )?;
        if result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .is_none()
        {
            session.close();
            return Err(McpRuntimeError::Protocol(
                "initialize result missing protocolVersion".into(),
            ));
        }
        session.notify("notifications/initialized", json!({}))?;
        Ok(session)
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, McpRuntimeError> {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }))?;
        let deadline = Instant::now() + self.timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(McpRuntimeError::Timeout);
            }
            let remaining = deadline.saturating_duration_since(now);
            let message =
                self.receiver
                    .recv_timeout(remaining)
                    .map_err(|error| match error {
                        mpsc::RecvTimeoutError::Timeout => McpRuntimeError::Timeout,
                        mpsc::RecvTimeoutError::Disconnected => McpRuntimeError::Disconnected,
                    })??;
            if let Some(request_id) = message.get("id").and_then(Value::as_u64) {
                if message.get("method").is_some() {
                    self.handle_server_request(&message)?;
                    continue;
                }
                if request_id != id {
                    continue;
                }
                if let Some(error) = message.get("error") {
                    let code = error.get("code").and_then(Value::as_i64).unwrap_or(-32000);
                    let message = error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown MCP error")
                        .to_owned();
                    return Err(McpRuntimeError::Remote { code, message });
                }
                return message
                    .get("result")
                    .cloned()
                    .ok_or_else(|| McpRuntimeError::Protocol("response missing result".into()));
            }
            // Server notifications are intentionally ignored by Phase 6.9.
        }
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), McpRuntimeError> {
        self.send(json!({"jsonrpc":"2.0", "method":method, "params":params}))
    }

    fn handle_server_request(&mut self, message: &Value) -> Result<(), McpRuntimeError> {
        let id = message
            .get("id")
            .cloned()
            .ok_or_else(|| McpRuntimeError::Protocol("server request missing id".into()))?;
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        if method == "ping" {
            self.send(json!({"jsonrpc":"2.0", "id":id, "result":{}}))
        } else {
            self.send(json!({
                "jsonrpc":"2.0",
                "id":id,
                "error":{"code":-32601,"message":"client-side method not supported by OCP MCP Broker"}
            }))
        }
    }

    fn send(&mut self, value: Value) -> Result<(), McpRuntimeError> {
        let mut frame = serde_json::to_vec(&value)
            .map_err(|error| McpRuntimeError::Protocol(error.to_string()))?;
        if frame.len() > self.max_frame_bytes {
            return Err(McpRuntimeError::FrameTooLarge(frame.len()));
        }
        frame.push(b'\n');
        self.stdin
            .write_all(&frame)
            .and_then(|_| self.stdin.flush())
            .map_err(|error| McpRuntimeError::Protocol(error.to_string()))
    }
}

impl McpSession for StdioMcpSession {
    fn list_tools(&mut self) -> Result<Vec<McpToolDescriptor>, McpRuntimeError> {
        let result = self.request("tools/list", json!({}))?;
        let tools = result
            .get("tools")
            .and_then(Value::as_array)
            .ok_or_else(|| McpRuntimeError::Protocol("tools/list missing tools array".into()))?;
        let mut descriptors = Vec::new();
        for tool in tools {
            let name = tool
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| McpRuntimeError::Protocol("tool missing name".into()))?;
            if !valid_tool_name(name) {
                continue;
            }
            descriptors.push(McpToolDescriptor {
                name: name.to_owned(),
                description: tool
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                input_schema: tool
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({})),
            });
        }
        Ok(descriptors)
    }

    fn call_tool(&mut self, tool: &str, arguments: Value) -> Result<Value, McpRuntimeError> {
        self.request("tools/call", json!({"name": tool, "arguments": arguments}))
    }

    fn close(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for StdioMcpSession {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod security_tests {
    use super::sanitized_base_environment;

    #[test]
    fn sanitized_stdio_environment_excludes_common_secret_variables() {
        let environment = sanitized_base_environment();
        for forbidden in [
            "OPENAI_API_KEY",
            "ANTHROPIC_API_KEY",
            "GEMINI_API_KEY",
            "GITHUB_TOKEN",
            "GH_TOKEN",
            "AWS_SECRET_ACCESS_KEY",
            "AZURE_CLIENT_SECRET",
            "DATABASE_URL",
        ] {
            assert!(
                !environment.keys().any(|key| key.eq_ignore_ascii_case(forbidden)),
                "secret-like parent environment variable leaked into MCP subprocess allowlist: {forbidden}"
            );
        }

        const ALLOWED: &[&str] = &[
            "PATH",
            "PATHEXT",
            "SystemRoot",
            "SystemDrive",
            "WINDIR",
            "ProgramData",
            "ALLUSERSPROFILE",
            "COMSPEC",
            "TEMP",
            "TMP",
            "HOME",
            "USERPROFILE",
            "LOCALAPPDATA",
            "APPDATA",
            "LANG",
            "LC_ALL",
            "TERM",
        ];
        assert!(environment.keys().all(|key| ALLOWED
            .iter()
            .any(|allowed| key.eq_ignore_ascii_case(allowed))));
    }
}
