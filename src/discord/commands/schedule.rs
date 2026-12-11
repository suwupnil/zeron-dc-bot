use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serenity::all::{
    ChannelId, CommandDataOptionValue, CommandInteraction, CommandOptionType, Context,
    CreateCommand, CreateCommandOption, CreateEmbed, CreateInteractionResponse,
    CreateInteractionResponseMessage, CreateMessage, CreateScheduledEvent, GuildId, Http,
    ScheduledEventType, Timestamp,
};
use tracing::{info, warn};
use uuid::Uuid;

use crate::agent::AgentEvent;
use crate::db::ScheduledAutomationRecord;
use crate::discord::formatter::MessageChunker;
use crate::error::BotResult;
use crate::state::AppState;

pub fn register() -> CreateCommand {
    CreateCommand::new("schedule")
        .description("Schedule an automation or reminder synced with a Discord Scheduled Event")
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::String,
                "time",
                "When to run (e.g. 'in 10m', 'in 2h', '2026-12-03T20:00:00Z', 'every 30m')",
            )
            .required(true),
        )
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::String,
                "action",
                "What Sidnorez should do when the schedule fires (can include @mentions)",
            )
            .required(true),
        )
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::String,
                "frequency",
                "Repeat frequency (default: once)",
            )
            .required(false)
            .add_string_choice("Once", "once")
            .add_string_choice("Hourly", "hourly")
            .add_string_choice("Daily", "daily")
            .add_string_choice("Weekly", "weekly"),
        )
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::String,
                "title",
                "Optional short title for the Discord Scheduled Event",
            )
            .required(false),
        )
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Parses relative duration strings like "5m", "10 mins", "2h", "30s", "1d", "1h30m".
pub fn parse_duration_secs(raw: &str) -> Option<u64> {
    let lower = raw
        .trim()
        .to_ascii_lowercase()
        .replace("in ", "")
        .replace("every ", "")
        .replace("seconds", "s")
        .replace("second", "s")
        .replace("secs", "s")
        .replace("sec", "s")
        .replace("minutes", "m")
        .replace("minute", "m")
        .replace("mins", "m")
        .replace("min", "m")
        .replace("hours", "h")
        .replace("hour", "h")
        .replace("hrs", "h")
        .replace("hr", "h")
        .replace("days", "d")
        .replace("day", "d")
        .replace("weeks", "w")
        .replace("week", "w");

    let compact: String = lower.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return None;
    }

    let mut total: u64 = 0;
    let mut num_buf = String::new();
    let mut matched_any = false;

    for ch in compact.chars() {
        if ch.is_ascii_digit() {
            num_buf.push(ch);
        } else {
            let val: u64 = num_buf.parse().ok()?;
            num_buf.clear();
            let mult = match ch {
                's' => 1,
                'm' => 60,
                'h' => 3600,
                'd' => 86_400,
                'w' => 604_800,
                _ => return None,
            };
            total = total.saturating_add(val.saturating_mul(mult));
            matched_any = true;
        }
    }

    if !num_buf.is_empty() || !matched_any || total == 0 {
        return None;
    }
    Some(total)
}

