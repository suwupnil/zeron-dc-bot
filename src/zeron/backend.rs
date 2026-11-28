use crate::agent::{
    AgentBackend, AgentEvent, AgentTurnOutput, BackendSessionHandle, ChatMessageRecord,
    HarnessInfo, ModelInfo, RecordedToolCall, SessionSpec,
};
use crate::error::BotResult;
use crate::state::{SessionData, SessionOrigin};
use crate::zeron::models::CreateChatArgs;
use crate::zeron::ZeronClient;
use tokio::sync::mpsc;

/// `AgentBackend` adapter wrapping the existing `ZeronClient` stdio MCP client.
#[derive(Clone)]
pub struct ZeronMcpBackend {
    client: ZeronClient,
}

impl ZeronMcpBackend {
    pub fn new(client: ZeronClient) -> Self {
        Self { client }
    }

    pub fn client(&self) -> &ZeronClient {
        &self.client
    }
}

#[async_trait::async_trait]
impl AgentBackend for ZeronMcpBackend {
    fn backend_id(&self) -> &str {
        "zeron"
    }

    async fn list_harnesses(&self) -> BotResult<Vec<HarnessInfo>> {
        let harnesses = self.client.list_harnesses().await?;
        Ok(harnesses.into_iter().map(HarnessInfo::from).collect())
    }

    async fn list_models(&self, harness: &str) -> BotResult<Vec<ModelInfo>> {
        let models = self.client.list_models(harness).await?;
        Ok(models.into_iter().map(ModelInfo::from).collect())
    }

    async fn create_session(&self, spec: &SessionSpec) -> BotResult<BackendSessionHandle> {
        let cwd = (!spec.project_dir.trim().is_empty() && spec.origin == SessionOrigin::Spawn)
            .then(|| spec.project_dir.clone());
        let args = CreateChatArgs {
            kind: Some(
                if spec.parent_chat_id.is_some() {
                    "side"
                } else {
                    "chat"
                }
                .to_string(),
            ),
            parent: spec.parent_chat_id.clone(),
            title: Some(spec.title.clone()),
            cwd,
            harness: Some(spec.harness.clone()),
            model: spec.model.clone(),
            reasoning: spec.effort.clone(),
            ..Default::default()
        };

        let resp = self.client.create_chat(args).await?;
        Ok(BackendSessionHandle {
            chat_id: resp.chat_id,
            backend: self.backend_id().to_string(),
        })
    }

    async fn fork_side_session(
        &self,
        parent: &SessionData,
        title: &str,
    ) -> BotResult<BackendSessionHandle> {
        let cwd = (!parent.project_dir.trim().is_empty()).then_some(parent.project_dir.as_str());
        let resp = self
            .client
            .create_side_chat(
                &parent.chat_id,
                Some(title),
                cwd,
                parent.model.as_deref(),
                Some(parent.harness.as_str()),
            )
            .await?;

        Ok(BackendSessionHandle {
            chat_id: resp.chat_id,
            backend: self.backend_id().to_string(),
        })
    }

    async fn send_turn(
        &self,
        session: &SessionData,
        prompt: &str,
        event_tx: mpsc::Sender<AgentEvent>,
    ) -> BotResult<AgentTurnOutput> {
        let send_res = self
            .client
            .send_message(&session.chat_id, prompt, true)
            .await?;

        let reply = if let Some(r) = send_res.reply.filter(|s| !s.trim().is_empty()) {
            r
        } else {
            let wait_res = self
                .client
                .wait_for_turn(&session.chat_id, Some(600))
                .await?;
            wait_res.replies.unwrap_or_default().join("\n\n")
        };

        if !reply.is_empty() {
            let _ = event_tx.send(AgentEvent::TextDelta(reply.clone())).await;
        }

        Ok(AgentTurnOutput {
            reply,
            reasoning: None,
            tool_calls: Vec::new(),
        })
    }

    async fn interrupt(&self, session: &SessionData) -> BotResult<()> {
        self.client.interrupt_chat(&session.chat_id).await
    }

    async fn archive(&self, session: &SessionData, archived: bool) -> BotResult<()> {
        self.client.archive_chat(&session.chat_id, archived).await
    }

    async fn read_history(
        &self,
        session: &SessionData,
        limit: u32,
    ) -> BotResult<Vec<ChatMessageRecord>> {
        let res = self.client.read_chat(&session.chat_id, limit, true).await?;
        Ok(res
            .messages
            .into_iter()
            .map(parse_zeron_message_record)
            .collect())
    }
}

fn parse_zeron_message_record(val: serde_json::Value) -> ChatMessageRecord {
    let role = val
        .get("role")
        .and_then(|v| v.as_str())
        .unwrap_or("assistant")
        .to_string();

    let author_name = val
        .get("authorName")
        .or_else(|| val.get("author_name"))
        .or_else(|| val.get("author"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let content = val
        .get("content")
        .or_else(|| val.get("text"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let reasoning = val
        .get("reasoning")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let created_at = val
        .get("createdAt")
        .or_else(|| val.get("created_at"))
        .and_then(|v| v.as_u64());

    let tool_calls = val
        .get("toolCalls")
        .or_else(|| val.get("tool_calls"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|tc| RecordedToolCall {
                    call_id: tc
                        .get("callId")
                        .or_else(|| tc.get("call_id"))
                        .or_else(|| tc.get("id"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    name: tc
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("tool")
                        .to_string(),
                    args_preview: tc
                        .get("argsPreview")
                        .or_else(|| tc.get("args_preview"))
                        .or_else(|| tc.get("args"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    ok: tc.get("ok").and_then(|v| v.as_bool()).unwrap_or(true),
                    summary: tc
                        .get("summary")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                })
                .collect()
        })
        .unwrap_or_default();

    ChatMessageRecord {
        role,
        author_name,
        content,
        reasoning,
        tool_calls,
        created_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_zeron_message_record() {
        let raw = serde_json::json!({
            "role": "assistant",
            "authorName": "codex",
            "content": "Done editing.",
            "reasoning": "Checked tests first.",
            "createdAt": 1700000000u64,
            "toolCalls": [
                {
                    "id": "tc-1",
                    "name": "read_file",
                    "argsPreview": "src/lib.rs",
                    "ok": true,
                    "summary": "read 15 lines"
                }
            ]
        });

        let rec = parse_zeron_message_record(raw);
        assert_eq!(rec.role, "assistant");
        assert_eq!(rec.author_name.as_deref(), Some("codex"));
        assert_eq!(rec.content, "Done editing.");
        assert_eq!(rec.reasoning.as_deref(), Some("Checked tests first."));
        assert_eq!(rec.created_at, Some(1700000000));
        assert_eq!(rec.tool_calls.len(), 1);
        assert_eq!(rec.tool_calls[0].call_id, "tc-1");
        assert_eq!(rec.tool_calls[0].name, "read_file");
    }

    #[test]
    fn test_backend_id_is_zeron() {
        let client = ZeronClient::new("zeron");
        let backend = ZeronMcpBackend::new(client);
        assert_eq!(backend.backend_id(), "zeron");
    }
}
