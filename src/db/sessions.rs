use crate::db::{current_timestamp_u64, DbStore};
use crate::error::BotResult;
use crate::state::{Preferences, SessionData, SessionOrigin};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use std::collections::HashMap;

pub const PREFERENCES_KEY: &str = "user_preferences";

fn origin_to_str(origin: SessionOrigin) -> &'static str {
    match origin {
        SessionOrigin::Spawn => "spawn",
        SessionOrigin::Tag => "tag",
    }
}

fn str_to_origin(s: &str) -> SessionOrigin {
    match s {
        "tag" => SessionOrigin::Tag,
        _ => SessionOrigin::Spawn,
    }
}

fn row_to_session(row: &Row<'_>) -> rusqlite::Result<SessionData> {
    let channel_id: i64 = row.get("channel_id")?;
    let parent_channel_id: Option<i64> = row.get("parent_channel_id")?;
    let guild_id: Option<i64> = row.get("guild_id")?;
    let origin_str: String = row.get("origin")?;
    let is_closed_int: i64 = row.get("is_closed")?;
    let created_at: i64 = row.get("created_at")?;
    let last_active_at: i64 = row.get("last_active_at")?;

    Ok(SessionData {
        chat_id: row.get("chat_id")?,
        kind: row.get("kind")?,
        parent_chat_id: row.get("parent_chat_id")?,
        channel_id: channel_id as u64,
        parent_channel_id: parent_channel_id.map(|v| v as u64),
        guild_id: guild_id.map(|v| v as u64),
        title: row.get("title")?,
        project_dir: row.get("project_dir")?,
        harness: row.get("harness")?,
        model: row.get("model")?,
        effort: row.get("effort")?,
        created_at: created_at as u64,
        last_active_at: last_active_at as u64,
        origin: str_to_origin(&origin_str),
        is_closed: is_closed_int != 0,
        handoff_context: row.get("handoff_context")?,
    })
}

pub(crate) fn upsert_session_tx(
    tx: &Transaction<'_>,
    session: &SessionData,
    backend_override: Option<&str>,
) -> BotResult<()> {
    let backend = backend_override.unwrap_or_else(|| {
        if session.harness == "rig" {
            "rig"
        } else {
            "zeron"
        }
    });

    tx.execute(
        "
        INSERT INTO sessions (
            channel_id, chat_id, backend, kind, parent_chat_id, parent_channel_id,
            guild_id, title, project_dir, harness, model, effort, origin,
            is_closed, handoff_context, created_at, last_active_at
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6,
            ?7, ?8, ?9, ?10, ?11, ?12, ?13,
            ?14, ?15, ?16, ?17
        )
        ON CONFLICT(channel_id) DO UPDATE SET
            chat_id = excluded.chat_id,
            backend = excluded.backend,
            kind = excluded.kind,
            parent_chat_id = excluded.parent_chat_id,
            parent_channel_id = excluded.parent_channel_id,
            guild_id = excluded.guild_id,
            title = excluded.title,
            project_dir = excluded.project_dir,
            harness = excluded.harness,
            model = excluded.model,
            effort = excluded.effort,
            origin = excluded.origin,
            is_closed = excluded.is_closed,
            handoff_context = excluded.handoff_context,
            created_at = excluded.created_at,
            last_active_at = excluded.last_active_at
        ",
        params![
            session.channel_id as i64,
            session.chat_id,
            backend,
            session.kind,
            session.parent_chat_id,
            session.parent_channel_id.map(|v| v as i64),
            session.guild_id.map(|v| v as i64),
            session.title,
            session.project_dir,
            session.harness,
            session.model,
            session.effort,
            origin_to_str(session.origin),
            if session.is_closed { 1i64 } else { 0i64 },
            session.handoff_context,
            session.created_at as i64,
            session.last_active_at as i64,
        ],
    )?;
    Ok(())
}

pub(crate) fn save_preferences_conn(conn: &Connection, prefs: &Preferences) -> BotResult<()> {
    let json = serde_json::to_string(prefs)?;
    let now = current_timestamp_u64() as i64;
    conn.execute(
        "
        INSERT INTO preferences (key, value_json, updated_at)
        VALUES (?1, ?2, ?3)
        ON CONFLICT(key) DO UPDATE SET
            value_json = excluded.value_json,
            updated_at = excluded.updated_at
        ",
        params![PREFERENCES_KEY, json, now],
    )?;
    Ok(())
}

impl DbStore {
    pub async fn upsert_session(
        &self,
        session: SessionData,
        backend_override: Option<String>,
    ) -> BotResult<()> {
        self.with_conn(move |conn| {
            let tx = conn.transaction()?;
            upsert_session_tx(&tx, &session, backend_override.as_deref())?;
            tx.commit()?;
            Ok(())
        })
        .await
    }

