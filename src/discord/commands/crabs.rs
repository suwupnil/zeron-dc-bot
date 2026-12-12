use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serenity::all::{
    CommandInteraction, CommandOptionType, Context, CreateCommand, CreateCommandOption,
    CreateMessage, EditInteractionResponse,
};
use tokio::sync::{mpsc, Semaphore};
use uuid::Uuid;

use crate::agent::AgentEvent;
use crate::db::crabs::{CrabRunRecord, CrabSubtaskState};
use crate::discord::formatter::MessageChunker;
use crate::error::BotResult;
use crate::state::AppState;

const DEFAULT_CRAB_CONCURRENCY: usize = 5;
const CRAB_TIMEOUT_SECS: u64 = 180;

#[derive(Debug, Deserialize)]
struct DecomposedCrab {
    name: String,
    prompt: String,
}

pub fn register() -> CreateCommand {
    CreateCommand::new("crabs")
        .description("Launch parallel read-only subagent crabs to research or analyze a task")
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::String,
                "task",
                "Goal or question to decompose across parallel subagents",
            )
            .required(true),
        )
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::Integer,
                "count",
                "Maximum number of crabs to spawn (2-10, default 5)",
            )
            .min_int_value(2)
            .max_int_value(10)
            .required(false),
        )
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::Boolean,
                "allow_writes",
                "Allow write/shell tools inside crabs (default false = read-only)",
            )
            .required(false),
        )
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

async fn decompose_task_with_magpie(
    state: &AppState,
    model_id: &str,
    task: &str,
    max_crabs: usize,
) -> Vec<DecomposedCrab> {
    let base_url = state
        .config
        .magpie_gateway_url
        .trim_end_matches('/')
        .to_string();
    let url = format!("{}/chat/completions", base_url);
    let system_prompt = format!(
        "Break the user's task into 2 to {max_crabs} independent, non-overlapping subagent workstreams. \
         Return ONLY a valid JSON array of objects with keys `name` (2-4 words) and `prompt` (clear standalone instructions). \
         No markdown fences or extra commentary."
    );

    let mut req = state
        .http_client
        .post(url)
        .timeout(Duration::from_secs(25))
        .json(&serde_json::json!({
            "model": model_id,
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": task }
            ],
            "temperature": 0.2,
            "max_tokens": 1200
        }));
    if let Some(ref key) = state.config.magpie_gateway_key {
        req = req.bearer_auth(key);
    }

    if let Ok(resp) = req.send().await {
        if resp.status().is_success() {
            if let Ok(json) = resp.json::<serde_json::Value>().await {
                if let Some(raw) = json["choices"][0]["message"]["content"].as_str() {
                    let cleaned = raw
                        .trim()
                        .trim_start_matches("```json")
                        .trim_start_matches("```")
                        .trim_end_matches("```")
                        .trim();
                    if let Ok(parsed) = serde_json::from_str::<Vec<DecomposedCrab>>(cleaned) {
                        let filtered: Vec<DecomposedCrab> = parsed
                            .into_iter()
                            .filter(|c| !c.name.trim().is_empty() && !c.prompt.trim().is_empty())
                            .take(max_crabs)
                            .collect();
                        if !filtered.is_empty() {
                            return filtered;
                        }
                    }
                }
            }
        }
    }

    vec![
        DecomposedCrab {
            name: "Structure & Files".to_string(),
            prompt: format!(
                "Investigate the relevant files, modules, and architecture for: {task}"
            ),
        },
        DecomposedCrab {
            name: "Details & Risks".to_string(),
            prompt: format!(
                "Inspect implementation details, edge cases, and references for: {task}"
            ),
        },
    ]
}

async fn synthesize_results_with_magpie(
    state: &AppState,
    model_id: &str,
    task: &str,
    outputs: &[(usize, String, Result<String, String>)],
) -> String {
    let mut joined = String::new();
    for (idx, name, res) in outputs {
        match res {
            Ok(text) => joined.push_str(&format!(
                "### Crab {} ({}) [OK]\n{}\n\n",
                idx + 1,
                name,
                text
            )),
            Err(err) => joined.push_str(&format!(
                "### Crab {} ({}) [FAILED]\n{}\n\n",
                idx + 1,
                name,
                err
            )),
        }
    }

    let base_url = state
        .config
        .magpie_gateway_url
        .trim_end_matches('/')
        .to_string();
    let url = format!("{}/chat/completions", base_url);
    let system_prompt = "Synthesize the parallel subagent findings into one clear, accurate, concise Discord response. \
         Highlight concrete findings, cite file paths/symbols returned by the crabs, and note any failed crabs transparently. \
         Do not use markdown pipe tables.";
    let user_msg = format!("Original Task: {task}\n\nSubagent Findings:\n{joined}");

    let mut req = state
        .http_client
        .post(url)
        .timeout(Duration::from_secs(40))
        .json(&serde_json::json!({
            "model": model_id,
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_msg }
            ],
            "temperature": 0.2,
            "max_tokens": 1800
        }));
    if let Some(ref key) = state.config.magpie_gateway_key {
        req = req.bearer_auth(key);
    }

    if let Ok(resp) = req.send().await {
        if resp.status().is_success() {
            if let Ok(json) = resp.json::<serde_json::Value>().await {
                if let Some(content) = json["choices"][0]["message"]["content"].as_str() {
                    let trimmed = content.trim();
                    if !trimmed.is_empty() {
                        return trimmed.to_string();
                    }
                }
            }
        }
    }

    joined
}