/// Returns `(next_run_at_secs, schedule_kind, interval_secs)`.
pub fn parse_schedule_spec(
    time_raw: &str,
    freq_raw: Option<&str>,
    now_secs: u64,
) -> Result<(u64, String, Option<u64>), String> {
    let time_trim = time_raw.trim();
    let time_lower = time_trim.to_ascii_lowercase();

    let mut interval_secs: Option<u64> = None;
    if let Some(f) = freq_raw.map(str::trim).filter(|s| !s.is_empty()) {
        match f.to_ascii_lowercase().as_str() {
            "once" | "none" | "one-time" => interval_secs = None,
            "hourly" => interval_secs = Some(3600),
            "daily" => interval_secs = Some(86_400),
            "weekly" => interval_secs = Some(604_800),
            other => {
                interval_secs = parse_duration_secs(other);
                if interval_secs.is_none() {
                    return Err(format!(
                        "Unrecognized frequency '{}'. Use once, hourly, daily, weekly, or e.g. 'every 15m'.",
                        f
                    ));
                }
            }
        }
    }

    let next_run = if let Ok(ts) = Timestamp::parse(time_trim) {
        ts.unix_timestamp().max(0) as u64
    } else if time_lower == "now" {
        now_secs.saturating_add(15)
    } else if time_lower == "tomorrow" {
        now_secs.saturating_add(86_400)
    } else if time_lower == "hourly" {
        interval_secs = interval_secs.or(Some(3600));
        now_secs.saturating_add(3600)
    } else if time_lower == "daily" {
        interval_secs = interval_secs.or(Some(86_400));
        now_secs.saturating_add(86_400)
    } else if time_lower == "weekly" {
        interval_secs = interval_secs.or(Some(604_800));
        now_secs.saturating_add(604_800)
    } else if time_lower.starts_with("every ") {
        let dur = parse_duration_secs(&time_lower).ok_or_else(|| {
            format!(
                "Could not parse interval '{}'. Try e.g. 'every 10m', 'every 2h', or ISO-8601 timestamp.",
                time_trim
            )
        })?;
        interval_secs = interval_secs.or(Some(dur));
        now_secs.saturating_add(dur)
    } else if let Some(dur) = parse_duration_secs(&time_lower) {
        now_secs.saturating_add(dur)
    } else if let Ok(unix_val) = time_trim.parse::<u64>() {
        unix_val
    } else if let Some((ts, inferred_interval)) = parse_wall_clock_time(time_trim, now_secs) {
        if interval_secs.is_none() {
            interval_secs = inferred_interval;
        }
        ts
    } else {
        return Err(format!(
            "Could not understand time '{}'. Examples: 'in 10m', 'every 1h', '8am IST', 'tomorrow', or '2026-12-03T20:00:00Z'.",
            time_trim
        ));
    };

    let clamped_run = next_run.max(now_secs.saturating_add(10));
    let kind = if interval_secs.is_some() {
        "recurring".to_string()
    } else {
        "once".to_string()
    };
    Ok((clamped_run, kind, interval_secs))
}

/// Parses natural wall-clock times like `"8am IST"`, `"8:00 AM IST"`, `"everyday at 8am IST"`,
/// `"20:30 UTC"`, returning `(next_unix_secs, optional_inferred_interval_secs)`.
fn parse_wall_clock_time(raw: &str, now_secs: u64) -> Option<(u64, Option<u64>)> {
    let lower = raw.trim().to_ascii_lowercase();
    let inferred_interval = if lower.contains("everyday")
        || lower.contains("every day")
        || lower.contains("daily")
    {
        Some(86_400)
    } else if lower.contains("weekly") {
        Some(604_800)
    } else {
        None
    };

    // Timezone offset in seconds (default UTC = 0; IST = +05:30 = 19800s).
    let tz_offset_secs: i64 = if lower.contains("ist") {
        19_800
    } else if lower.contains("pst") {
        -28_800
    } else if lower.contains("est") {
        -18_000
    } else {
        0
    };

    // Extract the first token/pair containing digits (e.g. "8am", "8:00", "20:30")
    let cleaned = lower
        .replace("everyday", " ")
        .replace("every day", " ")
        .replace("daily", " ")
        .replace("weekly", " ")
        .replace("ist", " ")
        .replace("utc", " ")
        .replace("gmt", " ")
        .replace("pst", " ")
        .replace("est", " ")
        .replace("at", " ");
    let compact: String = cleaned.split_whitespace().collect();
    if compact.is_empty() {
        return None;
    }

    let is_pm = compact.ends_with("pm");
    let is_am = compact.ends_with("am");
    let num_part = compact
        .trim_end_matches("am")
        .trim_end_matches("pm");
    let (mut hour, minute): (u32, u32) = if let Some((h_s, m_s)) = num_part.split_once(':') {
        (h_s.parse().ok()?, m_s.parse().ok()?)
    } else {
        (num_part.parse().ok()?, 0)
    };
    if minute >= 60 {
        return None;
    }
    if is_pm && hour < 12 {
        hour += 12;
    } else if is_am && hour == 12 {
        hour = 0;
    }
    if hour >= 24 {
        return None;
    }

    let local_now = (now_secs as i64) + tz_offset_secs;
    let secs_in_day: i64 = 86_400;
    let local_day_start = local_now.div_euclid(secs_in_day) * secs_in_day;
    let mut target_local = local_day_start + (hour as i64) * 3600 + (minute as i64) * 60;
    if target_local <= local_now {
        target_local += secs_in_day;
    }
    let target_utc = (target_local - tz_offset_secs).max(0) as u64;
    Some((target_utc, inferred_interval))
}

