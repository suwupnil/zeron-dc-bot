use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use rmcp::model::CallToolRequestParams;
use rmcp::service::ServiceExt;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use serde_json::{json, Value};
use serenity::http::Http;
use tokio::net::TcpListener;
use zeron_dc_bot::bridge::InteractionBridge;
use zeron_dc_bot::db::DbStore;
use zeron_dc_bot::mcp_server::{mcp_router_with_server, DiscordControlServer};

async fn spawn_test_mcp_server(
    token: &str,
) -> (
    String,
    InteractionBridge,
    DbStore,
    tokio::task::JoinHandle<()>,
) {
    let http = Arc::new(Http::new("test-discord-token"));
    let bridge = InteractionBridge::new(Duration::from_secs(5));
    let db = DbStore::open_in_memory().expect("open in-memory db");

    let server =
        DiscordControlServer::new(http, bridge.clone(), db.clone()).with_skip_discord_post(true);
    let router = mcp_router_with_server(server, token);

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    let base_url = format!("http://{addr}/mcp");

    let handle = tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve axum");
    });

    (base_url, bridge, db, handle)
}

async fn connect_rmcp_client(
    uri: &str,
    token: &str,
) -> rmcp::service::RunningService<rmcp::RoleClient, ()> {
    let config = StreamableHttpClientTransportConfig::with_uri(uri).auth_header(token);
    let transport = StreamableHttpClientTransport::from_config(config);
    ().serve(transport)
        .await
        .expect("connect rmcp client to /mcp")
}

fn extract_text(result: &rmcp::model::CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn test_mcp_bearer_auth_rejects_missing_and_invalid_tokens() {
    let (url, _bridge, _db, handle) = spawn_test_mcp_server("secret-mcp-token").await;
    let client = reqwest::Client::new();

    // Missing Authorization header -> 401
    let resp_missing = client
        .post(&url)
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}))
        .send()
        .await
        .expect("send request");
    assert_eq!(resp_missing.status(), reqwest::StatusCode::UNAUTHORIZED);

    // Wrong Bearer token -> 401
    let resp_wrong = client
        .post(&url)
        .bearer_auth("wrong-token")
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}))
        .send()
        .await
        .expect("send request");
    assert_eq!(resp_wrong.status(), reqwest::StatusCode::UNAUTHORIZED);

    handle.abort();
}

