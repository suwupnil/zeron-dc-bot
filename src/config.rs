use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Config {
    pub discord_token: String,
    pub application_id: Option<u64>,
    pub guild_id: Option<u64>,
    pub default_harness: String,
    pub default_model: Option<String>,
    pub default_project_dir: PathBuf,
    pub auto_create_sessions: bool,
    pub command_prefix: String,
    pub session_storage_path: PathBuf,
    pub cloudflare_account_id: Option<String>,
    pub cloudflare_api_token: Option<String>,
    pub cloudflare_refresh_token: Option<String>,
    pub cloudflare_model: String,
    pub cloudflare_ai_endpoint: Option<String>,
    pub magpie_url: Option<String>,
    pub update_secret: Option<String>,
    pub terminal_bridge_url: String,
    pub terminal_secret: Option<String>,
    pub media_cache_dir: PathBuf,
    pub media_max_image_bytes: u64,
    pub media_max_audio_bytes: u64,
    pub media_max_file_bytes: u64,
    pub ffmpeg_path: String,
    pub stt_provider: String,
    pub stt_model: String,
    pub groq_api_key: Option<String>,
    pub openai_api_key: Option<String>,
    pub ocr_provider: String,
    pub ocr_model: String,
    pub tesseract_path: String,
    pub magpie_gateway_url: String,
    pub magpie_gateway_key: Option<String>,
    pub magpie_memory_mcp_url: Option<String>,
    pub sqlite_db_path: PathBuf,
    pub internal_http_bind: String,
    pub mcp_auth_token: String,
    pub dashboard_secret: String,
    pub approval_timeout_secs: u64,
    pub github_token: Option<String>,
    pub github_repo: Option<String>,
    pub browser_cdp_port: u16,
    pub browser_ui_port: u16,
    pub browser_profile_dir: PathBuf,
    pub browser_bin: Option<String>,
    pub chrome_devtools_mcp_cmd: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            discord_token: String::new(),
            application_id: None,
            guild_id: None,
            default_harness: "rig".to_string(),
            default_model: None,
            default_project_dir: PathBuf::from("."),
            auto_create_sessions: true,
            command_prefix: "!z".to_string(),
            session_storage_path: PathBuf::from("./sessions.json"),
            cloudflare_account_id: None,
            cloudflare_api_token: None,
            cloudflare_refresh_token: None,
            cloudflare_model: "@cf/cloudflare/clef-flash".to_string(),
            cloudflare_ai_endpoint: None,
            magpie_url: None,
            update_secret: None,
            terminal_bridge_url: "http://127.0.0.1:7681".to_string(),
            terminal_secret: None,
            media_cache_dir: PathBuf::from("./media_cache"),
            media_max_image_bytes: 25_000_000,
            media_max_audio_bytes: 25_000_000,
            media_max_file_bytes: 50_000_000,
            ffmpeg_path: "ffmpeg".to_string(),
            stt_provider: "cloudflare".to_string(),
            stt_model: "@cf/openai/whisper".to_string(),
            groq_api_key: None,
            openai_api_key: None,
            ocr_provider: "cloudflare".to_string(),
            ocr_model: "@cf/llava-hf/llava-1.5-7b-hf".to_string(),
            tesseract_path: "tesseract".to_string(),
            magpie_gateway_url: "http://127.0.0.1:3425/v1".to_string(),
            magpie_gateway_key: None,
            magpie_memory_mcp_url: None,
            sqlite_db_path: PathBuf::from("./sidnorez.db"),
            internal_http_bind: "127.0.0.1:7690".to_string(),
            mcp_auth_token: "test-mcp-token".to_string(),
            dashboard_secret: "test-dashboard-secret".to_string(),
            approval_timeout_secs: 300,
            github_token: None,
            github_repo: None,
            browser_cdp_port: 9222,
            browser_ui_port: 7692,
            browser_profile_dir: PathBuf::from("./browser_profile"),
            browser_bin: None,
            chrome_devtools_mcp_cmd: "chrome-devtools-mcp".to_string(),
        }
    }
}

