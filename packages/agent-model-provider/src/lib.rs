//! Sprint 1 neutral Agent model boundary backed by the EXISTING AI Router.
//! This crate is NOT an Agent permission source, scheduler or tool executor.
//! The shipping Kernel must authenticate its Task lease before invoking it.
#![forbid(unsafe_code)]

use ocp_llm_router::{
    types::{
        CallerContext, Capability, ContentPart, CostClass, Limits, Message, Role, RoutePolicy,
        RouterRequest, StopReason,
    },
    Router,
};
use uuid::Uuid;

const MAX_INPUT_BYTES: usize = 32 * 1024;
const MAX_RESPONSE_BYTES: usize = 64 * 1024;

/// Agent-facing capability, NOT a particular vendor model or endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelCapability {
    Summarize,
}

pub struct AgentModelRequest<'a> {
    /// Trusted host's authenticated Task; not a profile string from wire.
    pub task_id: Uuid,
    pub correlation_id: Uuid,
    pub capability: ModelCapability,
    pub input: &'a str,
    pub max_output_tokens: u32,
    /// Per-request user intent is not enough: the provider adapter ALSO
    /// requires explicit host authorization before cloud fallback.
    pub request_cloud: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentModelResult {
    pub task_id: Uuid,
    pub text: String,
    /// Trace metadata only; never part of a Task permission or Skill contract.
    pub provider_id: String,
    pub fallback_depth: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentModelError {
    InvalidRequest,
    Unavailable,
    ModelRefused,
    UnsafeResponse,
}

pub trait OcpModelProvider {
    fn generate(
        &mut self,
        req: &AgentModelRequest<'_>,
    ) -> Result<AgentModelResult, AgentModelError>;
}

/// Owns an AI Router already configured by the trusted Kernel with local
/// and optional Cloud adapters/credentials/consent. No implicit default
/// provider is installed; Ollama is optional, NOT a runtime dependency.
pub struct RouterModelProvider {
    router: Router,
    host_cloud_authorized: bool,
}

impl RouterModelProvider {
    pub fn local_only(router: Router) -> Self {
        Self {
            router,
            host_cloud_authorized: false,
        }
    }
    /// Only the authenticated host consent/account workflow may call this.
    /// Calling it does not grant model-issued tool capabilities.
    pub fn set_host_cloud_authorized(&mut self, enabled: bool) {
        self.host_cloud_authorized = enabled;
    }
    pub fn router_mut(&mut self) -> &mut Router {
        &mut self.router
    }
}

impl OcpModelProvider for RouterModelProvider {
    fn generate(
        &mut self,
        req: &AgentModelRequest<'_>,
    ) -> Result<AgentModelResult, AgentModelError> {
        if req.task_id.is_nil()
            || req.correlation_id.is_nil()
            || req.input.trim().is_empty()
            || req.input.len() > MAX_INPUT_BYTES
            || req.input.chars().any(|c| c == '\0')
            || !(1..=4096).contains(&req.max_output_tokens)
        {
            return Err(AgentModelError::InvalidRequest);
        }
        // Avoid embedding model-specific type/endpoint in Agent Tasks. The
        // existing router enforces provider health, fallback and Cloud policy.
        let request = RouterRequest {
            request_id: Uuid::new_v4(),
            correlation_id: req.correlation_id,
            capability: Capability::Chat,
            messages: vec![
                Message {
                    role: Role::System,
                    content: vec![ContentPart::Text {
                        value: match req.capability {
                            ModelCapability::Summarize =>
                                "Return ONE exact, single-line, contiguous quote from the user input (500 characters maximum). Reproduce its spelling and capitalization exactly, with no prefix, quotation marks or Markdown. Never invent owners, deadlines, decisions, or take actions. If no supported quote exists, return an empty response.".into()
                        }
                    }],
                },
                Message {
                    role: Role::User,
                    content: vec![ContentPart::Text { value: req.input.to_owned() }],
                },
            ],
            memory_excerpts: vec![],
            tools: vec![], // no model-authored tools or side-effect authority
            caller_context: CallerContext {
                context_id: "agent-task".into(),
                granted_capabilities: vec![],
            },
            policy: RoutePolicy {
                max_cost_class: CostClass::Metered,
                allow_cloud: self.host_cloud_authorized && req.request_cloud,
            },
            streaming: false, // do not imply streaming when adapters are sync
            foreground: true,
            limits: Limits { max_output_tokens: req.max_output_tokens },
        };
        let reply = self
            .router
            .route(&request)
            .map_err(|_| AgentModelError::Unavailable)?;
        if reply.stop_reason == StopReason::Refused {
            return Err(AgentModelError::ModelRefused);
        }
        if reply.stop_reason != StopReason::End || !reply.tool_calls.is_empty() {
            return Err(AgentModelError::UnsafeResponse);
        }
        let mut text = String::new();
        for part in reply.content {
            match part {
                ContentPart::Text { value } => {
                    if text.len().saturating_add(value.len()) > MAX_RESPONSE_BYTES {
                        return Err(AgentModelError::UnsafeResponse);
                    }
                    text.push_str(&value);
                }
                ContentPart::Image { .. } | ContentPart::Audio { .. } => {
                    return Err(AgentModelError::UnsafeResponse)
                }
            }
        }
        if text.trim().is_empty() {
            return Err(AgentModelError::UnsafeResponse);
        }
        Ok(AgentModelResult {
            task_id: req.task_id,
            text,
            provider_id: reply.provider_id,
            fallback_depth: reply.fallback_depth,
        })
    }
}
