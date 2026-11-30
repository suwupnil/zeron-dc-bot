use serde::{Deserialize, Serialize};
use serenity::http::Http;
use serenity::model::channel::Message;
use serenity::model::id::{ChannelId, InteractionId, MessageId};

use crate::bridge::{ApprovalDecision, ApprovalRequest, ModalRequest};
use crate::error::BotResult;

/// Discord `MessageFlags::IS_COMPONENTS_V2` (`1 << 15 = 32768`), not yet exposed by `serenity 0.12.5`.
pub const IS_COMPONENTS_V2: u64 = 1 << 15;

/// Discord `MessageFlags::EPHEMERAL` (`1 << 6 = 64`).
pub const EPHEMERAL: u64 = 1 << 6;

pub const TYPE_ACTION_ROW: u8 = 1;
pub const TYPE_BUTTON: u8 = 2;
pub const TYPE_STRING_SELECT: u8 = 3;
pub const TYPE_SECTION: u8 = 9;
pub const TYPE_TEXT_DISPLAY: u8 = 10;
pub const TYPE_SEPARATOR: u8 = 14;
pub const TYPE_CONTAINER: u8 = 17;

/// Discord Button styles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ButtonStyle {
    Primary = 1,
    Secondary = 2,
    Success = 3,
    Danger = 4,
    Link = 5,
}

/// Discord Components V2 `Separator` spacing sizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SeparatorSpacing {
    Small = 1,
    Large = 2,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PartialEmojiV2 {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub animated: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SelectOptionV2 {
    pub label: String,
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emoji: Option<PartialEmojiV2>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<bool>,
}

impl SelectOptionV2 {
    pub fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            description: None,
            emoji: None,
            default: None,
        }
    }

    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn default_selected(mut self, default: bool) -> Self {
        self.default = Some(default);
        self
    }
}

/// Discord `Button` component (`type: 2`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Button {
    #[serde(rename = "type")]
    pub kind: u8,
    pub style: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emoji: Option<PartialEmojiV2>,
}

impl Button {
    pub fn new(style: ButtonStyle, custom_id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            kind: TYPE_BUTTON,
            style: style as u8,
            label: Some(label.into()),
            custom_id: Some(custom_id.into()),
            url: None,
            disabled: None,
            emoji: None,
        }
    }

    pub fn link(url: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            kind: TYPE_BUTTON,
            style: ButtonStyle::Link as u8,
            label: Some(label.into()),
            custom_id: None,
            url: Some(url.into()),
            disabled: None,
            emoji: None,
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = Some(disabled);
        self
    }

    pub fn emoji(mut self, emoji: PartialEmojiV2) -> Self {
        self.emoji = Some(emoji);
        self
    }
}

/// Discord `StringSelect` component (`type: 3`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StringSelect {
    #[serde(rename = "type")]
    pub kind: u8,
    pub custom_id: String,
    pub options: Vec<SelectOptionV2>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_values: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_values: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
}

impl StringSelect {
    pub fn new(custom_id: impl Into<String>, options: Vec<SelectOptionV2>) -> Self {
        Self {
            kind: TYPE_STRING_SELECT,
            custom_id: custom_id.into(),
            options,
            placeholder: None,
            min_values: None,
            max_values: None,
            disabled: None,
        }
    }

    pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    pub fn min_values(mut self, min_values: u8) -> Self {
        self.min_values = Some(min_values);
        self
    }

    pub fn max_values(mut self, max_values: u8) -> Self {
        self.max_values = Some(max_values);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = Some(disabled);
        self
    }
}

/// Discord `ActionRow` component (`type: 1`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActionRow {
    #[serde(rename = "type")]
    pub kind: u8,
    pub components: Vec<ComponentV2>,
}

impl ActionRow {
    pub fn new(components: Vec<ComponentV2>) -> Self {
        Self {
            kind: TYPE_ACTION_ROW,
            components,
        }
    }
}

/// Discord `TextDisplay` component (`type: 10`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TextDisplay {
    #[serde(rename = "type")]
    pub kind: u8,
    pub content: String,
}

