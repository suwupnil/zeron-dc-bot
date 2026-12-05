use crate::db::{current_timestamp_u64, DbStore};
use crate::error::BotResult;
use rusqlite::{params, Row};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MessageRecord {
    pub id: i64,
    pub channel_id: u64,
    pub chat_id: String,
    pub role: String,
    pub author_name: Option<String>,
    pub content: String,
    pub reasoning: Option<String>,
    pub tool_calls_json: Option<String>,
    pub attachments_json: Option<String>,
    pub discord_message_id: Option<u64>,
    pub created_at: u64,
}

#[derive(Debug, Clone)]
pub struct NewMessage<'a> {
    pub channel_id: u64,
    pub chat_id: &'a str,
    pub role: &'a str,
    pub author_name: Option<&'a str>,
    pub content: &'a str,
    pub reasoning: Option<&'a str>,
    pub tool_calls_json: Option<&'a str>,
    pub attachments_json: Option<&'a str>,
    pub discord_message_id: Option<u64>,
    pub created_at: Option<u64>,
}

fn row_to_message(row: &Row<'_>) -> rusqlite::Result<MessageRecord> {
    let channel_id: i64 = row.get("channel_id")?;
    let discord_message_id: Option<i64> = row.get("discord_message_id")?;
    let created_at: i64 = row.get("created_at")?;
    Ok(MessageRecord {
        id: row.get("id")?,
        channel_id: channel_id as u64,
        chat_id: row.get("chat_id")?,
        role: row.get("role")?,
        author_name: row.get("author_name")?,
        content: row.get("content")?,
        reasoning: row.get("reasoning")?,
        tool_calls_json: row.get("tool_calls_json")?,
        attachments_json: row.get("attachments_json")?,
        discord_message_id: discord_message_id.map(|v| v as u64),
        created_at: created_at as u64,
    })
}

