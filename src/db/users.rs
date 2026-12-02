use crate::db::DbStore;
use crate::error::BotResult;
use rusqlite::params;
use std::time::{SystemTime, UNIX_EPOCH};

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Debug, Clone)]
pub struct DiscordUserRecord {
    pub user_id: u64,
    pub username: String,
    pub global_name: Option<String>,
    pub is_bot: bool,
}

#[derive(Debug, Clone)]
pub struct GuildMemberView {
    pub guild_id: u64,
    pub user_id: u64,
    pub username: String,
    pub global_name: Option<String>,
    pub nickname: Option<String>,
    pub roles: String,
    pub is_owner: bool,
    pub is_bot: bool,
}

impl GuildMemberView {
    /// Returns the most human-friendly display name (nickname > global_name > username).
    pub fn display_name(&self) -> &str {
        self.nickname
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| self.global_name.as_deref().filter(|s| !s.trim().is_empty()))
            .unwrap_or(&self.username)
    }

    pub fn format_identity(&self) -> String {
        let mut tags = Vec::new();
        if self.is_owner {
            tags.push("Server Owner".to_string());
        }
        if self.is_bot {
            tags.push("Bot".to_string());
        }
        if !self.roles.trim().is_empty() {
            tags.push(format!("Roles: {}", self.roles));
        }

        let nick_part = match (&self.nickname, &self.global_name) {
            (Some(nick), Some(global)) if nick != global => {
                format!(" [nick: {}, global: {}]", nick, global)
            }
            (Some(nick), _) => format!(" [nick: {}]", nick),
            (None, Some(global)) => format!(" [name: {}]", global),
            (None, None) => String::new(),
        };

        if tags.is_empty() {
            format!(
                "{}{} (@{}, id: {})",
                self.display_name(),
                nick_part,
                self.username,
                self.user_id
            )
        } else {
            format!(
                "{}{} (@{}, id: {}) — {}",
                self.display_name(),
                nick_part,
                self.username,
                self.user_id,
                tags.join(", ")
            )
        }
    }
}

#[derive(Debug, Clone)]
pub struct GuildInfoRecord {
    pub guild_id: u64,
    pub name: String,
    pub owner_id: u64,
    pub description: Option<String>,
}

impl DbStore {
    pub async fn upsert_discord_user(
        &self,
        user_id: u64,
        username: &str,
        global_name: Option<&str>,
        is_bot: bool,
    ) -> BotResult<()> {
        let now = now_unix() as i64;
        let username = username.to_string();
        let global_name = global_name.map(ToOwned::to_owned);
        self.with_conn(move |conn| {
            conn.execute(
                "INSERT INTO discord_users (user_id, username, global_name, is_bot, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(user_id) DO UPDATE SET
                   username = excluded.username,
                   global_name = COALESCE(excluded.global_name, discord_users.global_name),
                   is_bot = excluded.is_bot,
                   updated_at = excluded.updated_at",
                params![user_id as i64, username, global_name, is_bot as i64, now],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn upsert_guild_member(
        &self,
        guild_id: u64,
        user_id: u64,
        nickname: Option<&str>,
        roles: &str,
        is_owner: bool,
    ) -> BotResult<()> {
        let now = now_unix() as i64;
        let nickname = nickname.map(ToOwned::to_owned);
        let roles = roles.to_string();
        self.with_conn(move |conn| {
            conn.execute(
                "INSERT INTO guild_members (guild_id, user_id, nickname, roles, is_owner, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(guild_id, user_id) DO UPDATE SET
                   nickname = excluded.nickname,
                   roles = excluded.roles,
                   is_owner = excluded.is_owner,
                   updated_at = excluded.updated_at",
                params![
                    guild_id as i64,
                    user_id as i64,
                    nickname,
                    roles,
                    is_owner as i64,
                    now
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn upsert_guild_info(
        &self,
        guild_id: u64,
        name: &str,
        owner_id: u64,
        description: Option<&str>,
    ) -> BotResult<()> {
        let now = now_unix() as i64;
        let name = name.to_string();
        let description = description.map(ToOwned::to_owned);
        self.with_conn(move |conn| {
            conn.execute(
                "INSERT INTO guild_info (guild_id, name, owner_id, description, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(guild_id) DO UPDATE SET
                   name = excluded.name,
                   owner_id = excluded.owner_id,
                   description = COALESCE(excluded.description, guild_info.description),
                   updated_at = excluded.updated_at",
                params![guild_id as i64, name, owner_id as i64, description, now],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn get_guild_info(&self, guild_id: u64) -> BotResult<Option<GuildInfoRecord>> {
        self.with_conn(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT guild_id, name, owner_id, description FROM guild_info WHERE guild_id = ?1",
            )?;
            let mut rows = stmt.query(params![guild_id as i64])?;
            if let Some(row) = rows.next()? {
                Ok(Some(GuildInfoRecord {
                    guild_id: row.get::<_, i64>(0)? as u64,
                    name: row.get(1)?,
                    owner_id: row.get::<_, i64>(2)? as u64,
                    description: row.get(3)?,
                }))
            } else {
                Ok(None)
            }
        })
        .await
    }

    pub async fn list_guild_members(&self, guild_id: u64) -> BotResult<Vec<GuildMemberView>> {
        self.with_conn(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT m.guild_id, m.user_id, u.username, u.global_name, m.nickname, m.roles, m.is_owner, u.is_bot
                 FROM guild_members m
                 INNER JOIN discord_users u ON m.user_id = u.user_id
                 WHERE m.guild_id = ?1
                 ORDER BY m.is_owner DESC, m.updated_at DESC
                 LIMIT 100",
            )?;
            let rows = stmt.query_map(params![guild_id as i64], |row| {
                Ok(GuildMemberView {
                    guild_id: row.get::<_, i64>(0)? as u64,
                    user_id: row.get::<_, i64>(1)? as u64,
                    username: row.get(2)?,
                    global_name: row.get(3)?,
                    nickname: row.get(4)?,
                    roles: row.get(5)?,
                    is_owner: row.get::<_, i64>(6)? != 0,
                    is_bot: row.get::<_, i64>(7)? != 0,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
    }
}
