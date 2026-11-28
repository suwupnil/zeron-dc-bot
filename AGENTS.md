# AGENTS.md — Zeron Discord Bridge Bot (`zeron-dc-bot`)

Comprehensive technical architecture, operating model, and guidelines for AI agents, developers, and autonomous operators working on or maintaining this codebase.

---

## 1. System Mission & Overview

`zeron-dc-bot` is a high-performance, asynchronous Rust bridge and native AI OS layer between **Discord**, **Magpie `/v1`**, and **Zeron** (a local multi-agent execution engine). It transforms Discord channels and threads into persistent, interactive workspaces powered by either the native Rust `RigNativeBackend` (`rig-core` / `rig-agent` over Magpie `/v1`) or local/cloud Zeron agent harnesses (`ZeronMcpBackend` via `zeron mcp`).

### Key Highlights
- **Dual-Backend Execution (`BackendRouter`):** Routes `"rig"` sessions to `RigNativeBackend` (native Rust `rig-core` agent loop with workspace/shell/memory tools over Magpie `/v1`) and all other harnesses (`codex`, `claude-code`, `devin`, etc.) to `ZeronMcpBackend` (`zeron mcp` stdio JSON-RPC 2.0).
- **SQLite + FTS5 Persistence (`DbStore`):** Unified SQLite WAL database (`./zeron.db`) storing `sessions`, `messages`, `memory_entries` + `memory_fts`, `skills` + `skills_fts`, `channel_skills`, `tool_approvals`, and `github_sync_state`.
- **Embedded `axum` Control Plane (`127.0.0.1:7690`):** Serves `/mcp` (`rmcp 3.12` Streamable HTTP Discord Control MCP protected by `MCP_AUTH_TOKEN`), `/dashboard` (zero-Node Embedded Activity SPA + `/dashboard/api/*` + `/dashboard/ws` protected by `DASHBOARD_SECRET`), and `/healthz`.
- **Safety Rails (`InteractionBridge` + Components V2):** Thread-safe single-use `oneshot` approval and modal bridge backed by Discord `IS_COMPONENTS_V2` interactive cards (`[Approve]` / `[Deny]` and modal forms).
- **GitHub Sync (`octocrab`):** Syncs PRs, issues, and workflow runs into SQLite and optionally provisions/updates Discord channels and forums (`sync_repo_to_discord`).
- **Intelligent Cloudflare Decision Gateway:** Filters multi-user chatter using Cloudflare Workers AI (`@cf/cloudflare/clef-flash`) and a conversational heuristic fallback to prevent bot spam while staying active when needed.
- **Dynamic Branching Side Chats:** Discord threads automatically fork into side chats, inheriting parent project context without polluting the primary workspace branch.
- **Zero-Friction Channel Topics:** Synchronizes channel topics to `<harness>/<model>.<effort>`.

---

## 2. Architecture & Component Graph

```
                              ┌──────────────────────────────────────────────┐
                              │                Discord Client                │
                              └──────────────────────┬───────────────────────┘
                                                     │ Gateway Events / Interactions
                                                     ▼
┌────────────────────────────────────────────────────────────────────────────────────────────────┐
│                                     serenity::EventHandler                                     │
│                                  (src/discord/handler.rs)                                      │
├───────────────────────────────┬──────────────────────────────────┬─────────────────────────────┤
│         Slash Commands        │          Channel Messages        │    Threads & Components V2  │
│  (/spawn, /model, /effort,    │  • Multimodal Attachment Triage  │  • thread_create:           │
│   /close, /resume, /skills,   │  • Audio/STT & Image/OCR router  │    forks side chat          │
│   /mcp, /magpie, /terminal,   │  • Media-aware Clef & Heuristic  │  • InteractionBridge        │
│   /open, /memory, /status,    │  • Prompt assembly & local paths │    approval/modal oneshots  │
│   /interrupt, /help)          │                                  │                             │
└───────────────┬───────────────┴──────────────────┬───────────────┴──────────────┬──────────────┘
                │                                  │                              │
                ▼                                  ▼                              ▼
┌───────────────────────────────┐ ┌────────────────────────────────┐ ┌───────────────────────────┐
│        AppState & DbStore     │ │    DecisionClient & Media      │ │       BackendRouter       │
│  (src/state.rs, src/db/*.rs)  │ │ (src/decision.rs, src/media/)  │ │   (src/agent/router.rs)   │
├───────────────────────────────┤ ├────────────────────────────────┤ ├─────────────┬─────────────┤
│ • SQLite WAL + FTS5           │ │ • Cloudflare Clef-Flash AI     │ │ RigNative   │ ZeronMcp    │
│ • sessions, messages          │ │ • ffmpeg 16kHz WAV + STT       │ │ Backend     │ Backend     │
│ • memory_fts, skills_fts      │ │ • Cloudflare/Tesseract OCR     │ │ (Magpie /v1)│ (zeron mcp) │
│ • tool_approvals, github_sync │ │ • Local file path injection    │ │             │             │
└───────────────┬───────────────┘ └────────────────────────────────┘ └──────┬──────┴──────┬──────┘
                │                                                           │             │
                ▼                                                           ▼             ▼
┌───────────────────────────────────────────────────────────────────┐   Magpie /v1    `zeron mcp`
│               Embedded Axum HTTP Server (127.0.0.1:7690)          │   (rig-core)    (stdio RPC)
│  • /mcp       -> rmcp 3.12 DiscordControlServer (MCP_AUTH_TOKEN)  │
│  • /dashboard -> Zero-Node Activity SPA + WS (DASHBOARD_SECRET)   │
│  • /healthz   -> Health check                                     │
└───────────────────────────────────────────────────────────────────┘
```

