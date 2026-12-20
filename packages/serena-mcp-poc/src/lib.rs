//! Phase 6.10 proof-of-concept wiring OCP's capability and MCP brokers to an external Serena MCP server.
//! Production runtime integration remains a later step; this crate is an executable contract harness only.

#![forbid(unsafe_code)]

pub const SERENA_POC_SKILL_ID: &str = "serena-code";
pub const SERENA_POC_SERVER_ID: &str = "serena";
