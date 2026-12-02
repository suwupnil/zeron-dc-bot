use crate::error::BotResult;
use crate::state::AppState;
use serenity::all::{
    CommandInteraction, Context, CreateCommand, CreateEmbed, CreateInteractionResponse,
    CreateInteractionResponseFollowup, CreateInteractionResponseMessage,
};
use tracing::{info, warn};

pub fn register() -> CreateCommand {
    CreateCommand::new("open").description("Open the Sidnorez Control Dashboard in Discord")
}

pub async fn run(ctx: &Context, command: &CommandInteraction, state: &AppState) -> BotResult<()> {
    info!(
        "User {} requested /open dashboard activity in channel {}",
        command.user.name, command.channel_id
    );

    if let Err(e) = crate::discord::commands::terminal::notify_worker_launch_mode(
        state,
        command.channel_id.get(),
        "dashboard",
    )
    .await
    {
        warn!(
            "Aborting /open launch due to worker coordination failure: {}",
            e
        );

        let embed = CreateEmbed::new()
            .title("❌ Dashboard Launch Failed")
            .description(format!(
                "Could not set activity launch mode to **dashboard**.\n\n\
                **Error:** {}\n\n\
                *Please verify that `MAGPIE_URL` and `UPDATE_SECRET` are properly configured in `.env` and match your Cloudflare Worker configuration.*",
                e
            ))
            .color(0xED4245);

        let resp = CreateInteractionResponseMessage::new()
            .embed(embed)
            .ephemeral(true);

        if let Err(msg_err) = command
            .create_response(&ctx.http, CreateInteractionResponse::Message(resp))
            .await
        {
            warn!("Failed to send error response for /open: {}", msg_err);
        }

        return Ok(());
    }

    match command
        .create_response(&ctx.http, CreateInteractionResponse::LaunchActivity)
        .await
    {
        Ok(_) => {
            info!("Successfully launched Discord Activity for /open");
            Ok(())
        }
        Err(e) => {
            warn!(
                "Native LaunchActivity response rejected for /open (embedded activity not configured in Developer Portal yet): {}",
                e
            );

            let app_id = state
                .config
                .application_id
                .map(|id| id.to_string())
                .unwrap_or_else(|| command.application_id.to_string());

            let embed = CreateEmbed::new()
                .title("🧭 Sidnorez Control Dashboard — Activity Setup")
                .description(format!(
                    "To launch the Sidnorez Control Dashboard as an embedded Discord Activity:\n\n\
                    1. Open the [Discord Developer Portal](https://discord.com/developers/applications/{}/activities).\n\
                    2. Enable **Activities** and add a URL mapping:\n\
                       - **Prefix:** `/`\n\
                       - **Target:** your Cloudflare Worker URL *(without `https://`)*\n\
                    3. Run `/open` again once configured.",
                    app_id
                ))
                .color(0x5865F2);

            let resp = CreateInteractionResponseMessage::new()
                .embed(embed.clone())
                .ephemeral(true);

            if let Err(msg_err) = command
                .create_response(&ctx.http, CreateInteractionResponse::Message(resp))
                .await
            {
                warn!(
                    "Failed to send initial fallback response for /open: {}. Attempting followup...",
                    msg_err
                );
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
    use crate::discord::commands::terminal::{notify_worker_launch_mode_client, LaunchModeError};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn test_open_command_registration() {
        let cmd = register();
        let val = serde_json::to_value(&cmd).unwrap();
        assert_eq!(val["name"], "open");
        assert_eq!(
            val["description"],
            "Open the Sidnorez Control Dashboard in Discord"
        );
    }

    #[tokio::test]
    async fn test_open_notify_worker_missing_magpie_url() {
        let client = reqwest::Client::new();
        let res =
            notify_worker_launch_mode_client(&client, None, Some("secret"), 12345, "dashboard")
                .await;
        assert!(matches!(res, Err(LaunchModeError::MissingMagpieUrl)));
    }

    #[tokio::test]
    async fn test_open_notify_worker_dashboard_mode_payload() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(req.contains("POST /__set_launch_mode"));
            assert!(req.contains("\"mode\":\"dashboard\""));
            assert!(req.contains("\"channel_id\":\"555666\""));
            let resp = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
            socket.write_all(resp.as_bytes()).await.unwrap();
        });

        let client = reqwest::Client::new();
        let url = format!("http://{}", addr);
        let res = notify_worker_launch_mode_client(
            &client,
            Some(&url),
            Some("secret"),
            555666,
            "dashboard",
        )
        .await;
        assert!(res.is_ok());
    }
}
