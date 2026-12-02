use crate::db::{current_timestamp_u64, sanitize_fts5_query, DbStore};
use crate::error::BotResult;
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SkillRecord {
    pub name: String,
    pub path: String,
    pub description: String,
    pub body_preview: String,
    pub source: String,
    pub updated_at: u64,
    pub score: Option<f64>,
}

fn row_to_skill(row: &Row<'_>, with_score: bool) -> rusqlite::Result<SkillRecord> {
    let updated_at: i64 = row.get("updated_at")?;
    let score = if with_score {
        Some(row.get::<_, f64>("score")?)
    } else {
        None
    };
    Ok(SkillRecord {
        name: row.get("name")?,
        path: row.get("path")?,
        description: row.get("description")?,
        body_preview: row.get("body_preview")?,
        source: row.get("source")?,
        updated_at: updated_at as u64,
        score,
    })
}

impl DbStore {
    pub async fn upsert_skill(
        &self,
        name: &str,
        path: &str,
        description: &str,
        body_preview: &str,
        source: &str,
    ) -> BotResult<()> {
        let name = name.to_string();
        let path = path.to_string();
        let description = description.to_string();
        let body_preview = body_preview.to_string();
        let source = source.to_string();
        let now = current_timestamp_u64() as i64;

        self.with_conn(move |conn| {
            conn.execute(
                "
                INSERT INTO skills (name, path, description, body_preview, source, updated_at)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                ON CONFLICT(name) DO UPDATE SET
                    path = excluded.path,
                    description = excluded.description,
                    body_preview = excluded.body_preview,
                    source = excluded.source,
                    updated_at = excluded.updated_at
                ",
                params![name, path, description, body_preview, source, now],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn get_skill(&self, name: &str) -> BotResult<Option<SkillRecord>> {
        let name = name.to_string();
        self.with_conn(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT name, path, description, body_preview, source, updated_at
                 FROM skills WHERE name = ?1",
            )?;
            let res = stmt
                .query_row(params![name], |r| row_to_skill(r, false))
                .optional()?;
            Ok(res)
        })
        .await
    }

    pub async fn list_skills(&self, limit: u32) -> BotResult<Vec<SkillRecord>> {
        self.with_conn(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT name, path, description, body_preview, source, updated_at
                 FROM skills
                 ORDER BY name ASC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit as i64], |r| row_to_skill(r, false))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn search_skills(&self, query: &str, limit: u32) -> BotResult<Vec<SkillRecord>> {
        let Some(fts_query) = sanitize_fts5_query(query) else {
            return self.list_skills(limit).await;
        };

        self.with_conn(move |conn| {
            let mut stmt = conn.prepare(
                "
                SELECT s.name, s.path, s.description, s.body_preview, s.source, s.updated_at,
                       bm25(skills_fts, 2.0, 1.5, 1.0) AS score
                FROM skills_fts
                JOIN skills s ON s.rowid = skills_fts.rowid
                WHERE skills_fts MATCH ?1
                ORDER BY score ASC, s.name ASC
                LIMIT ?2
                ",
            )?;
            let rows =
                stmt.query_map(params![fts_query, limit as i64], |r| row_to_skill(r, true))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn delete_skill(&self, name: &str) -> BotResult<bool> {
        let name = name.to_string();
        self.with_conn(move |conn| {
            let changed = conn.execute("DELETE FROM skills WHERE name = ?1", params![name])?;
            Ok(changed > 0)
        })
        .await
    }

    pub async fn set_channel_skill_enabled(
        &self,
        channel_id: u64,
        skill_name: &str,
        enabled: bool,
    ) -> BotResult<()> {
        let skill_name = skill_name.to_string();
        self.with_conn(move |conn| {
            conn.execute(
                "
                INSERT INTO channel_skills (channel_id, skill_name, enabled)
                VALUES (?1, ?2, ?3)
                ON CONFLICT(channel_id, skill_name) DO UPDATE SET
                    enabled = excluded.enabled
                ",
                params![
                    channel_id as i64,
                    skill_name,
                    if enabled { 1i64 } else { 0i64 }
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn list_channel_skills(&self, channel_id: u64) -> BotResult<Vec<(String, bool)>> {
        self.with_conn(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT skill_name, enabled FROM channel_skills WHERE channel_id = ?1 ORDER BY skill_name ASC",
            )?;
            let rows = stmt.query_map(params![channel_id as i64], |r| {
                let name: String = r.get(0)?;
                let enabled: i64 = r.get(1)?;
                Ok((name, enabled != 0))
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
    }
}
