# Architecture Log — `zeron-dc-bot` v2

## Phase 1A: Dependency & Foundation Decisions

### `tokio-util` Feature Flag Adjustment
- **Change:** Specified `tokio-util = "0.7"` without `features = ["sync"]` in `Cargo.toml` (adjusted from `PLAN.md` §0.2).
- **Reason:** `tokio-util` `0.7.x` does not define a `sync` Cargo feature (`cargo check` fails with `package zeron-dc-bot depends on tokio-util with feature sync but tokio-util does not have that feature`). The `tokio_util::sync` module (including `CancellationToken`) is unconditionally compiled in `tokio-util 0.7` without needing any feature flag.


## Phase 1B: SQLite + FTS5 Persistence (`DbStore`)

- **Design:** Replaced JSON-only session persistence with `DbStore` (`src/db/mod.rs`) backed by `rusqlite` (`bundled-full`) in WAL mode (`PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;`).
- **Schema (`src/db/schema.rs`):** Versioned migration (`V1_MIGRATION_SQL`) creating `sessions`, `preferences`, `messages`, `memory_entries` + `memory_fts` (FTS5 with `porter unicode61` tokenizer and insert/update/delete triggers), `skills` + `skills_fts`, `channel_skills`, `tool_approvals`, and `github_sync_state`.
- **Legacy Migration:** `AppState::load_sessions` imports existing `./sessions.json` entries into SQLite idempotently via `DbStore`.

## Phase 1C: `InteractionBridge` & Discord Components V2

- **Safety Bridge (`src/bridge/mod.rs`):** `InteractionBridge` manages pending `ApprovalRequest` and `ModalRequest` entries with single-use `tokio::sync::oneshot::Sender` channels, actor authorization (`is_authorized_actor`), and a background TTL reaper (`spawn_reaper`).
- **Components V2 (`src/discord/components_v2.rs`):** Implements Discord `MessageFlags::IS_COMPONENTS_V2` (`1 << 15`), `Container`, `TextDisplay`, `Separator`, `Section`, `ActionRow`, `Button`, and `StringSelect` builders for interactive approval cards and modal triggers.

## Phase 2A & 2B: `AgentBackend`, `RigNativeBackend`, and `BackendRouter`

- **Unified Trait (`src/agent/mod.rs`):** `AgentBackend` abstracts session creation, side-chat forking, streaming turns (`AgentEvent`), interruption, archival, and history retrieval.
- **Native Rust Runtime (`src/agent/rig_backend.rs`):** `RigNativeBackend` uses `rig-core` / `rig-agent` (`0.47.1`) and `MagpieClient` (`src/agent/magpie.rs`) targeting Magpie's OpenAI-compatible `/v1` gateway (`MAGPIE_GATEWAY_URL`).
- **Workspace & Memory Tools (`src/agent/tools/`):** Native `ReadFileTool`, `ListDirTool`, `GrepTool`, `WriteFileTool`, `EditFileTool`, `ShellExecTool` (gated by `ApprovalHook` + `InteractionBridge`), `MemorySearchTool`, `MemorySaveTool`, and `SkillReadTool`.
- **Routing (`src/agent/router.rs` & `src/zeron/backend.rs`):** `BackendRouter` dispatches `"rig"` harnesses to `RigNativeBackend` and all other harnesses to `ZeronMcpBackend` (wrapping `ZeronClient`).

## Phase 3: Embedded `rmcp 3.12` Discord Control MCP Server

- **Transport & Auth (`src/mcp_server/mod.rs`):** Mounts `rmcp` `StreamableHttpService` at `/mcp` on the internal `axum` server, protected by `Authorization: Bearer <MCP_AUTH_TOKEN>`.
- **Tools (`src/mcp_server/server.rs`):** `DiscordControlServer` exposes guild/channel/thread/role/event management, Components V2 messaging, FTS5 memory/skill tools, interactive `discord_ask_modal` forms, and `[GATED]` destructive operations (`discord_delete_channel`, `discord_modify_role`, `discord_moderate_member`, `discord_bulk_delete_messages`) enforced through `InteractionBridge` + `discord_request_approval`.

## Phase 4A & 4B: `octocrab` GitHub Sync, `/dashboard` Activity SPA, `/open` & `/memory`

- **GitHub Sync (`src/github/`):** `GitHubClient` (`octocrab`) syncs PRs, issues, and workflow runs into `github_sync_state` (`sync_repo_to_db`) and optionally syncs repository activity into Discord categories/channels/forums (`sync_repo_to_discord`), with a 300s background ticker in `src/main.rs`.
- **Embedded Dashboard (`src/dashboard/`):** Zero-Node `axum` SPA served at `/dashboard` (`src/dashboard/index.html`) with Bearer-authenticated REST endpoints (`/dashboard/api/*` using `DASHBOARD_SECRET`) and live WebSocket streaming (`/dashboard/ws`).
- **Slash Commands & Worker (`src/discord/commands/open.rs`, `src/discord/commands/memory.rs`, `cloudflare/worker/`):** Added `/open` (Discord Embedded Activity launching `/dashboard`) and `/memory` (FTS5 search/add/forget), and updated the Cloudflare Worker to route `/dashboard/*` and WebSocket upgrades cleanly.
