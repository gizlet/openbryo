pub mod bsa;
pub mod dds;
pub mod esm;
pub mod facegen;
pub mod factions;
pub mod kf;
pub mod lip;
pub mod location;
pub mod lod;
pub mod math;
pub mod nif;

use std::fmt;

/// Error type shared across openbryo format parsers.
#[derive(Debug)]
pub enum FormatError {
    Io(std::io::Error),
    InvalidData(String),
    NotFound(String),
    Unsupported(String),
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::InvalidData(msg) => write!(f, "invalid data: {msg}"),
            Self::NotFound(msg) => write!(f, "not found: {msg}"),
            Self::Unsupported(msg) => write!(f, "unsupported: {msg}"),
        }
    }
}

impl std::error::Error for FormatError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for FormatError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<game_kit_pack::PackError> for FormatError {
    fn from(e: game_kit_pack::PackError) -> Self {
        match e {
            game_kit_pack::PackError::Io(io) => Self::Io(io),
            game_kit_pack::PackError::InvalidData(msg) => Self::InvalidData(msg),
            game_kit_pack::PackError::NotFound(msg) => Self::NotFound(msg),
            game_kit_pack::PackError::Unsupported(msg) => Self::Unsupported(msg),
        }
    }
}

pub type Result<T> = std::result::Result<T, FormatError>;

/// Normalize a Gamebryo VFS path: lowercase, backslashes, strip leading slashes or `data\`.
pub fn normalize_vfs_path(path: &str) -> String {
    let mut s: String = path
        .trim()
        .trim_end_matches('\0')
        .chars()
        .map(|c| match c {
            '/' => '\\',
            other => other.to_ascii_lowercase(),
        })
        .collect();
    while let Some(rest) = s.strip_prefix('\\') {
        s = rest.to_string();
    }
    while let Some(rest) = s.strip_prefix(".\\") {
        s = rest.to_string();
    }
    if let Some(rest) = s.strip_prefix("data\\") {
        s = rest.to_string();
    }
    s
}
