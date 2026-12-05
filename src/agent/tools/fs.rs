use std::path::Path;

use rig_core::completion::ToolAnnotations;
use rig_core::tool::{Tool, ToolContext};
use schemars::JsonSchema;
use serde::Deserialize;

use super::{
    request_gated_approval, resolve_scoped_path, schema_for_args, ToolExecutionContext,
    WorkspaceToolError,
};

const MAX_READ_BYTES: usize = 64 * 1024;
const MAX_READ_LINES: usize = 2000;
const MAX_LIST_ENTRIES: usize = 500;

fn read_only_annotations() -> ToolAnnotations {
    ToolAnnotations {
        read_only_hint: Some(true),
        destructive_hint: Some(false),
        idempotent_hint: Some(true),
        open_world_hint: Some(false),
        ..Default::default()
    }
}

fn destructive_annotations() -> ToolAnnotations {
    ToolAnnotations {
        read_only_hint: Some(false),
        destructive_hint: Some(true),
        idempotent_hint: Some(false),
        open_world_hint: Some(false),
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// read_file (Safe)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReadFileArgs {
    /// Relative or workspace-scoped path to the file to read.
    pub path: String,
    /// Optional 1-indexed inclusive start line.
    pub start_line: Option<usize>,
    /// Optional 1-indexed inclusive end line.
    pub end_line: Option<usize>,
}

#[derive(Clone)]
pub struct ReadFileTool {
    ctx: ToolExecutionContext,
}

impl ReadFileTool {
    pub fn new(ctx: ToolExecutionContext) -> Self {
        Self { ctx }
    }
}

impl Tool for ReadFileTool {
    const NAME: &'static str = "read_file";
    type Args = ReadFileArgs;
    type Output = String;
    type Error = rig_core::tool::ToolExecutionError;

    fn description(&self) -> String {
        "Read a UTF-8 text file inside the workspace, optionally bounded by start_line and end_line (1-indexed)."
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
        let path = resolve_scoped_path(&self.ctx.workspace_root, &args.path, true)?;
        let bytes = tokio::fs::read(&path).await.map_err(|e| {
            WorkspaceToolError::Execution(format!("Failed to read '{}': {}", args.path, e))
        })?;
        let text = String::from_utf8(bytes).map_err(|_| {
            WorkspaceToolError::Execution(format!("File '{}' is not valid UTF-8 text", args.path))
        })?;

        let lines: Vec<&str> = text.lines().collect();
        let total = lines.len();
        let start = args.start_line.unwrap_or(1).max(1);
        let end = args
            .end_line
            .unwrap_or_else(|| (start + MAX_READ_LINES - 1).min(total))
            .min(total);

        if total == 0 || start > total || end < start {
            return Ok(format!(
                "File: {} (total lines: {}, showing empty range)",
                args.path, total
            ));
        }

        let mut out = format!(
            "File: {} (lines {}-{} of {})\n",
            args.path, start, end, total
        );
        for (idx, line) in lines[(start - 1)..end].iter().enumerate() {
            let line_no = start + idx;
            let formatted = format!("{line_no:>4}: {line}\n");
            if out.len() + formatted.len() > MAX_READ_BYTES {
                out.push_str("\n... [output truncated at 64KB limit]");
                break;
            }
            out.push_str(&formatted);
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// list_dir (Safe)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListDirArgs {
    /// Directory path relative to workspace root (defaults to ".").
    pub path: Option<String>,
    /// Maximum traversal depth (defaults to 2, max 5).
    pub max_depth: Option<usize>,
}

#[derive(Clone)]
pub struct ListDirTool {
    ctx: ToolExecutionContext,
}

impl ListDirTool {
    pub fn new(ctx: ToolExecutionContext) -> Self {
        Self { ctx }
    }
}

impl Tool for ListDirTool {
    const NAME: &'static str = "list_dir";
    type Args = ListDirArgs;
    type Output = String;
    type Error = rig_core::tool::ToolExecutionError;

    fn description(&self) -> String {
        "List files and subdirectories within a workspace directory.".to_string()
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
        let rel = args.path.as_deref().unwrap_or(".");
        let dir = resolve_scoped_path(&self.ctx.workspace_root, rel, true)?;
        if !dir.is_dir() {
            return Err(
                WorkspaceToolError::InvalidPath(format!("'{}' is not a directory", rel)).into(),
            );
        }
        let max_depth = args.max_depth.unwrap_or(2).clamp(1, 5);
        let workspace_root = std::fs::canonicalize(&self.ctx.workspace_root)
            .map_err(|e| WorkspaceToolError::Execution(e.to_string()))?;

        let mut lines = Vec::new();
        collect_dir_entries(&workspace_root, &dir, 1, max_depth, &mut lines)?;
        if lines.is_empty() {
            Ok("(empty directory)".to_string())
        } else {
            Ok(lines.join("\n"))
        }
    }
}

fn collect_dir_entries(
    root: &Path,
    dir: &Path,
    depth: usize,
    max_depth: usize,
    out: &mut Vec<String>,
) -> Result<(), WorkspaceToolError> {
    if out.len() >= MAX_LIST_ENTRIES {
        return Ok(());
    }
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| WorkspaceToolError::Execution(e.to_string()))?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        if out.len() >= MAX_LIST_ENTRIES {
            out.push("... [truncated]".to_string());
            break;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".git" || name == "target" || name == "node_modules" {
            continue;
        }
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .to_string();
        let meta = entry.metadata().ok();
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        if is_dir {
            out.push(format!("[dir]  {rel}/"));
            if depth < max_depth {
                collect_dir_entries(root, &path, depth + 1, max_depth, out)?;
            }
        } else {
            let size = meta.map(|m| m.len()).unwrap_or(0);
            out.push(format!("[file] {rel} ({size} bytes)"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// grep (Safe)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GrepArgs {
    /// Substring pattern to search for.
    pub pattern: String,
    /// Optional relative path to a file or directory (defaults to ".").
    pub path: Option<String>,
    /// Case-insensitive matching (defaults to false).
    pub case_insensitive: Option<bool>,
    /// Maximum number of matching lines to return (defaults to 50).
    pub max_results: Option<usize>,
}

#[derive(Clone)]
pub struct GrepTool {
    ctx: ToolExecutionContext,
}

impl GrepTool {
    pub fn new(ctx: ToolExecutionContext) -> Self {
        Self { ctx }
    }
}

impl Tool for GrepTool {
    const NAME: &'static str = "grep";
    type Args = GrepArgs;
    type Output = String;
    type Error = rig_core::tool::ToolExecutionError;

    fn description(&self) -> String {
        "Search UTF-8 files in the workspace for a text pattern and return matching file:line entries."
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
        if args.pattern.is_empty() {
            return Err(WorkspaceToolError::InvalidPath(
                "Grep pattern cannot be empty".to_string(),
            )
            .into());
        }
        let target = resolve_scoped_path(
            &self.ctx.workspace_root,
            args.path.as_deref().unwrap_or("."),
            true,
        )?;
        let root = std::fs::canonicalize(&self.ctx.workspace_root)
            .map_err(|e| WorkspaceToolError::Execution(e.to_string()))?;
        let case_insensitive = args.case_insensitive.unwrap_or(false);
        let max_results = args.max_results.unwrap_or(50).clamp(1, 200);
        let needle = if case_insensitive {
            args.pattern.to_lowercase()
        } else {
            args.pattern.clone()
        };

        let mut matches = Vec::new();
        grep_recursive(
            &root,
            &target,
            &needle,
            case_insensitive,
            max_results,
            &mut matches,
        )?;

        if matches.is_empty() {
            Ok("No matches found.".to_string())
        } else {
            Ok(matches.join("\n"))
        }
    }
}

fn grep_recursive(
    root: &Path,
    path: &Path,
    needle: &str,
    case_insensitive: bool,
    max_results: usize,
    out: &mut Vec<String>,
) -> Result<(), WorkspaceToolError> {
    if out.len() >= max_results {
        return Ok(());
    }
    if path.is_file() {
        if let Ok(bytes) = std::fs::read(path) {
            if bytes.len() <= 2 * 1024 * 1024 {
                if let Ok(text) = String::from_utf8(bytes) {
                    let rel = path
                        .strip_prefix(root)
                        .unwrap_or(path)
                        .to_string_lossy()
                        .to_string();
                    for (idx, line) in text.lines().enumerate() {
                        let matched = if case_insensitive {
                            line.to_lowercase().contains(needle)
                        } else {
                            line.contains(needle)
                        };
                        if matched {
                            let preview: String = line.chars().take(240).collect();
                            out.push(format!("{}:{}: {}", rel, idx + 1, preview));
                            if out.len() >= max_results {
                                break;
                            }
                        }
                    }
                }
            }
        }
        return Ok(());
    }

    if path.is_dir() {
        let mut entries: Vec<_> = std::fs::read_dir(path)
            .map_err(|e| WorkspaceToolError::Execution(e.to_string()))?
            .filter_map(Result::ok)
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            if out.len() >= max_results {
                break;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if name == ".git" || name == "target" || name == "node_modules" {
                continue;
            }
            grep_recursive(
                root,
                &entry.path(),
                needle,
                case_insensitive,
                max_results,
                out,
            )?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// write_file (Gated)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WriteFileArgs {
    /// Workspace-scoped path to write.
    pub path: String,
    /// Full UTF-8 content to write to the file.
    pub content: String,
}

#[derive(Clone)]
pub struct WriteFileTool {
    ctx: ToolExecutionContext,
}

impl WriteFileTool {
    pub fn new(ctx: ToolExecutionContext) -> Self {
        Self { ctx }
    }
}

impl Tool for WriteFileTool {
    const NAME: &'static str = "write_file";
    type Args = WriteFileArgs;
    type Output = String;
    type Error = rig_core::tool::ToolExecutionError;

    fn description(&self) -> String {
        "Create or overwrite a file in the workspace (requires interactive approval).".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        schema_for_args::<Self::Args>()
    }

    fn annotations(&self) -> ToolAnnotations {
        destructive_annotations()
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        let path = resolve_scoped_path(&self.ctx.workspace_root, &args.path, false)?;
        let preview: String = args.content.chars().take(400).collect();
        request_gated_approval(
            &self.ctx,
            Self::NAME,
            &format!("Write {} bytes to `{}`", args.content.len(), args.path),
            Some(preview),
        )
        .await?;

        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| {
                WorkspaceToolError::Execution(format!(
                    "Failed to create parent dirs for '{}': {}",
                    args.path, e
                ))
            })?;
        }
        tokio::fs::write(&path, args.content.as_bytes())
            .await
            .map_err(|e| {
                WorkspaceToolError::Execution(format!("Failed to write '{}': {}", args.path, e))
            })?;

        Ok(format!(
            "Wrote {} bytes to {}",
            args.content.len(),
            args.path
        ))
    }
}

// ---------------------------------------------------------------------------
// edit_file (Gated)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, JsonSchema)]
pub struct EditFileArgs {
    /// Workspace-scoped path to edit.
    pub path: String,
    /// Exact text to replace.
    pub old_text: String,
    /// Replacement text.
    pub new_text: String,
    /// Replace all occurrences instead of requiring a unique match (defaults to false).
    pub replace_all: Option<bool>,
}

#[derive(Clone)]
pub struct EditFileTool {
    ctx: ToolExecutionContext,
}

impl EditFileTool {
    pub fn new(ctx: ToolExecutionContext) -> Self {
        Self { ctx }
    }
}

impl Tool for EditFileTool {
    const NAME: &'static str = "edit_file";
    type Args = EditFileArgs;
    type Output = String;
    type Error = rig_core::tool::ToolExecutionError;

    fn description(&self) -> String {
        "Replace exact text in an existing workspace file (requires interactive approval)."
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        schema_for_args::<Self::Args>()
    }

    fn annotations(&self) -> ToolAnnotations {
        destructive_annotations()
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        if args.old_text.is_empty() {
            return Err(
                WorkspaceToolError::InvalidPath("old_text cannot be empty".to_string()).into(),
            );
        }
        let path = resolve_scoped_path(&self.ctx.workspace_root, &args.path, true)?;
        let original = tokio::fs::read_to_string(&path).await.map_err(|e| {
            WorkspaceToolError::Execution(format!("Failed to read '{}': {}", args.path, e))
        })?;

        let count = original.matches(&args.old_text).count();
        if count == 0 {
            return Err(WorkspaceToolError::Execution(format!(
                "old_text not found in '{}'",
                args.path
            ))
            .into());
        }
        let replace_all = args.replace_all.unwrap_or(false);
        if !replace_all && count > 1 {
            return Err(WorkspaceToolError::Execution(format!(
                "old_text matched {} times in '{}'; provide more context or set replace_all=true",
                count, args.path
            ))
            .into());
        }

        let details = format!(
            "- {}\n+ {}",
            args.old_text.chars().take(200).collect::<String>(),
            args.new_text.chars().take(200).collect::<String>()
        );
        request_gated_approval(
            &self.ctx,
            Self::NAME,
            &format!(
                "Edit `{}` ({} replacement(s))",
                args.path,
                if replace_all { count } else { 1 }
            ),
            Some(details),
        )
        .await?;

        let updated = if replace_all {
            original.replace(&args.old_text, &args.new_text)
        } else {
            original.replacen(&args.old_text, &args.new_text, 1)
        };
        tokio::fs::write(&path, updated.as_bytes())
            .await
            .map_err(|e| {
                WorkspaceToolError::Execution(format!("Failed to write '{}': {}", args.path, e))
            })?;

        Ok(format!(
            "Edited '{}' ({} replacement(s))",
            args.path,
            if replace_all { count } else { 1 }
        ))
    }
}

// ---------------------------------------------------------------------------
// workspace_organise (Gated)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FileMove {
    /// Source path relative to workspace root.
    pub from: String,
    /// Destination path relative to workspace root.
    pub to: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WorkspaceOrganiseArgs {
    /// List of file moves to perform inside the workspace.
    pub moves: Vec<FileMove>,
    /// If true, validate paths and return a dry-run preview without moving files.
    pub dry_run: Option<bool>,
}

#[derive(Clone)]
pub struct WorkspaceOrganiseTool {
    ctx: ToolExecutionContext,
}

impl WorkspaceOrganiseTool {
    pub fn new(ctx: ToolExecutionContext) -> Self {
        Self { ctx }
    }
}

impl Tool for WorkspaceOrganiseTool {
    const NAME: &'static str = "workspace_organise";
    type Args = WorkspaceOrganiseArgs;
    type Output = String;
    type Error = rig_core::tool::ToolExecutionError;

    fn description(&self) -> String {
        "Reorganize files within the workspace by moving them to new paths (supports dry_run preview; requires interactive approval to apply)."
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        schema_for_args::<Self::Args>()
    }

    fn annotations(&self) -> ToolAnnotations {
        destructive_annotations()
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        if args.moves.is_empty() {
            return Err(
                WorkspaceToolError::InvalidPath("moves list cannot be empty".to_string()).into(),
            );
        }
        if args.moves.len() > 50 {
            return Err(WorkspaceToolError::InvalidPath(
                "At most 50 file moves per workspace_organise call".to_string(),
            )
            .into());
        }

        let mut resolved = Vec::with_capacity(args.moves.len());
        let mut preview_lines = Vec::with_capacity(args.moves.len());
        for mv in &args.moves {
            let src = resolve_scoped_path(&self.ctx.workspace_root, &mv.from, true)?;
            let dst = resolve_scoped_path(&self.ctx.workspace_root, &mv.to, false)?;
            preview_lines.push(format!("`{}` -> `{}`", mv.from, mv.to));
            resolved.push((src, dst));
        }

        let plan = preview_lines.join("\n");
        if args.dry_run.unwrap_or(false) {
            return Ok(format!(
                "Dry-run preview ({} move(s)):\n{}",
                resolved.len(),
                plan
            ));
        }

        request_gated_approval(
            &self.ctx,
            Self::NAME,
            &format!("Organise {} file(s) in workspace", resolved.len()),
            Some(plan.clone()),
        )
        .await?;

        for (src, dst) in &resolved {
            if let Some(parent) = dst.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|e| {
                    WorkspaceToolError::Execution(format!(
                        "Failed to create parent dir '{}': {}",
                        parent.display(),
                        e
                    ))
                })?;
            }
            tokio::fs::rename(src, dst).await.map_err(|e| {
                WorkspaceToolError::Execution(format!(
                    "Failed to move '{}' -> '{}': {}",
                    src.display(),
                    dst.display(),
                    e
                ))
            })?;
        }

        Ok(format!("Organised {} file(s):\n{}", resolved.len(), plan))
    }
}

// ---------------------------------------------------------------------------
// copy_file (Gated)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CopyFileArgs {
    /// Existing source file path inside the workspace.
    pub from: String,
    /// Destination file path inside the workspace.
    pub to: String,
}

#[derive(Clone)]
pub struct CopyFileTool {
    ctx: ToolExecutionContext,
}

impl CopyFileTool {
    pub fn new(ctx: ToolExecutionContext) -> Self {
        Self { ctx }
    }
}

impl Tool for CopyFileTool {
    const NAME: &'static str = "copy_file";
    type Args = CopyFileArgs;
    type Output = String;
    type Error = rig_core::tool::ToolExecutionError;

    fn description(&self) -> String {
        "Copy a file inside the workspace from `from` to `to` (creates parent dirs; requires interactive approval)."
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        schema_for_args::<Self::Args>()
    }

    fn annotations(&self) -> ToolAnnotations {
        destructive_annotations()
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        let src = resolve_scoped_path(&self.ctx.workspace_root, &args.from, true)?;
        if !src.is_file() {
            return Err(WorkspaceToolError::InvalidPath(format!(
                "Source '{}' is not a regular file",
                args.from
            ))
            .into());
        }
        let dst = resolve_scoped_path(&self.ctx.workspace_root, &args.to, false)?;

        request_gated_approval(
            &self.ctx,
            Self::NAME,
            &format!("Copy `{}` -> `{}`", args.from, args.to),
            None,
        )
        .await?;

        if let Some(parent) = dst.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| {
                WorkspaceToolError::Execution(format!(
                    "Failed to create parent dir '{}': {}",
                    parent.display(),
                    e
                ))
            })?;
        }
        let bytes = tokio::fs::copy(&src, &dst).await.map_err(|e| {
            WorkspaceToolError::Execution(format!(
                "Failed to copy '{}' -> '{}': {}",
                args.from, args.to, e
            ))
        })?;

        Ok(format!(
            "Copied `{}` -> `{}` ({} bytes)",
            args.from, args.to, bytes
        ))
    }
}

// ---------------------------------------------------------------------------
// delete_file (Gated)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DeleteFileArgs {
    /// Path to a file (or directory when recursive=true) inside the workspace to delete.
    pub path: String,
    /// Allow deleting non-empty directories recursively (default: false).
    pub recursive: Option<bool>,
}

