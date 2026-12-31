//! Sending the load: scheduling, one request, and stopping at a limit.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use reqwest::{Client, Url, redirect};
use serde_json::json;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until};

use crate::config::{Load, OpenLoop, RunConfig};
use crate::error::{Error, ErrorKind};
use crate::report::{Level, Report, StopReason, count};
use crate::sample::{Outcome, Sample};
use crate::sse::{Event, EventReader};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const KEY_VARIABLE: &str = "OPENAI_API_KEY";

/// Runs one load pattern against the endpoint and reports what was measured.
///
/// The API key is read from the environment variable `OPENAI_API_KEY`; when it is missing or empty
/// no key is sent. The run ends when a limit of `config` is reached. A server that accepts a request
/// and never answers holds the run until the time limit, so set one.
///
/// # Errors
///
/// Returns [`ErrorKind::InvalidConfig`] when `config` or the API key is not usable. A request that
/// fails is not an error here: the report counts it by kind.
pub async fn run(config: RunConfig) -> Result<Report, Error> {
    let load = config.load;
    sweep(config, &[load]).await
}

/// Runs several levels one after another and marks the highest one that meets every target.
///
/// `levels` replace the load of `config`; its limits apply to each level apart.
///
/// # Errors
///
/// Returns [`ErrorKind::InvalidConfig`] when `levels` is empty, mixes open and closed loops or holds
/// a load that is not valid, and in the cases described in [`run`].
pub async fn sweep(config: RunConfig, levels: &[Load]) -> Result<Report, Error> {
    config.validate()?;
    let Some(first) = levels.first() else {
        return Err(Error::new(
            ErrorKind::InvalidConfig,
            "a sweep needs at least one level",
        ));
    };
    for level in levels {
        level.validate()?;
        if std::mem::discriminant(level) != std::mem::discriminant(first) {
            return Err(Error::new(
                ErrorKind::InvalidConfig,
                "the levels of a sweep must be all open loops or all closed loops",
            ));
        }
    }
    let target = Target::new(&config)?;
    let mut results = Vec::with_capacity(levels.len());
    for level in levels {
        results.push(run_level(&target, &config, *level).await?);
    }
    Report::new(&config, results)
}

/// Where requests go and what each one carries.
#[derive(Clone)]
struct Target {
    client: Client,
    url: Url,
    body: String,
    key: Option<HeaderValue>,
}

impl Target {
    fn new(config: &RunConfig) -> Result<Self, Error> {
        let url = config.url()?;
        let mut body = json!({
            "model": config.model,
            "max_tokens": config.max_tokens_per_request,
            "stream": true,
        });
        if url.path().contains("/chat/completions") {
            body["messages"] = json!([{"role": "user", "content": config.prompt}]);
        } else {
            body["prompt"] = json!(config.prompt);
        }
        let client = Client::builder()
            .redirect(redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .build()?;
        Ok(Self {
            client,
            url,
            body: body.to_string(),
            key: api_key()?,
        })
    }
}

fn api_key() -> Result<Option<HeaderValue>, Error> {
    let Some(value) = std::env::var_os(KEY_VARIABLE).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let mut header = value
        .to_str()
        .and_then(|key| HeaderValue::from_str(&format!("Bearer {key}")).ok())
        .ok_or_else(|| {
            Error::new(
                ErrorKind::InvalidConfig,
                format!("{KEY_VARIABLE} has characters that an HTTP header cannot carry"),
            )
        })?;
    header.set_sensitive(true);
    Ok(Some(header))
}

/// What the requests of one level share.
struct Shared {
    target: Target,
    started: Instant,
    max_requests: Option<usize>,
    max_tokens: Option<usize>,
    sent: AtomicUsize,
    tokens: AtomicUsize,
    stop: watch::Sender<Option<StopReason>>,
}

/// Whether a token still fits in the token limit.
enum Quota {
    Counted,
    Last,
    Refused,
}

impl Shared {
    /// Stops the level; the first reason stays.
    fn halt(&self, reason: StopReason) {
        self.stop.send_if_modified(|current| {
            let first = current.is_none();
            if first {
                *current = Some(reason);
            }
            first
        });
    }

    fn is_stopped(&self) -> bool {
        self.stop.borrow().is_some()
    }

    async fn stopped(&self) {
        let mut stop = self.stop.subscribe();
        // The sender lives in `self`, so waiting cannot fail.
        let _ = stop.wait_for(Option::is_some).await;
    }

    fn take_token(&self) -> Quota {
        let Some(max) = self.max_tokens else {
            return Quota::Counted;
        };
        match (self.tokens.fetch_add(1, Ordering::Relaxed) + 1).cmp(&max) {
            std::cmp::Ordering::Less => Quota::Counted,
            std::cmp::Ordering::Equal => Quota::Last,
            std::cmp::Ordering::Greater => Quota::Refused,
        }
    }