pub fn auto_title_from_action(action: &str) -> String {
    let clean = action.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut title: String = clean.chars().take(60).collect();
    if title.is_empty() {
        title = "Scheduled Automation".to_string();
    } else if clean.chars().count() > 60 {
        title.push_str("...");
    }
    title
}

#[derive(Debug, Clone)]
pub struct CreateLinkedAutomationRequest {
    pub guild_id: Option<u64>,
    pub channel_id: u64,
    pub creator_user_id: u64,
    pub title: String,
    pub description: String,
    pub action_prompt: String,
    pub schedule_kind: String,
    pub interval_secs: Option<u64>,
    pub next_run_at_secs: u64,
}

/// Creates both the SQLite scheduled automation and a linked Discord External Scheduled Event
/// whose location points directly to `https://discord.com/channels/<guild_id>/<channel_id>`.
pub async fn create_linked_automation(
    http: &Http,
    db: &crate::db::DbStore,
    req: CreateLinkedAutomationRequest,
) -> Result<(ScheduledAutomationRecord, Option<String>), String> {
    let now = now_unix_secs();
    let id = Uuid::new_v4().to_string();
    let mut rec = ScheduledAutomationRecord {
        id: id.clone(),
        guild_id: req.guild_id,
        channel_id: req.channel_id,
        creator_user_id: req.creator_user_id,
        title: req.title.clone(),
        description: req.description.clone(),
        action_prompt: req.action_prompt,
        schedule_kind: req.schedule_kind,
        interval_secs: req.interval_secs,
        next_run_at_secs: req.next_run_at_secs,
        discord_event_id: None,
        status: "active".to_string(),
        created_at: now,
    };

    let mut event_warning = None;
    if let Some(gid) = req.guild_id {
        let start_unix = req.next_run_at_secs.max(now.saturating_add(15)) as i64;
        let end_unix = start_unix + 3600;
        if let (Ok(start_ts), Ok(end_ts)) = (
            Timestamp::from_unix_timestamp(start_unix),
            Timestamp::from_unix_timestamp(end_unix),
        ) {
            let channel_url = format!("https://discord.com/channels/{}/{}", gid, req.channel_id);
            let event_name: String = req.title.chars().take(100).collect();
            let full_desc: String = format!(
                "{}\n\nTrigger channel: <#{}>\nAutomation ID: {}",
                req.description, req.channel_id, id
            )
            .chars()
            .take(1000)
            .collect();

            let builder =
                CreateScheduledEvent::new(ScheduledEventType::External, event_name, start_ts)
                    .end_time(end_ts)
                    .location(channel_url)
                    .description(full_desc);

            match GuildId::new(gid)
                .create_scheduled_event(http, builder)
                .await
            {
                Ok(ev) => {
                    rec.discord_event_id = Some(ev.id.get());
                }
                Err(e) => {
                    warn!(
                        "Failed to create linked Discord Scheduled Event for automation {}: {}",
                        id, e
                    );
                    event_warning = Some(format!(
                        "Automation saved, though Discord Scheduled Event creation failed ({})",
                        e
                    ));
                }
            }
        }
    }

    db.create_scheduled_automation(&rec)
        .await
        .map_err(|e| format!("Failed to persist automation: {}", e))?;

    Ok((rec, event_warning))
}

