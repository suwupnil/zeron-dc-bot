use std::path::PathBuf;

use rig_core::completion::ToolAnnotations;
use rig_core::tool::{Tool, ToolContext};
use schemars::JsonSchema;
use serde::Deserialize;

use super::{schema_for_args, ToolExecutionContext, WorkspaceToolError};

fn read_only_annotations() -> ToolAnnotations {
    ToolAnnotations {
        read_only_hint: Some(true),
        destructive_hint: Some(false),
        idempotent_hint: Some(true),
        open_world_hint: Some(false),
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// skill_read (Safe)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SkillReadArgs {
    /// Name of the skill whose SKILL.md instructions should be loaded.
    pub name: String,
}

#[derive(Clone)]
pub struct SkillReadTool {
    ctx: ToolExecutionContext,
}

impl SkillReadTool {
    pub fn new(ctx: ToolExecutionContext) -> Self {
        Self { ctx }
    }
}

impl Tool for SkillReadTool {
    const NAME: &'static str = "skill_read";
    type Args = SkillReadArgs;
    type Output = String;
    type Error = WorkspaceToolError;

    fn description(&self) -> String {
        "Load the full SKILL.md instructions for an available skill by name.".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        schema_for_args::<Self::Args>()
    }

    fn annotations(&self) -> ToolAnnotations {
        read_only_annotations()
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        let name = args.name.trim();
        if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
            return Err(WorkspaceToolError::InvalidPath(format!(
                "Invalid skill name '{}'",
                name
            )));
        }

        if let Some(record) = self
            .ctx
            .db
            .get_skill(name)
            .await
            .map_err(|e| WorkspaceToolError::Execution(e.to_string()))?
        {
            let path = PathBuf::from(&record.path);
            if path.exists() {
                let content = tokio::fs::read_to_string(&path).await.map_err(|e| {
                    WorkspaceToolError::Execution(format!(
                        "Failed to read skill file '{}': {}",
                        path.display(),
                        e
                    ))
                })?;
                return Ok(content);
            }
            if !record.body_preview.is_empty() {
                return Ok(record.body_preview);
            }
        }

        // Fallback: check standard skill directories
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        let candidate_roots = [
            self.ctx.workspace_root.join("skills"),
            PathBuf::from(format!("{home}/.gemini/antigravity-cli/builtin/skills")),
            PathBuf::from(format!("{home}/.gemini/config/skills")),
            PathBuf::from(format!("{home}/.hermes/hermes-agent/skills")),
            PathBuf::from(format!("{home}/.sidnorez/skills")),
            PathBuf::from(format!("{home}/.config/skills")),
            PathBuf::from(format!("{home}/.codex/skills")),
        ];

        for root in candidate_roots {
            for filename in ["SKILL.md", "skill.md", "skills.md"] {
                let p = root.join(name).join(filename);
                if p.exists() {
                    let content = tokio::fs::read_to_string(&p).await.map_err(|e| {
                        WorkspaceToolError::Execution(format!(
                            "Failed to read skill file '{}': {}",
                            p.display(),
                            e
                        ))
                    })?;
                    return Ok(content);
                }
            }
        }

        Err(WorkspaceToolError::Execution(format!(
            "Skill '{}' not found",
            name
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::DbStore;
    use tempfile::TempDir;

    #[tokio::test]
    async fn test_skill_read() {
        let tmp = TempDir::new().unwrap();
        let db = DbStore::open_in_memory().unwrap();
        let skill_dir = tmp.path().join("skills/my-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        let skill_path = skill_dir.join("SKILL.md");
        std::fs::write(&skill_path, "# My Skill\nFollow these steps.").unwrap();

        db.upsert_skill(
            "my-skill",
            &skill_path.to_string_lossy(),
            "Does something cool",
            "# My Skill",
            "local",
        )
        .await
        .unwrap();

        let ctx = ToolExecutionContext::new(tmp.path(), 99, db);
        let mut tc = ToolContext::new();

        let skill = SkillReadTool::new(ctx)
            .call(
                &mut tc,
                SkillReadArgs {
                    name: "my-skill".to_string(),
                },
            )
            .await
            .unwrap();
        assert!(skill.contains("Follow these steps."));
    }
}
