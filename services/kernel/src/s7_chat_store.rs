//! S7 local chat persistence primitive. Keys must come from the trusted
//! Windows user-scoped key manager, never from Renderer or IPC payloads.
//! This module does not expose an IPC endpoint or authorize any caller.
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

pub struct ChatStore {
    db: Connection,
}

impl ChatStore {
    /// Open with an OS-credential-vault protected key, never a Renderer-supplied key.
    /// The Windows credential vault is scoped to the interactive Windows identity.
    pub fn open_for_current_user(path: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let entry = keyring::v1::Entry::new("ocp-s7-chat-database-v1", "local-windows-user")?;
        let stored = match entry.get_password() {
            Ok(value) => value,
            Err(keyring::Error::NoEntry) => {
                // Never rotate a missing key over an existing encrypted DB:
                // that would make history unrecoverable and could mask vault loss.
                if path.exists() {
                    return Err("chat database exists but its Windows vault key is missing".into());
                }
                let fresh = format!(
                    "{}{}",
                    uuid::Uuid::new_v4().simple(),
                    uuid::Uuid::new_v4().simple()
                );
                entry.set_password(&fresh)?;
                fresh
            }
            Err(err) => return Err(Box::new(err)),
        };
        if stored.len() != 64 || !stored.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err("invalid chat vault key format".into());
        }
        let mut key = [0u8; 32];
        for (i, slot) in key.iter_mut().enumerate() {
            *slot = u8::from_str_radix(&stored[i * 2..i * 2 + 2], 16)?;
        }
        Ok(Self::open(path, &key)?)
    }

    pub fn open(path: &Path, key: &[u8; 32]) -> rusqlite::Result<Self> {
        let db = Connection::open(path)?;
        let hex = key.iter().map(|b| format!("{b:02x}")).collect::<String>();
        db.pragma_update(None, "key", format!("x'{hex}'"))?;
        let cipher: String = db.query_row("PRAGMA cipher_version", [], |r| r.get(0))?;
        if cipher.is_empty() {
            return Err(rusqlite::Error::InvalidQuery);
        }
        db.execute_batch(
            "PRAGMA foreign_keys=ON; CREATE TABLE IF NOT EXISTS messages (
            account_id TEXT NOT NULL, conversation_id TEXT NOT NULL,
            message_id TEXT NOT NULL, role TEXT NOT NULL CHECK(role IN ('user','assistant')),
            body TEXT NOT NULL, PRIMARY KEY(account_id, conversation_id, message_id)
        );",
        )?;
        Ok(Self { db })
    }

    pub fn put(
        &self,
        account: &str,
        conversation: &str,
        id: &str,
        role: &str,
        body: &str,
    ) -> rusqlite::Result<()> {
        if account.is_empty()
            || account.len() > 128
            || conversation.is_empty()
            || conversation.len() > 128
            || id.is_empty()
            || id.len() > 128
            || body.is_empty()
            || body.len() > 131072
            || !matches!(role, "user" | "assistant")
        {
            return Err(rusqlite::Error::InvalidQuery);
        }
        self.db.execute("INSERT OR REPLACE INTO messages(account_id, conversation_id, message_id, role, body) VALUES (?1, ?2, ?3, ?4, ?5)", params![account, conversation, id, role, body])?;
        Ok(())
    }

    pub fn list_messages(
        &self,
        account: &str,
        conversation: &str,
        limit: usize,
    ) -> rusqlite::Result<Vec<(String, String, String)>> {
        if account.is_empty()
            || account.len() > 128
            || conversation.is_empty()
            || conversation.len() > 128
            || !(1..=80).contains(&limit)
        {
            return Err(rusqlite::Error::InvalidQuery);
        }
        let mut statement = self.db.prepare("SELECT message_id, role, body FROM messages WHERE account_id=?1 AND conversation_id=?2 ORDER BY rowid DESC LIMIT ?3")?;
        let mut items: Vec<_> = statement
            .query_map(params![account, conversation, limit as i64], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        items.reverse();
        Ok(items)
    }

    pub fn delete_conversation(
        &self,
        account: &str,
        conversation: &str,
    ) -> rusqlite::Result<usize> {
        if account.is_empty()
            || account.len() > 128
            || conversation.is_empty()
            || conversation.len() > 128
        {
            return Err(rusqlite::Error::InvalidQuery);
        }
        self.db.execute(
            "DELETE FROM messages WHERE account_id=?1 AND conversation_id=?2",
            params![account, conversation],
        )
    }

    pub fn get(
        &self,
        account: &str,
        conversation: &str,
        id: &str,
    ) -> rusqlite::Result<Option<(String, String)>> {
        if account.is_empty()
            || account.len() > 128
            || conversation.is_empty()
            || conversation.len() > 128
            || id.is_empty()
            || id.len() > 128
        {
            return Err(rusqlite::Error::InvalidQuery);
        }
        self.db.query_row("SELECT role,body FROM messages WHERE account_id=?1 AND conversation_id=?2 AND message_id=?3", params![account,conversation,id], |row| Ok((row.get(0)?, row.get(1)?))).optional()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encrypted_chat_data_is_account_scoped_and_requires_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.db");
        let key = [42u8; 32];
        let store = ChatStore::open(&path, &key).unwrap();
        store
            .put("alice", "one", "m1", "user", "secret chat message")
            .unwrap();
        assert_eq!(
            store.get("alice", "one", "m1").unwrap().unwrap().1,
            "secret chat message"
        );
        assert!(store.get("bob", "one", "m1").unwrap().is_none());
        assert!(store.get("alice", "two", "m1").unwrap().is_none());
        assert_eq!(store.list_messages("alice", "one", 80).unwrap().len(), 1);
        assert!(store.list_messages("bob", "one", 80).unwrap().is_empty());
        assert!(store.list_messages("alice", "one", 81).is_err());
        assert!(store.put("alice", "one", "", "user", "text").is_err());
        assert!(store.put("alice", "one", "m2", "system", "text").is_err());
        assert!(store.put("alice", "one", "m2", "user", "").is_err());
        assert!(store
            .put(&"a".repeat(129), "one", "m2", "user", "text")
            .is_err());
        assert!(store.delete_conversation("", "one").is_err());
        assert!(store.get("alice", "one", "").is_err());
        store
            .put("alice", "two", "m2", "assistant", "second conversation")
            .unwrap();
        assert_eq!(store.delete_conversation("alice", "one").unwrap(), 1);
        assert!(store.get("alice", "one", "m1").unwrap().is_none());
        assert!(store.get("alice", "two", "m2").unwrap().is_some());
        drop(store);
        let bytes = std::fs::read(&path).unwrap();
        assert!(!bytes
            .windows(b"secret chat message".len())
            .any(|s| s == b"secret chat message"));
        assert!(ChatStore::open(&path, &[24u8; 32]).is_err());
        assert_eq!(
            ChatStore::open(&path, &key)
                .unwrap()
                .get("alice", "two", "m2")
                .unwrap()
                .unwrap()
                .1,
            "second conversation"
        );
    }
}
