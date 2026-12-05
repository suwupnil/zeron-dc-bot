use sidnorez::config::Config;
use sidnorez::db::{DbStore, NewMessage};
use sidnorez::state::{AppState, Preferences, SessionData, SessionOrigin};
use std::collections::HashMap;
use std::path::PathBuf;
use tempfile::tempdir;

#[tokio::test]
async fn test_wal_pragmas_and_schema_migrations() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("nested").join("sidnorez.db");

    let db = DbStore::open(&db_path).expect("DbStore::open should succeed");
    assert_eq!(db.journal_mode().await.unwrap().to_lowercase(), "wal");
    assert_eq!(
        db.schema_version().await.unwrap(),
        sidnorez::db::schema::CURRENT_SCHEMA_VERSION
    );

    // Verify all expected tables & FTS5 virtual tables exist
    let tables: Vec<String> = db
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT name FROM sqlite_master WHERE type IN ('table', 'view') ORDER BY name",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
        .unwrap();

    for expected in [
        "schema_migrations",
        "sessions",
        "preferences",
        "messages",
        "skills",
        "skills_fts",
        "channel_skills",
        "tool_approvals",
        "github_sync_state",
        "channel_permissions",
        "scheduled_automations",
        "messages_fts",
        "crab_runs",
    ] {
        assert!(
            tables.iter().any(|t| t == expected),
            "Missing table `{}` in {:?}",
            expected,
            tables
        );
    }

    // Re-opening is idempotent
    let db2 = DbStore::open(&db_path).expect("Re-opening DbStore should succeed");
    assert_eq!(
        db2.schema_version().await.unwrap(),
        sidnorez::db::schema::CURRENT_SCHEMA_VERSION
    );
}

#[tokio::test]
async fn test_legacy_json_to_sqlite_migration_via_app_state() {
    let dir = tempdir().unwrap();
    let sessions_path = dir.path().join("sessions.json");
    let preferences_path = dir.path().join("preferences.json");
    let db_path = dir.path().join("sidnorez.db");

    let mut legacy_sessions = HashMap::new();
    legacy_sessions.insert(
        1001u64,
        SessionData {
            chat_id: "legacy-chat-1".to_string(),
            kind: "chat".to_string(),
            parent_chat_id: None,
            channel_id: 1001,
            parent_channel_id: None,
            guild_id: Some(555),
            title: "#legacy".to_string(),
            project_dir: "/tmp/legacy".to_string(),
            harness: "codex".to_string(),
            model: Some("gpt-5".to_string()),
            effort: Some("high".to_string()),
            created_at: 1234,
            last_active_at: 5678,
            origin: SessionOrigin::Spawn,
            is_closed: false,
            handoff_context: Some("keep me".to_string()),
        },
    );
    std::fs::write(
        &sessions_path,
        serde_json::to_string_pretty(&legacy_sessions).unwrap(),
    )
    .unwrap();

    let mut legacy_prefs = Preferences {
        last_harness: Some("rig".to_string()),
        ..Default::default()
    };
    legacy_prefs
        .last_model_by_harness
        .insert("rig".to_string(), "claude-sonnet-4-5".to_string());
    std::fs::write(
        &preferences_path,
        serde_json::to_string_pretty(&legacy_prefs).unwrap(),
    )
    .unwrap();

    let config = Config {
        discord_token: "mock".to_string(),
        session_storage_path: sessions_path.clone(),
        sqlite_db_path: db_path.clone(),
        ..Default::default()
    };
    let state = AppState::new(config.clone());
    state.load_sessions().await.unwrap();

    // Legacy JSON files are preserved intact as backups
    assert!(sessions_path.exists());
    assert!(preferences_path.exists());

    // Restored in AppState and persisted in SQLite
    let restored = state.get_session(1001).await.unwrap();
    assert_eq!(restored.chat_id, "legacy-chat-1");
    assert_eq!(restored.effort.as_deref(), Some("high"));
    assert_eq!(restored.handoff_context.as_deref(), Some("keep me"));

    let prefs = state.preferences.read().await.clone();
    assert_eq!(prefs.last_harness.as_deref(), Some("rig"));
    assert_eq!(
        prefs.last_model_by_harness.get("rig").map(String::as_str),
        Some("claude-sonnet-4-5")
    );

    // Subsequent migration call does not overwrite or duplicate when DB is non-empty
    let report = state
        .db
        .migrate_legacy_json(&sessions_path, &preferences_path)
        .await
        .unwrap();
    assert_eq!(report.sessions_imported, 0);
    assert!(!report.preferences_imported);
}