pub async fn run(ctx: &Context, command: &CommandInteraction, state: &AppState) -> BotResult<()> {
    let channel_id = command.channel_id.get();
    let guild_id = command.guild_id.map(|g| g.get());
    let creator_id = command.user.id.get();

    let get_opt = |name: &str| -> Option<String> {
        command
            .data
            .options
            .iter()
            .find(|o| o.name == name)
            .and_then(|o| match &o.value {
                CommandDataOptionValue::String(s) => Some(s.clone()),
                _ => None,
            })
    };

    let time_raw = get_opt("time").unwrap_or_else(|| "in 5m".to_string());
    let action_prompt = get_opt("action").unwrap_or_default();
    let freq_opt = get_opt("frequency");
    let custom_title = get_opt("title");

    if action_prompt.trim().is_empty() {
        let resp = CreateInteractionResponseMessage::new()
            .content("❌ Please provide `action` instructions for what to run.")
            .ephemeral(true);
        let _ = command
            .create_response(&ctx.http, CreateInteractionResponse::Message(resp))
            .await;
        return Ok(());
    }

    let now = now_unix_secs();
    let (next_run_secs, kind, interval_secs) =
        match parse_schedule_spec(&time_raw, freq_opt.as_deref(), now) {
            Ok(parsed) => parsed,
            Err(err_msg) => {
                let resp = CreateInteractionResponseMessage::new()
                    .content(format!("❌ {}", err_msg))
                    .ephemeral(true);
                let _ = command
                    .create_response(&ctx.http, CreateInteractionResponse::Message(resp))
                    .await;
                return Ok(());
            }
        };

    let title = custom_title
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| auto_title_from_action(&action_prompt));
    let description = format!(
        "Scheduled by <@{}>\nInstructions: {}",
        creator_id,
        action_prompt.trim()
    );

    let _ = command.defer(&ctx.http).await;

    match create_linked_automation(
        &ctx.http,
        &state.db,
        CreateLinkedAutomationRequest {
            guild_id,
            channel_id,
            creator_user_id: creator_id,
            title,
            description,
            action_prompt,
            schedule_kind: kind,
            interval_secs,
            next_run_at_secs: next_run_secs,
        },
    )
    .await
    {
        Ok((rec, warn_opt)) => {
            let freq_desc = match rec.interval_secs {
                Some(s) => format!("Recurring every `{}s`", s),
                None => "One-time".to_string(),
            };
            let event_line = rec
                .discord_event_id
                .map(|eid| {
                    format!(
                        "• **Discord Event ID:** `{}` (cancel via Discord Events UI anytime)",
                        eid
                    )
                })
                .unwrap_or_else(|| {
                    warn_opt.unwrap_or_else(|| "• **Discord Event:** None (DM channel)".to_string())
                });
            let embed = CreateEmbed::new()
                .title(format!("⏰ Scheduled: {}", rec.title))
                .description(format!(
                    "• **Next Run:** <t:{}:R> (<t:{}:F>)\n• **Schedule:** {}\n• **Channel:** <#{}>\n{}\n• **Automation ID:** `{}`\n• **Action:** {}",
                    rec.next_run_at_secs,
                    rec.next_run_at_secs,
                    freq_desc,
                    rec.channel_id,
                    event_line,
                    rec.id,
                    rec.action_prompt,
                ))
                .color(0x57F287);
            let _ = command
                .edit_response(
                    &ctx.http,
                    serenity::all::EditInteractionResponse::new().embed(embed),
                )
                .await;
        }
        Err(e) => {
            let _ = command
                .edit_response(
                    &ctx.http,
                    serenity::all::EditInteractionResponse::new()
                        .content(format!("❌ Failed to create schedule: {}", e)),
                )
                .await;
        }
    }

    Ok(())
}

/// Spawns the background scheduler task that executes due `scheduled_automations`
/// and keeps linked Discord Scheduled Events synchronized.
pub fn spawn_automation_runner(state: AppState, http: Arc<Http>) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(10));
        loop {
            ticker.tick().await;
            let now = now_unix_secs();
            let due = match state.db.list_due_scheduled_automations(now).await {
                Ok(list) => list,
                Err(e) => {
                    warn!("Scheduler DB poll error: {}", e);
                    continue;
                }
            };

            for rec in due {
                // Advance or mark complete before spawning turn so parallel ticks never double-fire
                if rec.schedule_kind == "recurring" {
                    if let Some(interval) = rec.interval_secs.filter(|&v| v > 0) {
                        let next_ts = now.saturating_add(interval);
                        let _ = state
                            .db
                            .mark_automation_ran(&rec.id, Some(next_ts), "active")
                            .await;
                    } else {
                        let _ = state
                            .db
                            .mark_automation_ran(&rec.id, None, "completed")
                            .await;
                    }
                } else {
                    let _ = state
                        .db
                        .mark_automation_ran(&rec.id, None, "completed")
                        .await;
                    if let (Some(gid), Some(ev_id)) = (rec.guild_id, rec.discord_event_id) {
                        let _ = GuildId::new(gid).delete_scheduled_event(&http, ev_id).await;
                    }
                }

                let state_run = state.clone();
                let http_run = Arc::clone(&http);
                tokio::spawn(async move {
                    if let Err(e) = execute_automation_turn(&state_run, &http_run, &rec).await {
                        warn!("Scheduled automation '{}' execution error: {}", rec.id, e);
                    }
                });
            }
        }
    });
}

