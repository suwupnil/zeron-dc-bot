use serenity::all::{
    CommandInteraction, CommandOptionType, Context, CreateCommand, CreateCommandOption,
    CreateEmbed, CreateInteractionResponse, CreateInteractionResponseMessage,
};
use tracing::{info, warn};

use crate::discord::commands::terminal::notify_worker_preview_mode;
use crate::error::BotResult;
use crate::state::AppState;

pub fn register() -> CreateCommand {
    CreateCommand::new("browser")
        .description("Open the shared interactive Chromium browser inside Discord Activity")
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::String,
                "url",
                "Optional URL to open right away",
            )
            .required(false),
        )
}

pub async fn run(ctx: &Context, command: &CommandInteraction, state: &AppState) -> BotResult<()> {
    let target_url = command
        .data
        .options
        .iter()
        .find(|o| o.name == "url")
        .and_then(|o| o.value.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let ui_port = state.browser.ui_port();
    info!(
        "User {} requested /browser (ui_port={}, cdp_port={}, url={:?}) in channel {}",
        command.user.name,
        ui_port,
        state.browser.cdp_port(),
        target_url,
        command.channel_id
    );

    // Kick off browser startup + optional navigation in the background so we stay well within
    // Discord's 3-second interaction response window before LaunchActivity.
    let browser = state.browser.clone();
    let url_for_task = target_url.clone();
    tokio::spawn(async move {
        if let Err(e) = browser.ensure_started().await {
            warn!("Failed to pre-warm browser engine for /browser: {}", e);
            return;
        }
        if let Some(url) = url_for_task {
            let engine = browser.engine();
            if let Ok(tabs) = engine.list_tabs().await {
                if let Some(first) = tabs.first() {
                    if first.url == "about:blank" || first.url.is_empty() {
                        let _ = engine.navigate(&first.id, &url).await;
                        let _ = engine.select_tab(&first.id).await;
                    } else {
                        let _ = engine.new_tab(Some(&url)).await;
                    }
                } else {
                    let _ = engine.new_tab(Some(&url)).await;
                }
            }
        }
    });

    if let Err(e) = notify_worker_preview_mode(state, command.channel_id.get(), ui_port).await {
        warn!(
            "Aborting /browser launch due to worker coordination failure: {}",
            e
        );
        let embed = CreateEmbed::new()
            .title("❌ Browser Activity Failed")
            .description(format!(
                "Could not set activity launch mode to **preview** on port **{}**.\n\n\
                 **Error:** {}\n\n\
                 *Verify `MAGPIE_URL` and `UPDATE_SECRET` are configured and your Cloudflare Worker is deployed.*",
                ui_port, e
            ))
            .color(0xED4245);
        let resp = CreateInteractionResponseMessage::new()
            .embed(embed)
            .ephemeral(true);
        let _ = command
            .create_response(&ctx.http, CreateInteractionResponse::Message(resp))
            .await;
        return Ok(());
    }

    match command
        .create_response(&ctx.http, CreateInteractionResponse::LaunchActivity)
        .await
    {
        Ok(_) => {
            info!(
                "Launched Browser Activity on port {} for {}",
                ui_port, command.user.name
            );
        }
        Err(e) => {
            warn!("Discord LaunchActivity failed for /browser: {}", e);
            let embed = CreateEmbed::new()
                .title("⚠️ Unable to Launch Discord Activity")
                .description(format!(
                    "Discord rejected `LAUNCH_ACTIVITY` (`{}`).\n\n\
                     Make sure Embedded Activities are enabled for this application in the Discord Developer Portal.",
                    e
                ))
                .color(0xFEE75C);
            let resp = CreateInteractionResponseMessage::new()
                .embed(embed)
                .ephemeral(true);
            let _ = command
                .create_response(&ctx.http, CreateInteractionResponse::Message(resp))
                .await;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_browser_command_registration() {
        let json = serde_json::to_value(register()).unwrap();
        assert_eq!(json["name"], "browser");
    }
}
