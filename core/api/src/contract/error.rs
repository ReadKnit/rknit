use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::Duration;

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    #[default]
    Unspecified,
    ContentNotFound,
    Transient,
}

impl ErrorCode {
    pub fn of_http_status(status: u16) -> ErrorCode {
        match status {
            404 | 410 => ErrorCode::ContentNotFound,
            408 | 425 | 429 | 500..=599 => ErrorCode::Transient,
            _ => ErrorCode::Unspecified,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Error {
    pub cause: String,
    pub code: ErrorCode,
    pub refused: bool,
    pub retry_after: Option<Duration>,
}

impl Error {
    pub fn new(cause: impl Into<String>) -> Error {
        Error::with_details(cause.into(), ErrorCode::Unspecified)
    }

    pub fn with_details(cause: String, code: ErrorCode) -> Error {
        Error {
            cause,
            code,
            refused: false,
            retry_after: None,
        }
    }

    pub fn of_http_status(cause: String, status: u16, retry_after: Option<Duration>) -> Error {
        Error {
            cause,
            code: ErrorCode::of_http_status(status),
            refused: matches!(status, 403 | 429),
            retry_after,
        }
    }

    pub fn cancelled() -> Error {
        Error::new("The fetch was cancelled")
    }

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
        let refused = |status| Error::of_http_status(String::new(), status, None).refused;
        assert!(refused(403) && refused(429) && !refused(401) && !refused(404) && !refused(503));
    }
}