impl Config {
    pub fn from_env() -> Result<Self> {
        Self::from_env_internal(true)
    }

    pub fn from_env_no_dotenv() -> Result<Self> {
        Self::from_env_internal(false)
    }

    fn from_env_internal(load_dotenv: bool) -> Result<Self> {
        if load_dotenv {
            let _ = dotenvy::dotenv();
        }

        let discord_token = std::env::var("DISCORD_TOKEN")
            .context("DISCORD_TOKEN environment variable is required")?;

        let application_id = std::env::var("APPLICATION_ID")
            .ok()
            .and_then(|s| s.parse::<u64>().ok());

        let guild_id = std::env::var("GUILD_ID")
            .ok()
            .and_then(|s| s.parse::<u64>().ok());

        let default_harness =
            std::env::var("DEFAULT_HARNESS").unwrap_or_else(|_| "rig".to_string());

        let magpie_agent_cfg = crate::agent::MagpieAgentConfig::load_default();

        let default_model = non_empty_env("DEFAULT_MODEL")
            .or_else(|| magpie_agent_cfg.as_ref().and_then(|c| c.model.clone()));

        let default_project_dir = std::env::var("DEFAULT_PROJECT_DIR")
            .map(|s| {
                let expanded = shellexpand::tilde(&s);
                PathBuf::from(expanded.as_ref())
            })
            .unwrap_or_else(|_| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

        let auto_create_sessions = std::env::var("AUTO_CREATE_SESSIONS")
            .map(|v| v.to_lowercase() == "true" || v == "1")
            .unwrap_or(true);

        let command_prefix = std::env::var("COMMAND_PREFIX").unwrap_or_else(|_| "!z".to_string());

        let session_storage_path = std::env::var("SESSION_STORAGE_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("./sessions.json"));

        let cloudflare_account_id = std::env::var("CLOUDFLARE_ACCOUNT_ID").ok();
        let cloudflare_api_token = std::env::var("CLOUDFLARE_API_TOKEN").ok();
        let cloudflare_refresh_token = std::env::var("CLOUDFLARE_REFRESH_TOKEN")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let cloudflare_model = std::env::var("CLOUDFLARE_MODEL")
            .unwrap_or_else(|_| "@cf/cloudflare/clef-flash".to_string());
        let cloudflare_ai_endpoint = std::env::var("CLOUDFLARE_AI_ENDPOINT").ok();
        let magpie_url = std::env::var("MAGPIE_URL").ok();
        let update_secret = std::env::var("UPDATE_SECRET").ok();
        let terminal_bridge_url = std::env::var("TERMINAL_BRIDGE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "http://127.0.0.1:7681".to_string());
        let terminal_secret = std::env::var("TERMINAL_SECRET")
            .ok()
            .filter(|s| !s.trim().is_empty());

        let media_cache_dir = std::env::var("MEDIA_CACHE_DIR")
            .map(|s| {
                let expanded = shellexpand::tilde(&s);
                PathBuf::from(expanded.as_ref())
            })
            .unwrap_or_else(|_| PathBuf::from("./media_cache"));

        let media_max_image_bytes = std::env::var("MEDIA_MAX_IMAGE_BYTES")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(25_000_000);

        let media_max_audio_bytes = std::env::var("MEDIA_MAX_AUDIO_BYTES")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(25_000_000);

        let media_max_file_bytes = std::env::var("MEDIA_MAX_FILE_BYTES")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(50_000_000);

        let ffmpeg_path = std::env::var("FFMPEG_PATH").unwrap_or_else(|_| "ffmpeg".to_string());

        let stt_provider =
            std::env::var("STT_PROVIDER").unwrap_or_else(|_| "cloudflare".to_string());

        let stt_model = std::env::var("STT_MODEL").unwrap_or_else(|_| {
            match stt_provider.to_lowercase().as_str() {
                "groq" => "whisper-large-v3-turbo".to_string(),
                "openai" => "whisper-1".to_string(),
                _ => "@cf/openai/whisper".to_string(),
            }
        });

        let groq_api_key = std::env::var("GROQ_API_KEY")
            .ok()
            .filter(|s| !s.trim().is_empty());

        let openai_api_key = std::env::var("OPENAI_API_KEY")
            .ok()
            .filter(|s| !s.trim().is_empty());

        let ocr_provider =
            std::env::var("OCR_PROVIDER").unwrap_or_else(|_| "cloudflare".to_string());

        let ocr_model = std::env::var("OCR_MODEL")
            .unwrap_or_else(|_| "@cf/llava-hf/llava-1.5-7b-hf".to_string());

        let tesseract_path =
            std::env::var("TESSERACT_PATH").unwrap_or_else(|_| "tesseract".to_string());

        let magpie_gateway_url = non_empty_env("MAGPIE_GATEWAY_URL")
            .map(|u| normalize_magpie_gateway_url(&u))
            .or_else(|| non_empty_env("MAGPIE_ADDR").map(|a| normalize_magpie_gateway_url(&a)))
            .or_else(|| {
                magpie_agent_cfg
                    .as_ref()
                    .and_then(|c| c.gateway_url.as_deref())
                    .map(normalize_magpie_gateway_url)
            })
            .or_else(discover_magpie_gateway_url)
            .unwrap_or_else(|| "http://127.0.0.1:3425/v1".to_string());

        let magpie_gateway_key = non_empty_env("MAGPIE_GATEWAY_KEY")
            .or_else(|| magpie_agent_cfg.and_then(|c| c.gateway_key));

        let magpie_memory_mcp_url = match non_empty_env("MAGPIE_MEMORY_MCP_URL") {
            Some(v) if matches!(v.to_ascii_lowercase().as_str(), "none" | "off" | "disabled") => {
                None
            }
            Some(v) => Some(v),
            None => {
                let origin = magpie_gateway_url
                    .trim_end_matches('/')
                    .strip_suffix("/v1")
                    .unwrap_or(magpie_gateway_url.trim_end_matches('/'));
                Some(format!("{}/mcp/magpie/memory", origin))
            }
        };

        let sqlite_db_path = non_empty_env("SQLITE_DB_PATH")
            .map(|s| {
                let expanded = shellexpand::tilde(&s);
                PathBuf::from(expanded.as_ref())
            })
            .unwrap_or_else(|| PathBuf::from("./sidnorez.db"));

        let internal_http_bind =
            non_empty_env("INTERNAL_HTTP_BIND").unwrap_or_else(|| "127.0.0.1:7690".to_string());

        let mcp_auth_token =
            non_empty_env("MCP_AUTH_TOKEN").unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

        let dashboard_secret =
            non_empty_env("DASHBOARD_SECRET").unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

        let approval_timeout_secs = std::env::var("APPROVAL_TIMEOUT_SECS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(300);

        let github_token = non_empty_env("GITHUB_TOKEN");

        let github_repo =
            non_empty_env("GITHUB_REPO").or_else(|| discover_github_repo(&default_project_dir));

        let browser_cdp_port = std::env::var("BROWSER_CDP_PORT")
            .ok()
            .and_then(|s| s.trim().parse::<u16>().ok())
            .filter(|p| *p >= 1024)
            .unwrap_or(9222);

        let browser_ui_port = std::env::var("BROWSER_UI_PORT")
            .ok()
            .and_then(|s| s.trim().parse::<u16>().ok())
            .filter(|p| *p >= 1024)
            .unwrap_or(7692);

        let browser_profile_dir = non_empty_env("BROWSER_PROFILE_DIR")
            .map(|s| {
                let expanded = shellexpand::tilde(&s);
                PathBuf::from(expanded.as_ref())
            })
            .unwrap_or_else(|| PathBuf::from("./browser_profile"));

        let browser_bin = non_empty_env("BROWSER_BIN");
        let chrome_devtools_mcp_cmd = non_empty_env("CHROME_DEVTOOLS_MCP_CMD")
            .unwrap_or_else(|| "chrome-devtools-mcp".to_string());

        Ok(Self {
            discord_token,
            application_id,
            guild_id,
            default_harness,
            default_model,
            default_project_dir,
            auto_create_sessions,
            command_prefix,
            session_storage_path,
            cloudflare_account_id,
            cloudflare_api_token,
            cloudflare_refresh_token,
            cloudflare_model,
            cloudflare_ai_endpoint,
            magpie_url,
            update_secret,
            terminal_bridge_url,
            terminal_secret,
            media_cache_dir,
            media_max_image_bytes,
            media_max_audio_bytes,
            media_max_file_bytes,
            ffmpeg_path,
            stt_provider,
            stt_model,
            groq_api_key,
            openai_api_key,
            ocr_provider,
            ocr_model,
            tesseract_path,
            magpie_gateway_url,
            magpie_gateway_key,
            magpie_memory_mcp_url,
            sqlite_db_path,
            internal_http_bind,
            mcp_auth_token,
            dashboard_secret,
            approval_timeout_secs,
            github_token,
            github_repo,
            browser_cdp_port,
            browser_ui_port,
            browser_profile_dir,
            browser_bin,
            chrome_devtools_mcp_cmd,
        })
    }
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn normalize_magpie_gateway_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("http://{}", trimmed)
    };
    if with_scheme.ends_with("/v1") {
        with_scheme
    } else {
        format!("{}/v1", with_scheme)
    }
}

fn discover_magpie_gateway_url() -> Option<String> {
    let mut candidates = Vec::new();
    if let Some(xdg) = non_empty_env("XDG_CONFIG_HOME") {
        candidates.push(PathBuf::from(xdg).join("magpie").join("gateway.json"));
    }
    if let Some(home) = non_empty_env("HOME") {
        let home_path = PathBuf::from(&home);
        candidates.push(
            home_path
                .join(".config")
                .join("magpie")
                .join("gateway.json"),
        );
        if cfg!(target_os = "macos") {
            candidates.push(
                home_path
                    .join("Library")
                    .join("Application Support")
                    .join("magpie")
                    .join("gateway.json"),
            );
        }
    }

    for path in candidates {
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(addr) = json.get("addr").and_then(|v| v.as_str()) {
                    let addr = addr.trim();
                    if !addr.is_empty() {
                        return Some(normalize_magpie_gateway_url(addr));
                    }
                }
            }
        }
    }
    None
}

pub fn discover_github_repo(project_dir: &Path) -> Option<String> {
    let git_config_path = project_dir.join(".git").join("config");
    let content = std::fs::read_to_string(git_config_path).ok()?;
    let mut in_origin = false;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_origin = line.eq_ignore_ascii_case("[remote \"origin\"]");
            continue;
        }
        if in_origin {
            if let Some(rest) = line.strip_prefix("url") {
                let rest = rest.trim_start();
                if let Some(url) = rest.strip_prefix('=') {
                    return parse_github_repo_from_remote_url(url.trim());
                }
            }
        }
    }
    None
}

