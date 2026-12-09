//! The error type: the cause of a failure, worded for the user, and whether
//! a retry may help.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::Duration;

/// The kind of failure an error is. It determines whether a retry may help.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// A failure that a retry does not change
    #[default]
    Unspecified,
    /// The requested content does not exist (404, 410). A retry does not help
    ContentNotFound,
    /// A temporary failure: a timeout, a lost connection, a server error or
    /// a server asking the client to slow down. A retry may help
    Transient,
}

impl ErrorCode {
    /// Returns the error code for an unsuccessful HTTP status.
    pub fn of_http_status(status: u16) -> ErrorCode {
        match status {
            404 | 410 => ErrorCode::ContentNotFound,
            408 | 425 | 429 | 500..=599 => ErrorCode::Transient,
            _ => ErrorCode::Unspecified,
        }
    }
}

/// A failure of a read, a render or the library.
#[derive(Debug, Clone)]
pub struct Error {
    /// What failed and why, in the words shown to the user
    pub cause: String,
    pub code: ErrorCode,
    /// Whether a server refused to serve an automated client: 403 or 429
    pub refused: bool,
    /// How long the server asked the client to wait before the next request
    /// (`Retry-After`), if it specified a delay
    pub retry_after: Option<Duration>,
}

impl Error {
    /// Creates an error that a retry does not change.
    pub fn new(cause: impl Into<String>) -> Error {
        Error::with_details(cause.into(), ErrorCode::Unspecified)
    }

    /// Creates an error of the kind `code`.
    pub fn with_details(cause: String, code: ErrorCode) -> Error {
        Error {
            cause,
            code,
            refused: false,
            retry_after: None,
        }
    }

    /// Creates an error from a server response with an unsuccessful HTTP
    /// `status`, and the `Retry-After` value it came with.
    pub fn of_http_status(cause: String, status: u16, retry_after: Option<Duration>) -> Error {
        Error {
            cause,
            code: ErrorCode::of_http_status(status),
            refused: matches!(status, 403 | 429),
            retry_after,
        }
    }

    /// Creates the error that a read fails with when its tracker cancels it.
    pub fn cancelled() -> Error {
        Error::new("The fetch was cancelled")
    }

    /// Returns whether a retry may succeed.
    pub fn is_transient(&self) -> bool {
        self.code == ErrorCode::Transient
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::new(e.to_string())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.cause)
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_http_status_says_whether_trying_again_may_help() {
        assert_eq!(ErrorCode::of_http_status(404), ErrorCode::ContentNotFound);
        assert_eq!(ErrorCode::of_http_status(410), ErrorCode::ContentNotFound);
        for status in [408, 425, 429, 500, 502, 503, 504] {
            assert_eq!(ErrorCode::of_http_status(status), ErrorCode::Transient, "{}", status);
        }
        for status in [400, 401, 403, 405, 451] {
            assert_eq!(ErrorCode::of_http_status(status), ErrorCode::Unspecified, "{}", status);
        }
        // A refusal is 403 or 429, whether or not a retry may help
        let refused = |status| Error::of_http_status(String::new(), status, None).refused;
        assert!(refused(403) && refused(429) && !refused(401) && !refused(404) && !refused(503));
    }
}
