//! Sign in with ChatGPT plan-usage provider.
//!
//! This adapter is intentionally separate from `providers::openai`: it uses an
//! OAuth access token granted through Sign in with ChatGPT, not an API key.
//! The current OpenAI OSS plan-usage contract requires public Responses HTTP,
//! `store:false`, `stream:true`, complete turn context on every request and no
//! HTTP `previous_response_id`. Unsupported audio/video input is rejected before
//! any network call. Function tools remain neutral Router `ToolSpec`s; OCP's
//! Capability Broker continues to decide which tool calls may execute.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::adapter::{ProviderAdapter, ProviderError};
use crate::types::{
    Capability, ContentPart, CostClass, EstimatedCost, LatencyClass, Locality, ModelInfo,
    ProviderCapabilities, Role, RouterRequest, RouterResponse, StopReason, ToolCallOut, Usage,
};

const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";

#[derive(Debug, Serialize)]
struct PlanResponsesRequest<'a> {
    model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    instructions: Option<String>,
    input: Vec<PlanInputItem>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<PlanRequestTool>,
    store: bool,
    stream: bool,
}

#[derive(Debug, Serialize)]
struct PlanInputItem {
    role: &'static str,
    content: String,
}

#[derive(Debug, Serialize)]
struct PlanRequestTool {
    #[serde(rename = "type")]
    kind: &'static str,
    name: String,
    description: String,
    parameters: Value,
}

#[derive(Debug, Deserialize)]
struct PlanResponsesResponse {
    #[serde(default)]
    output: Vec<PlanOutputItem>,
    #[serde(default)]
    usage: Option<PlanResponsesUsage>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum PlanOutputItem {
    Message {
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        content: Vec<PlanMessageContentPart>,
    },
    FunctionCall {
        #[allow(dead_code)]
        call_id: String,
        name: String,
        arguments: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum PlanMessageContentPart {
    OutputText {
        text: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
struct PlanResponsesUsage {
    #[serde(default)]
    input_tokens: u32,
    #[serde(default)]
    output_tokens: u32,
}

#[derive(Debug, Deserialize)]
struct CompletedEvent {
    response: PlanResponsesResponse,
}

#[derive(Debug, Deserialize)]
struct FailedEvent {
    response: FailedResponse,
}

#[derive(Debug, Deserialize)]
struct FailedResponse {
    #[serde(default)]
    error: Option<PlanError>,
}

#[derive(Debug, Deserialize)]
struct PlanError {
    #[serde(default)]
    code: Option<String>,
}

fn flatten_text(parts: &[ContentPart]) -> Result<String, ProviderError> {
    let mut text = Vec::new();
    for part in parts {
        match part {
            ContentPart::Text { value } => text.push(value.as_str()),
            ContentPart::Image { .. } | ContentPart::Audio { .. } => {
                // The runtime's ChatGPT-plan slice is text-first. Audio is
                // explicitly unsupported by SIWC today; image refs also need
                // a dedicated safe materialization contract before enabling.
                return Err(ProviderError::ElevatedErrorRate);
            }
        }
    }
    Ok(text.join("\n"))
}

fn role_str(role: Role) -> &'static str {
    match role {
        Role::Assistant => "assistant",
        Role::System | Role::User | Role::Tool => "user",
    }
}

fn parse_tool_arguments(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()))
}

fn build_request<'a>(
    model: &'a str,
    request: &RouterRequest,
) -> Result<PlanResponsesRequest<'a>, ProviderError> {
    if request.capability != Capability::Chat {
        return Err(ProviderError::ElevatedErrorRate);
    }

    let instructions = request
        .messages
        .iter()
        .filter(|message| message.role == Role::System)
        .map(|message| flatten_text(&message.content))
        .collect::<Result<Vec<_>, _>>()?
        .join("\n\n");

    let input = request
        .messages
        .iter()
        .filter(|message| message.role != Role::System)
        .map(|message| {
            Ok(PlanInputItem {
                role: role_str(message.role),
                content: flatten_text(&message.content)?,
            })
        })
        .collect::<Result<Vec<_>, ProviderError>>()?;

