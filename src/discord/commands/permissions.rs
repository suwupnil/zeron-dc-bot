use crate::db::PermissionMode;
use crate::error::BotResult;
use crate::state::AppState;
use serenity::all::{
    CommandDataOptionValue, CommandInteraction, CommandOptionType, Context, CreateCommand,
    CreateCommandOption, CreateEmbed, CreateInteractionResponse, CreateInteractionResponseMessage,
};

pub fn register() -> CreateCommand {
    CreateCommand::new("permissions")
        .description("View or set tool execution permissions for this channel")
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::String,
                "mode",
                "Permission policy for this channel (ask, auto_allow, or yolo)",
            )
            .required(false)
            .add_string_choice("ask — always ask approval for gated tools", "ask")
            .add_string_choice(
                "auto_allow — decision model decides if safe to auto-execute",
                "auto_allow",
            )
            .add_string_choice(
                "yolo — execute workspace tools directly (only critical Discord actions ask)",
                "yolo",
            ),
        )
}

pub async fn run(ctx: &Context, command: &CommandInteraction, state: &AppState) -> BotResult<()> {
    let channel_id = command.channel_id.get();
    let requested = command
        .data
        .options
        .iter()
        .find(|o| o.name == "mode")
        .and_then(|o| match &o.value {
            CommandDataOptionValue::String(s) => Some(s.as_str()),
            _ => None,
        });

    let (title, description, color) = if let Some(raw_mode) = requested {
        let mode = PermissionMode::from_str_lossy(raw_mode);
        state
            .db
            .set_channel_permission_mode(channel_id, mode)
            .await?;
        (
            "🔐 Channel Permissions Updated",
            format!(
                "Permission mode for <#{}> is now **{}**.\n\n• {}",
                channel_id,
                mode.as_str(),
                mode.display_label()
            ),
            match mode {
                PermissionMode::Ask => 0x5865F2,
                PermissionMode::AutoAllow => 0x57F287,
                PermissionMode::Yolo => 0xFEE75C,
            },
        )
    } else {
        let current = state.db.get_channel_permission_mode(channel_id).await;
        (
            "🔐 Channel Permissions",
            format!(
                "Current mode for <#{}>: **{}**\n• {}\n\nUse `/permissions mode:<ask|auto_allow|yolo>` to change it.",
                channel_id,
                current.as_str(),
                current.display_label()
            ),
            0x5865F2,
        )
    };

    let embed = CreateEmbed::new()
        .title(title)
        .description(description)
        .color(color);

    let resp = CreateInteractionResponseMessage::new().embed(embed);
    let _ = command
        .create_response(&ctx.http, CreateInteractionResponse::Message(resp))
        .await;
    Ok(())
}