    /// Claims the right to send one more request.
    fn take_request(&self) -> bool {
        !self.is_stopped()
            && self
                .max_requests
                .is_none_or(|max| self.sent.fetch_add(1, Ordering::Relaxed) < max)
    }
}

async fn run_level(target: &Target, config: &RunConfig, load: Load) -> Result<Level, Error> {
    let started = Instant::now();
    let shared = Arc::new(Shared {
        target: target.clone(),
        started,
        max_requests: config.max_requests,
        max_tokens: config.max_tokens_total,
        sent: AtomicUsize::new(0),
        tokens: AtomicUsize::new(0),
        stop: watch::Sender::new(None),
    });
    let sending = async {
        match load {
            Load::Open(open) => open_loop(&shared, open).await,
            Load::Closed(closed) => closed_loop(&shared, closed.users).await,
        }
    };
    tokio::pin!(sending);
    let samples = tokio::select! {
        biased;
        samples = &mut sending => samples?,
        () = time_limit(started, config.max_time_secs) => {
            shared.halt(StopReason::TimeLimit);
            sending.await?
        }
    };
    let stopped_by = shared.stop.borrow().unwrap_or(StopReason::RequestLimit);
    Ok(Level::new(
        load,
        &samples,
        started.elapsed(),
        stopped_by,
        &config.targets,
    ))
}

async fn time_limit(started: Instant, seconds: Option<u64>) {
    match seconds {
        Some(seconds) => sleep_until(started + Duration::from_secs(seconds)).await,
        None => std::future::pending().await,
    }
}

/// Sends requests at planned instants, whatever the server does with the earlier ones.
async fn open_loop(shared: &Arc<Shared>, open: OpenLoop) -> Result<Vec<Sample>, Error> {
    let mut requests = JoinSet::new();
    let mut samples = Vec::new();
    let mut index = 0;
    while shared.max_requests.is_none_or(|max| index < max) {
        let planned = Duration::try_from_secs_f64(count(index) / open.rate)
            .ok()
            .and_then(|offset| shared.started.checked_add(offset));
        tokio::select! {
            biased;
            () = shared.stopped() => break,
            () = wait_until(planned) => {}
        }
        // `wait_until` never ends without an instant.
        let Some(planned) = planned else { break };
        requests.spawn(request(Arc::clone(shared), planned));
        index += 1;
        while let Some(done) = requests.try_join_next() {
            samples.push(done.map_err(|error| task_error(&error))?);
        }
    }
    while let Some(done) = requests.join_next().await {
        samples.push(done.map_err(|error| task_error(&error))?);
    }
    Ok(samples)
}

async fn wait_until(instant: Option<Instant>) {
    match instant {
        Some(instant) => sleep_until(instant).await,
        None => std::future::pending().await,
    }
}

/// Keeps `users` users busy: each sends its next request when its previous one ends.
async fn closed_loop(shared: &Arc<Shared>, users: usize) -> Result<Vec<Sample>, Error> {
    let busy = shared.max_requests.map_or(users, |max| users.min(max));
    let mut tasks = JoinSet::new();
    for _ in 0..busy {
        let shared = Arc::clone(shared);
        tasks.spawn(async move {
            let mut samples = Vec::new();
            while shared.take_request() {
                samples.push(request(Arc::clone(&shared), Instant::now()).await);
            }
            samples
        });
    }
    let mut samples = Vec::new();
    while let Some(done) = tasks.join_next().await {
        samples.extend(done.map_err(|error| task_error(&error))?);
    }
    Ok(samples)
}

fn task_error(error: &tokio::task::JoinError) -> Error {
    Error::new(ErrorKind::Other, format!("a request task ended: {error}"))
}

/// Sends one request and measures it from the instant it was planned for.
async fn request(shared: Arc<Shared>, planned: Instant) -> Sample {
    let mut sample = Sample::new(planned);
    let outcome = tokio::select! {
        biased;
        () = shared.stopped() => Outcome::Interrupted,
        result = exchange(&shared, &mut sample) => match result {
            Ok(()) => Outcome::Completed,
            Err(kind) => Outcome::Failed(kind),
        },
    };
    sample.finish(Instant::now(), outcome);
    sample
}

async fn exchange(shared: &Shared, sample: &mut Sample) -> Result<(), ErrorKind> {
    let target = &shared.target;
    let mut request = target
        .client
        .post(target.url.clone())
        .header(CONTENT_TYPE, "application/json")
        .body(target.body.clone());
    if let Some(key) = &target.key {
        request = request.header(AUTHORIZATION, key.clone());
    }
    let mut response = request.send().await.map_err(|_| ErrorKind::Connect)?;
    if !response.status().is_success() {
        return Err(ErrorKind::HttpStatus(response.status().as_u16()));
    }

    let mut reader = EventReader::default();
    let mut finished = false;
    while let Some(chunk) = response.chunk().await.map_err(|_| ErrorKind::Stream)? {
        let arrived = Instant::now();
        for byte in &chunk {
            let Some(data) = reader.push(*byte)? else {
                continue;
            };
            match Event::parse(&data)? {
                Event::Done => return answered(sample),
                Event::Message {
                    token,
                    finished: last,
                } => {
                    finished |= last;
                    if token {
                        record(shared, sample, arrived).await;
                    }
                }
            }
        }
    }
    // A last event without its blank line; one cut in the middle is not valid JSON.
    if let Some(data) = reader.finish() {
        match Event::parse(&data).map_err(|_| ErrorKind::Stream)? {
            Event::Done => finished = true,
            Event::Message {
                token,
                finished: last,
            } => {
                finished |= last;
                if token {
                    record(shared, sample, Instant::now()).await;
                }
            }
        }
    }
    if sample.tokens > 0 && !finished {
        return Err(ErrorKind::Stream);
    }
    answered(sample)
}

fn answered(sample: &Sample) -> Result<(), ErrorKind> {
    if sample.tokens == 0 {
        Err(ErrorKind::EmptyStream)
    } else {
        Ok(())
    }
}

/// Counts one token. At the token limit it waits for the stop, which interrupts the request.
async fn record(shared: &Shared, sample: &mut Sample, arrived: Instant) {
    match shared.take_token() {
        Quota::Counted => sample.token(arrived),
        Quota::Last => {
            sample.token(arrived);
            shared.halt(StopReason::TokenLimit);
            std::future::pending::<()>().await;
        }
        Quota::Refused => std::future::pending::<()>().await,
    }
}
