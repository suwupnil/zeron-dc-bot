use axum::routing::get;
use axum::Router;
use serenity::all::GatewayIntents;
use serenity::Client;
use sidnorez::agent::MagpieClient;
use sidnorez::config::Config;
use sidnorez::dashboard::{dashboard_router, DashboardEvent, DashboardState};
use sidnorez::discord::handler::Handler;
use sidnorez::github::sync::sync_repo_to_db;
use sidnorez::mcp_server::{mcp_router_with_server, DiscordControlServer};
use sidnorez::state::AppState;
use std::sync::Arc;
use std::time::Duration;
use tracing::{error, info, warn};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Initialize logging
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    info!("Starting Sidnorez Discord Bridge Bot...");

    // Load configuration
    let config = match Config::from_env() {
        Ok(cfg) => cfg,
        Err(e) => {
            error!("Configuration error: {}", e);
            eprintln!("\n⚠️  Please make sure your .env file is set up with DISCORD_TOKEN.\n");
            return Err(e.into());
        }
    };

    // Initialize state and load persisted sessions
    let state = AppState::new(config.clone());
    if let Err(e) = state.load_sessions().await {
        tracing::warn!("Could not load previous sessions: {}", e);
    }

    let magpie = MagpieClient::from_config(&config);
    match magpie.list_models().await {
        Ok(models) => {
            info!(
                "Connected to Magpie gateway at {} ({} models available)",
                magpie.base_url(),
                models.len()
            );
        }
        Err(e) => {
            warn!(
                "Magpie gateway probe at {} failed (will retry on demand): {}",
                magpie.base_url(),
                e
            );
        }
    }

    // Start background InteractionBridge TTL reaper
    let _reaper_handle = state.bridge.spawn_reaper(Duration::from_secs(30));

    // Start optional background GitHub sync task if a default repo is configured
    if let (Some(github), Some(repo_slug)) = (
        state.github.clone(),
        state
            .github
            .as_ref()
            .and_then(|g| g.default_repo())
            .map(ToOwned::to_owned),
    ) {
        let db = state.db.clone();
        let events_tx = state.dashboard_events.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(300));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                match sync_repo_to_db(&github, &db, &repo_slug).await {
                    Ok(summary) => {
                        let _ = events_tx.send(DashboardEvent::GitHubSynced {
                            repo: summary.repo,
                            prs: summary.prs,
                            issues: summary.issues,
                            workflows: summary.workflows,
                            synced_at: summary.synced_at,
                        });
                    }
                    Err(e) => {
                        warn!("Background GitHub sync failed for {}: {}", repo_slug, e);
                    }
                }
            }
        });
    }

    // Start internal Browser Activity UI server (lazily launches Chromium on /browser or MCP use)
    if let Err(e) = state.browser.start_ui_server().await {
        warn!(
            "Failed to start Browser Activity UI on 127.0.0.1:{}: {}",
            config.browser_ui_port, e
        );
    }

    // Start combined internal Axum HTTP server (/mcp, /dashboard, /healthz)
    let discord_http = Arc::new(serenity::http::Http::new(&config.discord_token));
    let dashboard_state = DashboardState::new(state.clone(), Arc::new(state.bridge.clone()))
        .with_discord_http(discord_http.clone());
    let mcp_server =
        DiscordControlServer::new(discord_http, state.bridge.clone(), state.db.clone())
            .with_worker_config(config.magpie_url.clone(), config.update_secret.clone());
    let mcp_app = mcp_router_with_server(mcp_server, config.mcp_auth_token.clone());
    let internal_app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .merge(mcp_app)
        .merge(dashboard_router(dashboard_state));

    match tokio::net::TcpListener::bind(&config.internal_http_bind).await {
        Ok(listener) => {
            info!(
                "Internal HTTP server (/mcp, /dashboard, /healthz) listening on {}",
                config.internal_http_bind
            );
            tokio::spawn(async move {
                if let Err(e) = axum::serve(listener, internal_app).await {
                    error!("Internal HTTP server error: {}", e);
                }
            });
        }
        Err(e) => {
            error!(
                "Failed to bind internal HTTP server on {}: {}",
                config.internal_http_bind, e
            );
        }
    }

    // Configure Discord Gateway Intents
    let intents = GatewayIntents::GUILDS
        | GatewayIntents::GUILD_MESSAGES
        | GatewayIntents::MESSAGE_CONTENT
        | GatewayIntents::DIRECT_MESSAGES
        | GatewayIntents::GUILD_MESSAGE_TYPING
        | GatewayIntents::DIRECT_MESSAGE_TYPING
        | GatewayIntents::GUILD_SCHEDULED_EVENTS;

    let handler = Handler::new(state.clone());

    let mut client = Client::builder(&config.discord_token, intents)
        .event_handler(handler)
        .await?;

    info!("Starting Discord gateway listener...");

    tokio::select! {
        res = client.start() => {
            if let Err(e) = res {
                error!("Discord client encountered an error: {:?}", e);
            }
        }
        _ = tokio::signal::ctrl_c() => {
            info!("Received shutdown signal (Ctrl+C). Saving sessions and exiting gracefully...");
            let _ = state.save_sessions().await;
        }
    }

    info!("Sidnorez Discord Bridge Bot shutdown complete.");
    Ok(())
}
