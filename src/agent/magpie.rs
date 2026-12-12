use crate::agent::ModelInfo;
use crate::config::{normalize_magpie_gateway_url, Config};
use crate::error::{BotError, BotResult};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

const MODELS_CACHE_TTL: Duration = Duration::from_secs(30);
const DEFAULT_MAGPIE_GATEWAY_URL: &str = "http://127.0.0.1:3425/v1";

type ModelsCache = Arc<Mutex<Option<(Instant, Vec<ModelInfo>)>>>;

/// HTTP client for Magpie's OpenAI-compatible `/v1` gateway.
#[derive(Clone)]
pub struct MagpieClient {
    base_url: String,
    api_key: Option<String>,
    http: reqwest::Client,
    models_cache: ModelsCache,
}

#[derive(Debug, Deserialize)]
struct GatewayJson {
    addr: Option<String>,
    url: Option<String>,
    gateway_url: Option<String>,
}

/// Model entry written by Magpie's `sidnorez.agent.mjs` plugin into
/// `~/.config/sidnorez/magpie.json`.
#[derive(Debug, Clone, Deserialize)]
pub struct MagpieAgentModelEntry {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub efforts: Option<Vec<String>>,
}

/// Configuration written by Magpie's `sidnorez.agent.mjs` plugin.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MagpieAgentConfig {
    #[serde(default)]
    pub gateway_url: Option<String>,
    #[serde(default)]
    pub gateway_key: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub models: Option<Vec<MagpieAgentModelEntry>>,
}

impl MagpieAgentConfig {
    /// Resolve the default path `~/.config/sidnorez/magpie.json` (or `SIDNOREZ_MAGPIE_CONFIG`).
    pub fn default_path() -> Option<PathBuf> {
        if let Some(explicit) = non_empty_env("SIDNOREZ_MAGPIE_CONFIG") {
            let expanded = shellexpand::tilde(&explicit);
            return Some(PathBuf::from(expanded.as_ref()));
        }
        if let Some(xdg) = non_empty_env("XDG_CONFIG_HOME") {
            return Some(PathBuf::from(xdg).join("sidnorez/magpie.json"));
        }
        non_empty_env("HOME").map(|h| PathBuf::from(h).join(".config/sidnorez/magpie.json"))
    }

    /// Load `magpie.json` if it exists and is valid JSON.
    pub fn load_default() -> Option<Self> {
        let path = Self::default_path()?;
        Self::load_from_path(&path)
    }

    pub fn load_from_path(path: &Path) -> Option<Self> {
        let raw = std::fs::read_to_string(path).ok()?;
        let mut cfg: Self = serde_json::from_str(&raw).ok()?;
        cfg.gateway_url = cfg
            .gateway_url
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        cfg.gateway_key = cfg
            .gateway_key
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        cfg.model = cfg
            .model
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Some(cfg)
    }

    /// Convert the plugin-curated `models` list (when present and non-empty) to `ModelInfo`.
    pub fn into_model_infos(self) -> Option<Vec<ModelInfo>> {
        let entries = self.models?;
        if entries.is_empty() {
            return None;
        }
        Some(
            entries
                .into_iter()
                .map(|m| ModelInfo {
                    id: m.id,
                    label: m
                        .name
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()),
                    description: None,
                    reasoning_levels: m.efforts.unwrap_or_default(),
                    context_window: None,
                })
                .collect(),
        )
    }
}

#[derive(Debug, Deserialize)]
struct MagpieModelsEnvelope {
    #[serde(default)]
    data: Vec<MagpieModelEntry>,
}

#[derive(Debug, Deserialize)]
struct MagpieModelEntry {
    id: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    magpie_label: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    reasoning_levels: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    supported_reasoning_levels: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    context_length: Option<u64>,
    #[serde(default)]
    context_window: Option<u64>,
    #[serde(default)]
    max_context_length: Option<u64>,
    #[serde(default)]
    input_token_limit: Option<u64>,
}

