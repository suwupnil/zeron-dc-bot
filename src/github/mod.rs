pub mod sync;

use crate::config::{discover_github_repo, Config};
use crate::error::{BotError, BotResult};
use octocrab::models::workflows::Run;
use octocrab::models::{issues::Issue, pulls::PullRequest, Repository};
use octocrab::params::State;
use octocrab::Octocrab;
use serde::{Deserialize, Serialize};
use std::path::Path;

pub use sync::{
    list_synced_items, list_synced_repos_summary, plan_category_assignments, sanitize_channel_name,
    sync_repo_to_discord, CategoryPlan, DiscordSyncRequest, DiscordSyncResult,
    DiscordSyncTransport, GitHubSyncItem, GitHubSyncRepoSummary, GitHubSyncSummary, RepoSyncMode,
    SerenitySyncTransport, MAX_CHANNELS_PER_CATEGORY,
};

/// Lightweight repository metadata exposed to the dashboard and sync flows.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitHubRepoInfo {
    pub full_name: String,
    pub name: String,
    pub description: Option<String>,
    pub html_url: Option<String>,
    pub private: bool,
    pub default_branch: Option<String>,
}

impl From<Repository> for GitHubRepoInfo {
    fn from(repo: Repository) -> Self {
        let full_name = repo.full_name.unwrap_or_else(|| repo.name.clone());
        Self {
            full_name,
            name: repo.name,
            description: repo.description,
            html_url: repo.html_url.map(|u| u.to_string()),
            private: repo.private.unwrap_or(false),
            default_branch: repo.default_branch,
        }
    }
}

/// Wrapper around `octocrab::Octocrab` with repo auto-detection and mockable base URI support.
#[derive(Clone)]
pub struct GitHubClient {
    client: Octocrab,
    default_repo: Option<String>,
    has_token: bool,
}

impl GitHubClient {
    /// Construct a `GitHubClient` from bot `Config`, auto-detecting `owner/repo`
    /// from `GITHUB_REPO` or `.git/config` in `default_project_dir`.
    pub fn from_config(config: &Config) -> BotResult<Self> {
        let default_repo = resolve_repo_slug(
            config.github_repo.as_deref(),
            Some(&config.default_project_dir),
        );
        Self::with_base_uri(None, config.github_token.clone(), default_repo)
    }

    /// Construct a `GitHubClient` with an optional custom `base_uri` (useful for
    /// GitHub Enterprise or mock HTTP servers in tests) and optional PAT.
    pub fn with_base_uri(
        base_uri: Option<&str>,
        token: Option<String>,
        default_repo: Option<String>,
    ) -> BotResult<Self> {
        let mut builder = Octocrab::builder();
        if let Some(uri) = base_uri {
            builder = builder.base_uri(uri).map_err(|e| {
                BotError::GitHub(format!("Invalid GitHub base URI '{}': {}", uri, e))
            })?;
        }
        let clean_token = token
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        let has_token = clean_token.is_some();
        if let Some(tok) = clean_token {
            builder = builder.personal_token(tok);
        }
        let client = builder
            .build()
            .map_err(|e| BotError::GitHub(format!("Failed to build octocrab client: {}", e)))?;

        Ok(Self {
            client,
            default_repo,
            has_token,
        })
    }

    pub fn default_repo(&self) -> Option<&str> {
        self.default_repo.as_deref()
    }

    pub fn has_token(&self) -> bool {
        self.has_token
    }

    pub fn inner(&self) -> &Octocrab {
        &self.client
    }

    /// Fetch open pull requests for `owner/repo`.
    pub async fn list_open_prs(
        &self,
        repo_slug: &str,
        per_page: u8,
    ) -> BotResult<Vec<PullRequest>> {
        let (owner, repo) = parse_repo_slug(repo_slug)?;
        let page = self
            .client
            .pulls(owner, repo)
            .list()
            .state(State::Open)
            .per_page(per_page.clamp(1, 100))
            .send()
            .await?;
        Ok(page.items)
    }

    /// Fetch open issues (excluding pull requests) for `owner/repo`.
    pub async fn list_open_issues(&self, repo_slug: &str, per_page: u8) -> BotResult<Vec<Issue>> {
        let (owner, repo) = parse_repo_slug(repo_slug)?;
        let page = self
            .client
            .issues(owner, repo)
            .list()
            .state(State::Open)
            .per_page(per_page.clamp(1, 100))
            .send()
            .await?;
        Ok(page
            .items
            .into_iter()
            .filter(|issue| issue.pull_request.is_none())
            .collect())
    }

    /// Fetch recent GitHub Actions workflow runs for `owner/repo`.
    pub async fn list_workflow_runs(&self, repo_slug: &str, per_page: u8) -> BotResult<Vec<Run>> {
        let (owner, repo) = parse_repo_slug(repo_slug)?;
        let page = self
            .client
            .workflows(owner, repo)
            .list_all_runs()
            .per_page(per_page.clamp(1, 100))
            .send()
            .await?;
        Ok(page.items)
    }

    /// Fetch repositories accessible to the configured token, or fall back to
    /// fetching the configured `default_repo` when unauthenticated.
    pub async fn list_repos(&self, per_page: u8) -> BotResult<Vec<GitHubRepoInfo>> {
        if self.has_token {
            let page = self
                .client
                .current()
                .list_repos_for_authenticated_user()
                .per_page(per_page.clamp(1, 100))
                .send()
                .await?;
            return Ok(page.items.into_iter().map(GitHubRepoInfo::from).collect());
        }

        if let Some(slug) = self.default_repo.as_deref() {
            let (owner, repo) = parse_repo_slug(slug)?;
            let fetched = self.client.repos(owner, repo).get().await?;
            return Ok(vec![GitHubRepoInfo::from(fetched)]);
        }

        Ok(Vec::new())
    }
}

/// Resolve `owner/repo` from an explicit override or `.git/config` in `project_dir`.
pub fn resolve_repo_slug(explicit: Option<&str>, project_dir: Option<&Path>) -> Option<String> {
    if let Some(raw) = explicit {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && parse_repo_slug(trimmed).is_ok() {
            return Some(trimmed.to_string());
        }
    }
    project_dir.and_then(discover_github_repo)
}

/// Validate and split an `owner/repo` slug.
pub fn parse_repo_slug(slug: &str) -> BotResult<(&str, &str)> {
    let trimmed = slug.trim();
    let mut parts = trimmed.split('/');
    let owner = parts.next().map(str::trim).unwrap_or("");
    let repo = parts.next().map(str::trim).unwrap_or("");
    if owner.is_empty() || repo.is_empty() || parts.next().is_some() {
        return Err(BotError::GitHub(format!(
            "Invalid GitHub repository slug '{}'; expected 'owner/repo'",
            slug
        )));
    }
    Ok((owner, repo))
}