#[tokio::test]
async fn test_skills_fts_upsert_and_triggers() {
    let db = DbStore::open_in_memory().unwrap();

    db.upsert_skill(
        "rust-refactor",
        "/skills/rust-refactor/SKILL.md",
        "Safely refactor Rust crates",
        "Check clippy and fmt before committing.",
        "builtin",
    )
    .await
    .unwrap();

    let rowid_before: i64 = db
        .with_conn(|conn| {
            let id: i64 = conn.query_row(
                "SELECT rowid FROM skills WHERE name = ?1",
                rusqlite::params!["rust-refactor"],
                |r| r.get(0),
            )?;
            Ok(id)
        })
        .await
        .unwrap();

    // Upsert same skill via ON CONFLICT(name) DO UPDATE — rowid must stay stable & FTS updated
    db.upsert_skill(
        "rust-refactor",
        "/skills/rust-refactor/SKILL.md",
        "Safely refactor Rust workspaces",
        "Always run cargo test and clippy.",
        "filesystem",
    )
    .await
    .unwrap();

    let rowid_after: i64 = db
        .with_conn(|conn| {
            let id: i64 = conn.query_row(
                "SELECT rowid FROM skills WHERE name = ?1",
                rusqlite::params!["rust-refactor"],
                |r| r.get(0),
            )?;
            Ok(id)
        })
        .await
        .unwrap();
    assert_eq!(rowid_before, rowid_after);

    // Old term "fmt" should no longer match, new term "workspaces" should match
    assert!(db.search_skills("fmt", 10).await.unwrap().is_empty());
    let found = db.search_skills("workspaces", 10).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name, "rust-refactor");
    assert_eq!(found[0].source, "filesystem");

    // Per-channel skill enable/disable
    db.set_channel_skill_enabled(999, "rust-refactor", false)
        .await
        .unwrap();
    let channel_skills = db.list_channel_skills(999).await.unwrap();
    assert_eq!(channel_skills, vec![("rust-refactor".to_string(), false)]);

    // Delete skill removes it from skills_fts
    assert!(db.delete_skill("rust-refactor").await.unwrap());
    assert!(db.search_skills("workspaces", 10).await.unwrap().is_empty());
}

#[tokio::test]
async fn test_channel_and_thread_history_and_handoff() {
    let db = DbStore::open_in_memory().unwrap();

    db.append_message(NewMessage {
        channel_id: 100,
        chat_id: "chat-main",
        role: "user",
        author_name: Some("alice"),
        content: "Implement SQLite store",
        reasoning: None,
        tool_calls_json: None,
        attachments_json: None,
        discord_message_id: Some(1),
        created_at: Some(10),
    })
    .await
    .unwrap();

    db.append_message(NewMessage {
        channel_id: 100,
        chat_id: "chat-main",
        role: "system",
        author_name: None,
        content: "Model switched",
        reasoning: None,
        tool_calls_json: None,
        attachments_json: None,
        discord_message_id: None,
        created_at: Some(11),
    })
    .await
    .unwrap();

    db.append_message(NewMessage {
        channel_id: 100,
        chat_id: "chat-main",
        role: "assistant",
        author_name: Some("bot"),
        content: "Created src/db/schema.rs",
        reasoning: Some("Checked PLAN.md"),
        tool_calls_json: None,
        attachments_json: None,
        discord_message_id: Some(2),
        created_at: Some(12),
    })
    .await
    .unwrap();

    // Thread (side chat) on a separate channel_id
    db.append_message(NewMessage {
        channel_id: 200,
        chat_id: "chat-side",
        role: "user",
        author_name: Some("bob"),
        content: "Thread question",
        reasoning: None,
        tool_calls_json: None,
        attachments_json: None,
        discord_message_id: Some(3),
        created_at: Some(15),
    })
    .await
    .unwrap();

    let main_hist = db.get_channel_history(100, 10, 0).await.unwrap();
    assert_eq!(main_hist.len(), 3);
    assert_eq!(main_hist[0].content, "Implement SQLite store");
    assert_eq!(main_hist[2].content, "Created src/db/schema.rs");

    let thread_hist = db.get_channel_history(200, 10, 0).await.unwrap();
    assert_eq!(thread_hist.len(), 1);
    assert_eq!(thread_hist[0].chat_id, "chat-side");

    let handoff = db
        .format_handoff_context("chat-main", Some(100), 30)
        .await
        .unwrap()
        .expect("handoff context should be generated");
    assert!(handoff.contains("User: Implement SQLite store"));
    assert!(handoff.contains("Assistant: Created src/db/schema.rs"));
    assert!(!handoff.contains("Model switched"));
}

#[test]
fn test_app_state_new_falls_back_to_in_memory_if_db_path_uncreatable() {
    let config = Config {
        discord_token: "mock".to_string(),
        sqlite_db_path: PathBuf::from("/dev/null/cannot-create-dir/sidnorez.db"),
        ..Default::default()
    };
    let state = AppState::new(config);
    assert!(state.db.path().is_none());
}

#[tokio::test]
async fn test_discord_user_identity_and_guild_tracking() {
    let db = DbStore::open_in_memory().unwrap();
    db.upsert_guild_info(100, "Sidnorez Server", 42, Some("Main workspace"))
        .await
        .unwrap();
    db.upsert_discord_user(42, "swap_old", Some("Swap"), false)
        .await
        .unwrap();
    db.upsert_guild_member(100, 42, Some("OwnerNick"), "Admin, Dev", true)
        .await
        .unwrap();

    // User changes username and nickname; fixed user_id updates existing record
    db.upsert_discord_user(42, "swap_new", Some("Swapnil"), false)
        .await
        .unwrap();
    db.upsert_guild_member(100, 42, Some("NewNick"), "Admin", true)
        .await
        .unwrap();

    let ginfo = db.get_guild_info(100).await.unwrap().unwrap();
    assert_eq!(ginfo.name, "Sidnorez Server");
    assert_eq!(ginfo.owner_id, 42);

    let members = db.list_guild_members(100).await.unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].user_id, 42);
    assert_eq!(members[0].username, "swap_new");
    assert_eq!(members[0].global_name.as_deref(), Some("Swapnil"));
    assert_eq!(members[0].nickname.as_deref(), Some("NewNick"));
    assert!(members[0].is_owner);
}
