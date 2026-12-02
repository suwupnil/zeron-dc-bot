use crate::error::BotResult;
use crate::state::AppState;
use serenity::all::{
    AutocompleteChoice, CommandDataOptionValue, CommandInteraction, CommandOptionType, Context,
    CreateAutocompleteResponse, CreateCommand, CreateCommandOption, CreateInteractionResponse,
    EditInteractionResponse,
};

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let truncated: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() && max_chars >= 3 {
        let head: String = s.chars().take(max_chars - 3).collect();
        format!("{}...", head)
    } else {
        truncated
    }
}

pub fn register() -> CreateCommand {
    CreateCommand::new("model")
        .description("Change the active model or effort level")
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::String,
                "model",
                "Choose a model (optional)",
            )
            .required(false)
            .set_autocomplete(true),
        )
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::String,
                "effort",
                "Thinking level (optional)",
            )
            .required(false)
            .set_autocomplete(true),
        )
}

pub async fn run(ctx: &Context, command: &CommandInteraction, state: &AppState) -> BotResult<()> {
    // Immediately defer ephemeral response
    command.defer_ephemeral(&ctx.http).await?;

    let model_option = command
        .data
        .options
        .iter()
        .find(|opt| opt.name == "model")
        .and_then(|opt| opt.value.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let effort_option = command
        .data
        .options
        .iter()
        .find(|opt| opt.name == "effort")
        .and_then(|opt| opt.value.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let channel_id = command.channel_id.get();

    // Verify session exists and is active (sessions should only be created via /spawn or @tag)
    let existing_session = match state.get_session(channel_id).await {
        Some(s) if !s.is_closed => s,
        _ => {
            let edit = EditInteractionResponse::new().content(
                "❌ No active Sidnorez session found for this channel.\n\
                 Use `/spawn <directory>` to spawn a project session or tag the bot to start a conversation.",
            );
            command.edit_response(&ctx.http, edit).await?;
            return Ok(());
        }
    };

    let harness_name = state.get_preferred_harness().await;

    let resolved_model = match model_option.clone() {
        Some(m) => Some(m),
        None => {
            let session_model = if existing_session.harness == harness_name {
                existing_session
                    .model
                    .as_deref()
                    .map(str::trim)
                    .filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("default"))
                    .map(ToOwned::to_owned)
            } else {
                None
            };
            match session_model {
                Some(m) => Some(m),
                None => state.get_preferred_model_for_harness(&harness_name).await,
            }
        }
    };

    let Some(resolved_model) = resolved_model else {
        let edit = EditInteractionResponse::new().content(
            "❌ No models are available from Magpie right now. Verify Magpie gateway is running.",
        );
        command.edit_response(&ctx.http, edit).await?;
        return Ok(());
    };

    let resolved_effort = match effort_option {
        Some(e) => Some(e),
        None => {
            let session_effort =
                if model_option.is_none() && existing_session.harness == harness_name {
                    existing_session.effort.clone()
                } else {
                    None
                };
            match session_effort {
                Some(e) => Some(e),
                None => state.get_preferred_effort_for_harness(&harness_name).await,
            }
        }
    };

    state
        .set_harness_model_and_effort(
            channel_id,
            &harness_name,
            &resolved_model,
            resolved_effort.as_deref(),
        )
        .await?;

    // Update channel topic to reflect newly selected <model>.<effort>
    let _ = crate::discord::topic::update_channel_topic(ctx, channel_id, state).await;

    let edit = EditInteractionResponse::new().content(format!(
        "-# Model changed to `{}.{}`",
        resolved_model,
        resolved_effort.as_deref().unwrap_or("default")
    ));
    command.edit_response(&ctx.http, edit).await?;

    Ok(())
}

pub async fn autocomplete(
    ctx: &Context,
    autocomplete: &CommandInteraction,
    state: &AppState,
) -> BotResult<()> {
    // Determine which field is currently focused by the user
    let focused_option = autocomplete
        .data
        .options
        .iter()
        .find(|opt| matches!(&opt.value, CommandDataOptionValue::Autocomplete { .. }))
        .or_else(|| {
            autocomplete
                .data
                .options
                .iter()
                .find(|opt| opt.name == "effort" || opt.name == "model")
        });

    let focused_name = focused_option
        .map(|opt| opt.name.as_str())
        .unwrap_or("model");

    let current_input = match focused_option {
        Some(opt) => match &opt.value {
            CommandDataOptionValue::String(s) => s.as_str().to_lowercase(),
            CommandDataOptionValue::Autocomplete { value, .. } => value.to_lowercase(),
            _ => String::new(),
        },
        None => String::new(),
    };

    let channel_id = autocomplete.channel_id.get();
    let session = state.get_session(channel_id).await;
    let harness = state.get_preferred_harness().await;

    let mut choices: Vec<AutocompleteChoice> = Vec::new();

    if focused_name == "model" {
        let pref_model = {
            let prefs = state.preferences.read().await;
            prefs
                .last_model_by_harness
                .get(&harness)
                .cloned()
                .or_else(|| session.as_ref().and_then(|s| s.model.clone()))
        };

        if let Ok(models) = state.router.list_models(&harness).await {
            let mut top_choices = Vec::new();
            let mut other_choices = Vec::new();

            for m in models {
                if m.id.len() > 100 {
                    continue;
                }
                let raw_display = match m.label.as_deref().map(str::trim).filter(|s| !s.is_empty())
                {
                    Some(label) if label != m.id => format!("{} — {}", label, m.id),
                    _ => m.id.clone(),
                };
                let display_name = truncate_chars(&raw_display, 100);
                let desc_matches = m
                    .description
                    .as_deref()
                    .is_some_and(|d| d.to_lowercase().contains(&current_input));

                if current_input.is_empty()
                    || m.id.to_lowercase().contains(&current_input)
                    || display_name.to_lowercase().contains(&current_input)
                    || desc_matches
                {
                    let is_top = pref_model.as_deref() == Some(&m.id);
                    let choice = AutocompleteChoice::new(display_name, m.id);
                    if is_top {
                        top_choices.push(choice);
                    } else {
                        other_choices.push(choice);
                    }
                }
            }

            choices.extend(top_choices);
            choices.extend(other_choices);
        }
    } else if focused_name == "effort" {
        let selected_model = autocomplete
            .data
            .options
            .iter()
            .find(|opt| opt.name == "model")
            .and_then(|opt| match &opt.value {
                CommandDataOptionValue::String(s) if !s.trim().is_empty() => {
                    Some(s.trim().to_string())
                }
                _ => None,
            })
            .or_else(|| session.as_ref().and_then(|s| s.model.clone()));

        let pref_effort = {
            let prefs = state.preferences.read().await;
            prefs
                .last_effort_by_harness
                .get(&harness)
                .cloned()
                .or_else(|| session.as_ref().and_then(|s| s.effort.clone()))
        };

        let mut levels: Vec<String> = Vec::new();

        if let Ok(models) = state.router.list_models(&harness).await {
            if let Some(target_model) = selected_model.as_deref() {
                if let Some(m) = models.iter().find(|m| m.id == target_model) {
                    levels = m.reasoning_levels.clone();
                }
            }
            if levels.is_empty() && !models.is_empty() {
                levels = models[0].reasoning_levels.clone();
            }
        }

        if levels.is_empty() {
            levels = vec![
                "low".to_string(),
                "medium".to_string(),
                "high".to_string(),
                "max".to_string(),
            ];
        }

        let mut top_choices = Vec::new();
        let mut other_choices = Vec::new();

        for lvl in levels {
            if current_input.is_empty() || lvl.to_lowercase().contains(&current_input) {
                let is_top = pref_effort.as_deref() == Some(&lvl);
                let choice = AutocompleteChoice::new(lvl.clone(), lvl);
                if is_top {
                    top_choices.push(choice);
                } else {
                    other_choices.push(choice);
                }
            }
        }

        choices.extend(top_choices);
        choices.extend(other_choices);
    }

    choices.truncate(25);

    let response = CreateAutocompleteResponse::new().set_choices(choices);
    autocomplete
        .create_response(&ctx.http, CreateInteractionResponse::Autocomplete(response))
        .await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_model_command_all_options_optional_and_no_harness() {
        let cmd = register();
        let json = serde_json::to_value(&cmd).unwrap();
        let options = json.get("options").and_then(|o| o.as_array()).unwrap();
        let names: Vec<&str> = options
            .iter()
            .filter_map(|o| o.get("name").and_then(|n| n.as_str()))
            .collect();
        assert_eq!(names, vec!["model", "effort"]);

        for opt in options {
            let required = opt
                .get("required")
                .and_then(|r| r.as_bool())
                .unwrap_or(false);
            assert!(
                !required,
                "Option '{}' should be optional (required=false)",
                opt.get("name").and_then(|n| n.as_str()).unwrap_or("")
            );
        }
    }

    #[test]
    fn test_truncate_chars_respects_limit() {
        let short = "Gemini 3.8 Flash";
        assert_eq!(truncate_chars(short, 100), short);
        let long = "a".repeat(120);
        let out = truncate_chars(&long, 100);
        assert_eq!(out.chars().count(), 100);
        assert!(out.ends_with("..."));
    }
}
