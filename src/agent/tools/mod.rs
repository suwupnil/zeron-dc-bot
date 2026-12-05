pub mod fs;
pub mod history_tools;
pub mod manual;
pub mod mcp_loader;
pub mod shell;
pub mod skill_tools;

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serenity::http::Http;
use serenity::model::id::ChannelId;
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::bridge::{now_epoch_ms, ApprovalDecision, ApprovalRequest, InteractionBridge};
use crate::dashboard::DashboardEvent;
use crate::db::DbStore;
use crate::discord::components_v2;

/// Error returned by native workspace tools.
#[derive(Debug, thiserror::Error)]
pub enum WorkspaceToolError {
    #[error("Invalid path: {0}")]
    InvalidPath(String),
    #[error("Permission denied: {0}")]
    Denied(String),
    #[error("Tool execution failed: {0}")]
    Execution(String),
}

impl From<WorkspaceToolError> for rig_core::tool::ToolExecutionError {
    fn from(err: WorkspaceToolError) -> Self {
        match err {
            WorkspaceToolError::InvalidPath(msg) => Self::invalid_args(msg),
            WorkspaceToolError::Denied(msg) => Self::permission_denied(msg),
            WorkspaceToolError::Execution(msg) => Self::other(msg),
        }
    }
}

/// Optional headless/mockable approval hook for unit tests or programmatic gates.
#[async_trait::async_trait]
pub trait ApprovalHook: Send + Sync {
    async fn request_approval(&self, req: &ApprovalRequest) -> ApprovalDecision;
}

/// Shared execution context passed to every native workspace tool.
#[derive(Clone)]
pub struct ToolExecutionContext {
    pub workspace_root: PathBuf,
    pub channel_id: u64,
    pub authorized_user_id: Option<u64>,
    pub db: DbStore,
    pub bridge: Option<InteractionBridge>,
    pub http: Option<Arc<Http>>,
    pub approval_timeout: Duration,
    pub approval_hook: Option<Arc<dyn ApprovalHook>>,
    pub dashboard_events: Option<broadcast::Sender<DashboardEvent>>,
    pub decision: Option<crate::decision::DecisionClient>,
}

impl ToolExecutionContext {
    pub fn new(workspace_root: impl Into<PathBuf>, channel_id: u64, db: DbStore) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            channel_id,
            authorized_user_id: None,
            db,
            bridge: None,
            http: None,
            approval_timeout: Duration::from_secs(300),
            approval_hook: None,
            dashboard_events: None,
            decision: None,
        }
    }

    pub fn with_decision(mut self, decision: crate::decision::DecisionClient) -> Self {
        self.decision = Some(decision);
        self
    }

    pub fn with_bridge(mut self, bridge: InteractionBridge) -> Self {
        self.bridge = Some(bridge);
        self
    }

    pub fn with_http(mut self, http: Arc<Http>) -> Self {
        self.http = Some(http);
        self
    }

    pub fn with_authorized_user(mut self, user_id: Option<u64>) -> Self {
        self.authorized_user_id = user_id;
        self
    }

    pub fn with_approval_timeout(mut self, timeout: Duration) -> Self {
        self.approval_timeout = timeout;
        self
    }

    pub fn with_approval_hook(mut self, hook: Arc<dyn ApprovalHook>) -> Self {
        self.approval_hook = Some(hook);
        self
    }

    pub fn with_dashboard_events(mut self, tx: broadcast::Sender<DashboardEvent>) -> Self {
        self.dashboard_events = Some(tx);
        self
    }
}

