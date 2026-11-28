use crate::error::BotResult;
use rusqlite::Connection;
use std::time::{SystemTime, UNIX_EPOCH};

pub const CURRENT_SCHEMA_VERSION: i64 = 1;

fn current_timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub fn init_pragmas(conn: &Connection) -> BotResult<()> {
    conn.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = NORMAL;
        PRAGMA foreign_keys = ON;
        PRAGMA busy_timeout = 5000;
        ",
    )?;
    Ok(())
}

pub fn run_migrations(conn: &mut Connection) -> BotResult<()> {
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS schema_migrations (
            version     INTEGER PRIMARY KEY,
            applied_at  INTEGER NOT NULL
        );
        ",
    )?;

    let current_version: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |row| row.get(0),
    )?;

    if current_version < 1 {
        let tx = conn.transaction()?;
        tx.execute_batch(V1_MIGRATION_SQL)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
            rusqlite::params![1i64, current_timestamp()],
        )?;
        tx.commit()?;
    }

    Ok(())
}

const V1_MIGRATION_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS sessions (
    channel_id          INTEGER PRIMARY KEY,
    chat_id             TEXT NOT NULL,
    backend             TEXT NOT NULL DEFAULT 'zeron',
    kind                TEXT NOT NULL DEFAULT 'chat',
    parent_chat_id      TEXT,
    parent_channel_id   INTEGER,
    guild_id            INTEGER,
    title               TEXT NOT NULL,
    project_dir         TEXT NOT NULL DEFAULT '',
    harness             TEXT NOT NULL,
    model               TEXT,
    effort              TEXT,
    origin              TEXT NOT NULL DEFAULT 'spawn',
    is_closed           INTEGER NOT NULL DEFAULT 0,
    handoff_context     TEXT,
    created_at          INTEGER NOT NULL,
    last_active_at      INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sessions_chat_id ON sessions(chat_id);

CREATE TABLE IF NOT EXISTS preferences (
    key         TEXT PRIMARY KEY,
    value_json  TEXT NOT NULL,
    updated_at  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS messages (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    channel_id          INTEGER NOT NULL,
    chat_id             TEXT NOT NULL,
    role                TEXT NOT NULL,
    author_name         TEXT,
    content             TEXT NOT NULL,
    reasoning           TEXT,
    tool_calls_json     TEXT,
    attachments_json    TEXT,
    discord_message_id  INTEGER,
    created_at          INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_messages_channel_time ON messages(channel_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_messages_chat_time ON messages(chat_id, created_at DESC);

CREATE TABLE IF NOT EXISTS memory_entries (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    scope       TEXT NOT NULL,
    title       TEXT NOT NULL,
    content     TEXT NOT NULL,
    tags        TEXT NOT NULL DEFAULT '',
    source      TEXT NOT NULL DEFAULT 'user',
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);

CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(
    title,
    content,
    tags,
    content='memory_entries',
    content_rowid='id',
    tokenize='porter unicode61'
);

CREATE TRIGGER IF NOT EXISTS memory_entries_ai AFTER INSERT ON memory_entries BEGIN
    INSERT INTO memory_fts(rowid, title, content, tags)
    VALUES (new.id, new.title, new.content, new.tags);
END;
CREATE TRIGGER IF NOT EXISTS memory_entries_ad AFTER DELETE ON memory_entries BEGIN
    INSERT INTO memory_fts(memory_fts, rowid, title, content, tags)
    VALUES ('delete', old.id, old.title, old.content, old.tags);
END;
CREATE TRIGGER IF NOT EXISTS memory_entries_au AFTER UPDATE ON memory_entries BEGIN
    INSERT INTO memory_fts(memory_fts, rowid, title, content, tags)
    VALUES ('delete', old.id, old.title, old.content, old.tags);
    INSERT INTO memory_fts(rowid, title, content, tags)
    VALUES (new.id, new.title, new.content, new.tags);
END;

CREATE TABLE IF NOT EXISTS skills (
    name            TEXT PRIMARY KEY,
    path            TEXT NOT NULL,
    description     TEXT NOT NULL DEFAULT '',
    body_preview    TEXT NOT NULL DEFAULT '',
    source          TEXT NOT NULL DEFAULT 'filesystem',
    updated_at      INTEGER NOT NULL
);

CREATE VIRTUAL TABLE IF NOT EXISTS skills_fts USING fts5(
    name,
    description,
    body_preview,
    content='skills',
    content_rowid='rowid',
    tokenize='porter unicode61'
);

CREATE TRIGGER IF NOT EXISTS skills_ai AFTER INSERT ON skills BEGIN
    INSERT INTO skills_fts(rowid, name, description, body_preview)
    VALUES (new.rowid, new.name, new.description, new.body_preview);
END;
CREATE TRIGGER IF NOT EXISTS skills_ad AFTER DELETE ON skills BEGIN
    INSERT INTO skills_fts(skills_fts, rowid, name, description, body_preview)
    VALUES ('delete', old.rowid, old.name, old.description, old.body_preview);
END;
CREATE TRIGGER IF NOT EXISTS skills_au AFTER UPDATE ON skills BEGIN
    INSERT INTO skills_fts(skills_fts, rowid, name, description, body_preview)
    VALUES ('delete', old.rowid, old.name, old.description, old.body_preview);
    INSERT INTO skills_fts(rowid, name, description, body_preview)
    VALUES (new.rowid, new.name, new.description, new.body_preview);
END;

CREATE TABLE IF NOT EXISTS channel_skills (
    channel_id  INTEGER NOT NULL,
    skill_name  TEXT NOT NULL,
    enabled     INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (channel_id, skill_name)
);

CREATE TABLE IF NOT EXISTS tool_approvals (
    request_id      TEXT PRIMARY KEY,
    channel_id      INTEGER NOT NULL,
    user_id         INTEGER,
    kind            TEXT NOT NULL,
    tool_name       TEXT NOT NULL,
    payload_json    TEXT NOT NULL,
    status          TEXT NOT NULL,
    response_json   TEXT,
    created_at      INTEGER NOT NULL,
    resolved_at     INTEGER
);

CREATE TABLE IF NOT EXISTS github_sync_state (
    repo            TEXT NOT NULL,
    kind            TEXT NOT NULL,
    external_id     TEXT NOT NULL,
    title           TEXT NOT NULL,
    state           TEXT NOT NULL,
    url             TEXT NOT NULL,
    payload_json    TEXT NOT NULL,
    synced_at       INTEGER NOT NULL,
    PRIMARY KEY (repo, kind, external_id)
);
"#;
