use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, mpsc, Mutex};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tracing::{debug, info};

use crate::browser::engine::{
    BrowserEngine, BrowserStatus, BrowserTab, KeyEventPayload, MouseEventPayload, ScreencastFrame,
    ScrollEventPayload,
};
use crate::error::{BotError, BotResult};

const VIEWPORT_WIDTH: u32 = 1280;
const VIEWPORT_HEIGHT: u32 = 800;

#[derive(Debug, Deserialize)]
struct CdpTargetEntry {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(rename = "type", default)]
    target_type: String,
    #[serde(rename = "webSocketDebuggerUrl", default)]
    ws_url: String,
}

struct ActiveCdpSession {
    tab_id: String,
    cmd_tx: mpsc::UnboundedSender<Value>,
    task: JoinHandle<()>,
}

/// CDP-backed browser engine using `chrome-headless-shell` (or Chromium) with a persistent profile.
pub struct CdpBrowserEngine {
    cdp_port: u16,
    ui_port: u16,
    profile_dir: PathBuf,
    configured_bin: Option<String>,
    http: reqwest::Client,
    child: Mutex<Option<Child>>,
    resolved_bin: Mutex<Option<String>>,
    active_session: Mutex<Option<ActiveCdpSession>>,
    last_frame: Arc<Mutex<Option<ScreencastFrame>>>,
    frame_tx: broadcast::Sender<ScreencastFrame>,
    next_id: AtomicU64,
    start_lock: Mutex<()>,
    vnc_mode: AtomicBool,
}

