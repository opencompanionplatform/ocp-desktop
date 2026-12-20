use ocp_llm_router::{
    adapter::{reply_with_tool_calls, ProviderAdapter, ProviderError},
    types::{
        CallerContext, Capability, ContentPart, CostClass, EstimatedCost, LatencyClass, Limits,
        Locality, Message, ModelInfo, ProviderCapabilities, Role, RoutePolicy, RouterRequest,
        RouterResponse, StopReason, ToolCallOut, Usage,
    },
};
use ocp_skill_broker::AuditAction;
use ocp_skill_capability::{CapabilityRequest, ExecutionBackend, RiskClass};
use ocp_skill_runtime::{run_provider_turn, ProcessSkillExecutor, SkillRuntime, TurnOutcome};
use std::{path::PathBuf, sync::Mutex};
use uuid::Uuid;

struct Phase7Provider {
    calls: Mutex<Vec<RouterRequest>>,
    caps: ProviderCapabilities,
    tool_name: String,
}

impl Phase7Provider {
    fn new(tool_name: String) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            caps: ProviderCapabilities {
                provider_id: "phase7-e2e-scripted".into(),
                locality: Locality::Local,
                capabilities: vec![Capability::Chat],
                streaming: false,
                context_window: 8_192,
                latency_class: LatencyClass::Interactive,
                cost_class: CostClass::Free,
                models: vec![ModelInfo {
                    model_id: "phase7-e2e-model".into(),
                    capabilities: vec![Capability::Chat],
                    streaming: false,
                }],
            },
            tool_name,
        }
    }

    fn captured(&self) -> Vec<RouterRequest> {
        self.calls.lock().expect("provider calls").clone()
    }
}

impl ProviderAdapter for Phase7Provider {
    fn capabilities(&self) -> &ProviderCapabilities {
        &self.caps
    }

