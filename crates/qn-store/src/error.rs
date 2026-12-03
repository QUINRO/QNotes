use std::{fmt, io};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Sqlite(rusqlite::Error),
    Io(io::Error),
    Json(serde_json::Error),
    Model(qn_core::model::ModelError),
    /// Stored data that cannot be decoded. The library is never silently reset when this happens.
    Corrupt(String),
    /// The background writer stopped.
    Closed,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(e) => write!(f, "database error: {e}"),
            Self::Io(e) => write!(f, "file error: {e}"),
            Self::Json(e) => write!(f, "JSON error: {e}"),
            Self::Model(e) => write!(f, "{e}"),
            Self::Corrupt(m) => write!(f, "corrupt data: {m}"),
            Self::Closed => write!(f, "the save thread stopped"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sqlite(e)
    }
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}
impl From<qn_core::model::ModelError> for Error {
    fn from(e: qn_core::model::ModelError) -> Self {
        Self::Model(e)
    }
}

pub fn corrupt<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Corrupt(message.into()))
}
