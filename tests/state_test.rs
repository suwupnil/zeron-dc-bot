use sidnorez::config::Config;
use sidnorez::state::{AppState, SessionData, SessionOrigin};
use std::path::PathBuf;
use tempfile::tempdir;

fn make_test_config(storage_path: PathBuf) -> Config {
    Config {
        discord_token: "mock_token".to_string(),
        application_id: Some(12345),
        default_model: Some("gpt-6.1-sol".to_string()),
        default_project_dir: PathBuf::from("/tmp/test-project"),
        session_storage_path: storage_path,
        ..Default::default()
    }
}

#[tokio::test]
async fn test_state_persistence_and_restore() {
    let temp_dir = tempdir().unwrap();
    let session_file = temp_dir.path().join("sessions.json");

    let config = make_test_config(session_file.clone());
    let state = AppState::new(config.clone());

    // Manually insert a session into state
    {
        let mut map = state.sessions.write().await;
        map.insert(
            111222333,
            SessionData {
                chat_id: "chat-uuid-1".to_string(),
                kind: "chat".to_string(),
                parent_chat_id: None,
                channel_id: 111222333,
                parent_channel_id: None,
                guild_id: Some(999),
                title: "#general".to_string(),
                project_dir: "/tmp/project-a".to_string(),
                harness: "codex".to_string(),
                model: Some("gpt-6.1-sol".to_string()),
                effort: None,
                created_at: 1000,
                last_active_at: 1000,
                origin: SessionOrigin::Spawn,
                is_closed: false,
                handoff_context: None,
            },
        );
    }

    // Save to disk
    state
        .save_sessions()
        .await
        .expect("Failed to save sessions");
    assert!(session_file.exists());

    // Create a new AppState instance pointing to the same file and load
    let state2 = AppState::new(config);
    state2
        .load_sessions()
        .await
        .expect("Failed to load sessions");

    let restored = state2.get_session(111222333).await;
    assert!(restored.is_some());
    let s = restored.unwrap();
    assert_eq!(s.chat_id, "chat-uuid-1");
    assert_eq!(s.project_dir, "/tmp/project-a");
    assert_eq!(s.model, Some("gpt-6.1-sol".to_string()));
    assert_eq!(s.origin, SessionOrigin::Spawn);
    assert!(!s.is_closed);
}

#[tokio::test]
async fn test_state_dir_and_model_update() {
    let temp_dir = tempdir().unwrap();
    let session_file = temp_dir.path().join("sessions.json");

    let config = make_test_config(session_file);
    let state = AppState::new(config);

    {
        let mut map = state.sessions.write().await;
        map.insert(
            444555,
            SessionData {
                chat_id: "chat-uuid-2".to_string(),
                kind: "chat".to_string(),
                parent_chat_id: None,
                channel_id: 444555,
                parent_channel_id: None,
                guild_id: None,
                title: "#dev".to_string(),
                project_dir: "/old/dir".to_string(),
                harness: "codex".to_string(),
                model: None,
                effort: None,
                created_at: 2000,
                last_active_at: 2000,
                origin: SessionOrigin::Spawn,
                is_closed: false,
                handoff_context: None,
            },
        );
    }

    // Update dir
    let updated = state
        .set_project_dir(444555, "/new/project/dir")
        .await
        .unwrap();
    assert_eq!(updated.project_dir, "/new/project/dir");

    // Update model
    let updated_model = state.set_model(444555, "claude-sonnet-5").await.unwrap();
    assert_eq!(updated_model.model, Some("claude-sonnet-5".to_string()));
}

#[tokio::test]
async fn test_state_close_and_resume_marking() {
    let temp_dir = tempdir().unwrap();
    let session_file = temp_dir.path().join("sessions.json");

    let config = make_test_config(session_file.clone());
    let state = AppState::new(config.clone());

    {
        let mut map = state.sessions.write().await;
        map.insert(
            777888,
            SessionData {
                chat_id: "chat-uuid-3".to_string(),
                kind: "chat".to_string(),
                parent_chat_id: None,
                channel_id: 777888,
                parent_channel_id: None,
                guild_id: None,
                title: "#project".to_string(),
                project_dir: "/tmp/project-c".to_string(),
                harness: "codex".to_string(),
                model: None,
                effort: None,
                created_at: 3000,
                last_active_at: 3000,
                origin: SessionOrigin::Spawn,
                is_closed: false,
                handoff_context: None,
            },
        );
    }

    // Close session directly in state
    {
        let mut map = state.sessions.write().await;
        let s = map.get_mut(&777888).unwrap();
        s.is_closed = true;
    }
    state.save_sessions().await.unwrap();

    // Reload state
    let state2 = AppState::new(config);
    state2.load_sessions().await.unwrap();

    let s = state2.get_session(777888).await.unwrap();
    assert!(s.is_closed);
    assert_eq!(s.origin, SessionOrigin::Spawn);
}

