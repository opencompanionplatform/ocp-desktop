//! S7 chat persistence authorization boundary.
//! The caller must supply a verified server-side identity, not an account ID
//! read from a Desktop/Renderer JSON payload. Do not route this through the
//! presentation publish channel; a dedicated identity-verified RPC is needed.
use super::s7_chat_rpc_contract::ChatRequest;
use super::s7_chat_store::ChatStore;

#[derive(Debug, PartialEq, Eq)]
pub enum ChatResponse {
    Listed(Vec<(String, String, String)>),
    Saved,
    Deleted(usize),
}

/// Constructed only after the kernel has verified the OS peer and its account.
pub struct VerifiedChatOwner {
    account_id: String,
}

impl VerifiedChatOwner {
    /// This constructor is intentionally not public to external crates or IPC handlers.
    /// The trusted session resolver will be responsible for producing this value.
    pub(super) fn from_verified_account(account_id: &str) -> Option<Self> {
        if account_id.is_empty() || account_id.len() > 128 {
            return None;
        }
        Some(Self {
            account_id: account_id.to_owned(),
        })
    }
}

pub struct AuthorizedChatHistory<'a> {
    store: &'a ChatStore,
    owner: &'a VerifiedChatOwner,
}

impl<'a> AuthorizedChatHistory<'a> {
    pub fn new(store: &'a ChatStore, owner: &'a VerifiedChatOwner) -> Self {
        Self { store, owner }
    }

    /// Invoke only after a trusted session resolver constructs the owner.
    /// The request contract carries no account ID or database key.
    pub fn execute(&self, request: ChatRequest) -> rusqlite::Result<ChatResponse> {
        match request {
            ChatRequest::List {
                conversation_id,
                limit,
                ..
            } => self.list(&conversation_id, limit).map(ChatResponse::Listed),
            ChatRequest::Delete {
                conversation_id, ..
            } => self.delete(&conversation_id).map(ChatResponse::Deleted),
            ChatRequest::Save {
                conversation_id,
                message_id,
                role,
                text,
                ..
            } => {
                self.save(&conversation_id, &message_id, &role, &text)?;
                Ok(ChatResponse::Saved)
            }
        }
    }

    pub fn save(
        &self,
        conversation: &str,
        id: &str,
        role: &str,
        body: &str,
    ) -> rusqlite::Result<()> {
        self.store
            .put(&self.owner.account_id, conversation, id, role, body)
    }

    pub fn list(
        &self,
        conversation: &str,
        limit: usize,
    ) -> rusqlite::Result<Vec<(String, String, String)>> {
        self.store
            .list_messages(&self.owner.account_id, conversation, limit)
    }

    pub fn delete(&self, conversation: &str) -> rusqlite::Result<usize> {
        self.store
            .delete_conversation(&self.owner.account_id, conversation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verified_owner_cannot_read_or_delete_another_accounts_chat() {
        let dir = tempfile::tempdir().unwrap();
        let store = ChatStore::open(&dir.path().join("encrypted.db"), &[4u8; 32]).unwrap();
        assert!(VerifiedChatOwner::from_verified_account("").is_none());
        let alice = VerifiedChatOwner::from_verified_account("alice").unwrap();
        let bob = VerifiedChatOwner::from_verified_account("bob").unwrap();
        let a = AuthorizedChatHistory::new(&store, &alice);
        let b = AuthorizedChatHistory::new(&store, &bob);
        a.save("chat1", "msg1", "user", "alice confidential")
            .unwrap();
        assert!(b.list("chat1", 80).unwrap().is_empty());
        assert_eq!(b.delete("chat1").unwrap(), 0);
        assert_eq!(a.list("chat1", 80).unwrap().len(), 1);
        let req = super::super::s7_chat_rpc_contract::parse_request(&serde_json::json!({"schemaVersion":1,"op":"save","requestId":"r1","conversationId":"chat2","messageId":"m2","role":"user","text":"private"})).unwrap();
        assert_eq!(a.execute(req).unwrap(), ChatResponse::Saved);
        assert!(b.list("chat2", 80).unwrap().is_empty());
        let list = super::super::s7_chat_rpc_contract::parse_request(&serde_json::json!({"schemaVersion":1,"op":"list","requestId":"r2","conversationId":"chat2","limit":80})).unwrap();
        assert_eq!(
            a.execute(list).unwrap(),
            ChatResponse::Listed(vec![("m2".into(), "user".into(), "private".into())])
        );
    }
}
