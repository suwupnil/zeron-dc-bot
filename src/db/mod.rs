pub mod crabs;
pub mod history;
pub mod schedules;
pub mod schema;
pub mod sessions;
pub mod skills;
pub mod users;

use crate::error::{BotError, BotResult};
use crate::state::{Preferences, SessionData};
use rusqlite::Connection;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::info;

pub use crabs::{CrabRunRecord, CrabSubtaskState};
pub use history::{MessageRecord, NewMessage};
pub use schedules::ScheduledAutomationRecord;
pub use skills::SkillRecord;
pub use users::{DiscordUserRecord, GuildInfoRecord, GuildMemberView};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationReport {
    pub sessions_imported: usize,
    pub preferences_imported: bool,
}

#[derive(Clone)]
pub struct DbStore {
    conn: Arc<Mutex<Connection>>,
    path: Option<PathBuf>,
}

impl DbStore {
    pub fn open(path: impl AsRef<Path>) -> BotResult<Self> {
        let path_ref = path.as_ref();
        if let Some(parent) = path_ref.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let mut conn = Connection::open(path_ref)?;
        schema::init_pragmas(&conn)?;
        schema::run_migrations(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            path: Some(path_ref.to_path_buf()),
        })
    }

    pub fn open_in_memory() -> BotResult<Self> {
        let mut conn = Connection::open_in_memory()?;
        schema::init_pragmas(&conn)?;
        schema::run_migrations(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            path: None,
        })
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn with_conn_sync<F, R>(&self, f: F) -> BotResult<R>
    where
        F: FnOnce(&mut Connection) -> BotResult<R>,
    {
        let mut guard = self
            .conn
            .lock()
            .map_err(|e| BotError::Db(format!("SQLite mutex poisoned: {}", e)))?;
        f(&mut guard)
    }

    pub async fn with_conn<F, R>(&self, f: F) -> BotResult<R>
    where
        F: FnOnce(&mut Connection) -> BotResult<R> + Send + 'static,
        R: Send + 'static,
    {
        let conn_arc = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let mut guard = conn_arc
                .lock()
                .map_err(|e| BotError::Db(format!("SQLite mutex poisoned: {}", e)))?;
            f(&mut guard)
        })
        .await
        .map_err(|e| BotError::Db(format!("SQLite blocking task failed: {}", e)))?
    }

    pub async fn journal_mode(&self) -> BotResult<String> {
        self.with_conn(|conn| {
            let mode: String = conn.query_row("PRAGMA journal_mode;", [], |r| r.get(0))?;
            Ok(mode)
        })
        .await
    }

    pub async fn schema_version(&self) -> BotResult<i64> {
        self.with_conn(|conn| {
            let ver: i64 = conn.query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
                [],
                |r| r.get(0),
            )?;
            Ok(ver)
        })
        .await
    }

    pub async fn migrate_legacy_json(
        &self,
        sessions_path: &Path,
        preferences_path: &Path,
    ) -> BotResult<MigrationReport> {
        let sessions_path = sessions_path.to_path_buf();
        let preferences_path = preferences_path.to_path_buf();
        self.with_conn(move |conn| {
            migrate_legacy_json_sync(conn, &sessions_path, &preferences_path)
        })
        .await
    }
}

pub fn migrate_legacy_json_sync(
    conn: &mut Connection,
    sessions_path: &Path,
    preferences_path: &Path,
) -> BotResult<MigrationReport> {
    let mut report = MigrationReport::default();

    let session_count: i64 = conn.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))?;
    if session_count == 0 && sessions_path.exists() {
        let content = std::fs::read_to_string(sessions_path)?;
        if let Ok(loaded) = serde_json::from_str::<HashMap<u64, SessionData>>(&content) {
            if !loaded.is_empty() {
                let tx = conn.transaction()?;
                for session in loaded.values() {
                    sessions::upsert_session_tx(&tx, session, None)?;
                    report.sessions_imported += 1;
                }
                tx.commit()?;
                info!(
                    "Migrated {} legacy sessions from {:?} into SQLite",
                    report.sessions_imported, sessions_path
                );
            }
        }
    }

    let pref_exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM preferences WHERE key = ?1",
        rusqlite::params![sessions::PREFERENCES_KEY],
        |r| r.get(0),
    )?;
    if pref_exists == 0 && preferences_path.exists() {
        let content = std::fs::read_to_string(preferences_path)?;
        if let Ok(prefs) = serde_json::from_str::<Preferences>(&content) {
            sessions::save_preferences_conn(conn, &prefs)?;
            report.preferences_imported = true;
            info!(
                "Migrated legacy preferences from {:?} into SQLite",
                preferences_path
            );
        }
    }

    Ok(report)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionMode {
    Ask,
    AutoAllow,
    Yolo,
}

impl PermissionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::AutoAllow => "auto_allow",
            Self::Yolo => "yolo",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" | "auto_allow" | "auto-allow" => Self::AutoAllow,
            "yolo" => Self::Yolo,
            _ => Self::Ask,
        }
    }

    pub fn display_label(&self) -> &'static str {
        match self {
            Self::Ask => "Ask (approve every gated action)",
            Self::AutoAllow => "Auto Allow (decision model checks safety)",
            Self::Yolo => "YOLO (execute directly; ask only for critical actions)",
        }
    }
}

impl DbStore {
    pub async fn set_channel_permission_mode(
        &self,
        channel_id: u64,
        mode: PermissionMode,
    ) -> BotResult<()> {
        let now = current_timestamp_u64() as i64;
        let mode_str = mode.as_str().to_string();
        let ch = channel_id as i64;
        self.with_conn(move |conn| {
            conn.execute(
                "INSERT INTO channel_permissions (channel_id, mode, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(channel_id) DO UPDATE SET mode = excluded.mode, updated_at = excluded.updated_at",
                rusqlite::params![ch, mode_str, now],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn get_channel_permission_mode(&self, channel_id: u64) -> PermissionMode {
        let ch = channel_id as i64;
        let res: BotResult<Option<String>> = self
            .with_conn(move |conn| {
                let mut stmt =
                    conn.prepare("SELECT mode FROM channel_permissions WHERE channel_id = ?1")?;
                let mut rows = stmt.query(rusqlite::params![ch])?;
                if let Some(row) = rows.next()? {
                    let m: String = row.get(0)?;
                    Ok(Some(m))
                } else {
                    Ok(None)
                }
            })
            .await;
        match res {
            Ok(Some(m)) => PermissionMode::from_str_lossy(&m),
            _ => PermissionMode::Ask,
        }
    }
}

pub(crate) fn current_timestamp_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Sanitize arbitrary user text into a safe FTS5 MATCH expression by quoting each
/// whitespace-separated token. Prevents syntax errors on punctuation like `-`, `:`, `*`, `(`.
pub(crate) fn sanitize_fts5_query(raw: &str) -> Option<String> {
    let tokens: Vec<String> = raw
        .split_whitespace()
        .filter_map(|tok| {
            let cleaned = tok.replace('"', "\"\"").trim().to_string();
            if cleaned.is_empty() {
                None
            } else {
                Some(format!("\"{}\"", cleaned))
            }
        })
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" "))
    }
}