pub fn parse_github_repo_from_remote_url(url: &str) -> Option<String> {
    let trimmed = url.trim().trim_end_matches('/');
    let slug = if let Some(rest) = trimmed.strip_prefix("git@github.com:") {
        rest
    } else if let Some(rest) = trimmed.strip_prefix("ssh://git@github.com/") {
        rest
    } else {
        let idx = trimmed.find("github.com/")?;
        &trimmed[idx + "github.com/".len()..]
    };

    let slug = slug.strip_suffix(".git").unwrap_or(slug);
    let mut parts = slug.split('/');
    let owner = parts.next()?.trim();
    let repo = parts.next()?.trim();
    if owner.is_empty() || repo.is_empty() || parts.next().is_some() {
        return None;
    }
    Some(format!("{}/{}", owner, repo))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn test_config_parsing() {
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::set_var("DISCORD_TOKEN", "test_token");
        std::env::set_var("APPLICATION_ID", "123456789012345678");
        std::env::set_var("DEFAULT_PROJECT_DIR", "/tmp/projects");
        std::env::set_var("MAGPIE_URL", "https://activity.example.com");
        std::env::set_var("UPDATE_SECRET", "super-secret-token");
        std::env::set_var("STT_PROVIDER", "cloudflare");
        std::env::set_var("STT_MODEL", "@cf/openai/whisper");
        std::env::remove_var("GROQ_API_KEY");
        std::env::remove_var("OPENAI_API_KEY");
        std::env::remove_var("CLOUDFLARE_REFRESH_TOKEN");

        let config = Config::from_env_no_dotenv().expect("Config should parse cleanly");
        assert_eq!(config.discord_token, "test_token");
        assert_eq!(config.application_id, Some(123456789012345678));
        assert_eq!(config.default_project_dir, PathBuf::from("/tmp/projects"));
        assert_eq!(
            config.magpie_url,
            Some("https://activity.example.com".to_string())
        );
        assert_eq!(config.update_secret, Some("super-secret-token".to_string()));
        assert_eq!(config.cloudflare_model, "@cf/cloudflare/clef-flash");
        assert_eq!(config.media_cache_dir, PathBuf::from("./media_cache"));
        assert_eq!(config.media_max_image_bytes, 25_000_000);
        assert_eq!(config.media_max_audio_bytes, 25_000_000);
        assert_eq!(config.media_max_file_bytes, 50_000_000);
        assert_eq!(config.ffmpeg_path, "ffmpeg");
        assert_eq!(config.stt_provider, "cloudflare");
        assert_eq!(config.stt_model, "@cf/openai/whisper");
        assert_eq!(config.groq_api_key, None);
        assert_eq!(config.openai_api_key, None);
        assert_eq!(config.cloudflare_refresh_token, None);
        assert_eq!(config.ocr_provider, "cloudflare");
        assert_eq!(config.ocr_model, "@cf/llava-hf/llava-1.5-7b-hf");
        assert_eq!(config.tesseract_path, "tesseract");

        // Test Groq STT parsing
        std::env::set_var("STT_PROVIDER", "groq");
        std::env::remove_var("STT_MODEL");
        std::env::set_var("GROQ_API_KEY", "gsk_test");

        let config_groq = Config::from_env_no_dotenv().expect("Config should parse cleanly");
        assert_eq!(config_groq.stt_provider, "groq");
        assert_eq!(config_groq.stt_model, "whisper-large-v3-turbo");
        assert_eq!(config_groq.groq_api_key, Some("gsk_test".to_string()));
    }

    #[test]
    fn test_v2_config_defaults_and_overrides() {
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::set_var("DISCORD_TOKEN", "test_token");
        std::env::set_var("DEFAULT_PROJECT_DIR", "/tmp/nonexistent-v2-project");
        for key in [
            "DEFAULT_BACKEND",
            "MAGPIE_GATEWAY_URL",
            "MAGPIE_ADDR",
            "MAGPIE_GATEWAY_KEY",
            "SQLITE_DB_PATH",
            "INTERNAL_HTTP_BIND",
            "DASHBOARD_SECRET",
            "APPROVAL_TIMEOUT_SECS",
            "GITHUB_TOKEN",
            "GITHUB_REPO",
        ] {
            std::env::remove_var(key);
        }

        let cfg = Config::from_env_no_dotenv().expect("v2 defaults should parse");
        assert!(cfg.magpie_gateway_url.ends_with("/v1"));
        assert_eq!(cfg.magpie_gateway_key, None);
        assert_eq!(cfg.sqlite_db_path, PathBuf::from("./sidnorez.db"));
        assert_eq!(cfg.internal_http_bind, "127.0.0.1:7690");
        assert!(!cfg.dashboard_secret.is_empty());
        assert_eq!(cfg.approval_timeout_secs, 300);
        assert_eq!(cfg.github_token, None);
        assert_eq!(cfg.github_repo, None);

        std::env::set_var("MAGPIE_GATEWAY_URL", "http://127.0.0.1:4444");
        std::env::set_var("MAGPIE_GATEWAY_KEY", "magpie-key-123");
        std::env::set_var("SQLITE_DB_PATH", "/tmp/custom-sidnorez.db");
        std::env::set_var("INTERNAL_HTTP_BIND", "127.0.0.1:7777");
        std::env::set_var("DASHBOARD_SECRET", "dash-secret");
        std::env::set_var("APPROVAL_TIMEOUT_SECS", "120");
        std::env::set_var("GITHUB_TOKEN", "ghp_test");
        std::env::set_var("GITHUB_REPO", "suwupnil/zeron-dc-bot");

        let overridden = Config::from_env_no_dotenv().expect("v2 overrides should parse");
        assert_eq!(overridden.magpie_gateway_url, "http://127.0.0.1:4444/v1");
        assert_eq!(
            overridden.magpie_gateway_key.as_deref(),
            Some("magpie-key-123")
        );
        assert_eq!(
            overridden.sqlite_db_path,
            PathBuf::from("/tmp/custom-sidnorez.db")
        );
        assert_eq!(overridden.internal_http_bind, "127.0.0.1:7777");
        assert_eq!(overridden.dashboard_secret, "dash-secret");
        assert_eq!(overridden.approval_timeout_secs, 120);
        assert_eq!(overridden.github_token.as_deref(), Some("ghp_test"));
        assert_eq!(
            overridden.github_repo.as_deref(),
            Some("suwupnil/zeron-dc-bot")
        );

        for key in [
            "DEFAULT_BACKEND",
            "MAGPIE_GATEWAY_URL",
            "MAGPIE_GATEWAY_KEY",
            "SQLITE_DB_PATH",
            "INTERNAL_HTTP_BIND",
            "DASHBOARD_SECRET",
            "APPROVAL_TIMEOUT_SECS",
            "GITHUB_TOKEN",
            "GITHUB_REPO",
        ] {
            std::env::remove_var(key);
        }
    }

    #[test]
    fn test_config_default_and_discovery_helpers() {
        let def = Config::default();
        assert_eq!(def.default_harness, "rig");
        assert_eq!(def.magpie_gateway_url, "http://127.0.0.1:3425/v1");
        assert_eq!(def.sqlite_db_path, PathBuf::from("./sidnorez.db"));
        assert_eq!(def.internal_http_bind, "127.0.0.1:7690");
        assert_eq!(def.approval_timeout_secs, 300);

        assert_eq!(
            normalize_magpie_gateway_url("127.0.0.1:3425"),
            "http://127.0.0.1:3425/v1"
        );
        assert_eq!(
            normalize_magpie_gateway_url("https://gw.example.com/v1/"),
            "https://gw.example.com/v1"
        );

        assert_eq!(
            parse_github_repo_from_remote_url("git@github.com:suwupnil/zeron-dc-bot.git"),
            Some("suwupnil/zeron-dc-bot".to_string())
        );
        assert_eq!(
            parse_github_repo_from_remote_url("https://github.com/suwupnil/zeron-dc-bot"),
            Some("suwupnil/zeron-dc-bot".to_string())
        );
        assert_eq!(
            parse_github_repo_from_remote_url("https://gitlab.com/org/repo.git"),
            None
        );

        let dir = tempfile::tempdir().unwrap();
        let git_dir = dir.path().join(".git");
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::write(
            git_dir.join("config"),
            "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = git@github.com:suwupnil/zeron-dc-bot.git\n",
        )
        .unwrap();
        assert_eq!(
            discover_github_repo(dir.path()),
            Some("suwupnil/zeron-dc-bot".to_string())
        );
    }
}