async fn execute_automation_turn(
    state: &AppState,
    http: &Arc<Http>,
    rec: &ScheduledAutomationRecord,
) -> BotResult<()> {
    let channel = ChannelId::new(rec.channel_id);
    let session = match state.get_session(rec.channel_id).await {
        Some(s) if !s.is_closed => s,
        _ => {
            state
                .spawn_tag_session(
                    rec.channel_id,
                    &format!("schedule-{}", rec.channel_id),
                    rec.guild_id,
                )
                .await?
        }
    };

    let prompt = format!(
        "[Scheduled Automation Fired: '{}' (ID: {})]\n\
         Scheduled by <@{}>. Execute the scheduled task/reminder below right now in Discord.\n\
         If you need to notify or @tag someone, use `<@USER_ID>` (or call `discord_find_user` if you only have their name).\n\n\
         Instructions:\n{}",
        rec.title, rec.id, rec.creator_user_id, rec.action_prompt
    );

    let (tx, mut rx) = tokio::sync::mpsc::channel::<AgentEvent>(32);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });

    let _typing = channel.start_typing(http);
    let out = state.router.send_turn(&session, &prompt, tx).await?;
    let reply = out.reply.trim();
    if !reply.is_empty() {
        for chunk in MessageChunker::split_message(reply, 1950) {
            let _ = channel
                .send_message(http, CreateMessage::new().content(chunk))
                .await;
        }
    } else {
        let _ = channel
            .send_message(
                http,
                CreateMessage::new().content(format!(
                    "⏰ **Scheduled Reminder ({}):** {}",
                    rec.title, rec.action_prompt
                )),
            )
            .await;
    }

    info!(
        "Executed scheduled automation '{}' in channel {}",
        rec.id, rec.channel_id
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_duration_and_schedule_spec() {
        assert_eq!(parse_duration_secs("in 10m"), Some(600));
        assert_eq!(parse_duration_secs("every 2 hours"), Some(7200));
        assert_eq!(parse_duration_secs("1h30m"), Some(5400));

        let now = 1_700_000_000;
        let (next, kind, interval) = parse_schedule_spec("in 5m", None, now).unwrap();
        assert_eq!(next, now + 300);
        assert_eq!(kind, "once");
        assert_eq!(interval, None);

        let (next2, kind2, interval2) = parse_schedule_spec("every 15m", None, now).unwrap();
        assert_eq!(next2, now + 900);
        assert_eq!(kind2, "recurring");
        assert_eq!(interval2, Some(900));

        let (next3, kind3, interval3) =
            parse_schedule_spec("tomorrow", Some("daily"), now).unwrap();
        assert_eq!(next3, now + 86_400);
        assert_eq!(kind3, "recurring");
        assert_eq!(interval3, Some(86_400));

        // 8am IST = 02:30 UTC
        let (next4, kind4, interval4) =
            parse_schedule_spec("8am IST", Some("daily"), now).unwrap();
        assert_eq!(kind4, "recurring");
        assert_eq!(interval4, Some(86_400));
        assert!(next4 > now && next4 <= now + 86_400);
        assert_eq!((next4 % 86_400), 2 * 3600 + 30 * 60);

        let (next5, kind5, interval5) =
            parse_schedule_spec("everyday at 8:00 AM IST", None, now).unwrap();
        assert_eq!(kind5, "recurring");
        assert_eq!(interval5, Some(86_400));
        assert_eq!(next5, next4);
    }
}
