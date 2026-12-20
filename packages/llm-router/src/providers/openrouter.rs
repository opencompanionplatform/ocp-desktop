//! OpenRouter adapter (I5 slice 3) — the first real *cloud* provider,
//! and so the first adapter that actually exercises TLS, Bearer-token
//! credentials (SEC-030), and the SEC-035 consent gate's real target
//! (`router.rs`'s consent gate is only meaningful once at least one
//! registered provider is genuinely `Locality::Cloud` and genuinely
//! reachable).
//!
//! Verified against OpenRouter's own published API docs before writing any
//! code (same discipline as the Ollama adapter): `POST
//! https://openrouter.ai/api/v1/chat/completions`, `Authorization: Bearer
//! <key>`, request `{model, messages:[{role,content}],
//! tools:[{type:"function",function:{name,description,parameters}}],
//! stream, max_tokens}`, response `{choices:[{finish_reason,message:
//! {role,content,tool_calls:[{id,type:"function",function:{name,
//! arguments}}]}}], usage:{prompt_tokens,completion_tokens,total_tokens}}`.
//! OpenRouter normalizes `finish_reason` across every underlying vendor to
//! one of `tool_calls`/`stop`/`length`/`content_filter`/`error` — this is
//! the first adapter that can actually produce `StopReason::Refused`
//! (`content_filter`/`error`), which the Ollama adapter never did (local
//! models have no equivalent content-moderation stop reason).
//!
//! One real wire-format difference from Ollama worth calling out because
//! it would have been an easy, silent bug: OpenRouter's
//! `tool_calls[].function.arguments` is a **JSON-encoded string**, not a
//! JSON object like Ollama's — it must be parsed, not used as-is.
//!
//! Deliberately out of scope for this slice, same as Ollama's:
//! multi-turn tool-result continuation (sending a prior tool's output back
//! as a `role: "tool"` message with `tool_call_id`) — this crate's neutral
//! `Message` type has no `tool_call_id` field yet, and nothing else in the
//! Router exercises multi-turn conversation state either, so extending the
//! contract for this one adapter now would be guessing ahead of an actual
//! need. Image content parts are likewise not wired (OpenRouter supports
//! `image_url` parts, but this crate's own `ContentPart::Image` doesn't yet
//! specify whether `value` is a URL or base64 data — mapping it correctly
//! would mean guessing at our *own* contract's semantics, not just the
//! vendor's).

#[cfg(windows)]
use std::io::Write;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::adapter::{ProviderAdapter, ProviderError};
use crate::types::{
    Capability, ContentPart, CostClass, EstimatedCost, LatencyClass, Locality, ModelInfo,
    ProviderCapabilities, Role, RouterRequest, RouterResponse, StopReason, ToolCallOut, Usage,
};

const DEFAULT_BASE_URL: &str = "https://openrouter.ai/api/v1";

/// Write only fixed-structure failure metadata to per-user app data. The
/// launcher does not pipe Kernel stderr to runtime-*.log, so stderr-only
/// diagnostics could not identify the real Groq 400 reported by QA.
/// NEVER log prompts, response bodies, URLs, API keys, headers or tool inputs.
fn emit_safe_provider_diagnostic(
    stage: &'static str,
    status: Option<u16>,
    tools: usize,
    gpt_oss_20b: bool,
) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default();
    let line = format!(
        "[OCP_AI_PROVIDER_DIAG] unix={} stage={} status={} tools={} model_family=gpt_oss_20b:{}",
        ts,
        stage,
        status.map_or_else(|| "none".to_owned(), |code| code.to_string()),
        tools,
        gpt_oss_20b
    );
    eprintln!("{line}");
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("LOCALAPPDATA") {
        let path = std::path::PathBuf::from(root)
            .join("OCP")
            .join("logs")
            .join("ai-provider-diagnostics.log");
        if path.parent().is_some_and(|dir| dir.is_dir()) {
            // Bound growth to 1 MiB; no arbitrary path or content from the
            // network is accepted. Files inherit user-profile permissions.
            if path
                .metadata()
                .map(|m| m.len() > 1_000_000)
                .unwrap_or(false)
            {
                return;
            }
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(path)
            {
                let _ = writeln!(file, "{line}");
            }
        }
    }
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: Vec<ChatRequestMessage>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<ChatTool>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    // Groq GPT-OSS models support single, but not parallel, tool calling.
    #[serde(skip_serializing_if = "Option::is_none")]
    parallel_tool_calls: Option<bool>,
    // Only populated on a bounded Groq tool-generation retry.
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
}

