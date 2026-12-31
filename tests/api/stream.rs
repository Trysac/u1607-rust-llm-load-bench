//! How the streamed answers are read, and which error each bad answer gives.

use rust_llm_load_bench::{ClosedLoop, ErrorKind, Load, Metrics, run};

use crate::server::{Reply, Server, config, done, ok, raw, requests, token};

const ONE_USER: Load = Load::Closed(ClosedLoop { users: 1 });

async fn measure(reply: Reply) -> Metrics {
    let server = Server::start(move |_| reply.clone()).await;
    let report = run(config(&server.url, ONE_USER, requests(1)))
        .await
        .expect("report");
    report.levels[0].metrics.clone()
}

async fn assert_error(reply: Reply, kind: ErrorKind) {
    let metrics = measure(reply).await;
    assert_eq!(metrics.errors_by_kind.get(&kind), Some(&1), "{metrics:?}");
    assert_eq!(metrics.errors_by_kind.len(), 1);
    assert_eq!(metrics.total_completed, 0);
    assert_eq!(metrics.goodput.met_targets, 0);
}

#[tokio::test]
async fn parses_crlf_sse_events() {
    let metrics = measure(ok(vec![raw(concat!(
        ": a comment\r\n\r\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\r\n\r\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"b\"}}]}\r\n\r\n",
        "data: [DONE]\r\n\r\n"
    ))]))
    .await;
    assert_eq!((metrics.total_tokens, metrics.total_completed), (2, 1));
    assert!(metrics.errors_by_kind.is_empty());
}

#[tokio::test]
async fn decodes_multibyte_utf8_split_across_chunks() {
    let event = "data: {\"choices\":[{\"delta\":{\"content\":\"señal\"}}]}\n\n".as_bytes();
    let middle = event.iter().position(|byte| *byte == 0xC3).expect("ñ") + 1;
    let metrics = measure(ok(vec![
        crate::server::Step::Send(event[..middle].to_vec()),
        crate::server::Step::Wait(50),
        crate::server::Step::Send(event[middle..].to_vec()),
        done(),
    ]))
    .await;
    assert_eq!((metrics.total_tokens, metrics.total_completed), (1, 1));
    assert!(metrics.errors_by_kind.is_empty());
}

#[tokio::test]
async fn empty_content_delta_is_not_the_first_token() {
    let metrics = measure(ok(vec![
        raw("data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n"),
        crate::server::Step::Wait(200),
        token("a"),
        done(),
    ]))
    .await;
    assert_eq!(metrics.total_tokens, 1);
    let first = metrics.first_token_percentiles.expect("first token");
    assert!(first.p50 >= 190.0, "{first:?}");
}

#[tokio::test]
async fn a_finish_reason_ends_an_answer_without_a_done_event() {
    let metrics = measure(ok(vec![
        token("a"),
        raw("data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n"),
    ]))
    .await;
    assert_eq!(metrics.total_completed, 1);
}

#[tokio::test]
async fn an_answer_cut_before_its_end_is_a_stream_error() {
    assert_error(ok(vec![token("a")]), ErrorKind::Stream).await;
}

#[tokio::test]
async fn an_error_event_inside_the_stream_is_a_stream_error() {
    let event = raw("data: {\"error\":{\"message\":\"overloaded\"}}\n\n");
    assert_error(ok(vec![token("a"), event, done()]), ErrorKind::Stream).await;
}

#[tokio::test]
async fn oversized_sse_event_is_a_stream_error() {
    let long = "x".repeat(1_100_000);
    assert_error(ok(vec![token(&long), done()]), ErrorKind::Stream).await;
}

#[tokio::test]
async fn an_event_that_is_not_json_is_a_json_error() {
    assert_error(ok(vec![raw("data: {broken\n\n"), done()]), ErrorKind::Json).await;
}

#[tokio::test]
async fn connect_and_empty_stream_errors_are_recorded_by_kind() {
    assert_error(ok(vec![done()]), ErrorKind::EmptyStream).await;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("address");
    drop(listener);
    let report = run(config(&format!("http://{address}/"), ONE_USER, requests(1)))
        .await
        .expect("report");
    let metrics = &report.levels[0].metrics;
    assert_eq!(metrics.errors_by_kind.get(&ErrorKind::Connect), Some(&1));
}

#[tokio::test]
async fn an_http_error_keeps_its_status() {
    let reply = Reply {
        status: 503,
        steps: vec![raw("busy")],
    };
    assert_error(reply, ErrorKind::HttpStatus(503)).await;
}
