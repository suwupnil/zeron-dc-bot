use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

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

/// A JPEG screencast frame emitted by the active tab.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreencastFrame {
    pub tab_id: String,
    pub data: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MouseEventPayload {
    /// "mousePressed", "mouseReleased", or "mouseMoved"
    pub kind: String,
    pub x: f64,
    pub y: f64,
    /// "left", "right", "middle", or "none"
    #[serde(default = "default_mouse_button")]
    pub button: String,
    #[serde(default = "default_click_count")]
    pub click_count: i64,
    #[serde(default)]
    pub modifiers: i64,
}

fn default_mouse_button() -> String {
    "left".to_string()
}

fn default_click_count() -> i64 {
    1
}

#[derive(Debug, Clone, Deserialize)]
pub struct ScrollEventPayload {
    pub x: f64,
    pub y: f64,
    pub delta_x: f64,
    pub delta_y: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct KeyEventPayload {
    /// "keyDown", "keyUp", or "char"
    pub kind: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub windows_virtual_key_code: Option<i64>,
    #[serde(default)]
    pub modifiers: i64,
}

/// Abstract browser engine interface so CDP (`chrome-headless-shell`) can be swapped cleanly.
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
    async fn dispatch_mouse(&self, tab_id: &str, ev: MouseEventPayload) -> BotResult<()>;
    async fn dispatch_scroll(&self, tab_id: &str, ev: ScrollEventPayload) -> BotResult<()>;
    async fn dispatch_key(&self, tab_id: &str, ev: KeyEventPayload) -> BotResult<()>;
    async fn capture_frame(&self, _tab_id: &str) -> BotResult<Option<ScreencastFrame>> {
        Ok(None)
    }
    /// Switch between headless (`false`) and VNC headful (`true`) mode on demand.
    async fn set_vnc_mode(&self, _enabled: bool) -> BotResult<bool> {
        Ok(false)
    }
    fn subscribe_frames(&self) -> broadcast::Receiver<ScreencastFrame>;
}