impl TextDisplay {
    pub fn new(content: impl Into<String>) -> Self {
        Self {
            kind: TYPE_TEXT_DISPLAY,
            content: content.into(),
        }
    }
}

/// Discord `Separator` component (`type: 14`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Separator {
    #[serde(rename = "type")]
    pub kind: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub divider: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spacing: Option<u8>,
}

impl Separator {
    pub fn new(divider: bool, spacing: SeparatorSpacing) -> Self {
        Self {
            kind: TYPE_SEPARATOR,
            divider: Some(divider),
            spacing: Some(spacing as u8),
        }
    }

    pub fn divider() -> Self {
        Self::new(true, SeparatorSpacing::Small)
    }
}

/// Discord `Section` component (`type: 9`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Section {
    #[serde(rename = "type")]
    pub kind: u8,
    pub components: Vec<ComponentV2>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accessory: Option<Box<ComponentV2>>,
}

impl Section {
    pub fn new(components: Vec<ComponentV2>) -> Self {
        Self {
            kind: TYPE_SECTION,
            components,
            accessory: None,
        }
    }

    pub fn accessory(mut self, accessory: ComponentV2) -> Self {
        self.accessory = Some(Box::new(accessory));
        self
    }
}

/// Discord `Container` component (`type: 17`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Container {
    #[serde(rename = "type")]
    pub kind: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spoiler: Option<bool>,
    pub components: Vec<ComponentV2>,
}

impl Container {
    pub fn new(components: Vec<ComponentV2>) -> Self {
        Self {
            kind: TYPE_CONTAINER,
            accent_color: None,
            spoiler: None,
            components,
        }
    }

    pub fn accent_color(mut self, accent_color: u32) -> Self {
        self.accent_color = Some(accent_color);
        self
    }

    pub fn spoiler(mut self, spoiler: bool) -> Self {
        self.spoiler = Some(spoiler);
        self
    }
}

/// Typed Discord Components V2 AST node.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum ComponentV2 {
    Container(Container),
    TextDisplay(TextDisplay),
    Section(Section),
    Separator(Separator),
    ActionRow(ActionRow),
    Button(Button),
    StringSelect(StringSelect),
}

impl From<Container> for ComponentV2 {
    fn from(value: Container) -> Self {
        Self::Container(value)
    }
}

impl From<TextDisplay> for ComponentV2 {
    fn from(value: TextDisplay) -> Self {
        Self::TextDisplay(value)
    }
}

impl From<Section> for ComponentV2 {
    fn from(value: Section) -> Self {
        Self::Section(value)
    }
}

impl From<Separator> for ComponentV2 {
    fn from(value: Separator) -> Self {
        Self::Separator(value)
    }
}

impl From<ActionRow> for ComponentV2 {
    fn from(value: ActionRow) -> Self {
        Self::ActionRow(value)
    }
}

impl From<Button> for ComponentV2 {
    fn from(value: Button) -> Self {
        Self::Button(value)
    }
}

impl From<StringSelect> for ComponentV2 {
    fn from(value: StringSelect) -> Self {
        Self::StringSelect(value)
    }
}

/// Top-level message / interaction-data payload with `IS_COMPONENTS_V2`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ComponentsV2Payload {
    pub flags: u64,
    pub components: Vec<ComponentV2>,
}

impl ComponentsV2Payload {
    pub fn new(components: Vec<ComponentV2>) -> Self {
        Self {
            flags: IS_COMPONENTS_V2,
            components,
        }
    }

    /// Mark this payload as ephemeral (`IS_COMPONENTS_V2 | EPHEMERAL`).
    pub fn ephemeral(mut self) -> Self {
        self.flags |= EPHEMERAL;
        self
    }
}

#[derive(Serialize)]
struct InteractionCallbackPayload<'a> {
    #[serde(rename = "type")]
    kind: u8,
    data: &'a ComponentsV2Payload,
}

/// Send a Components V2 message directly via `serenity::http::Http`.
pub async fn send_v2_message(
    http: &Http,
    channel_id: ChannelId,
    payload: &ComponentsV2Payload,
) -> BotResult<Message> {
    let msg = http.send_message(channel_id, Vec::new(), payload).await?;
    Ok(msg)
}

