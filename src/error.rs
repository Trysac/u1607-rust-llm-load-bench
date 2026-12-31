//! The error type of the crate.

use std::fmt;

/// What went wrong, without the details.
///
/// The kinds from [`ErrorKind::Connect`] on also classify the failed requests
/// of a run in [`crate::Metrics::errors_by_kind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The configuration, a flag or an input document is not valid.
    InvalidConfig,
    /// The connection could not be made, or no HTTP answer arrived.
    Connect,
    /// The server answered with a status outside 200 to 299.
    HttpStatus(u16),
    /// The stream broke, ended early or carried an error message.
    Stream,
    /// An event of the stream is not valid JSON.
    Json,
    /// The stream ended without a single token.
    EmptyStream,
    /// Any other failure, such as a file that cannot be written.
    Other,
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig => f.write_str("invalid configuration"),
            Self::Connect => f.write_str("connection error"),
            Self::HttpStatus(code) => write!(f, "HTTP status {code}"),
            Self::Stream => f.write_str("stream error"),
            Self::Json => f.write_str("JSON parse error"),
            Self::EmptyStream => f.write_str("empty stream"),
            Self::Other => f.write_str("other error"),
        }
    }
}

/// An error of this crate: a kind and a message for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    code: ErrorKind,
    message: String,
}

impl Error {
    /// Creates an error.
    pub fn new(code: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// The kind of the error.
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        self.code
    }

    /// The message, without the kind.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::new(ErrorKind::Other, error.to_string())
    }
}

impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        // The address may carry a secret in its query, so it is left out.
        Self::new(ErrorKind::Connect, error.without_url().to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::new(ErrorKind::Json, error.to_string())
    }
}
