//! Modular, easily removable test harness for `bot-tester` live Discord verification.
//!
//! Activated ONLY when `ENABLE_BOT_TESTER_HARNESS=true` (or `1`) is set in the environment,
//! and strictly restricted to `bot-tester`'s Discord user ID (`1576297012297474108`) inside
//! the configured test channel (`BOT_TESTER_CHANNEL_ID`, default `1568669451505770516` `#test`).
//!
//! To remove this harness completely:
//! 1. Delete `src/test_harness.rs`
//! 2. Remove `pub mod test_harness;` from `src/lib.rs`
//! 3. Remove the two `crate::test_harness::*` calls in `src/discord/handler.rs`.

use crate::state::AppState;
use serenity::all::{Context, Message};
use std::collections::HashMap;
use tracing::{info, warn};

pub const BOT_TESTER_USER_ID: u64 = 1576297012297474108;
pub const DEFAULT_TEST_CHANNEL_ID: u64 = 1568669451505770516;

/// Returns `true` if the modular `bot-tester` harness is enabled via environment variable.
pub fn is_enabled() -> bool {
    std::env::var("ENABLE_BOT_TESTER_HARNESS")
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false)
}

/// Returns the allowed test channel ID (`BOT_TESTER_CHANNEL_ID` or `#test`).
pub fn allowed_channel_id() -> u64 {
    std::env::var("BOT_TESTER_CHANNEL_ID")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_TEST_CHANNEL_ID)
}

/// Returns `true` if this bot-authored message should be allowed through `handler::message`
/// because it comes from `bot-tester` in the allowed test channel (or a thread under it).
pub async fn should_allow_bot_message(ctx: &Context, msg: &Message) -> bool {
    if !is_enabled() || msg.author.id.get() != BOT_TESTER_USER_ID {
        return false;
    }
    let allowed = allowed_channel_id();
    if msg.channel_id.get() == allowed {
        return true;
    }
    // Also allow threads whose parent channel is the allowed test channel.
    if let Ok(serenity::all::Channel::Guild(gc)) = ctx.http.get_channel(msg.channel_id).await {
        if gc.parent_id.map(|p| p.get()) == Some(allowed) {
            return true;
        }
    }
    false
}

