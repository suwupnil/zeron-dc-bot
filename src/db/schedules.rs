use crate::db::{current_timestamp_u64, DbStore};
use crate::error::BotResult;
use rusqlite::params;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledAutomationRecord {
    pub id: String,
    pub guild_id: Option<u64>,
    pub channel_id: u64,
    pub creator_user_id: u64,
    pub title: String,
    pub description: String,
    pub action_prompt: String,
    pub schedule_kind: String, // "once" | "recurring"
    pub interval_secs: Option<u64>,
    pub next_run_at_secs: u64,
    pub discord_event_id: Option<u64>,
    pub status: String, // "active" | "cancelled" | "completed"
    pub created_at: u64,
}

fn row_to_schedule(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduledAutomationRecord> {
    let guild_id_raw: Option<i64> = row.get(1)?;
    let channel_id_raw: i64 = row.get(2)?;
    let creator_raw: i64 = row.get(3)?;
    let interval_raw: Option<i64> = row.get(8)?;
    let next_run_raw: i64 = row.get(9)?;
    let discord_event_raw: Option<i64> = row.get(10)?;
    let created_raw: i64 = row.get(12)?;
    Ok(ScheduledAutomationRecord {
        id: row.get(0)?,
        guild_id: guild_id_raw.map(|v| v as u64),
        channel_id: channel_id_raw as u64,
        creator_user_id: creator_raw as u64,
        title: row.get(4)?,
        description: row.get(5)?,
        action_prompt: row.get(6)?,
        schedule_kind: row.get(7)?,
        interval_secs: interval_raw.map(|v| v as u64),
        next_run_at_secs: next_run_raw as u64,
        discord_event_id: discord_event_raw.map(|v| v as u64),
        status: row.get(11)?,
        created_at: created_raw as u64,
    })
}

impl DbStore {
    pub async fn create_scheduled_automation(
        &self,
        rec: &ScheduledAutomationRecord,
    ) -> BotResult<()> {
        let r = rec.clone();
        let now = current_timestamp_u64() as i64;
        self.with_conn(move |conn| {
            conn.execute(
                "INSERT INTO scheduled_automations (
                    id, guild_id, channel_id, creator_user_id, title, description,
                    action_prompt, schedule_kind, interval_secs, next_run_at_secs,
                    discord_event_id, status, created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    r.id,
                    r.guild_id.map(|v| v as i64),
                    r.channel_id as i64,
                    r.creator_user_id as i64,
                    r.title,
                    r.description,
                    r.action_prompt,
                    r.schedule_kind,
                    r.interval_secs.map(|v| v as i64),
                    r.next_run_at_secs as i64,
                    r.discord_event_id.map(|v| v as i64),
                    r.status,
                    r.created_at as i64,
                    now,
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn update_automation_discord_event(
        &self,
        id: &str,
        discord_event_id: Option<u64>,
    ) -> BotResult<()> {
        let id = id.to_string();
        let now = current_timestamp_u64() as i64;
        self.with_conn(move |conn| {
            conn.execute(
                "UPDATE scheduled_automations SET discord_event_id = ?1, updated_at = ?2 WHERE id = ?3",
                params![discord_event_id.map(|v| v as i64), now, id],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn list_scheduled_automations(
        &self,
        channel_id: Option<u64>,
        include_inactive: bool,
    ) -> BotResult<Vec<ScheduledAutomationRecord>> {
        self.with_conn(move |conn| {
            let mut sql = String::from(
                "SELECT id, guild_id, channel_id, creator_user_id, title, description,
                        action_prompt, schedule_kind, interval_secs, next_run_at_secs,
                        discord_event_id, status, created_at
                 FROM scheduled_automations WHERE 1=1",
            );
            if channel_id.is_some() {
                sql.push_str(" AND channel_id = ?1");
            }
            if !include_inactive {
                sql.push_str(" AND status = 'active'");
            }
            sql.push_str(" ORDER BY next_run_at_secs ASC");

            let mut stmt = conn.prepare(&sql)?;
            let mut out = Vec::new();
            let mut rows = if let Some(ch) = channel_id {
                stmt.query(params![ch as i64])?
            } else {
                stmt.query([])?
            };
            while let Some(row) = rows.next()? {
                out.push(row_to_schedule(row)?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn list_due_scheduled_automations(
        &self,
        now_secs: u64,
    ) -> BotResult<Vec<ScheduledAutomationRecord>> {
        let now_i64 = now_secs as i64;
        self.with_conn(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, guild_id, channel_id, creator_user_id, title, description,
                        action_prompt, schedule_kind, interval_secs, next_run_at_secs,
                        discord_event_id, status, created_at
                 FROM scheduled_automations
                 WHERE status = 'active' AND next_run_at_secs <= ?1
                 ORDER BY next_run_at_secs ASC",
            )?;
            let mut rows = stmt.query(params![now_i64])?;
            let mut out = Vec::new();
            while let Some(row) = rows.next()? {
                out.push(row_to_schedule(row)?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn mark_automation_ran(
        &self,
        id: &str,
        next_run_at_secs: Option<u64>,
        new_status: &str,
    ) -> BotResult<()> {
        let id = id.to_string();
        let new_status = new_status.to_string();
        let now = current_timestamp_u64() as i64;
        self.with_conn(move |conn| {
            if let Some(next_run) = next_run_at_secs {
                conn.execute(
                    "UPDATE scheduled_automations
                     SET next_run_at_secs = ?1, status = ?2, updated_at = ?3
                     WHERE id = ?4",
                    params![next_run as i64, new_status, now, id],
                )?;
            } else {
                conn.execute(
                    "UPDATE scheduled_automations SET status = ?1, updated_at = ?2 WHERE id = ?3",
                    params![new_status, now, id],
                )?;
            }
            Ok(())
        })
        .await
    }

    pub async fn cancel_automation_by_id(
        &self,
        id: &str,
    ) -> BotResult<Option<ScheduledAutomationRecord>> {
        let id = id.to_string();
        let now = current_timestamp_u64() as i64;
        self.with_conn(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, guild_id, channel_id, creator_user_id, title, description,
                        action_prompt, schedule_kind, interval_secs, next_run_at_secs,
                        discord_event_id, status, created_at
                 FROM scheduled_automations WHERE id = ?1",
            )?;
            let existing = stmt.query_row(params![&id], row_to_schedule).ok();
            if existing.is_some() {
                conn.execute(
                    "UPDATE scheduled_automations SET status = 'cancelled', updated_at = ?1 WHERE id = ?2",
                    params![now, &id],
                )?;
            }
            Ok(existing)
        })
        .await
    }

    pub async fn cancel_automation_by_discord_event(
        &self,
        discord_event_id: u64,
    ) -> BotResult<Option<ScheduledAutomationRecord>> {
        let ev_id = discord_event_id as i64;
        let now = current_timestamp_u64() as i64;
        self.with_conn(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, guild_id, channel_id, creator_user_id, title, description,
                        action_prompt, schedule_kind, interval_secs, next_run_at_secs,
                        discord_event_id, status, created_at
                 FROM scheduled_automations
                 WHERE discord_event_id = ?1 AND status = 'active'",
            )?;
            let existing = stmt.query_row(params![ev_id], row_to_schedule).ok();
            if let Some(ref rec) = existing {
                conn.execute(
                    "UPDATE scheduled_automations SET status = 'cancelled', updated_at = ?1 WHERE id = ?2",
                    params![now, &rec.id],
                )?;
            }
            Ok(existing)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_schedule_crud_and_discord_event_cancellation() {
        let db = DbStore::open_in_memory().unwrap();
        let rec = ScheduledAutomationRecord {
            id: "sched-1".to_string(),
            guild_id: Some(1568541471093563422),
            channel_id: 1568669451505770516,
            creator_user_id: 1126576932662825123,
            title: "Standup Reminder".to_string(),
            description: "Remind team".to_string(),
            action_prompt: "Ping <@1126576932662825123> for standup".to_string(),
            schedule_kind: "once".to_string(),
            interval_secs: None,
            next_run_at_secs: 1000,
            discord_event_id: Some(999999999),
            status: "active".to_string(),
            created_at: 900,
        };
        db.create_scheduled_automation(&rec).await.unwrap();

        let due = db.list_due_scheduled_automations(1050).await.unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, "sched-1");

        let cancelled = db
            .cancel_automation_by_discord_event(999999999)
            .await
            .unwrap()
            .expect("should find active schedule");
        assert_eq!(cancelled.id, "sched-1");

        let active = db
            .list_scheduled_automations(Some(1568669451505770516), false)
            .await
            .unwrap();
        assert!(active.is_empty());
    }
}