/// Edit an existing Components V2 message via `serenity::http::Http`.
pub async fn edit_v2_message(
    http: &Http,
    channel_id: ChannelId,
    message_id: MessageId,
    payload: &ComponentsV2Payload,
) -> BotResult<Message> {
    let msg = http
        .edit_message(channel_id, message_id, payload, Vec::new())
        .await?;
    Ok(msg)
}

/// Send an initial Components V2 interaction response (`CHANNEL_MESSAGE_WITH_SOURCE`, type 4).
pub async fn respond_v2_interaction(
    http: &Http,
    interaction_id: InteractionId,
    interaction_token: &str,
    payload: &ComponentsV2Payload,
) -> BotResult<()> {
    let body = InteractionCallbackPayload {
        kind: 4,
        data: payload,
    };
    http.create_interaction_response(interaction_id, interaction_token, &body, Vec::new())
        .await?;
    Ok(())
}

/// Update the message a component interaction is attached to (`UPDATE_MESSAGE`, type 7).
pub async fn update_v2_interaction(
    http: &Http,
    interaction_id: InteractionId,
    interaction_token: &str,
    payload: &ComponentsV2Payload,
) -> BotResult<()> {
    let body = InteractionCallbackPayload {
        kind: 7,
        data: payload,
    };
    http.create_interaction_response(interaction_id, interaction_token, &body, Vec::new())
        .await?;
    Ok(())
}

/// Edit the original deferred interaction response with a Components V2 payload.
pub async fn edit_v2_interaction_response(
    http: &Http,
    interaction_token: &str,
    payload: &ComponentsV2Payload,
) -> BotResult<Message> {
    let msg = http
        .edit_original_interaction_response(interaction_token, payload, Vec::new())
        .await?;
    Ok(msg)
}

/// Send a followup Components V2 message for an interaction.
pub async fn followup_v2_interaction(
    http: &Http,
    interaction_token: &str,
    payload: &ComponentsV2Payload,
) -> BotResult<Message> {
    let msg = http
        .create_followup_message(interaction_token, payload, Vec::new())
        .await?;
    Ok(msg)
}

/// Build an Approve / Deny Components V2 card for a gated `ApprovalRequest`.
///
/// When `decision` is `Some(_)`, the buttons are disabled and the card reflects
/// the final outcome (`Approved`, `Denied`, or `TimedOut`).
pub fn build_approval_card(
    req: &ApprovalRequest,
    decision: Option<&ApprovalDecision>,
) -> ComponentsV2Payload {
    let (accent, status_line, disabled) = match decision {
        None => {
            let target = req
                .authorized_user_id
                .map(|uid| format!("Waiting for <@{uid}>"))
                .unwrap_or_else(|| "Waiting for approval".to_string());
            (0xF59E0B, target, false)
        }
        Some(ApprovalDecision::Approved { resolved_by }) => {
            (0x10B981, format!("Approved by <@{resolved_by}>"), true)
        }
        Some(ApprovalDecision::Denied {
            resolved_by,
            reason,
        }) => {
            let line = match reason {
                Some(r) if !r.is_empty() => format!("Denied by <@{resolved_by}>: {r}"),
                _ => format!("Denied by <@{resolved_by}>"),
            };
            (0xEF4444, line, true)
        }
        Some(ApprovalDecision::TimedOut) => (0x6B7280, "Approval timed out".to_string(), true),
    };

    let mut body = format!(
        "### Approval Required: `{}`\n{}\n-# {}",
        req.tool_name, req.summary, status_line
    );
    if let Some(details) = req.details.as_deref().filter(|d| !d.trim().is_empty()) {
        body.push_str(&format!("\n```\n{}\n```", details.trim()));
    }

    let approve_btn = Button::new(
        ButtonStyle::Success,
        format!("v2:approve:{}", req.id),
        "Approve",
    )
    .disabled(disabled);
    let deny_btn =
        Button::new(ButtonStyle::Danger, format!("v2:deny:{}", req.id), "Deny").disabled(disabled);

    let container = Container::new(vec![
        TextDisplay::new(body).into(),
        Separator::divider().into(),
        ActionRow::new(vec![approve_btn.into(), deny_btn.into()]).into(),
    ])
    .accent_color(accent);

    ComponentsV2Payload::new(vec![container.into()])
}