#[derive(Serialize)]
struct ChatRequestMessage {
    role: &'static str,
    content: String,
}

#[derive(Serialize)]
struct ChatTool {
    #[serde(rename = "type")]
    kind: &'static str,
    function: ChatToolFunction,
}

#[derive(Serialize)]
struct ChatToolFunction {
    name: String,
    description: String,
    parameters: Value,
}

#[derive(Deserialize)]
struct ChatResponse {
    #[serde(default)]
    choices: Vec<ChatChoice>,
    #[serde(default)]
    usage: Option<ChatUsage>,
}

#[derive(Deserialize)]
struct ChatChoice {
    finish_reason: Option<String>,
    message: ChatResponseMessage,
}

#[derive(Deserialize, Default)]
struct ChatResponseMessage {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<ChatResponseToolCall>,
}

#[derive(Deserialize)]
struct ChatResponseToolCall {
    function: ChatResponseFunctionCall,
}

#[derive(Deserialize)]
struct ChatResponseFunctionCall {
    name: String,
    /// A JSON-encoded **string** on this wire format, unlike Ollama's plain
    /// object -- see module doc. Parsed defensively in `to_router_response`.
    arguments: String,
}

#[derive(Deserialize)]
struct ChatUsage {
    #[serde(default)]
    prompt_tokens: u32,
    #[serde(default)]
    completion_tokens: u32,
}

fn role_str(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

fn flatten_content(parts: &[ContentPart]) -> String {
    parts
        .iter()
        .filter_map(|p| match p {
            ContentPart::Text { value } => Some(value.as_str()),
            ContentPart::Image { .. } | ContentPart::Audio { .. } => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn build_request<'a>(model: &'a str, request: &RouterRequest) -> ChatRequest<'a> {
    ChatRequest {
        model,
        messages: request
            .messages
            .iter()
            .map(|m| ChatRequestMessage {
                role: role_str(m.role),
                content: flatten_content(&m.content),
            })
            .collect(),
        tools: request
            .tools
            .iter()
            .map(|t| ChatTool {
                kind: "function",
                function: ChatToolFunction {
                    name: t.name.clone(),
                    description: t.description.clone(),
                    parameters: t.input_schema.clone(),
                },
            })
            .collect(),
        stream: false,
        max_tokens: Some(request.limits.max_output_tokens),
        parallel_tool_calls: None,
        temperature: None,
    }
}

fn apply_groq_tool_generation_retry(body: &mut ChatRequest<'_>) {
    body.temperature = Some(0.2);
    // This instruction affects generation only, not tool authorization.
    body.messages.insert(0, ChatRequestMessage {
        role: "system",
        content: "When using a tool, issue exactly one function call using one of the provided function names. Its arguments must be a valid JSON object conforming exactly to that function's parameters schema. Do not write tool-call markup, pseudo-code, or explanatory text instead of the function call. Never invent a function name or argument field.".to_owned(),
    });
}

fn apply_groq_single_tool_policy(base_url: &str, model: &str, body: &mut ChatRequest<'_>) {
    // Groq GPT-OSS model tool support is single-call only. Leave other
    // OpenAI-compatible endpoints unmodified (and omit optional fields).
    if !body.tools.is_empty()
        && base_url
            .trim_end_matches('/')
            .starts_with("https://api.groq.com/")
        && matches!(model, "openai/gpt-oss-20b" | "openai/gpt-oss-120b")
    {
        body.parallel_tool_calls = Some(false);
    }
}

/// Parses the JSON-string `arguments` field defensively: if it isn't valid
/// JSON (a misbehaving provider behind OpenRouter's normalization layer),
/// fall back to wrapping the raw string rather than failing the whole
/// response over one tool call's malformed arguments.
fn parse_tool_arguments(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()))
}

