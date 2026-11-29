pub mod agent;
pub mod bridge;
pub mod config;
pub mod dashboard;
pub mod db;
pub mod decision;
pub mod discord;
pub mod error;
pub mod github;
pub mod mcp_server;
pub mod media;
pub mod state;
pub mod test_harness;

pub use config::Config;
pub use db::DbStore;
pub use error::{BotError, BotResult};
pub use media::MediaAttachment;
pub use state::{AppState, SessionData};
