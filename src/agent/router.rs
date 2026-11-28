use std::collections::HashSet;
use std::sync::Arc;

use tokio::sync::mpsc;

use crate::agent::{
    AgentBackend, AgentEvent, AgentTurnOutput, BackendSessionHandle, ChatMessageRecord,
    HarnessInfo, ModelInfo, SessionSpec,
};
use crate::error::BotResult;
use crate::state::SessionData;

pub const RIG_HARNESS_ID: &str = "rig";

/// Dispatches agent operations between the native `RigNativeBackend` (`"rig"`)
/// and the legacy `ZeronMcpBackend` (`"zeron"`).
#[derive(Clone)]
pub struct BackendRouter {
    rig: Option<Arc<dyn AgentBackend>>,
    zeron: Arc<dyn AgentBackend>,
    default_backend: String,
}

impl BackendRouter {
    pub fn new(
        rig: Option<Arc<dyn AgentBackend>>,
        zeron: Arc<dyn AgentBackend>,
        default_backend: impl Into<String>,
    ) -> Self {
        Self {
            rig,
            zeron,
            default_backend: default_backend.into().trim().to_ascii_lowercase(),
        }
    }

    pub fn rig(&self) -> Option<&Arc<dyn AgentBackend>> {
        self.rig.as_ref()
    }

    pub fn zeron(&self) -> &Arc<dyn AgentBackend> {
        &self.zeron
    }

    pub fn default_backend(&self) -> &str {
        &self.default_backend
    }

    /// Resolve the backend responsible for a given harness ID.
    pub fn backend_for_harness(&self, harness: &str) -> Arc<dyn AgentBackend> {
        if harness.trim().eq_ignore_ascii_case(RIG_HARNESS_ID) {
            if let Some(ref rig) = self.rig {
                return Arc::clone(rig);
            }
        }
        Arc::clone(&self.zeron)
    }

    /// Resolve the backend responsible for an existing `SessionData`.
    pub fn backend_for_session(&self, session: &SessionData) -> Arc<dyn AgentBackend> {
        self.backend_for_harness(&session.harness)
    }

    /// Choose the effective harness ID for a new session based on `DEFAULT_BACKEND`
    /// and any explicit user choice.
    pub fn resolve_default_harness(&self, configured_default_harness: &str) -> String {
        match self.default_backend.as_str() {
            "rig" if self.rig.is_some() => RIG_HARNESS_ID.to_string(),
            "zeron" => configured_default_harness.to_string(),
            _ => {
                if self.rig.is_some()
                    && configured_default_harness.eq_ignore_ascii_case(RIG_HARNESS_ID)
                {
                    RIG_HARNESS_ID.to_string()
                } else {
                    configured_default_harness.to_string()
                }
            }
        }
    }

    /// Merge harnesses from `RigNativeBackend` and `ZeronMcpBackend` for `/spawn` & `/model`.
    pub async fn list_harnesses(&self) -> BotResult<Vec<HarnessInfo>> {
        let mut merged = Vec::new();
        let mut seen = HashSet::new();

        if let Some(ref rig) = self.rig {
            if let Ok(list) = rig.list_harnesses().await {
                for h in list {
                    if seen.insert(h.id.clone()) {
                        merged.push(h);
                    }
                }
            }
        }

        match self.zeron.list_harnesses().await {
            Ok(list) => {
                for h in list {
                    if seen.insert(h.id.clone()) {
                        merged.push(h);
                    }
                }
            }
            Err(e) if merged.is_empty() => return Err(e),
            Err(_) => {}
        }

        Ok(merged)
    }

    /// List models for the given harness, routing `"rig"` to Magpie `/v1/models`
    /// and all other harnesses to `ZeronMcpBackend`.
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
        let zeron = Arc::new(StubBackend {
            id: "zeron",
            harnesses: vec![HarnessInfo {
                id: "codex".to_string(),
                name: "Codex".to_string(),
                installed: true,
                available: true,
                connected: true,
                signed_in: Some(true),
                ..Default::default()
            }],
            models: vec![ModelInfo {
                id: "gpt-5.2-codex".to_string(),
                label: Some("GPT-5.2 Codex".to_string()),
                ..Default::default()
            }],
        });
        BackendRouter::new(Some(rig), zeron, "auto")
    }

    #[tokio::test]
    async fn test_router_merges_harnesses_and_routes_models() {
        let router = make_router();
        let harnesses = router.list_harnesses().await.unwrap();
        let ids: Vec<&str> = harnesses.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, vec!["rig", "codex"]);

        let rig_models = router.list_models("rig").await.unwrap();
        assert_eq!(rig_models[0].id, "magpie-sonnet");

        let codex_models = router.list_models("codex").await.unwrap();
        assert_eq!(codex_models[0].id, "gpt-5.2-codex");
    }

    #[tokio::test]
    async fn test_router_dispatches_turns_by_session_harness() {
        let router = make_router();
        let mut session = SessionData {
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

        session.harness = "codex".to_string();
        let (tx2, _rx2) = mpsc::channel(8);
        let zeron_out = router.send_turn(&session, "hi", tx2).await.unwrap();
        assert_eq!(zeron_out.reply, "reply-from-zeron");
    }
}