---

## 3. Directory & Module Map

| Path | Responsibility |
| :--- | :--- |
| [`src/main.rs`](/zeron-dc-bot/src/main.rs) | Entry point: parses env, connects `ZeronClient`, starts `InteractionBridge` reaper, background `octocrab` GitHub sync, embedded `axum` server (`/mcp`, `/dashboard`, `/healthz`), and Discord `serenity` client. |
| [`src/lib.rs`](/zeron-dc-bot/src/lib.rs) | Crate root exposing `agent`, `bridge`, `config`, `dashboard`, `db`, `decision`, `discord`, `error`, `github`, `mcp_server`, `media`, `state`, and `zeron`. |
| [`src/config.rs`](/zeron-dc-bot/src/config.rs) | Environment variable reader (`.env`) for Discord tokens, Cloudflare, media/STT/OCR, Magpie gateway, SQLite path, internal HTTP bind, MCP/Dashboard secrets, approval TTL, and GitHub sync. |
| [`src/agent/`](/zeron-dc-bot/src/agent/) | `AgentBackend` trait, `MagpieClient` (`/v1`), `RigNativeBackend` (`rig-core` / `rig-agent` / `rig-rmcp`), `BackendRouter`, and native tools (`fs.rs`, `shell.rs`, `memory_tools.rs`). |
| [`src/bridge/`](/zeron-dc-bot/src/bridge/) | `InteractionBridge` (`oneshot` approval cards & modal forms, actor authorization, TTL reaper). |
| [`src/db/`](/zeron-dc-bot/src/db/) | `DbStore` SQLite WAL + FTS5 persistence (`schema.rs`, `sessions.rs`, `history.rs`, `memory.rs`, `skills.rs`) and legacy `./sessions.json` migration. |
| [`src/mcp_server/`](/zeron-dc-bot/src/mcp_server/) | Embedded `rmcp 3.12` `DiscordControlServer` mounted at `/mcp` with Bearer auth (`MCP_AUTH_TOKEN`), guild/channel/Components V2/memory/skill tools, and `[GATED]` destructive actions. |
| [`src/dashboard/`](/zeron-dc-bot/src/dashboard/) | Embedded `axum` `/dashboard` zero-Node SPA (`index.html`, `assets.rs`), Bearer-protected REST API (`api.rs`), and WebSocket event stream (`ws.rs`). |
| [`src/github/`](/zeron-dc-bot/src/github/) | `GitHubClient` (`octocrab`) and `sync.rs` for syncing PRs, issues, and workflow runs to SQLite (`github_sync_state`) and Discord channels/forums. |
| [`src/decision.rs`](/zeron-dc-bot/src/decision.rs) | Binary classification engine determining if the bot should intervene in multi-user chatter, enriched with media summary awareness. |
| [`src/media/`](/zeron-dc-bot/src/media/) | Multimodal attachment pipeline (`mod.rs`, `transcribe.rs`, `ocr.rs`, `prompt.rs`): disk cache, ffmpeg 16kHz WAV + Groq/Cloudflare/OpenAI STT, Cloudflare/Tesseract OCR, and local path prompt assembly. |
| [`src/state.rs`](/zeron-dc-bot/src/state.rs) | Thread-safe `AppState` coordinating `DbStore`, `BackendRouter`, `InteractionBridge`, `GitHubClient`, `DecisionClient`, and `DashboardEvent` broadcast channel. |
| [`src/error.rs`](/zeron-dc-bot/src/error.rs) | Structured error definitions (`BotError`, `BotResult`) with `thiserror`. |
| [`src/zeron/`](/zeron-dc-bot/src/zeron/) | `ZeronClient` stdio JSON-RPC 2.0 MCP client (`client.rs`), schemas (`models.rs`), and `ZeronMcpBackend` adapter (`backend.rs`). |
| [`src/discord/handler.rs`](/zeron-dc-bot/src/discord/handler.rs) | Serenity `EventHandler` implementing slash command routing, multimodal message triage, thread forking, and Components V2 button/modal callbacks. |
| [`src/discord/components_v2.rs`](/zeron-dc-bot/src/discord/components_v2.rs) | Raw Discord Components V2 builders (`IS_COMPONENTS_V2`, `Container`, `TextDisplay`, `Separator`, `Section`, `ActionRow`, `Button`, `StringSelect`). |
| [`src/discord/formatter.rs`](/zeron-dc-bot/src/discord/formatter.rs) | 2000-character boundary splitter preserving markdown code fences (` ``` `). |
| [`src/discord/topic.rs`](/zeron-dc-bot/src/discord/topic.rs) | Channel topic synchronization (`<harness>/<model>.<effort>`) and recursive skill/MCP scanner. |
| [`src/discord/commands/`](/zeron-dc-bot/src/discord/commands/) | Slash commands: `spawn`, `close`, `resume`, `model`, `effort`, `skills`, `mcp`, `memory`, `open`, `magpie`, `terminal`, `status`, `interrupt`, `help`. |
| [`scripts/`](/zeron-dc-bot/scripts) | Automated installation scripts for Linux/macOS VMs (`scripts/install.sh`). |
| [`cloudflare/`](/zeron-dc-bot/cloudflare) | Cloudflare Worker reverse-proxy for Discord Embedded Activities (`/magpie`, `/terminal`, `/open` -> `/dashboard/*`, WebSocket proxy). |

---

## 4. Operational Workflows & Rules

### 4.1 Session Creation & Triage
1. **Never auto-create sessions on channel creation.**
2. **`/spawn <directory>` (Project Session):**
   - Mandatory argument `directory`. If path does not exist, it is created automatically.
   - Spawns a full project-bound Zeron session with origin `SessionOrigin::Spawn`.
   - Side chats (Discord threads) are enabled for this channel.
3. **`@mention` (Casual Tag Session):**
   - Triggered only when the bot is tagged in a channel with **no active session**.
   - If a session is already active, `@mention` does **not** recreate the session; it routes the message into the active conversation.
   - Casual sessions are marked `SessionOrigin::Tag` and archived in Zeron without a project directory.
4. **Enforcement:**
   - Any operational slash command other than `/spawn`, `/resume`, `/help`, `/magpie`, `/terminal`, `/open`, or `/memory` is blocked if no active session is linked to the channel.

### 4.2 Multimodal Decision Model & Chatter Suppression
- In channels with an active session, if the bot is **not** explicitly @mentioned or replied to:
  1. The bot inspects incoming attachments and generates a structured media summary (e.g., `[user sent 2 images, 1 voice note]`).
  2. The bot pulls the last 10 text messages from the channel.
  3. Media URLs, emojis, and inline artifacts are cleaned while preserving message intent.
  4. The payload—including recent message history and the media summary—is evaluated by Cloudflare Workers AI (`@cf/cloudflare/clef-flash`) using typed `noul` instructions.
  5. If probability $\ge 0.5$, the bot responds; otherwise, it remains silent.
  6. **Fallback Heuristic:** If Cloudflare is unconfigured or unreachable, it falls back to the smart conversational heuristic in [`src/decision.rs`](/zeron-dc-bot/src/decision.rs). If `media_summary` is non-empty and user text is empty or brief, the heuristic biases to `true` (attending to user-shared images or voice notes).
  7. The bot's name is dynamically fetched from the Discord gateway cache (`ctx.cache.current_user().name`).

### 4.3 Multimodal Attachment Pipeline (Images, Voice Notes, STT & OCR)
1. **Attachment Ingestion & Caching:**
   - Discord attachments and stickers are saved under `MEDIA_CACHE_DIR/<channel_id>/<message_id>/<filename>`.
   - File size boundaries are strictly enforced: `MEDIA_MAX_IMAGE_BYTES` (default 25MB), `MEDIA_MAX_AUDIO_BYTES` (default 25MB), and `MEDIA_MAX_FILE_BYTES` (default 50MB).
   - Filenames are sanitized to prevent directory traversal attacks.
2. **Video Handling:**
   - Video files (`video/*`) are explicitly out of scope; the bot logs an informational note and skips video processing without interrupting the turn.
3. **Voice Note / Audio Processing & Speech-to-Text (STT):**
   - Discord voice notes (`audio/ogg`, Opus) are converted into 16kHz mono PCM WAV via `ffmpeg` (`ffmpeg -i input -ar 16000 -ac 1 -c:a pcm_s16le output.wav`).
   - Transcription routing (`STT_PROVIDER`):
     - `groq`: Ultra-fast Groq Cloud Whisper API (`whisper-large-v3-turbo`) using `GROQ_API_KEY`.
     - `cloudflare`: Cloudflare Workers AI Whisper (`@cf/openai/whisper`) sending base64-encoded audio.
     - `openai`: OpenAI Whisper API (`whisper-1`) using `OPENAI_API_KEY`.
     - `none`: Skips automatic transcription.
     - If transcription fails or STT is unavailable, returns `[Voice message — transcription unavailable]`.
4. **Image & Sticker Processing & Optical Character Recognition (OCR):**
   - Discord stickers (`msg.sticker_items`) are retrieved and handled as image attachments.
   - Visual understanding heuristic determines whether text extraction is appropriate.
   - OCR routing (`OCR_PROVIDER`):
     - `cloudflare`: Cloudflare Workers AI vision model (`@cf/llava-hf/llava-1.5-7b-hf`).
     - `tesseract`: Local CLI `tesseract` execution on the host VM.
     - `none`: Disables OCR text extraction.
5. **Zeron Native Local File Prompt Assembly:**
   - Because Zeron agent harnesses execute directly on the local host machine, attachments are passed as real filesystem paths rather than remote HTTP URLs.
   - `build_zeron_prompt` formats prompt text and appends:
     ```
     See the attached image(s).
     Attached images (local files — open them to view):
     - /absolute/path/to/media_cache/.../image.png
       OCR: <extracted text>

     [Voice message from <author>]
     Transcript: <transcribed text>

     See the attached file(s).
     Attached files (local files — open them to view):
     - /absolute/path/to/media_cache/.../doc.pdf
     ```

### 4.4 Harness & Model Autocomplete Rules
- **`/model` arguments:**
  1. `harness` *(optional)*
  2. `model` *(optional)*
  3. `effort` *(optional)*
  - Running `/model` without arguments automatically shifts to the previously chosen model configuration (or default).
- **Harness Autocomplete:**
  - Mock internal fixtures (`id == "mock"`) are strictly excluded.
  - Harnesses with `installed == false` are hidden.
  - Harnesses with `signed_in == false` are marked `<Name> (not signed in)`.
  - Fully ready harnesses appear cleanly as `<Name>`.
  - The `available` flag is ignored.
- **Model Autocomplete:**
  - Dynamically queries `list_models` for the selected harness.
- **Effort Autocomplete:**
  - Queries `reasoningLevels` from `list_models` and `list_harnesses`.
- **Channel Topic Sync:**
  - Format: `<harness>/<model>.<effort>`.
  - Skills and MCP lists are never shown in the channel topic.

### 4.5 `/effort` Command
- Allows quick switching of thinking/reasoning levels for the currently active harness and model without needing to re-enter them.
- Updates the channel topic upon change.

### 4.6 Ephemeral Tools (`/skills` and `/mcp`)
- **`/skills`:** Lists all detected skills found recursively in `~/.gemini/antigravity-cli/builtin/skills`, `~/.hermes/hermes-agent/skills`, etc.
- **`/mcp`:** Lists all configured MCP servers found in `~/.gemini/config/mcp_config.json`, Codex plugins, and live Zeron plugins.
- Both commands respond with **ephemeral** messages (visible only to the caller and dismissible).

### 4.7 `/close` and `/resume` Lifecycle
- **`/close`:** Unlinks monitoring from the channel and archives the chat session in Zeron.
- **`/resume [session_id]`:**
  - Without argument: Re-activates the previously closed session of this channel.
  - With argument: Switches/resumes the specific Zeron session ID, ensuring that no other active Discord channel is bound to that session ID.

### 4.8 `/magpie` Discord Embedded Activity
- Triggers Discord's native `LAUNCH_ACTIVITY` response (Type 12) to open the embedded Magpie UI iframe inside Discord.
- If the application does not yet have Activities enabled in the Discord Developer Portal, it returns a graceful ephemeral guide with setup instructions and a direct link.
- Available globally across channels without requiring an active Zeron chat session.

### 4.9 `/terminal` Discord Embedded Activity
- Triggers Discord's native `LAUNCH_ACTIVITY` response (Type 12) to open an embedded xterm.js terminal connected directly to the host VM shell via SSH.
- Proxied through the Cloudflare Worker with path routing (`/terminal/*`), injecting `Authorization: Bearer <TERMINAL_SECRET>` into the WebSocket stream to the local bridge daemon (`terminal-bridge.js` on `127.0.0.1:7681`).
- Available globally across channels without requiring an active Zeron chat session.

### 4.10 `/open` Control Dashboard Activity & `/dashboard` SPA
- **`/open`:** Coordinates the Cloudflare Worker launch mode to `"dashboard"` and triggers Discord's native `LaunchActivity` response to open the embedded zero-Node Control Dashboard (`src/dashboard/index.html`) served at `/dashboard` by the internal `axum` server (`INTERNAL_HTTP_BIND`, default `127.0.0.1:7690`).
- **Auth & Streaming:** `/dashboard/api/*` and `/dashboard/ws` require `Authorization: Bearer <DASHBOARD_SECRET>`, streaming `DashboardEvent` updates (`AgentEvent`, `ApprovalPending`, `ApprovalResolved`, `GitHubSynced`, `DiscordSynced`).

### 4.11 `/memory` & `DbStore` (SQLite + FTS5)
- **`/memory`:** Provides `search`, `add`, and `forget` subcommands backed by SQLite FTS5 (`memory_entries` + `memory_fts` using `porter unicode61` tokenization).
- **`DbStore` (`src/db/`):** Manages WAL-mode SQLite (`SQLITE_DB_PATH`, default `./zeron.db`) with tables `sessions`, `preferences`, `messages`, `memory_entries` + `memory_fts`, `skills` + `skills_fts`, `channel_skills`, `tool_approvals`, and `github_sync_state`.

### 4.12 `InteractionBridge`, Components V2 & `/mcp` (`rmcp 3.12`)
- **`InteractionBridge` (`src/bridge/`):** Single-use `tokio::sync::oneshot` channels for approval cards and modal submissions with actor authorization (`is_authorized_actor`) and TTL expiration (`APPROVAL_TIMEOUT_SECS`, default `300`).
- **Components V2 (`src/discord/components_v2.rs`):** Sends raw `IS_COMPONENTS_V2` (`1 << 15`) payloads (`Container`, `TextDisplay`, `Separator`, `Section`, `ActionRow`, `Button`, `StringSelect`).
- **Discord Control MCP (`/mcp`):** `rmcp 3.12` `StreamableHttpService` (`DiscordControlServer`) protected by `Authorization: Bearer <MCP_AUTH_TOKEN>`, gating destructive Discord actions behind `InteractionBridge` approval cards.

### 4.13 `octocrab` GitHub Sync
- `GitHubClient` (`src/github/`) syncs PRs, issues, and workflow runs into `github_sync_state` (with a 300s background loop in `src/main.rs` when `GITHUB_REPO` is configured or auto-discovered from `.git/config`) and supports syncing repository updates into Discord categories/channels/forums (`sync_repo_to_discord`).

---

## 5. Development & Deployment

### 5.1 Local Testing & Build
```bash
# Run unit and integration tests
cargo test

# Build optimized release binary
cargo build --release
```

### 5.2 VM Deployment
The production bot runs on Linux VMs (Debian, Ubuntu, etc.):

#### 1-Step Automated VM Installation
On the target VM, run:
```bash
curl -fsSL https://raw.githubusercontent.com/suwupnil/zeron-dc-bot/main/scripts/install.sh | bash
```
This automatically downloads prebuilt GitHub Actions binaries, provides an interactive terminal wizard to configure `.env` (Discord credentials, Zeron engine defaults, optional Cloudflare Clef flash filter), and installs the systemd unit.

#### Manual Build & Service Management
```bash
# Connect to host
ssh -i /path/to/ssh-key user@host

# Build release on VM (if building manually)
export PATH="/your/path/.cargo/bin:$PATH"
cd /your/path/zeron-dc-bot
cargo build --release

# Restart systemd service
sudo systemctl restart zeron-dc-bot

# View live service logs
journalctl -u zeron-dc-bot -f
```

---

## 6. Guidelines for Autonomous Agents

When modifying this repository:
1. **Preserve JSON-RPC Schema Integrity:** Do not change field naming in [`src/zeron/models.rs`](/zeron-dc-bot/src/zeron/models.rs) without verifying against `zeron mcp` tools.
2. **Maintain Discord 2000-Char Safety:** Always use `MessageChunker::chunk` when sending assistant messages to avoid Discord API errors.
3. **Keep Tests Green:** All unit tests in `src/` and integration tests in `tests/` must pass before pushing or deploying.
4. **Never Expose Secrets:** Ensure tokens in `.env` are never logged, echoed, or checked into version control.
