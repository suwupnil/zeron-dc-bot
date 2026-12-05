pub mod magpie;
pub mod rig_backend;
pub mod router;
pub mod tools;

use crate::error::BotResult;
use crate::state::{SessionData, SessionOrigin};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

pub use magpie::{MagpieAgentConfig, MagpieClient};
pub use rig_backend::RigNativeBackend;
pub use router::BackendRouter;

/// Metadata describing an available agent harness (e.g. `rig`, `codex`, `claude-code`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HarnessInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub connected: bool,
    #[serde(default)]
    pub installed: bool,
    pub signed_in: Option<bool>,
    #[serde(default)]
    pub reasoning_levels: Vec<String>,
    #[serde(default)]
    pub access_modes: Vec<String>,
}

/// Metadata describing a model exposed by a harness.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub label: Option<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub reasoning_levels: Vec<String>,
    #[serde(default)]
    pub context_window: Option<u64>,
}

/// Parameters for creating a new backend session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSpec {
    pub channel_id: u64,
    pub guild_id: Option<u64>,
    pub title: String,
    pub project_dir: String,
    pub harness: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub origin: SessionOrigin,
    pub parent_chat_id: Option<String>,
}

/// Handle returned by a backend when a session is created or forked.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackendSessionHandle {
    pub chat_id: String,
    pub backend: String,
}

/// Incremental streaming event emitted during an agent turn.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum AgentEvent {
    ReasoningDelta(String),
    TextDelta(String),
    ToolCallStarted {
        call_id: String,
        name: String,
        args_preview: String,
    },
    ToolCallFinished {
        call_id: String,
        name: String,
        ok: bool,
        summary: String,
    },
    StatusNote(String),
}

/// Summary of a tool call executed during a turn.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecordedToolCall {
    pub call_id: String,
    pub name: String,
    pub args_preview: String,
    pub ok: bool,
    pub summary: String,
}

/// Final output of a completed agent turn.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentTurnOutput {
    pub reply: String,
    pub reasoning: Option<String>,
    pub tool_calls: Vec<RecordedToolCall>,
}

/// Normalized chat history record returned by `AgentBackend::read_history`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatMessageRecord {
    pub role: String,
    pub author_name: Option<String>,
    pub content: String,
    pub reasoning: Option<String>,
    pub tool_calls: Vec<RecordedToolCall>,
    pub created_at: Option<u64>,
}

/// Context window usage snapshot for `/context`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContextStats {
    pub model_id: String,
    pub context_window: usize,
    pub threshold_tokens: usize,
    pub preamble_tokens: usize,
    pub history_tokens: usize,
    pub total_tokens: usize,
    pub history_messages: usize,
    pub has_summary: bool,
}

/// Summary outcome returned by `/compact`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompactionResult {
    pub messages_compacted: usize,
    pub tokens_before: usize,
    pub tokens_after: usize,
    pub summary_preview: String,
}

/// Unified execution backend interface for native Rig/Magpie and Zeron MCP runtimes.
#[async_trait::async_trait]
pub trait AgentBackend: Send + Sync {
    fn backend_id(&self) -> &str;
    async fn list_harnesses(&self) -> BotResult<Vec<HarnessInfo>>;
    async fn list_models(&self, harness: &str) -> BotResult<Vec<ModelInfo>>;
    async fn create_session(&self, spec: &SessionSpec) -> BotResult<BackendSessionHandle>;
    async fn fork_side_session(
        &self,
        parent: &SessionData,
        title: &str,
    ) -> BotResult<BackendSessionHandle>;
    async fn send_turn(
        &self,
        session: &SessionData,
        prompt: &str,
        event_tx: mpsc::Sender<AgentEvent>,
    ) -> BotResult<AgentTurnOutput>;
    /// Scoped subagent turn (isolated history, read-only tools preferred) used by `/crabs`.
    async fn send_scoped_turn(
        &self,
        session: &SessionData,
        prompt: &str,
        read_only_only: bool,
        event_tx: mpsc::Sender<AgentEvent>,
    ) -> BotResult<AgentTurnOutput> {
        let _ = read_only_only;
        self.send_turn(session, prompt, event_tx).await
    }
    async fn compact_session(
        &self,
        _session: &SessionData,
        _focus: Option<&str>,
    ) -> BotResult<CompactionResult> {
        Ok(CompactionResult::default())
    }
    async fn inspect_context(&self, _session: &SessionData) -> BotResult<ContextStats> {
        Ok(ContextStats::default())
    }
    async fn interrupt(&self, session: &SessionData) -> BotResult<()>;
    async fn archive(&self, session: &SessionData, archived: bool) -> BotResult<()>;
    async fn read_history(
        &self,
        session: &SessionData,
        limit: u32,
    ) -> BotResult<Vec<ChatMessageRecord>>;
}
