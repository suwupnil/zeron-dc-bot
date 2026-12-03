use crate::db::DbStore;
use crate::error::BotResult;
use crate::state::AppState;
use serenity::all::{Channel, ChannelId, ChannelType, Context, EditChannel};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use tracing::{info, warn};

// Built-in skills list
pub const DEFAULT_SKILLS: &[&str] = &[
    "cloudflare",
    "hyperframes-cli",
    "reddit-automation",
    "vercel-react-best-practices",
    "code-refactoring",
    "unit-testing",
    "security-audit",
    "git-workflow",
    "doc-gen",
];

/// Collect available skills and MCP servers from installed filesystem paths
pub async fn get_available_skills_and_mcp(_state: &AppState) -> (Vec<String>, Vec<String>) {
    let mut skills_set = BTreeSet::new();
    let mut mcp_set = BTreeSet::new();

    // 1. Built-in standard skills
    for s in DEFAULT_SKILLS {
        skills_set.insert(s.to_string());
    }

    // 2. Discover local filesystem skills
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    let possible_skill_dirs = [
        format!("{}/.gemini/antigravity-cli/builtin/skills", home),
        format!("{}/.gemini/config/skills", home),
        format!("{}/.hermes/hermes-agent/skills", home),
        format!("{}/.sidnorez/skills", home),
        format!("{}/.config/skills", home),
        format!("{}/.codex/skills", home),
        "./skills".to_string(),
    ];

    for dir in &possible_skill_dirs {
        scan_skills_recursive(Path::new(dir), &mut skills_set, 0, 3);
    }

    // 3. Always include the embedded Discord Control MCP server
    mcp_set.insert("discord-control".to_string());

    // 4. Discover MCP server configuration files (.mcp.json, mcp_config.json)
    discover_mcps_from_filesystem(&home, &mut mcp_set);

    (
        skills_set.into_iter().collect(),
        mcp_set.into_iter().collect(),
    )
}

fn candidate_skill_dirs(home: &str) -> Vec<String> {
    vec![
        format!("{}/.gemini/antigravity-cli/builtin/skills", home),
        format!("{}/.gemini/config/skills", home),
        format!("{}/.hermes/hermes-agent/skills", home),
        format!("{}/.sidnorez/skills", home),
        format!("{}/.config/skills", home),
        format!("{}/.codex/skills", home),
        "./skills".to_string(),
    ]
}

fn find_skill_file(dir: &Path) -> Option<PathBuf> {
    for name in ["SKILL.md", "skill.md", "skills.md"] {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn collect_skill_files_recursive(
    dir: &Path,
    found: &mut BTreeMap<String, PathBuf>,
    depth: usize,
    max_depth: usize,
) {
    if depth > max_depth || !dir.exists() || !dir.is_dir() {
        return;
    }

    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let sub_path = entry.path();
            if sub_path.is_dir() {
                if let Some(skill_file) = find_skill_file(&sub_path) {
                    found.entry(name).or_insert(skill_file);
                } else {
                    collect_skill_files_recursive(&sub_path, found, depth + 1, max_depth);
                }
            }
        }
    }
}

fn extract_skill_summary(content: &str) -> (String, String) {
    let trimmed = content.trim();
    let mut description = String::new();

    if let Some(rest) = trimmed.strip_prefix("---") {
        if let Some(end_idx) = rest.find("\n---") {
            let frontmatter = &rest[..end_idx];
            for line in frontmatter.lines() {
                let l = line.trim();
                if let Some(val) = l.strip_prefix("description:") {
                    description = val.trim().trim_matches('"').trim_matches('\'').to_string();
                    break;
                }
            }
        }
    }

    if description.is_empty() {
        for line in trimmed.lines() {
            let l = line.trim();
            if l.is_empty() || l == "---" || l.starts_with('#') {
                continue;
            }
            description = l.chars().take(180).collect();
            break;
        }
    }

    let preview: String = trimmed.chars().take(500).collect();
    (description, preview)
}

/// Scan local skill directories and upsert `SKILL.md` metadata into SQLite FTS5.
pub async fn sync_skills_to_db(db: &DbStore) -> BotResult<usize> {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    let dirs = candidate_skill_dirs(&home);
    let mut found = BTreeMap::new();
    for dir in &dirs {
        collect_skill_files_recursive(Path::new(dir), &mut found, 0, 3);
    }

    let mut count = 0usize;
    for (name, path) in found {
        if let Ok(content) = tokio::fs::read_to_string(&path).await {
            let (description, preview) = extract_skill_summary(&content);
            let path_str = path.to_string_lossy().to_string();
            if db
                .upsert_skill(&name, &path_str, &description, &preview, "filesystem")
                .await
                .is_ok()
            {
                count += 1;
            }
        }
    }
    Ok(count)
}

fn scan_skills_recursive(
    dir: &Path,
    skills: &mut BTreeSet<String>,
    depth: usize,
    max_depth: usize,
) {
    if depth > max_depth || !dir.exists() || !dir.is_dir() {
        return;
    }

    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let sub_path = entry.path();
            if sub_path.is_dir() {
                if find_skill_file(&sub_path).is_some() {
                    skills.insert(name);
                } else {
                    scan_skills_recursive(&sub_path, skills, depth + 1, max_depth);
                }
            }
        }
    }
}