/// Resolve a path within `workspace_root`, rejecting any escape outside the workspace.
///
/// When `must_exist` is true, the target itself is canonicalized and verified to sit
/// inside the canonicalized `workspace_root`. When `must_exist` is false (e.g. for
/// `write_file`), the nearest existing ancestor directory is canonicalized and verified
/// so symlinks or `..` segments cannot escape the workspace.
pub fn resolve_scoped_path(
    workspace_root: &Path,
    raw_path: &str,
    must_exist: bool,
) -> Result<PathBuf, WorkspaceToolError> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err(WorkspaceToolError::InvalidPath(
            "Path cannot be empty".to_string(),
        ));
    }
    if trimmed.contains('\0') {
        return Err(WorkspaceToolError::InvalidPath(
            "Path cannot contain null bytes".to_string(),
        ));
    }

    if !workspace_root.exists() {
        return Err(WorkspaceToolError::InvalidPath(format!(
            "Workspace directory '{}' does not exist on disk (it may have been deleted, moved, or renamed). Tell the user this exact missing path and ask them to run `/spawn <existing_directory>`.",
            workspace_root.display()
        )));
    }

    let canonical_root = std::fs::canonicalize(workspace_root).map_err(|e| {
        WorkspaceToolError::InvalidPath(format!(
            "Workspace root '{}' is not accessible: {}",
            workspace_root.display(),
            e
        ))
    })?;

    let candidate = Path::new(trimmed);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        canonical_root.join(candidate)
    };

    if must_exist {
        let canonical = std::fs::canonicalize(&joined).map_err(|e| {
            WorkspaceToolError::InvalidPath(format!(
                "Path '{}' could not be resolved: {}",
                trimmed, e
            ))
        })?;
        if !canonical.starts_with(&canonical_root) {
            return Err(WorkspaceToolError::InvalidPath(format!(
                "Path '{}' escapes workspace root",
                trimmed
            )));
        }
        return Ok(canonical);
    }

    // Lexical normalization first to reject explicit `..` escapes even before ancestor checks.
    let normalized = normalize_lexical(&joined);
    if !normalized.starts_with(&canonical_root) {
        return Err(WorkspaceToolError::InvalidPath(format!(
            "Path '{}' escapes workspace root",
            trimmed
        )));
    }

    // Walk up to the nearest existing ancestor and canonicalize it to block symlink escapes.
    let mut ancestor = normalized.as_path();
    let mut suffix_parts = Vec::new();
    while !ancestor.exists() {
        let Some(name) = ancestor.file_name() else {
            return Err(WorkspaceToolError::InvalidPath(format!(
                "Path '{}' has no accessible ancestor",
                trimmed
            )));
        };
        suffix_parts.push(name.to_os_string());
        ancestor = ancestor.parent().ok_or_else(|| {
            WorkspaceToolError::InvalidPath(format!(
                "Path '{}' has no accessible ancestor",
                trimmed
            ))
        })?;
    }

    let canonical_ancestor = std::fs::canonicalize(ancestor).map_err(|e| {
        WorkspaceToolError::InvalidPath(format!(
            "Ancestor of '{}' could not be resolved: {}",
            trimmed, e
        ))
    })?;
    if !canonical_ancestor.starts_with(&canonical_root) {
        return Err(WorkspaceToolError::InvalidPath(format!(
            "Path '{}' escapes workspace root via symlink",
            trimmed
        )));
    }

    let mut resolved = canonical_ancestor;
    for part in suffix_parts.into_iter().rev() {
        resolved.push(part);
    }
    Ok(resolved)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            Component::Normal(s) => out.push(s),
        }
    }
    out
}

/// Request interactive approval for a gated tool (`write_file`, `edit_file`, `shell_exec`).
///
/// Fails closed if neither an `ApprovalHook` nor an `InteractionBridge` is configured.
pub async fn request_gated_approval(
    ctx: &ToolExecutionContext,
    tool_name: &str,
    summary: &str,
    details: Option<String>,
) -> Result<(), WorkspaceToolError> {
    if let Some(ref hook) = ctx.approval_hook {
        let now = now_epoch_ms();
        let req = ApprovalRequest {
            id: Uuid::new_v4().to_string(),
            channel_id: ctx.channel_id,
            authorized_user_id: ctx.authorized_user_id,
            tool_name: tool_name.to_string(),
            summary: summary.to_string(),
            details,
            message_id: None,
            created_at_ms: now,
            expires_at_ms: now + ctx.approval_timeout.as_millis() as i64,
        };
        return match hook.request_approval(&req).await {
            ApprovalDecision::Approved { .. } => Ok(()),
            ApprovalDecision::Denied { reason, .. } => Err(WorkspaceToolError::Denied(
                reason.unwrap_or_else(|| format!("'{tool_name}' was denied")),
            )),
            ApprovalDecision::TimedOut => Err(WorkspaceToolError::Denied(format!(
                "Approval for '{tool_name}' timed out"
            ))),
        };
    }

    match ctx.db.get_channel_permission_mode(ctx.channel_id).await {
        crate::db::PermissionMode::Yolo => {
            tracing::info!(
                "[permissions=yolo] Auto-allowing workspace tool '{}' in channel {}",
                tool_name,
                ctx.channel_id
            );
            return Ok(());
        }
        crate::db::PermissionMode::AutoAllow => {
            let safe = if let Some(ref decision) = ctx.decision {
                decision
                    .evaluate_tool_permission(tool_name, summary, details.as_deref())
                    .await
            } else {
                crate::decision::evaluate_tool_permission_heuristic(
                    tool_name,
                    summary,
                    details.as_deref(),
                )
            };
            if safe {
                tracing::info!(
                    "[permissions=auto_allow] Decision model auto-allowed '{}' in channel {}",
                    tool_name,
                    ctx.channel_id
                );
                return Ok(());
            }
        }
        crate::db::PermissionMode::Ask => {}
    }

    let bridge = ctx.bridge.as_ref().ok_or_else(|| {
        WorkspaceToolError::Denied(format!(
            "No approval bridge configured for gated tool '{tool_name}'"
        ))
    })?;

    let (mut req, rx) = bridge
        .register_approval(
            ctx.channel_id,
            ctx.authorized_user_id,
            tool_name,
            summary,
            details,
            Some(ctx.approval_timeout),
        )
        .await;

    if let Some(ref tx) = ctx.dashboard_events {
        let _ = tx.send(DashboardEvent::ApprovalPending(req.clone()));
    }
    let payload_json = serde_json::to_string(&req).unwrap_or_else(|_| "{}".into());
    let _ = ctx
        .db
        .upsert_tool_approval_resolution(
            &req.id,
            req.channel_id,
            req.authorized_user_id,
            "approval",
            &req.tool_name,
            &payload_json,
            "pending",
            None,
            req.created_at_ms,
            None,
        )
        .await;

    if let (Some(ref http), true) = (&ctx.http, ctx.channel_id != 0) {
        let card = components_v2::build_approval_card(&req, None);
        if let Ok(msg) =
            components_v2::send_v2_message(http, ChannelId::new(ctx.channel_id), &card).await
        {
            let msg_id = msg.id.get();
            req.message_id = Some(msg_id);
            bridge.set_approval_message_id(&req.id, msg_id).await;
        }
    }

    let decision = bridge
        .await_approval(&req.id, rx, Some(ctx.approval_timeout))
        .await;

    if matches!(decision, ApprovalDecision::TimedOut) {
        let _ = ctx
            .db
            .upsert_tool_approval_resolution(
                &req.id,
                req.channel_id,
                None,
                "approval",
                &req.tool_name,
                &payload_json,
                "timed_out",
                None,
                req.created_at_ms,
                Some(now_epoch_ms()),
            )
            .await;
        if let Some(ref tx) = ctx.dashboard_events {
            let _ = tx.send(DashboardEvent::ApprovalResolved {
                id: req.id.clone(),
                approved: false,
                resolved_by: 0,
                reason: Some("Timed out".to_string()),
            });
        }
    }

    if let (Some(ref http), Some(msg_id)) = (&ctx.http, req.message_id) {
        let updated_card = components_v2::build_approval_card(&req, Some(&decision));
        let _ = components_v2::edit_v2_message(
            http,
            ChannelId::new(ctx.channel_id),
            serenity::model::id::MessageId::new(msg_id),
            &updated_card,
        )
        .await;
    }

    match decision {
        ApprovalDecision::Approved { .. } => Ok(()),
        ApprovalDecision::Denied { reason, .. } => Err(WorkspaceToolError::Denied(
            reason.unwrap_or_else(|| format!("'{tool_name}' was denied")),
        )),
        ApprovalDecision::TimedOut => Err(WorkspaceToolError::Denied(format!(
            "Approval for '{tool_name}' timed out"
        ))),
    }
}