#[tokio::test]
async fn test_mcp_list_tools_and_memory_skills_roundtrip() {
    let (url, _bridge, db, handle) = spawn_test_mcp_server("secret-mcp-token").await;

    // Seed a skill with a real temporary file so skill_load reads it cleanly.
    let tmp = tempfile::NamedTempFile::new().expect("temp skill file");
    std::fs::write(tmp.path(), "# Test Skill\nUse this skill for testing.").unwrap();
    db.upsert_skill(
        "test-skill",
        &tmp.path().to_string_lossy(),
        "A skill for testing",
        "Use this skill",
        "test",
    )
    .await
    .expect("upsert skill");

    let client = connect_rmcp_client(&url, "secret-mcp-token").await;
    let tools = client.list_all_tools().await.expect("list_all_tools");
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();

    for expected in [
        "discord_list_channels",
        "discord_create_channel",
        "discord_create_thread",
        "discord_send_message",
        "discord_post_card",
        "discord_list_roles",
        "discord_list_scheduled_events",
        "discord_create_scheduled_event",
        "memory_search",
        "memory_upsert",
        "skills_list",
        "skill_load",
        "discord_prompt_modal",
        "discord_request_approval",
        "discord_delete_channel",
        "discord_modify_role_or_permissions",
        "discord_kick_or_ban_member",
        "discord_bulk_delete_messages",
    ] {
        assert!(
            names.contains(&expected),
            "Missing expected MCP tool '{expected}' in {names:?}"
        );
    }

    // memory_upsert -> memory_search
    let upsert_res = client
        .call_tool(
            CallToolRequestParams::new("memory_upsert").with_arguments(
                json!({
                    "scope": "channel:42",
                    "title": "Deploy Runbook",
                    "content": "Always run cargo test before restarting systemd",
                    "tags": "deploy,rust"
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("memory_upsert");
    let upsert_json: Value = serde_json::from_str(&extract_text(&upsert_res)).unwrap();
    assert_eq!(upsert_json["created"], true);

    let search_res = client
        .call_tool(
            CallToolRequestParams::new("memory_search").with_arguments(
                json!({
                    "query": "systemd",
                    "scope": "channel:42",
                    "limit": 5
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("memory_search");
    let search_json: Value = serde_json::from_str(&extract_text(&search_res)).unwrap();
    assert_eq!(search_json["memories"].as_array().unwrap().len(), 1);
    assert_eq!(search_json["memories"][0]["title"], "Deploy Runbook");

    // skills_list -> skill_load
    let skills_res = client
        .call_tool(
            CallToolRequestParams::new("skills_list")
                .with_arguments(json!({ "query": "testing" }).as_object().unwrap().clone()),
        )
        .await
        .expect("skills_list");
    let skills_json: Value = serde_json::from_str(&extract_text(&skills_res)).unwrap();
    assert_eq!(skills_json["skills"][0]["name"], "test-skill");

    let load_res = client
        .call_tool(
            CallToolRequestParams::new("skill_load")
                .with_arguments(json!({ "name": "test-skill" }).as_object().unwrap().clone()),
        )
        .await
        .expect("skill_load");
    let load_json: Value = serde_json::from_str(&extract_text(&load_res)).unwrap();
    assert!(load_json["content"]
        .as_str()
        .unwrap()
        .contains("Use this skill for testing."));

    let _ = client.cancel().await;
    handle.abort();
}

#[tokio::test]
async fn test_mcp_approval_oneshot_concurrent_resolution_and_timeout() {
    let (url, bridge, _db, handle) = spawn_test_mcp_server("secret-mcp-token").await;
    let client = connect_rmcp_client(&url, "secret-mcp-token").await;

    // 1. Concurrent approval resolution + unauthorized actor check
    let bridge_clone = bridge.clone();
    let resolver = tokio::spawn(async move {
        let req = loop {
            let pending = bridge_clone.list_pending_approvals().await;
            if let Some(first) = pending.into_iter().next() {
                break first;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };

        // Unauthorized user must be rejected without consuming the oneshot
        let err = bridge_clone
            .resolve_approval(&req.id, 999, false, true, None)
            .await;
        assert!(err.is_err());

        // Authorized user approves
        bridge_clone
            .resolve_approval(&req.id, 777, false, true, None)
            .await
            .expect("authorized approval");
    });

    let approval_res = client
        .call_tool(
            CallToolRequestParams::new("discord_request_approval").with_arguments(
                json!({
                    "channel_id": 12345,
                    "tool_name": "git_push",
                    "summary": "Push branch to origin",
                    "authorized_user_id": 777,
                    "ttl_secs": 5
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("discord_request_approval");
    resolver.await.expect("resolver task");

    let approval_json: Value = serde_json::from_str(&extract_text(&approval_res)).unwrap();
    assert_eq!(approval_json["status"], "approved");
    assert_eq!(approval_json["approved"], true);
    assert_eq!(approval_json["resolved_by"], 777);

    // 2. Gated destructive tool denied -> aborts safely without hitting Discord API
    let bridge_clone = bridge.clone();
    let denier = tokio::spawn(async move {
        let req = loop {
            let pending = bridge_clone.list_pending_approvals().await;
            if let Some(first) = pending.into_iter().next() {
                break first;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        bridge_clone
            .resolve_approval(
                &req.id,
                777,
                false,
                false,
                Some("Keep this channel".to_string()),
            )
            .await
            .expect("deny approval");
    });

    let delete_res = client
        .call_tool(
            CallToolRequestParams::new("discord_delete_channel").with_arguments(
                json!({
                    "channel_id": 55555,
                    "authorized_user_id": 777,
                    "ttl_secs": 5
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("discord_delete_channel");
    denier.await.expect("denier task");

    let delete_json: Value = serde_json::from_str(&extract_text(&delete_res)).unwrap();
    assert_eq!(delete_json["status"], "denied");
    assert_eq!(delete_json["approved"], false);
    assert_eq!(delete_json["reason"], "Keep this channel");

    // 3. Timeout expiry
    let timeout_res = client
        .call_tool(
            CallToolRequestParams::new("discord_request_approval").with_arguments(
                json!({
                    "channel_id": 12345,
                    "tool_name": "shell_exec",
                    "summary": "Timeout test",
                    "ttl_secs": 1
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("timeout approval");
    let timeout_json: Value = serde_json::from_str(&extract_text(&timeout_res)).unwrap();
    assert_eq!(timeout_json["status"], "timed_out");
    assert_eq!(timeout_json["approved"], false);
    assert!(bridge.list_pending_approvals().await.is_empty());

    let _ = client.cancel().await;
    handle.abort();
}

#[tokio::test]
async fn test_mcp_modal_oneshot_concurrent_submission_and_timeout() {
    let (url, bridge, _db, handle) = spawn_test_mcp_server("secret-mcp-token").await;
    let client = connect_rmcp_client(&url, "secret-mcp-token").await;

    // 1. Concurrent modal submission
    let bridge_clone = bridge.clone();
    let submitter = tokio::spawn(async move {
        let req = loop {
            let pending = bridge_clone.list_pending_modals().await;
            if let Some(first) = pending.into_iter().next() {
                break first;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };

        let mut values = HashMap::new();
        values.insert("version".to_string(), "v2.0.0".to_string());
        values.insert("notes".to_string(), "Native Rust OS".to_string());
        bridge_clone
            .resolve_modal(&req.id, 888, false, values)
            .await
            .expect("resolve modal");
    });

    let modal_res = client
        .call_tool(
            CallToolRequestParams::new("discord_prompt_modal").with_arguments(
                json!({
                    "channel_id": 12345,
                    "title": "Release Details",
                    "description": "Enter release metadata",
                    "authorized_user_id": 888,
                    "ttl_secs": 5,
                    "fields": [
                        { "custom_id": "version", "label": "Version", "required": true },
                        { "custom_id": "notes", "label": "Notes", "paragraph": true }
                    ]
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("discord_prompt_modal");
    submitter.await.expect("submitter task");

    let modal_json: Value = serde_json::from_str(&extract_text(&modal_res)).unwrap();
    assert_eq!(modal_json["status"], "submitted");
    assert_eq!(modal_json["submitted_by"], 888);
    assert_eq!(modal_json["values"]["version"], "v2.0.0");
    assert_eq!(modal_json["values"]["notes"], "Native Rust OS");

    // 2. Modal timeout expiry
    let timeout_res = client
        .call_tool(
            CallToolRequestParams::new("discord_prompt_modal").with_arguments(
                json!({
                    "channel_id": 12345,
                    "title": "Expiring Form",
                    "ttl_secs": 1,
                    "fields": [
                        { "custom_id": "field_a", "label": "Field A" }
                    ]
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("timeout modal");
    let timeout_json: Value = serde_json::from_str(&extract_text(&timeout_res)).unwrap();
    assert_eq!(timeout_json["status"], "timed_out");
    assert!(bridge.list_pending_modals().await.is_empty());

    let _ = client.cancel().await;
    handle.abort();
}
