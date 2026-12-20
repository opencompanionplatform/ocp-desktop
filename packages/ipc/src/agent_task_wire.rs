//! Feature-gated Agent Task protocol carried ONLY on the OS-verified
//! SEC-040 + Cloud-verified private Agent pipe.
//!
//! Wire format is a control byte ('T') followed by a bounded u32-BE JSON
//! request; reply is 'S' plus bounded JSON. 'R' still revokes before 'A'.
//! A Task request NEVER carries a claimed profile, account, SID or epoch.
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub const TASK_REQUEST_LIMIT: usize = 36 * 1024;
pub const TASK_RESPONSE_LIMIT: usize = 96 * 1024;
const FIELD_LIMIT: usize = 8192;
const KEY_LIMIT: usize = 128;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum AgentTaskRequest {
    /// S7: read-only specialist operation on a verified, owner-bound Task.
    /// This request never carries grants, principals, model URLs or tool names.
    #[cfg(feature = "agent-delegation-experimental")]
    DelegateInspect {
        #[serde(rename = "taskId")]
        task_id: Uuid,
        #[serde(rename = "childId")]
        child_id: Uuid,
        #[serde(rename = "idempotencyKey")]
        idempotency_key: String,
    },
    #[cfg(feature = "agent-delegation-experimental")]
    DelegateSummarize {
        #[serde(rename = "taskId")]
        task_id: Uuid,
        #[serde(rename = "childId")]
        child_id: Uuid,
        text: String,
        #[serde(rename = "idempotencyKey")]
        idempotency_key: String,
    },
    #[cfg(feature = "agent-delegation-experimental")]
    GetDelegation {
        #[serde(rename = "taskId")]
        task_id: Uuid,
        #[serde(rename = "childId")]
        child_id: Uuid,
    },
    #[cfg(feature = "agent-delegation-experimental")]
    CancelDelegation {
        #[serde(rename = "taskId")]
        task_id: Uuid,
        #[serde(rename = "childId")]
        child_id: Uuid,
    },
    Create {
        goal: String,
        #[serde(rename = "idempotencyKey")]
        idempotency_key: String,
    },
    Command {
        #[serde(rename = "taskId")]
        task_id: Uuid,
        command: AgentTaskCommand,
        #[serde(rename = "expectedRevision")]
        expected_revision: u64,
        #[serde(rename = "idempotencyKey")]
        idempotency_key: String,
    },
    GetState {
        #[serde(rename = "taskId")]
        task_id: Uuid,
    },
    GetHistory {
        #[serde(rename = "taskId")]
        task_id: Uuid,
    },
    GetResult {
        #[serde(rename = "taskId")]
        task_id: Uuid,
    },
    /// Untrusted request for an inert ActionProposal only. The Kernel looks
    /// up task ownership independently and classifies risk from its policy.
    /// This pipe has NO approve/deny/execute verbs.
    ProposeAction {
        #[serde(rename = "taskId")]
        task_id: Uuid,
        capability: String,
        action: String,
        resource: String,
        parameters: Value,
        reason: String,
        #[serde(rename = "idempotencyKey")]
        idempotency_key: String,
        #[serde(rename = "expiresAt")]
        expires_at: String,
    },
    /// Read-only, owner-bound review status. A UI Review decision MUST arrive
    /// on a distinct user-consent authenticated host channel, not this pipe.
    GetActionReview {
        #[serde(rename = "proposalId")]
        proposal_id: Uuid,
    },
    PrepareMeetingNotes {
        notes: String,
        #[serde(rename = "idempotencyKey")]
        idempotency_key: String,
    },
    /// Local-only Agent model quote, opt-in per user command. No arbitrary
    /// model name, endpoint or Cloud permission may appear on this wire.
    PrepareLocalModelMeetingNotes {
        notes: String,
        #[serde(rename = "idempotencyKey")]
        idempotency_key: String,
    },
    // Final untagged variant preserves the approved flat Scheduler request
    // shape, not a nested wrapper or a new framing byte. Legacy variants stay
    // strict; Scheduler also rejects every unknown type/field independently.
    #[cfg(feature = "agent-scheduler-experimental")]
    #[serde(untagged)]
    Scheduler(crate::agent_scheduler_wire::SchedulerRequest),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum AgentTaskCommand {
    Run,
    Pause,
    Resume,
    Cancel,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentTaskReply {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}
impl AgentTaskReply {
    pub fn ok(payload: Value) -> Self {
        Self {
            ok: true,
            payload: Some(payload),
            error_code: None,
        }
    }
    pub fn denied() -> Self {
        Self {
            ok: false,
            payload: None,
            error_code: Some("agent-task-denied".into()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskFrameError {
    Rejected,
}
pub fn parse_task(bytes: &[u8]) -> Result<AgentTaskRequest, TaskFrameError> {
    if bytes.is_empty() || bytes.len() > TASK_REQUEST_LIMIT {
        return Err(TaskFrameError::Rejected);
    }
    let request: AgentTaskRequest =
        serde_json::from_slice(bytes).map_err(|_| TaskFrameError::Rejected)?;
    let valid = match &request {
        #[cfg(feature = "agent-delegation-experimental")]
        AgentTaskRequest::DelegateInspect {
            task_id,
            child_id,
            idempotency_key,
        } => {
            !task_id.is_nil()
                && !child_id.is_nil()
                && task_id != child_id
                && good_field(idempotency_key, KEY_LIMIT)
        }
        #[cfg(feature = "agent-delegation-experimental")]
        AgentTaskRequest::DelegateSummarize {
            task_id,
            child_id,
            text,
            idempotency_key,
        } => {
            !task_id.is_nil()
                && !child_id.is_nil()
                && task_id != child_id
                && good_field(text, 32 * 1024)
                && good_field(idempotency_key, KEY_LIMIT)
        }
        #[cfg(feature = "agent-delegation-experimental")]
        AgentTaskRequest::GetDelegation { task_id, child_id }
        | AgentTaskRequest::CancelDelegation { task_id, child_id } => {
            !task_id.is_nil() && !child_id.is_nil() && task_id != child_id
        }
        #[cfg(feature = "agent-scheduler-experimental")]
        AgentTaskRequest::Scheduler(request) => request.validate().is_ok(),
        AgentTaskRequest::Create {
            goal,
            idempotency_key,
        } => good_field(goal, FIELD_LIMIT) && good_field(idempotency_key, KEY_LIMIT),
        AgentTaskRequest::Command {
            task_id,
            idempotency_key,
            ..
        } => !task_id.is_nil() && good_field(idempotency_key, KEY_LIMIT),
        AgentTaskRequest::GetState { task_id }
        | AgentTaskRequest::GetHistory { task_id }
        | AgentTaskRequest::GetResult { task_id } => !task_id.is_nil(),
        AgentTaskRequest::GetActionReview { proposal_id } => !proposal_id.is_nil(),
        AgentTaskRequest::ProposeAction {
            task_id,
            capability,
            action,
            resource,
            parameters,
            reason,
            idempotency_key,
            expires_at,
        } => {
            !task_id.is_nil()
                && good_field(capability, 64)
                && good_field(action, 64)
                && good_field(resource, 512)
                && good_field(reason, 1024)
                && good_field(idempotency_key, KEY_LIMIT)
                && good_field(expires_at, 48)
                && parameters.is_object()
                && serde_json::to_vec(parameters).is_ok_and(|bytes| bytes.len() <= 8192)
        }
        AgentTaskRequest::PrepareMeetingNotes {
            notes,
            idempotency_key,
        }
        | AgentTaskRequest::PrepareLocalModelMeetingNotes {
            notes,
            idempotency_key,
        } => good_field(notes, 32 * 1024) && good_field(idempotency_key, KEY_LIMIT),
    };
    if !valid {
        return Err(TaskFrameError::Rejected);
    }
    Ok(request)
}
fn good_field(value: &str, cap: usize) -> bool {
    !value.trim().is_empty() && value.len() <= cap && !value.chars().any(|ch| ch == '\0')
}
pub fn encode_task_reply(response: &AgentTaskReply) -> Result<Vec<u8>, TaskFrameError> {
    if response.ok == response.error_code.is_some() {
        return Err(TaskFrameError::Rejected);
    }
    let bytes = serde_json::to_vec(response).map_err(|_| TaskFrameError::Rejected)?;
    if bytes.is_empty() || bytes.len() > TASK_RESPONSE_LIMIT {
        return Err(TaskFrameError::Rejected);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(feature = "agent-scheduler-experimental"))]
    #[test]
    fn scheduler_types_remain_denied_without_explicit_scheduler_feature() {
        assert!(parse_task(
            br#"{"schema":"ocp.agent-scheduler-command/1","type":"scheduler-enable"}"#
        )
        .is_err());
    }
    #[test]
    fn rejects_claimed_owner_sid_epoch_token_and_unrecognized_operations() {
        for raw in [
            r#"{"type":"create","goal":"test","idempotencyKey":"k","ownerProfileId":"forged"}"#,
            r#"{"type":"prepare-meeting-notes","notes":"Summary: test","idempotencyKey":"k","accessToken":"secret"}"#,
            r#"{"type":"get-state","taskId":"00000000-0000-0000-0000-000000000000"}"#,
            r#"{"type":"delete","taskId":"a2c52e8e-b20f-4d23-9226-0b53e12a8dd5"}"#,
            r#"{"type":"approve-action","proposalId":"a2c52e8e-b20f-4d23-9226-0b53e12a8dd5","choice":"allow-once"}"#,
            r#"{"type":"execute-action","proposalId":"a2c52e8e-b20f-4d23-9226-0b53e12a8dd5"}"#,
            r#"{"type":"propose-action","taskId":"a2c52e8e-b20f-4d23-9226-0b53e12a8dd5","action":"email.send","capability":"email.send","resource":"mailbox:qa","parameters":{},"reason":"a","idempotencyKey":"a","expiresAt":"2027-01-01T00:00:00Z","approved":true}"#,
            r#"{"type":"create","goal":"test","idempotencyKey":""}"#,
            r#"{"type":"prepare-local-model-meeting-notes","notes":"Summary: A","idempotencyKey":"k","model":"cloud"}"#,
            r#"{"type":"prepare-local-model-meeting-notes","notes":"Summary: A","idempotencyKey":"k","allowCloud":true}"#,
            r#"{"type":"command","taskId":"a2c52e8e-b20f-4d23-9226-0b53e12a8dd5","command":"delete","expectedRevision":0,"idempotencyKey":"x"}"#,
        ] {
            assert!(
                parse_task(raw.as_bytes()).is_err(),
                "accepted forged wire: {raw}"
            );
        }
    }
    #[cfg(feature = "agent-delegation-experimental")]
    #[test]
    fn delegated_inspection_wire_is_strict_and_scoped() {
        let parent = "a2c52e8e-b20f-4d23-9226-0b53e12a8dd5";
        let child = "b3c52e8e-b20f-4d23-9226-0b53e12a8dd5";
        let good = format!(
            r#"{{"type":"delegate-inspect","taskId":"{parent}","childId":"{child}","idempotencyKey":"req-1"}}"#
        );
        assert!(matches!(
            parse_task(good.as_bytes()),
            Ok(AgentTaskRequest::DelegateInspect { .. })
        ));
        let summary = format!(
            r#"{{"type":"delegate-summarize","taskId":"{parent}","childId":"{child}","text":"local note","idempotencyKey":"req-2"}}"#
        );
        assert!(matches!(
            parse_task(summary.as_bytes()),
            Ok(AgentTaskRequest::DelegateSummarize { .. })
        ));
        assert!(parse_task(summary.replace("local note", "").as_bytes()).is_err());
        assert!(parse_task(summary.replace(child, parent).as_bytes()).is_err());
        assert!(parse_task(summary.replace("}", r#","model":"cloud"}"#).as_bytes()).is_err());
        for kind in ["get-delegation", "cancel-delegation"] {
            let request = format!(r#"{{"type":"{kind}","taskId":"{parent}","childId":"{child}"}}"#);
            assert!(parse_task(request.as_bytes()).is_ok(), "rejected {kind}");
            assert!(parse_task(request.replace(child, parent).as_bytes()).is_err());
            assert!(parse_task(request.replace("}", r#","sid":"forged"}"#).as_bytes()).is_err());
        }
        for bad in [
            good.replace(child, parent),
            good.replace("req-1", ""),
            good.replace("}", r#","owner":"forged"}"#),
            good.replace("delegate-inspect", "delegate-execute"),
        ] {
            assert!(
                parse_task(bad.as_bytes()).is_err(),
                "accepted invalid delegation wire: {bad}"
            );
        }
    }

    #[test]
    fn accepts_bounded_explicit_work_without_identity_claims() {
        let b = serde_json::to_vec(&AgentTaskRequest::PrepareMeetingNotes {
            notes: "Summary: inspected".into(),
            idempotency_key: "a".into(),
        })
        .unwrap();
        assert!(matches!(
            parse_task(&b),
            Ok(AgentTaskRequest::PrepareMeetingNotes { .. })
        ));
        assert!(parse_task(&vec![b'X'; TASK_REQUEST_LIMIT + 1]).is_err());
        let encoded = encode_task_reply(&AgentTaskReply::denied()).unwrap();
        assert!(!String::from_utf8(encoded).unwrap().contains("profile"));
    }
}
