use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::bridge::ModalField;

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct ListChannelsParams {
    /// Discord Guild (server) ID.
    pub guild_id: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct CreateChannelParams {
    /// Discord Guild (server) ID.
    pub guild_id: u64,
    /// Name of the channel to create (2-100 characters).
    pub name: String,
    /// Channel type: "text", "category", "forum", "voice", or "announcement" (default: "text").
    pub kind: Option<String>,
    /// Optional parent category channel ID.
    pub parent_id: Option<u64>,
    /// Optional channel topic.
    pub topic: Option<String>,
    /// Optional forum tag names (only used when kind is "forum").
    pub forum_tags: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct CreateThreadParams {
    /// Parent Discord channel ID.
    pub channel_id: u64,
    /// Thread name.
    pub name: String,
    /// Auto-archive duration in minutes (60, 1440, 4320, or 10080).
    pub auto_archive_duration: Option<u16>,
    /// Whether to create a private thread (default: false / public thread).
    pub private: Option<bool>,
    /// Optional initial message to post inside the newly created thread.
    pub initial_message: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct SendMessageParams {
    /// Target Discord channel or thread ID.
    pub channel_id: u64,
    /// Message content (automatically split at 1950-char boundaries preserving code fences).
    pub content: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct CardButtonInput {
    /// Button label.
    pub label: String,
    /// Custom ID for interactive buttons (mutually exclusive with `url`).
    pub custom_id: Option<String>,
    /// External URL for link buttons.
    pub url: Option<String>,
    /// Button style: "primary", "secondary", "success", "danger", or "link".
    pub style: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct PostCardParams {
    /// Target Discord channel or thread ID.
    pub channel_id: u64,
    /// Card heading / title.
    pub title: String,
    /// Card markdown body text.
    pub body: String,
    /// Optional 24-bit RGB accent color integer (e.g., 0x3B82F6).
    pub accent_color: Option<u32>,
    /// Optional small subtext footer rendered below the body.
    pub footer: Option<String>,
    /// Optional row of buttons attached below a separator.
    pub buttons: Option<Vec<CardButtonInput>>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct ListRolesParams {
    /// Discord Guild (server) ID.
    pub guild_id: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct ListScheduledEventsParams {
    /// Discord Guild (server) ID.
    pub guild_id: u64,
    /// Whether to include subscriber user counts (default: false).
    pub with_user_counts: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct CreateScheduledEventParams {
    /// Discord Guild (server) ID.
    pub guild_id: u64,
    /// Event name.
    pub name: String,
    /// Optional event description.
    pub description: Option<String>,
    /// Event start time in ISO-8601 / RFC-3339 format (e.g., "2026-12-01T18:00:00Z").
    pub start_time: String,
    /// Optional event end time in ISO-8601 / RFC-3339 format (required for "external" events).
    pub end_time: Option<String>,
    /// External location string (used when entity_type is "external").
    pub location: Option<String>,
    /// Voice or stage channel ID (used when entity_type is "voice" or "stage").
    pub channel_id: Option<u64>,
    /// Event entity type: "external", "voice", or "stage".
    pub entity_type: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct MemorySearchParams {
    /// Search query string (FTS5 BM25 ranked; empty lists recent memories).
    pub query: String,
    /// Optional scope filter (e.g., "global", "channel:123", "project:...").
    pub scope: Option<String>,
    /// Maximum results to return (default: 10).
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct MemoryUpsertParams {
    /// Existing memory ID to update; omit to insert a new memory entry.
    pub id: Option<i64>,
    /// Memory scope (default: "global").
    pub scope: Option<String>,
    /// Memory title.
    pub title: String,
    /// Memory body content.
    pub content: String,
    /// Comma-separated tags (optional).
    pub tags: Option<String>,
    /// Source identifier (default: "mcp").
    pub source: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct SkillsListParams {
    /// Optional FTS5 search query to filter indexed skills.
    pub query: Option<String>,
    /// Maximum number of skills to return (default: 50).
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct SkillLoadParams {
    /// Exact skill name to load.
    pub name: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct ModalFieldInput {
    /// Unique field custom_id returned as the key in submitted values.
    pub custom_id: String,
    /// Human-readable field label shown in the Discord modal.
    pub label: String,
    /// Optional placeholder text.
    pub placeholder: Option<String>,
    /// Whether this field is required (default: true).
    pub required: Option<bool>,
    /// Whether to render a multi-line paragraph input (default: false).
    pub paragraph: Option<bool>,
    /// Minimum character length.
    pub min_length: Option<u16>,
    /// Maximum character length.
    pub max_length: Option<u16>,
    /// Optional prefilled default value.
    pub value: Option<String>,
}

impl From<ModalFieldInput> for ModalField {
    fn from(input: ModalFieldInput) -> Self {
        Self {
            custom_id: input.custom_id,
            label: input.label,
            placeholder: input.placeholder,
            required: input.required.unwrap_or(true),
            paragraph: input.paragraph.unwrap_or(false),
            min_length: input.min_length,
            max_length: input.max_length,
            value: input.value,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct PromptModalParams {
    /// Discord channel ID where the "Open Form" card will be posted.
    pub channel_id: u64,
    /// Modal dialog title.
    pub title: String,
    /// Optional description included in the prompt card.
    pub description: Option<String>,
    /// List of text input fields (1-5 fields).
    pub fields: Vec<ModalFieldInput>,
    /// Optional Discord user ID authorized to submit (defaults to any participant / moderator).
    pub authorized_user_id: Option<u64>,
    /// Optional timeout in seconds (defaults to bridge default TTL).
    pub ttl_secs: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct RequestApprovalParams {
    /// Discord channel ID where the Approve/Deny card will be posted.
    pub channel_id: u64,
    /// Name of the sensitive action or tool requiring approval.
    pub tool_name: String,
    /// Concise human-readable summary of the action.
    pub summary: String,
    /// Optional detailed preview (diff, command, parameters).
    pub details: Option<String>,
    /// Optional Discord user ID authorized to approve/deny (moderators always allowed).
    pub authorized_user_id: Option<u64>,
    /// Optional timeout in seconds (defaults to bridge default TTL).
    pub ttl_secs: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct DeleteChannelParams {
    /// Discord channel ID to delete.
    pub channel_id: u64,
    /// Channel ID to post the approval card in (defaults to `channel_id`).
    pub approval_channel_id: Option<u64>,
    /// Optional audit log reason.
    pub reason: Option<String>,
    /// Optional Discord user ID authorized to approve/deny.
    pub authorized_user_id: Option<u64>,
    /// Optional approval timeout in seconds.
    pub ttl_secs: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct ModifyRoleParams {
    /// Discord Guild (server) ID.
    pub guild_id: u64,
    /// Discord Role ID to modify.
    pub role_id: u64,
    /// Channel ID where the Approve/Deny card will be posted.
    pub approval_channel_id: u64,
    /// Optional new role name.
    pub name: Option<String>,
    /// Optional raw Discord permissions bitmask.
    pub permissions: Option<u64>,
    /// Optional 24-bit RGB role color.
    pub color: Option<u32>,
    /// Optional hoist flag (display separately in member list).
    pub hoist: Option<bool>,
    /// Optional mentionable flag.
    pub mentionable: Option<bool>,
    /// Optional Discord user ID authorized to approve/deny.
    pub authorized_user_id: Option<u64>,
    /// Optional approval timeout in seconds.
    pub ttl_secs: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct KickOrBanMemberParams {
    /// Discord Guild (server) ID.
    pub guild_id: u64,
    /// Target Discord user ID.
    pub user_id: u64,
    /// Channel ID where the Approve/Deny card will be posted.
    pub approval_channel_id: u64,
    /// Moderation action: "kick" or "ban".
    pub action: String,
    /// Number of days of messages to delete when banning (0-7).
    pub delete_message_days: Option<u8>,
    /// Optional audit log reason.
    pub reason: Option<String>,
    /// Optional Discord user ID authorized to approve/deny.
    pub authorized_user_id: Option<u64>,
    /// Optional approval timeout in seconds.
    pub ttl_secs: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct BulkDeleteMessagesParams {
    /// Discord channel ID where messages will be deleted.
    pub channel_id: u64,
    /// Message IDs to delete (1-100 messages).
    pub message_ids: Vec<u64>,
    /// Channel ID to post the approval card in (defaults to `channel_id`).
    pub approval_channel_id: Option<u64>,
    /// Optional reason shown on the approval card.
    pub reason: Option<String>,
    /// Optional Discord user ID authorized to approve/deny.
    pub authorized_user_id: Option<u64>,
    /// Optional approval timeout in seconds.
    pub ttl_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalOutcome {
    pub status: String,
    pub request_id: String,
    pub approved: bool,
    pub resolved_by: Option<u64>,
    pub reason: Option<String>,
}
