use std::sync::Arc;

use tokio::sync::mpsc;

use crate::agent::{
    AgentBackend, AgentEvent, AgentTurnOutput, BackendSessionHandle, ChatMessageRecord,
    CompactionResult, ContextStats, HarnessInfo, ModelInfo, SessionSpec,
};
use crate::error::BotResult;
use crate::state::SessionData;

pub const RIG_HARNESS_ID: &str = "rig";

/// Dispatches all agent operations to the native `RigNativeBackend` (`"rig"`).
#[derive(Clone)]
pub struct BackendRouter {
    rig: Arc<dyn AgentBackend>,
}

impl BackendRouter {
    pub fn new(rig: Arc<dyn AgentBackend>) -> Self {
        Self { rig }
    }

    pub fn rig(&self) -> &Arc<dyn AgentBackend> {
        &self.rig
    }

    /// Resolve the backend responsible for a given harness ID.
    pub fn backend_for_harness(&self, _harness: &str) -> Arc<dyn AgentBackend> {
        Arc::clone(&self.rig)
    }

    /// Resolve the backend responsible for an existing `SessionData`.
    pub fn backend_for_session(&self, session: &SessionData) -> Arc<dyn AgentBackend> {
        self.backend_for_harness(&session.harness)
    }

    /// Choose the effective harness ID for a new session.
    pub fn resolve_default_harness(&self, _configured_default_harness: &str) -> String {
        RIG_HARNESS_ID.to_string()
    }

    /// List harnesses exposed by `RigNativeBackend`.
    pub async fn list_harnesses(&self) -> BotResult<Vec<HarnessInfo>> {
        self.rig.list_harnesses().await
    }

    /// List models for the given harness via `RigNativeBackend` (Magpie `/v1/models`).
    pub async fn list_models(&self, harness: &str) -> BotResult<Vec<ModelInfo>> {
        self.backend_for_harness(harness).list_models(harness).await
    }

    pub async fn create_session(&self, spec: &SessionSpec) -> BotResult<BackendSessionHandle> {
        self.backend_for_harness(&spec.harness)
            .create_session(spec)
            .await
    }

    pub async fn fork_side_session(
        &self,
        parent: &SessionData,
        title: &str,
    ) -> BotResult<BackendSessionHandle> {
        self.backend_for_session(parent)
            .fork_side_session(parent, title)
            .await
    }

    pub async fn send_turn(
        &self,
        session: &SessionData,
        prompt: &str,
        event_tx: mpsc::Sender<AgentEvent>,
    ) -> BotResult<AgentTurnOutput> {
        self.backend_for_session(session)
            .send_turn(session, prompt, event_tx)
            .await
    }

    pub async fn interrupt(&self, session: &SessionData) -> BotResult<()> {
        self.backend_for_session(session).interrupt(session).await
    }

    pub async fn archive(&self, session: &SessionData, archived: bool) -> BotResult<()> {
        self.backend_for_session(session)
            .archive(session, archived)
            .await
    }

    pub async fn read_history(
        &self,
        session: &SessionData,
        limit: u32,
    ) -> BotResult<Vec<ChatMessageRecord>> {
        self.backend_for_session(session)
            .read_history(session, limit)
            .await
    }

    pub async fn send_scoped_turn(
        &self,
        session: &SessionData,
        prompt: &str,
        read_only_only: bool,
        event_tx: mpsc::Sender<AgentEvent>,
    ) -> BotResult<AgentTurnOutput> {
        self.backend_for_session(session)
            .send_scoped_turn(session, prompt, read_only_only, event_tx)
            .await
    }

    pub async fn compact_session(
        &self,
        session: &SessionData,
        focus: Option<&str>,
    ) -> BotResult<CompactionResult> {
        self.backend_for_session(session)
            .compact_session(session, focus)
            .await
    }

