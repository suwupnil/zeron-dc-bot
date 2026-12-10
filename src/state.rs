use crate::agent::router::RIG_HARNESS_ID;
use crate::agent::{BackendRouter, MagpieClient, RigNativeBackend, SessionSpec};
use crate::bridge::InteractionBridge;
use crate::config::Config;
use crate::dashboard::DashboardEvent;
use crate::db::DbStore;
use crate::decision::DecisionClient;
use crate::error::{BotError, BotResult};
use crate::github::GitHubClient;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, RwLock};
use tracing::{debug, info, warn};

fn current_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SessionOrigin {
    #[serde(rename = "spawn")]
    #[default]
    Spawn,
    #[serde(rename = "tag")]
    Tag,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Preferences {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_harness: Option<String>,
    #[serde(default)]
    pub last_model_by_harness: HashMap<String, String>,
    #[serde(default)]
    pub last_effort_by_harness: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionData {
    pub chat_id: String,
    pub kind: String, // "chat" or "side"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_chat_id: Option<String>,
    pub channel_id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_channel_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<u64>,
    pub title: String,
    pub project_dir: String,
    pub harness: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub created_at: u64,
    pub last_active_at: u64,
    #[serde(default)]
    pub origin: SessionOrigin,
    #[serde(default)]
    pub is_closed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handoff_context: Option<String>,
}

fn local_mcp_url(bind: &str) -> String {
    let trimmed = bind.trim();
    let host_port = if let Some(port) = trimmed.strip_prefix("0.0.0.0:") {
        format!("127.0.0.1:{}", port)
    } else if let Some(port) = trimmed.strip_prefix("[::]:") {
        format!("127.0.0.1:{}", port)
    } else if let Some(port) = trimmed.strip_prefix(":::") {
        format!("127.0.0.1:{}", port)
    } else {
        trimmed.to_string()
    };
    format!("http://{}/mcp", host_port)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissedMessage {
    pub author_name: String,
    pub username: String,
    pub user_id: u64,
    pub content: String,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActivityModeState {
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

#[derive(Clone)]
pub struct AppState {
    pub config: Config,
    pub db: DbStore,
    pub bridge: InteractionBridge,
    pub router: BackendRouter,
    pub github: Option<Arc<GitHubClient>>,
    pub dashboard_events: broadcast::Sender<DashboardEvent>,
    pub decision: DecisionClient,
    pub browser: crate::browser::BrowserManager,
    pub http_client: reqwest::Client,
    pub sessions: Arc<RwLock<HashMap<u64, SessionData>>>,
    pub preferences: Arc<RwLock<Preferences>>,
    pub missed_messages: Arc<RwLock<HashMap<u64, Vec<MissedMessage>>>>,
    pub activity_modes: Arc<std::sync::RwLock<HashMap<u64, ActivityModeState>>>,
    storage_path: PathBuf,
    preferences_path: PathBuf,
}

impl AppState {
    pub fn new(config: Config) -> Self {
        let storage_path = config.session_storage_path.clone();
        let preferences_path = storage_path
            .parent()
            .map(|p| p.join("preferences.json"))
            .unwrap_or_else(|| PathBuf::from("preferences.json"));

        // If sqlite_db_path is still the default "./sidnorez.db" while session_storage_path
        // was customized (e.g., in tests or custom deployments), colocate sidnorez.db next
        // to session_storage_path so parallel tests never collide on ./sidnorez.db.
        let db_path = if config.sqlite_db_path.as_path() == std::path::Path::new("./sidnorez.db")
            && storage_path.as_path() != std::path::Path::new("./sessions.json")
        {
            storage_path.with_file_name("sidnorez.db")
        } else {
            config.sqlite_db_path.clone()
        };

        let db = DbStore::open(&db_path).unwrap_or_else(|e| {
            warn!(
                "Failed to open SQLite database at {:?}: {}; falling back to in-memory DB",
                db_path, e
            );
            DbStore::open_in_memory().expect("in-memory SQLite initialization must succeed")
        });

        let (dashboard_events, _) = broadcast::channel(256);
        let bridge = InteractionBridge::with_default_ttl_secs(config.approval_timeout_secs);
        let magpie = MagpieClient::from_config(&config);
        let decision = DecisionClient::new(
            config.cloudflare_account_id.clone(),
            config.cloudflare_api_token.clone(),
            config.cloudflare_model.clone(),
            config.cloudflare_ai_endpoint.clone(),
        )
        .with_refresh_token(config.cloudflare_refresh_token.clone());

        let browser = crate::browser::BrowserManager::new(crate::browser::BrowserConfig {
            cdp_port: config.browser_cdp_port,
            ui_port: config.browser_ui_port,
            profile_dir: config.browser_profile_dir.clone(),
            binary_path: config.browser_bin.clone(),
            devtools_mcp_command: config.chrome_devtools_mcp_cmd.clone(),
        });

        let mut rig_backend = RigNativeBackend::new(magpie, db.clone())
            .with_bridge(bridge.clone())
            .with_default_model(config.default_model.clone())
            .with_approval_timeout(Duration::from_secs(config.approval_timeout_secs))
            .with_dashboard_events(dashboard_events.clone())
            .with_decision(decision.clone())
            .with_browser(browser.clone())
            .with_stdio_mcp_endpoint(
                "chrome-devtools",
                "Real Chromium web browser automation (`navigate_page`, `click`, `fill`, `take_screenshot`, `take_snapshot`, `evaluate_script`, `list_pages`, `new_page`, etc.) sharing the `/browser` persistent profile",
                false,
                config.chrome_devtools_mcp_cmd.clone(),
                vec!["--browserUrl".to_string(), browser.cdp_http_url()],
            );
        if let Some(ref memory_mcp_url) = config.magpie_memory_mcp_url {
            rig_backend = rig_backend
                .with_mcp_endpoint(memory_mcp_url.clone(), config.magpie_gateway_key.clone());
            if let Some(mcp_base) = memory_mcp_url.strip_suffix("/memory") {
                rig_backend = rig_backend
                    .with_mcp_endpoint(
                        format!("{}/web-search", mcp_base),
                        config.magpie_gateway_key.clone(),
                    )
                    .with_mcp_endpoint(
                        format!("{}/image", mcp_base),
                        config.magpie_gateway_key.clone(),
                    );
            }
        }
        if !config.discord_token.trim().is_empty() {
            rig_backend = rig_backend
                .with_http(Arc::new(serenity::http::Http::new(&config.discord_token)))
                .with_mcp_endpoint(
                    local_mcp_url(&config.internal_http_bind),
                    Some(config.mcp_auth_token.clone()),
                );
        }
        let router = BackendRouter::new(Arc::new(rig_backend));

        let github = if tokio::runtime::Handle::try_current().is_ok() {
            match GitHubClient::from_config(&config) {
                Ok(client) => Some(Arc::new(client)),
                Err(e) => {
                    warn!(
                        "Failed to initialize GitHubClient from config: {}; using unauthenticated fallback",
                        e
                    );
                    GitHubClient::with_base_uri(None, None, config.github_repo.clone())
                        .ok()
                        .map(Arc::new)
                }
            }
        } else {
            None
        };

        let http_client = reqwest::Client::builder()
            .user_agent("sidnorez/1.0")
            .connect_timeout(std::time::Duration::from_millis(800))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            config,
            db,
            bridge,
            router,
            github,
            dashboard_events,
            decision,
            browser,
            http_client,
            sessions: Arc::new(RwLock::new(HashMap::new())),
            preferences: Arc::new(RwLock::new(Preferences::default())),
            missed_messages: Arc::new(RwLock::new(HashMap::new())),
            activity_modes: Arc::new(std::sync::RwLock::new(HashMap::new())),
            storage_path,
            preferences_path,
        }
    }

    pub fn set_activity_mode(&self, channel_id: u64, mode: &str, port: Option<u16>) {
        if let Ok(mut map) = self.activity_modes.write() {
            map.insert(
                channel_id,
                ActivityModeState {
                    mode: mode.to_string(),
                    port,
                },
            );
        }
    }

    pub fn get_activity_mode(&self, channel_id: u64) -> Option<ActivityModeState> {
        self.activity_modes
            .read()
            .ok()
            .and_then(|map| map.get(&channel_id).cloned())
    }

    pub async fn push_missed_message(&self, channel_id: u64, msg: MissedMessage) {
        let mut map = self.missed_messages.write().await;
        let entry = map.entry(channel_id).or_default();
        entry.push(msg);
        if entry.len() > 25 {
            let excess = entry.len() - 25;
            entry.drain(0..excess);
        }
    }

    pub async fn take_missed_messages(&self, channel_id: u64) -> Vec<MissedMessage> {
        let mut map = self.missed_messages.write().await;
        map.remove(&channel_id).unwrap_or_default()
    }

    /// Load persisted sessions and preferences from SQLite (with zero-downtime JSON import)
    pub async fn load_sessions(&self) -> BotResult<()> {
        if let Err(e) = self
            .db
            .migrate_legacy_json(&self.storage_path, &self.preferences_path)
            .await
        {
            warn!("Legacy JSON-to-SQLite migration warning: {}", e);
        }

        let normalize_to_rig = true;

        if let Some(prefs) = self.db.load_preferences().await? {
            let mut prefs = prefs;
            let mut prefs_changed = false;
            if normalize_to_rig {
                if let Some(prev_h) = prefs.last_harness.clone() {
                    if prev_h != RIG_HARNESS_ID {
                        if !prefs.last_model_by_harness.contains_key(RIG_HARNESS_ID) {
                            if let Some(m) = prefs.last_model_by_harness.get(&prev_h).cloned() {
                                let clean_model =
                                    m.strip_prefix("magpie/").unwrap_or(&m).to_string();
                                prefs
                                    .last_model_by_harness
                                    .insert(RIG_HARNESS_ID.to_string(), clean_model);
                            }
                        }
                        if !prefs.last_effort_by_harness.contains_key(RIG_HARNESS_ID) {
                            if let Some(eff) = prefs.last_effort_by_harness.get(&prev_h).cloned() {
                                prefs
                                    .last_effort_by_harness
                                    .insert(RIG_HARNESS_ID.to_string(), eff);
                            }
                        }
                        prefs.last_harness = Some(RIG_HARNESS_ID.to_string());
                        prefs_changed = true;
                    }
                }
            }
            {
                let mut p = self.preferences.write().await;
                *p = prefs;
            }
            if prefs_changed {
                let _ = self.save_preferences().await;
            }
            info!("Restored preferences from SQLite");
        }

        let mut loaded = self.db.list_sessions().await?;
        let mut sessions_changed = false;
        if normalize_to_rig {
            for session in loaded.values_mut() {
                if session.harness != RIG_HARNESS_ID {
                    session.harness = RIG_HARNESS_ID.to_string();
                    if let Some(ref m) = session.model {
                        if let Some(stripped) = m.strip_prefix("magpie/") {
                            session.model = Some(stripped.to_string());
                        }
                    }
                    sessions_changed = true;
                }
            }
        }
        let count = loaded.len();
        if count > 0 {
            let mut map = self.sessions.write().await;
            *map = loaded;
            info!(
                "Restored {} Discord-Sidnorez session mappings from SQLite",
                count
            );
        }
        if sessions_changed {
            let _ = self.save_sessions().await;
        }

        if let Ok(skill_count) = crate::discord::topic::sync_skills_to_db(&self.db).await {
            debug!("Indexed {} skills into SQLite FTS5", skill_count);
        }

        Ok(())
    }

    /// Persist current sessions to SQLite (and JSON backup)
    pub async fn save_sessions(&self) -> BotResult<()> {
        let snapshot = {
            let map = self.sessions.read().await;
            map.clone()
        };
        let count = snapshot.len();
        self.db.upsert_all_sessions(snapshot.clone()).await?;

        let serialized = serde_json::to_string_pretty(&snapshot)?;
        if let Some(parent) = self.storage_path.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent).await?;
            }
        }
        tokio::fs::write(&self.storage_path, serialized).await?;
        debug!(
            "Saved {} sessions to SQLite and {:?}",
            count, self.storage_path
        );
        Ok(())
    }

    /// Persist preferences to SQLite (and JSON backup)
    pub async fn save_preferences(&self) -> BotResult<()> {
        let snapshot = {
            let prefs = self.preferences.read().await;
            prefs.clone()
        };
        self.db.save_preferences(snapshot.clone()).await?;

        let serialized = serde_json::to_string_pretty(&snapshot)?;
        if let Some(parent) = self.preferences_path.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent).await?;
            }
        }
        tokio::fs::write(&self.preferences_path, serialized).await?;
        debug!(
            "Saved preferences to SQLite and {:?}",
            self.preferences_path
        );
        Ok(())
    }

    /// Record chosen harness, model, and effort in user preferences
    pub async fn record_choice(
        &self,
        harness: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> BotResult<()> {
        let mut prefs = self.preferences.write().await;
        prefs.last_harness = Some(harness.to_string());
        if let Some(m) = model {
            prefs
                .last_model_by_harness
                .insert(harness.to_string(), m.to_string());
        }
        if let Some(e) = effort {
            prefs
                .last_effort_by_harness
                .insert(harness.to_string(), e.to_string());
        }
        drop(prefs);
        self.save_preferences().await
    }

    /// Get last chosen harness or fallback to default
    pub async fn get_preferred_harness(&self) -> String {
        RIG_HARNESS_ID.to_string()
    }

    /// Get last chosen model for a given harness, or fallback to default model for that harness
    pub async fn get_preferred_model_for_harness(&self, harness: &str) -> Option<String> {
        let prefs = self.preferences.read().await;
        if let Some(m) = prefs.last_model_by_harness.get(harness) {
            return Some(m.clone());
        }
        drop(prefs);

        // Fallback: check config if default_harness matches (or native rig harness)
        if harness == self.config.default_harness || harness == RIG_HARNESS_ID {
            if let Some(ref m) = self.config.default_model {
                return Some(m.clone());
            }
        }

        // Fallback: query backend models catalog and take the first model
        if let Ok(models) = self.router.list_models(harness).await {
            if let Some(first) = models.into_iter().next() {
                return Some(first.id);
            }
        }

        None
    }

    /// Get last chosen effort for a given harness
    pub async fn get_preferred_effort_for_harness(&self, harness: &str) -> Option<String> {
        let prefs = self.preferences.read().await;
        prefs.last_effort_by_harness.get(harness).cloned()
    }

    /// Retrieve an existing session by channel ID
    pub async fn get_session(&self, channel_id: u64) -> Option<SessionData> {
        let map = self.sessions.read().await;
        map.get(&channel_id).cloned()
    }

    /// Determine active or connected harness
    pub async fn resolve_harness(&self) -> String {
        RIG_HARNESS_ID.to_string()
    }

    /// Spawn a project session assigned to a specific directory (via `/spawn`)
    /// with optional harness, model, and effort overrides (defaulting to last chosen or defaults)
    #[allow(clippy::too_many_arguments)]
    pub async fn spawn_project_session_with_config(
        &self,
        channel_id: u64,
        channel_name: &str,
        guild_id: Option<u64>,
        project_dir: &str,
        harness_opt: Option<&str>,
        model_opt: Option<&str>,
        effort_opt: Option<&str>,
    ) -> BotResult<SessionData> {
        // If an old session existed, archive it
        let old_session = {
            let mut map = self.sessions.write().await;
            map.remove(&channel_id)
        };
        if let Some(ref old) = old_session {
            let _ = self.router.archive(old, true).await;
        }

        // Determine harness: override -> last preferred -> resolve default
        let selected_harness = match harness_opt {
            Some(h) if !h.trim().is_empty() => h.trim().to_string(),
            _ => self.get_preferred_harness().await,
        };

        // Determine model: override -> last preferred for that harness -> default for that harness
        let selected_model = match model_opt {
            Some(m) if !m.trim().is_empty() => Some(m.trim().to_string()),
            _ => {
                self.get_preferred_model_for_harness(&selected_harness)
                    .await
            }
        };

        // Determine effort: override -> last preferred effort for that harness
        let selected_effort = match effort_opt {
            Some(e) if !e.trim().is_empty() => Some(e.trim().to_string()),
            _ => {
                self.get_preferred_effort_for_harness(&selected_harness)
                    .await
            }
        };

        // Record choices in persistent preferences
        let _ = self
            .record_choice(
                &selected_harness,
                selected_model.as_deref(),
                selected_effort.as_deref(),
            )
            .await;

        info!(
            "Spawning new project session for #{} ({}) in directory {} [{}/{:?}.{:?}]",
            channel_name,
            channel_id,
            project_dir,
            selected_harness,
            selected_model,
            selected_effort
        );

        let title = format!("#{} (Project)", channel_name);

        let spec = SessionSpec {
            channel_id,
            guild_id,
            title: title.clone(),
            project_dir: project_dir.to_string(),
            harness: selected_harness.clone(),
            model: selected_model.clone(),
            effort: selected_effort.clone(),
            origin: SessionOrigin::Spawn,
            parent_chat_id: None,
        };

        let resp = self.router.create_session(&spec).await?;
        let now = current_timestamp();

        let session = SessionData {
            chat_id: resp.chat_id,
            kind: "chat".to_string(),
            parent_chat_id: None,
            channel_id,
            parent_channel_id: None,
            guild_id,
            title,
            project_dir: project_dir.to_string(),
            harness: selected_harness,
            model: selected_model,
            effort: selected_effort,
            created_at: now,
            last_active_at: now,
            origin: SessionOrigin::Spawn,
            is_closed: false,
            handoff_context: None,
        };

        {
            let mut map = self.sessions.write().await;
            map.insert(channel_id, session.clone());
        }

        self.save_sessions().await?;
        Ok(session)
    }

    /// Spawn a project session assigned to a specific directory (via `/spawn`) using defaults
    pub async fn spawn_project_session(
        &self,
        channel_id: u64,
        channel_name: &str,
        guild_id: Option<u64>,
        project_dir: &str,
    ) -> BotResult<SessionData> {
        self.spawn_project_session_with_config(
            channel_id,
            channel_name,
            guild_id,
            project_dir,
            None,
            None,
            None,
        )
        .await
    }

    /// Spawn a casual conversational session when tagged (@bot) without any project
    pub async fn spawn_tag_session(
        &self,
        channel_id: u64,
        channel_name: &str,
        guild_id: Option<u64>,
    ) -> BotResult<SessionData> {
        // If an old session existed, archive it
        let old_session = {
            let mut map = self.sessions.write().await;
            map.remove(&channel_id)
        };
        if let Some(ref old) = old_session {
            let _ = self.router.archive(old, true).await;
        }

        info!(
            "Spawning new casual tag session for #{} ({})",
            channel_name, channel_id
        );

        let default_harness = self.resolve_harness().await;
        let default_model = self
            .get_preferred_model_for_harness(&default_harness)
            .await
            .or_else(|| self.config.default_model.clone());
        let default_effort = self
            .get_preferred_effort_for_harness(&default_harness)
            .await;
        let title = format!("#{} (Casual)", channel_name);

        let spec = SessionSpec {
            channel_id,
            guild_id,
            title: title.clone(),
            project_dir: String::new(),
            harness: default_harness.clone(),
            model: default_model.clone(),
            effort: default_effort.clone(),
            origin: SessionOrigin::Tag,
            parent_chat_id: None,
        };

        let resp = self.router.create_session(&spec).await?;
        let now = current_timestamp();

        let session = SessionData {
            chat_id: resp.chat_id,
            kind: "chat".to_string(),
            parent_chat_id: None,
            channel_id,
            parent_channel_id: None,
            guild_id,
            title,
            project_dir: String::new(),
            harness: default_harness,
            model: default_model,
            effort: default_effort,
            created_at: now,
            last_active_at: now,
            origin: SessionOrigin::Tag,
            is_closed: false,
            handoff_context: None,
        };

        // Archive session without project as specified in Requirement 2a
        let _ = self.router.archive(&session, true).await;

        {
            let mut map = self.sessions.write().await;
            map.insert(channel_id, session.clone());
        }

        self.save_sessions().await?;
        Ok(session)
    }

    /// Close active session and stop monitoring channel
    pub async fn close_session(&self, channel_id: u64) -> BotResult<SessionData> {
        let mut map = self.sessions.write().await;
        let session = map
            .get_mut(&channel_id)
            .ok_or_else(|| BotError::Session("No active session found for this channel".into()))?;

        if session.is_closed {
            return Err(BotError::Session("Session is already closed".into()));
        }

        session.is_closed = true;
        let cloned = session.clone();
        drop(map);

        let _ = self.router.archive(&cloned, true).await;
        self.save_sessions().await?;
        Ok(cloned)
    }

    /// Resume monitoring a previously closed session, optionally attaching a specific Sidnorez session ID
    pub async fn resume_session(
        &self,
        channel_id: u64,
        specific_session_id: Option<&str>,
    ) -> BotResult<SessionData> {
        let fallback_harness = self.resolve_harness().await;
        let mut map = self.sessions.write().await;

        if let Some(target_id) = specific_session_id {
            let target_id = target_id.trim();
            // Check if ANY OTHER channel is already linked to this session ID actively
            for (cid, s) in map.iter() {
                if *cid != channel_id && s.chat_id == target_id && !s.is_closed {
                    return Err(BotError::Session(format!(
                        "Session `{}` is already linked and active in another channel (<#{}>)",
                        target_id, cid
                    )));
                }
            }

            // Find session metadata if previously saved anywhere
            let previous_meta = map.values().find(|s| s.chat_id == target_id).cloned();

            // Terminate any active session on the current channel first
            if let Some(current) = map.get_mut(&channel_id) {
                current.is_closed = true;
            }

            let now = current_timestamp();
            let resumed_session = match previous_meta {
                Some(mut meta) => {
                    meta.channel_id = channel_id;
                    meta.is_closed = false;
                    meta.last_active_at = now;
                    meta.harness = RIG_HARNESS_ID.to_string();
                    meta
                }
                None => {
                    // Create an entry for the provided session id
                    SessionData {
                        chat_id: target_id.to_string(),
                        kind: "chat".to_string(),
                        parent_chat_id: None,
                        channel_id,
                        parent_channel_id: None,
                        guild_id: None,
                        title: format!("Resumed {}", target_id),
                        project_dir: self
                            .config
                            .default_project_dir
                            .to_string_lossy()
                            .to_string(),
                        harness: fallback_harness,
                        model: None,
                        effort: None,
                        created_at: now,
                        last_active_at: now,
                        origin: SessionOrigin::Spawn,
                        is_closed: false,
                        handoff_context: None,
                    }
                }
            };

            map.insert(channel_id, resumed_session.clone());
            drop(map);

            let _ = self.router.archive(&resumed_session, false).await;
            self.save_sessions().await?;
            return Ok(resumed_session);
        }

        let session = map.get_mut(&channel_id).ok_or_else(|| {
            BotError::Session(
                "No session found for this channel to resume. Provide a session id or /spawn."
                    .into(),
            )
        })?;

        if !session.is_closed {
            return Err(BotError::Session("Session is already active".into()));
        }

        session.is_closed = false;
        session.last_active_at = current_timestamp();
        let cloned = session.clone();
        drop(map);

        let _ = self.router.archive(&cloned, false).await;
        self.save_sessions().await?;
        Ok(cloned)
    }

    /// Get or create a main Sidnorez chat session (legacy/fallback helper)
    pub async fn get_or_create_channel_session(
        &self,
        channel_id: u64,
        channel_name: &str,
        guild_id: Option<u64>,
    ) -> BotResult<SessionData> {
        {
            let map = self.sessions.read().await;
            if let Some(session) = map.get(&channel_id) {
                if !session.is_closed {
                    return Ok(session.clone());
                }
            }
        }

        let default_dir = self
            .config
            .default_project_dir
            .to_string_lossy()
            .to_string();
        self.spawn_project_session(channel_id, channel_name, guild_id, &default_dir)
            .await
    }

    /// Get or create a side Sidnorez chat session for a Discord thread
    pub async fn get_or_create_thread_session(
        &self,
        thread_id: u64,
        thread_name: &str,
        parent_channel_id: u64,
        _parent_channel_name: Option<&str>,
        guild_id: Option<u64>,
    ) -> BotResult<SessionData> {
        {
            let map = self.sessions.read().await;
            if let Some(session) = map.get(&thread_id) {
                if !session.is_closed {
                    return Ok(session.clone());
                }
            }
        }

        // Ensure parent channel has an active project session
        let parent_session = self.get_session(parent_channel_id).await.ok_or_else(|| {
            BotError::Session("Parent channel has no Sidnorez session to branch from".into())
        })?;

        if parent_session.is_closed {
            return Err(BotError::Session(
                "Parent channel session is closed; cannot fork side chat".into(),
            ));
        }

        if parent_session.origin == SessionOrigin::Tag {
            return Err(BotError::Session(
                "Tag/casual sessions do not support side chats in threads".into(),
            ));
        }

        info!(
            "Forking side chat in Sidnorez for Discord thread '{}' ({}) from parent session {}",
            thread_name, thread_id, parent_session.chat_id
        );

        let title = format!("Thread: {} (Discord)", thread_name);

        let resp = self
            .router
            .fork_side_session(&parent_session, &title)
            .await?;

        let now = current_timestamp();

        let session = SessionData {
            chat_id: resp.chat_id,
            kind: "side".to_string(),
            parent_chat_id: Some(parent_session.chat_id),
            channel_id: thread_id,
            parent_channel_id: Some(parent_channel_id),
            guild_id,
            title,
            project_dir: parent_session.project_dir,
            harness: parent_session.harness,
            model: parent_session.model,
            effort: parent_session.effort,
            created_at: now,
            last_active_at: now,
            origin: SessionOrigin::Spawn,
            is_closed: false,
            handoff_context: None,
        };

        {
            let mut map = self.sessions.write().await;
            map.insert(thread_id, session.clone());
        }

        self.save_sessions().await?;
        Ok(session)
    }

    /// Update working directory for a channel/thread session
    pub async fn set_project_dir(&self, channel_id: u64, new_dir: &str) -> BotResult<SessionData> {
        let mut map = self.sessions.write().await;
        let session = map
            .get_mut(&channel_id)
            .ok_or_else(|| BotError::Session("No active session found for this channel".into()))?;

        session.project_dir = new_dir.to_string();
        session.last_active_at = current_timestamp();
        let cloned = session.clone();
        drop(map);

        self.save_sessions().await?;
        Ok(cloned)
    }

    /// Update harness, model and effort for a channel/thread session.
    /// This archives the previous Sidnorez chat session and creates a fresh chat session
    /// with the newly selected model and reasoning level, ensuring that
    /// the AI runner actually switches to the requested agent.
    pub async fn set_harness_model_and_effort(
        &self,
        channel_id: u64,
        harness_name: &str,
        model_name: &str,
        effort: Option<&str>,
    ) -> BotResult<SessionData> {
        let old_session = {
            let map = self.sessions.read().await;
            map.get(&channel_id)
                .ok_or_else(|| {
                    BotError::Session("No active session found for this channel".into())
                })?
                .clone()
        };

        // Extract recent conversation transcript from the old chat so the new model inherits
        // full memory of the conversation, preserving seamless provider handoff.
        // Falls back to SQLite message history if backend transcript is empty/unavailable.
        let backend_handoff = match self.router.read_history(&old_session, 30).await {
            Ok(messages) if !messages.is_empty() => {
                let mut history_lines = Vec::new();
                for m in messages.iter() {
                    if m.role == "system" {
                        continue;
                    }
                    let trimmed = m.content.trim();
                    if !trimmed.is_empty() {
                        if m.role == "assistant" {
                            history_lines.push(format!("Assistant: {}", trimmed));
                        } else {
                            history_lines.push(format!("User: {}", trimmed));
                        }
                    }
                }

                if !history_lines.is_empty() {
                    let formatted_history = history_lines.join("\n\n");
                    Some(format!(
                        "[System instruction: This conversation was started with a different AI provider and you are now taking over. \
The earlier messages are below as context; answer requests as the continuation of that conversation. \
Tool calls or actions from earlier ran on the previous provider; continue naturally from where the conversation left off.]\n\n\
--- Prior Conversation History ---\n\
{}\n\
--- End Prior Conversation History ---",
                        formatted_history
                    ))
                } else {
                    None
                }
            }
            _ => None,
        };
        let handoff_context = match backend_handoff {
            Some(ctx) => Some(ctx),
            None => self
                .db
                .format_handoff_context(&old_session.chat_id, Some(channel_id), 30)
                .await
                .ok()
                .flatten(),
        };

        // Try creating the new backend session with the updated harness/model.
        // If backend is unavailable (e.g. in offline unit tests), gracefully fall back
        // to retaining the existing chat_id while still updating the metadata.
        let mut target_session = old_session.clone();
        target_session.harness = harness_name.to_string();
        target_session.model = Some(model_name.to_string());
        target_session.effort = effort.map(|e| e.to_string());

        let new_chat_id_opt = if old_session.kind == "side" {
            if let Some(parent_id) = old_session.parent_chat_id.as_deref() {
                let mut side_parent = target_session.clone();
                side_parent.chat_id = parent_id.to_string();
                match self
                    .router
                    .fork_side_session(&side_parent, &old_session.title)
                    .await
                {
                    Ok(side_resp) => Some(side_resp.chat_id),
                    Err(e) => {
                        warn!("Could not spawn updated side chat: {:?}", e);
                        None
                    }
                }
            } else {
                None
            }
        } else {
            let spec = SessionSpec {
                channel_id,
                guild_id: old_session.guild_id,
                title: old_session.title.clone(),
                project_dir: old_session.project_dir.clone(),
                harness: harness_name.to_string(),
                model: Some(model_name.to_string()),
                effort: effort.map(|e| e.to_string()),
                origin: old_session.origin,
                parent_chat_id: None,
            };
            match self.router.create_session(&spec).await {
                Ok(resp) => {
                    if old_session.origin == SessionOrigin::Tag {
                        let mut tag_sess = target_session.clone();
                        tag_sess.chat_id = resp.chat_id.clone();
                        let _ = self.router.archive(&tag_sess, true).await;
                    }
                    Some(resp.chat_id)
                }
                Err(e) => {
                    warn!("Could not spawn updated chat: {:?}", e);
                    None
                }
            }
        };

        // If a new chat session was successfully created, archive the old one
        if new_chat_id_opt.is_some() {
            let _ = self.router.archive(&old_session, true).await;
        }

        let now = current_timestamp();
        let mut map = self.sessions.write().await;
        let session = map
            .get_mut(&channel_id)
            .ok_or_else(|| BotError::Session("No active session found for this channel".into()))?;

        if let Some(new_id) = new_chat_id_opt {
            session.chat_id = new_id;
        }
        session.harness = harness_name.to_string();
        session.model = Some(model_name.to_string());
        session.effort = effort.map(|e| e.to_string());
        session.handoff_context = handoff_context;
        session.last_active_at = now;
        let cloned = session.clone();
        drop(map);

        self.save_sessions().await?;
        let _ = self
            .record_choice(harness_name, Some(model_name), effort)
            .await;
        Ok(cloned)
    }

    /// Update effort level for an existing session
    pub async fn set_effort(&self, channel_id: u64, effort: &str) -> BotResult<SessionData> {
        let (harness_name, existing_model) = {
            let map = self.sessions.read().await;
            let session = map.get(&channel_id).ok_or_else(|| {
                BotError::Session("No active session found for this channel".into())
            })?;
            let h = RIG_HARNESS_ID.to_string();
            (h, session.model.clone())
        };

        let model_name = match existing_model
            .filter(|m| !m.trim().is_empty() && !m.eq_ignore_ascii_case("default"))
        {
            Some(m) => m,
            None => self
                .get_preferred_model_for_harness(&harness_name)
                .await
                .unwrap_or_else(|| "default".to_string()),
        };

        self.set_harness_model_and_effort(channel_id, &harness_name, &model_name, Some(effort))
            .await
    }

    /// Update harness and model for a channel/thread session
    pub async fn set_harness_and_model(
        &self,
        channel_id: u64,
        harness_name: &str,
        model_name: &str,
    ) -> BotResult<SessionData> {
        self.set_harness_model_and_effort(channel_id, harness_name, model_name, None)
            .await
    }

    /// Update model for a channel/thread session
    pub async fn set_model(&self, channel_id: u64, model_name: &str) -> BotResult<SessionData> {
        let (harness_name, effort) = {
            let map = self.sessions.read().await;
            let session = map.get(&channel_id).ok_or_else(|| {
                BotError::Session("No active session found for this channel".into())
            })?;
            (session.harness.clone(), session.effort.clone())
        };

        self.set_harness_model_and_effort(channel_id, &harness_name, model_name, effort.as_deref())
            .await
    }

    /// Retrieve and clear any pending handoff context for the given channel.
    pub async fn take_handoff_context(&self, channel_id: u64) -> Option<String> {
        let ctx = {
            let mut map = self.sessions.write().await;
            map.get_mut(&channel_id)
                .and_then(|session| session.handoff_context.take())
        };
        if ctx.is_some() {
            let _ = self.save_sessions().await;
        }
        ctx
    }

    /// Reset / recreate a session for a channel or thread
    pub async fn reset_session(
        &self,
        channel_id: u64,
        name: &str,
        guild_id: Option<u64>,
        is_thread: bool,
        parent_channel_id: Option<u64>,
    ) -> BotResult<SessionData> {
        let old_session = {
            let mut map = self.sessions.write().await;
            map.remove(&channel_id)
        };

        if let Some(ref old) = old_session {
            let _ = self.router.archive(old, true).await;
        }

        if is_thread {
            let parent_id = parent_channel_id.unwrap_or(0);
            self.get_or_create_thread_session(channel_id, name, parent_id, None, guild_id)
                .await
        } else {
            self.get_or_create_channel_session(channel_id, name, guild_id)
                .await
        }
    }

    /// Mark session as active
    pub async fn touch_session(&self, channel_id: u64) {
        let mut map = self.sessions.write().await;
        if let Some(session) = map.get_mut(&channel_id) {
            session.last_active_at = current_timestamp();
        }
    }
}