#[derive(Clone)]
pub struct DeleteFileTool {
    ctx: ToolExecutionContext,
}

impl DeleteFileTool {
    pub fn new(ctx: ToolExecutionContext) -> Self {
        Self { ctx }
    }
}

impl Tool for DeleteFileTool {
    const NAME: &'static str = "delete_file";
    type Args = DeleteFileArgs;
    type Output = String;
    type Error = rig_core::tool::ToolExecutionError;

    fn description(&self) -> String {
        "Delete a file (or directory when recursive=true) inside the workspace (requires interactive approval)."
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        schema_for_args::<Self::Args>()
    }

    fn annotations(&self) -> ToolAnnotations {
        destructive_annotations()
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        let target = resolve_scoped_path(&self.ctx.workspace_root, &args.path, true)?;
        let canonical_root = std::fs::canonicalize(&self.ctx.workspace_root).map_err(|e| {
            WorkspaceToolError::Execution(format!("Workspace root inaccessible: {}", e))
        })?;
        if target == canonical_root {
            return Err(WorkspaceToolError::Denied(
                "Refusing to delete the workspace root directory".to_string(),
            )
            .into());
        }

        request_gated_approval(
            &self.ctx,
            Self::NAME,
            &format!(
                "Delete `{}`{}",
                args.path,
                if args.recursive.unwrap_or(false) {
                    " (recursive)"
                } else {
                    ""
                }
            ),
            None,
        )
        .await?;

        if target.is_dir() {
            if args.recursive.unwrap_or(false) {
                tokio::fs::remove_dir_all(&target).await.map_err(|e| {
                    WorkspaceToolError::Execution(format!(
                        "Failed to delete directory '{}': {}",
                        args.path, e
                    ))
                })?;
            } else {
                tokio::fs::remove_dir(&target).await.map_err(|e| {
                    WorkspaceToolError::Execution(format!(
                        "Failed to remove empty directory '{}': {}",
                        args.path, e
                    ))
                })?;
            }
        } else {
            tokio::fs::remove_file(&target).await.map_err(|e| {
                WorkspaceToolError::Execution(format!(
                    "Failed to delete file '{}': {}",
                    args.path, e
                ))
            })?;
        }

        Ok(format!("Deleted `{}`", args.path))
    }
}

