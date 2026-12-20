//! Kernel-only typed protocol for future authenticated chat-history RPC.
//! This parser does not itself authenticate peers or expose a listener.
use serde_json::Value;

#[cfg(all(windows, test))]
#[derive(Debug, PartialEq, Eq)]
pub enum ChatRequest {
    List {
        request_id: String,
        conversation_id: String,
        limit: usize,
    },
    Delete {
        request_id: String,
        conversation_id: String,
    },
    Save {
        request_id: String,
        conversation_id: String,
        message_id: String,
        role: String,
        text: String,
    },
}

#[cfg(all(windows, test))]
fn id(value: &Value, key: &str) -> Option<String> {
    let s = value.get(key)?.as_str()?;
    if s.is_empty() || s.len() > 128 || s.bytes().any(|c| c.is_ascii_control()) {
        return None;
    }
    Some(s.into())
}

/// Return a bounded, non-sensitive refusal for caller-visible RPC failures.
/// Never reflect the request payload, OS credential state, or SQLCipher errors.
pub fn denied_response(request_id: &str) -> Value {
    let safe_id = if !request_id.is_empty()
        && request_id.len() <= 128
        && !request_id.bytes().any(|b| b.is_ascii_control())
    {
        request_id
    } else {
        ""
    };
    serde_json::json!({"schemaVersion":1,"requestId":safe_id,"ok":false,"error":"HISTORY_UNAVAILABLE"})
}

#[cfg(all(windows, test))]
pub fn parse_request(value: &Value) -> Option<ChatRequest> {
    let obj = value.as_object()?;
    // Scope MUST be derived from a verified kernel session. Neither account,
    // owner, credential nor encryption key may appear in the caller payload.
    if obj.contains_key("accountId")
        || obj.contains_key("ownerId")
        || obj.contains_key("key")
        || obj.contains_key("token")
    {
        return None;
    }
    if value.get("schemaVersion")?.as_u64()? != 1 {
        return None;
    }
    let request_id = id(value, "requestId")?;
    let conversation_id = id(value, "conversationId")?;
    match value.get("op")?.as_str()? {
        "list" if obj.len() == 5 => {
            let limit = usize::try_from(value.get("limit")?.as_u64()?).ok()?;
            if !(1..=80).contains(&limit) {
                return None;
            }
            Some(ChatRequest::List {
                request_id,
                conversation_id,
                limit,
            })
        }
        "delete" if obj.len() == 4 => Some(ChatRequest::Delete {
            request_id,
            conversation_id,
        }),
        "save" if obj.len() == 7 => {
            let message_id = id(value, "messageId")?;
            let role = value.get("role")?.as_str()?;
            if !matches!(role, "user" | "assistant") {
                return None;
            }
            let text = value.get("text")?.as_str()?;
            if text.is_empty() || text.len() > 131072 {
                return None;
            }
            Some(ChatRequest::Save {
                request_id,
                conversation_id,
                message_id,
                role: role.into(),
                text: text.into(),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod fail_closed_cross_platform_tests {
    use super::denied_response;
    use serde_json::json;

    #[test]
    fn denial_preserves_only_bounded_non_control_request_ids() {
        assert_eq!(
            denied_response("r1"),
            json!({"schemaVersion":1,"requestId":"r1","ok":false,"error":"HISTORY_UNAVAILABLE"})
        );
        assert_eq!(denied_response("r\n2")["requestId"], "");
        assert_eq!(denied_response(&"x".repeat(129))["requestId"], "");
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_identity_spoofing_unknown_properties_and_oversized_inputs() {
        assert_eq!(
            denied_response("r1"),
            json!({"schemaVersion":1,"requestId":"r1","ok":false,"error":"HISTORY_UNAVAILABLE"})
        );
        assert_eq!(denied_response(&"x".repeat(129))["requestId"], "");
        let good = json!({"schemaVersion":1,"op":"list","requestId":"r1","conversationId":"c1","limit":80});
        assert!(matches!(
            parse_request(&good),
            Some(ChatRequest::List { limit: 80, .. })
        ));
        for field in ["accountId", "ownerId", "key", "token", "extra"] {
            let mut invalid = good.clone();
            invalid[field] = json!("another-user");
            assert!(
                parse_request(&invalid).is_none(),
                "unexpectedly accepted {field}"
            );
        }
        let mut invalid = good.clone();
        invalid["limit"] = json!(81);
        assert!(parse_request(&invalid).is_none());
        let mut invalid = good.clone();
        invalid["requestId"] = json!("x".repeat(129));
        assert!(parse_request(&invalid).is_none());
        let save = json!({"schemaVersion":1,"op":"save","requestId":"r1","conversationId":"c1","messageId":"m1","role":"assistant","text":"hello"});
        assert!(matches!(
            parse_request(&save),
            Some(ChatRequest::Save { .. })
        ));
        let delete =
            json!({"schemaVersion":1,"op":"delete","requestId":"r1","conversationId":"c1"});
        assert!(matches!(
            parse_request(&delete),
            Some(ChatRequest::Delete { .. })
        ));
    }
}
