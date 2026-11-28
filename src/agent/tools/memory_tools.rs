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
// memory_search (Safe)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MemorySearchArgs {
    /// Full-text search query.
    pub query: String,
    /// Optional scope filter (e.g. "global", "channel:<id>", "project:<path>").
    pub scope: Option<String>,
    /// Maximum results to return (defaults to 5, max 20).
    pub limit: Option<u32>,
}

#[derive(Clone)]
pub struct MemorySearchTool {
    ctx: ToolExecutionContext,
}

impl MemorySearchTool {
    pub fn new(ctx: ToolExecutionContext) -> Self {
        Self { ctx }
    }
}

impl Tool for MemorySearchTool {
    const NAME: &'static str = "memory_search";
    type Args = MemorySearchArgs;
    type Output = String;
    type Error = WorkspaceToolError;

    fn description(&self) -> String {
        "Search persistent SQLite FTS5 memory entries for prior facts, decisions, or context."
            .to_string()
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
        let limit = args.limit.unwrap_or(5).clamp(1, 20);
        let entries = self
            .ctx
            .db
            .search_memories(&args.query, args.scope.as_deref(), limit)
            .await
            .map_err(|e| WorkspaceToolError::Execution(e.to_string()))?;

        if entries.is_empty() {
            return Ok("No matching memory entries found.".to_string());
        }

        let formatted: Vec<String> = entries
            .into_iter()
            .map(|m| {
                format!(
                    "[#{} scope={} tags={}] {}: {}",
                    m.id, m.scope, m.tags, m.title, m.content
                )
            })
            .collect();
        Ok(formatted.join("\n"))
    }
}

// ---------------------------------------------------------------------------
// memory_save (Safe)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MemorySaveArgs {
    /// Short title for the memory entry.
    pub title: String,
    /// Body content to remember.
    pub content: String,
    /// Optional scope (defaults to "channel:<channel_id>").
    pub scope: Option<String>,
    /// Optional comma-separated tags.
    pub tags: Option<String>,
}

#[derive(Clone)]
pub struct MemorySaveTool {
    ctx: ToolExecutionContext,
}

impl MemorySaveTool {
    pub fn new(ctx: ToolExecutionContext) -> Self {
        Self { ctx }
    }
}

impl Tool for MemorySaveTool {
    const NAME: &'static str = "memory_save";
    type Args = MemorySaveArgs;
    type Output = String;
    type Error = WorkspaceToolError;

    fn description(&self) -> String {
        "Persist a concise fact, preference, or project note into SQLite FTS5 memory.".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        schema_for_args::<Self::Args>()
    }

    fn annotations(&self) -> ToolAnnotations {
        ToolAnnotations {
            read_only_hint: Some(false),
            destructive_hint: Some(false),
            idempotent_hint: Some(false),
            open_world_hint: Some(false),
            ..Default::default()
        }
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        let scope = args
            .scope
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("channel:{}", self.ctx.channel_id));
        let tags = args.tags.as_deref().unwrap_or("");
        let id = self
            .ctx
            .db
            .insert_memory(
                &scope,
                args.title.trim(),
                args.content.trim(),
                tags,
                "agent",
            )
            .await
            .map_err(|e| WorkspaceToolError::Execution(e.to_string()))?;

        Ok(format!(
            "Saved memory #{} in scope '{}' ({})",
            id, scope, args.title
        ))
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
            PathBuf::from(format!("{home}/.zeron/skills")),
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
    async fn test_memory_save_search_and_skill_read() {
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

        let saved = MemorySaveTool::new(ctx.clone())
            .call(
                &mut tc,
                MemorySaveArgs {
                    title: "Rust preference".to_string(),
                    content: "Always run cargo clippy".to_string(),
                    scope: None,
                    tags: Some("rust,ci".to_string()),
                },
            )
            .await
            .unwrap();
        assert!(saved.contains("channel:99"));

        let found = MemorySearchTool::new(ctx.clone())
            .call(
                &mut tc,
                MemorySearchArgs {
                    query: "clippy".to_string(),
                    scope: None,
                    limit: Some(5),
                },
            )
            .await
            .unwrap();
        assert!(found.contains("Rust preference"));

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