impl CdpBrowserEngine {
    pub fn new(
        cdp_port: u16,
        ui_port: u16,
        profile_dir: PathBuf,
        configured_bin: Option<String>,
    ) -> Self {
        let (frame_tx, _) = broadcast::channel(32);
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            cdp_port,
            ui_port,
            profile_dir,
            configured_bin,
            http,
            child: Mutex::new(None),
            resolved_bin: Mutex::new(None),
            active_session: Mutex::new(None),
            last_frame: Arc::new(Mutex::new(None)),
            frame_tx,
            next_id: AtomicU64::new(1),
            start_lock: Mutex::new(()),
            vnc_mode: AtomicBool::new(false),
        }
    }

    fn next_cdp_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    pub fn discover_browser_binary(configured: Option<&str>) -> Option<PathBuf> {
        if let Some(raw) = configured.map(str::trim).filter(|s| !s.is_empty()) {
            let p = PathBuf::from(raw);
            if p.is_file() {
                return Some(p);
            }
            if let Some(found) = find_in_path(raw) {
                return Some(found);
            }
        }

        for name in [
            "chrome-headless-shell",
            "chromium",
            "chromium-browser",
            "google-chrome",
        ] {
            if let Some(found) = find_in_path(name) {
                return Some(found);
            }
        }

        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            for base in [
                home.join(".local/share/sidnorez/browser"),
                home.join(".cache/ms-playwright"),
            ] {
                if let Some(found) = find_binary_recursive(&base, "chrome-headless-shell", 4) {
                    return Some(found);
                }
            }
        }

        for candidate in [
            "/usr/local/bin/chrome-headless-shell",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/usr/bin/google-chrome",
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        ] {
            let p = Path::new(candidate);
            if p.is_file() {
                return Some(p.to_path_buf());
            }
        }

        None
    }

    async fn is_cdp_alive(&self) -> bool {
        let url = format!("http://127.0.0.1:{}/json/version", self.cdp_port);
        match self
            .http
            .get(&url)
            .timeout(Duration::from_millis(800))
            .send()
            .await
        {
            Ok(resp) => resp.status().is_success(),
            Err(_) => false,
        }
    }

    async fn fetch_page_targets(&self) -> BotResult<Vec<CdpTargetEntry>> {
        let url = format!("http://127.0.0.1:{}/json/list", self.cdp_port);
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| BotError::Other(format!("Failed to query CDP targets: {e}")))?;
        let all: Vec<CdpTargetEntry> = resp
            .json()
            .await
            .map_err(|e| BotError::Other(format!("Failed to decode CDP targets: {e}")))?;
        Ok(all
            .into_iter()
            .filter(|t| t.target_type == "page" && !t.ws_url.is_empty())
            .collect())
    }

    async fn ensure_cdp_session(&self, tab_id: &str) -> BotResult<mpsc::UnboundedSender<Value>> {
        let mut guard = self.active_session.lock().await;
        if let Some(ref sess) = *guard {
            if sess.tab_id == tab_id && !sess.task.is_finished() && !sess.cmd_tx.is_closed() {
                return Ok(sess.cmd_tx.clone());
            }
        }
        if let Some(prev) = guard.take() {
            prev.task.abort();
        }

        let targets = self.fetch_page_targets().await?;
        let target = targets
            .into_iter()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| BotError::Other(format!("Browser tab '{}' not found", tab_id)))?;

        let (ws_stream, _) = tokio_tungstenite::connect_async(&target.ws_url)
            .await
            .map_err(|e| BotError::Other(format!("CDP WebSocket connect failed: {e}")))?;

        let (mut ws_tx, mut ws_rx) = ws_stream.split();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<Value>();
        let frame_tx = self.frame_tx.clone();
        let last_frame = Arc::clone(&self.last_frame);
        let tab_id_owned = tab_id.to_string();

        // Enable Page + Runtime + viewport + Screencast + immediate initial screenshot
        let init_cmds = [
            json!({ "id": self.next_cdp_id(), "method": "Page.enable" }),
            json!({ "id": self.next_cdp_id(), "method": "Runtime.enable" }),
            json!({
                "id": self.next_cdp_id(),
                "method": "Emulation.setDeviceMetricsOverride",
                "params": {
                    "width": VIEWPORT_WIDTH,
                    "height": VIEWPORT_HEIGHT,
                    "deviceScaleFactor": 1,
                    "mobile": false
                }
            }),
            json!({
                "id": self.next_cdp_id(),
                "method": "Page.startScreencast",
                "params": {
                    "format": "jpeg",
                    "quality": 75,
                    "maxWidth": VIEWPORT_WIDTH,
                    "maxHeight": VIEWPORT_HEIGHT,
                    "everyNthFrame": 1
                }
            }),
            json!({
                "id": 999_999,
                "method": "Page.captureScreenshot",
                "params": { "format": "jpeg", "quality": 75 }
            }),
        ];
        for c in init_cmds {
            let _ = cmd_tx.send(c);
        }

        let ack_tx = cmd_tx.clone();
        let ack_counter = Arc::new(AtomicU64::new(900_000));
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    Some(cmd) = cmd_rx.recv() => {
                        if ws_tx.send(WsMsg::Text(cmd.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    Some(msg_res) = ws_rx.next() => {
                        let Ok(msg) = msg_res else { break };
                        let WsMsg::Text(txt) = msg else { continue };
                        let Ok(val) = serde_json::from_str::<Value>(&txt) else { continue };
                        if val.get("method").and_then(|m| m.as_str()) == Some("Page.screencastFrame") {
                            let params = &val["params"];
                            if let Some(session_id) = params.get("sessionId").and_then(|s| s.as_i64()) {
                                let ack_id = ack_counter.fetch_add(1, Ordering::Relaxed);
                                let _ = ack_tx.send(json!({
                                    "id": ack_id,
                                    "method": "Page.screencastFrameAck",
                                    "params": { "sessionId": session_id }
                                }));
                            }
                            if let Some(data) = params.get("data").and_then(|d| d.as_str()) {
                                let meta = &params["metadata"];
                                let width = meta.get("deviceWidth").and_then(|v| v.as_u64()).unwrap_or(VIEWPORT_WIDTH as u64) as u32;
                                let height = meta.get("deviceHeight").and_then(|v| v.as_u64()).unwrap_or(VIEWPORT_HEIGHT as u64) as u32;
                                let frame = ScreencastFrame {
                                    tab_id: tab_id_owned.clone(),
                                    data: data.to_string(),
                                    width,
                                    height,
                                };
                                if let Ok(mut lf) = last_frame.try_lock() {
                                    *lf = Some(frame.clone());
                                }
                                let _ = frame_tx.send(frame);
                            }
                        } else if val.get("id").and_then(|i| i.as_u64()) == Some(999_999) {
                            if let Some(data) = val["result"]["data"].as_str() {
                                let frame = ScreencastFrame {
                                    tab_id: tab_id_owned.clone(),
                                    data: data.to_string(),
                                    width: VIEWPORT_WIDTH,
                                    height: VIEWPORT_HEIGHT,
                                };
                                if let Ok(mut lf) = last_frame.try_lock() {
                                    *lf = Some(frame.clone());
                                }
                                let _ = frame_tx.send(frame);
                            }
                        }
                    }
                    else => break,
                }
            }
        });

        *guard = Some(ActiveCdpSession {
            tab_id: tab_id.to_string(),
            cmd_tx: cmd_tx.clone(),
            task,
        });
        Ok(cmd_tx)
    }

    async fn send_cdp_command(&self, tab_id: &str, method: &str, params: Value) -> BotResult<()> {
        self.start().await?;
        let tx = self.ensure_cdp_session(tab_id).await?;
        let payload = json!({
            "id": self.next_cdp_id(),
            "method": method,
            "params": params,
        });
        tx.send(payload)
            .map_err(|e| BotError::Other(format!("Failed to queue CDP command {method}: {e}")))
    }

    fn normalize_url(raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return "about:blank".to_string();
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("about:")
            || lower.starts_with("data:")
            || lower.starts_with("file://")
        {
            return trimmed.to_string();
        }
        if !trimmed.contains(' ') && (trimmed.contains('.') || trimmed.starts_with("localhost")) {
            return format!("http://{}", trimmed);
        }
        reqwest::Url::parse_with_params("https://www.google.com/search", &[("q", trimmed)])
            .map(|u| u.to_string())
            .unwrap_or_else(|_| "https://www.google.com".to_string())
    }
}

