//! What to run: the endpoint, the load, the targets and the limits.

use crate::error::{Error, ErrorKind};

const MAX_RATE: f64 = 100_000.0;
const MAX_USERS: usize = 100_000;
const MAX_TIME_SECS: u64 = 31_536_000;

/// Open-loop load: requests start on a fixed schedule, whether or not the
/// earlier ones have finished.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpenLoop {
    /// Requests started per second, above 0 and up to 100,000.
    pub rate: f64,
}

/// Closed-loop load: each user sends a request, waits for the end of the
/// answer and sends the next one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClosedLoop {
    /// Users working at the same time, from 1 to 100,000.
    pub users: usize,
}

/// The load pattern of a run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Load {
    /// A fixed rate of requests.
    Open(OpenLoop),
    /// A fixed number of users.
    Closed(ClosedLoop),
}

impl Load {
    /// The rate or the number of users, to compare levels of one pattern.
    pub(crate) fn size(self) -> f64 {
        match self {
            Self::Open(open) => open.rate,
            Self::Closed(closed) => crate::report::count(closed.users),
        }
    }

    pub(crate) fn validate(self) -> Result<(), Error> {
        match self {
            Self::Open(open) if !(open.rate > 0.0 && open.rate <= MAX_RATE) => Err(invalid(
                format!("the rate must be above 0 and up to {MAX_RATE}"),
            )),
            Self::Closed(closed) if !(1..=MAX_USERS).contains(&closed.users) => Err(invalid(
                format!("the number of users must be between 1 and {MAX_USERS}"),
            )),
            _ => Ok(()),
        }
    }
}

/// The latency targets a request has to meet, in milliseconds.
///
/// A target that is `None` is not checked. At least one is needed.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Targets {
    /// Longest wait for the first token.
    pub first_token_ms: Option<f64>,
    /// Longest gap between two tokens. Every gap of the request counts.
    pub gap_ms: Option<f64>,
    /// Longest total duration.
    pub total_ms: Option<f64>,
}

impl Targets {
    /// Checks that there is at least one target and that each is a number not
    /// below 0.
    ///
    /// # Errors
    ///
    /// Returns [`ErrorKind::InvalidConfig`] when a target is not usable.
    pub fn validate(&self) -> Result<(), Error> {
        let targets = [self.first_token_ms, self.gap_ms, self.total_ms];
        if targets.iter().all(Option::is_none) {
            return Err(invalid("at least one latency target is needed"));
        }
        if targets.iter().flatten().any(|t| !t.is_finite() || *t < 0.0) {
            return Err(invalid("a latency target must be a number, 0 or more"));
        }
        Ok(())
    }
}

/// The limits that stop a run. At least one is needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Limits {
    /// Requests to send at most.
    pub requests: Option<usize>,
    /// Seconds to run at most, up to one year.
    pub time_secs: Option<u64>,
    /// Tokens to receive at most, over all requests.
    pub tokens_total: Option<usize>,
}

/// Everything a run needs.
#[derive(Debug, Clone, PartialEq)]
pub struct RunConfig {
    /// Full address of the endpoint, for example
    /// `http://127.0.0.1:8000/v1/chat/completions`.
    pub endpoint: String,
    /// Name of the model, sent as it is.
    pub model: String,
    /// Prompt of every request.
    pub prompt: String,
    /// Value of `max_tokens` in every request.
    pub max_tokens_per_request: usize,
    /// Load pattern.
    pub load: Load,
    /// Latency targets.
    pub targets: Targets,
    /// Requests to send at most.
    pub max_requests: Option<usize>,
    /// Seconds to run at most.
    pub max_time_secs: Option<u64>,
    /// Tokens to receive at most, over all requests.
    pub max_tokens_total: Option<usize>,
}

impl RunConfig {
    /// Creates a configuration and checks it.
    ///
    /// # Errors
    ///
    /// Returns [`ErrorKind::InvalidConfig`] as [`RunConfig::validate`] does.
    pub fn new(
        endpoint: impl Into<String>,
        model: impl Into<String>,
        prompt: impl Into<String>,
        max_tokens_per_request: usize,
        load: Load,
        targets: Targets,
        limits: Limits,
    ) -> Result<Self, Error> {
        let config = Self {
            endpoint: endpoint.into(),
            model: model.into(),
            prompt: prompt.into(),
            max_tokens_per_request,
            load,
            targets,
            max_requests: limits.requests,
            max_time_secs: limits.time_secs,
            max_tokens_total: limits.tokens_total,
        };
        config.validate()?;
        Ok(config)
    }

    /// Checks every field. [`crate::run()`] and [`crate::sweep`] call it too,
    /// because the fields are public.
    ///
    /// # Errors
    ///
    /// Returns [`ErrorKind::InvalidConfig`] when the endpoint is not an HTTP
    /// address or carries credentials, when a text is empty, when a number is
    /// out of range, or when there is no target or no limit.
    pub fn validate(&self) -> Result<(), Error> {
        self.url()?;
        if self.model.trim().is_empty() {
            return Err(invalid("the model must not be empty"));
        }
        if self.prompt.trim().is_empty() {
            return Err(invalid("the prompt must not be empty"));
        }
        if self.max_tokens_per_request == 0 {
            return Err(invalid("the tokens per request must be 1 or more"));
        }
        self.load.validate()?;
        self.targets.validate()?;
        self.validate_limits()
    }

    fn validate_limits(&self) -> Result<(), Error> {
        if self.max_requests.is_none()
            && self.max_time_secs.is_none()
            && self.max_tokens_total.is_none()
        {
            return Err(invalid(
                "at least one limit is needed: requests, time or tokens",
            ));
        }
        if self.max_requests == Some(0) || self.max_tokens_total == Some(0) {
            return Err(invalid("a limit must be 1 or more"));
        }
        match self.max_time_secs {
            Some(secs) if !(1..=MAX_TIME_SECS).contains(&secs) => Err(invalid(format!(
                "the time limit must be between 1 and {MAX_TIME_SECS} seconds"
            ))),
            _ => Ok(()),
        }
    }

    /// The parsed endpoint.
    pub(crate) fn url(&self) -> Result<reqwest::Url, Error> {
        let url = reqwest::Url::parse(&self.endpoint)
            .map_err(|error| invalid(format!("the endpoint is not an address: {error}")))?;
        if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
            return Err(invalid("the endpoint must start with http:// or https://"));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(invalid(
                "the endpoint must not carry credentials; set OPENAI_API_KEY instead",
            ));
        }
        Ok(url)
    }

    /// The endpoint for a report, without its query and fragment, which may
    /// carry a secret.
    pub(crate) fn printable_endpoint(&self) -> Result<String, Error> {
        let mut url = self.url()?;
        url.set_query(None);
        url.set_fragment(None);
        Ok(url.into())
    }
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidConfig, message)
}
