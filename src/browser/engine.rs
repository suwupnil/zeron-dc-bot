use serde::{Deserialize, Serialize};

use crate::error::BotResult;

/// A single open browser tab / CDP page target.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrowserTab {
    pub id: String,
    pub title: String,
    pub url: String,
}

/// Runtime status of the browser engine.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserStatus {
    pub running: bool,
    pub cdp_port: u16,
    pub ui_port: u16,
    pub profile_dir: String,
    pub binary_path: Option<String>,
    pub active_tab_id: Option<String>,
}

/// Abstract browser engine interface so CDP (Chromium + TigerVNC/noVNC) can be swapped cleanly.
#[async_trait::async_trait]
pub trait BrowserEngine: Send + Sync {
    async fn start(&self) -> BotResult<()>;
    async fn stop(&self) -> BotResult<()>;
    async fn health(&self) -> BrowserStatus;
    async fn list_tabs(&self) -> BotResult<Vec<BrowserTab>>;
    async fn select_tab(&self, tab_id: &str) -> BotResult<()>;
    async fn new_tab(&self, url: Option<&str>) -> BotResult<BrowserTab>;
    async fn close_tab(&self, tab_id: &str) -> BotResult<()>;
    async fn navigate(&self, tab_id: &str, url: &str) -> BotResult<()>;
    async fn go_back(&self, tab_id: &str) -> BotResult<()>;
    async fn go_forward(&self, tab_id: &str) -> BotResult<()>;
    async fn reload(&self, tab_id: &str) -> BotResult<()>;
    /// Switch between headless (`false`) and VNC headful (`true`) mode on demand.
    async fn set_vnc_mode(&self, _enabled: bool) -> BotResult<bool> {
        Ok(false)
    }
}