// ---------------------------------------------------------------------------
// send_file (Discord attachment upload, < 20 MiB)
// ---------------------------------------------------------------------------

const MAX_SEND_FILE_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SendFileArgs {
    /// Path to the local file to upload to the current Discord channel (must be < 20 MiB).
    pub path: String,
    /// Optional short message or caption to send with the file.
    pub message: Option<String>,
}

#[derive(Clone)]
pub struct SendFileTool {
    ctx: ToolExecutionContext,
}

impl SendFileTool {
    pub fn new(ctx: ToolExecutionContext) -> Self {
        Self { ctx }
    }
}

impl Tool for SendFileTool {
    const NAME: &'static str = "send_file";

    type Error = rig_core::tool::ToolExecutionError;
    type Args = SendFileArgs;
    type Output = String;

    fn description(&self) -> String {
        "Upload a local file (under 20 MiB) directly into the current Discord channel as an attachment."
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
        let http = self.ctx.http.as_ref().ok_or_else(|| {
            WorkspaceToolError::Execution(
                "Discord HTTP client is unavailable in this context".to_string(),
            )
        })?;

        let resolved = match resolve_scoped_path(&self.ctx.workspace_root, &args.path, true) {
            Ok(p) => p,
            Err(err) => {
                // Also allow files under /tmp for generated outputs/plots.
                let candidate = Path::new(args.path.trim());
                if candidate.is_absolute() && candidate.starts_with("/tmp") {
                    tokio::fs::canonicalize(candidate).await.map_err(|e| {
                        WorkspaceToolError::InvalidPath(format!(
                            "Cannot access `{}`: {e}",
                            args.path
                        ))
                    })?
                } else {
                    return Err(err.into());
                }
            }
        };

        let meta = tokio::fs::metadata(&resolved).await.map_err(|e| {
            WorkspaceToolError::Execution(format!("Failed to stat `{}`: {e}", resolved.display()))
        })?;
        if meta.is_dir() {
            return Err(WorkspaceToolError::InvalidPath(format!(
                "`{}` is a directory, not a file",
                args.path
            ))
            .into());
        }
        let size = meta.len();
        if size > MAX_SEND_FILE_BYTES {
            return Err(WorkspaceToolError::InvalidPath(format!(
                "File `{}` is {} bytes, which exceeds the 20 MiB Discord upload limit ({} bytes)",
                args.path, size, MAX_SEND_FILE_BYTES
            ))
            .into());
        }

        let attachment = serenity::all::CreateAttachment::path(&resolved)
            .await
            .map_err(|e| {
                WorkspaceToolError::Execution(format!(
                    "Failed to prepare attachment `{}`: {e}",
                    resolved.display()
                ))
            })?;

        let mut msg = serenity::all::CreateMessage::new().add_file(attachment);
        if let Some(caption) = args
            .message
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let clipped: String = caption.chars().take(1950).collect();
            msg = msg.content(clipped);
        }