impl MagpieClient {
    /// Construct a client targeting the given Magpie base URL (normalized to end with `/v1`).
    pub fn new(base_url: impl Into<String>, api_key: Option<String>) -> Self {
        let normalized = normalize_magpie_gateway_url(&base_url.into());
        let http = reqwest::Client::builder()
            .user_agent("sidnorez/1.0")
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            base_url: normalized,
            api_key: api_key
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            http,
            models_cache: Arc::new(Mutex::new(None)),
        }
    }

    /// Construct a client using `Config::magpie_gateway_url` and `Config::magpie_gateway_key`.
    pub fn from_config(config: &Config) -> Self {
        Self::new(
            config.magpie_gateway_url.clone(),
            config.magpie_gateway_key.clone(),
        )
    }

    /// Resolve the Magpie `/v1` gateway URL from environment variables or `gateway.json`.
    pub fn resolve_gateway_url() -> String {
        if let Some(url) = non_empty_env("MAGPIE_GATEWAY_URL") {
            return normalize_magpie_gateway_url(&url);
        }
        if let Some(addr) = non_empty_env("MAGPIE_ADDR") {
            return normalize_magpie_gateway_url(&addr);
        }
        let xdg = non_empty_env("XDG_CONFIG_HOME").map(PathBuf::from);
        let home = non_empty_env("HOME").map(PathBuf::from);
        resolve_gateway_url_from_dirs(xdg.as_deref(), home.as_deref())
    }

    /// Normalized `/v1` base URL.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Optional bearer token for remote Magpie gateways.
    pub fn api_key(&self) -> Option<&str> {
        self.api_key.as_deref()
    }

    /// Shared HTTP client with connection pooling.
    pub fn http_client(&self) -> &reqwest::Client {
        &self.http
    }

    /// Full URL for `GET /v1/models`.
    pub fn models_url(&self) -> String {
        format!("{}/models", self.base_url)
    }

    /// Full URL for `POST /v1/chat/completions`.
    pub fn chat_completions_url(&self) -> String {
        format!("{}/chat/completions", self.base_url)
    }

    /// Derive the external Magpie Memory Streamable HTTP MCP URL (`<origin>/mcp/magpie/memory`).
    pub fn memory_mcp_url(&self) -> String {
        let trimmed = self.base_url.trim_end_matches('/');
        let origin = trimmed.strip_suffix("/v1").unwrap_or(trimmed);
        format!("{}/mcp/magpie/memory", origin)
    }

    /// Build Magpie caller metadata and optional auth headers for gateway requests.
    pub fn caller_headers(
        &self,
        work_dir: Option<&str>,
        session_id: Option<&str>,
        effort: Option<&str>,
    ) -> HeaderMap {
        let mut headers = HeaderMap::new();
        insert_header(&mut headers, "x-magpie-caller-agent", "sidnorez");
        insert_header(&mut headers, "x-magpie-caller-via", "discord");

        if let Some(dir) = work_dir.map(str::trim).filter(|s| !s.is_empty()) {
            insert_header(&mut headers, "x-magpie-work-dir", dir);
        }
        if let Some(sess) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
            insert_header(&mut headers, "x-magpie-session", sess);
        }
        if let Some(eff) = effort.map(str::trim).filter(|s| !s.is_empty()) {
            insert_header(&mut headers, "x-magpie-effort", eff);
        }
        if let Some(ref key) = self.api_key {
            if let Ok(val) = HeaderValue::from_str(&format!("Bearer {}", key)) {
                headers.insert(AUTHORIZATION, val);
            }
        }

        headers
    }

    /// Clear the 30-second `/v1/models` cache.
    pub async fn invalidate_cache(&self) {
        let mut guard = self.models_cache.lock().await;
        *guard = None;
    }

    /// Return `true` if `GET /v1/models` succeeds.
    pub async fn health_check(&self) -> bool {
        self.fetch_gateway_models().await.is_ok()
    }

    /// Fetch available models: prefers Magpie agent plugin's curated list (`~/.config/sidnorez/magpie.json`),
    /// falling back to `GET /v1/models` with a 30-second in-memory cache.
    pub async fn list_models(&self) -> BotResult<Vec<ModelInfo>> {
        if let Some(curated) = MagpieAgentConfig::load_default().and_then(|c| c.into_model_infos())
        {
            return Ok(curated);
        }

        {
            let guard = self.models_cache.lock().await;
            if let Some((cached_at, ref models)) = *guard {
                if cached_at.elapsed() < MODELS_CACHE_TTL {
                    return Ok(models.clone());
                }
            }
        }

        let models = self.fetch_gateway_models().await?;

        {
            let mut guard = self.models_cache.lock().await;
            *guard = Some((Instant::now(), models.clone()));
        }

        Ok(models)
    }

    async fn fetch_gateway_models(&self) -> BotResult<Vec<ModelInfo>> {
        let mut req = self.http.get(self.models_url());
        if let Some(ref key) = self.api_key {
            req = req.bearer_auth(key);
        }

        let resp = req
            .send()
            .await
            .map_err(|e| BotError::Http(format!("Magpie /v1/models request failed: {}", e)))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(BotError::Http(format!(
                "Magpie /v1/models returned HTTP {}: {}",
                status, body
            )));
        }

        let body_bytes = resp
            .bytes()
            .await
            .map_err(|e| BotError::Http(format!("Failed to read Magpie /v1/models body: {}", e)))?;

        let entries: Vec<MagpieModelEntry> =
            if let Ok(envelope) = serde_json::from_slice::<MagpieModelsEnvelope>(&body_bytes) {
                envelope.data
            } else {
                serde_json::from_slice::<Vec<MagpieModelEntry>>(&body_bytes).map_err(|e| {
                    BotError::Http(format!("Failed to parse Magpie /v1/models JSON: {}", e))
                })?
            };

        let models: Vec<ModelInfo> = entries.into_iter().map(map_model_entry).collect();
        Ok(models)
    }
}

