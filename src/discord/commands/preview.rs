use crate::error::BotResult;
use crate::state::AppState;
use serenity::all::{
    CommandDataOptionValue, CommandInteraction, CommandOptionType, Context, CreateCommand,
    CreateCommandOption, CreateEmbed, CreateInteractionResponse, CreateInteractionResponseFollowup,
    CreateInteractionResponseMessage,
};
use tracing::{info, warn};

pub fn register() -> CreateCommand {
    CreateCommand::new("preview")
        .description("Open any localhost web server port on the VM as a Discord Activity")
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::Integer,
                "port",
                "Localhost port running your web app (1024-65535)",
            )
            .required(true)
            .min_int_value(1024)
            .max_int_value(65535),
        )
}

pub async fn run(ctx: &Context, command: &CommandInteraction, state: &AppState) -> BotResult<()> {
    let port_val = command
        .data
        .options
        .iter()
        .find(|o| o.name == "port")
        .and_then(|o| match o.value {
            CommandDataOptionValue::Integer(v) => Some(v),
            _ => None,
        })
        .unwrap_or(3000);

    if !(1024..=65535).contains(&port_val) {
        let resp = CreateInteractionResponseMessage::new()
            .content("❌ Port must be between `1024` and `65535`.")
            .ephemeral(true);
        let _ = command
            .create_response(&ctx.http, CreateInteractionResponse::Message(resp))
            .await;
        return Ok(());
    }

    let port = port_val as u16;
    info!(
        "User {} requested /preview localhost:{} activity in channel {}",
        command.user.name, port, command.channel_id
    );

    if let Err(e) = crate::discord::commands::terminal::notify_worker_preview_mode(
        state,
        command.channel_id.get(),
        port,
    )
    .await
    {
        warn!(
            "Aborting /preview launch due to worker coordination failure: {}",
            e
        );

        let embed = CreateEmbed::new()
            .title(format!("❌ Localhost:{} Preview Failed", port))
            .description(format!(
                "Could not set activity launch mode to **preview** on port **{}**.\n\n\
                **Error:** {}\n\n\
                *Verify `MAGPIE_URL` and `UPDATE_SECRET` are configured and your Cloudflare Worker is deployed.*",
                port, e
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
                "Successfully launched Discord Activity for /preview localhost:{}",
                port
            );
            Ok(())
        }
        Err(e) => {
            warn!(
                "Native LaunchActivity response rejected for /preview (Activity not enabled in Developer Portal?): {}",
                e
            );

            let embed = CreateEmbed::new()
                .title(format!("🌐 Localhost:{} Preview Configured", port))
                .description(format!(
                    "Preview proxy ready for `http://127.0.0.1:{}` (accessible inside Discord Activities).\n\
                    Discord rejected native `LaunchActivity` — enable Activities in the Discord Developer Portal or use your worker proxy URL.",
                    port
                ))
                .color(0x5865F2);

            let resp = CreateInteractionResponseMessage::new()
                .embed(embed.clone())
                .ephemeral(true);

            if command
                .create_response(&ctx.http, CreateInteractionResponse::Message(resp))
                .await
                .is_err()
            {
                let followup = CreateInteractionResponseFollowup::new()
                    .embed(embed)
                    .ephemeral(true);
                let _ = command.create_followup(&ctx.http, followup).await;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_preview_command_registration() {
        let cmd = register();
        let val = serde_json::to_value(&cmd).unwrap();
        assert_eq!(val["name"], "preview");
        assert_eq!(val["options"][0]["name"], "port");
        assert_eq!(val["options"][0]["required"], true);
    }
}
