use std::collections::HashMap;
use std::path::PathBuf;
use tempfile::tempdir;
use zeron_dc_bot::config::Config;
use zeron_dc_bot::db::{DbStore, NewMessage};
use zeron_dc_bot::state::{AppState, Preferences, SessionData, SessionOrigin};
use zeron_dc_bot::zeron::ZeronClient;

#[tokio::test]
async fn test_wal_pragmas_and_schema_migrations() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("nested").join("zeron.db");

    let db = DbStore::open(&db_path).expect("DbStore::open should succeed");
    assert_eq!(db.journal_mode().await.unwrap().to_lowercase(), "wal");
    assert_eq!(db.schema_version().await.unwrap(), 1);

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
        "memory_entries",
        "memory_fts",
        "skills",
        "skills_fts",
        "channel_skills",
        "tool_approvals",
        "github_sync_state",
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
    assert_eq!(db2.schema_version().await.unwrap(), 1);
}

#[tokio::test]
async fn test_legacy_json_to_sqlite_migration_via_app_state() {
    let dir = tempdir().unwrap();
    let sessions_path = dir.path().join("sessions.json");
    let preferences_path = dir.path().join("preferences.json");
    let db_path = dir.path().join("zeron.db");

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
    let zeron = ZeronClient::new(&config.zeron_path);
    let state = AppState::new(config.clone(), zeron.clone());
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
async fn test_fts5_bm25_memory_search_update_delete() {
    let db = DbStore::open_in_memory().unwrap();

    let id1 = db
        .insert_memory(
            "project:/repo",
            "SQLite WAL Concurrency",
            "Use WAL journal mode and spawn_blocking for rusqlite access.",
            "sqlite,rust,concurrency",
            "agent",
        )
        .await
        .unwrap();
    let id2 = db
        .insert_memory(
            "project:/repo",
            "Discord Formatting",
            "Split messages at 1950 chars while preserving code fences. Also mentions sqlite briefly.",
            "discord,formatter",
            "user",
        )
        .await
        .unwrap();
    let id3 = db
        .insert_memory(
            "global",
            "Global Rust Tip",
            "Never hold a tokio RwLock across an await point.",
            "rust,async",
            "user",
        )
        .await
        .unwrap();

    // Title match + tag match on id1 should rank above incidental body match on id2
    let hits = db
        .search_memories("sqlite", Some("project:/repo"), 10)
        .await
        .unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].id, id1);
    assert_eq!(hits[1].id, id2);
    assert!(hits[0].score.is_some());

    // Punctuation-heavy query should not trigger FTS5 syntax error
    let punct_hits = db
        .search_memories("spawn_blocking: (rusqlite-access!)", None, 10)
        .await
        .unwrap();
    assert!(!punct_hits.is_empty());

    // Update id1: replace sqlite/WAL with PostgreSQL; old term should no longer match id1
    let updated = db
        .update_memory(
            id1,
            "Postgres Pooling",
            "Use connection pooling for external databases.",
            "postgres,database",
        )
        .await
        .unwrap();
    assert!(updated);

    let after_update_old = db.search_memories("sqlite", None, 10).await.unwrap();
    assert_eq!(after_update_old.len(), 1);
    assert_eq!(after_update_old[0].id, id2);

    let after_update_new = db.search_memories("pooling", None, 10).await.unwrap();
    assert_eq!(after_update_new.len(), 1);
    assert_eq!(after_update_new[0].id, id1);

    // Delete id3 and verify FTS index no longer returns it
    assert!(db.delete_memory(id3).await.unwrap());
    let after_delete = db.search_memories("RwLock", None, 10).await.unwrap();
    assert!(after_delete.is_empty());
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
        sqlite_db_path: PathBuf::from("/dev/null/cannot-create-dir/zeron.db"),
        ..Default::default()
    };
    let zeron = ZeronClient::new(&config.zeron_path);
    let state = AppState::new(config, zeron);
    assert!(state.db.path().is_none());
}