fn map_model_entry(entry: MagpieModelEntry) -> ModelInfo {
    let display_name = entry
        .display_name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let magpie_label = entry
        .magpie_label
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let description = entry
        .description
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let label = display_name.or_else(|| magpie_label.clone());
    let resolved_description =
        description.or_else(|| magpie_label.filter(|m| label.as_deref() != Some(m.as_str())));

    let reasoning_levels = extract_reasoning_levels(
        entry.supported_reasoning_levels.as_deref(),
        entry.reasoning_levels.as_deref(),
    );

    let context_window = entry
        .context_window
        .or(entry.context_length)
        .or(entry.max_context_length)
        .or(entry.input_token_limit);

    ModelInfo {
        id: entry.id,
        label,
        description: resolved_description,
        reasoning_levels,
        context_window,
    }
}

/// Extract reasoning effort levels, preferring `supported_reasoning_levels` over `reasoning_levels`.
pub fn extract_reasoning_levels(
    supported: Option<&[serde_json::Value]>,
    legacy: Option<&[serde_json::Value]>,
) -> Vec<String> {
    let parsed_supported = parse_level_list(supported);
    if !parsed_supported.is_empty() {
        return parsed_supported;
    }
    parse_level_list(legacy)
}

fn parse_level_list(values: Option<&[serde_json::Value]>) -> Vec<String> {
    let Some(items) = values else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let extracted = match item {
            serde_json::Value::String(s) => Some(s.trim().to_string()),
            serde_json::Value::Object(map) => ["effort", "level", "id", "name"]
                .iter()
                .find_map(|k| map.get(*k).and_then(|v| v.as_str()))
                .map(|s| s.trim().to_string()),
            _ => None,
        };
        if let Some(level) = extracted.filter(|s| !s.is_empty()) {
            if !out.contains(&level) {
                out.push(level);
            }
        }
    }
    out
}