fn map_finish_reason(reason: Option<&str>, has_tool_calls: bool) -> StopReason {
    if has_tool_calls {
        return StopReason::ToolCall;
    }
    match reason {
        Some("length") => StopReason::MaxTokens,
        // `content_filter`: the model's output was moderated away.
        // `error`: the upstream vendor stopped generation abnormally.
        // Neither is "the model finished normally," so both map to the one
        // stop reason AI_PROVIDER_API gives us for "didn't really answer."
        Some("content_filter") | Some("error") => StopReason::Refused,
        _ => StopReason::End,
    }
}

fn to_router_response(
    request: &RouterRequest,
    provider_id: &str,
    model_id: &str,
    parsed: ChatResponse,
) -> Result<RouterResponse, ProviderError> {
    let choice = parsed
        .choices
        .into_iter()
        .next()
        .ok_or(ProviderError::InvalidResponse)?;
    let tool_calls: Vec<ToolCallOut> = choice
        .message
        .tool_calls
        .into_iter()
        .map(|tc| ToolCallOut {
            name: tc.function.name,
            input: parse_tool_arguments(&tc.function.arguments),
        })
        .collect();
    let stop_reason = map_finish_reason(choice.finish_reason.as_deref(), !tool_calls.is_empty());
    let content = match choice.message.content {
        Some(text) if !text.is_empty() => vec![ContentPart::Text { value: text }],
        _ => Vec::new(),
    };
    let (input_tokens, output_tokens) = parsed
        .usage
        .map(|u| (u.prompt_tokens, u.completion_tokens))
        .unwrap_or((0, 0));
    Ok(RouterResponse {
        request_id: request.request_id,
        provider_id: provider_id.to_owned(),
        model_id: model_id.to_owned(),
        content,
        tool_calls,
        stop_reason,
        usage: Usage {
            input_tokens,
            output_tokens,
            cost_class: CostClass::Metered,
            // Real cost needs a follow-up call to /api/v1/generation keyed
            // on the response `id` -- OpenRouter doesn't put actual billed
            // cost in this response body. Not wired this slice; documented
            // rather than silently reported as free.
            estimated_cost: EstimatedCost {
                amount: 0.0,
                currency: "USD".to_owned(),
            },
        },
        fallback_depth: 0, // overwritten by Router::route
    })
}

/// Never persist provider-supplied message text or generated arguments.
/// Groq errors may embed user content in the failed_generation field.
fn classify_groq_http_error(body: &str) -> &'static str {
    let Ok(parsed) = serde_json::from_str::<Value>(body) else {
        return "provider_error_unclassified";
    };
    let error = &parsed["error"];
    if error["code"].as_str() == Some("tool_use_failed")
        || error
            .get("failed_generation")
            .is_some_and(|failure| !failure.is_null())
    {
        return "provider_tool_generation_failed";
    }
    if error["code"].as_str() == Some("invalid_api_key") {
        return "provider_credentials_rejected";
    }
    if error["code"].as_str() == Some("model_not_found") {
        return "provider_model_not_found";
    }
    if error["type"].as_str() == Some("invalid_request_error") {
        return "provider_invalid_request";
    }
    "provider_error_unclassified"
}

fn map_error(err: &ureq::Error) -> ProviderError {
    match err {
        ureq::Error::Timeout(_) => ProviderError::Timeout,
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed | ureq::Error::Io(_) => {
            ProviderError::Unreachable
        }
        ureq::Error::StatusCode(429) => ProviderError::RateLimited,
        ureq::Error::StatusCode(401 | 403) => ProviderError::AuthFailed,
        ureq::Error::StatusCode(400 | 404 | 413 | 422) => ProviderError::InvalidRequest,
        ureq::Error::Json(_) => ProviderError::InvalidResponse,
        ureq::Error::StatusCode(_) => ProviderError::ElevatedErrorRate,
        _ => ProviderError::Unreachable,
    }
}

