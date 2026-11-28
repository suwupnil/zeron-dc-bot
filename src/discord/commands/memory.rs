use crate::error::BotResult;
use crate::state::AppState;
use serenity::all::{
    CommandDataOptionValue, CommandInteraction, CommandOptionType, Context, CreateCommand,
    CreateCommandOption, EditInteractionResponse,
};

pub fn register() -> CreateCommand {
    CreateCommand::new("memory")
        .description("Search, add, or forget persistent FTS5 memories")
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::SubCommand,
                "search",
                "Search persistent memory using FTS5",
            )
            .add_sub_option(
                CreateCommandOption::new(
                    CommandOptionType::String,
                    "query",
                    "Search query (keywords)",
                )
                .required(true),
            )
            .add_sub_option(
                CreateCommandOption::new(
                    CommandOptionType::String,
                    "scope",
                    "Optional scope filter (e.g. global or channel:<id>)",
                )
                .required(false),
            ),
        )
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::SubCommand,
                "add",
                "Store a new persistent memory entry",
            )
            .add_sub_option(
                CreateCommandOption::new(
                    CommandOptionType::String,
                    "title",
                    "Short title for the memory",
                )
                .required(true),
            )
            .add_sub_option(
                CreateCommandOption::new(
                    CommandOptionType::String,
                    "content",
                    "Full memory content",
                )
                .required(true),
            )
            .add_sub_option(
                CreateCommandOption::new(
                    CommandOptionType::String,
                    "scope",
                    "Memory scope (default: global)",
                )
                .required(false),
            )
            .add_sub_option(
                CreateCommandOption::new(
                    CommandOptionType::String,
                    "tags",
                    "Comma-separated tags (optional)",
                )
                .required(false),
            ),
        )
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::SubCommand,
                "forget",
                "Delete a persistent memory entry by ID",
            )
            .add_sub_option(
                CreateCommandOption::new(
                    CommandOptionType::Integer,
                    "id",
                    "Numeric memory entry ID",
                )
                .required(true),
            ),
        )
}

pub async fn run(ctx: &Context, command: &CommandInteraction, state: &AppState) -> BotResult<()> {
    command.defer_ephemeral(&ctx.http).await?;

    let Some(sub) = command.data.options.first() else {
        let edit = EditInteractionResponse::new()
            .content("❌ Please specify a subcommand: `search`, `add`, or `forget`.");
        command.edit_response(&ctx.http, edit).await?;
        return Ok(());
    };

    let sub_opts = match &sub.value {
        CommandDataOptionValue::SubCommand(opts) => opts.as_slice(),
        _ => &[],
    };

    let reply = match sub.name.as_str() {
        "search" => {
            let query = sub_opts
                .iter()
                .find(|o| o.name == "query")
                .and_then(|o| o.value.as_str())
                .unwrap_or("")
                .trim();
            let scope = sub_opts
                .iter()
                .find(|o| o.name == "scope")
                .and_then(|o| o.value.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());

            let entries = state.db.search_memories(query, scope, 10).await?;
            if entries.is_empty() {
                format!("🧠 No memories matched `{}`.", query)
            } else {
                let mut lines = vec![format!(
                    "🧠 **Memory Search Results** ({} found):",
                    entries.len()
                )];
                for entry in entries {
                    let preview: String = entry.content.chars().take(140).collect();
                    let ellipsis = if entry.content.chars().count() > 140 {
                        "..."
                    } else {
                        ""
                    };
                    let tags_part = if entry.tags.trim().is_empty() {
                        String::new()
                    } else {
                        format!(" · tags: `{}`", entry.tags.trim())
                    };
                    lines.push(format!(
                        "- **#{}** `[{}]` **{}**{}\n  {}{}",
                        entry.id, entry.scope, entry.title, tags_part, preview, ellipsis
                    ));
                }
                lines.join("\n")
            }
        }
        "add" => {
            let title = sub_opts
                .iter()
                .find(|o| o.name == "title")
                .and_then(|o| o.value.as_str())
                .unwrap_or("")
                .trim();
            let content = sub_opts
                .iter()
                .find(|o| o.name == "content")
                .and_then(|o| o.value.as_str())
                .unwrap_or("")
                .trim();
            let scope = sub_opts
                .iter()
                .find(|o| o.name == "scope")
                .and_then(|o| o.value.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("global");
            let tags = sub_opts
                .iter()
                .find(|o| o.name == "tags")
                .and_then(|o| o.value.as_str())
                .map(str::trim)
                .unwrap_or("");

            if title.is_empty() || content.is_empty() {
                "❌ Both `title` and `content` are required.".to_string()
            } else {
                let source = format!("discord:{}", command.user.id.get());
                let id = state
                    .db
                    .insert_memory(scope, title, content, tags, &source)
                    .await?;
                format!(
                    "✅ Saved memory **#{}** in scope `[{}]`: **{}**",
                    id, scope, title
                )
            }
        }
        "forget" => {
            let id = sub_opts
                .iter()
                .find(|o| o.name == "id")
                .and_then(|o| o.value.as_i64());

            match id {
                Some(mem_id) => {
                    if state.db.delete_memory(mem_id).await? {
                        format!("🗑️ Forgot memory **#{}**.", mem_id)
                    } else {
                        format!("⚠️ Memory **#{}** was not found.", mem_id)
                    }
                }
                None => "❌ Missing required integer `id`.".to_string(),
            }
        }
        other => format!("❌ Unknown `/memory` subcommand: `{}`", other),
    };

    let edit = EditInteractionResponse::new().content(reply);
    command.edit_response(&ctx.http, edit).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_memory_command_registration() {
        let cmd = register();
        let json = serde_json::to_value(&cmd).unwrap();
        assert_eq!(json["name"], "memory");
        let options = json["options"].as_array().unwrap();
        let names: Vec<&str> = options.iter().filter_map(|o| o["name"].as_str()).collect();
        assert_eq!(names, vec!["search", "add", "forget"]);
    }
}
