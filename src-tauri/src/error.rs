use crate::domain::InvalidTransition;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("not found: {0}")]
    NotFound(String),
    #[error(transparent)]
    Transition(#[from] InvalidTransition),
    #[error("capture: {0}")]
    Capture(String),
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("key: {0}")]
    Key(String),
    #[error("data folder: {0}")]
    DataDir(String),
    #[error("database conversion: {0}")]
    Conversion(String),
    #[error("language model: {0}")]
    Model(String),
    /// Other programs cannot read what the request asks for. The text is for the program that asked.
    #[error("{0}")]
    NoAccess(String),
    /// A recording started, so the job stops its work now and goes back to the queue.
    #[error("a recording started")]
    Interrupted,
}

pub type Result<T> = std::result::Result<T, Error>;
