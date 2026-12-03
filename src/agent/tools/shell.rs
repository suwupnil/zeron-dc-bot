use std::process::Stdio;
use std::time::Duration;

use rig_core::completion::ToolAnnotations;
use rig_core::tool::{Tool, ToolContext};
use schemars::JsonSchema;
use serde::Deserialize;
use tokio::process::Command;

use super::{
    request_gated_approval, resolve_scoped_path, schema_for_args, ToolExecutionContext,
    WorkspaceToolError,
};

const MAX_OUTPUT_BYTES: usize = 16 * 1024;
const DEFAULT_TIMEOUT_SECS: u64 = 30;
const MAX_TIMEOUT_SECS: u64 = 120;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ShellExecArgs {
    /// Shell command to execute via `sh -c`.
    pub command: String,
    /// Optional working directory relative to workspace root (defaults to ".").
    pub cwd: Option<String>,
    /// Timeout in seconds (defaults to 30, max 120).
    pub timeout_secs: Option<u64>,
}

#[derive(Clone)]
pub struct ShellExecTool {
    ctx: ToolExecutionContext,
}

impl ShellExecTool {
    pub fn new(ctx: ToolExecutionContext) -> Self {
        Self { ctx }
    }
}

impl Tool for ShellExecTool {
    const NAME: &'static str = "shell_exec";
    type Args = ShellExecArgs;
    type Output = String;
    type Error = rig_core::tool::ToolExecutionError;

    fn description(&self) -> String {
        "Execute a shell command inside the workspace (requires interactive approval).".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        schema_for_args::<Self::Args>()
    }

    fn annotations(&self) -> ToolAnnotations {
        ToolAnnotations {
            read_only_hint: Some(false),
            destructive_hint: Some(true),
            idempotent_hint: Some(false),
            open_world_hint: Some(true),
            ..Default::default()
        }
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        let res: Result<Self::Output, WorkspaceToolError> = async {
            let cmd_trimmed = args.command.trim();
            if cmd_trimmed.is_empty() {
                return Err(WorkspaceToolError::InvalidPath(
                    "Command cannot be empty".to_string(),
                ));
            }

            let cwd_rel = args.cwd.as_deref().unwrap_or(".");
            let cwd = resolve_scoped_path(&self.ctx.workspace_root, cwd_rel, true)?;
            if !cwd.is_dir() {
                return Err(WorkspaceToolError::InvalidPath(format!(
                    "cwd '{}' is not a directory",
                    cwd_rel
                )));
            }

            request_gated_approval(
                &self.ctx,
                Self::NAME,
                &format!("Run `{cmd_trimmed}` in `{cwd_rel}`"),
                Some(cmd_trimmed.to_string()),
            )
            .await?;

            let timeout_secs = args
                .timeout_secs
                .unwrap_or(DEFAULT_TIMEOUT_SECS)
                .clamp(1, MAX_TIMEOUT_SECS);

            let mut child = Command::new("sh");
            child
                .arg("-c")
                .arg(cmd_trimmed)
                .current_dir(&cwd)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);

            let output = tokio::time::timeout(Duration::from_secs(timeout_secs), child.output())
                .await
                .map_err(|_| {
                    WorkspaceToolError::Execution(format!(
                        "Command timed out after {}s",
                        timeout_secs
                    ))
                })?
                .map_err(|e| {
                    WorkspaceToolError::Execution(format!("Failed to spawn shell command: {}", e))
                })?;

            let code = output.status.code().unwrap_or(-1);
            let stdout = truncate_utf8(&String::from_utf8_lossy(&output.stdout), MAX_OUTPUT_BYTES);
            let stderr = truncate_utf8(&String::from_utf8_lossy(&output.stderr), MAX_OUTPUT_BYTES);

            Ok(format!(
                "exit_code: {code}\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}"
            ))
        }
        .await;
        res.map_err(Into::into)
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...\n[truncated]", &s[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tools::ApprovalHook;
    use crate::bridge::{ApprovalDecision, ApprovalRequest};
    use crate::db::DbStore;
    use std::sync::Arc;
    use tempfile::TempDir;

    struct MockHook(bool);

    #[async_trait::async_trait]
    impl ApprovalHook for MockHook {
        async fn request_approval(&self, _req: &ApprovalRequest) -> ApprovalDecision {
            if self.0 {
                ApprovalDecision::Approved { resolved_by: 1 }
            } else {
                ApprovalDecision::Denied {
                    resolved_by: 1,
                    reason: Some("nope".to_string()),
                }
            }
        }
    }

    #[tokio::test]
    async fn test_shell_exec_approval_and_run() {
        let tmp = TempDir::new().unwrap();
        let db = DbStore::open_in_memory().unwrap();
        let mut tc = ToolContext::new();

        let denied = ToolExecutionContext::new(tmp.path(), 1, db.clone())
            .with_approval_hook(Arc::new(MockHook(false)));
        let err = ShellExecTool::new(denied)
            .call(
                &mut tc,
                ShellExecArgs {
                    command: "echo hi".to_string(),
                    cwd: None,
                    timeout_secs: None,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind(), rig_core::tool::ToolErrorKind::PermissionDenied);
        assert!(err.model_feedback().is_some());

        let approved = ToolExecutionContext::new(tmp.path(), 1, db)
            .with_approval_hook(Arc::new(MockHook(true)));
        let out = ShellExecTool::new(approved)
            .call(
                &mut tc,
                ShellExecArgs {
                    command: "echo hello_shell".to_string(),
                    cwd: None,
                    timeout_secs: Some(5),
                },
            )
            .await
            .unwrap();
        assert!(out.contains("exit_code: 0"));
        assert!(out.contains("hello_shell"));
    }
}
