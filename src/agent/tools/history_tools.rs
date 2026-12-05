use rig_core::completion::ToolAnnotations;
use rig_core::tool::{Tool, ToolContext, ToolExecutionError};
use schemars::JsonSchema;
use serde::Deserialize;

use super::schema_for_args;
use crate::db::DbStore;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SearchHistoryArgs {
    /// Keywords or phrase to search across all saved conversations (channels, threads, and DMs).
    pub query: String,
    /// Optional Discord channel ID string to restrict search to one channel.
    pub channel_id: Option<String>,
    /// Maximum number of matching messages to return (1-30, default: 10).
    pub limit: Option<usize>,
}

#[derive(Clone)]
pub struct SearchHistoryTool {
    db: DbStore,
}

impl SearchHistoryTool {
    pub fn new(db: DbStore) -> Self {
        Self { db }
    }
}

impl Tool for SearchHistoryTool {
    const NAME: &'static str = "search_history";
    type Args = SearchHistoryArgs;
    type Output = String;
    type Error = ToolExecutionError;

    fn description(&self) -> String {
        "Full-text search across ALL past conversations in SQLite (channels, threads, DMs, and earlier sessions beyond the current context window).".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        schema_for_args::<Self::Args>()
    }

    fn annotations(&self) -> ToolAnnotations {
        ToolAnnotations {
            read_only_hint: Some(true),
            destructive_hint: Some(false),
            idempotent_hint: Some(true),
            open_world_hint: Some(false),
            ..Default::default()
        }
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        let query = args.query.trim();
        if query.is_empty() {
            return Err(ToolExecutionError::invalid_args("Query cannot be empty"));
        }
        let channel_filter = match args
            .channel_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(s) => Some(s.parse::<u64>().map_err(|e| {
                ToolExecutionError::invalid_args(format!("Invalid channel_id '{}': {}", s, e))
            })?),
            None => None,
        };
        let limit = args.limit.unwrap_or(10).clamp(1, 30);

        let hits = self
            .db
            .search_messages_fts(query, channel_filter, limit)
            .await
            .map_err(|e| ToolExecutionError::other(format!("History search failed: {}", e)))?;

        if hits.is_empty() {
            return Ok(format!("No past messages matched '{}'.", query));
        }

        let lines: Vec<String> = hits
            .into_iter()
            .map(|m| {
                let author = m.author_name.as_deref().unwrap_or(m.role.as_str());
                let snippet: String = m.content.chars().take(400).collect();
                format!(
                    "- [channel:{} | session:{} | ts:{}] **{}** ({}): {}",
                    m.channel_id, m.chat_id, m.created_at, author, m.role, snippet
                )
            })
            .collect();

        Ok(format!(
            "Found {} matching message(s):\n{}",
            lines.len(),
            lines.join("\n")
        ))
    }
}
