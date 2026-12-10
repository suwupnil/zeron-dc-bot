pub mod cdp;
pub mod engine;
pub mod server;

use std::path::PathBuf;
use std::sync::Arc;

use crate::browser::cdp::CdpBrowserEngine;
use crate::browser::engine::{BrowserEngine, BrowserStatus};
use crate::error::BotResult;

/// Configuration for the shared persistent Chromium browser & Activity UI.
#[derive(Debug, Clone)]
pub struct BrowserConfig {
    pub cdp_port: u16,
    pub ui_port: u16,
    pub profile_dir: PathBuf,
    pub binary_path: Option<String>,
    pub devtools_mcp_command: String,
}

impl Default for BrowserConfig {
    fn default() -> Self {
        Self {
            cdp_port: 9222,
            ui_port: 7692,
            profile_dir: PathBuf::from("./browser_profile"),
            binary_path: None,
            devtools_mcp_command: "chrome-devtools-mcp".to_string(),
        }
    }
}

/// Manages the shared `BrowserEngine` instance and its `/preview/{ui_port}` web server.
#[derive(Clone)]
pub struct BrowserManager {
    config: BrowserConfig,
    engine: Arc<dyn BrowserEngine>,
}

impl BrowserManager {
    pub fn new(config: BrowserConfig) -> Self {
        let engine = Arc::new(CdpBrowserEngine::new(
            config.cdp_port,
            config.ui_port,
            config.profile_dir.clone(),
            config.binary_path.clone(),
        ));
        Self { config, engine }
    }

    pub fn config(&self) -> &BrowserConfig {
        &self.config
    }

    pub fn ui_port(&self) -> u16 {
        self.config.ui_port
    }

    pub fn cdp_port(&self) -> u16 {
        self.config.cdp_port
    }

    pub fn cdp_http_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.config.cdp_port)
    }

    pub fn engine(&self) -> Arc<dyn BrowserEngine> {
        Arc::clone(&self.engine)
    }

    pub async fn ensure_started(&self) -> BotResult<()> {
        self.engine.start().await
    }

    pub async fn health(&self) -> BrowserStatus {
        self.engine.health().await
    }

    pub async fn start_ui_server(&self) -> std::io::Result<std::net::SocketAddr> {
        server::spawn_browser_ui_server(Arc::clone(&self.engine), self.config.ui_port).await
    }
}