#[tokio::test]
async fn test_take_handoff_context_does_not_deadlock() {
    let temp_dir = tempdir().unwrap();
    let session_file = temp_dir.path().join("sessions.json");
    let config = make_test_config(session_file);
    let state = AppState::new(config);

    {
        let mut map = state.sessions.write().await;
        map.insert(
            424242,
            SessionData {
                chat_id: "chat-handoff".to_string(),
                kind: "chat".to_string(),
                parent_chat_id: None,
                channel_id: 424242,
                parent_channel_id: None,
                guild_id: None,
                title: "#handoff".to_string(),
                project_dir: "/tmp/handoff".to_string(),
                harness: "codex".to_string(),
                model: None,
                effort: None,
                created_at: 4000,
                last_active_at: 4000,
                origin: SessionOrigin::Spawn,
                is_closed: false,
                handoff_context: Some("previous summary".to_string()),
            },
        );
    }

    let ctx = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        state.take_handoff_context(424242),
    )
    .await
    .expect("take_handoff_context should not deadlock");
    assert_eq!(ctx.as_deref(), Some("previous summary"));

    // Subsequent read & take must also complete immediately without deadlock
    let s = state.get_session(424242).await.unwrap();
    assert_eq!(s.handoff_context, None);
    assert_eq!(state.take_handoff_context(424242).await, None);
}

#[tokio::test]
async fn test_legacy_harness_normalized_to_rig_on_load() {
    let temp_dir = tempdir().unwrap();
    let session_file = temp_dir.path().join("sessions.json");
    let prefs_file = temp_dir.path().join("preferences.json");

    let mut legacy_sessions = std::collections::HashMap::new();
    legacy_sessions.insert(
        987654u64,
        SessionData {
            chat_id: "legacy-v1-chat".to_string(),
            kind: "chat".to_string(),
            parent_chat_id: None,
            channel_id: 987654,
            parent_channel_id: None,
            guild_id: Some(111),
            title: "#demo".to_string(),
            project_dir: "/tmp/demo".to_string(),
            harness: "codex".to_string(),
            model: Some("magpie/auto/gemini-3.8-flash".to_string()),
            effort: Some("high".to_string()),
            created_at: 100,
            last_active_at: 200,
            origin: SessionOrigin::Spawn,
            is_closed: false,
            handoff_context: None,
        },
    );
    std::fs::write(
        &session_file,
        serde_json::to_string_pretty(&legacy_sessions).unwrap(),
    )
    .unwrap();

    let mut legacy_prefs = sidnorez::state::Preferences {
        last_harness: Some("grok".to_string()),
        ..Default::default()
    };
    legacy_prefs.last_model_by_harness.insert(
        "grok".to_string(),
        "magpie/auto/gemini-3.8-flash".to_string(),
    );
    legacy_prefs
        .last_effort_by_harness
        .insert("grok".to_string(), "high".to_string());
    std::fs::write(
        &prefs_file,
        serde_json::to_string_pretty(&legacy_prefs).unwrap(),
    )
    .unwrap();

    let config = make_test_config(session_file);
    let state = AppState::new(config);
    state.load_sessions().await.unwrap();

    assert_eq!(state.resolve_harness().await, "rig");
    assert_eq!(state.get_preferred_harness().await, "rig");

    let restored = state.get_session(987654).await.unwrap();
    assert_eq!(restored.harness, "rig");
    assert_eq!(restored.model.as_deref(), Some("auto/gemini-3.8-flash"));

    let prefs = state.preferences.read().await.clone();
    assert_eq!(prefs.last_harness.as_deref(), Some("rig"));
    assert_eq!(
        prefs.last_model_by_harness.get("rig").map(String::as_str),
        Some("auto/gemini-3.8-flash")
    );
    assert_eq!(
        prefs.last_effort_by_harness.get("rig").map(String::as_str),
        Some("high")
    );
}

#[tokio::test]
async fn test_missed_messages_buffer_and_drain() {
    let dir = tempfile::tempdir().unwrap();
    let config = make_test_config(dir.path().join("sessions.json"));
    let state = AppState::new(config);

    state
        .push_missed_message(
            555,
            sidnorez::state::MissedMessage {
                author_name: "Alice".to_string(),
                username: "alice".to_string(),
                user_id: 101,
                content: "Checking logs".to_string(),
                timestamp: "2026-12-01T00:00:00Z".to_string(),
            },
        )
        .await;
    state
        .push_missed_message(
            555,
            sidnorez::state::MissedMessage {
                author_name: "Bob".to_string(),
                username: "bob".to_string(),
                user_id: 102,
                content: "Found a bug".to_string(),
                timestamp: "2026-12-01T00:00:05Z".to_string(),
            },
        )
        .await;

    let drained = state.take_missed_messages(555).await;
    assert_eq!(drained.len(), 2);
    assert_eq!(drained[0].username, "alice");
    assert_eq!(drained[1].content, "Found a bug");

    let drained_again = state.take_missed_messages(555).await;
    assert!(drained_again.is_empty());
}
