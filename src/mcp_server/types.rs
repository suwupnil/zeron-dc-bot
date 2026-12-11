use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use crate::bridge::ModalField;

#[derive(Deserialize)]
#[serde(untagged)]
enum SnowflakeOrInt {
    Str(String),
    Int(u64),
}

impl SnowflakeOrInt {
    fn into_u64<E: serde::de::Error>(self) -> Result<u64, E> {
        match self {
            Self::Str(s) => s
                .trim()
                .parse::<u64>()
                .map_err(|e| E::custom(format!("invalid Discord snowflake '{s}': {e}"))),
            Self::Int(n) => Ok(n),
        }
    }
}

/// Deserializes a Discord snowflake ID from either a string (preferred to avoid JS/LLM
/// float64 precision loss) or an unsigned integer.
pub fn de_snowflake<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    SnowflakeOrInt::deserialize(deserializer)?.into_u64()
}

/// Deserializes an optional Discord snowflake ID from null, string, or integer.
pub fn de_opt_snowflake<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<SnowflakeOrInt>::deserialize(deserializer)?
        .map(SnowflakeOrInt::into_u64)
        .transpose()
}

/// Deserializes a list of Discord snowflake IDs where each element may be a string or integer.
pub fn de_vec_snowflake<'de, D>(deserializer: D) -> Result<Vec<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    Vec::<SnowflakeOrInt>::deserialize(deserializer)?
        .into_iter()
        .map(SnowflakeOrInt::into_u64)
        .collect()
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct ListChannelsParams {
    /// Discord Guild (server) ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub guild_id: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct CreateChannelParams {
    /// Discord Guild (server) ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub guild_id: u64,
    /// Name of the channel to create (2-100 characters).
    pub name: String,
    /// Channel type: "text", "category", "forum", "voice", or "announcement" (default: "text").
    pub kind: Option<String>,
    /// Optional parent category channel ID string.
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub parent_id: Option<u64>,
    /// Optional channel topic.
    pub topic: Option<String>,
    /// Optional forum tag names (only used when kind is "forum").
    pub forum_tags: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct CreateThreadParams {
    /// Parent Discord channel ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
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
    /// Target Discord channel or thread ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub channel_id: u64,
    /// Message content (automatically split at 1950-char boundaries preserving code fences).
    pub content: String,
    /// Optional local file paths (< 20MB each) to attach to the message.
    pub attachment_paths: Option<Vec<String>>,
    /// Optional message ID string to reply to in the channel.
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub reply_to_message_id: Option<u64>,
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
    /// Target Discord channel or thread ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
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
    /// Discord Guild (server) ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub guild_id: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct ListScheduledEventsParams {
    /// Discord Guild (server) ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub guild_id: u64,
    /// Whether to include subscriber user counts (default: false).
    pub with_user_counts: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct CreateScheduledEventParams {
    /// Discord Guild (server) ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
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
    /// Voice or stage channel ID string (used when entity_type is "voice" or "stage").
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub channel_id: Option<u64>,
    /// Event entity type: "external", "voice", or "stage".
    pub entity_type: Option<String>,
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
    /// Discord channel ID string where the "Open Form" card will be posted.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub channel_id: u64,
    /// Modal dialog title.
    pub title: String,
    /// Optional description included in the prompt card.
    pub description: Option<String>,
    /// List of text input fields (1-5 fields).
    pub fields: Vec<ModalFieldInput>,
    /// Optional Discord user ID string authorized to submit (defaults to any participant / moderator).
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub authorized_user_id: Option<u64>,
    /// Optional timeout in seconds (defaults to bridge default TTL).
    pub ttl_secs: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct RequestApprovalParams {
    /// Discord channel ID string where the Approve/Deny card will be posted.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub channel_id: u64,
    /// Name of the sensitive action or tool requiring approval.
    pub tool_name: String,
    /// Concise human-readable summary of the action.
    pub summary: String,
    /// Optional detailed preview (diff, command, parameters).
    pub details: Option<String>,
    /// Optional Discord user ID string authorized to approve/deny (moderators always allowed).
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub authorized_user_id: Option<u64>,
    /// Optional timeout in seconds (defaults to bridge default TTL).
    pub ttl_secs: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct DeleteChannelParams {
    /// Discord channel ID string to delete.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub channel_id: u64,
    /// Channel ID string to post the approval card in (defaults to `channel_id`).
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub approval_channel_id: Option<u64>,
    /// Optional audit log reason.
    pub reason: Option<String>,
    /// Optional Discord user ID string authorized to approve/deny.
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub authorized_user_id: Option<u64>,
    /// Optional approval timeout in seconds.
    pub ttl_secs: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct ModifyRoleParams {
    /// Discord Guild (server) ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub guild_id: u64,
    /// Discord Role ID string to modify.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub role_id: u64,
    /// Channel ID string where the Approve/Deny card will be posted.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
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
    /// Optional Discord user ID string authorized to approve/deny.
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub authorized_user_id: Option<u64>,
    /// Optional approval timeout in seconds.
    pub ttl_secs: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct KickOrBanMemberParams {
    /// Discord Guild (server) ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub guild_id: u64,
    /// Target Discord user ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub user_id: u64,
    /// Channel ID string where the Approve/Deny card will be posted.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub approval_channel_id: u64,
    /// Moderation action: "kick" or "ban".
    pub action: String,
    /// Number of days of messages to delete when banning (0-7).
    pub delete_message_days: Option<u8>,
    /// Optional audit log reason.
    pub reason: Option<String>,
    /// Optional Discord user ID string authorized to approve/deny.
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub authorized_user_id: Option<u64>,
    /// Optional approval timeout in seconds.
    pub ttl_secs: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct BulkDeleteMessagesParams {
    /// Discord channel ID string where messages will be deleted.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub channel_id: u64,
    /// Message ID strings to delete (1-100 messages).
    #[serde(deserialize_with = "de_vec_snowflake")]
    #[schemars(with = "Vec<String>")]
    pub message_ids: Vec<u64>,
    /// Channel ID string to post the approval card in (defaults to `channel_id`).
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub approval_channel_id: Option<u64>,
    /// Optional reason shown on the approval card.
    pub reason: Option<String>,
    /// Optional Discord user ID string authorized to approve/deny.
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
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

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct SendFileParams {
    /// Target Discord channel or thread ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub channel_id: u64,
    /// Absolute or workspace-relative path to a local file (< 20MB).
    pub file_path: String,
    /// Optional message text / caption sent with the file.
    pub caption: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct SendDmParams {
    /// Target Discord user ID string to DM.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub user_id: u64,
    /// Message content to send in the private DM.
    pub content: String,
    /// Optional local file paths (< 20MB each) to attach.
    pub attachment_paths: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct ReadChannelMessagesParams {
    /// Discord channel or thread ID string to read messages from.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub channel_id: u64,
    /// Number of recent messages to fetch (1-100, default: 25).
    pub limit: Option<u8>,
    /// Optional message ID string to paginate backwards before.
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub before_message_id: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct ReadDmMessagesParams {
    /// Discord user ID string whose DM conversation with the bot should be read.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub user_id: u64,
    /// Number of recent DM messages to fetch (1-100, default: 25).
    pub limit: Option<u8>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct GetServerOverviewParams {
    /// Discord Guild (server) ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub guild_id: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct GetChannelInfoParams {
    /// Discord channel or thread ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub channel_id: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct ListMembersParams {
    /// Discord Guild (server) ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub guild_id: u64,
    /// Maximum number of members to return (1-200, default: 100).
    pub limit: Option<u16>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct ListThreadsParams {
    /// Discord Guild (server) ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub guild_id: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct MessageReactionParams {
    /// Discord channel or thread ID string containing the message.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub channel_id: u64,
    /// Target message ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub message_id: u64,
    /// Unicode emoji (e.g. "👍", "🔥") or custom emoji format `name:id` / `<:name:id>`.
    pub emoji: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct EditMessageParams {
    /// Discord channel or thread ID string containing the message.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub channel_id: u64,
    /// Message ID string (must belong to the bot).
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub message_id: u64,
    /// New message content.
    pub content: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct DeleteSingleMessageParams {
    /// Discord channel or thread ID string containing the message.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub channel_id: u64,
    /// Message ID string to delete.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub message_id: u64,
    /// Optional approval channel ID string (if deleting another user's message).
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub approval_channel_id: Option<u64>,
    /// Optional authorized user ID string.
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub authorized_user_id: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct PinMessageParams {
    /// Discord channel or thread ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub channel_id: u64,
    /// Message ID string to pin or unpin.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub message_id: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct MemberRoleParams {
    /// Discord Guild (server) ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub guild_id: u64,
    /// Target Discord user ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub user_id: u64,
    /// Discord Role ID string to assign or remove.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub role_id: u64,
    /// Channel ID string where the Approve/Deny card will be posted.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub approval_channel_id: u64,
    /// Optional reason shown on approval card and audit log.
    pub reason: Option<String>,
    /// Optional Discord user ID string authorized to approve/deny.
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub authorized_user_id: Option<u64>,
    /// Optional approval timeout in seconds.
    pub ttl_secs: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct EditChannelParams {
    /// Discord channel or thread ID string to edit.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub channel_id: u64,
    /// Optional new channel name.
    pub name: Option<String>,
    /// Optional new channel topic (text/announcement/forum channels).
    pub topic: Option<String>,
    /// Optional slowmode delay in seconds (0-21600).
    pub rate_limit_per_user: Option<u16>,
    /// Channel ID string to post the Approve/Deny card in (defaults to `channel_id`).
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub approval_channel_id: Option<u64>,
    /// Optional audit log reason.
    pub reason: Option<String>,
    /// Optional Discord user ID string authorized to approve/deny.
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub authorized_user_id: Option<u64>,
    /// Optional approval timeout in seconds.
    pub ttl_secs: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct UpdateBotNicknameParams {
    /// Discord Guild (server) ID string where the bot's nickname should change.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub guild_id: u64,
    /// New nickname in this server (or empty/null to reset to bot username).
    pub nickname: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct UpdateBotProfileParams {
    /// Channel ID string to post the Approve/Deny confirmation card in.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub approval_channel_id: u64,
    /// Optional new global Discord username for the bot.
    pub username: Option<String>,
    /// Optional local image file path or http(s) URL for the bot's new avatar/PFP.
    pub avatar_path_or_url: Option<String>,
    /// Optional Discord user ID string authorized to approve/deny.
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub authorized_user_id: Option<u64>,
    /// Optional approval timeout in seconds.
    pub ttl_secs: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct OpenLocalhostPreviewParams {
    /// Discord channel ID string to configure preview mode for and post the launcher card in.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub channel_id: u64,
    /// Localhost port on the VM where the web app is listening (1024-65535).
    pub port: u16,
    /// Optional friendly label/title for the web app preview card.
    pub label: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct FindUserParams {
    /// Discord Guild (server) ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub guild_id: u64,
    /// Partial name, username, display name, or nickname to fuzzy-search for.
    pub query: String,
    /// Maximum number of matches to return (1-25, default: 5).
    pub limit: Option<u8>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct UpdateMemberNicknameParams {
    /// Discord Guild (server) ID string.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub guild_id: u64,
    /// Target Discord member user ID string whose server nickname should change.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub user_id: u64,
    /// New server nickname (max 32 chars), or null/empty to clear the nickname.
    pub nickname: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct CreateAutomationParams {
    /// Discord Channel ID string where the scheduled action/reminder will run.
    #[serde(deserialize_with = "de_snowflake")]
    #[schemars(with = "String")]
    pub channel_id: u64,
    /// Optional Discord Guild (server) ID string (needed to create the synced Discord Scheduled Event).
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub guild_id: Option<u64>,
    /// Discord user ID string of the requester (defaults to bot if omitted).
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub creator_user_id: Option<u64>,
    /// When to run (e.g. 'in 10m', 'every 1h', '8am IST', 'everyday at 8:00 AM IST', 'tomorrow', or RFC-3339 timestamp).
    pub time: String,
    /// Optional frequency: 'once', 'hourly', 'daily', 'weekly', or duration like 'every 30m'.
    pub frequency: Option<String>,
    /// Concise title for the Discord Scheduled Event.
    pub title: String,
    /// Natural-language instructions to execute when the schedule triggers (can include `<@user_id>`).
    pub action_prompt: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct ListAutomationsParams {
    /// Optional Discord Channel ID string to filter by.
    #[serde(default, deserialize_with = "de_opt_snowflake")]
    #[schemars(with = "Option<String>")]
    pub channel_id: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct CancelAutomationParams {
    /// Automation ID (UUID string) returned when creating the automation.
    pub automation_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snowflake_deserializes_string_and_int_without_precision_loss() {
        let from_str: UpdateBotNicknameParams =
            serde_json::from_str(r#"{"guild_id":"1568541471093563422","nickname":"sidnorez"}"#)
                .unwrap();
        assert_eq!(from_str.guild_id, 1_568_541_471_093_563_422);

        let from_int: UpdateBotNicknameParams =
            serde_json::from_str(r#"{"guild_id":1568541471093563422,"nickname":null}"#).unwrap();
        assert_eq!(from_int.guild_id, 1_568_541_471_093_563_422);

        let bulk: BulkDeleteMessagesParams = serde_json::from_str(
            r#"{"channel_id":"1568669451505770516","message_ids":["1577745165303550095",1577745091957624885]}"#,
        )
        .unwrap();
        assert_eq!(bulk.channel_id, 1_568_669_451_505_770_516);
        assert_eq!(
            bulk.message_ids,
            vec![1_577_745_165_303_550_095, 1_577_745_091_957_624_885]
        );

        let schema = schemars::schema_for!(UpdateBotNicknameParams);
        let schema_json = serde_json::to_value(&schema).unwrap();
        assert_eq!(
            schema_json["properties"]["guild_id"]["type"],
            serde_json::json!("string")
        );
    }
}
