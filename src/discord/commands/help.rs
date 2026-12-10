use crate::error::BotResult;
use serenity::all::{CommandInteraction, Context, CreateCommand, EditInteractionResponse};

pub fn register() -> CreateCommand {
    CreateCommand::new("help").description("Learn how to use Sidnorez")
}

pub async fn run(ctx: &Context, command: &CommandInteraction) -> BotResult<()> {
    command.defer_ephemeral(&ctx.http).await?;

    let help_text = "\
### 🚀 Sidnorez Discord AI Assistant

Connect your Discord channels and threads to **Sidnorez** AI workspaces.

---
#### 🛠️ Slash Commands
- `/spawn <directory> [model] [effort]`: Spawn a new project session linked to a host directory (creates directory if missing). Enables side chats, thought process tracking, and keeps channel topic updated with `<model>.<effort>`.
- `/close`: End the current session and stop monitoring the channel.
- `/resume [session_id]`: Resume monitoring a previously closed session in this channel, or attach to a specific session ID.
- `/model [model] [effort]`: Switch the active Magpie model and thinking effort for this session.
- `/effort <level>`: Switch the reasoning/thinking effort level for the active model.
- `/skills`: Ephemeral list of detected Skills across local skill directories.
- `/mcp`: Ephemeral list of configured MCP servers and tools.
- `/magpie`: Launch the Magpie Web UI Activity (or configure embedded activity link).
- `/terminal`: Open a VM terminal session in Discord (Activity).
- `/open`: Open the Sidnorez Control Dashboard in Discord (Activity).
- `/preview <port>`: Open any localhost web server port on the VM inside Discord (Activity).
- `/browser [url]`: Open the shared interactive Chromium browser (tabs + persistent profile) inside Discord (Activity).
- `/permissions [mode]`: Set channel permission policy (`ask`, `auto_allow`, or `yolo`).
- `/schedule <time> <action> [frequency] [title]`: Schedule an automation synced with Discord Scheduled Events.
- `/research <query> [depth]`: Perform deep web research and attach a detailed `.md` report.
- `/crabs <task> [count] [allow_writes]`: Launch parallel subagent crabs (read-only by default) and synthesize results.
- `/compact [focus]`: Summarize older conversation history to free up context window tokens.
- `/context`: Inspect current model context window usage and token budget.
- `/status`: Inspect active chat session, origin, model, effort, directory, and monitoring state.
- `/interrupt`: Stop a running agent turn immediately.
- `/help`: Show this guide.

---
#### 🤖 Session Types
1. **Project Sessions (`/spawn <directory>`)**:
   - Designed for software development and engineering workflows.
   - Shows model thought process formatted as small text (`-#`).
   - Dynamically updates channel topic with `<model>.<effort>`.
   - Supports context-forked side chats in Discord Threads.
2. **Casual Sessions (Tagging `@bot`)**:
   - Initialized the first time the bot is tagged in a channel without an active session.
   - Operates conversationally and human-like without code project attachment.

---
#### 🧠 Multi-User Decision Model
- In multi-user channels, a decision model analyzes the last 10 messages to determine if a message asks for assistant help or if users are talking among themselves.
- Explicitly tagging `@bot` or replying to the bot always guarantees an immediate response.
";

    let edit = EditInteractionResponse::new().content(help_text);
    command.edit_response(&ctx.http, edit).await?;

    Ok(())
}
