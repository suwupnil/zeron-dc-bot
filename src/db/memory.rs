use crate::db::{current_timestamp_u64, sanitize_fts5_query, DbStore};
use crate::error::BotResult;
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MemoryEntry {
    pub id: i64,
    pub scope: String,
    pub title: String,
    pub content: String,
    pub tags: String,
    pub source: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub score: Option<f64>,
}

fn row_to_memory(row: &Row<'_>, with_score: bool) -> rusqlite::Result<MemoryEntry> {
    let created_at: i64 = row.get("created_at")?;
    let updated_at: i64 = row.get("updated_at")?;
    let score = if with_score {
        Some(row.get::<_, f64>("score")?)
    } else {
        None
    };
    Ok(MemoryEntry {
        id: row.get("id")?,
        scope: row.get("scope")?,
        title: row.get("title")?,
        content: row.get("content")?,
        tags: row.get("tags")?,
        source: row.get("source")?,
        created_at: created_at as u64,
        updated_at: updated_at as u64,
        score,
    })
}

impl DbStore {
    pub async fn insert_memory(
        &self,
        scope: &str,
        title: &str,
        content: &str,
        tags: &str,
        source: &str,
    ) -> BotResult<i64> {
        let scope = scope.to_string();
        let title = title.to_string();
        let content = content.to_string();
        let tags = tags.to_string();
        let source = source.to_string();
        let now = current_timestamp_u64() as i64;

        self.with_conn(move |conn| {
            conn.execute(
                "
                INSERT INTO memory_entries (scope, title, content, tags, source, created_at, updated_at)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                ",
                params![scope, title, content, tags, source, now, now],
            )?;
            Ok(conn.last_insert_rowid())
        })
        .await
    }

    pub async fn update_memory(
        &self,
        id: i64,
        title: &str,
        content: &str,
        tags: &str,
    ) -> BotResult<bool> {
        let title = title.to_string();
        let content = content.to_string();
        let tags = tags.to_string();
        let now = current_timestamp_u64() as i64;

        self.with_conn(move |conn| {
            let changed = conn.execute(
                "
                UPDATE memory_entries
                SET title = ?1, content = ?2, tags = ?3, updated_at = ?4
                WHERE id = ?5
                ",
                params![title, content, tags, now, id],
            )?;
            Ok(changed > 0)
        })
        .await
    }

    pub async fn delete_memory(&self, id: i64) -> BotResult<bool> {
        self.with_conn(move |conn| {
            let changed = conn.execute("DELETE FROM memory_entries WHERE id = ?1", params![id])?;
            Ok(changed > 0)
        })
        .await
    }

    pub async fn get_memory(&self, id: i64) -> BotResult<Option<MemoryEntry>> {
        self.with_conn(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, scope, title, content, tags, source, created_at, updated_at
                 FROM memory_entries WHERE id = ?1",
            )?;
            let res = stmt
                .query_row(params![id], |r| row_to_memory(r, false))
                .optional()?;
            Ok(res)
        })
        .await
    }

    pub async fn list_memories(
        &self,
        scope: Option<&str>,
        limit: u32,
    ) -> BotResult<Vec<MemoryEntry>> {
        let scope = scope.map(ToOwned::to_owned);
        self.with_conn(move |conn| {
            let mut out = Vec::new();
            if let Some(s) = scope {
                let mut stmt = conn.prepare(
                    "SELECT id, scope, title, content, tags, source, created_at, updated_at
                     FROM memory_entries
                     WHERE scope = ?1
                     ORDER BY updated_at DESC, id DESC
                     LIMIT ?2",
                )?;
                let rows = stmt.query_map(params![s, limit as i64], |r| row_to_memory(r, false))?;
                for row in rows {
                    out.push(row?);
                }
            } else {
                let mut stmt = conn.prepare(
                    "SELECT id, scope, title, content, tags, source, created_at, updated_at
                     FROM memory_entries
                     ORDER BY updated_at DESC, id DESC
                     LIMIT ?1",
                )?;
                let rows = stmt.query_map(params![limit as i64], |r| row_to_memory(r, false))?;
                for row in rows {
                    out.push(row?);
                }
            }
            Ok(out)
        })
        .await
    }

    pub async fn search_memories(
        &self,
        query: &str,
        scope: Option<&str>,
        limit: u32,
    ) -> BotResult<Vec<MemoryEntry>> {
        let Some(fts_query) = sanitize_fts5_query(query) else {
            return self.list_memories(scope, limit).await;
        };
        let scope = scope.map(ToOwned::to_owned);

        self.with_conn(move |conn| {
            let mut out = Vec::new();
            if let Some(s) = scope {
                let mut stmt = conn.prepare(
                    "
                    SELECT m.id, m.scope, m.title, m.content, m.tags, m.source,
                           m.created_at, m.updated_at,
                           bm25(memory_fts, 2.0, 1.0, 1.5) AS score
                    FROM memory_fts
                    JOIN memory_entries m ON m.id = memory_fts.rowid
                    WHERE memory_fts MATCH ?1 AND m.scope = ?2
                    ORDER BY score ASC, m.updated_at DESC
                    LIMIT ?3
                    ",
                )?;
                let rows = stmt.query_map(params![fts_query, s, limit as i64], |r| {
                    row_to_memory(r, true)
                })?;
                for row in rows {
                    out.push(row?);
                }
            } else {
                let mut stmt = conn.prepare(
                    "
                    SELECT m.id, m.scope, m.title, m.content, m.tags, m.source,
                           m.created_at, m.updated_at,
                           bm25(memory_fts, 2.0, 1.0, 1.5) AS score
                    FROM memory_fts
                    JOIN memory_entries m ON m.id = memory_fts.rowid
                    WHERE memory_fts MATCH ?1
                    ORDER BY score ASC, m.updated_at DESC
                    LIMIT ?2
                    ",
                )?;
                let rows =
                    stmt.query_map(params![fts_query, limit as i64], |r| row_to_memory(r, true))?;
                for row in rows {
                    out.push(row?);
                }
            }
            Ok(out)
        })
        .await
    }
}