/// Intercepts `!test-harness <cmd> [args]` messages from `bot-tester` to simulate
/// slash commands, button approvals, and modal submissions that Discord's API forbids
/// bots from triggering directly.
///
/// Returns `Ok(true)` if the message was handled as a test-harness command.
pub async fn try_handle_command(ctx: &Context, msg: &Message, state: &AppState) -> bool {
    if !is_enabled() || msg.author.id.get() != BOT_TESTER_USER_ID {
        return false;
    }
    let content = msg.content.trim();
    let Some(rest) = content.strip_prefix("!test-harness") else {
        return false;
    };
    let rest = rest.trim();
    if rest.is_empty() {
        let _ = msg
            .reply(
                &ctx.http,
                "Test harness active. Commands: `ping`, `spawn <dir>`, `close`, `status`, `model <id>`, `effort <lvl>`, `interrupt`, `approve <id>`, `deny <id>`, `modal <id> <json>`",
            )
            .await;
        return true;
    }

    let mut parts = rest.splitn(2, char::is_whitespace);
    let cmd = parts.next().unwrap_or("").trim();
    let arg = parts.next().unwrap_or("").trim();
    let channel_id = msg.channel_id.get();

    info!(
        "[test_harness] Executing '{}' (arg='{}') in channel {}",
        cmd, arg, channel_id
    );

    let reply = match cmd {
        "ping" => "pong (test_harness active)".to_string(),
        "status" => match state.get_session(channel_id).await {
            Some(s) if !s.is_closed => format!(
                "Active session `{}` | origin=`{:?}` | model=`{}` | effort=`{}` | dir=`{}`",
                s.chat_id,
                s.origin,
                s.model.as_deref().unwrap_or("default"),
                s.effort.as_deref().unwrap_or("default"),
                s.project_dir
            ),
            _ => "No active session in this channel.".to_string(),
        },
        "spawn" => {
            let dir = if arg.is_empty() { "." } else { arg };
            let title = format!("test-spawn-{}", channel_id);
            match state
                .spawn_project_session(channel_id, &title, msg.guild_id.map(|g| g.get()), dir)
                .await
            {
                Ok(session) => format!("Spawned session `{}` in `{}`", session.chat_id, dir),
                Err(e) => format!("Failed to spawn session: {}", e),
            }
        }
        "close" => match state.close_session(channel_id).await {
            Ok(_) => "Closed active session.".to_string(),
            Err(e) => format!("Failed to close session: {}", e),
        },
        "model" => {
            if arg.is_empty() {
                "Usage: `!test-harness model <model_id>`".to_string()
            } else {
                match state.get_session(channel_id).await {
                    Some(mut s) if !s.is_closed => {
                        s.model = Some(arg.to_string());
                        state.sessions.write().await.insert(channel_id, s);
                        match state.save_sessions().await {
                            Ok(()) => format!("Model updated to `{}`", arg),
                            Err(e) => format!("Failed to save model: {}", e),
                        }
                    }
                    _ => "No active session in this channel.".to_string(),
                }
            }
        }
        "effort" => {
            if arg.is_empty() {
                "Usage: `!test-harness effort <level>`".to_string()
            } else {
                match state.get_session(channel_id).await {
                    Some(mut s) if !s.is_closed => {
                        s.effort = Some(arg.to_string());
                        state.sessions.write().await.insert(channel_id, s);
                        match state.save_sessions().await {
                            Ok(()) => format!("Effort updated to `{}`", arg),
                            Err(e) => format!("Failed to save effort: {}", e),
                        }
                    }
                    _ => "No active session in this channel.".to_string(),
                }
            }
        }
        "interrupt" => match state.get_session(channel_id).await {
            Some(s) if !s.is_closed => match state.router.interrupt(&s).await {
                Ok(()) => "Interrupt signal sent.".to_string(),
                Err(e) => format!("Interrupt failed: {}", e),
            },
            _ => "No active session in this channel.".to_string(),
        },
        "research" => {
            if arg.is_empty() {
                "Usage: `!test-harness research <query>`".to_string()
            } else {
                match crate::discord::commands::research::execute_research(
                    state,
                    channel_id,
                    msg.guild_id.map(|g| g.get()),
                    &msg.author.name,
                    arg,
                    "quick",
                )
                .await
                {
                    Ok((filename, report)) => {
                        let preview_snippet: String = report.chars().take(400).collect();
                        let summary = format!(
                            "✅ Research complete (`{}`), attached `{}`:\n> {}",
                            arg,
                            filename,
                            preview_snippet.replace('\n', "\n> ")
                        );
                        let att =
                            serenity::all::CreateAttachment::bytes(report.as_bytes(), filename);
                        let _ = msg
                            .channel_id
                            .send_message(
                                &ctx.http,
                                serenity::all::CreateMessage::new()
                                    .content(summary)
                                    .add_file(att),
                            )
                            .await;
                        return true;
                    }
                    Err(e) => format!("Research failed: {}", e),
                }
            }
        }
        "approve" | "deny" => {
            if arg.is_empty() {
                format!("Usage: `!test-harness {} <approval_id>`", cmd)
            } else {
                let approved = cmd == "approve";
                let reason = (!approved).then(|| "Denied via bot-tester harness".to_string());
                match state
                    .bridge
                    .resolve_approval(arg, BOT_TESTER_USER_ID, true, approved, reason)
                    .await
                {
                    Ok(_) => format!("Resolved approval `{}` as `{}`", arg, cmd),
                    Err(e) => format!("Failed to resolve approval `{}`: {}", arg, e),
                }
            }
        }
        "modal" => {
            let mut mparts = arg.splitn(2, char::is_whitespace);
            let modal_id = mparts.next().unwrap_or("").trim();
            let json_str = mparts.next().unwrap_or("{}").trim();
            if modal_id.is_empty() {
                "Usage: `!test-harness modal <modal_id> <json_values>`".to_string()
            } else {
                match serde_json::from_str::<HashMap<String, String>>(json_str) {
                    Ok(values) => {
                        match state
                            .bridge
                            .resolve_modal(modal_id, BOT_TESTER_USER_ID, true, values)
                            .await
                        {
                            Ok(_) => format!("Resolved modal `{}`", modal_id),
                            Err(e) => format!("Failed to resolve modal `{}`: {}", modal_id, e),
                        }
                    }
                    Err(e) => format!("Invalid JSON for modal values: {}", e),
                }
            }
        }
        other => {
            warn!("[test_harness] Unknown command '{}'", other);
            format!("Unknown test-harness command `{}`", other)
        }
    };

    let _ = msg.reply(&ctx.http, reply).await;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_harness_disabled_by_default() {
        std::env::remove_var("ENABLE_BOT_TESTER_HARNESS");
        assert!(!is_enabled());
        assert_eq!(allowed_channel_id(), DEFAULT_TEST_CHANNEL_ID);
    }
}