        serenity::model::id::ChannelId::new(self.ctx.channel_id)
            .send_message(http, msg)
            .await
            .map_err(|e| {
                WorkspaceToolError::Execution(format!("Failed to upload file to Discord: {e}"))
            })?;

        Ok(format!(
            "Uploaded `{}` ({} bytes) to Discord channel <#{}>.",
            resolved.display(),
            size,
            self.ctx.channel_id
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tools::ApprovalHook;
    use crate::bridge::{ApprovalDecision, ApprovalRequest};
    use crate::db::DbStore;
    use std::sync::Arc;
    use tempfile::TempDir;

    struct AlwaysApprove(bool);

    #[async_trait::async_trait]
    impl ApprovalHook for AlwaysApprove {
        async fn request_approval(&self, _req: &ApprovalRequest) -> ApprovalDecision {
            if self.0 {
                ApprovalDecision::Approved { resolved_by: 1 }
            } else {
                ApprovalDecision::Denied {
                    resolved_by: 1,
                    reason: Some("denied".to_string()),
                }
            }
        }
    }

    #[tokio::test]
    async fn test_safe_fs_tools_read_list_grep() {
        let tmp = TempDir::new().unwrap();
        std::fs::write(
            tmp.path().join("a.rs"),
            "fn main() {\n    println!(\"hello\");\n}\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("sub")).unwrap();
        std::fs::write(tmp.path().join("sub/b.txt"), "hello world").unwrap();

        let db = DbStore::open_in_memory().unwrap();
        let ctx = ToolExecutionContext::new(tmp.path(), 1, db);
        let mut tc = ToolContext::new();

        let read_out = ReadFileTool::new(ctx.clone())
            .call(
                &mut tc,
                ReadFileArgs {
                    path: "a.rs".to_string(),
                    start_line: Some(1),
                    end_line: Some(2),
                },
            )
            .await
            .unwrap();
        assert!(read_out.contains("fn main()"));
        assert!(!read_out.contains("}\n"));

        let list_out = ListDirTool::new(ctx.clone())
            .call(
                &mut tc,
                ListDirArgs {
                    path: None,
                    max_depth: Some(2),
                },
            )
            .await
            .unwrap();
        assert!(list_out.contains("a.rs"));
        assert!(list_out.contains("sub/b.txt"));

        let grep_out = GrepTool::new(ctx)
            .call(
                &mut tc,
                GrepArgs {
                    pattern: "hello".to_string(),
                    path: None,
                    case_insensitive: Some(false),
                    max_results: None,
                },
            )
            .await
            .unwrap();
        assert!(grep_out.contains("a.rs:2:"));
        assert!(grep_out.contains("sub/b.txt:1:"));
    }

    #[tokio::test]
    async fn test_gated_write_and_edit_respect_approval() {
        let tmp = TempDir::new().unwrap();
        let db = DbStore::open_in_memory().unwrap();
        let mut tc = ToolContext::new();

        let denied_ctx = ToolExecutionContext::new(tmp.path(), 1, db.clone())
            .with_approval_hook(Arc::new(AlwaysApprove(false)));
        let err = WriteFileTool::new(denied_ctx)
            .call(
                &mut tc,
                WriteFileArgs {
                    path: "test.txt".to_string(),
                    content: "abc".to_string(),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind(), rig_core::tool::ToolErrorKind::PermissionDenied);
        assert!(err.model_feedback().is_some_and(|m| m.contains("denied")));
        assert!(!tmp.path().join("test.txt").exists());

        let approved_ctx = ToolExecutionContext::new(tmp.path(), 1, db)
            .with_approval_hook(Arc::new(AlwaysApprove(true)));
        WriteFileTool::new(approved_ctx.clone())
            .call(
                &mut tc,
                WriteFileArgs {
                    path: "test.txt".to_string(),
                    content: "hello world".to_string(),
                },
            )
            .await
            .unwrap();
        EditFileTool::new(approved_ctx.clone())
            .call(
                &mut tc,
                EditFileArgs {
                    path: "test.txt".to_string(),
                    old_text: "world".to_string(),
                    new_text: "rust".to_string(),
                    replace_all: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("test.txt")).unwrap(),
            "hello rust"
        );

        CopyFileTool::new(approved_ctx.clone())
            .call(
                &mut tc,
                CopyFileArgs {
                    from: "test.txt".to_string(),
                    to: "nested/test_copy.txt".to_string(),
                },
            )
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("nested/test_copy.txt")).unwrap(),
            "hello rust"
        );

        DeleteFileTool::new(approved_ctx)
            .call(
                &mut tc,
                DeleteFileArgs {
                    path: "test.txt".to_string(),
                    recursive: None,
                },
            )
            .await
            .unwrap();
        assert!(!tmp.path().join("test.txt").exists());
    }
}