fn render_crab_board(run_id: &str, task: &str, states: &[CrabSubtaskState]) -> String {
    let done = states.iter().filter(|s| s.status == "done").count();
    let failed = states.iter().filter(|s| s.status == "failed").count();
    let mut lines = Vec::with_capacity(states.len() + 3);
    lines.push(format!(
        "🦀 **Crab Swarm** (`{}`) — {}/{} finished ({} failed)",
        &run_id[..8.min(run_id.len())],
        done + failed,
        states.len(),
        failed
    ));
    let task_preview: String = task.chars().take(120).collect();
    lines.push(format!("-# Task: {}", task_preview.replace('\n', " ")));
    for s in states {
        let icon = match s.status.as_str() {
            "queued" => "⏳",
            "running" => "🦀",
            "done" => "✅",
            "failed" => "❌",
            _ => "•",
        };
        let detail: String = s.summary.chars().take(90).collect();
        lines.push(format!(
            "{} **#{} {}** — `{}`{}",
            icon,
            s.index + 1,
            s.name,
            s.status,
            if detail.is_empty() {
                String::new()
            } else {
                format!(" ({})", detail.replace('\n', " "))
            }
        ));
    }
    lines.join("\n")
}

pub async fn run(ctx: &Context, command: &CommandInteraction, state: &AppState) -> BotResult<()> {
    command.defer(&ctx.http).await?;
    let channel_id = command.channel_id.get();

    let Some(session) = state.get_session(channel_id).await else {
        command
            .edit_response(
                &ctx.http,
                EditInteractionResponse::new().content(
                    "❌ No active session in this channel. Use `/spawn` or `@mention` first.",
                ),
            )
            .await?;
        return Ok(());
    };

    let task = command
        .data
        .options
        .iter()
        .find(|o| o.name == "task")
        .and_then(|o| o.value.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("")
        .to_string();
    if task.is_empty() {
        command
            .edit_response(
                &ctx.http,
                EditInteractionResponse::new().content("❌ `task` cannot be empty."),
            )
            .await?;
        return Ok(());
    }

    let max_crabs = command
        .data
        .options
        .iter()
        .find(|o| o.name == "count")
        .and_then(|o| o.value.as_i64())
        .map(|n| n.clamp(2, 10) as usize)
        .unwrap_or(5);
    let allow_writes = command
        .data
        .options
        .iter()
        .find(|o| o.name == "allow_writes")
        .and_then(|o| o.value.as_bool())
        .unwrap_or(false);

    let model_id = session
        .model
        .clone()
        .or_else(|| state.config.default_model.clone())
        .unwrap_or_else(|| "default".to_string());

    command
        .edit_response(
            &ctx.http,
            EditInteractionResponse::new()
                .content("🦀 Decomposing task into parallel crab workstreams..."),
        )
        .await?;

    let subtasks = decompose_task_with_magpie(state, &model_id, &task, max_crabs).await;
    let run_id = format!("crab-{}", Uuid::new_v4());
    let created_at = now_epoch_secs();

    let initial_states: Vec<CrabSubtaskState> = subtasks
        .iter()
        .enumerate()
        .map(|(i, s)| CrabSubtaskState {
            index: i,
            name: s.name.clone(),
            status: "queued".to_string(),
            summary: "waiting for slot".to_string(),
        })
        .collect();

    let shared_states = Arc::new(Mutex::new(initial_states.clone()));
    let _ = state
        .db
        .upsert_crab_run(&CrabRunRecord {
            id: run_id.clone(),
            channel_id,
            parent_chat_id: session.chat_id.clone(),
            task: task.clone(),
            status: "running".to_string(),
            subtasks_json: serde_json::to_string(&initial_states).unwrap_or_default(),
            created_at,
            completed_at: None,
        })
        .await;

    let board_text = render_crab_board(&run_id, &task, &initial_states);
    let _ = command
        .edit_response(
            &ctx.http,
            EditInteractionResponse::new().content(board_text),
        )
        .await;

    // Periodic progress updater while crabs execute.
    let progress_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let progress_done_flag = Arc::clone(&progress_done);
    let progress_states = Arc::clone(&shared_states);
    let progress_http = Arc::clone(&ctx.http);
    let progress_cmd = command.clone();
    let progress_run_id = run_id.clone();
    let progress_task = task.clone();
    let progress_handle = tokio::spawn(async move {
        let mut last_rendered = String::new();
        while !progress_done_flag.load(std::sync::atomic::Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let snapshot = progress_states
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let rendered = render_crab_board(&progress_run_id, &progress_task, &snapshot);
            if rendered != last_rendered {
                let clipped: String = rendered.chars().take(1950).collect();
                let _ = progress_cmd
                    .edit_response(
                        &progress_http,
                        EditInteractionResponse::new().content(clipped),
                    )
                    .await;
                last_rendered = rendered;
            }
        }
    });

    let semaphore = Arc::new(Semaphore::new(DEFAULT_CRAB_CONCURRENCY));
    let mut handles = Vec::with_capacity(subtasks.len());
    for (idx, sub) in subtasks.into_iter().enumerate() {
        let sem = Arc::clone(&semaphore);
        let router = state.router.clone();
        let sess = session.clone();
        let states_ref = Arc::clone(&shared_states);
        let parent_task = task.clone();
        handles.push(tokio::spawn(async move {
            let _permit = sem.acquire_owned().await;
            if let Ok(mut g) = states_ref.lock() {
                if let Some(item) = g.get_mut(idx) {
                    item.status = "running".to_string();
                    item.summary = "starting...".to_string();
                }
            }

            let (ev_tx, mut ev_rx) = mpsc::channel::<AgentEvent>(64);
            let ev_states = Arc::clone(&states_ref);
            let ev_task = tokio::spawn(async move {
                while let Some(ev) = ev_rx.recv().await {
                    let note = match ev {
                        AgentEvent::ToolCallStarted { name, .. } => Some(format!("running {name}")),
                        AgentEvent::StatusNote(s) => Some(s),
                        _ => None,
                    };
                    if let Some(note) = note {
                        if let Ok(mut g) = ev_states.lock() {
                            if let Some(item) = g.get_mut(idx) {
                                item.summary = note;
                            }
                        }
                    }
                }
            });

            let crab_prompt = format!(
                "You are Crab #{} ('{}') in a parallel research swarm.\n\
                 Overall goal: {}\n\
                 Your focused assignment: {}\n\
                 Provide a concise, evidence-backed finding.",
                idx + 1,
                sub.name,
                parent_task,
                sub.prompt
            );

            let res = tokio::time::timeout(
                Duration::from_secs(CRAB_TIMEOUT_SECS),
                router.send_scoped_turn(&sess, &crab_prompt, !allow_writes, ev_tx),
            )
            .await;
            let _ = ev_task.await;

            let outcome = match res {
                Ok(Ok(out)) => {
                    if let Ok(mut g) = states_ref.lock() {
                        if let Some(item) = g.get_mut(idx) {
                            item.status = "done".to_string();
                            item.summary = format!("{} tool call(s)", out.tool_calls.len());
                        }
                    }
                    Ok(out.reply)
                }
                Ok(Err(e)) => {
                    let msg = e.to_string();
                    if let Ok(mut g) = states_ref.lock() {
                        if let Some(item) = g.get_mut(idx) {
                            item.status = "failed".to_string();
                            item.summary = msg.chars().take(80).collect();
                        }
                    }
                    Err(msg)
                }
                Err(_) => {
                    let msg = format!("Timed out after {}s", CRAB_TIMEOUT_SECS);
                    if let Ok(mut g) = states_ref.lock() {
                        if let Some(item) = g.get_mut(idx) {
                            item.status = "failed".to_string();
                            item.summary = msg.clone();
                        }
                    }
                    Err(msg)
                }
            };
            (idx, sub.name, outcome)
        }));
    }

    let mut results = Vec::with_capacity(handles.len());
    for h in handles {
        if let Ok(res) = h.await {
            results.push(res);
        }
    }
    results.sort_by_key(|(idx, _, _)| *idx);

    progress_done.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = progress_handle.await;

    let final_states = shared_states.lock().map(|g| g.clone()).unwrap_or_default();
    let any_failed = final_states.iter().any(|s| s.status == "failed");
    let any_done = final_states.iter().any(|s| s.status == "done");
    let final_status = match (any_done, any_failed) {
        (true, false) => "completed",
        (true, true) => "partial",
        (false, _) => "failed",
    };

    let _ = state
        .db
        .upsert_crab_run(&CrabRunRecord {
            id: run_id.clone(),
            channel_id,
            parent_chat_id: session.chat_id.clone(),
            task: task.clone(),
            status: final_status.to_string(),
            subtasks_json: serde_json::to_string(&final_states).unwrap_or_default(),
            created_at,
            completed_at: Some(now_epoch_secs()),
        })
        .await;

    let final_board = render_crab_board(&run_id, &task, &final_states);
    let clipped_board: String = final_board.chars().take(1950).collect();
    let _ = command
        .edit_response(
            &ctx.http,
            EditInteractionResponse::new().content(clipped_board),
        )
        .await;

    let synthesis = synthesize_results_with_magpie(state, &model_id, &task, &results).await;
    for chunk in MessageChunker::split_message(&synthesis, 2000) {
        let _ = command
            .channel_id
            .send_message(&ctx.http, CreateMessage::new().content(chunk))
            .await;
    }

    Ok(())
}