/// A real OpenRouter account, one adapter instance per model. `base_url`
/// defaults to the real endpoint but stays configurable (matches the
/// `OllamaAdapter` pattern, and is useful for pointing at a test double).
pub struct OpenRouterAdapter {
    caps: ProviderCapabilities,
    base_url: String,
    model: String,
    agent: ureq::Agent,
}

impl OpenRouterAdapter {
    #[must_use]
    pub fn new(
        provider_id: impl Into<String>,
        model: impl Into<String>,
        timeout: Duration,
    ) -> Self {
        Self::with_base_url(provider_id, DEFAULT_BASE_URL, model, timeout)
    }

    #[must_use]
    pub fn with_base_url(
        provider_id: impl Into<String>,
        base_url: impl Into<String>,
        model: impl Into<String>,
        timeout: Duration,
    ) -> Self {
        let model = model.into();
        // Explicit `native-tls` provider (see Cargo.toml comment): this
        // crate builds with `default-features = false`, so the TLS backend
        // must be configured here rather than relying on rustls being the
        // implicit default.
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            // Preserve bounded provider error body only for safe classification.
            .http_status_as_error(false)
            .proxy(ureq::Proxy::try_from_env())
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .provider(ureq::tls::TlsProvider::NativeTls)
                    // See `providers::claude`'s identical comment: ureq's
                    // `RootCerts` default (`WebPki`) needs a cargo feature
                    // this crate doesn't enable, so under `NativeTls` it
                    // silently resolves to zero root certs -- a real bug
                    // found live via `examples/fallback_live.rs`, not by any
                    // unit test (all of which mock the adapter). explicit
                    // `PlatformVerifier` makes native-tls use the Windows
                    // Certificate Store via SChannel, as intended when this
                    // adapter switched from `Rustls` to `NativeTls`.
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            )
            .build();
        Self {
            caps: ProviderCapabilities {
                provider_id: provider_id.into(),
                locality: Locality::Cloud,
                capabilities: vec![Capability::Chat],
                streaming: false, // this adapter only implements the non-streaming path (see module doc)
                context_window: 128_000, // conservative default; actual value is per-model, not queryable generically here
                latency_class: LatencyClass::Interactive,
                cost_class: CostClass::Metered,
                models: vec![ModelInfo {
                    model_id: model.clone(),
                    capabilities: vec![Capability::Chat],
                    streaming: false,
                }],
            },
            base_url: base_url.into(),
            model,
            agent: config.new_agent(),
        }
    }
}

impl ProviderAdapter for OpenRouterAdapter {
    fn capabilities(&self) -> &ProviderCapabilities {
        &self.caps
    }

