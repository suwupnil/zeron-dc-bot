use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Current UTC epoch time in milliseconds.
pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Check whether `actor_user_id` is authorized to resolve a pending interaction.
///
/// A user is authorized if:
/// - `is_guild_moderator` is `true` (e.g., guild `ManageMessages` or `Administrator`), OR
/// - `authorized_user_id` is `None` (open to any participant), OR
/// - `authorized_user_id == Some(actor_user_id)`.
pub fn is_authorized_actor(
    authorized_user_id: Option<u64>,
    actor_user_id: u64,
    is_guild_moderator: bool,
) -> bool {
    is_guild_moderator || authorized_user_id.is_none_or(|expected| expected == actor_user_id)
}

/// Resolution outcome for a gated tool approval request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApprovalDecision {
    Approved {
        resolved_by: u64,
    },
    Denied {
        resolved_by: u64,
        reason: Option<String>,
    },
    TimedOut,
}

impl ApprovalDecision {
    /// Returns `true` only when the request was explicitly approved.
    pub fn is_approved(&self) -> bool {
        matches!(self, Self::Approved { .. })
    }
}

/// Metadata for a pending Discord approval card.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub id: String,
    pub channel_id: u64,
    pub authorized_user_id: Option<u64>,
    pub tool_name: String,
    pub summary: String,
    pub details: Option<String>,
    pub message_id: Option<u64>,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
}

/// Definition of a single text input field inside a Discord modal.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModalField {
    pub custom_id: String,
    pub label: String,
    pub placeholder: Option<String>,
    pub required: bool,
    pub paragraph: bool,
    pub min_length: Option<u16>,
    pub max_length: Option<u16>,
    pub value: Option<String>,
}

impl ModalField {
    /// Create a required short-text modal field.
    pub fn short(custom_id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            custom_id: custom_id.into(),
            label: label.into(),
            placeholder: None,
            required: true,
            paragraph: false,
            min_length: None,
            max_length: None,
            value: None,
        }
    }

    /// Create a required paragraph-text modal field.
    pub fn paragraph(custom_id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            custom_id: custom_id.into(),
            label: label.into(),
            placeholder: None,
            required: true,
            paragraph: true,
            min_length: None,
            max_length: None,
            value: None,
        }
    }
}

/// Metadata for a pending Discord modal input request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModalRequest {
    pub id: String,
    pub channel_id: u64,
    pub authorized_user_id: Option<u64>,
    pub title: String,
    pub fields: Vec<ModalField>,
    pub message_id: Option<u64>,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
}

/// Submitted field values from a Discord modal interaction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModalSubmission {
    pub request_id: String,
    pub submitted_by: u64,
    pub values: HashMap<String, String>,
}
