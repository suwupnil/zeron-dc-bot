use crate::db::{current_timestamp_u64, DbStore};
use crate::error::{BotError, BotResult};
use crate::github::GitHubClient;
use async_trait::async_trait;
use rusqlite::{params, Row};
use serde::{Deserialize, Serialize};
use serenity::all::{
    ChannelId, ChannelType, CreateChannel, CreateForumPost, CreateMessage, ForumTag, GuildId,
};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tracing::{info, warn};

/// Discord enforces a hard limit of 50 channels per category.
pub const MAX_CHANNELS_PER_CATEGORY: usize = 50;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitHubSyncItem {
    pub repo: String,
    pub kind: String,
    pub external_id: String,
    pub title: String,
    pub state: String,
    pub url: String,
    pub payload_json: String,
    pub synced_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitHubSyncSummary {
    pub repo: String,
    pub prs: usize,
    pub issues: usize,
    pub workflows: usize,
    pub synced_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitHubSyncRepoSummary {
    pub repo: String,
    pub prs: usize,
    pub issues: usize,
    pub workflows: usize,
    pub last_synced_at: u64,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RepoSyncMode {
    #[default]
    #[serde(alias = "text", alias = "text_channel")]
    TextChannel,
    #[serde(alias = "forum", alias = "forum_channel")]
    ForumChannel,
}

impl RepoSyncMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::TextChannel => "text_channel",
            Self::ForumChannel => "forum_channel",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscordSyncRequest {
    pub guild_id: u64,
    pub repos: Vec<String>,
    #[serde(default)]
    pub mode: RepoSyncMode,
    #[serde(default)]
    pub category_name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscordSyncResult {
    pub guild_id: u64,
    pub mode: String,
    pub created_categories: Vec<String>,
    pub created_channels: Vec<String>,
    pub reused_channels: Vec<String>,
    pub synced_items: usize,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingDiscordChannel {
    pub id: u64,
    pub name: String,
    pub kind: ChannelType,
    pub parent_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryPlan {
    pub category_name: String,
    pub existing_category_id: Option<u64>,
    pub repos: Vec<String>,
}

fn row_to_sync_item(row: &Row<'_>) -> rusqlite::Result<GitHubSyncItem> {
    let synced_at: i64 = row.get("synced_at")?;
    Ok(GitHubSyncItem {
        repo: row.get("repo")?,
        kind: row.get("kind")?,
        external_id: row.get("external_id")?,
        title: row.get("title")?,
        state: row.get("state")?,
        url: row.get("url")?,
        payload_json: row.get("payload_json")?,
        synced_at: synced_at as u64,
    })
}

/// Sync open PRs, open issues, and recent workflow runs for `repo_slug` into SQLite `github_sync_state`.
pub async fn sync_repo_to_db(
    github: &GitHubClient,
    db: &DbStore,
    repo_slug: &str,
) -> BotResult<GitHubSyncSummary> {
    let now = current_timestamp_u64();
    let mut records: Vec<GitHubSyncItem> = Vec::new();

    let prs = github.list_open_prs(repo_slug, 50).await?;
    let pr_count = prs.len();
    for pr in prs {
        let external_id = pr.number.to_string();
        let title = pr
            .title
            .clone()
            .unwrap_or_else(|| format!("PR #{}", pr.number));
        let state = pr
            .state
            .as_ref()
            .map(|s| format!("{:?}", s).to_lowercase())
            .unwrap_or_else(|| "open".to_string());
        let url = pr
            .html_url
            .as_ref()
            .map(|u| u.to_string())
            .unwrap_or_default();
        let payload_json = serde_json::to_string(&pr).unwrap_or_else(|_| "{}".to_string());
        records.push(GitHubSyncItem {
            repo: repo_slug.to_string(),
            kind: "pr".to_string(),
            external_id,
            title,
            state,
            url,
            payload_json,
            synced_at: now,
        });
    }

    let issues = github.list_open_issues(repo_slug, 50).await?;
    let issue_count = issues.len();
    for issue in issues {
        let external_id = issue.number.to_string();
        let title = issue.title.clone();
        let state = format!("{:?}", issue.state).to_lowercase();
        let url = issue.html_url.to_string();
        let payload_json = serde_json::to_string(&issue).unwrap_or_else(|_| "{}".to_string());
        records.push(GitHubSyncItem {
            repo: repo_slug.to_string(),
            kind: "issue".to_string(),
            external_id,
            title,
            state,
            url,
            payload_json,
            synced_at: now,
        });
    }

    let runs = github.list_workflow_runs(repo_slug, 25).await?;
    let workflow_count = runs.len();
    for run in runs {
        let external_id = run.id.0.to_string();
        let title = run.name.clone();
        let state = run
            .conclusion
            .clone()
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| run.status.clone());
        let url = run.html_url.to_string();
        let payload_json = serde_json::to_string(&run).unwrap_or_else(|_| "{}".to_string());
        records.push(GitHubSyncItem {
            repo: repo_slug.to_string(),
            kind: "workflow".to_string(),
            external_id,
            title,
            state,
            url,
            payload_json,
            synced_at: now,
        });
    }

    let repo_owned = repo_slug.to_string();
    db.with_conn(move |conn| {
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM github_sync_state WHERE repo = ?1",
            params![repo_owned],
        )?;
        for item in &records {
            tx.execute(
                "
                INSERT INTO github_sync_state (
                    repo, kind, external_id, title, state, url, payload_json, synced_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                ON CONFLICT(repo, kind, external_id) DO UPDATE SET
                    title = excluded.title,
                    state = excluded.state,
                    url = excluded.url,
                    payload_json = excluded.payload_json,
                    synced_at = excluded.synced_at
                ",
                params![
                    item.repo,
                    item.kind,
                    item.external_id,
                    item.title,
                    item.state,
                    item.url,
                    item.payload_json,
                    item.synced_at as i64,
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    })
    .await?;

    info!(
        "Synced GitHub repo {} (prs={}, issues={}, workflows={})",
        repo_slug, pr_count, issue_count, workflow_count
    );

    Ok(GitHubSyncSummary {
        repo: repo_slug.to_string(),
        prs: pr_count,
        issues: issue_count,
        workflows: workflow_count,
        synced_at: now,
    })
}

/// List synced items for a repository (or all repositories when `repo` is `None`).
pub async fn list_synced_items(
    db: &DbStore,
    repo: Option<&str>,
    limit: u32,
) -> BotResult<Vec<GitHubSyncItem>> {
    let repo = repo.map(ToOwned::to_owned);
    db.with_conn(move |conn| {
        let mut out = Vec::new();
        if let Some(r) = repo {
            let mut stmt = conn.prepare(
                "SELECT repo, kind, external_id, title, state, url, payload_json, synced_at
                 FROM github_sync_state
                 WHERE repo = ?1
                 ORDER BY synced_at DESC, kind ASC, external_id DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![r, limit as i64], row_to_sync_item)?;
            for row in rows {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT repo, kind, external_id, title, state, url, payload_json, synced_at
                 FROM github_sync_state
                 ORDER BY synced_at DESC, repo ASC, kind ASC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit as i64], row_to_sync_item)?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    })
    .await
}

/// Aggregate synced item counts per repository from `github_sync_state`.
pub async fn list_synced_repos_summary(db: &DbStore) -> BotResult<Vec<GitHubSyncRepoSummary>> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT
                repo,
                SUM(CASE WHEN kind = 'pr' THEN 1 ELSE 0 END) AS prs,
                SUM(CASE WHEN kind = 'issue' THEN 1 ELSE 0 END) AS issues,
                SUM(CASE WHEN kind = 'workflow' THEN 1 ELSE 0 END) AS workflows,
                MAX(synced_at) AS last_synced_at
             FROM github_sync_state
             GROUP BY repo
             ORDER BY last_synced_at DESC, repo ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let prs: i64 = r.get(1)?;
            let issues: i64 = r.get(2)?;
            let workflows: i64 = r.get(3)?;
            let last_synced_at: i64 = r.get(4)?;
            Ok(GitHubSyncRepoSummary {
                repo: r.get(0)?,
                prs: prs.max(0) as usize,
                issues: issues.max(0) as usize,
                workflows: workflows.max(0) as usize,
                last_synced_at: last_synced_at.max(0) as u64,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    })
    .await
}

/// Sanitize a `owner/repo` slug into a valid Discord channel name (lowercase, `a-z0-9-_`, max 100 chars).
pub fn sanitize_channel_name(repo_slug: &str) -> String {
    let mut out = String::with_capacity(repo_slug.len().min(100));
    let mut prev_dash = false;
    for ch in repo_slug.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() || lower == '_' {
            out.push(lower);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 100 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "github-repo".to_string()
    } else {
        trimmed
    }
}

/// Partition new repository channels across existing and overflow categories so no
/// Discord category ever exceeds `MAX_CHANNELS_PER_CATEGORY` (50) channels.
pub fn plan_category_assignments(
    existing_channels: &[ExistingDiscordChannel],
    repos_needing_new_channel: &[String],
    base_category_name: &str,
) -> Vec<CategoryPlan> {
    if repos_needing_new_channel.is_empty() {
        return Vec::new();
    }

    let base = if base_category_name.trim().is_empty() {
        "GitHub"
    } else {
        base_category_name.trim()
    };

    let mut children_count: HashMap<u64, usize> = HashMap::new();
    for ch in existing_channels {
        if ch.kind != ChannelType::Category {
            if let Some(pid) = ch.parent_id {
                *children_count.entry(pid).or_insert(0) += 1;
            }
        }
    }

    let existing_categories: HashMap<String, u64> = existing_channels
        .iter()
        .filter(|ch| ch.kind == ChannelType::Category)
        .map(|ch| (ch.name.to_lowercase(), ch.id))
        .collect();

    let mut plans: Vec<CategoryPlan> = Vec::new();
    let mut remaining: Vec<String> = repos_needing_new_channel.to_vec();
    let mut shard_index: usize = 1;

    while !remaining.is_empty() {
        let cat_name = if shard_index == 1 {
            base.to_string()
        } else {
            format!("{} ({})", base, shard_index)
        };
        let existing_id = existing_categories.get(&cat_name.to_lowercase()).copied();
        let used = existing_id
            .and_then(|id| children_count.get(&id).copied())
            .unwrap_or(0);
        let available = MAX_CHANNELS_PER_CATEGORY.saturating_sub(used);

        if available > 0 {
            let take = available.min(remaining.len());
            let batch: Vec<String> = remaining.drain(..take).collect();
            plans.push(CategoryPlan {
                category_name: cat_name,
                existing_category_id: existing_id,
                repos: batch,
            });
        }

        shard_index += 1;
    }

    plans
}

/// Abstraction over Discord REST operations for syncing repositories to channels/forums.
#[async_trait]
pub trait DiscordSyncTransport: Send + Sync {
    async fn list_guild_channels(&self, guild_id: u64) -> BotResult<Vec<ExistingDiscordChannel>>;
    async fn create_category(&self, guild_id: u64, name: &str) -> BotResult<u64>;
    async fn create_text_channel(
        &self,
        guild_id: u64,
        category_id: u64,
        name: &str,
        topic: &str,
    ) -> BotResult<u64>;
    async fn create_forum_channel(
        &self,
        guild_id: u64,
        category_id: u64,
        name: &str,
        topic: &str,
        tags: &[String],
    ) -> BotResult<u64>;
    async fn post_text_message(&self, channel_id: u64, content: &str) -> BotResult<()>;
    async fn create_forum_post(&self, channel_id: u64, title: &str, content: &str)
        -> BotResult<()>;
}

/// Live `serenity::http::Http` implementation of `DiscordSyncTransport`.
pub struct SerenitySyncTransport {
    http: Arc<serenity::http::Http>,
}

impl SerenitySyncTransport {
    pub fn new(http: Arc<serenity::http::Http>) -> Self {
        Self { http }
    }
}

#[async_trait]
impl DiscordSyncTransport for SerenitySyncTransport {
    async fn list_guild_channels(&self, guild_id: u64) -> BotResult<Vec<ExistingDiscordChannel>> {
        let channels = GuildId::new(guild_id).channels(&self.http).await?;
        Ok(channels
            .into_iter()
            .map(|(id, ch)| ExistingDiscordChannel {
                id: id.get(),
                name: ch.name,
                kind: ch.kind,
                parent_id: ch.parent_id.map(|p| p.get()),
            })
            .collect())
    }

    async fn create_category(&self, guild_id: u64, name: &str) -> BotResult<u64> {
        let builder = CreateChannel::new(name).kind(ChannelType::Category);
        let created = GuildId::new(guild_id)
            .create_channel(&self.http, builder)
            .await?;
        Ok(created.id.get())
    }

    async fn create_text_channel(
        &self,
        guild_id: u64,
        category_id: u64,
        name: &str,
        topic: &str,
    ) -> BotResult<u64> {
        let builder = CreateChannel::new(name)
            .kind(ChannelType::Text)
            .category(ChannelId::new(category_id))
            .topic(topic);
        let created = GuildId::new(guild_id)
            .create_channel(&self.http, builder)
            .await?;
        Ok(created.id.get())
    }

    async fn create_forum_channel(
        &self,
        guild_id: u64,
        category_id: u64,
        name: &str,
        topic: &str,
        tags: &[String],
    ) -> BotResult<u64> {
        let forum_tags: Vec<ForumTag> = tags
            .iter()
            .take(20)
            .enumerate()
            .filter_map(|(idx, t)| {
                serde_json::from_value::<ForumTag>(serde_json::json!({
                    "id": (idx + 1).to_string(),
                    "name": t,
                    "moderated": false
                }))
                .ok()
            })
            .collect();
        let builder = CreateChannel::new(name)
            .kind(ChannelType::Forum)
            .category(ChannelId::new(category_id))
            .topic(topic)
            .available_tags(forum_tags);
        let created = GuildId::new(guild_id)
            .create_channel(&self.http, builder)
            .await?;
        Ok(created.id.get())
    }

    async fn post_text_message(&self, channel_id: u64, content: &str) -> BotResult<()> {
        ChannelId::new(channel_id).say(&self.http, content).await?;
        Ok(())
    }

    async fn create_forum_post(
        &self,
        channel_id: u64,
        title: &str,
        content: &str,
    ) -> BotResult<()> {
        let post = CreateForumPost::new(title, CreateMessage::new().content(content));
        ChannelId::new(channel_id)
            .create_forum_post(&self.http, post)
            .await?;
        Ok(())
    }
}

/// Sync selected GitHub repositories into Discord as either Text Channels or Forum Channels
/// with Tags, sharding across categories so Discord's 50-channel-per-category cap is respected.
pub async fn sync_repo_to_discord(
    transport: &dyn DiscordSyncTransport,
    db: &DbStore,
    req: &DiscordSyncRequest,
) -> BotResult<DiscordSyncResult> {
    if req.repos.is_empty() {
        return Err(BotError::GitHub(
            "At least one repository must be selected for Discord sync".to_string(),
        ));
    }

    let base_category = req
        .category_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("GitHub");

    let existing = transport.list_guild_channels(req.guild_id).await?;
    let target_kind = match req.mode {
        RepoSyncMode::TextChannel => ChannelType::Text,
        RepoSyncMode::ForumChannel => ChannelType::Forum,
    };

    let mut existing_by_name: HashMap<String, u64> = HashMap::new();
    for ch in &existing {
        if ch.kind == target_kind {
            existing_by_name.insert(ch.name.to_lowercase(), ch.id);
        }
    }

    let mut result = DiscordSyncResult {
        guild_id: req.guild_id,
        mode: req.mode.as_str().to_string(),
        ..Default::default()
    };

    let mut channel_ids_by_repo: BTreeMap<String, u64> = BTreeMap::new();
    let mut need_creation: Vec<String> = Vec::new();

    for repo in &req.repos {
        let ch_name = sanitize_channel_name(repo);
        if let Some(&id) = existing_by_name.get(&ch_name.to_lowercase()) {
            channel_ids_by_repo.insert(repo.clone(), id);
            result.reused_channels.push(ch_name);
        } else if !need_creation.contains(repo) {
            need_creation.push(repo.clone());
        }
    }

    let plans = plan_category_assignments(&existing, &need_creation, base_category);
    let default_forum_tags = vec![
        "pr".to_string(),
        "issue".to_string(),
        "workflow".to_string(),
        "open".to_string(),
        "failing".to_string(),
    ];

    for plan in plans {
        let cat_id = match plan.existing_category_id {
            Some(id) => id,
            None => {
                let id = transport
                    .create_category(req.guild_id, &plan.category_name)
                    .await?;
                result.created_categories.push(plan.category_name.clone());
                id
            }
        };

        for repo in plan.repos {
            let ch_name = sanitize_channel_name(&repo);
            let topic = format!("GitHub sync for {} ({})", repo, req.mode.as_str());
            let created_res = match req.mode {
                RepoSyncMode::TextChannel => {
                    transport
                        .create_text_channel(req.guild_id, cat_id, &ch_name, &topic)
                        .await
                }
                RepoSyncMode::ForumChannel => {
                    transport
                        .create_forum_channel(
                            req.guild_id,
                            cat_id,
                            &ch_name,
                            &topic,
                            &default_forum_tags,
                        )
                        .await
                }
            };

            match created_res {
                Ok(id) => {
                    channel_ids_by_repo.insert(repo, id);
                    result.created_channels.push(ch_name);
                }
                Err(e) => {
                    warn!("Failed to create Discord channel for {}: {}", repo, e);
                    result.errors.push(format!("{}: {}", repo, e));
                }
            }
        }
    }

    for (repo, channel_id) in channel_ids_by_repo {
        let items = list_synced_items(db, Some(&repo), 15).await?;
        if items.is_empty() {
            let summary = format!(
                "Synced repository `{}` (no open PRs, issues, or recent workflow runs cached yet).",
                repo
            );
            let post_res = match req.mode {
                RepoSyncMode::TextChannel => {
                    transport.post_text_message(channel_id, &summary).await
                }
                RepoSyncMode::ForumChannel => {
                    transport
                        .create_forum_post(channel_id, &format!("{} — Sync Status", repo), &summary)
                        .await
                }
            };
            if let Err(e) = post_res {
                result.errors.push(format!("{}: {}", repo, e));
            }
            continue;
        }

        match req.mode {
            RepoSyncMode::TextChannel => {
                let mut lines = vec![format!("**GitHub Sync — `{}`**", repo)];
                for item in items.iter().take(15) {
                    lines.push(format!(
                        "- `[{}]` **#{}** {} (`{}`) — <{}>",
                        item.kind.to_uppercase(),
                        item.external_id,
                        item.title,
                        item.state,
                        item.url
                    ));
                }
                let body = lines.join("\n");
                if let Err(e) = transport.post_text_message(channel_id, &body).await {
                    result.errors.push(format!("{}: {}", repo, e));
                } else {
                    result.synced_items += items.len();
                }
            }
            RepoSyncMode::ForumChannel => {
                for item in items.iter().take(10) {
                    let title = format!(
                        "[{}] #{} {}",
                        item.kind.to_uppercase(),
                        item.external_id,
                        item.title
                    );
                    let truncated_title: String = title.chars().take(95).collect();
                    let content = format!(
                        "**Repository:** `{}`\n**Type:** `{}`\n**State:** `{}`\n**URL:** {}",
                        item.repo, item.kind, item.state, item.url
                    );
                    if let Err(e) = transport
                        .create_forum_post(channel_id, &truncated_title, &content)
                        .await
                    {
                        result.errors.push(format!("{}: {}", repo, e));
                    } else {
                        result.synced_items += 1;
                    }
                }
            }
        }
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use axum::{Json, Router};
    use std::sync::Mutex;
    use tokio::net::TcpListener;

    struct MockDiscordTransport {
        existing: Mutex<Vec<ExistingDiscordChannel>>,
        created_categories: Mutex<Vec<(u64, String)>>,
        created_text: Mutex<Vec<(u64, String, String)>>,
        created_forums: Mutex<Vec<(u64, String, Vec<String>)>>,
        posted_messages: Mutex<Vec<(u64, String)>>,
        posted_forum_threads: Mutex<Vec<(u64, String, String)>>,
        next_id: Mutex<u64>,
    }

    impl MockDiscordTransport {
        fn new(existing: Vec<ExistingDiscordChannel>) -> Self {
            Self {
                existing: Mutex::new(existing),
                created_categories: Mutex::new(Vec::new()),
                created_text: Mutex::new(Vec::new()),
                created_forums: Mutex::new(Vec::new()),
                posted_messages: Mutex::new(Vec::new()),
                posted_forum_threads: Mutex::new(Vec::new()),
                next_id: Mutex::new(10_000),
            }
        }

        fn alloc_id(&self) -> u64 {
            let mut g = self.next_id.lock().unwrap();
            *g += 1;
            *g
        }
    }

    #[async_trait]
    impl DiscordSyncTransport for MockDiscordTransport {
        async fn list_guild_channels(
            &self,
            _guild_id: u64,
        ) -> BotResult<Vec<ExistingDiscordChannel>> {
            Ok(self.existing.lock().unwrap().clone())
        }

        async fn create_category(&self, _guild_id: u64, name: &str) -> BotResult<u64> {
            let id = self.alloc_id();
            self.created_categories
                .lock()
                .unwrap()
                .push((id, name.to_string()));
            Ok(id)
        }

        async fn create_text_channel(
            &self,
            _guild_id: u64,
            category_id: u64,
            name: &str,
            topic: &str,
        ) -> BotResult<u64> {
            let id = self.alloc_id();
            self.created_text.lock().unwrap().push((
                category_id,
                name.to_string(),
                topic.to_string(),
            ));
            Ok(id)
        }

        async fn create_forum_channel(
            &self,
            _guild_id: u64,
            category_id: u64,
            name: &str,
            _topic: &str,
            tags: &[String],
        ) -> BotResult<u64> {
            let id = self.alloc_id();
            self.created_forums.lock().unwrap().push((
                category_id,
                name.to_string(),
                tags.to_vec(),
            ));
            Ok(id)
        }

        async fn post_text_message(&self, channel_id: u64, content: &str) -> BotResult<()> {
            self.posted_messages
                .lock()
                .unwrap()
                .push((channel_id, content.to_string()));
            Ok(())
        }

        async fn create_forum_post(
            &self,
            channel_id: u64,
            title: &str,
            content: &str,
        ) -> BotResult<()> {
            self.posted_forum_threads.lock().unwrap().push((
                channel_id,
                title.to_string(),
                content.to_string(),
            ));
            Ok(())
        }
    }

    #[test]
    fn test_plan_category_assignments_respects_50_channel_cap() {
        let existing = vec![ExistingDiscordChannel {
            id: 1,
            name: "GitHub".to_string(),
            kind: ChannelType::Category,
            parent_id: None,
        }];
        let repos: Vec<String> = (1..=55).map(|i| format!("org/repo-{}", i)).collect();
        let plans = plan_category_assignments(&existing, &repos, "GitHub");
        assert_eq!(plans.len(), 2);
        assert_eq!(plans[0].category_name, "GitHub");
        assert_eq!(plans[0].existing_category_id, Some(1));
        assert_eq!(plans[0].repos.len(), 50);
        assert_eq!(plans[1].category_name, "GitHub (2)");
        assert_eq!(plans[1].existing_category_id, None);
        assert_eq!(plans[1].repos.len(), 5);
    }

    #[tokio::test]
    async fn test_octocrab_mock_sync_and_repo_to_discord() {
        let mock_app = Router::new()
            .route(
                "/repos/suwupnil/zeron-dc-bot/pulls",
                get(|| async {
                    Json(serde_json::json!([
                        {
                            "url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/pulls/12",
                            "id": 1200,
                            "number": 12,
                            "state": "open",
                            "title": "Add native Rust dashboard",
                            "html_url": "https://github.com/suwupnil/zeron-dc-bot/pull/12",
                            "head": {
                                "label": "suwupnil:feat/v2-native-rust-os",
                                "ref": "feat/v2-native-rust-os",
                                "sha": "abc123"
                            },
                            "base": {
                                "label": "suwupnil:main",
                                "ref": "main",
                                "sha": "def456"
                            }
                        }
                    ]))
                }),
            )
            .route(
                "/repos/suwupnil/zeron-dc-bot/issues",
                get(|| async {
                    Json(serde_json::json!([
                        {
                            "id": 9001,
                            "node_id": "I_kwDO1",
                            "url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/issues/7",
                            "repository_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot",
                            "labels_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/issues/7/labels{/name}",
                            "comments_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/issues/7/comments",
                            "events_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/issues/7/events",
                            "html_url": "https://github.com/suwupnil/zeron-dc-bot/issues/7",
                            "number": 7,
                            "state": "open",
                            "title": "Track SQLite FTS5 polish",
                            "user": {
                                "login": "suwupnil",
                                "id": 1,
                                "node_id": "U_1",
                                "avatar_url": "https://example.com/a.png",
                                "gravatar_id": "",
                                "url": "https://api.github.com/users/suwupnil",
                                "html_url": "https://github.com/suwupnil",
                                "followers_url": "https://api.github.com/users/suwupnil/followers",
                                "following_url": "https://api.github.com/users/suwupnil/following{/other_user}",
                                "gists_url": "https://api.github.com/users/suwupnil/gists{/gist_id}",
                                "starred_url": "https://api.github.com/users/suwupnil/starred{/owner}{/repo}",
                                "subscriptions_url": "https://api.github.com/users/suwupnil/subscriptions",
                                "organizations_url": "https://api.github.com/users/suwupnil/orgs",
                                "repos_url": "https://api.github.com/users/suwupnil/repos",
                                "events_url": "https://api.github.com/users/suwupnil/events{/privacy}",
                                "received_events_url": "https://api.github.com/users/suwupnil/received_events",
                                "type": "User",
                                "site_admin": false
                            },
                            "labels": [],
                            "assignees": [],
                            "comments": 0,
                            "created_at": "2026-01-01T00:00:00Z",
                            "updated_at": "2026-01-01T00:00:00Z",
                            "locked": false,
                            "author_association": "OWNER"
                        },
                        {
                            "id": 9002,
                            "node_id": "PR_kwDO2",
                            "url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/issues/12",
                            "repository_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot",
                            "labels_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/issues/12/labels{/name}",
                            "comments_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/issues/12/comments",
                            "events_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/issues/12/events",
                            "html_url": "https://github.com/suwupnil/zeron-dc-bot/pull/12",
                            "number": 12,
                            "state": "open",
                            "title": "PR mirrored in issues endpoint should be filtered",
                            "pull_request": {
                                "url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/pulls/12",
                                "html_url": "https://github.com/suwupnil/zeron-dc-bot/pull/12",
                                "diff_url": "https://github.com/suwupnil/zeron-dc-bot/pull/12.diff",
                                "patch_url": "https://github.com/suwupnil/zeron-dc-bot/pull/12.patch"
                            },
                            "user": {
                                "login": "suwupnil",
                                "id": 1,
                                "node_id": "U_1",
                                "avatar_url": "https://example.com/a.png",
                                "gravatar_id": "",
                                "url": "https://api.github.com/users/suwupnil",
                                "html_url": "https://github.com/suwupnil",
                                "followers_url": "https://api.github.com/users/suwupnil/followers",
                                "following_url": "https://api.github.com/users/suwupnil/following{/other_user}",
                                "gists_url": "https://api.github.com/users/suwupnil/gists{/gist_id}",
                                "starred_url": "https://api.github.com/users/suwupnil/starred{/owner}{/repo}",
                                "subscriptions_url": "https://api.github.com/users/suwupnil/subscriptions",
                                "organizations_url": "https://api.github.com/users/suwupnil/orgs",
                                "repos_url": "https://api.github.com/users/suwupnil/repos",
                                "events_url": "https://api.github.com/users/suwupnil/events{/privacy}",
                                "received_events_url": "https://api.github.com/users/suwupnil/received_events",
                                "type": "User",
                                "site_admin": false
                            },
                            "labels": [],
                            "assignees": [],
                            "comments": 0,
                            "created_at": "2026-01-01T00:00:00Z",
                            "updated_at": "2026-01-01T00:00:00Z",
                            "locked": false,
                            "author_association": "OWNER"
                        }
                    ]))
                }),
            )
            .route(
                "/repos/suwupnil/zeron-dc-bot/actions/runs",
                get(|| async {
                    let body: serde_json::Value = serde_json::from_str(
                        r#"{
                        "total_count": 1,
                        "workflow_runs": [
                            {
                                "id": 5001,
                                "workflow_id": 10,
                                "node_id": "WFR_1",
                                "name": "Rust CI",
                                "head_branch": "feat/v2-native-rust-os",
                                "head_sha": "abc123",
                                "run_number": 42,
                                "event": "push",
                                "status": "completed",
                                "conclusion": "success",
                                "created_at": "2026-01-01T00:00:00Z",
                                "updated_at": "2026-01-01T00:01:00Z",
                                "url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/actions/runs/5001",
                                "html_url": "https://github.com/suwupnil/zeron-dc-bot/actions/runs/5001",
                                "jobs_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/actions/runs/5001/jobs",
                                "logs_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/actions/runs/5001/logs",
                                "check_suite_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/check-suites/1",
                                "artifacts_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/actions/runs/5001/artifacts",
                                "cancel_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/actions/runs/5001/cancel",
                                "rerun_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/actions/runs/5001/rerun",
                                "workflow_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/actions/workflows/10",
                                "pull_requests": [],
                                "head_commit": {
                                    "id": "abc123",
                                    "tree_id": "tree1",
                                    "message": "init",
                                    "timestamp": "2026-01-01T00:00:00Z",
                                    "author": { "name": "dev", "email": "dev@example.com" },
                                    "committer": { "name": "dev", "email": "dev@example.com" }
                                },
                                "repository": {
                                    "id": 1,
                                    "name": "zeron-dc-bot",
                                    "full_name": "suwupnil/zeron-dc-bot",
                                    "owner": {
                                        "login": "suwupnil",
                                        "id": 1,
                                        "node_id": "U_1",
                                        "avatar_url": "https://example.com/a.png",
                                        "gravatar_id": "",
                                        "url": "https://api.github.com/users/suwupnil",
                                        "html_url": "https://github.com/suwupnil",
                                        "followers_url": "https://api.github.com/users/suwupnil/followers",
                                        "following_url": "https://api.github.com/users/suwupnil/following{/other_user}",
                                        "gists_url": "https://api.github.com/users/suwupnil/gists{/gist_id}",
                                        "starred_url": "https://api.github.com/users/suwupnil/starred{/owner}{/repo}",
                                        "subscriptions_url": "https://api.github.com/users/suwupnil/subscriptions",
                                        "organizations_url": "https://api.github.com/users/suwupnil/orgs",
                                        "repos_url": "https://api.github.com/users/suwupnil/repos",
                                        "events_url": "https://api.github.com/users/suwupnil/events{/privacy}",
                                        "received_events_url": "https://api.github.com/users/suwupnil/received_events",
                                        "type": "User",
                                        "site_admin": false
                                    },
                                    "private": false,
                                    "html_url": "https://github.com/suwupnil/zeron-dc-bot",
                                    "url": "https://api.github.com/repos/suwupnil/zeron-dc-bot",
                                    "forks_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/forks",
                                    "keys_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/keys{/key_id}",
                                    "collaborators_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/collaborators{/collaborator}",
                                    "teams_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/teams",
                                    "hooks_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/hooks",
                                    "issue_events_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/issues/events{/number}",
                                    "events_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/events",
                                    "assignees_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/assignees{/user}",
                                    "branches_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/branches{/branch}",
                                    "tags_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/tags",
                                    "blobs_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/git/blobs{/sha}",
                                    "git_tags_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/git/tags{/sha}",
                                    "git_refs_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/git/refs{/sha}",
                                    "trees_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/git/trees{/sha}",
                                    "statuses_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/statuses/{sha}",
                                    "languages_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/languages",
                                    "stargazers_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/stargazers",
                                    "contributors_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/contributors",
                                    "subscribers_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/subscribers",
                                    "subscription_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/subscription",
                                    "commits_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/commits{/sha}",
                                    "git_commits_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/git/commits{/sha}",
                                    "comments_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/comments{/number}",
                                    "issue_comment_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/issues/comments{/number}",
                                    "contents_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/contents/{+path}",
                                    "compare_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/compare/{base}...{head}",
                                    "merges_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/merges",
                                    "archive_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/{archive_format}{/ref}",
                                    "downloads_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/downloads",
                                    "issues_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/issues{/number}",
                                    "pulls_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/pulls{/number}",
                                    "milestones_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/milestones{/number}",
                                    "notifications_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/notifications{?since,all,participating}",
                                    "labels_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/labels{/name}",
                                    "releases_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/releases{/id}",
                                    "deployments_url": "https://api.github.com/repos/suwupnil/zeron-dc-bot/deployments"
                                }
                            }
                        ]
                    }"#,
                    )
                    .unwrap();
                    Json(body)
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, mock_app).await.unwrap();
        });

        let base_uri = format!("http://{}", addr);
        let gh = GitHubClient::with_base_uri(
            Some(&base_uri),
            Some("test-pat".to_string()),
            Some("suwupnil/zeron-dc-bot".to_string()),
        )
        .unwrap();
        let db = DbStore::open_in_memory().unwrap();

        let summary = sync_repo_to_db(&gh, &db, "suwupnil/zeron-dc-bot")
            .await
            .expect("mock octocrab sync should succeed");
        assert_eq!(summary.prs, 1);
        assert_eq!(summary.issues, 1);
        assert_eq!(summary.workflows, 1);

        let items = list_synced_items(&db, Some("suwupnil/zeron-dc-bot"), 10)
            .await
            .unwrap();
        assert_eq!(items.len(), 3);

        // Text channel sync
        let text_transport = MockDiscordTransport::new(Vec::new());
        let text_res = sync_repo_to_discord(
            &text_transport,
            &db,
            &DiscordSyncRequest {
                guild_id: 999,
                repos: vec!["suwupnil/zeron-dc-bot".to_string()],
                mode: RepoSyncMode::TextChannel,
                category_name: Some("Repos".to_string()),
            },
        )
        .await
        .unwrap();
        assert_eq!(text_res.created_categories, vec!["Repos"]);
        assert_eq!(text_res.created_channels, vec!["suwupnil-zeron-dc-bot"]);
        assert_eq!(text_res.synced_items, 3);
        assert_eq!(text_transport.posted_messages.lock().unwrap().len(), 1);

        // Forum channel sync with tags
        let forum_transport = MockDiscordTransport::new(Vec::new());
        let forum_res = sync_repo_to_discord(
            &forum_transport,
            &db,
            &DiscordSyncRequest {
                guild_id: 999,
                repos: vec!["suwupnil/zeron-dc-bot".to_string()],
                mode: RepoSyncMode::ForumChannel,
                category_name: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(forum_res.created_channels, vec!["suwupnil-zeron-dc-bot"]);
        assert_eq!(forum_res.synced_items, 3);
        assert_eq!(forum_transport.created_forums.lock().unwrap()[0].2.len(), 5);
        assert_eq!(
            forum_transport.posted_forum_threads.lock().unwrap().len(),
            3
        );
    }
}