    fn invoke(
        &self,
        request: &RouterRequest,
        credential: Option<&str>,
    ) -> Result<RouterResponse, ProviderError> {
        // SEC-030: unlike the local Ollama adapter, a credential here is
        // not optional -- OpenRouter requires it. Bailing out before making
        // a network call we already know will 401 is a courtesy, not a
        // behavior change: an unauthenticated call would fail with
        // ElevatedErrorRate anyway via `map_error`'s `StatusCode` arm.
        let Some(token) = credential else {
            return Err(ProviderError::Unreachable);
        };

        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
        let mut body = build_request(&self.model, request);
        apply_groq_single_tool_policy(&self.base_url, &self.model, &mut body);
        emit_safe_provider_diagnostic(
            "request",
            None,
            body.tools.len(),
            self.model == "openai/gpt-oss-20b",
        );

        let groq_gpt_oss_tools = !body.tools.is_empty()
            && self
                .base_url
                .trim_end_matches('/')
                .starts_with("https://api.groq.com/")
            && matches!(
                self.model.as_str(),
                "openai/gpt-oss-20b" | "openai/gpt-oss-120b"
            );
        for attempt in 0..2 {
            emit_safe_provider_diagnostic(
                "request",
                None,
                body.tools.len(),
                self.model == "openai/gpt-oss-20b",
            );
            let mut response = self
                .agent
                .post(url.as_str())
                .header("Authorization", format!("Bearer {token}").as_str())
                .send_json(&body)
                .map_err(|error| {
                    emit_safe_provider_diagnostic(
                        "transport_or_request",
                        None,
                        body.tools.len(),
                        self.model == "openai/gpt-oss-20b",
                    );
                    map_error(&error)
                })?;
            let status = response.status().as_u16();
            if status >= 400 {
                // Groq's 400 can mean malformed *generated* tool arguments,
                // rather than an invalid request schema. Never expose the
                // provider error body: failed_generation can contain prompts.
                let reason = if status == 400 && groq_gpt_oss_tools {
                    response
                        .body_mut()
                        .with_config()
                        .limit(4096)
                        .read_to_string()
                        .ok()
                        .map(|raw| classify_groq_http_error(&raw))
                        .unwrap_or("provider_error_unclassified")
                } else {
                    "provider_error_unclassified"
                };
                emit_safe_provider_diagnostic(
                    "http_response",
                    Some(status),
                    body.tools.len(),
                    self.model == "openai/gpt-oss-20b",
                );
                if status == 400 && groq_gpt_oss_tools {
                    emit_safe_provider_diagnostic(
                        reason,
                        Some(status),
                        body.tools.len(),
                        self.model == "openai/gpt-oss-20b",
                    );
                }
                // A single lower-temperature retry is allowed ONLY after
                // Groq explicitly reports malformed model-generated tools.
                // No tool was executed, so this cannot duplicate side effects.
                // A malformed submitted schema or model ID is never retried.
                if attempt == 0
                    && status == 400
                    && groq_gpt_oss_tools
                    && reason == "provider_tool_generation_failed"
                {
                    apply_groq_tool_generation_retry(&mut body);
                    emit_safe_provider_diagnostic(
                        "retry_tool_generation",
                        Some(status),
                        body.tools.len(),
                        self.model == "openai/gpt-oss-20b",
                    );
                    continue;
                }
                return Err(map_error(&ureq::Error::StatusCode(status)));
            }
            let parsed: ChatResponse = response.body_mut().read_json().map_err(|error| {
                emit_safe_provider_diagnostic(
                    "response_json_decode",
                    None,
                    body.tools.len(),
                    self.model == "openai/gpt-oss-20b",
                );
                map_error(&error)
            })?;
            return to_router_response(request, &self.caps.provider_id, &self.model, parsed)
                .inspect_err(|_| {
                    emit_safe_provider_diagnostic(
                        "response_shape",
                        None,
                        body.tools.len(),
                        self.model == "openai/gpt-oss-20b",
                    );
                });
        }
        Err(ProviderError::InvalidResponse)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{CallerContext, Limits, Message, RoutePolicy};
    use uuid::Uuid;

    fn sample_request() -> RouterRequest {
        RouterRequest {
            request_id: Uuid::now_v7(),
            correlation_id: Uuid::now_v7(),
            capability: Capability::Chat,
            messages: vec![Message {
                role: Role::User,
                content: vec![ContentPart::Text {
                    value: "what is the meaning of life?".to_owned(),
                }],
            }],
            memory_excerpts: vec![],
            tools: vec![],
            caller_context: CallerContext {
                context_id: "companion".to_owned(),
                granted_capabilities: vec![],
            },
            policy: RoutePolicy {
                max_cost_class: CostClass::Metered,
                allow_cloud: true,
            },
            streaming: false,
            foreground: true,
            limits: Limits {
                max_output_tokens: 512,
            },
        }
    }

    #[test]
    fn build_request_sets_max_tokens_from_the_neutral_limits_field() {
        let req = build_request("openai/gpt-4o", &sample_request());
        assert_eq!(req.model, "openai/gpt-4o");
        assert_eq!(req.max_tokens, Some(512));
        assert!(!req.stream);
    }

    #[test]
    fn groq_gpt_oss_disables_parallel_tool_calls_without_affecting_other_hosts() {
        let mut request = sample_request();
        request.tools.push(crate::types::ToolSpec {
            name: "translate_text".to_owned(),
            description: "translate".to_owned(),
            input_schema: serde_json::json!({"type":"object","properties":{"text":{"type":"string"}}}),
        });
        let mut body = build_request("openai/gpt-oss-20b", &request);
        assert_eq!(body.parallel_tool_calls, None);
        apply_groq_single_tool_policy(
            "https://api.groq.com/openai/v1",
            "openai/gpt-oss-20b",
            &mut body,
        );
        assert_eq!(body.parallel_tool_calls, Some(false));
        let json = serde_json::to_value(&body).expect("serializable");
        assert_eq!(json["parallel_tool_calls"], false);
        let mut other = build_request("openai/gpt-oss-20b", &request);
        apply_groq_single_tool_policy(
            "https://openrouter.ai/api/v1",
            "openai/gpt-oss-20b",
            &mut other,
        );
        assert_eq!(other.parallel_tool_calls, None);
        let mut no_tools = build_request("openai/gpt-oss-20b", &sample_request());
        apply_groq_single_tool_policy(
            "https://api.groq.com/openai/v1",
            "openai/gpt-oss-20b",
            &mut no_tools,
        );
        assert_eq!(no_tools.parallel_tool_calls, None);
        let mut other_model = build_request("llama-3.3-70b-versatile", &request);
        apply_groq_single_tool_policy(
            "https://api.groq.com/openai/v1",
            "llama-3.3-70b-versatile",
            &mut other_model,
        );
        assert_eq!(other_model.parallel_tool_calls, None);
    }

    #[test]
    fn groq_400_tool_generation_is_classified_without_exposing_response_text() {
        let failed = r#"{"error":{"type":"invalid_request_error","code":"tool_use_failed","message":"private secret","failed_generation":{"attempted_arguments":"sensitive text"}}}"#;
        assert_eq!(
            classify_groq_http_error(failed),
            "provider_tool_generation_failed"
        );
        let malformed =
            r#"{"error":{"type":"invalid_request_error","message":"tool schema invalid"}}"#;
        assert_eq!(
            classify_groq_http_error(malformed),
            "provider_invalid_request"
        );
        assert_eq!(
            classify_groq_http_error(r#"{"error":{"code":"model_not_found"}}"#),
            "provider_model_not_found"
        );
        assert_eq!(
            classify_groq_http_error("not json"),
            "provider_error_unclassified"
        );
    }

    #[test]
    fn groq_retry_constrains_tool_generation_without_modifying_schema() {
        let mut request = sample_request();
        request.tools.push(crate::types::ToolSpec {
            name: "calculator".to_owned(),
            description: "calculate".to_owned(),
            input_schema: serde_json::json!({"type":"object","properties":{"expression":{"type":"string"}},"required":["expression"]}),
        });
        let mut body = build_request("openai/gpt-oss-20b", &request);
        let original = serde_json::to_value(&body.tools).expect("tool schema serializes");
        let original_message_count = body.messages.len();
        apply_groq_tool_generation_retry(&mut body);
        assert_eq!(body.temperature, Some(0.2));
        assert_eq!(body.messages.len(), original_message_count + 1);
        assert_eq!(body.messages[0].role, "system");
        assert!(body.messages[0].content.contains("valid JSON object"));
        assert_eq!(serde_json::to_value(&body.tools).unwrap(), original);
        assert_eq!(body.messages[1].role, "user");
    }

    #[test]
    fn groq_temperature_is_omitted_until_bounded_tool_retry() {
        let mut request = sample_request();
        request.tools.push(crate::types::ToolSpec {
            name: "translate_text".to_owned(),
            description: "translate".to_owned(),
            input_schema: serde_json::json!({
                "type":"object",
                "properties":{"text":{"type":"string"}},
                "required":["text"]
            }),
        });
        let mut body = build_request("openai/gpt-oss-20b", &request);
        apply_groq_single_tool_policy(
            "https://api.groq.com/openai/v1",
            "openai/gpt-oss-20b",
            &mut body,
        );
        let json = serde_json::to_value(&body).expect("serializable");
        assert!(json.get("temperature").is_none());
        assert_eq!(json["parallel_tool_calls"], false);
        body.temperature = Some(0.2);
        let retry = serde_json::to_value(&body).expect("serializable");
        assert_eq!(retry["temperature"], 0.2);
        assert_eq!(retry["tools"][0]["function"]["name"], "translate_text");
    }

    #[test]
    fn tool_call_arguments_are_parsed_from_a_json_encoded_string_not_used_raw() {
        let parsed = ChatResponse {
            choices: vec![ChatChoice {
                finish_reason: Some("tool_calls".to_owned()),
                message: ChatResponseMessage {
                    content: None,
                    tool_calls: vec![ChatResponseToolCall {
                        function: ChatResponseFunctionCall {
                            name: "get_current_weather".to_owned(),
                            arguments: r#"{ "location": "Boston, MA" }"#.to_owned(),
                        },
                    }],
                },
            }],
            usage: Some(ChatUsage {
                prompt_tokens: 50,
                completion_tokens: 12,
            }),
        };
        let response = to_router_response(
            &sample_request(),
            "openrouter-cloud",
            "openai/gpt-4o",
            parsed,
        )
        .expect("maps cleanly");
        assert_eq!(response.stop_reason, StopReason::ToolCall);
        assert_eq!(response.tool_calls.len(), 1);
        assert_eq!(
            response.tool_calls[0].input,
            serde_json::json!({ "location": "Boston, MA" }),
            "the string-encoded arguments must be parsed into a real JSON value, not left as a string"
        );
    }

    #[test]
    fn malformed_tool_arguments_fall_back_to_a_string_value_instead_of_failing_the_whole_response()
    {
        let parsed = ChatResponse {
            choices: vec![ChatChoice {
                finish_reason: Some("tool_calls".to_owned()),
                message: ChatResponseMessage {
                    content: None,
                    tool_calls: vec![ChatResponseToolCall {
                        function: ChatResponseFunctionCall {
                            name: "broken_tool".to_owned(),
                            arguments: "not valid json".to_owned(),
                        },
                    }],
                },
            }],
            usage: None,
        };
        let response = to_router_response(
            &sample_request(),
            "openrouter-cloud",
            "openai/gpt-4o",
            parsed,
        )
        .expect("maps cleanly even with malformed arguments");
        assert_eq!(
            response.tool_calls[0].input,
            serde_json::json!("not valid json")
        );
    }

    #[test]
    fn content_filter_and_error_finish_reasons_map_to_refused() {
        assert_eq!(
            map_finish_reason(Some("content_filter"), false),
            StopReason::Refused
        );
        assert_eq!(map_finish_reason(Some("error"), false), StopReason::Refused);
        assert_eq!(map_finish_reason(Some("stop"), false), StopReason::End);
        assert_eq!(
            map_finish_reason(Some("length"), false),
            StopReason::MaxTokens
        );
        assert_eq!(
            map_finish_reason(Some("stop"), true),
            StopReason::ToolCall,
            "a tool call present always wins over the reported finish_reason"
        );
    }

    #[test]
    fn provider_http_failures_preserve_rate_and_credential_remediation() {
        assert_eq!(
            map_error(&ureq::Error::StatusCode(429)),
            ProviderError::RateLimited
        );
        assert_eq!(
            map_error(&ureq::Error::StatusCode(401)),
            ProviderError::AuthFailed
        );
        assert_eq!(
            map_error(&ureq::Error::StatusCode(403)),
            ProviderError::AuthFailed
        );
        assert_eq!(
            map_error(&ureq::Error::StatusCode(400)),
            ProviderError::InvalidRequest
        );
        assert_eq!(
            map_error(&ureq::Error::StatusCode(503)),
            ProviderError::ElevatedErrorRate
        );
    }

    #[test]
    fn missing_credential_is_rejected_before_any_network_call() {
        let adapter =
            OpenRouterAdapter::new("openrouter-cloud", "openai/gpt-4o", Duration::from_secs(5));
        let err = adapter
            .invoke(&sample_request(), None)
            .expect_err("OpenRouter requires a credential, unlike the local Ollama adapter");
        assert_eq!(err, ProviderError::Unreachable);
    }
}
