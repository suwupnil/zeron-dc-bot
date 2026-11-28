# `zeron-dc-bot` v2 — Native Rust AI Agent OS Architecture & Implementation Plan

> **Branch:** `feat/v2-native-rust-os`
> **Target Runtime:** Pure native Rust single binary (`zeron-dc-bot`), **Zero Node.js** in the bot core, agent runtime, MCP servers, SQLite/FTS5 memory, or `/open` Activity dashboard. (The edge `cloudflare/worker/src/index.js` reverse proxy remains on Cloudflare Workers.)

---

## 0. Phase 0 Verification Summary

### 0.1 Baseline Repository Audit (from `@verifier`)
- `cargo test --lib --test formatter_test --test state_test --test zeron_models_test`: **58 passed, 0 failed** (46 lib + 4 formatter + 4 state + 4 zeron_models).
- **Pre-existing issues to fix in Phase 1:**
  1. `tests/zeron_live_test.rs:122`: `E0063` missing `terminal_bridge_url` and `terminal_secret` fields in `zeron_dc_bot::Config` struct literal (breaks `cargo check --all-targets` and `cargo clippy --all-targets -- -D warnings`).
  2. `cargo fmt --check`: pre-existing formatting diffs in 11 files (`src/config.rs`, `src/decision.rs`, `src/discord/commands/{effort,magpie,spawn,terminal}.rs`, `src/discord/handler.rs`, `src/media/{mod,ocr,prompt,transcribe}.rs`).

### 0.2 Verified Crate Versions & Dependency Resolution
All target crates were verified via `cargo generate-lockfile` with `rustc 1.100.0` / `cargo 1.100.0` alongside `serenity 0.12.5`, `tokio 1.54.1`, and `reqwest 0.12.28` (364 packages resolved, exit code `0`, zero version/TLS conflicts):

| Crate | Version | Features | Purpose |
| :--- | :--- | :--- | :--- |
| `serenity` | `0.12.5` | `client`, `gateway`, `rustls_backend`, `model`, `cache` | Discord Gateway + REST client |
| `tokio` | `1` (`1.54.1`) | `full` | Async runtime, channels, `oneshot`, processes |
| `reqwest` | `0.12` (`0.12.28`) | `json`, `rustls-tls`, `multipart` | HTTP client (Cloudflare, STT/OCR, Magpie, Worker) |
| `rig-core` | `0.47.1` | `reqwest`, `rustls` | LLM provider wires (OpenAI-compatible `/v1` for Magpie), tools, schemas |
| `rig-agent` | `0.47.1` | `default` (`derive`) | Rig multi-turn agent loop, hooks, streaming, tool server |
| `rig-rmcp` | `0.47.1` | — | Bridges `rmcp` MCP tools/resources as `rig-core` `DynamicTool`s |
| `rmcp` | `3.12.0` | `server`, `macros`, `transport-streamable-http-server`, `transport-async-rw`, `transport-child-process`, `transport-streamable-http-client-reqwest` | Official Rust MCP SDK (embedded HTTP MCP server + child/HTTP MCP clients) |
| `rmcp-macros` | `3.12.0` | — | `#[tool_router]` / `#[tool]` procedural macros |
| `rusqlite` | `0.43.0` | `bundled-full` | Embedded SQLite (`libsqlite3-sys 0.40.0` verified built with `-DSQLITE_ENABLE_FTS5`) |
| `axum` | `0.8.9` | `ws`, `macros` | Embedded HTTP/SSE/WebSocket server for MCP + `/open` Activity |
| `tower-http` | `0.6` (`0.6.11`) | `fs`, `cors`, `trace` | Axum middleware (CORS, tracing) |
| `octocrab` | `0.54.9` | `default` (`rustls`, `rustls-ring`, `follow-redirect`, `retry`, `timeout`) | Native Rust GitHub REST/GraphQL client |
| `schemars` | `1` | — | JSON Schema generation for Rig & `rmcp` tools |
| `tokio-util` | `0.7` (`0.7.20`) | `sync` | `CancellationToken` for `/interrupt` on in-flight Rig turns |
| `uuid` | `1` | `v4` | Correlation IDs for approval/modal `oneshot` requests & turns |

**Why `rusqlite` (`0.43.0`, `bundled-full`) over `sqlx`:**
- Zero compile-time database URL / offline macro cache friction (`sqlx-macros`).
- `libsqlite3-sys 0.40.0` `bundled` compiles SQLite directly into the binary with `-DSQLITE_ENABLE_FTS5` and `WAL` support enabled — zero OS `libsqlite3` runtime dependencies.
- Wrapped in an async `DbStore` (`Arc<std::sync::Mutex<rusqlite::Connection>>` + `tokio::task::spawn_blocking`, or a dedicated single-writer / read-pool actor) for clean non-blocking async access.

### 0.3 `serenity 0.12.5` Inspection: Components V2 & New Modal Field Types
Direct inspection of `~/.cargo/registry/src/.../serenity-0.12.5` established:
1. **`MessageFlags` (`src/model/channel/message.rs:1245`):** Only defines bits up to `IS_VOICE_MESSAGE = 1 << 13`. `IS_COMPONENTS_V2` (`1 << 15 = 32768`) is **not** defined.
2. **Typed Builders (`CreateMessage`, `CreateInteractionResponseMessage`, `CreateModal`):**
   - `CreateMessage::components` (`src/builder/create_message.rs:68`) and `CreateInteractionResponseMessage::components` (`src/builder/create_interaction_response.rs:191`) restrict `components` to `Option<Vec<CreateActionRow>>`, where `CreateActionRow` hardcodes `"type": 1`.
   - `CreateModal` (`src/builder/create_interaction_response.rs:433`) restricts `components` to `Vec<CreateActionRow>` (only `InputText` `type: 4`).