    Ok(PlanResponsesRequest {
        model,
        instructions: (!instructions.is_empty()).then_some(instructions),
        input,
        tools: request
            .tools
            .iter()
            .map(|tool| PlanRequestTool {
                kind: "function",
                name: tool.name.clone(),
                description: tool.description.clone(),
                parameters: tool.input_schema.clone(),
            })
            .collect(),
        store: false,
        stream: true,
    })
}

fn to_router_response(
    request: &RouterRequest,
    provider_id: &str,
    model_id: &str,
    parsed: PlanResponsesResponse,
    incomplete: bool,
) -> RouterResponse {
    let mut content = Vec::new();
    let mut tool_calls = Vec::new();
    let mut item_incomplete = incomplete;
    for item in parsed.output {
        match item {
            PlanOutputItem::Message {
                status,
                content: parts,
            } => {
                if status.as_deref() == Some("incomplete") {
                    item_incomplete = true;
                }
                for part in parts {
                    if let PlanMessageContentPart::OutputText { text } = part {
                        content.push(ContentPart::Text { value: text });
                    }
                }
            }
            PlanOutputItem::FunctionCall {
                name, arguments, ..
            } => {
                tool_calls.push(ToolCallOut {
                    name,
                    input: parse_tool_arguments(&arguments),
                });
            }
            PlanOutputItem::Other => {}
        }
    }
    let stop_reason = if !tool_calls.is_empty() {
        StopReason::ToolCall
    } else if item_incomplete {
        StopReason::MaxTokens
    } else {
        StopReason::End
    };
    let (input_tokens, output_tokens) = parsed
        .usage
        .map(|usage| (usage.input_tokens, usage.output_tokens))
        .unwrap_or((0, 0));
    RouterResponse {
        request_id: request.request_id,
        provider_id: provider_id.to_owned(),
        model_id: model_id.to_owned(),
        content,
        tool_calls,
        stop_reason,
        usage: Usage {
            input_tokens,
            output_tokens,
            // Plan usage consumes a finite shared allowance/credits, so keep it
            // in the router's bounded-use class rather than calling it free.
            cost_class: CostClass::Metered,
            estimated_cost: EstimatedCost {
                amount: 0.0,
                currency: "USD".to_owned(),
            },
        },
        fallback_depth: 0,
    }
}

fn provider_error_from_plan_code(code: Option<&str>) -> ProviderError {
    match code.unwrap_or_default() {
        "subscription_sharing_usage_limit_exceeded" => ProviderError::QuotaExceeded,
        "subscription_sharing_usage_unavailable" | "subscription_sharing_user_unavailable" => {
            ProviderError::Unreachable
        }
        "subscription_sharing_invalid_user"
        | "subscription_sharing_user_not_eligible"
        | "chatpass_v2_scope_not_authorized"
        | "chatpass_v2_invalid_authorization_context" => ProviderError::AuthFailed,
        "subscription_sharing_unsupported_capability"
        | "subscription_sharing_route_not_supported" => ProviderError::ElevatedErrorRate,
        _ => ProviderError::ElevatedErrorRate,
    }
}

fn map_transport_error(error: &ureq::Error) -> ProviderError {
    match error {
        ureq::Error::Timeout(_) => ProviderError::Timeout,
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed | ureq::Error::Io(_) => {
            ProviderError::Unreachable
        }
        ureq::Error::StatusCode(401 | 403) => ProviderError::AuthFailed,
        ureq::Error::StatusCode(429) => ProviderError::QuotaExceeded,
        ureq::Error::StatusCode(503) => ProviderError::Unreachable,
        ureq::Error::StatusCode(_) | ureq::Error::Json(_) => ProviderError::ElevatedErrorRate,
        _ => ProviderError::Unreachable,
    }
}

