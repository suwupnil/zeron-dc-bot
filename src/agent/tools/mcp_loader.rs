use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use rig_core::completion::ToolAnnotations;
use rig_core::tool::{Tool, ToolContext};
use schemars::JsonSchema;
use serde::Deserialize;

use super::{schema_for_args, WorkspaceToolError};

/// Metadata describing an on-demand MCP server that can be loaded via `use_server`.
#[derive(Debug, Clone)]
pub struct AvailableMcpServer {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UseServerArgs {
    /// Name of the MCP server to enable/disable (omit to list available servers).
    pub server: Option<String>,
    /// Set to true to enable (default) or false to disable.
    pub enable: Option<bool>,
}

/// On-demand MCP server loader tool (`use_server`).
/// Keeps heavy MCP server tool schemas out of the default prompt until requested.
#[derive(Clone)]
pub struct UseServerTool {
    channel_id: u64,
    available: Vec<AvailableMcpServer>,
    enabled_by_channel: Arc<Mutex<HashMap<u64, HashSet<String>>>>,
}

impl UseServerTool {
    pub fn new(
        channel_id: u64,
        available: Vec<AvailableMcpServer>,
        enabled_by_channel: Arc<Mutex<HashMap<u64, HashSet<String>>>>,
    ) -> Self {
        Self {
            channel_id,
            available,
            enabled_by_channel,
        }
    }

    fn resolve_server_name(&self, query: &str) -> Option<String> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return None;
        }
        if let Some(exact) = self
            .available
            .iter()
            .find(|s| s.name.to_ascii_lowercase() == q)
        {
            return Some(exact.name.clone());
        }
        let matches: Vec<&AvailableMcpServer> = self
            .available
            .iter()
            .filter(|s| {
                s.name.to_ascii_lowercase().contains(&q)
                    || s.description.to_ascii_lowercase().contains(&q)
            })
            .collect();
        if matches.len() == 1 {
            return Some(matches[0].name.clone());
        }
        None
    }
}

impl Tool for UseServerTool {
    const NAME: &'static str = "use_server";

    type Error = rig_core::tool::ToolExecutionError;
    type Args = UseServerArgs;
    type Output = String;

    fn description(&self) -> String {
        "List, enable, or disable optional MCP servers on demand for this channel \
         (for example web search, image generation, or Discord server management tools). \
         Call with `server` to load its tools into the active session."
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        schema_for_args::<UseServerArgs>()
    }

    fn annotations(&self) -> ToolAnnotations {
        ToolAnnotations {
            read_only_hint: Some(false),
            destructive_hint: Some(false),
            idempotent_hint: Some(true),
            open_world_hint: Some(false),
            ..Default::default()
        }
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        if self.available.is_empty() {
            return Ok("No optional on-demand MCP servers are configured.".to_string());
        }

        let Some(raw_server) = args
            .server
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            let guard = self.enabled_by_channel.lock().map_err(|_| {
                WorkspaceToolError::Execution("MCP state lock poisoned".to_string())
            })?;
            let enabled = guard.get(&self.channel_id);
            let lines: Vec<String> = self
                .available
                .iter()
                .map(|s| {
                    let state = if enabled.is_some_and(|set| set.contains(&s.name)) {
                        "enabled"
                    } else {
                        "disabled"
                    };
                    format!("- `{}` [{}]: {}", s.name, state, s.description)
                })
                .collect();
            return Ok(format!(
                "Optional MCP servers for channel {}:\n{}",
                self.channel_id,
                lines.join("\n")
            ));
        };

        let resolved = self.resolve_server_name(raw_server).ok_or_else(|| {
            let names: Vec<&str> = self.available.iter().map(|s| s.name.as_str()).collect();
            WorkspaceToolError::InvalidPath(format!(
                "Unknown MCP server '{}'. Available: {}",
                raw_server,
                names.join(", ")
            ))
        })?;

        let enable = args.enable.unwrap_or(true);
        let mut guard = self
            .enabled_by_channel
            .lock()
            .map_err(|_| WorkspaceToolError::Execution("MCP state lock poisoned".to_string()))?;
        let set = guard.entry(self.channel_id).or_default();
        if enable {
            let inserted = set.insert(resolved.clone());
            if inserted {
                Ok(format!(
                    "Enabled MCP server `{resolved}` for this channel. Its tools will be loaded now."
                ))
            } else {
                Ok(format!(
                    "MCP server `{resolved}` is already enabled for this channel."
                ))
            }
        } else {
            set.remove(&resolved);
            Ok(format!(
                "Disabled MCP server `{resolved}` for this channel."
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_use_server_enable_list_disable() {
        let state = Arc::new(Mutex::new(HashMap::new()));
        let tool = UseServerTool::new(
            42,
            vec![
                AvailableMcpServer {
                    name: "magpie-web-search".to_string(),
                    description: "Web search and URL fetch".to_string(),
                },
                AvailableMcpServer {
                    name: "sidnorez-discord-control".to_string(),
                    description: "Discord guild and channel tools".to_string(),
                },
            ],
            state.clone(),
        );

        let mut tc = ToolContext::new();
        let list = tool
            .call(
                &mut tc,
                UseServerArgs {
                    server: None,
                    enable: None,
                },
            )
            .await
            .expect("list");
        assert!(list.contains("`magpie-web-search` [disabled]"));

        let enabled = tool
            .call(
                &mut tc,
                UseServerArgs {
                    server: Some("web-search".to_string()),
                    enable: Some(true),
                },
            )
            .await
            .expect("enable");
        assert!(enabled.contains("Enabled MCP server `magpie-web-search`"));
        assert!(state
            .lock()
            .unwrap()
            .get(&42)
            .unwrap()
            .contains("magpie-web-search"));

        let disabled = tool
            .call(
                &mut tc,
                UseServerArgs {
                    server: Some("magpie-web-search".to_string()),
                    enable: Some(false),
                },
            )
            .await
            .expect("disable");
        assert!(disabled.contains("Disabled MCP server `magpie-web-search`"));
        assert!(!state
            .lock()
            .unwrap()
            .get(&42)
            .unwrap()
            .contains("magpie-web-search"));
    }
}
