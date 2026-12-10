# 🚀 sidnorez

[![Rust](https://img.shields.io/badge/rust-1.99.1%2B-orange.svg)](https://www.rust-lang.org/)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Discord: serenity-rs](https://img.shields.io/badge/serenity--rs-0.12-5865F2.svg)](https://github.com/serenity-rs/serenity)
[![MCP: JSON--RPC](https://img.shields.io/badge/protocol-MCP%20JSON--RPC-blueviolet.svg)](https://modelcontextprotocol.io)

**sidnorez** is a Discord bridge bot and native Rust AI OS layer built using [`serenity-rs`](https://github.com/serenity-rs/serenity), [`rig-core`](https://github.com/0xPlaygrounds/rig), [`rmcp`](https://github.com/modelcontextprotocol/rust-sdk), [`axum`](https://github.com/tokio-rs/axum), and [`rusqlite`](https://github.com/rusqlite/rusqlite). It links Discord text channels and threads directly with the native Rust `RigNativeBackend` over Magpie `/v1`.

---

## 🏗️ Architecture

```
                                    Host / VM Machine
┌────────────────────────────────────────────────────────────────────────┐
│                                                                        │
│   Discord Gateway                     sidnorez                     │
│         ▲                                                              │
│         │ WebSocket                                                    │
│         ▼                                                              │
│  [ Serenity Client ] ──► [ Event Handler & Components V2 ]             │
│                                │                                       │
│                                ▼                                       │
│                  [ AppState + DbStore (SQLite WAL + FTS5) ]            │
│                  (sessions, messages, memory_fts, skills_fts,          │
│                   tool_approvals, github_sync_state)                   │
│                                │                                       │
│               ┌────────────────┴────────────────┐                      │
│               ▼                                 ▼                      │
│     [ BackendRouter ]                 [ Embedded Axum Server ]         │
│      ├── RigNativeBackend             (INTERNAL_HTTP_BIND: 127.0.0.1:7690)
│      │    └─► Magpie /v1              ├── /mcp       (rmcp 3.12)       │
│      └── SidnorezMcpBackend              ├── /dashboard (Zero-Node SPA)   │
│           └─► sidnorez mcp (stdio RPC)   └── /healthz                     │
│                                                                        │
└────────────────────────────────────────────────────────────────────────┘
```

### 1. Native Rust Execution (`BackendRouter` & `RigNativeBackend`)
- **`RigNativeBackend` (`"rig"`):** Native Rust agent runtime powered by `rig-core` / `rig-agent` over Magpie's OpenAI-compatible `/v1` gateway (`MAGPIE_GATEWAY_URL`). Includes built-in workspace tools (`read_file`, `list_dir`, `grep`, `write_file`, `edit_file`, `copy_file`, `delete_file`, `send_file`, `workspace_organise`, `shell_exec` with detached `background` mode), `manual` self-documentation search, `search_history` cross-conversation FTS5 search, `skill_read`, and on-demand MCP loading via `use_server`.
- **Token-Budget Context Management:** Replaces fixed turn limits with model context-window awareness (`ModelInfo.context_window`, 128k fallback), auto-compacting older turns via Magpie summary at ~82% capacity (persisted as `role = "summary"` in SQLite with oldest-first truncation fallback), plus `/compact` and `/context`.

### 2. SQLite + FTS5 Persistence (`DbStore`, Schema v3)
All state is persisted in SQLite WAL mode (`SQLITE_DB_PATH`, default `./sidnorez.db`) with FTS5 full-text search:
- `sessions`, `preferences`, & `channel_permissions`: Channel/thread bindings, harness/model/effort preferences, and per-channel `/permissions` mode (`ask`, `auto_allow`, `yolo`).
- `messages` & `messages_fts`: Full turn history, reasoning, tool call records, compaction summaries, and Porter-stemmed cross-conversation FTS5 search (`search_history`).
- `skills` & `skills_fts`: Porter-stemmed FTS5 index for `SKILL.md` skills (up to 100 token-budgeted skills in preamble).
- `crab_runs`, `scheduled_automations`, `tool_approvals`, & `github_sync_state`: `/crabs` subagent swarm runs, natural-language & `/schedule` automations synced with Discord Scheduled Events, `InteractionBridge` approvals/modals, and synced GitHub PRs, issues, and workflow runs.

### 3. Embedded `axum` Control Plane (`/dashboard`, `/healthz`)
- **Discord Control MCP (`/mcp`):** `rmcp 3.12` Streamable HTTP server (`DiscordControlServer`) protected by ``, exposing guild/channel/thread/role/event management, Components V2 cards, FTS5 memory/skill tools, interactive modal forms, and `[GATED]` destructive operations.
- **Zero-Node Control Dashboard (`/dashboard`):** Embedded single-file SPA (`src/dashboard/index.html`) with Bearer-authenticated REST (`/dashboard/api/*`) and live WebSocket (`/dashboard/ws`) protected by `DASHBOARD_SECRET`.
- **Safety Rails (`InteractionBridge`):** Thread-safe single-use `oneshot` channels power Discord Components V2 (`IS_COMPONENTS_V2`) `[Approve]` / `[Deny]` cards and modal submissions with actor authorization and configurable TTL (`APPROVAL_TIMEOUT_SECS`).

### 4. GitHub Sync (`octocrab`) & Threads as Side Chats
- **`octocrab` GitHub Sync:** Syncs PRs, issues, and workflow runs to `github_sync_state` (with a 300s background ticker when `GITHUB_REPO` is configured or auto-discovered from `.git/config`) and supports syncing repository updates into Discord categories/channels/forums.
- **Threads as Side Chats:** Creating a Discord thread forks a side chat inheriting parent channel context and project path without polluting the main channel session.
- **Multimodal Local Attachment Pipeline:** Downloads attachments/stickers to `MEDIA_CACHE_DIR`, transcodes voice notes via `ffmpeg` (Groq/Cloudflare/OpenAI STT), runs OCR (Cloudflare Vision/Tesseract), and injects local file paths into agent prompts.

---

## ⚡ Slash Commands

| Command | Description | Autocomplete / Features |
|---|---|---|
| `/spawn <directory> [model] [effort]` | Initialize a project-bound session bound to a directory | Path validation, autocompletes up to 25 matching Magpie models and reasoning effort levels. |
| `/model [model] [effort]` | Switch active Magpie model or reasoning effort | Live autocomplete across Magpie `/v1/models` (max 25 choices); preserves prior conversation memory. |
| `/effort <level>` | Adjust reasoning effort for active model | Autocompletes supported levels (`low`, `medium`, `high`, etc.). |
| `/close` | Unlink monitoring from the channel and archive session | Cleanly tidies up previous chat state. |
| `/resume [session_id]` | Re-activate a closed session or switch to an archived session | Validates no conflicting channel bindings. |
| `/skills` | List detected skills across local installations | Ephemeral output of detected skills. |
| `/mcp` | List configured MCP servers and tool registries | Ephemeral output of active and configured MCP servers. |
| `/magpie` | Launch the Magpie Web UI Activity iframe | Discord native Activity integration (requires `MAGPIE_URL` & `UPDATE_SECRET`). |
| `/terminal` | Launch embedded VM terminal Activity | Discord native Activity integration (requires `MAGPIE_URL` & `UPDATE_SECRET`). |
| `/open` | Launch the embedded Control Dashboard Activity (`/dashboard`) | Zero-Node Activity SPA with live WebSocket & `DASHBOARD_SECRET` auth (requires `MAGPIE_URL` & `UPDATE_SECRET`). |
| `/preview <port>` | Preview any VM localhost web port inside Discord Activity | Reverse-proxied via `/preview/{port}/` with IPv4/IPv6 loopback fallback and `X-Frame-Options` stripping. |
| `/browser [url]` | Open the shared interactive Chromium browser inside Discord Activity | Tabbed screencast canvas + mouse/keyboard control over `/preview/{port}`, persistent `--user-data-dir` profile, and `chrome-devtools-mcp` agent integration. |
| `/permissions [mode]` | Set channel tool approval policy (`ask`, `auto_allow`, `yolo`) | Controls `InteractionBridge` gating for shell and file-mutating tools. |
| `/schedule <time> <action>` | Create scheduled automations synced with Discord Events | Supports one-off and recurring schedules plus Discord Event cancellation sync. |
| `/research <query> [depth]` | Deep web research with `.md` report attachment | Runs multi-step web lookup and posts a downloadable markdown summary. |
| `/crabs <task> [count]` | Launch up to 10 parallel subagent crabs (read-only by default) | Bounded concurrency (5), live per-crab progress updates, SQLite persistence (`crab_runs`), and synthesis. |
| `/compact [focus]` | Summarize older turns into a SQLite `summary` checkpoint | Frees context window tokens while preserving recent turns verbatim. |
| `/context` | Inspect model context window usage and token breakdown | Displays window size, 82% auto-compact threshold, preamble/history tokens, and summary state. |
| `/status` | View current chat session, active model, and directory | Displays live session info, decision model state, and recent `/crabs` runs. |
| `/interrupt` | Stop a currently running agent turn immediately | Calls Sidnorez MCP `interrupt_chat`. |
| `/help` | Display interactive guide and command manual | Ephemeral formatted markdown manual. |

---

## 🎙️ Multimodal Attachments (Images, Voice Notes, STT & OCR)

`sidnorez` includes full end-to-end multimodal attachment handling for images, Discord voice notes, stickers, and files.

### How It Works

1. **Local Disk Caching & Path Injection:**
   - Attachments sent in Discord channels are downloaded and cached on the local host machine under `MEDIA_CACHE_DIR` (default: `./media_cache`).
   - Because Sidnorez agent harnesses (Devin, Codex, Claude Code, etc.) execute directly on the local VM filesystem, the bot provides **absolute local file paths** in the prompt (`Attached images (local files — open them to view): ...`). Agents can inspect, open, and edit files using their native toolsets.

2. **Voice Notes & Audio Transcription (STT):**
   - Discord voice notes (`audio/ogg`, Opus) are automatically transcoded to 16kHz mono PCM WAV via `ffmpeg`.
   - Transcribed through your configured speech-to-text provider (`STT_PROVIDER`):
     - **Cloudflare Workers AI:** Fast, serverless Whisper transcription (`@cf/openai/whisper`) using your Cloudflare account credentials.
     - **OpenAI Whisper:** Direct transcription via OpenAI's audio transcription API (`whisper-1`).
     - **None:** Disables STT and flags voice notes with a fallback annotation.

3. **Images, Stickers & OCR:**
   - Discord stickers are automatically downloaded and processed as images.
   - Text within images is extracted via Optical Character Recognition (`OCR_PROVIDER`):
     - **Cloudflare Vision:** Cloudflare Workers AI vision model (`@cf/llava-hf/llava-1.5-7b-hf`).
     - **Tesseract CLI:** Fast offline local OCR using the `tesseract` binary on the host machine.
     - **None:** Disables OCR text extraction.

4. **Media-Aware Multi-User Chatter Decision:**
   - When users send images or voice notes without an explicit `@mention`, the Cloudflare Clef decision model and conversational heuristic take media presence into account, ensuring the bot attends to user-shared visual and audio context.

5. **Video Handling:**
   - Video files are currently out of scope and skipped safely with an informational log.

### System Requirements
- **ffmpeg:** Required for converting Discord voice notes to WAV for STT. Install via your package manager:
  ```bash
  # Debian / Ubuntu
  sudo apt-get install -y ffmpeg

  # macOS
  brew install ffmpeg
  ```
- **tesseract (Optional):** Required only if using `OCR_PROVIDER=tesseract`:
  ```bash
  # Debian / Ubuntu
  sudo apt-get install -y tesseract-ocr

  # macOS
  brew install tesseract
  ```

### Multimodal Configuration Reference

```env
# Directory to cache downloaded media files
MEDIA_CACHE_DIR=./media_cache

# Maximum file size boundaries (in bytes)
MEDIA_MAX_IMAGE_BYTES=25000000   # 25 MB
MEDIA_MAX_AUDIO_BYTES=25000000   # 25 MB
MEDIA_MAX_FILE_BYTES=50000000    # 50 MB

# Path to ffmpeg executable
FFMPEG_PATH=ffmpeg

# Speech-to-Text (STT) Settings
STT_PROVIDER=groq                # groq | cloudflare | openai | none
STT_MODEL=whisper-large-v3-turbo # whisper-large-v3-turbo, @cf/openai/whisper, or whisper-1
GROQ_API_KEY=                    # required if STT_PROVIDER=groq
OPENAI_API_KEY=                  # required if STT_PROVIDER=openai

# Optical Character Recognition (OCR) Settings
OCR_PROVIDER=cloudflare          # cloudflare | tesseract | none
OCR_MODEL=@cf/llava-hf/llava-1.5-7b-hf
TESSERACT_PATH=tesseract         # path to tesseract binary
```

---

## ⚡ Quick VM Installation (Recommended)

To install `sidnorez` on a Linux VM (Ubuntu, Debian, etc.) or macOS without compiling Rust from source:

```bash
curl -fsSL https://raw.githubusercontent.com/suwupnil/zeron-dc-bot/main/scripts/install.sh | bash
```

### What the installer does:
1. **GitHub Actions Prebuilt Binary:** Automatically detects your architecture (`x86_64` or `aarch64` / `arm64`) and downloads the precompiled binary built by GitHub Actions into `/usr/local/bin/sidnorez`. No Rust toolchain or build dependencies required on the VM.
2. **Terminal Configuration Wizard:** Guides you step-by-step through setting up `.env`:
   - **Mandatory Discord Keys:** Discord Bot Token (`DISCORD_TOKEN`) and Application ID (`APPLICATION_ID`).
   - **Agent Settings:** Default harness (`DEFAULT_HARNESS=rig`), optional default model (`DEFAULT_MODEL`), and default project workspace directory (`DEFAULT_PROJECT_DIR`).
   - **Cloudflare Clef Filter:** Prompts if you would like to enable Cloudflare Clef (`@cf/cloudflare/clef-flash`) for multi-user channels. If yes, it collects your Account ID and API token. If no, the bot automatically uses the built-in conversational heuristic fallback.
   - **Multimodal Media (STT & OCR):** Prompts for optional media handling configurations (Speech-to-Text with Cloudflare Whisper or OpenAI Whisper, and OCR with Cloudflare vision or Tesseract), checks for `ffmpeg`, and configures media caching.
   - **Embedded Activities (/magpie & /terminal):** Prompts for `MAGPIE_URL` and `UPDATE_SECRET` (both required to coordinate launch mode with the Cloudflare Worker).
3. **Automated systemd Service (Linux):** Configures and starts `/etc/systemd/system/sidnorez.service` automatically so your bot runs persistently across reboots.

---

## 🛠️ Manual & Developer Setup

If you prefer building from source or contributing to the codebase:

### Prerequisites

1. **Rust:** Rust 1.85+ (tested and confirmed on Rust 1.99.1).
2. **Sidnorez Engine:** Sidnorez installed and running locally on macOS or Linux.
   - Default binary path: `/Applications/Sidnorez.app/Contents/MacOS/sidnorez` or `sidnorez` in your `$PATH`.
3. **Discord Bot Token:** A Discord application bot from the [Discord Developer Portal](https://discord.com/developers/applications).
4. **ffmpeg (Recommended):** Required for transcoding Discord voice notes to WAV for Speech-to-Text (`sudo apt-get install -y ffmpeg` or `brew install ffmpeg`).
5. **tesseract (Optional):** Required only if using local Tesseract for OCR (`sudo apt-get install -y tesseract-ocr` or `brew install tesseract`).

---

### Step 1: Discord Bot Setup

1. Go to the [Discord Developer Portal](https://discord.com/developers/applications) and create a **New Application**.
2. Navigate to the **Bot** tab:
   - Click **Reset Token** and copy your token.
   - Under **Privileged Gateway Intents**, enable:
     - `Message Content Intent` (required for receiving user prompts)
     - `Server Members Intent` (optional)
3. Navigate to **OAuth2 -> URL Generator**:
   - Scopes: `bot`, `applications.commands`
   - Bot Permissions:
     - `Send Messages`
     - `Send Messages in Threads`
     - `Create Public Threads`
     - `Create Private Threads`
     - `Embed Links`
     - `Attach Files`
     - `Read Message History`
     - `Use Slash Commands`
4. Copy the generated URL and authorize the bot to your Discord server.

---

### Step 2: Configuration

Clone the repository and copy the example environment configuration:

```bash
git clone https://github.com/suwupnil/zeron-dc-bot.git
cd sidnorez
cp .env.example .env
```

Edit `.env` with your values:

```env
# Discord Credentials
DISCORD_TOKEN=your_bot_token_here
APPLICATION_ID=your_application_id_here

# Optional: Specific Guild ID for instantaneous slash command registration during development
GUILD_ID=your_guild_id_here

# Local Sidnorez Daemon (Linux VM or macOS)
ZERON_PATH=sidnorez

# Default Agent Settings
DEFAULT_HARNESS=codex
DEFAULT_MODEL=gpt-6.1-sol
DEFAULT_PROJECT_DIR=/home/ubuntu/projects

# Behavior
AUTO_CREATE_SESSIONS=true
COMMAND_PREFIX=!z
SESSION_STORAGE_PATH=./sessions.json
RUST_LOG=info

# Multimodal & Media Processing
MEDIA_CACHE_DIR=./media_cache
MEDIA_MAX_IMAGE_BYTES=25000000
MEDIA_MAX_AUDIO_BYTES=25000000
MEDIA_MAX_FILE_BYTES=50000000
FFMPEG_PATH=ffmpeg
STT_PROVIDER=cloudflare
STT_MODEL=@cf/openai/whisper
OCR_PROVIDER=cloudflare
OCR_MODEL=@cf/llava-hf/llava-1.5-7b-hf

# Embedded Activities (Required for /magpie, /terminal & /open)
MAGPIE_URL=https://magpie-activity.your-worker.workers.dev
UPDATE_SECRET=your_worker_update_secret

# Native Rust AI OS (v2)
MAGPIE_GATEWAY_URL=http://127.0.0.1:3425/v1
SQLITE_DB_PATH=./sidnorez.db
INTERNAL_HTTP_BIND=127.0.0.1:7690
=your_mcp_auth_token
DASHBOARD_SECRET=your_dashboard_secret
APPROVAL_TIMEOUT_SECS=300
# GITHUB_TOKEN=
# GITHUB_REPO=owner/repo
```

---

### Step 3: Build & Run

Run the bot:

```bash
# Check compilation
cargo check

# Run all unit and integration tests
cargo test

# Launch the bot in release mode
cargo run --release
```

---

### 🖥️ Running on a Linux VM (systemd Service)

To run the bot as a persistent daemon on your Ubuntu / Debian VM:

1. Build the release binary:
```bash
cargo build --release
sudo cp target/release/sidnorez /usr/local/bin/
```

2. Create `/etc/systemd/system/sidnorez.service`:
```ini
[Unit]
Description=Sidnorez Discord Bridge Bot
After=network.target

[Service]
Type=simple
User=ubuntu
WorkingDirectory=/home/ubuntu/sidnorez
EnvironmentFile=/home/ubuntu/sidnorez/.env
ExecStart=/usr/local/bin/sidnorez
Restart=always
RestartSec=5

[Install]
WantedBy=multi-user.target
```

3. Enable and start the service:
```bash
sudo systemctl daemon-reload
sudo systemctl enable --now sidnorez
sudo systemctl status sidnorez
```

---

## 🧪 Testing

The repository includes a comprehensive test suite covering formatting, chunking, session persistence, and live MCP integration:

```bash
# Run all unit and integration tests
cargo test

# Run tests with stdout logging
cargo test -- --nocapture
```

Test suite overview:
- `tests/formatter_test.rs`: Ensures Discord 2000-character boundary splitting preserves open markdown code blocks (` ```lang `) across message chunks.
- `tests/state_test.rs`: Validates session serialization, persistence across SQLite/disk reloads, and directory/model mutation.
- `tests/sidnorez_models_test.rs`: Verifies JSON-RPC 2.0 protocol serialization and deserialization against MCP schemas.
- `tests/db_test.rs`: Verifies SQLite WAL + FTS5 schema migrations, session/message history, `memory_fts`, `skills_fts`, and legacy `sessions.json` migration.
- `tests/mcp_server_test.rs`: Exercises the embedded `rmcp 3.12` `/mcp` Streamable HTTP server, Bearer auth, and `InteractionBridge` gated tools.
- `tests/sidnorez_live_test.rs`: Exercises live MCP initialization, harness discovery, model listing, session creation, side chat branching, and clean archival against the local Sidnorez engine.
- `cloudflare/worker/test/`: Vitest suite for Cloudflare Worker Activity routing (`/magpie`, `/terminal`, `/open` -> `/dashboard`) and WebSocket forwarding.

---

## 🛡️ Security & Privacy

- **Machine-Local Execution:** Agent execution occurs strictly on the local machine hosting Sidnorez.
- **No Remote Code Execution:** The bot forwards Discord user prompts to the local Sidnorez daemon via stdio JSON-RPC.
- **Isolated Side Chats:** Threads operate in their own branching side chat, preventing experimental code or prompt injections from contaminating your main text channel session.

---

## 🙏 Credits & Third-Party Attributions

`sidnorez` builds on and integrates the following open-source projects, tools, and services:

| Component | Project | License | Role in `sidnorez` |
| :--- | :--- | :--- | :--- |
| **Browser Activity UI** | [`steel-dev/steel-browser`](https://github.com/steel-dev/steel-browser) | Apache-2.0 | React Browser UI shell (`src/browser/steel-ui/`) adapted for `/browser` CDP screencast & tab navigation |
| **Browser Automation MCP** | [`ChromeDevTools/chrome-devtools-mcp`](https://github.com/ChromeDevTools/chrome-devtools-mcp) | Apache-2.0 | MCP server giving the agent full control over the shared Chromium instance |
| **Browser Engine** | [Chromium](https://www.chromium.org/) / `chrome-headless-shell` | BSD-3-Clause | Persistent `--user-data-dir` Blink engine driven over CDP |
| **Discord Framework** | [`serenity-rs/serenity`](https://github.com/serenity-rs/serenity) | ISC | Discord Gateway events, Slash Commands, Components V2, and REST API |
| **AI Agent Loop** | [`0xPlaygrounds/rig`](https://github.com/0xPlaygrounds/rig) (`rig-core`, `rig-agent`, `rig-rmcp`) | MIT | Native Rust multi-turn tool-calling agent runtime |
| **MCP SDK** | [`modelcontextprotocol/rust-sdk`](https://github.com/modelcontextprotocol/rust-sdk) (`rmcp`) | MIT / Apache-2.0 | Streamable HTTP `/mcp` server & stdio MCP client |
| **Web & WebSocket Server** | [`tokio-rs/axum`](https://github.com/tokio-rs/axum), [`tokio-rs/tokio`](https://github.com/tokio-rs/tokio), [`snapview/tokio-tungstenite`](https://github.com/snapview/tokio-tungstenite) | MIT | Embedded `/dashboard`, `/preview/{port}`, and `/browser` HTTP/WS plane |
| **Database** | [`rusqlite/rusqlite`](https://github.com/rusqlite/rusqlite) & SQLite FTS5 | MIT / Public Domain | Persistent WAL SQLite store (`sessions`, `messages_fts`, `skills_fts`, `crab_runs`, `scheduled_automations`) |
| **GitHub Integration** | [`XAMPPRocky/octocrab`](https://github.com/XAMPPRocky/octocrab) | MIT / Apache-2.0 | Repository PR, issue, and workflow sync |
| **Web Terminal** | [`xtermjs/xterm.js`](https://github.com/xtermjs/xterm.js) | MIT | Embedded `/terminal` browser terminal UI |
| **Edge Proxy & Multimodal AI** | [Cloudflare Workers](https://workers.cloudflare.com/) & Workers AI (`@cf/cloudflare/clef-flash`, `@cf/openai/whisper`, `@cf/llava-hf/llava-1.5-7b-hf`) | — | Discord Activity reverse proxy, chatter decision model, STT, and OCR |
| **Media & OCR Utilities** | [`FFmpeg`](https://ffmpeg.org/), [`Tesseract OCR`](https://github.com/tesseract-ocr/tesseract), [`Groq`](https://groq.com/) / [`OpenAI`](https://openai.com/) Whisper | LGPL/GPL / Apache-2.0 | Voice-note transcoding, STT, and fallback OCR |

---

## 📄 License

Licensed under the [MIT License](LICENSE). (Vendored `src/browser/steel-ui/` components remain under the Apache-2.0 License from `steel-dev/steel-browser`.)