fn parse_sse_terminal(
    request: &RouterRequest,
    provider_id: &str,
    model_id: &str,
    raw: &str,
) -> Result<RouterResponse, ProviderError> {
    let mut terminal: Option<RouterResponse> = None;
    let mut terminal_seen = false;
    for line in raw.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        match value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "response.completed" => {
                let event: CompletedEvent =
                    serde_json::from_value(value).map_err(|_| ProviderError::ElevatedErrorRate)?;
                terminal = Some(to_router_response(
                    request,
                    provider_id,
                    model_id,
                    event.response,
                    false,
                ));
                terminal_seen = true;
            }
            "response.incomplete" => {
                let event: CompletedEvent =
                    serde_json::from_value(value).map_err(|_| ProviderError::ElevatedErrorRate)?;
                terminal = Some(to_router_response(
                    request,
                    provider_id,
                    model_id,
                    event.response,
                    true,
                ));
                terminal_seen = true;
            }
            "response.failed" => {
                let event: FailedEvent =
                    serde_json::from_value(value).map_err(|_| ProviderError::ElevatedErrorRate)?;
                return Err(provider_error_from_plan_code(
                    event
                        .response
                        .error
                        .as_ref()
                        .and_then(|error| error.code.as_deref()),
                ));
            }
            _ => {}
        }
    }
    if !terminal_seen {
        return Err(ProviderError::ElevatedErrorRate);
    }
    terminal.ok_or(ProviderError::ElevatedErrorRate)
}

/// OAuth-backed ChatGPT-plan Responses provider. Credential input is the
/// selected profile's current short-lived access token, resolved by Kernel at
/// call time. Refresh-token handling remains outside this adapter.
pub struct ChatGptPlanAdapter {
    caps: ProviderCapabilities,
    base_url: String,
    model: String,
    agent: ureq::Agent,
}

impl ChatGptPlanAdapter {
    #[must_use]
    pub fn new(model: impl Into<String>, timeout: Duration) -> Self {
        Self::with_base_url(DEFAULT_BASE_URL, model, timeout)
    }

    #[must_use]
    pub fn with_base_url(
        base_url: impl Into<String>,
        model: impl Into<String>,
        timeout: Duration,
    ) -> Self {
        let model = model.into();
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .proxy(ureq::Proxy::try_from_env())
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .provider(ureq::tls::TlsProvider::NativeTls)
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            )
            .build();
        Self {
            caps: ProviderCapabilities {
                provider_id: "chatgpt-plan".to_owned(),
                locality: Locality::Cloud,
                capabilities: vec![Capability::Chat],
                streaming: true,
                context_window: 128_000,
                latency_class: LatencyClass::Interactive,
                cost_class: CostClass::Metered,
                models: vec![ModelInfo {
                    model_id: model.clone(),
                    capabilities: vec![Capability::Chat],
                    streaming: true,
                }],
            },
            base_url: base_url.into(),
            model,
            agent: config.new_agent(),
        }
    }
}

impl ProviderAdapter for ChatGptPlanAdapter {
    fn capabilities(&self) -> &ProviderCapabilities {
        &self.caps
    }