    pub async fn inspect_context(&self, session: &SessionData) -> BotResult<ContextStats> {
        self.backend_for_session(session)
            .inspect_context(session)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::SessionOrigin;

    struct StubBackend {
        id: &'static str,
        harnesses: Vec<HarnessInfo>,
        models: Vec<ModelInfo>,
    }

    #[async_trait::async_trait]
    impl AgentBackend for StubBackend {
        fn backend_id(&self) -> &str {
            self.id
        }

        async fn list_harnesses(&self) -> BotResult<Vec<HarnessInfo>> {
            Ok(self.harnesses.clone())
        }

        async fn list_models(&self, _harness: &str) -> BotResult<Vec<ModelInfo>> {
            Ok(self.models.clone())
        }

        async fn create_session(&self, _spec: &SessionSpec) -> BotResult<BackendSessionHandle> {
            Ok(BackendSessionHandle {
                chat_id: format!("{}-chat", self.id),
                backend: self.id.to_string(),
            })
        }

        async fn fork_side_session(
            &self,
            _parent: &SessionData,
            _title: &str,
        ) -> BotResult<BackendSessionHandle> {
            Ok(BackendSessionHandle {
                chat_id: format!("{}-side", self.id),
                backend: self.id.to_string(),
            })
        }

        async fn send_turn(
            &self,
            _session: &SessionData,
            _prompt: &str,
            _event_tx: mpsc::Sender<AgentEvent>,
        ) -> BotResult<AgentTurnOutput> {
            Ok(AgentTurnOutput {
                reply: format!("reply-from-{}", self.id),
                reasoning: None,
                tool_calls: Vec::new(),
            })
        }

        async fn interrupt(&self, _session: &SessionData) -> BotResult<()> {
            Ok(())
        }

        async fn archive(&self, _session: &SessionData, _archived: bool) -> BotResult<()> {
            Ok(())
        }

        async fn read_history(
            &self,
            _session: &SessionData,
            _limit: u32,
        ) -> BotResult<Vec<ChatMessageRecord>> {
            Ok(Vec::new())
        }
    }

    fn make_router() -> BackendRouter {
        let rig = Arc::new(StubBackend {
            id: "rig",
            harnesses: vec![HarnessInfo {
                id: "rig".to_string(),
                name: "Native Rust OS (Magpie)".to_string(),
                installed: true,
                available: true,
                connected: true,
                signed_in: Some(true),
                ..Default::default()
            }],
            models: vec![ModelInfo {
                id: "magpie-sonnet".to_string(),
                label: Some("Magpie Sonnet".to_string()),
                ..Default::default()
            }],
        });
        BackendRouter::new(rig)
    }

    #[tokio::test]
    async fn test_router_lists_harnesses_and_models() {
        let router = make_router();
        let harnesses = router.list_harnesses().await.unwrap();
        let ids: Vec<&str> = harnesses.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, vec!["rig"]);

        let rig_models = router.list_models("rig").await.unwrap();
        assert_eq!(rig_models[0].id, "magpie-sonnet");
    }

    #[tokio::test]
    async fn test_router_dispatches_turns_to_rig() {
        let router = make_router();
        let session = SessionData {
            chat_id: "c1".to_string(),
            kind: "chat".to_string(),
            parent_chat_id: None,
            channel_id: 1,
            parent_channel_id: None,
            guild_id: None,
            title: "t".to_string(),
            project_dir: ".".to_string(),
            harness: "rig".to_string(),
            model: None,
            effort: None,
            created_at: 1,
            last_active_at: 1,
            origin: SessionOrigin::Spawn,
            is_closed: false,
            handoff_context: None,
        };

        let (tx, _rx) = mpsc::channel(8);
        let rig_out = router.send_turn(&session, "hi", tx).await.unwrap();
        assert_eq!(rig_out.reply, "reply-from-rig");
    }

    #[test]
    fn test_resolve_default_harness_returns_rig() {
        let router = make_router();
        assert_eq!(router.resolve_default_harness("codex"), "rig");
    }
}
