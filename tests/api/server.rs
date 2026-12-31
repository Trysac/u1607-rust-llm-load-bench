//! A local HTTP server with scripted answers, and the settings the tests share.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rust_llm_load_bench::{Limits, Load, RunConfig, Targets};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// One step of an answer.
#[derive(Clone)]
pub enum Step {
    /// Wait this many milliseconds.
    Wait(u64),
    /// Send these bytes.
    Send(Vec<u8>),
    /// Keep the connection open and never answer again.
    Hang,
}

/// The answer to one request.
#[derive(Clone)]
pub struct Reply {
    pub status: u16,
    pub steps: Vec<Step>,
}

/// What the server read from one request.
#[derive(Clone)]
pub struct Received {
    pub path: String,
    pub authorization: Option<String>,
    pub body: Value,
}

/// A server on 127.0.0.1 that stops when it is dropped.
pub struct Server {
    pub url: String,
    received: Arc<Mutex<Vec<Received>>>,
    accepting: JoinHandle<()>,
}

impl Server {
    /// Starts a server; `script` gets the position of each request, from 0.
    pub async fn start<F>(script: F) -> Self
    where
        F: Fn(usize) -> Reply + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let received = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&received);
        let script = Arc::new(script);
        let accepting = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let seen = Arc::clone(&seen);
                let script = Arc::clone(&script);
                tokio::spawn(async move { answer(stream, &seen, script.as_ref()).await });
            }
        });
        Self {
            url: format!("http://{address}/v1/chat/completions"),
            received,
            accepting,
        }
    }

    /// The requests read so far.
    pub fn received(&self) -> Vec<Received> {
        self.received
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

async fn answer<F>(mut stream: TcpStream, seen: &Mutex<Vec<Received>>, script: &F)
where
    F: Fn(usize) -> Reply,
{
    let Some(request) = read_request(&mut stream).await else {
        return;
    };
    let position = {
        let mut seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
        seen.push(request);
        seen.len() - 1
    };
    let reply = script(position);
    let head = format!(
        "HTTP/1.1 {} Scripted\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
        reply.status
    );
    if stream.write_all(head.as_bytes()).await.is_err() {
        return;
    }
    for step in reply.steps {
        match step {
            Step::Wait(ms) => tokio::time::sleep(Duration::from_millis(ms)).await,
            Step::Send(bytes) => {
                // The client may have cancelled the request.
                if stream.write_all(&bytes).await.is_err() {
                    return;
                }
            }
            Step::Hang => std::future::pending().await,
        }
    }
}

async fn read_request(stream: &mut TcpStream) -> Option<Received> {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 4096];
    let body_start = loop {
        if let Some(at) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break at + 4;
        }
        match stream.read(&mut chunk).await {
            Ok(count) if count > 0 => bytes.extend_from_slice(&chunk[..count]),
            _ => return None,
        }
    };
    let head = String::from_utf8(bytes[..body_start].to_vec()).ok()?;
    let header = |name: &str| {
        head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name)
                .then(|| value.trim().to_owned())
        })
    };
    let length: usize = header("content-length")?.parse().ok()?;
    while bytes.len() < body_start + length {
        match stream.read(&mut chunk).await {
            Ok(count) if count > 0 => bytes.extend_from_slice(&chunk[..count]),
            _ => return None,
        }
    }
    Some(Received {
        path: head.split(' ').nth(1)?.to_owned(),
        authorization: header("authorization"),
        body: serde_json::from_slice(&bytes[body_start..]).ok()?,
    })
}

/// The event for one piece of text.
pub fn token(text: &str) -> Step {
    let event = serde_json::json!({"choices": [{"delta": {"content": text}}]});
    Step::Send(format!("data: {event}\n\n").into_bytes())
}

/// The event that ends an answer.
pub fn done() -> Step {
    raw("data: [DONE]\n\n")
}

/// Bytes sent as they are.
pub fn raw(text: &str) -> Step {
    Step::Send(text.as_bytes().to_vec())
}

/// An answer with status 200.
pub fn ok(steps: Vec<Step>) -> Reply {
    Reply { status: 200, steps }
}

/// A complete answer of `count` tokens sent at once.
pub fn tokens(count: usize) -> Reply {
    let mut steps = vec![token("x"); count];
    steps.push(done());
    ok(steps)
}

/// Targets that every answer of a local server meets.
pub fn loose_targets() -> Targets {
    Targets {
        first_token_ms: Some(60_000.0),
        gap_ms: Some(60_000.0),
        total_ms: Some(60_000.0),
    }
}

/// Only a limit on requests.
pub fn requests(count: usize) -> Limits {
    Limits {
        requests: Some(count),
        ..Limits::default()
    }
}

/// Settings with loose targets.
pub fn config(url: &str, load: Load, limits: Limits) -> RunConfig {
    RunConfig::new(
        url,
        "test-model",
        "Say hello",
        8,
        load,
        loose_targets(),
        limits,
    )
    .expect("valid settings")
}