impl CdpBrowserEngine {
    async fn start_locked(&self) -> BotResult<()> {
        if self.is_cdp_alive().await {
            return Ok(());
        }

        // Clean up any exited child handle
        {
            let mut cg = self.child.lock().await;
            if let Some(ref mut ch) = *cg {
                if ch.try_wait().ok().flatten().is_some() {
                    *cg = None;
                }
            }
        }

        let bin =
            Self::discover_browser_binary(self.configured_bin.as_deref()).ok_or_else(|| {
                BotError::Other(
                "No Chromium / chrome-headless-shell binary found. Install it or set BROWSER_BIN."
                    .to_string(),
            )
            })?;
        *self.resolved_bin.lock().await = Some(bin.to_string_lossy().into_owned());

        std::fs::create_dir_all(&self.profile_dir).map_err(|e| {
            BotError::Other(format!(
                "Failed to create browser profile dir '{}': {e}",
                self.profile_dir.display()
            ))
        })?;

        let abs_profile =
            std::fs::canonicalize(&self.profile_dir).unwrap_or_else(|_| self.profile_dir.clone());

        let mut cmd = Command::new(&bin);
        let want_vnc = self.vnc_mode.load(Ordering::SeqCst);
        let vnc_active = if want_vnc {
            ensure_vnc_stack().await
        } else {
            false
        };
        let bin_name = bin
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if vnc_active {
            cmd.env("DISPLAY", ":99").arg("--start-maximized");
        } else {
            if !bin_name.contains("headless-shell") {
                cmd.arg("--headless=new");
            }
            cmd.arg(format!(
                "--window-size={},{}",
                VIEWPORT_WIDTH, VIEWPORT_HEIGHT
            ));
        }
        cmd.arg(format!("--remote-debugging-port={}", self.cdp_port))
            .arg("--remote-debugging-address=127.0.0.1")
            .arg(format!("--user-data-dir={}", abs_profile.display()))
            .arg("--no-sandbox")
            .arg("--test-type")
            .arg("--disable-dev-shm-usage")
            .arg("--disable-gpu")
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let spawned = cmd.spawn().map_err(|e| {
            BotError::Other(format!(
                "Failed to spawn browser binary '{}': {e}",
                bin.display()
            ))
        })?;
        *self.child.lock().await = Some(spawned);

        for _ in 0..65 {
            if self.is_cdp_alive().await {
                info!(
                    "Browser engine started ({}, mode={}, CDP=127.0.0.1:{}, profile={})",
                    bin.display(),
                    if vnc_active { "vnc-headful" } else { "headless" },
                    self.cdp_port,
                    abs_profile.display()
                );
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }

        Err(BotError::Other(format!(
            "Browser process started from '{}' but CDP port {} did not respond in time",
            bin.display(),
            self.cdp_port
        )))
    }

    async fn stop_locked(&self) {
        if let Some(sess) = self.active_session.lock().await.take() {
            sess.task.abort();
        }
        if let Some(mut child) = self.child.lock().await.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        // Also terminate any orphaned browser process from a previous sidnorez run holding this CDP port.
        if self.is_cdp_alive().await {
            let pattern = format!("remote-debugging-port={}", self.cdp_port);
            let _ = Command::new("pkill")
                .args(["-f", &pattern])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
            for _ in 0..20 {
                if !self.is_cdp_alive().await {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

#[async_trait::async_trait]
impl BrowserEngine for CdpBrowserEngine {
    async fn start(&self) -> BotResult<()> {
        let _start_guard = self.start_lock.lock().await;
        self.start_locked().await
    }

    async fn stop(&self) -> BotResult<()> {
        let _start_guard = self.start_lock.lock().await;
        self.stop_locked().await;
        if self.vnc_mode.swap(false, Ordering::SeqCst) {
            stop_vnc_stack().await;
        }
        Ok(())
    }

    async fn health(&self) -> BrowserStatus {
        let running = self.is_cdp_alive().await;
        let active_tab_id = self
            .active_session
            .lock()
            .await
            .as_ref()
            .map(|s| s.tab_id.clone());
        let binary_path = self.resolved_bin.lock().await.clone().or_else(|| {
            Self::discover_browser_binary(self.configured_bin.as_deref())
                .map(|p| p.to_string_lossy().into_owned())
        });
        BrowserStatus {
            running,
            cdp_port: self.cdp_port,
            ui_port: self.ui_port,
            profile_dir: self.profile_dir.to_string_lossy().into_owned(),
            binary_path,
            active_tab_id,
        }
    }

    async fn list_tabs(&self) -> BotResult<Vec<BrowserTab>> {
        self.start().await?;
        let mut targets = self.fetch_page_targets().await?;
        if targets.is_empty() {
            let _ = self.new_tab(Some("https://example.com")).await?;
            targets = self.fetch_page_targets().await?;
        }
        Ok(targets
            .into_iter()
            .map(|t| BrowserTab {
                id: t.id,
                title: if t.title.trim().is_empty() {
                    t.url.clone()
                } else {
                    t.title
                },
                url: t.url,
            })
            .collect())
    }

    async fn select_tab(&self, tab_id: &str) -> BotResult<()> {
        self.start().await?;
        let activate_url = format!(
            "http://127.0.0.1:{}/json/activate/{}",
            self.cdp_port, tab_id
        );
        let _ = self.http.get(&activate_url).send().await;
        let tx = self.ensure_cdp_session(tab_id).await?;
        let _ = tx.send(json!({
            "id": 999_999,
            "method": "Page.captureScreenshot",
            "params": { "format": "jpeg", "quality": 75 }
        }));
        Ok(())
    }

    async fn capture_frame(&self, tab_id: &str) -> BotResult<Option<ScreencastFrame>> {
        self.start().await?;
        let tx = self.ensure_cdp_session(tab_id).await?;
        let _ = tx.send(json!({
            "id": 999_999,
            "method": "Page.captureScreenshot",
            "params": { "format": "jpeg", "quality": 75 }
        }));
        let guard = self.last_frame.lock().await;
        Ok(guard.as_ref().filter(|f| f.tab_id == tab_id).cloned())
    }

    async fn new_tab(&self, url: Option<&str>) -> BotResult<BrowserTab> {
        self.start().await?;
        let target_url = url
            .map(Self::normalize_url)
            .unwrap_or_else(|| "https://example.com".to_string());
        let endpoint = format!("http://127.0.0.1:{}/json/new?{}", self.cdp_port, target_url);
        // Chrome 115+ requires PUT /json/new; fallback to GET if older binary
        let resp = match self.http.put(&endpoint).send().await {
            Ok(r) if r.status().is_success() => r,
            _ => self
                .http
                .get(&endpoint)
                .send()
                .await
                .map_err(|e| BotError::Other(format!("Failed to open new browser tab: {e}")))?,
        };
        let entry: CdpTargetEntry = resp
            .json()
            .await
            .map_err(|e| BotError::Other(format!("Failed to parse new tab response: {e}")))?;
        let _ = self.ensure_cdp_session(&entry.id).await;
        Ok(BrowserTab {
            id: entry.id,
            title: if entry.title.is_empty() {
                entry.url.clone()
            } else {
                entry.title
            },
            url: entry.url,
        })
    }

    async fn close_tab(&self, tab_id: &str) -> BotResult<()> {
        self.start().await?;
        {
            let mut guard = self.active_session.lock().await;
            if guard.as_ref().is_some_and(|s| s.tab_id == tab_id) {
                if let Some(prev) = guard.take() {
                    prev.task.abort();
                }
            }
        }
        let endpoint = format!("http://127.0.0.1:{}/json/close/{}", self.cdp_port, tab_id);
        let _ = self.http.get(&endpoint).send().await;
        Ok(())
    }

    async fn navigate(&self, tab_id: &str, url: &str) -> BotResult<()> {
        let normalized = Self::normalize_url(url);
        debug!("Browser navigate tab={} url={}", tab_id, normalized);
        self.send_cdp_command(tab_id, "Page.navigate", json!({ "url": normalized }))
            .await
    }

    async fn go_back(&self, tab_id: &str) -> BotResult<()> {
        self.send_cdp_command(
            tab_id,
            "Runtime.evaluate",
            json!({ "expression": "window.history.back()" }),
        )
        .await
    }

    async fn go_forward(&self, tab_id: &str) -> BotResult<()> {
        self.send_cdp_command(
            tab_id,
            "Runtime.evaluate",
            json!({ "expression": "window.history.forward()" }),
        )
        .await
    }

    async fn reload(&self, tab_id: &str) -> BotResult<()> {
        self.send_cdp_command(tab_id, "Page.reload", json!({}))
            .await
    }

    async fn dispatch_mouse(&self, tab_id: &str, ev: MouseEventPayload) -> BotResult<()> {
        self.send_cdp_command(
            tab_id,
            "Input.dispatchMouseEvent",
            json!({
                "type": ev.kind,
                "x": ev.x,
                "y": ev.y,
                "button": ev.button,
                "clickCount": ev.click_count,
                "modifiers": ev.modifiers,
            }),
        )
        .await
    }

    async fn dispatch_scroll(&self, tab_id: &str, ev: ScrollEventPayload) -> BotResult<()> {
        self.send_cdp_command(
            tab_id,
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseWheel",
                "x": ev.x,
                "y": ev.y,
                "deltaX": ev.delta_x,
                "deltaY": ev.delta_y,
            }),
        )
        .await
    }

    async fn dispatch_key(&self, tab_id: &str, ev: KeyEventPayload) -> BotResult<()> {
        if ev.kind == "char" {
            if let Some(ref txt) = ev.text {
                if !txt.is_empty() {
                    return self
                        .send_cdp_command(tab_id, "Input.insertText", json!({ "text": txt }))
                        .await;
                }
            }
            return Ok(());
        }
        let mut params = json!({
            "type": ev.kind,
            "key": ev.key,
            "code": ev.code,
            "modifiers": ev.modifiers,
        });
        if let Some(vk) = ev.windows_virtual_key_code {
            params["windowsVirtualKeyCode"] = json!(vk);
            params["nativeVirtualKeyCode"] = json!(vk);
        }
        if let Some(ref txt) = ev.text {
            if !txt.is_empty() {
                params["text"] = json!(txt);
                params["unmodifiedText"] = json!(txt);
            }
        }
        self.send_cdp_command(tab_id, "Input.dispatchKeyEvent", params)
            .await
    }

    fn subscribe_frames(&self) -> broadcast::Receiver<ScreencastFrame> {
        self.frame_tx.subscribe()
    }

    async fn set_vnc_mode(&self, enabled: bool) -> BotResult<bool> {
        if enabled && !vnc_binaries_available() {
            return Ok(false);
        }

        // Capture currently open tab URLs before acquiring `start_lock` (list_tabs calls start()).
        let saved_urls: Vec<String> = if self.is_cdp_alive().await {
            self.list_tabs()
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|t| t.url)
                .filter(|u| !u.is_empty() && u != "about:blank")
                .collect()
        } else {
            Vec::new()
        };

        {
            let _start_guard = self.start_lock.lock().await;
            let current = self.vnc_mode.load(Ordering::SeqCst);
            if current == enabled && self.is_cdp_alive().await {
                return Ok(enabled);
            }

            info!(
                "Switching browser mode: {} -> {} (preserving {} tab URLs)",
                if current { "vnc-headful" } else { "headless" },
                if enabled { "vnc-headful" } else { "headless" },
                saved_urls.len()
            );

            self.stop_locked().await;
            if !enabled {
                stop_vnc_stack().await;
            }
            self.vnc_mode.store(enabled, Ordering::SeqCst);
            self.start_locked().await?;
        }

        if !saved_urls.is_empty() {
            if let Ok(tabs) = self.list_tabs().await {
                if let Some(first) = tabs.first() {
                    let _ = self.navigate(&first.id, &saved_urls[0]).await;
                }
                for url in saved_urls.iter().skip(1) {
                    let _ = self.new_tab(Some(url)).await;
                }
            }
        }

        Ok(enabled)
    }
}

impl Drop for CdpBrowserEngine {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.child.try_lock() {
            if let Some(mut ch) = guard.take() {
                let _ = ch.start_kill();
            }
        }
    }
}

fn vnc_binaries_available() -> bool {
    find_in_path("Xtigervnc").is_some()
        && find_in_path("websockify").is_some()
        && Path::new("/usr/share/novnc").is_dir()
}

async fn stop_vnc_stack() {
    for pattern in ["websockify.*7693", "openbox", "Xtigervnc.*:99"] {
        let _ = Command::new("pkill")
            .args(["-f", pattern])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }
}

async fn ensure_vnc_stack() -> bool {
    if !vnc_binaries_available() {
        return false;
    }

    if tokio::net::TcpStream::connect("127.0.0.1:5999")
        .await
        .is_err()
    {
        let _ = Command::new("Xtigervnc")
            .args([
                ":99",
                "-geometry",
                "1280x800",
                "-depth",
                "24",
                "-rfbport",
                "5999",
                "-SecurityTypes",
                "None",
                "-localhost",
                "yes",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        tokio::time::sleep(Duration::from_millis(500)).await;

        if find_in_path("openbox").is_some() {
            let ob_cfg = "/tmp/sidnorez-openbox.xml";
            let _ = std::fs::write(
                ob_cfg,
                r#"<?xml version="1.0" encoding="UTF-8"?>
<openbox_config xmlns="http://openbox.org/3.4/rc">
  <theme>
    <titleLayout>NLMC</titleLayout>
    <keepBorder>yes</keepBorder>
  </theme>
  <resize>
    <drawContents>yes</drawContents>
  </resize>
  <applications>
    <application type="normal">
      <maximized>true</maximized>
    </application>
  </applications>
</openbox_config>
"#,
            );
            let _ = Command::new("openbox")
                .args(["--config-file", ob_cfg])
                .env("DISPLAY", ":99")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }

    if tokio::net::TcpStream::connect("127.0.0.1:7693")
        .await
        .is_err()
    {
        let _ = Command::new("websockify")
            .args([
                "--web",
                "/usr/share/novnc",
                "127.0.0.1:7693",
                "127.0.0.1:5999",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        tokio::time::sleep(Duration::from_millis(400)).await;
    }

    true
}

fn find_in_path(bin_name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_binary_recursive(root: &Path, target_name: &str, max_depth: usize) -> Option<PathBuf> {
    if max_depth == 0 || !root.is_dir() {
        return None;
    }
    let entries = std::fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() && p.file_name().and_then(|s| s.to_str()) == Some(target_name) {
            return Some(p);
        }
        if p.is_dir() {
            if let Some(found) = find_binary_recursive(&p, target_name, max_depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_url() {
        assert_eq!(
            CdpBrowserEngine::normalize_url("https://example.com"),
            "https://example.com"
        );
        assert_eq!(
            CdpBrowserEngine::normalize_url("localhost:3000"),
            "http://localhost:3000"
        );
        assert_eq!(
            CdpBrowserEngine::normalize_url("rust lang"),
            "https://www.google.com/search?q=rust+lang"
        );
    }
}