fn discover_mcps_from_filesystem(home: &str, mcps: &mut BTreeSet<String>) {
    // 1. Check ~/.gemini/config/mcp_config.json
    let gemini_mcp = Path::new(home).join(".gemini/config/mcp_config.json");
    if let Ok(content) = std::fs::read_to_string(&gemini_mcp) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
            if let Some(servers) = val.get("mcpServers").and_then(|s| s.as_object()) {
                for key in servers.keys() {
                    mcps.insert(key.clone());
                }
            }
        }
    }

    // 2. Check ~/.codex/.tmp/plugins/plugins/*/.mcp.json
    let codex_plugins = Path::new(home).join(".codex/.tmp/plugins/plugins");
    if codex_plugins.exists() && codex_plugins.is_dir() {
        if let Ok(entries) = std::fs::read_dir(codex_plugins) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() && p.join(".mcp.json").exists() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    mcps.insert(name);
                }
            }
        }
    }
}

/// Update Discord channel topic according to specifications:
/// - First line is always the current model in bold (`**Model: ...**`)
/// - For `/spawn` sessions: followed by available Skills and MCP servers
/// - For `@` tag sessions: only the bold model line
pub async fn update_channel_topic(
    ctx: &Context,
    channel_id: u64,
    state: &AppState,
) -> BotResult<()> {
    let session = match state.get_session(channel_id).await {
        Some(s) if !s.is_closed => s,
        _ => return Ok(()),
    };

    // Discord threads do not have channel topics
    match ctx.http.get_channel(ChannelId::new(channel_id)).await {
        Ok(Channel::Guild(gc)) => {
            if matches!(
                gc.kind,
                ChannelType::PublicThread | ChannelType::PrivateThread | ChannelType::NewsThread
            ) {
                return Ok(());
            }
        }
        _ => return Ok(()),
    };

    let model_name = session
        .model
        .clone()
        .or_else(|| state.config.default_model.clone())
        .unwrap_or_else(|| "default".to_string());

    let effort_name = session.effort.as_deref().unwrap_or("default");

    let raw_topic = if session.origin == crate::state::SessionOrigin::Spawn
        && !session.project_dir.trim().is_empty()
    {
        format!(
            "{}.{} | {}",
            model_name,
            effort_name,
            session.project_dir.trim()
        )
    } else {
        format!("{}.{}", model_name, effort_name)
    };
    let topic_content: String = raw_topic.chars().take(1024).collect();

    info!(
        "Updating topic for channel {} (origin: {:?}): {}",
        channel_id, session.origin, topic_content
    );

    let edit = EditChannel::new().topic(topic_content);
    if let Err(e) = ChannelId::new(channel_id).edit(&ctx.http, edit).await {
        warn!(
            "Failed to update channel topic for channel {}: {} (check bot Manage Channels permissions)",
            channel_id, e
        );
    }

    Ok(())
}

/// Clear/empty the channel topic when a session is closed or unlinked
pub async fn clear_channel_topic(ctx: &Context, channel_id: u64) -> BotResult<()> {
    match ctx.http.get_channel(ChannelId::new(channel_id)).await {
        Ok(Channel::Guild(gc)) => {
            if matches!(
                gc.kind,
                ChannelType::PublicThread | ChannelType::PrivateThread | ChannelType::NewsThread
            ) {
                return Ok(());
            }
        }
        _ => return Ok(()),
    };

    info!("Clearing topic for closed channel {}", channel_id);
    let edit = EditChannel::new().topic("");
    if let Err(e) = ChannelId::new(channel_id).edit(&ctx.http, edit).await {
        warn!(
            "Failed to clear channel topic for channel {}: {} (check bot Manage Channels permissions)",
            channel_id, e
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_extract_skill_summary_frontmatter_and_fallback() {
        let with_fm = "---\nname: demo\ndescription: \"Build awesome apps\"\n---\n# Heading\nBody";
        let (desc, preview) = extract_skill_summary(with_fm);
        assert_eq!(desc, "Build awesome apps");
        assert!(preview.contains("# Heading"));

        let no_fm = "# Title\n\nHelpful standalone skill line.";
        let (desc2, _) = extract_skill_summary(no_fm);
        assert_eq!(desc2, "Helpful standalone skill line.");
    }

    #[test]
    fn test_collect_skill_files_follows_symlinks() {
        let dir = tempdir().unwrap();
        let target_dir = dir.path().join("library/my-skill");
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::write(
            target_dir.join("SKILL.md"),
            "---\ndescription: Linked\n---\n",
        )
        .unwrap();

        let skills_root = dir.path().join("skills");
        std::fs::create_dir_all(&skills_root).unwrap();

        #[cfg(unix)]
        std::os::unix::fs::symlink(&target_dir, skills_root.join("my-skill")).unwrap();
        #[cfg(not(unix))]
        std::fs::write(
            skills_root.join("my-skill/SKILL.md"),
            "---\ndescription: Linked\n---\n",
        )
        .unwrap();

        let mut found = BTreeMap::new();
        collect_skill_files_recursive(&skills_root, &mut found, 0, 2);
        assert!(found.contains_key("my-skill"));
    }
}