pub(crate) fn schema_for_args<T: schemars::JsonSchema>() -> serde_json::Value {
    serde_json::to_value(schemars::schema_for!(T)).unwrap_or_else(|_| serde_json::json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tempfile::TempDir;

    struct StaticHook {
        approve: bool,
        called: AtomicBool,
    }

    #[async_trait::async_trait]
    impl ApprovalHook for StaticHook {
        async fn request_approval(&self, _req: &ApprovalRequest) -> ApprovalDecision {
            self.called.store(true, Ordering::SeqCst);
            if self.approve {
                ApprovalDecision::Approved { resolved_by: 1 }
            } else {
                ApprovalDecision::Denied {
                    resolved_by: 1,
                    reason: Some("rejected in test".to_string()),
                }
            }
        }
    }

    #[test]
    fn test_resolve_scoped_path_allows_workspace_and_blocks_escape() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("hello.txt");
        std::fs::write(&file, "hi").unwrap();

        let ok = resolve_scoped_path(tmp.path(), "hello.txt", true).unwrap();
        assert!(ok.ends_with("hello.txt"));

        let new_ok = resolve_scoped_path(tmp.path(), "nested/new.txt", false).unwrap();
        assert!(new_ok.ends_with("nested/new.txt"));

        let escape_existing = resolve_scoped_path(tmp.path(), "../outside.txt", false);
        assert!(escape_existing.is_err());

        let escape_abs = resolve_scoped_path(tmp.path(), "/etc/passwd", true);
        assert!(escape_abs.is_err());
    }

    #[tokio::test]
    async fn test_request_gated_approval_fails_closed_without_hook_or_bridge() {
        let tmp = TempDir::new().unwrap();
        let db = DbStore::open_in_memory().unwrap();
        let ctx = ToolExecutionContext::new(tmp.path(), 42, db);
        let err = request_gated_approval(&ctx, "write_file", "Write foo", None)
            .await
            .unwrap_err();
        assert!(matches!(err, WorkspaceToolError::Denied(_)));
    }

    #[tokio::test]
    async fn test_request_gated_approval_uses_hook() {
        let tmp = TempDir::new().unwrap();
        let db = DbStore::open_in_memory().unwrap();
        let hook = Arc::new(StaticHook {
            approve: true,
            called: AtomicBool::new(false),
        });
        let ctx = ToolExecutionContext::new(tmp.path(), 42, db).with_approval_hook(hook.clone());
        request_gated_approval(&ctx, "write_file", "Write foo", None)
            .await
            .unwrap();
        assert!(hook.called.load(Ordering::SeqCst));
    }
}
