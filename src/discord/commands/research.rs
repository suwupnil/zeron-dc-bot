use crate::agent::AgentEvent;
use crate::error::BotResult;
use crate::state::{AppState, SessionData, SessionOrigin};
use serenity::all::{
    CommandDataOptionValue, CommandInteraction, CommandOptionType, Context, CreateAttachment,
    CreateCommand, CreateCommandOption, CreateInteractionResponseFollowup, EditInteractionResponse,
};
use tracing::{error, info};

pub fn register() -> CreateCommand {
    CreateCommand::new("research")
        .description("Perform deep web research on a topic and attach a detailed .md report")
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::String,
                "query",
                "Research topic or question",
            )
            .required(true),
        )
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::String,
                "depth",
                "Research thoroughness: quick or deep (default: deep)",
            )
            .required(false)
            .add_string_choice("deep", "deep")
            .add_string_choice("quick", "quick"),
        )
}

pub fn slugify_filename(query: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in query.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 48 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "research-report.md".to_string()
    } else {
        format!("{}-research.md", trimmed)
    }
}

pub async fn execute_research(
    state: &AppState,
    channel_id: u64,
    guild_id: Option<u64>,
    requester: &str,
    query: &str,
    depth: &str,
) -> BotResult<(String, String)> {
    let session = match state.get_session(channel_id).await {
        Some(s) if !s.is_closed => s,
        _ => SessionData {
            chat_id: format!("research-{}", uuid::Uuid::new_v4()),
            channel_id,
            guild_id,
            title: format!("Research: {}", query),
            project_dir: String::new(),
            harness: "rig".to_string(),
            model: None,
            effort: Some("high".to_string()),
            created_at: 0,
            last_active_at: 0,
            kind: "research".to_string(),
            parent_chat_id: None,
            parent_channel_id: None,
            origin: SessionOrigin::Tag,
            is_closed: false,
            handoff_context: None,
        },
    };

    let depth_instruction = if depth == "quick" {
        "Perform a focused web search (2-3 queries using `web_search` and `web_fetch` if available) and produce a concise, factual markdown report with inline citations."
    } else {
        "Perform deep, comprehensive multi-step research using `web_search` and `web_fetch` tools (multiple distinct search queries + fetching authoritative primary sources). Cross-check facts, compare perspectives, include concrete numbers/dates, and produce a thorough, publication-grade markdown report with a `## Sources` section containing full clickable URLs."
    };

    let research_prompt = format!(
        "[Deep Research Task requested by {}]\n\
         Topic: {}\n\n\
         Instructions:\n\
         - {}\n\
         - Format the entire output as a clean, well-structured Markdown document starting with a top-level `# Title` heading, Executive Summary, Detailed Findings, Key Takeaways, and Sources.\n\
         - Do not mention tool mechanics; return only the polished Markdown report.",
        requester, query, depth_instruction
    );

    let (tx, mut rx) = tokio::sync::mpsc::channel::<AgentEvent>(32);
    let drain_handle = tokio::spawn(async move { while rx.recv().await.is_some() {} });

    let out = state
        .router
        .send_turn(&session, &research_prompt, tx)
        .await?;
    let _ = drain_handle.await;

    let report = if out.reply.trim().is_empty() {
        format!("# Research Report: {}\n\nNo content generated.", query)
    } else {
        out.reply
    };
    let filename = slugify_filename(query);
    Ok((filename, report))
}

pub async fn run(ctx: &Context, command: &CommandInteraction, state: &AppState) -> BotResult<()> {
    command.defer(&ctx.http).await?;

    let query = command
        .data
        .options
        .iter()
        .find(|o| o.name == "query")
        .and_then(|o| match &o.value {
            CommandDataOptionValue::String(s) => Some(s.trim().to_string()),
            _ => None,
        })
        .unwrap_or_default();

    let depth = command
        .data
        .options
        .iter()
        .find(|o| o.name == "depth")
        .and_then(|o| match &o.value {
            CommandDataOptionValue::String(s) => Some(s.trim().to_string()),
            _ => None,
        })
        .unwrap_or_else(|| "deep".to_string());

    if query.is_empty() {
        let _ = command
            .edit_response(
                &ctx.http,
                EditInteractionResponse::new().content("❌ Please provide a research query."),
            )
            .await;
        return Ok(());
    }

    info!(
        "User {} started /research (depth={}) in channel {}: {}",
        command.user.name, depth, command.channel_id, query
    );

    let _ = command
        .edit_response(
            &ctx.http,
            EditInteractionResponse::new().content(format!(
                "🔎 **Researching ({})**: `{}`\nSearching web sources and compiling `.md` report...",
                depth, query
            )),
        )
        .await;

    match execute_research(
        state,
        command.channel_id.get(),
        command.guild_id.map(|g| g.get()),
        &command.user.name,
        &query,
        &depth,
    )
    .await
    {
        Ok((filename, report)) => {
            let preview_snippet: String = report.chars().take(600).collect();
            let summary = format!(
                "✅ **Research Complete:** `{}`\nAttached full report as **`{}`**.\n\n> {}",
                query,
                filename,
                preview_snippet.replace('\n', "\n> ")
            );
            let attachment = CreateAttachment::bytes(report.as_bytes(), filename);
            let _ = command
                .edit_response(
                    &ctx.http,
                    EditInteractionResponse::new()
                        .content(summary)
                        .new_attachment(attachment),
                )
                .await
                .map_err(|e| {
                    error!("Failed to edit /research response with attachment: {}", e);
                });
        }
        Err(e) => {
            let _ = command
                .create_followup(
                    &ctx.http,
                    CreateInteractionResponseFollowup::new()
                        .content(format!("❌ Research failed: {}", e)),
                )
                .await;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_research_command_registration_and_slug() {
        let cmd = register();
        let val = serde_json::to_value(&cmd).unwrap();
        assert_eq!(val["name"], "research");
        assert_eq!(val["options"][0]["name"], "query");
        assert_eq!(val["options"][0]["required"], true);

        assert_eq!(
            slugify_filename("Rust async runtimes 2026!"),
            "rust-async-runtimes-2026-research.md"
        );
        assert_eq!(slugify_filename("???"), "research-report.md");
    }
}
