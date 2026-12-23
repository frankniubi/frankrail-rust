//! Error types for `frankrail-net`.

use std::fmt;

#[derive(Debug)]
pub enum NetError {
    Io(std::io::Error),
    Json(serde_json::Error),
    Protocol(String),
    Compression(String),
    Anvil(String),
    SnapshotNotFound(String),
    Disconnected,
    Timeout(String),
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Json(e) => write!(f, "JSON codec error: {e}"),
            Self::Protocol(msg) => write!(f, "protocol error: {msg}"),
            Self::Compression(msg) => write!(f, "compression error: {msg}"),
            Self::Anvil(msg) => write!(f, "anvil/NBT error: {msg}"),
            Self::SnapshotNotFound(id) => write!(f, "snapshot not found: {id}"),
            Self::Disconnected => write!(f, "connection closed"),
            Self::Timeout(msg) => write!(f, "timeout: {msg}"),
        }
    }
}

impl std::error::Error for NetError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Json(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for NetError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<serde_json::Error> for NetError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

pub type Result<T> = std::result::Result<T, NetError>;