/// Build an `"Open Form"` Components V2 trigger card for a `ModalRequest`.
pub fn build_modal_trigger_card(
    req: &ModalRequest,
    submitted_by: Option<u64>,
    timed_out: bool,
) -> ComponentsV2Payload {
    let (accent, status_line, disabled) = if let Some(uid) = submitted_by {
        (0x10B981, format!("Submitted by <@{uid}>"), true)
    } else if timed_out {
        (0x6B7280, "Input request timed out".to_string(), true)
    } else {
        let target = req
            .authorized_user_id
            .map(|uid| format!("Waiting for <@{uid}>"))
            .unwrap_or_else(|| "Click Open Form to respond".to_string());
        (0x3B82F6, target, false)
    };

    let field_names: Vec<&str> = req.fields.iter().map(|f| f.label.as_str()).collect();
    let fields_summary = if field_names.is_empty() {
        String::new()
    } else {
        format!("\nFields: {}", field_names.join(", "))
    };

    let body = format!(
        "### Input Requested: {}{}\n-# {}",
        req.title, fields_summary, status_line
    );

    let open_btn = Button::new(
        ButtonStyle::Primary,
        format!("v2:open_modal:{}", req.id),
        "Open Form",
    )
    .disabled(disabled);

    let container = Container::new(vec![
        TextDisplay::new(body).into(),
        Separator::divider().into(),
        ActionRow::new(vec![open_btn.into()]).into(),
    ])
    .accent_color(accent);

    ComponentsV2Payload::new(vec![container.into()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_flags_constants() {
        assert_eq!(IS_COMPONENTS_V2, 32768);
        assert_eq!(EPHEMERAL, 64);
    }

    #[test]
    fn test_component_types_json_snapshot() {
        let payload = ComponentsV2Payload::new(vec![Container::new(vec![
            Section::new(vec![TextDisplay::new("Header").into()])
                .accessory(Button::link("https://example.com", "Docs").into())
                .into(),
            Separator::new(true, SeparatorSpacing::Large).into(),
            ActionRow::new(vec![StringSelect::new(
                "v2:select:1",
                vec![SelectOptionV2::new("Option A", "a").description("First")],
            )
            .placeholder("Choose one")
            .into()])
            .into(),
        ])
        .accent_color(0x3B82F6)
        .into()])
        .ephemeral();

        let json = serde_json::to_value(&payload).expect("serialize payload");
        assert_eq!(json["flags"], 32768 | 64);

        let container = &json["components"][0];
        assert_eq!(container["type"], 17);
        assert_eq!(container["accent_color"], 0x3B82F6);
        assert!(container.get("spoiler").is_none());

        let section = &container["components"][0];
        assert_eq!(section["type"], 9);
        assert_eq!(section["components"][0]["type"], 10);
        assert_eq!(section["components"][0]["content"], "Header");
        assert_eq!(section["accessory"]["type"], 2);
        assert_eq!(section["accessory"]["style"], 5);

        let separator = &container["components"][1];
        assert_eq!(separator["type"], 14);
        assert_eq!(separator["divider"], true);
        assert_eq!(separator["spacing"], 2);

        let row = &container["components"][2];
        assert_eq!(row["type"], 1);
        assert_eq!(row["components"][0]["type"], 3);
        assert_eq!(row["components"][0]["custom_id"], "v2:select:1");
        assert_eq!(row["components"][0]["options"][0]["value"], "a");
    }

    #[test]
    fn test_approval_card_pending_and_resolved_snapshots() {
        let req = ApprovalRequest {
            id: "req-123".to_string(),
            channel_id: 10,
            authorized_user_id: Some(42),
            tool_name: "shell_exec".to_string(),
            summary: "Run cargo test".to_string(),
            details: Some("cargo test --lib".to_string()),
            message_id: None,
            created_at_ms: 0,
            expires_at_ms: 1000,
        };

        let pending_json = serde_json::to_value(build_approval_card(&req, None)).unwrap();
        assert_eq!(pending_json["flags"], 32768);
        assert_eq!(pending_json["components"][0]["type"], 17);
        assert_eq!(pending_json["components"][0]["accent_color"], 0xF59E0B);
        let row = &pending_json["components"][0]["components"][2];
        assert_eq!(row["type"], 1);
        assert_eq!(row["components"][0]["custom_id"], "v2:approve:req-123");
        assert_eq!(row["components"][0]["disabled"], false);
        assert_eq!(row["components"][1]["custom_id"], "v2:deny:req-123");
        assert_eq!(row["components"][1]["disabled"], false);

        let approved = ApprovalDecision::Approved { resolved_by: 42 };
        let approved_json =
            serde_json::to_value(build_approval_card(&req, Some(&approved))).unwrap();
        assert_eq!(approved_json["components"][0]["accent_color"], 0x10B981);
        assert_eq!(
            approved_json["components"][0]["components"][2]["components"][0]["disabled"],
            true
        );
        assert!(approved_json["components"][0]["components"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Approved by <@42>"));
    }

    #[test]
    fn test_modal_trigger_card_pending_and_submitted_snapshots() {
        let req = ModalRequest {
            id: "mod-456".to_string(),
            channel_id: 10,
            authorized_user_id: Some(77),
            title: "Release Notes".to_string(),
            fields: vec![crate::bridge::ModalField::short("version", "Version")],
            message_id: None,
            created_at_ms: 0,
            expires_at_ms: 1000,
        };

        let pending = serde_json::to_value(build_modal_trigger_card(&req, None, false)).unwrap();
        assert_eq!(pending["flags"], 32768);
        let btn = &pending["components"][0]["components"][2]["components"][0];
        assert_eq!(btn["custom_id"], "v2:open_modal:mod-456");
        assert_eq!(btn["disabled"], false);

        let submitted =
            serde_json::to_value(build_modal_trigger_card(&req, Some(77), false)).unwrap();
        assert_eq!(submitted["components"][0]["accent_color"], 0x10B981);
        assert_eq!(
            submitted["components"][0]["components"][2]["components"][0]["disabled"],
            true
        );
    }

    #[test]
    fn test_serenity_message_roundtrip_deserialization() {
        let req = ApprovalRequest {
            id: "roundtrip-1".to_string(),
            channel_id: 123456,
            authorized_user_id: Some(99),
            tool_name: "fs_write".to_string(),
            summary: "Update README.md".to_string(),
            details: None,
            message_id: None,
            created_at_ms: 0,
            expires_at_ms: 1000,
        };
        let payload = build_approval_card(&req, None);
        let components_val = serde_json::to_value(&payload.components).unwrap();

        let msg_json = serde_json::json!({
            "id": "111222333444555666",
            "channel_id": "123456",
            "author": {
                "id": "999888777666555444",
                "username": "sidnorez-bot",
                "discriminator": "0000",
                "bot": true
            },
            "content": "",
            "timestamp": "2026-01-01T00:00:00.000000+00:00",
            "edited_timestamp": null,
            "tts": false,
            "mention_everyone": false,
            "mentions": [],
            "mention_roles": [],
            "attachments": [],
            "embeds": [],
            "pinned": false,
            "type": 0,
            "flags": payload.flags,
            "components": components_val
        });

        let msg: Message = serde_json::from_value(msg_json)
            .expect("serenity 0.12.5 Message must deserialize Components V2 payload cleanly");
        // serenity 0.12.5 MessageFlags only defines bits up to 1 << 13 and truncates
        // unknown bits like IS_COMPONENTS_V2 (1 << 15), while deserialize_components
        // skips top-level type != 1 (Container type 17) instead of failing deserialization.
        assert!(msg.flags.is_some());
        assert!(msg.components.is_empty());
    }
}
