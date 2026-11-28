use thiserror::Error;

#[derive(Error, Debug)]
pub enum BotError {
    #[error("Configuration error: {0}")]
    Config(String),

    #[error("Zeron MCP error: {0}")]
    ZeronMcp(String),

    #[error("Zeron process failed: {0}")]
    ZeronProcess(String),

    #[error("Discord Serenity error: {0}")]
    Discord(Box<serenity::Error>),

    #[error("Session error: {0}")]
    Session(String),

    #[error("Database error: {0}")]
    Db(String),

    #[error("Rig agent error: {0}")]
    Rig(String),

    #[error("MCP server/client error: {0}")]
    Mcp(String),

    #[error("HTTP error: {0}")]
    Http(String),

    #[error("GitHub error: {0}")]
    GitHub(String),

    #[error("Interaction bridge error: {0}")]
    Bridge(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Timeout waiting for Zeron response")]
    Timeout,

    #[error("Other error: {0}")]
    Other(String),
}

impl From<serenity::Error> for BotError {
    fn from(err: serenity::Error) -> Self {
        BotError::Discord(Box::new(err))
    }
}

impl From<rusqlite::Error> for BotError {
    fn from(err: rusqlite::Error) -> Self {
        BotError::Db(err.to_string())
    }
}

impl From<reqwest::Error> for BotError {
    fn from(err: reqwest::Error) -> Self {
        BotError::Http(err.to_string())
    }
}

impl From<octocrab::Error> for BotError {
    fn from(err: octocrab::Error) -> Self {
        BotError::GitHub(err.to_string())
    }
}

pub type BotResult<T> = Result<T, BotError>;