    pub async fn upsert_all_sessions(&self, sessions: HashMap<u64, SessionData>) -> BotResult<()> {
        self.with_conn(move |conn| {
            let tx = conn.transaction()?;
            // Remove sessions no longer present in the in-memory map, then upsert remaining.
            {
                let mut existing_ids = Vec::new();
                {
                    let mut stmt = tx.prepare("SELECT channel_id FROM sessions")?;
                    let rows = stmt.query_map([], |row| row.get::<_, i64>(0))?;
                    for id in rows {
                        existing_ids.push(id?);
                    }
                }
                for cid in existing_ids {
                    if !sessions.contains_key(&(cid as u64)) {
                        tx.execute("DELETE FROM sessions WHERE channel_id = ?1", params![cid])?;
                    }
                }
            }
            for session in sessions.values() {
                upsert_session_tx(&tx, session, None)?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }

    pub async fn get_session(&self, channel_id: u64) -> BotResult<Option<SessionData>> {
        self.with_conn(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT channel_id, chat_id, kind, parent_chat_id, parent_channel_id,
                        guild_id, title, project_dir, harness, model, effort, origin,
                        is_closed, handoff_context, created_at, last_active_at
                 FROM sessions
                 WHERE channel_id = ?1",
            )?;
            let res = stmt
                .query_row(params![channel_id as i64], row_to_session)
                .optional()?;
            Ok(res)
        })
        .await
    }

    pub async fn get_session_backend(&self, channel_id: u64) -> BotResult<Option<String>> {
        self.with_conn(move |conn| {
            let res = conn
                .query_row(
                    "SELECT backend FROM sessions WHERE channel_id = ?1",
                    params![channel_id as i64],
                    |r| r.get::<_, String>(0),
                )
                .optional()?;
            Ok(res)
        })
        .await
    }

    pub async fn list_sessions(&self) -> BotResult<HashMap<u64, SessionData>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT channel_id, chat_id, kind, parent_chat_id, parent_channel_id,
                        guild_id, title, project_dir, harness, model, effort, origin,
                        is_closed, handoff_context, created_at, last_active_at
                 FROM sessions",
            )?;
            let rows = stmt.query_map([], row_to_session)?;
            let mut map = HashMap::new();
            for item in rows {
                let session = item?;
                map.insert(session.channel_id, session);
            }
            Ok(map)
        })
        .await
    }

    pub async fn delete_session(&self, channel_id: u64) -> BotResult<bool> {
        self.with_conn(move |conn| {
            let changed = conn.execute(
                "DELETE FROM sessions WHERE channel_id = ?1",
                params![channel_id as i64],
            )?;
            Ok(changed > 0)
        })
        .await
    }

    pub async fn save_preferences(&self, prefs: Preferences) -> BotResult<()> {
        self.with_conn(move |conn| save_preferences_conn(conn, &prefs))
            .await
    }

    pub async fn load_preferences(&self) -> BotResult<Option<Preferences>> {
        self.with_conn(|conn| {
            let json_opt: Option<String> = conn
                .query_row(
                    "SELECT value_json FROM preferences WHERE key = ?1",
                    params![PREFERENCES_KEY],
                    |r| r.get(0),
                )
                .optional()?;
            match json_opt {
                Some(raw) => {
                    let prefs = serde_json::from_str::<Preferences>(&raw)?;
                    Ok(Some(prefs))
                }
                None => Ok(None),
            }
        })
        .await
    }

    /// Persist or update an approval/modal audit row in `tool_approvals`.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_tool_approval_resolution(
        &self,
        request_id: &str,
        channel_id: u64,
        user_id: Option<u64>,
        kind: &str,
        tool_name: &str,
        payload_json: &str,
        status: &str,
        response_json: Option<&str>,
        created_at: i64,
        resolved_at: Option<i64>,
    ) -> BotResult<()> {
        let request_id = request_id.to_string();
        let kind = kind.to_string();
        let tool_name = tool_name.to_string();
        let payload_json = payload_json.to_string();
        let status = status.to_string();
        let response_json = response_json.map(ToOwned::to_owned);

        self.with_conn(move |conn| {
            conn.execute(
                "
                INSERT INTO tool_approvals (
                    request_id, channel_id, user_id, kind, tool_name,
                    payload_json, status, response_json, created_at, resolved_at
                )
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                ON CONFLICT(request_id) DO UPDATE SET
                    user_id = COALESCE(excluded.user_id, tool_approvals.user_id),
                    status = excluded.status,
                    response_json = excluded.response_json,
                    resolved_at = excluded.resolved_at
                ",
                params![
                    request_id,
                    channel_id as i64,
                    user_id.map(|u| u as i64),
                    kind,
                    tool_name,
                    payload_json,
                    status,
                    response_json,
                    created_at,
                    resolved_at,
                ],
            )?;
            Ok(())
        })
        .await
    }
}
