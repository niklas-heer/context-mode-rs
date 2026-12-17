//! One error type with a stable code. Every message is one line and names the fix where there is one.

use std::fmt;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Stable error codes. `as_str` is what a tool reply shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Code {
    InvalidArgs,
    UnknownField,
    UnknownTool,
    /// A mandatory rule refused the request.
    Denied,
    NotFound,
    /// Path outside the project.
    Outside,
    /// The project source of the agent is missing.
    NoProject,
    DbGone,
    DbCorrupt,
    /// The store was written by a newer version.
    DbNewer,
    /// No sandbox tier is available.
    NoSandbox,
    NoRuntime,
    Timeout,
    Cancelled,
    Fetch,
    Io,
    Internal,
}

impl Code {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArgs => "INVALID_ARGS",
            Self::UnknownField => "UNKNOWN_FIELD",
            Self::UnknownTool => "UNKNOWN_TOOL",
            Self::Denied => "DENIED",
            Self::NotFound => "NOT_FOUND",
            Self::Outside => "OUTSIDE_PROJECT",
            Self::NoProject => "NO_PROJECT",
            Self::DbGone => "DB_GONE",
            Self::DbCorrupt => "DB_CORRUPT",
            Self::DbNewer => "DB_NEWER",
            Self::NoSandbox => "NO_SANDBOX",
            Self::NoRuntime => "NO_RUNTIME",
            Self::Timeout => "TIMEOUT",
            Self::Cancelled => "CANCELLED",
            Self::Fetch => "FETCH",
            Self::Io => "IO",
            Self::Internal => "INTERNAL",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub code: Code,
    message: String,
}

impl Error {
    /// Line breaks in `message` become spaces, so a reply is always one line.
    pub fn new(code: Code, message: impl AsRef<str>) -> Self {
        let message = message.as_ref().split_whitespace().collect::<Vec<_>>().join(" ");
        Self { code, message }
    }

    pub fn invalid(message: impl AsRef<str>) -> Self {
        Self::new(Code::InvalidArgs, message)
    }

    pub fn internal(message: impl fmt::Display) -> Self {
        Self::new(Code::Internal, message.to_string())
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::new(Code::Io, e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::new(Code::InvalidArgs, e.to_string())
    }
}
