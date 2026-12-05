use rusqlite::{params, Row};
use serde::{Deserialize, Serialize};

use crate::db::{current_timestamp_u64, DbStore};
use crate::error::BotResult;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CrabSubtaskState {
    pub index: usize,
    pub name: String,
    pub status: String,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CrabRunRecord {
    pub id: String,
    pub channel_id: u64,
    pub parent_chat_id: String,
    pub task: String,
    pub status: String,
    pub subtasks_json: String,
    pub created_at: u64,
    pub completed_at: Option<u64>,
}

fn row_to_crab_run(row: &Row<'_>) -> rusqlite::Result<CrabRunRecord> {
    let channel_id: i64 = row.get("channel_id")?;
    let created_at: i64 = row.get("created_at")?;
    let completed_at: Option<i64> = row.get("completed_at")?;
    Ok(CrabRunRecord {
        id: row.get("id")?,
        channel_id: channel_id as u64,
        parent_chat_id: row.get("parent_chat_id")?,
        task: row.get("task")?,
        status: row.get("status")?,
        subtasks_json: row.get("subtasks_json")?,
        created_at: created_at as u64,
        completed_at: completed_at.map(|v| v as u64),
    })
}

impl DbStore {
    pub async fn upsert_crab_run(&self, run: &CrabRunRecord) -> BotResult<()> {
        let run = run.clone();
        self.with_conn(move |conn| {
            conn.execute(
                "INSERT INTO crab_runs (id, channel_id, parent_chat_id, task, status, subtasks_json, created_at, completed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(id) DO UPDATE SET
                   status = excluded.status,
                   subtasks_json = excluded.subtasks_json,
                   completed_at = excluded.completed_at",
                params![
                    run.id,
                    run.channel_id as i64,
                    run.parent_chat_id,
                    run.task,
                    run.status,
                    run.subtasks_json,
                    if run.created_at == 0 {
                        current_timestamp_u64() as i64
                    } else {
                        run.created_at as i64
                    },
                    run.completed_at.map(|v| v as i64),
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn list_crab_runs_for_channel(
        &self,
        channel_id: u64,
        limit: u32,
    ) -> BotResult<Vec<CrabRunRecord>> {
        let lim = limit.clamp(1, 20) as i64;
        self.with_conn(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, channel_id, parent_chat_id, task, status, subtasks_json, created_at, completed_at
                 FROM crab_runs
                 WHERE channel_id = ?1
                 ORDER BY created_at DESC
                 LIMIT ?2",
            )?;
            let rows = stmt
                .query_map(params![channel_id as i64, lim], row_to_crab_run)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
    }
}