3. **Outbound Raw-JSON Capability (`src/http/client.rs`):**
   - `Http::send_message(&channel_id, files, &map)`, `Http::create_interaction_response(id, token, &map, files)`, `Http::edit_original_interaction_response(token, &map, files)`, and `Http::create_followup_message(token, &map, files)` all accept `&impl serde::Serialize`.
   - **Result:** Sending Components V2 payloads (`flags: 1 << 15 = 32768`, optionally OR'd with `EPHEMERAL = 64`) containing `Container` (`17`), `TextDisplay` (`10`), `Section` (`9`), `Separator` (`14`), `MediaGallery` (`12`), `File` (`13`), and nested `ActionRow` (`1`) with `Button` (`2`) / `StringSelect` (`3`) works directly through `ctx.http` using typed serde structs in `src/discord/components_v2.rs`.
4. **Inbound Gateway Deserialization Behavior:**
   - **Components V2 messages & button/select clicks (`ComponentInteraction`):** `Message::components` uses `deserialize_components` (`src/model/utils.rs:485`), which **skips** top-level components with `type != 1` instead of failing. Therefore, clicking a `Button` (`2`) or `StringSelect` (`3`) inside a Components V2 message arrives cleanly via `EventHandler::interaction_create(Interaction::Component(...))`.
   - **New Modal Field Types (`Label` `18`, `FileUpload` `19`, `StringSelect` `3` in modals, `RadioGroup` `21`, `CheckboxGroup` `22`, `Checkbox` `23`):**
     - `ModalInteractionData` (`src/model/application/modal_interaction.rs:226`) uses `pub components: Vec<ActionRow>` **without** `deserialize_components`, and `ActionRowComponent::deserialize` errors on `ComponentType::Unknown(i)`.
     - Furthermore, Discord's `Label` (`type: 18`) modal submit payload nests the submitted child under singular `"component": {...}` rather than `"components": [...]`, so `serenity 0.12.5` drops the `"component"` payload during `WsClient::recv_json` -> `GatewayEvent::deserialize` (before `RawEventHandler` runs).
   - **v2 Design Decision for Modals & Rich Inputs:**
     - **Gateway Modal Path:** Standard text/form modals use `ActionRow` (`type: 1`) + `InputText` (`type: 4`), which `serenity 0.12.5` handles 100% natively.
     - **Rich Select / Multi-Choice / Approval UX:** Use **Components V2 (`IS_COMPONENTS_V2`)** `Container` cards with `StringSelect` / `UserSelect` / `ChannelSelect` / `Button` components (100% native `ComponentInteraction` over Gateway).
     - **Full Type 18/19/21/22/23 Modal Support (Optional HTTP Interactions Route):** Expose `POST /api/discord/interactions` on the embedded `axum` server (proxied via Cloudflare Worker with Ed25519 signature verification) to receive unstripped raw JSON `INTERACTION_CREATE` payloads when an application enables an HTTP Interactions Endpoint URL, OR defer Type 18/19 Gateway deserialization until upgrading to `serenity` 0.13+ (`next`).

### 0.4 Magpie Gateway & Preserved Interfaces (from `@magpie-probe`)
- **Magpie Gateway (`yetone/magpie`):**
  - Local Go daemon discovered via `<config_dir>/gateway.json` (e.g. `{"addr":"127.0.0.1:3425"}`), `MAGPIE_GATEWAY_URL` / `MAGPIE_ADDR`, or default `http://127.0.0.1:3425`.
  - **Endpoints:** `GET /v1/models` (returns `id`, `display_name`, `magpie_label`, `reasoning`, `reasoning_levels`, `supported_reasoning_levels`, `context_length`, `tool_call`, etc.), `POST /v1/chat/completions`, `/v1/responses`, `/v1/messages`, `/v1/magpie/{quotas,accounts,usage,route,statusline,trace,mcp}`.
  - **Auth:** Unauthenticated on loopback `127.0.0.1`; optional `Authorization: Bearer <MAGPIE_GATEWAY_KEY>` for remote gateways. Caller metadata headers: `x-magpie-work-dir`, `x-magpie-session`, `x-magpie-effort`, `x-magpie-caller-agent`, `x-magpie-caller-via`.
  - **Plugin architecture:** Magpie's CLI harnesses are native Go; its Bun plugin host (`magpie-bun`) only runs JS provider/auth/middleware hooks. `zeron-dc-bot` v2 integrates with Magpie purely via its OpenAI-compatible HTTP `/v1` API (via `rig-core`) without spawning Node.js or Bun.
- **Strictly Preserved Subsystems & Env Vars:**
  - `src/config.rs`: Every existing env var (`DISCORD_TOKEN`, `APPLICATION_ID`, `GUILD_ID`, `ZERON_PATH`, `DEFAULT_HARNESS`, `DEFAULT_MODEL`, `DEFAULT_PROJECT_DIR`, `AUTO_CREATE_SESSIONS`, `COMMAND_PREFIX`, `SESSION_STORAGE_PATH`, `CLOUDFLARE_*`, `MAGPIE_URL`, `UPDATE_SECRET`, `TERMINAL_BRIDGE_URL`, `TERMINAL_SECRET`, `MEDIA_*`, `FFMPEG_PATH`, `STT_*`, `GROQ_API_KEY`, `OPENAI_API_KEY`, `OCR_*`, `TESSERACT_PATH`).
  - `src/media/*`: Attachment caching (`MEDIA_CACHE_DIR/<channel_id>/<message_id>/<sanitized>`), sticker retrieval, video rejection warning, `ffmpeg` 16kHz mono WAV + `groq`/`cloudflare`/`openai`/`none` STT, `cloudflare`/`tesseract`/`none` OCR + OAuth refresh, `build_zeron_prompt` local path formatting.
  - `src/decision.rs`: `DecisionClient` (`@cf/cloudflare/clef-flash` `noul` evaluation + OAuth refresh + `fallback_heuristic_with_media`).
  - `src/discord/formatter.rs`: `MessageChunker::split_message(..., 1950)` code-fence-safe chunker.
  - `src/discord/topic.rs`: `<harness>/<model>.<effort>` topic sync + filesystem skill/MCP discovery.
  - `src/discord/handler.rs` session rules: No auto-spawn on channel creation; `/spawn <dir>` (`SessionOrigin::Spawn`, enables side-chat threads and `-# ` reasoning); `@mention` (`SessionOrigin::Tag`, archived casual session); command gate blocking unlinked channels (except `spawn|resume|help|magpie|terminal|launch|open`).
  - `cloudflare/worker/src/index.js`: Preserved edge proxy; extended to support `mode = "dashboard"` and `/dashboard/*` routing to the embedded `axum` server.

---

## 1. Target Module Layout (`src/`)

```text
src/
├── main.rs                      # Entrypoint: config, DbStore + JSON migration, Axum+MCP server,
│                                #   BackendRouter (Rig + Zeron), GitHub sync, Serenity gateway
├── lib.rs                       # Crate exports
├── config.rs                    # Preserved env vars + additive v2 env vars
├── error.rs                     # BotError / BotResult (adds Db, Rig, Mcp, Http, GitHub variants)
├── state.rs                     # AppState: Config, DbStore, BackendRouter, InteractionBridge,
│                                #   DecisionClient, GitHubClient, in-memory cache backed by SQLite
├── decision.rs                  # Preserved Cloudflare Clef-Flash + heuristic gate
├── media/                       # Preserved multimodal attachment, STT, OCR, prompt builder
│   ├── mod.rs
│   ├── transcribe.rs
│   ├── ocr.rs
│   └── prompt.rs
├── db/                          # NEW: SQLite + FTS5 persistence layer (rusqlite 0.43 bundled-full)
│   ├── mod.rs                   # DbStore connection manager, WAL pragmas, migrations, JSON->SQLite import
│   ├── schema.rs                # DDL for sessions, preferences, messages, memory_fts, skills_fts,
│   │                            #   tool_approvals, github_sync_state
│   ├── sessions.rs              # Session & preference CRUD
│   ├── history.rs               # Conversation transcript persistence & handoff extraction
│   ├── memory.rs                # FTS5 BM25 search/upsert/delete for long-term & project memory
│   └── skills.rs                # Indexed SKILL.md catalog + per-channel enabled state
├── agent/                       # NEW: Unified AgentBackend abstraction + native Rig OS runtime
│   ├── mod.rs                   # AgentBackend trait, SessionSpec, AgentEvent, AgentTurnOutput
│   ├── router.rs                # BackendRouter dispatching between RigNativeBackend & ZeronMcpBackend
│   ├── magpie.rs                # Magpie /v1/models discovery, gateway.json reader, header/effort mapping
│   ├── rig_backend.rs           # RigNativeBackend (rig-core + rig-agent + rig-rmcp + Magpie OpenAI wire)
│   └── tools/                   # Native Rust workspace tools for Rig (gated by InteractionBridge)
│       ├── mod.rs
│       ├── fs.rs                # Safe path-scoped read_file, write_file, edit_file, list_dir, grep
│       ├── shell.rs             # Subprocess command execution with timeout & approval gate
│       └── memory_tools.rs      # memory_search, memory_save, skill_read tools backed by DbStore
├── zeron/                       # Preserved Zeron MCP stdio client + AgentBackend adapter
│   ├── mod.rs
│   ├── client.rs                # Preserved JSON-RPC 2.0 stdio client
│   ├── models.rs                # Preserved MCP serde schemas (unchanged field names)
│   └── backend.rs               # NEW: ZeronMcpBackend impl of AgentBackend
├── mcp_server/                  # NEW: Embedded rmcp 3.12 Streamable HTTP Discord Control MCP server
│   ├── mod.rs                   # Axum mount (/mcp) with bearer auth + StreamableHttpService
│   ├── server.rs                # #[tool_router] DiscordControlServer exposing Discord/Memory tools
│   └── types.rs                 # Schemars input/output structs for MCP tools
├── bridge/                      # NEW: Async oneshot safety & interactive prompt bridge
│   ├── mod.rs                   # InteractionBridge: pending Approval/Modal maps + TTL reaper
│   └── types.rs                 # ApprovalRequest, ApprovalDecision, ModalRequest, ModalSubmission
├── github/                      # NEW: octocrab 0.54.9 GitHub client & sync worker
│   ├── mod.rs                   # GitHubClient wrapper, .git remote auto-discovery, Rig tools
│   └── sync.rs                  # Periodic/on-demand PR, Issue & CI workflow sync into SQLite
├── dashboard/                   # NEW: Embedded Axum HTTP/WS server & pure-Rust /open Activity UI
│   ├── mod.rs                   # Combined Axum router (/mcp, /dashboard, /dashboard/api/*, /dashboard/ws,
│   │                            #   optional /api/discord/interactions, /healthz)
│   ├── api.rs                   # REST endpoints: sessions, transcripts, FTS5 memory, skills,
│   │                            #   pending approvals, GitHub status, Magpie models
│   ├── ws.rs                    # Live EventBus WebSocket broadcast for active agent turns & approvals
│   └── assets.rs                # Embedded single-file HTML/CSS/JS Activity UI (include_str!, zero Node)
└── discord/
    ├── mod.rs
    ├── handler.rs               # Extended: routes Component (Approve/Deny/Select) & Modal interactions
    │                            #   into InteractionBridge; streams AgentEvent progress into Components V2
    ├── formatter.rs             # Preserved 1950-char chunker + Components V2 text splitter (4000 chars)
    ├── components_v2.rs         # NEW: Typed Components V2 JSON builder (flags: 1<<15, Container, Section,
    │                            #   TextDisplay, Separator, ActionRow, Button, StringSelect) + Http helpers
    ├── topic.rs                 # Preserved <harness>/<model>.<effort> sync + DB skill sync hook
    └── commands/
        ├── mod.rs
        ├── open.rs              # NEW: /open command launching native Rust Dashboard Activity
        ├── memory.rs            # NEW: /memory search|add|forget (FTS5)
        ├── spawn.rs, close.rs, resume.rs, model.rs, effort.rs,
        │   skills.rs, mcp.rs, magpie.rs, terminal.rs, status.rs, interrupt.rs, help.rs
```

---

## 2. Configuration Additions (`src/config.rs`)

All existing environment variables remain intact with identical names and defaults. New optional env vars:

| Env Var | Default | Purpose |
| :--- | :--- | :--- |
| `DEFAULT_BACKEND` | `"auto"` | `"auto"` (use `"rig"` for Magpie/native models, `"zeron"` for Zeron CLI harnesses), `"rig"`, or `"zeron"` |
| `MAGPIE_GATEWAY_URL` | auto-discover `<config_dir>/gateway.json` -> `http://127.0.0.1:3425/v1` | OpenAI-compatible Magpie gateway base URL |
| `MAGPIE_GATEWAY_KEY` | `None` | Optional bearer token for remote Magpie gateways |
| `SQLITE_DB_PATH` | `./zeron.db` | Path to SQLite + FTS5 database file |
| `INTERNAL_HTTP_BIND` | `127.0.0.1:7690` | Bind address for embedded `axum` server (`/mcp` + `/dashboard`) |
| `MCP_AUTH_TOKEN` | generated ephemeral UUID on boot if unset | Bearer token protecting **only** `/mcp` (never exposed to browser/Activity SPA) |
| `DASHBOARD_SECRET` | generated ephemeral UUID on boot if unset | Bearer token injected by Cloudflare Worker on `/dashboard/*` & `/dashboard/ws` (mirroring `TERMINAL_SECRET`) |
| `APPROVAL_TIMEOUT_SECS` | `300` | Timeout before pending Approve/Deny or Modal `oneshot` auto-expires |
| `GITHUB_TOKEN` | `None` | Personal access token / GitHub App token for `octocrab` |
| `GITHUB_REPO` | auto-detect from `DEFAULT_PROJECT_DIR/.git/config` | `owner/repo` slug for GitHub sync |

---

## 3. Core Trait & Backend Design (`src/agent/`)

### 3.1 `AgentBackend` Trait (`src/agent/mod.rs`)
```rust
#[derive(Debug, Clone)]
pub struct SessionSpec {
    pub channel_id: u64,
    pub guild_id: Option<u64>,
    pub title: String,
    pub project_dir: String,
    pub harness: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub origin: SessionOrigin,
    pub parent_chat_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct BackendSessionHandle {
    pub chat_id: String,
    pub backend: String, // "rig" | "zeron"
}

#[derive(Debug, Clone)]
pub enum AgentEvent {
    ReasoningDelta(String),
    TextDelta(String),
    ToolCallStarted { call_id: String, name: String, args_preview: String },
    ToolCallFinished { call_id: String, name: String, ok: bool, summary: String },
    StatusNote(String),
}

#[derive(Debug, Clone, Default)]
pub struct AgentTurnOutput {
    pub reply: String,
    pub reasoning: Option<String>,
    pub tool_calls: Vec<RecordedToolCall>,
}

#[async_trait::async_trait]
pub trait AgentBackend: Send + Sync {
    fn backend_id(&self) -> &str;
    async fn list_harnesses(&self) -> BotResult<Vec<HarnessInfo>>;
    async fn list_models(&self, harness: &str) -> BotResult<Vec<ModelInfo>>;
    async fn create_session(&self, spec: &SessionSpec) -> BotResult<BackendSessionHandle>;
    async fn fork_side_session(
        &self,
        parent: &SessionData,
        title: &str,
    ) -> BotResult<BackendSessionHandle>;
    async fn send_turn(
        &self,
        session: &SessionData,
        prompt: &str,
        event_tx: tokio::sync::mpsc::Sender<AgentEvent>,
    ) -> BotResult<AgentTurnOutput>;
    async fn interrupt(&self, session: &SessionData) -> BotResult<()>;
    async fn archive(&self, session: &SessionData, archived: bool) -> BotResult<()>;
    async fn read_history(
        &self,
        session: &SessionData,
        limit: u32,
    ) -> BotResult<Vec<ChatMessageRecord>>;
}
```

### 3.2 `RigNativeBackend` + Magpie `/v1` Integration
- **Harness ID:** `"rig"` (display name `"Native Rust OS (Magpie)"`, `installed = true`, `signed_in = Some(true)` when Magpie gateway responds to `GET /v1/models`).
- **Model Discovery (`src/agent/magpie.rs`):**
  - Resolves base URL from `MAGPIE_GATEWAY_URL` -> `~/.config/magpie/gateway.json` (`addr`) -> `http://127.0.0.1:3425`.
  - Queries `GET /v1/models` (cached 30s) and maps `data[]` into `Vec<ModelInfo>` (`id`, `label = display_name`, `reasoning_levels = supported_reasoning_levels || reasoning_levels`).
  - Attaches `x-magpie-work-dir`, `x-magpie-session`, `x-magpie-effort`, and `x-magpie-caller-agent: "zeron-dc-bot-v2"` headers on `/v1/chat/completions`.
- **Execution Loop (`src/agent/rig_backend.rs`):**
  - Uses `rig-core::providers::openai` (`OpenAIConfig` / `OpenAI` chat completions wire pointed at Magpie `/v1`) + `rig-agent::AgentBuilder` / `AgentRunner`.
  - Loads last $N$ turns from SQLite `messages` table + top-K relevant FTS5 `memory_fts` entries + enabled `skills` summary into system/context prompt.
  - Attaches:
    1. Native Rust workspace tools (`fs`, `shell`, `memory_search`, `memory_save`, `skill_read`, `github_*`).
    2. `rig-rmcp` dynamic tools connected to the embedded Discord Control MCP server (`/mcp`) and any configured local MCP servers.
  - Tracks active `tokio_util::sync::CancellationToken` per `channel_id` so `/interrupt` cancels in-flight Rig turns immediately.
  - Emits `AgentEvent` updates over `mpsc::Sender` so Discord updates a live Components V2 status card (throttled ~1 edit / 1.2s to respect Discord rate limits) and publishes to `/dashboard/ws`.

### 3.3 `ZeronMcpBackend` (`src/zeron/backend.rs`)
- Preserves `ZeronClient` (`src/zeron/client.rs`) and `src/zeron/models.rs` untouched for full backward compatibility with local `zeron mcp` harnesses (`codex`, `claude-code`, `opencode`, `devin`).
- `BackendRouter` merges `RigNativeBackend` + `ZeronMcpBackend` in `/model` & `/spawn` autocomplete, routes `"rig"` sessions to `RigNativeBackend` and all Zeron harness IDs to `ZeronMcpBackend`, and preserves seamless cross-backend transcript handoff via SQLite `messages`.

---

## 4. SQLite + FTS5 Database Schema (`src/db/schema.rs`)

Initialized on startup with `PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;`.

```sql
CREATE TABLE IF NOT EXISTS schema_migrations (
    version     INTEGER PRIMARY KEY,
    applied_at  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sessions (
    channel_id          INTEGER PRIMARY KEY,
    chat_id             TEXT NOT NULL,
    backend             TEXT NOT NULL DEFAULT 'zeron', -- 'rig' | 'zeron'
    kind                TEXT NOT NULL DEFAULT 'chat',  -- 'chat' | 'side'
    parent_chat_id      TEXT,
    parent_channel_id   INTEGER,
    guild_id            INTEGER,
    title               TEXT NOT NULL,
    project_dir         TEXT NOT NULL DEFAULT '',
    harness             TEXT NOT NULL,
    model               TEXT,
    effort              TEXT,
    origin              TEXT NOT NULL DEFAULT 'spawn', -- 'spawn' | 'tag'
    is_closed           INTEGER NOT NULL DEFAULT 0,
    handoff_context     TEXT,
    created_at          INTEGER NOT NULL,
    last_active_at      INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sessions_chat_id ON sessions(chat_id);

CREATE TABLE IF NOT EXISTS preferences (
    key         TEXT PRIMARY KEY,
    value_json  TEXT NOT NULL,
    updated_at  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS messages (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    channel_id          INTEGER NOT NULL,
    chat_id             TEXT NOT NULL,
    role                TEXT NOT NULL, -- 'user' | 'assistant' | 'system' | 'tool'
    author_name         TEXT,
    content             TEXT NOT NULL,
    reasoning           TEXT,
    tool_calls_json     TEXT,
    attachments_json    TEXT,
    discord_message_id  INTEGER,
    created_at          INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_messages_channel_time ON messages(channel_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_messages_chat_time ON messages(chat_id, created_at DESC);

CREATE TABLE IF NOT EXISTS memory_entries (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    scope       TEXT NOT NULL, -- 'global' | 'guild:<id>' | 'channel:<id>' | 'project:<path>'
    title       TEXT NOT NULL,
    content     TEXT NOT NULL,
    tags        TEXT NOT NULL DEFAULT '',
    source      TEXT NOT NULL DEFAULT 'user', -- 'user' | 'agent' | 'auto'
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);

CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(
    title,
    content,
    tags,
    content='memory_entries',
    content_rowid='id',
    tokenize='porter unicode61'
);

CREATE TRIGGER IF NOT EXISTS memory_entries_ai AFTER INSERT ON memory_entries BEGIN
    INSERT INTO memory_fts(rowid, title, content, tags)
    VALUES (new.id, new.title, new.content, new.tags);
END;
CREATE TRIGGER IF NOT EXISTS memory_entries_ad AFTER DELETE ON memory_entries BEGIN
    INSERT INTO memory_fts(memory_fts, rowid, title, content, tags)
    VALUES ('delete', old.id, old.title, old.content, old.tags);
END;
CREATE TRIGGER IF NOT EXISTS memory_entries_au AFTER UPDATE ON memory_entries BEGIN
    INSERT INTO memory_fts(memory_fts, rowid, title, content, tags)
    VALUES ('delete', old.id, old.title, old.content, old.tags);
    INSERT INTO memory_fts(rowid, title, content, tags)
    VALUES (new.id, new.title, new.content, new.tags);
END;

CREATE TABLE IF NOT EXISTS skills (
    name            TEXT PRIMARY KEY,
    path            TEXT NOT NULL,
    description     TEXT NOT NULL DEFAULT '',
    body_preview    TEXT NOT NULL DEFAULT '',
    source          TEXT NOT NULL DEFAULT 'filesystem', -- 'builtin' | 'filesystem'
    updated_at      INTEGER NOT NULL
);

CREATE VIRTUAL TABLE IF NOT EXISTS skills_fts USING fts5(
    name,
    description,
    body_preview,
    content='skills',
    content_rowid='rowid',
    tokenize='porter unicode61'
);

-- Keep skills_fts synchronized; always upsert skills via
-- `INSERT INTO skills (...) VALUES (...) ON CONFLICT(name) DO UPDATE SET ...`
-- (never `INSERT OR REPLACE`, which deletes/reinserts and rotates `rowid`).
CREATE TRIGGER IF NOT EXISTS skills_ai AFTER INSERT ON skills BEGIN
    INSERT INTO skills_fts(rowid, name, description, body_preview)
    VALUES (new.rowid, new.name, new.description, new.body_preview);
END;
CREATE TRIGGER IF NOT EXISTS skills_ad AFTER DELETE ON skills BEGIN
    INSERT INTO skills_fts(skills_fts, rowid, name, description, body_preview)
    VALUES ('delete', old.rowid, old.name, old.description, old.body_preview);
END;
CREATE TRIGGER IF NOT EXISTS skills_au AFTER UPDATE ON skills BEGIN
    INSERT INTO skills_fts(skills_fts, rowid, name, description, body_preview)
    VALUES ('delete', old.rowid, old.name, old.description, old.body_preview);
    INSERT INTO skills_fts(rowid, name, description, body_preview)
    VALUES (new.rowid, new.name, new.description, new.body_preview);
END;

CREATE TABLE IF NOT EXISTS channel_skills (
    channel_id  INTEGER NOT NULL,
    skill_name  TEXT NOT NULL,
    enabled     INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (channel_id, skill_name)
);

CREATE TABLE IF NOT EXISTS tool_approvals (
    request_id      TEXT PRIMARY KEY,
    channel_id      INTEGER NOT NULL,
    user_id         INTEGER,
    kind            TEXT NOT NULL, -- 'approval' | 'modal'
    tool_name       TEXT NOT NULL,
    payload_json    TEXT NOT NULL,
    status          TEXT NOT NULL, -- 'pending' | 'approved' | 'denied' | 'submitted' | 'expired'
    response_json   TEXT,
    created_at      INTEGER NOT NULL,
    resolved_at     INTEGER
);

CREATE TABLE IF NOT EXISTS github_sync_state (
    repo            TEXT NOT NULL,
    kind            TEXT NOT NULL, -- 'pr' | 'issue' | 'workflow'
    external_id     TEXT NOT NULL,
    title           TEXT NOT NULL,
    state           TEXT NOT NULL,
    url             TEXT NOT NULL,
    payload_json    TEXT NOT NULL,
    synced_at       INTEGER NOT NULL,
    PRIMARY KEY (repo, kind, external_id)
);
```

- **Zero-downtime Migration:** On startup, if `sessions` table is empty and `SESSION_STORAGE_PATH` (`./sessions.json`) / `preferences.json` exist, `DbStore::migrate_legacy_json()` imports them transactionally and keeps JSON backups intact.

---

## 5. Embedded `axum` + `rmcp` Discord Control MCP Server & `oneshot` Safety Bridge

### 5.1 Embedded MCP Server (`src/mcp_server/`)
- Built with `rmcp 3.12.0` + `rmcp-macros` (`#[tool_router]`, `#[tool]`) and `StreamableHttpService` mounted on the shared `axum 0.8.9` router at `/mcp` (protected by bearer middleware checking `MCP_AUTH_TOKEN`).
- Exposed MCP tools (usable both by `RigNativeBackend` via `rig-rmcp` and external local agents configured to point at `http://127.0.0.1:7690/mcp`):
  1. `discord_post_card` — Send a Components V2 status/result card (`Container` + `TextDisplay` + optional `ActionRow` buttons) to a bound channel.
  2. `discord_request_approval` — Blockingly ask a Discord user to approve/deny a sensitive action (shell command, destructive write, git push).
  3. `discord_request_input_modal` — Post an interactive prompt button in Discord that opens a modal (or Components V2 select menu) and returns the user's structured input.
  4. `memory_search` / `memory_upsert` — Query or store FTS5 memories scoped to the channel/project/global.
  5. `skills_list` / `skill_load` — Search indexed `SKILL.md` skills and load instructions on demand.

### 5.2 `oneshot` Modal & Approval Safety Bridge (`src/bridge/`)
```text
Agent Tool / MCP Call (e.g. shell_exec or discord_request_approval)
   │
   ▼  1. Create request_id (UUID v4) + tokio::sync::oneshot::channel()
InteractionBridge::register_approval(channel_id, authorized_user_id, summary, ttl)
   │  └─ Inserts (tx, metadata) into tokio::sync::RwLock<HashMap<String, PendingEntry>>
   │  └─ Writes 'pending' row to SQLite tool_approvals
   ▼  2. Posts Components V2 card (flags: 1<<15) via serenity Http::send_message:
         Container { TextDisplay("Approval Required: ..."),
                     ActionRow([Button("Approve", custom_id="v2:approve:<id>"),
                                Button("Deny",    custom_id="v2:deny:<id>")]) }
   │
   ▼  3. Tool task awaits tokio::time::timeout(ttl, rx)
   │
   │  <── Meanwhile in Serenity EventHandler::interaction_create:
   │      Interaction::Component(comp) with custom_id "v2:approve:<id>" or "v2:deny:<id>"
   │      • Authorizes comp.user.id (must match initiator or guild ManageMessages/Admin)
   │      • Pops tx from InteractionBridge, sends ApprovalDecision::Approved/Denied
   │      • Updates Components V2 card (disables buttons, shows "Approved by @user")
   │      • Updates SQLite tool_approvals row
   ▼
Tool resumes with Approved -> executes action, or Denied/Timeout -> aborts safely & edits card.
```

- **Modal Bridge (`v2:modal:<id>`):**
  - Because Discord requires an `Interaction` token to open a Modal (`type: 9`), an agent tool that needs structured user input posts a Components V2 card with an `"Open Form"` button (`custom_id = "v2:open_modal:<id>"`).
  - Clicking `"Open Form"` responds immediately with Discord Modal (`ActionRow` + `InputText` natively, or raw JSON when HTTP Interactions endpoint is active) with `custom_id = "v2:modal_submit:<id>"`.
  - Submitting the modal pops the `oneshot::Sender<ModalSubmission>` in `InteractionBridge`, sends the parsed field map back to the waiting tool, and sends an ephemeral confirmation.
- **Safety Invariants:**
  - Single-use `oneshot` consumption (`remove` on resolve) prevents double-execution races.
  - Background reaper task expires stale entries past `APPROVAL_TIMEOUT_SECS` and removes orphaned buttons.
  - Native `RigNativeBackend` workspace tools classify operations into `Safe` (read, grep, list, memory search) vs `Gated` (shell execution, file write/delete outside scratch, git mutations); `Gated` tools **must** acquire `ApprovalDecision::Approved` before running.

---

## 6. Discord Components V2 Renderer (`src/discord/components_v2.rs`)

- **Flag constant:** `pub const IS_COMPONENTS_V2: u64 = 1 << 15;` (`32768`).
- **Component types serialized cleanly to `serde_json::Value`:**
  - `Type 17` (`Container`, optional `accent_color`, `spoiler`, `components`)
  - `Type 10` (`TextDisplay`, `content` up to 4000 chars)
  - `Type 9` (`Section`, `components` + `accessory` Thumbnail/Button)
  - `Type 14` (`Separator`, `divider`, `spacing`)
  - `Type 1` (`ActionRow`, `components` of `Button` `Type 2` or `StringSelect` `Type 3`)
- **Usage across v2:**
  - Live turn progress cards (reasoning collapsible/subtext `-# `, tool call badges, final formatted response; overflows > 4000 chars cleanly fall back or split via `MessageChunker::split_message(..., 1950)`).
  - `/status`, `/skills`, `/mcp`, `/memory`, and Approve/Deny safety cards.
  - Preserves existing `SessionOrigin::Tag` casual human-like text mode (plain text via `MessageChunker`, no rigid robotic cards in casual tag chat).

---

## 7. `/open` Dashboard Activity + `octocrab` GitHub Sync

### 7.1 `/open` Command & Embedded `axum` Dashboard (`src/discord/commands/open.rs`, `src/dashboard/`)
- `/open` slash command (allowed in any channel, like `/magpie` and `/terminal`):
  - Coordinates launch mode `"dashboard"` with Cloudflare Worker (`POST /__set_launch_mode`) and replies with `CreateInteractionResponse::LaunchActivity` (with Developer Portal setup embed fallback).
- Embedded `axum` routes on `INTERNAL_HTTP_BIND` (`127.0.0.1:7690`), protected by `DASHBOARD_SECRET` (injected server-side by Cloudflare Worker via `Authorization: Bearer <DASHBOARD_SECRET>`, mirroring `/terminal` + `TERMINAL_SECRET` — **never** embedding `MCP_AUTH_TOKEN` or secrets in client HTML/JS):
  - `GET /dashboard` — Serves a zero-Node, self-contained HTML5/CSS/Vanilla-JS Activity SPA via `include_str!`, communicating with Discord's Activity host via a pure vanilla-JS `window.parent.postMessage` RPC/IPC shim (zero `npm`/Node build step or runtime) and calling relative `/dashboard/api/*` + `/dashboard/ws` endpoints through the authenticated Worker proxy.
  - `GET /dashboard/api/overview` — Active sessions, Magpie `/v1/models` & quotas, pending `InteractionBridge` approvals, GitHub sync summary.
  - `GET /dashboard/api/sessions/{channel_id}/messages` — Paginated SQLite transcript history.
  - `GET /dashboard/api/memory?q=...` — Live SQLite FTS5 BM25 search & CRUD.
  - `GET /dashboard/api/skills` — Indexed skills & toggle endpoints.
  - `POST /dashboard/api/approvals/{id}` — Approve/deny pending tool calls from the Activity UI (resolves the exact same `InteractionBridge` `oneshot` and updates the Discord message!).
  - `GET /dashboard/ws` — Axum WebSocket streaming real-time `AgentEvent`s, approval events, and GitHub sync updates.
- **Cloudflare Worker (`cloudflare/worker/src/index.js`) update:**
  - Extend `POST /__set_launch_mode` allowed `mode` values from `['terminal', 'magpie']` to `['terminal', 'magpie', 'dashboard']`, and add `POST /__update_dashboard_origin` + `DASHBOARD_ORIGIN` / `DASHBOARD_SECRET` routing.
  - **Critical WebSocket routing fix (`cloudflare/worker/src/index.js:422`):** Currently `isTerminal` captures **all** WebSocket upgrades (`|| isWebSocket`). Route `isDashboard` (`pathname.startsWith("/dashboard")` or `channel_mode:<id> === "dashboard"`) **before** `isTerminal` so `/dashboard/ws` upgrades route to the bot's embedded `axum` server with `Authorization: Bearer <DASHBOARD_SECRET>` rather than being hijacked by the Terminal Bridge.

### 7.2 `octocrab` GitHub Integration (`src/github/`)
- Uses `octocrab = "0.54.9"` initialized from `GITHUB_TOKEN` (optional unauthenticated fallback for public repos).
- Auto-detects `owner/repo` from `git remote get-url origin` in `DEFAULT_PROJECT_DIR` or session `project_dir` (overridable via `GITHUB_REPO`).
- **Sync worker (`src/github/sync.rs`):** Periodically (and on-demand via `/open` refresh or tool call) fetches open PRs, issues, and recent GitHub Actions workflow runs into `github_sync_state`.
- **Rig tools:** `github_list_prs`, `github_get_pr_diff`, `github_list_issues`, `github_ci_status` (read-only = `Safe`; creating comments/PRs = `Gated` via `InteractionBridge`).

---

## 8. Phased Rollout & Verification Strategy

### Phase 1: Foundation, Hygiene & SQLite/FTS5 Store
- **Scope:**
  - Fix pre-existing `tests/zeron_live_test.rs:122` (`Config` struct fields) and `cargo fmt` baseline.
  - Implement `Default` (or `Config::test_default()`) on `Config` and update `tests/state_test.rs:8` (`make_test_config`) and `tests/zeron_live_test.rs:122` with `..Default::default()` so adding v2 `Config` fields never breaks existing test literals; keep `AppState::new` synchronous/test-safe (`DbStore::open_in_memory()` or auto-open at `config.sqlite_db_path`).
  - Add new crates (`rig-core`, `rig-agent`, `rig-rmcp`, `rmcp`, `rmcp-macros`, `rusqlite`, `axum`, `tower-http`, `octocrab`, `schemars`, `tokio-util`, `uuid`) to `Cargo.toml` and verify clean build.
  - Implement `src/db/*` (migrations, `sessions`, `preferences`, `messages`, `memory_fts`, `skills_fts` with `ON CONFLICT(name) DO UPDATE` + sync triggers, `tool_approvals`, `github_sync_state`, legacy JSON->SQLite migration).
  - Refactor `AppState` (`src/state.rs`) to persist through `DbStore` while preserving all existing public methods and test contracts.
- **Tests:**
  - `tests/db_test.rs`: Schema migrations, WAL mode, JSON->SQLite migration, FTS5 BM25 ranking & trigger consistency on insert/update/delete, skill indexing.
  - Existing `state_test`, `formatter_test`, `zeron_models_test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`.

### Phase 2: `AgentBackend` Trait, `ZeronMcpBackend` & `RigNativeBackend` (Magpie `/v1`)
- **Scope:**
  - Implement `src/agent/mod.rs` (`AgentBackend`), `src/zeron/backend.rs`, `src/agent/magpie.rs`, `src/agent/rig_backend.rs`, `src/agent/router.rs`, and `src/agent/tools/*` (excluding approval gate wiring stubbed cleanly until Phase 3 or wired via trait).
  - Update `/model`, `/spawn`, `/effort`, `/status`, `/interrupt` to route cleanly through `BackendRouter`.
- **Tests:**
  - Mock HTTP server test for Magpie `/v1/models` + `/v1/chat/completions` streaming/tool-calling with `RigNativeBackend`.
  - Unit tests for `BackendRouter` dispatch & SQLite cross-backend handoff.
  - `zeron_models_test` and `zeron_live_test` compile & pass.

### Phase 3: Embedded `axum` + `rmcp` MCP Server, `oneshot` Safety Bridge & Components V2
- **Scope:**
  - Implement `src/bridge/*` (`InteractionBridge` with `oneshot`, authorization checks, TTL reaper).
  - Implement `src/mcp_server/*` (`rmcp 3.12` `StreamableHttpService` mounted on `axum` `/mcp` with bearer auth).
  - Implement `src/discord/components_v2.rs` (`IS_COMPONENTS_V2 = 1 << 15`, `Container`/`TextDisplay`/`Section`/`Separator`/`ActionRow`/`Button`/`StringSelect`) and wire `Component` & `Modal` interaction routing in `src/discord/handler.rs`.
  - Gate destructive native Rig tools (`shell`, `fs` mutations) through `InteractionBridge`.
  - Add `/memory` command.
- **Tests:**
  - Integration test spinning up embedded `axum` `/mcp`, connecting an `rmcp` client, calling `discord_request_approval` while simulating `InteractionBridge::resolve_approval` concurrently, verifying `oneshot` resolution, timeout expiry, and unauthorized-user rejection.
  - Snapshot/serde tests for Components V2 JSON (`flags == 32768`, `type == 17/10/14/9/1/2/3`) and `serenity` `Message` round-trip deserialization (`deserialize_components` safely ignoring `type != 1`).

### Phase 4: `/open` Dashboard Activity & `octocrab` GitHub Sync
- **Scope:**
  - Implement `src/github/*` (`octocrab 0.54.9` client, repo discovery, `github_sync_state` sync worker, Rig GitHub tools).
  - Implement `src/dashboard/*` (`/dashboard` SPA, `/dashboard/api/*`, `/dashboard/ws` live event stream).
  - Implement `src/discord/commands/open.rs` (`/open`) and update `cloudflare/worker/src/index.js` (`mode: "dashboard"` + `/dashboard/*` proxy).
- **Tests:**
  - Axum `oneshot` / `TcpListener` HTTP + WebSocket tests for `/dashboard`, `/dashboard/api/overview`, `/dashboard/api/memory`, `/dashboard/api/approvals/{id}`, and bearer auth rejection (`401`).
  - Mock GitHub API tests for `octocrab` PR/Issue/CI sync into SQLite.
  - Cloudflare Worker JS tests (if present) or syntax/route validation for `mode = "dashboard"`.

### Phase 5: End-to-End Verification, Hardening & Documentation
- **Scope:**
  - Full regression pass across `src/media/*`, `src/decision.rs`, `src/discord/formatter.rs`, `src/discord/topic.rs`, and all slash commands.
  - Update `README.md`, `.env.example`, and `AGENTS.md` to reflect v2 architecture, new env vars, and zero-Node binary deployment (`scripts/install.sh`).
- **Final Gate:**
  - `cargo fmt --check`
  - `cargo clippy --all-targets -- -D warnings`
  - `cargo test` (all unit + integration tests pass; live Zeron/Discord tests gated gracefully when tokens/binary absent)
  - `cargo build --release`