impl DbStore {
    pub async fn append_message(&self, msg: NewMessage<'_>) -> BotResult<i64> {
        let channel_id = msg.channel_id as i64;
        let chat_id = msg.chat_id.to_string();
        let role = msg.role.to_string();
        let author_name = msg.author_name.map(ToOwned::to_owned);
        let content = msg.content.to_string();
        let reasoning = msg.reasoning.map(ToOwned::to_owned);
        let tool_calls_json = msg.tool_calls_json.map(ToOwned::to_owned);
        let attachments_json = msg.attachments_json.map(ToOwned::to_owned);
        let discord_message_id = msg.discord_message_id.map(|v| v as i64);
        let created_at = msg.created_at.unwrap_or_else(current_timestamp_u64) as i64;

        self.with_conn(move |conn| {
            conn.execute(
                "
                INSERT INTO messages (
                    channel_id, chat_id, role, author_name, content, reasoning,
                    tool_calls_json, attachments_json, discord_message_id, created_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                ",
                params![
                    channel_id,
                    chat_id,
                    role,
                    author_name,
                    content,
                    reasoning,
                    tool_calls_json,
                    attachments_json,
                    discord_message_id,
                    created_at,
                ],
            )?;
            Ok(conn.last_insert_rowid())
        })
        .await
    }

    pub async fn get_channel_history(
        &self,
        channel_id: u64,
        limit: u32,
        offset: u32,
    ) -> BotResult<Vec<MessageRecord>> {
        self.with_conn(move |conn| {
            let mut stmt = conn.prepare(
                "
                SELECT id, channel_id, chat_id, role, author_name, content, reasoning,
                       tool_calls_json, attachments_json, discord_message_id, created_at
                FROM messages
                WHERE channel_id = ?1
                ORDER BY created_at DESC, id DESC
                LIMIT ?2 OFFSET ?3
                ",
            )?;
            let rows = stmt.query_map(
                params![channel_id as i64, limit as i64, offset as i64],
                row_to_message,
            )?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            out.reverse();
            Ok(out)
        })
        .await
    }

    pub async fn get_chat_history(
        &self,
        chat_id: &str,
        limit: u32,
    ) -> BotResult<Vec<MessageRecord>> {
        let chat_id = chat_id.to_string();
        self.with_conn(move |conn| {
            let mut stmt = conn.prepare(
                "
                SELECT id, channel_id, chat_id, role, author_name, content, reasoning,
                       tool_calls_json, attachments_json, discord_message_id, created_at
                FROM messages
                WHERE chat_id = ?1
                ORDER BY created_at DESC, id DESC
                LIMIT ?2
                ",
            )?;
            let rows = stmt.query_map(params![chat_id, limit as i64], row_to_message)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            out.reverse();
            Ok(out)
        })
        .await
    }

    pub async fn format_handoff_context(
        &self,
        chat_id: &str,
        channel_id: Option<u64>,
        limit: u32,
    ) -> BotResult<Option<String>> {
        let messages = {
            let by_chat = self.get_chat_history(chat_id, limit).await?;
            if !by_chat.is_empty() {
                by_chat
            } else if let Some(cid) = channel_id {
                self.get_channel_history(cid, limit, 0).await?
            } else {
                Vec::new()
            }
        };

        let mut history_lines = Vec::new();
        for m in messages {
            if m.role == "system" {
                continue;
            }
            let trimmed = m.content.trim();
            if trimmed.is_empty() {
                continue;
            }
            if m.role == "assistant" {
                history_lines.push(format!("Assistant: {}", trimmed));
            } else {
                history_lines.push(format!("User: {}", trimmed));
            }
        }

        if history_lines.is_empty() {
            return Ok(None);
        }

        let formatted_history = history_lines.join("\n\n");
        Ok(Some(format!(
            "[System instruction: This conversation was started with a different AI provider and you are now taking over. \
The earlier messages are below as context; answer requests as the continuation of that conversation. \
Tool calls or actions from earlier ran on the previous provider; continue naturally from where the conversation left off.]\n\n\
--- Prior Conversation History ---\n\
{}\n\
--- End Prior Conversation History ---",
            formatted_history
        )))
    }

    /// Full-text search across all stored messages (all channels, sessions, threads, and DMs)
    /// using the SQLite FTS5 `messages_fts` index.
    pub async fn search_messages_fts(
        &self,
        raw_query: &str,
        channel_id: Option<u64>,
        limit: usize,
    ) -> BotResult<Vec<MessageRecord>> {
        let Some(fts_query) = crate::db::sanitize_fts5_query(raw_query) else {
            return Ok(Vec::new());
        };
        let lim = limit.clamp(1, 50) as i64;
        self.with_conn(move |conn| {
            let mut out = Vec::new();
            if let Some(ch) = channel_id {
                let mut stmt = conn.prepare(
                    "SELECT m.id, m.channel_id, m.chat_id, m.role, m.author_name, m.content,
                            m.reasoning, m.tool_calls_json, m.attachments_json,
                            m.discord_message_id, m.created_at
                     FROM messages_fts f
                     JOIN messages m ON m.id = f.rowid
                     WHERE messages_fts MATCH ?1 AND m.channel_id = ?2
                     ORDER BY rank, m.created_at DESC
                     LIMIT ?3",
                )?;
                let mut rows = stmt.query(params![fts_query, ch as i64, lim])?;
                while let Some(r) = rows.next()? {
                    out.push(row_to_message(r)?);
                }
            } else {
                let mut stmt = conn.prepare(
                    "SELECT m.id, m.channel_id, m.chat_id, m.role, m.author_name, m.content,
                            m.reasoning, m.tool_calls_json, m.attachments_json,
                            m.discord_message_id, m.created_at
                     FROM messages_fts f
                     JOIN messages m ON m.id = f.rowid
                     WHERE messages_fts MATCH ?1
                     ORDER BY rank, m.created_at DESC
                     LIMIT ?2",
                )?;
                let mut rows = stmt.query(params![fts_query, lim])?;
                while let Some(r) = rows.next()? {
                    out.push(row_to_message(r)?);
                }
            }
            Ok(out)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_messages_fts_search_across_sessions() {
        let db = DbStore::open_in_memory().unwrap();
        db.append_message(NewMessage {
            channel_id: 100,
            chat_id: "chat-a",
            role: "user",
            author_name: Some("swapnil"),
            content: "Deploy the quantum portfolio optimizer on port 2345",
            reasoning: None,
            tool_calls_json: None,
            attachments_json: None,
            discord_message_id: None,
            created_at: Some(1000),
        })
        .await
        .unwrap();
        db.append_message(NewMessage {
            channel_id: 200,
            chat_id: "chat-b",
            role: "assistant",
            author_name: Some("jaadu"),
            content: "Finished setting up Cloudflare preview proxy for port 8099",
            reasoning: None,
            tool_calls_json: None,
            attachments_json: None,
            discord_message_id: None,
            created_at: Some(1001),
        })
        .await
        .unwrap();

        let hits = db
            .search_messages_fts("quantum optimizer", None, 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].channel_id, 100);
        assert_eq!(hits[0].chat_id, "chat-a");

        let filtered = db.search_messages_fts("port", Some(200), 10).await.unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].channel_id, 200);
    }
}