/// Read a Magpie `gateway.json` file and return a normalized `/v1` URL if present.
pub fn read_gateway_json(path: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let parsed: GatewayJson = serde_json::from_str(&raw).ok()?;
    let addr = parsed
        .addr
        .or(parsed.url)
        .or(parsed.gateway_url)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;
    Some(normalize_magpie_gateway_url(&addr))
}

fn resolve_gateway_url_from_dirs(xdg: Option<&Path>, home: Option<&Path>) -> String {
    let mut candidates = Vec::new();
    if let Some(xdg_dir) = xdg {
        candidates.push(xdg_dir.join("magpie").join("gateway.json"));
    }
    if let Some(home_dir) = home {
        candidates.push(home_dir.join(".config").join("magpie").join("gateway.json"));
        if cfg!(target_os = "macos") {
            candidates.push(
                home_dir
                    .join("Library")
                    .join("Application Support")
                    .join("magpie")
                    .join("gateway.json"),
            );
        }
    }

    for candidate in candidates {
        if let Some(url) = read_gateway_json(&candidate) {
            return url;
        }
    }

    DEFAULT_MAGPIE_GATEWAY_URL.to_string()
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn insert_header(headers: &mut HeaderMap, name: &'static str, value: &str) {
    if let (Ok(header_name), Ok(header_val)) = (
        HeaderName::from_bytes(name.as_bytes()),
        HeaderValue::from_str(value),
    ) {
        headers.insert(header_name, header_val);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::State, http::HeaderMap as AxumHeaderMap, routing::get, Json, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Clone)]
    struct MockServerState {
        hits: Arc<AtomicUsize>,
        last_auth: Arc<Mutex<Option<String>>>,
    }

    async fn handle_models(
        State(state): State<MockServerState>,
        headers: AxumHeaderMap,
    ) -> Json<serde_json::Value> {
        state.hits.fetch_add(1, Ordering::SeqCst);
        let auth = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        *state.last_auth.lock().await = auth;

        Json(serde_json::json!({
            "object": "list",
            "data": [
                {
                    "id": "claude-sonnet-4-6",
                    "display_name": "Claude Sonnet 4.6",
                    "magpie_label": "anthropic/claude-sonnet-4-6",
                    "description": "Fast reasoning model",
                    "reasoning": true,
                    "reasoning_levels": ["low", "high"],
                    "supported_reasoning_levels": ["low", "medium", "high"]
                },
                {
                    "id": "gpt-5.4",
                    "magpie_label": "openai/gpt-5.4",
                    "reasoning_levels": [{"effort": "medium"}, {"effort": "high"}]
                }
            ]
        }))
    }

    async fn spawn_mock_server() -> (String, MockServerState) {
        let state = MockServerState {
            hits: Arc::new(AtomicUsize::new(0)),
            last_auth: Arc::new(Mutex::new(None)),
        };
        let app = Router::new()
            .route("/v1/models", get(handle_models))
            .with_state(state.clone());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock listener");
        let addr = listener.local_addr().expect("mock local_addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{}", addr), state)
    }

    #[tokio::test]
    async fn test_magpie_list_models_parsing_and_cache() {
        let (base, state) = spawn_mock_server().await;
        let client = MagpieClient::new(base, Some("secret-key".to_string()));

        let models = client.list_models().await.expect("first list_models");
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "claude-sonnet-4-6");
        assert_eq!(models[0].label.as_deref(), Some("Claude Sonnet 4.6"));
        assert_eq!(
            models[0].description.as_deref(),
            Some("Fast reasoning model")
        );
        assert_eq!(
            models[0].reasoning_levels,
            vec!["low".to_string(), "medium".to_string(), "high".to_string()]
        );

        assert_eq!(models[1].id, "gpt-5.4");
        assert_eq!(models[1].label.as_deref(), Some("openai/gpt-5.4"));
        assert_eq!(
            models[1].reasoning_levels,
            vec!["medium".to_string(), "high".to_string()]
        );

        assert_eq!(state.hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            state.last_auth.lock().await.as_deref(),
            Some("Bearer secret-key")
        );

        // Second call within 30s should hit the cache.
        let cached = client.list_models().await.expect("cached list_models");
        assert_eq!(cached, models);
        assert_eq!(state.hits.load(Ordering::SeqCst), 1);

        // Invalidating cache forces a fresh HTTP request.
        client.invalidate_cache().await;
        let refreshed = client.list_models().await.expect("refreshed list_models");
        assert_eq!(refreshed.len(), 2);
        assert_eq!(state.hits.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn test_gateway_json_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let magpie_dir = dir.path().join("magpie");
        std::fs::create_dir_all(&magpie_dir).unwrap();
        let gw_path = magpie_dir.join("gateway.json");
        std::fs::write(&gw_path, r#"{"addr":"127.0.0.1:4555"}"#).unwrap();

        let resolved = resolve_gateway_url_from_dirs(Some(dir.path()), None);
        assert_eq!(resolved, "http://127.0.0.1:4555/v1");

        let fallback = resolve_gateway_url_from_dirs(Some(&dir.path().join("missing")), None);
        assert_eq!(fallback, "http://127.0.0.1:3425/v1");
    }

    #[test]
    fn test_caller_headers() {
        let client = MagpieClient::new("127.0.0.1:3425", Some("gw-token".to_string()));
        let headers = client.caller_headers(Some("/repo/app"), Some("chat-123"), Some("high"));

        assert_eq!(
            headers
                .get("x-magpie-caller-agent")
                .and_then(|v| v.to_str().ok()),
            Some("sidnorez")
        );
        assert_eq!(
            headers
                .get("x-magpie-caller-via")
                .and_then(|v| v.to_str().ok()),
            Some("discord")
        );
        assert_eq!(
            headers
                .get("x-magpie-work-dir")
                .and_then(|v| v.to_str().ok()),
            Some("/repo/app")
        );
        assert_eq!(
            headers
                .get("x-magpie-session")
                .and_then(|v| v.to_str().ok()),
            Some("chat-123")
        );
        assert_eq!(
            headers.get("x-magpie-effort").and_then(|v| v.to_str().ok()),
            Some("high")
        );
        assert_eq!(
            headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()),
            Some("Bearer gw-token")
        );
    }

    #[test]
    fn test_magpie_agent_config_and_memory_mcp_url() {
        let client = MagpieClient::new("http://127.0.0.1:3425/v1", None);
        assert_eq!(
            client.memory_mcp_url(),
            "http://127.0.0.1:3425/mcp/magpie/memory"
        );

        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("magpie.json");
        std::fs::write(
            &path,
            r#"{
                "gatewayUrl": "http://127.0.0.1:3425/v1",
                "gatewayKey": "magpie-sidnorez",
                "model": "devin/swe-2-flash",
                "models": [
                    {
                        "id": "devin/swe-2-flash",
                        "name": "SWE-2 Flash · Devin",
                        "efforts": ["medium", "high", "max"]
                    }
                ]
            }"#,
        )
        .unwrap();

        let cfg = MagpieAgentConfig::load_from_path(&path).unwrap();
        assert_eq!(cfg.gateway_url.as_deref(), Some("http://127.0.0.1:3425/v1"));
        assert_eq!(cfg.gateway_key.as_deref(), Some("magpie-sidnorez"));
        assert_eq!(cfg.model.as_deref(), Some("devin/swe-2-flash"));
        let models = cfg.into_model_infos().unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "devin/swe-2-flash");
        assert_eq!(models[0].label.as_deref(), Some("SWE-2 Flash · Devin"));
        assert_eq!(models[0].reasoning_levels, vec!["medium", "high", "max"]);
    }
}