    fn invoke(
        &self,
        request: &RouterRequest,
        _credential: Option<&str>,
    ) -> Result<RouterResponse, ProviderError> {
        let mut calls = self.calls.lock().expect("provider calls");
        let index = calls.len();
        calls.push(request.clone());
        drop(calls);

        if index == 0 {
            return Ok(reply_with_tool_calls(
                request,
                &self.caps.provider_id,
                vec![ToolCallOut {
                    name: self.tool_name.clone(),
                    input: if self.tool_name == "translate_text" {
                        serde_json::json!({
                            "text": "กรุณาตรวจสอบ Safety Checklist ก่อนเริ่มงาน",
                            "targetLanguage": "en"
                        })
                    } else {
                        serde_json::json!({"message":"phase7-e2e"})
                    },
                }],
            ));
        }

        let tool_text = request
            .messages
            .iter()
            .flat_map(|message| &message.content)
            .filter_map(|part| match part {
                ContentPart::Text { value } => Some(value.as_str()),
                ContentPart::Image { .. } | ContentPart::Audio { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            tool_text.contains("ocp.untrusted-tool-result/1"),
            "tool continuation must contain the untrusted result envelope"
        );
        assert!(
            tool_text.contains("\"untrusted\":true"),
            "tool continuation must preserve the untrusted marker"
        );
        assert!(
            tool_text.contains("\"binding\":\"prompt\""),
            "reviewed prompt binding result missing"
        );
        if self.tool_name == "translate_text" {
            assert!(
                tool_text.contains("Safety Checklist")
                    && tool_text.contains("targetLanguage")
                    && tool_text.contains("Translate between Thai and English"),
                "reviewed translator instructions or input missing in provider continuation"
            );
        } else {
            assert!(
                tool_text.contains("phase7-e2e"),
                "deterministic Phase 7 tool payload missing"
            );
        }

        Ok(RouterResponse {
            request_id: request.request_id,
            provider_id: self.caps.provider_id.clone(),
            model_id: "phase7-e2e-model".into(),
            content: vec![ContentPart::Text {
                value: if self.tool_name == "translate_text" {
                    "Please check the Safety Checklist before starting work.".into()
                } else {
                    "Phase 7 E2E Skill invocation completed.".into()
                },
            }],
            tool_calls: vec![],
            stop_reason: StopReason::End,
            usage: Usage {
                input_tokens: 1,
                output_tokens: 1,
                cost_class: CostClass::Free,
                estimated_cost: EstimatedCost {
                    amount: 0.0,
                    currency: "USD".into(),
                },
            },
            fallback_depth: 0,
        })
    }
}

fn request() -> RouterRequest {
    RouterRequest {
        request_id: Uuid::now_v7(),
        correlation_id: Uuid::now_v7(),
        capability: Capability::Chat,
        messages: vec![Message {
            role: Role::User,
            content: vec![ContentPart::Text {
                value: "Use the reviewed Phase 7 Skill with message phase7-e2e.".into(),
            }],
        }],
        memory_excerpts: vec![],
        tools: vec![],
        caller_context: CallerContext {
            context_id: "runtime-v3-chat".into(),
            granted_capabilities: vec![],
        },
        policy: RoutePolicy {
            max_cost_class: CostClass::Free,
            allow_cloud: false,
        },
        streaming: false,
        foreground: true,
        limits: Limits {
            max_output_tokens: 256,
        },
    }
}

fn arg(name: &str) -> Result<String, String> {
    let mut args = std::env::args().skip(1);
    while let Some(item) = args.next() {
        if item == name {
            return args
                .next()
                .ok_or_else(|| format!("{name} requires a value"));
        }
    }
    Err(format!("missing required argument {name}"))
}

fn main() -> Result<(), String> {
    let skill_root = PathBuf::from(arg("--skill-root")?);
    let expected_skill_id = arg("--skill-id")?;

    let executor = ProcessSkillExecutor::new(PathBuf::from("__unused_prompt_worker__"));
    let (mut runtime, rejected) = SkillRuntime::discover([&skill_root], Box::new(executor))
        .map_err(|error| format!("Skill discovery failed: {error:?}"))?;
    if !rejected.is_empty() {
        return Err(format!("Skill discovery rejected entries: {rejected:?}"));
    }

    let tools = runtime.tool_specs();
    if tools.len() != 1 {
        return Err(format!(
            "expected exactly one reviewed tool, got {}",
            tools.len()
        ));
    }
    let tool_name = tools[0].name.clone();
    let info = runtime.tool_info();
    if info.len() != 1 || info[0].skill_id != expected_skill_id {
        return Err(format!(
            "installed Skill identity mismatch: expected {expected_skill_id}, got {:?}",
            info.iter()
                .map(|item| item.skill_id.as_str())
                .collect::<Vec<_>>()
        ));
    }

    let provider = Phase7Provider::new(tool_name.clone());
    let outcome = run_provider_turn(&mut runtime, &provider, &request(), None)
        .map_err(|error| format!("Character Skill turn failed: {error:?}"))?;
    let TurnOutcome::Completed {
        response,
        used_tool,
    } = outcome
    else {
        return Err("Low-risk prompt execution unexpectedly required consent".into());
    };

    assert_eq!(
        used_tool.as_deref(),
        Some(tool_name.as_str()),
        "tool provenance must be issued only after an authorized invocation"
    );
    let response_text = response
        .content
        .iter()
        .filter_map(|part| match part {
            ContentPart::Text { value } => Some(value.as_str()),
            ContentPart::Image { .. } | ContentPart::Audio { .. } => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let expected = if tool_name == "translate_text" {
        "Please check the Safety Checklist before starting work."
    } else {
        "Phase 7 E2E Skill invocation completed."
    };
    if response_text != expected {
        return Err(format!("unexpected Character response: {response_text}"));
    }

    let audit = runtime.broker().audit_events();
    let permit_issued = audit.iter().any(|event| {
        event.action == AuditAction::PermitIssued
            && event.risk == Some(RiskClass::Low)
            && event.request
                == Some(CapabilityRequest::Execute {
                    backend: ExecutionBackend::PromptOnly,
                })
    });
    let permit_consumed = audit
        .iter()
        .any(|event| event.action == AuditAction::PermitConsumed);
    if !permit_issued || !permit_consumed {
        return Err("Capability Broker one-shot permit evidence is incomplete".into());
    }

    let calls = provider.captured();
    if calls.len() != 2
        || calls[0].tools.len() != 1
        || calls[0].caller_context.granted_capabilities != vec![tool_name.clone()]
        || !calls[1].tools.is_empty()
        || !calls[1].caller_context.granted_capabilities.is_empty()
    {
        return Err("provider tool scoping/continuation contract failed".into());
    }

    println!(
        "{}",
        serde_json::json!({
            "schema":"ocp.phase7-character-skill-invocation/1",
            "ok":true,
            "skillId":expected_skill_id,
            "toolName":tool_name,
            "activationCount":runtime.activation_count(),
            "backendStarted":runtime.backend_started(&info[0].skill_id),
            "consent":"not-required-low-risk",
            "permitIssued":permit_issued,
            "permitConsumed":permit_consumed,
            "untrustedResultObserved":true,
            "providerCalls":calls.len(),
            "response":response_text,
        })
    );
    Ok(())
}
