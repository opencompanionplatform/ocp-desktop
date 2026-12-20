//! Host-owned production Skill executor composition.
//!
//! The core SkillRuntime never links MCP transports. This adapter is the only
//! layer that combines the normal lazy Skill worker with the MCP broker. MCP
//! execution accepts only the exact one-shot AuthorizedCall minted by
//! ocp-skill-broker; server/tool strings are never accepted as authority.

#![forbid(unsafe_code)]

use ocp_skill_broker::AuthorizedCall;
use ocp_skill_mcp_broker::{load_mcp_config, McpBroker, McpSessionFactory, StdioSessionFactory};
use ocp_skill_runtime::{ExecutionAuthorization, ProcessSkillExecutor, SkillExecutor, ToolBinding};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
    time::Duration,
};

pub const MCP_CONFIG_FILE: &str = "mcp.json";

pub struct HostSkillExecutor<F: McpSessionFactory + Clone> {
    process: ProcessSkillExecutor,
    mcp_factory: F,
    plugin_data_root: PathBuf,
    mcp_sessions: BTreeMap<String, (PathBuf, McpBroker<F>)>,
}

impl HostSkillExecutor<StdioSessionFactory> {
    pub fn production(
        process: ProcessSkillExecutor,
        plugin_data_root: PathBuf,
        timeout: Duration,
    ) -> Self {
        Self::new(process, plugin_data_root, StdioSessionFactory::new(timeout))
    }
}

impl<F: McpSessionFactory + Clone> HostSkillExecutor<F> {
    #[must_use]
    pub fn new(process: ProcessSkillExecutor, plugin_data_root: PathBuf, mcp_factory: F) -> Self {
        Self {
            process,
            mcp_factory,
            plugin_data_root,
            mcp_sessions: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn active_mcp_skill_count(&self) -> usize {
        self.mcp_sessions.len()
    }

    fn data_dir_for(&self, skill_id: &str) -> Result<PathBuf, String> {
        let mut components = Path::new(skill_id).components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(_)), None)
                if !skill_id.is_empty() && skill_id != "." && skill_id != ".." =>
            {
                Ok(self.plugin_data_root.join(skill_id))
            }
            _ => Err("invalid skill id for MCP plugin data directory".into()),
        }
    }

    fn mcp_for(&mut self, skill_root: &Path, skill_id: &str) -> Result<&mut McpBroker<F>, String> {
        let root = std::fs::canonicalize(skill_root).map_err(|error| error.to_string())?;
        if let Some((existing_root, _)) = self.mcp_sessions.get(skill_id) {
            if existing_root != &root {
                return Err("MCP skill id was rebound to a different canonical root".into());
            }
        } else {
            let config_path = root.join(MCP_CONFIG_FILE);
            let report = load_mcp_config(&root, &config_path).map_err(|error| error.to_string())?;
            let data_dir = self.data_dir_for(skill_id)?;
            std::fs::create_dir_all(&data_dir).map_err(|error| error.to_string())?;
            let broker = McpBroker::new(root.clone(), data_dir, report, self.mcp_factory.clone());
            self.mcp_sessions
                .insert(skill_id.to_owned(), (root.clone(), broker));
        }
        self.mcp_sessions
            .get_mut(skill_id)
            .map(|(_, broker)| broker)
            .ok_or_else(|| "MCP broker session was not retained".to_owned())
    }
}

impl<F: McpSessionFactory + Clone + Send> SkillExecutor for HostSkillExecutor<F> {
    fn execute(
        &mut self,
        authorization: ExecutionAuthorization,
        skill_root: &Path,
        binding: ToolBinding,
        arguments: Value,
        max_output_bytes: usize,
    ) -> Result<Value, String> {
        self.process.execute(
            authorization,
            skill_root,
            binding,
            arguments,
            max_output_bytes,
        )
    }

    fn execute_mcp(
        &mut self,
        authorization: AuthorizedCall,
        skill_root: &Path,
        arguments: Value,
        max_output_bytes: usize,
    ) -> Result<Value, String> {
        let skill_id = authorization.skill_id().to_owned();
        let broker = self.mcp_for(skill_root, &skill_id)?;
        broker.set_max_result_bytes(max_output_bytes);
        let result = broker
            .call_tool(authorization, arguments)
            .map_err(|error| error.to_string())?;
        Ok(json!({
            "schema": "ocp.mcp-tool-result/1",
            "source": result.source,
            "isError": result.is_error,
            "payload": result.payload,
        }))
    }

    fn is_started(&self, skill_id: &str) -> bool {
        self.process.is_started(skill_id)
            || self
                .mcp_sessions
                .get(skill_id)
                .is_some_and(|(_, broker)| broker.active_session_count() > 0)
    }

    fn shutdown(&mut self) {
        self.mcp_sessions.clear();
        self.process.shutdown();
    }
}