    fn invoke(
        &self,
        request: &RouterRequest,
        credential: Option<&str>,
    ) -> Result<RouterResponse, ProviderError> {
        let Some(access_token) = credential.filter(|token| !token.trim().is_empty()) else {
            return Err(ProviderError::AuthFailed);
        };
        let body = build_request(&self.model, request)?;
        let url = format!("{}/responses", self.base_url.trim_end_matches('/'));
        let mut response = self
            .agent
            .post(url.as_str())
            .header("Authorization", format!("Bearer {access_token}").as_str())
            .header("Accept", "text/event-stream")
            .send_json(&body)
            .map_err(|error| map_transport_error(&error))?;
        let raw = response
            .body_mut()
            .read_to_string()
            .map_err(|error| map_transport_error(&error))?;
        parse_sse_terminal(request, &self.caps.provider_id, &self.model, &raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{CallerContext, Limits, Message, RoutePolicy, ToolSpec};
    use uuid::Uuid;

    fn sample_request() -> RouterRequest {
        RouterRequest {
            request_id: Uuid::now_v7(),
            correlation_id: Uuid::now_v7(),
            capability: Capability::Chat,
            messages: vec![
                Message {
                    role: Role::System,
                    content: vec![ContentPart::Text {
                        value: "Be concise.".to_owned(),
                    }],
                },
                Message {
                    role: Role::User,
                    content: vec![ContentPart::Text {
                        value: "Hello".to_owned(),
                    }],
                },
            ],
            memory_excerpts: vec![],
            tools: vec![ToolSpec {
                name: "clock.read".to_owned(),
                description: "Read a clock".to_owned(),
                input_schema: serde_json::json!({"type":"object","properties":{}}),
            }],
            caller_context: CallerContext {
                context_id: "phase8-test".to_owned(),
                granted_capabilities: vec!["clock.read".to_owned()],
            },
            policy: RoutePolicy {
                max_cost_class: CostClass::Metered,
                allow_cloud: true,
            },
            streaming: true,
            foreground: true,
            limits: Limits {
                max_output_tokens: 1024,
            },
        }
    }

    #[test]
    fn request_obeys_chatgpt_plan_http_preview_contract() {
        let body = build_request("gpt-6.1-sol", &sample_request()).expect("request");
        let value = serde_json::to_value(body).expect("serialize");
        assert_eq!(value.get("store").and_then(Value::as_bool), Some(false));
        assert_eq!(value.get("stream").and_then(Value::as_bool), Some(true));
        assert_eq!(
            value.get("instructions").and_then(Value::as_str),
            Some("Be concise.")
        );
        assert_eq!(value["input"][0]["role"], "user");
        for unsupported in [
            "background",
            "conversation",
            "max_output_tokens",
            "max_tool_calls",
            "metadata",
            "moderation",
            "multi_agent",
            "prompt",
            "prompt_cache_retention",
            "safety_identifier",
            "temperature",
            "top_logprobs",
            "top_p",
            "truncation",
            "user",
            "previous_response_id",
        ] {
            assert!(
                value.get(unsupported).is_none(),
                "unsupported field leaked: {unsupported}"
            );
        }
        assert_eq!(value["tools"][0]["type"], "function");
        assert_eq!(value["tools"][0]["name"], "clock.read");
    }

    #[test]
    fn non_text_input_is_rejected_before_transport() {
        let mut request = sample_request();
        request.messages[1].content = vec![ContentPart::Audio {
            value: "audio-ref".to_owned(),
        }];
        assert_eq!(
            build_request("gpt-6.1-sol", &request).unwrap_err(),
            ProviderError::ElevatedErrorRate
        );
    }

    #[test]
    fn completed_sse_maps_text_usage_and_tool_calls() {
        let request = sample_request();
        let raw = r#"event: response.completed
data: {"type":"response.completed","response":{"output":[{"type":"message","status":"completed","content":[{"type":"output_text","text":"hello back"}]},{"type":"function_call","call_id":"call-1","name":"clock.read","arguments":"{\"zone\":\"UTC\"}"}],"usage":{"input_tokens":12,"output_tokens":4}}}

"#;
        let response =
            parse_sse_terminal(&request, "chatgpt-plan", "gpt-6.1-sol", raw).expect("response");
        assert_eq!(
            response.content,
            vec![ContentPart::Text {
                value: "hello back".to_owned()
            }]
        );
        assert_eq!(response.tool_calls.len(), 1);
        assert_eq!(response.tool_calls[0].name, "clock.read");
        assert_eq!(response.stop_reason, StopReason::ToolCall);
        assert_eq!(response.usage.input_tokens, 12);
        assert_eq!(response.usage.output_tokens, 4);
    }

    #[test]
    fn failed_sse_preserves_usage_limit_as_quota_error() {
        let request = sample_request();
        let raw = r#"data: {"type":"response.failed","response":{"error":{"code":"subscription_sharing_usage_limit_exceeded"}}}

"#;
        assert_eq!(
            parse_sse_terminal(&request, "chatgpt-plan", "gpt-6.1-sol", raw).unwrap_err(),
            ProviderError::QuotaExceeded
        );
    }

    #[test]
    fn incomplete_sse_maps_to_max_tokens_without_assuming_success() {
        let request = sample_request();
        let raw = r#"data: {"type":"response.incomplete","response":{"output":[{"type":"message","status":"incomplete","content":[{"type":"output_text","text":"partial"}]}],"usage":{"input_tokens":2,"output_tokens":3}}}

"#;
        let response = parse_sse_terminal(&request, "chatgpt-plan", "gpt-6.1-sol", raw)
            .expect("incomplete response");
        assert_eq!(response.stop_reason, StopReason::MaxTokens);
    }
}
