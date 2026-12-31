//! What a run measures and when it stops.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use proptest::prelude::*;
use rust_llm_load_bench::{
    ClosedLoop, ErrorKind, Goodput, Limits, Load, OpenLoop, Percentiles, RunConfig, StopReason,
    Targets, run, sweep,
};

use crate::server::{
    Reply, Server, Step, config, done, loose_targets, ok, raw, requests, token, tokens,
};

/// The margin that README.md documents for each delay of the server.
const MARGIN_MS: f64 = 50.0;

fn users(users: usize) -> Load {
    Load::Closed(ClosedLoop { users })
}

fn rate(rate: f64) -> Load {
    Load::Open(OpenLoop { rate })
}

fn assert_between(value: f64, low: f64, high: f64) {
    assert!(
        (low..=high).contains(&value),
        "{value} is not in {low}..={high}"
    );
}

#[tokio::test]
async fn measures_latency_percentiles_and_errors() {
    let server = Server::start(|position| {
        if position == 3 {
            return Reply {
                status: 429,
                steps: vec![raw("slow down")],
            };
        }
        ok(vec![
            Step::Wait(60),
            token("a"),
            Step::Wait(40),
            token("b"),
            done(),
        ])
    })
    .await;
    let report = run(config(&server.url, users(1), requests(5)))
        .await
        .expect("report");
    let metrics = &report.levels[0].metrics;

    assert_eq!((metrics.total_requests, metrics.total_completed), (5, 4));
    assert_eq!(metrics.total_tokens, 8);
    assert_eq!(
        metrics.errors_by_kind,
        HashMap::from([(ErrorKind::HttpStatus(429), 1)])
    );
    let first = metrics.first_token_percentiles.expect("first token");
    let gap = metrics.gap_percentiles.expect("gap");
    let total = metrics.total_percentiles.expect("total");
    for shown in [first, gap, total] {
        assert!(shown.p50 <= shown.p90 && shown.p90 <= shown.p95 && shown.p95 <= shown.p99);
    }
    assert!(first.p50 >= 55.0 && total.p50 >= 95.0);
    assert!(gap.p50 > 0.0 && gap.p50 < total.p50);

    let request = &server.received()[0];
    assert_eq!(request.path, "/v1/chat/completions");
    assert_eq!(request.body["model"], "test-model");
    assert_eq!(request.body["stream"], true);
    assert_eq!(request.body["max_tokens"], 8);
    assert_eq!(
        request.body["messages"],
        serde_json::json!([{"role": "user", "content": "Say hello"}])
    );
}

#[tokio::test]
async fn measurements_stay_within_documented_margin() {
    let server = Server::start(|_| {
        ok(vec![
            Step::Wait(200),
            token("a"),
            Step::Wait(100),
            token("b"),
            Step::Wait(100),
            token("c"),
            done(),
        ])
    })
    .await;
    let report = run(config(&server.url, users(1), requests(5)))
        .await
        .expect("report");
    let metrics = &report.levels[0].metrics;
    let first = metrics.first_token_percentiles.expect("first token");
    let gap = metrics.gap_percentiles.expect("gap");
    let total = metrics.total_percentiles.expect("total");
    assert_between(first.p50, 199.0, 200.0 + MARGIN_MS);
    assert_between(gap.p50, 100.0 - MARGIN_MS, 100.0 + MARGIN_MS);
    assert_between(total.p50, 399.0, 400.0 + 3.0 * MARGIN_MS);
}

#[tokio::test]
async fn a_stopped_server_does_not_improve_the_percentiles() {
    // Every request that arrives between 200 and 1000 ms waits until 1000 ms.
    let start = Instant::now();
    let server = Server::start(move |_| {
        let now = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        let wait = if (200..1000).contains(&now) {
            1000 - now
        } else {
            0
        };
        ok(vec![Step::Wait(wait), token("a"), done()])
    })
    .await;
    let report = run(config(&server.url, rate(20.0), requests(20)))
        .await
        .expect("report");
    let metrics = &report.levels[0].metrics;
    assert_eq!(metrics.total_completed, 20);
    let first = metrics.first_token_percentiles.expect("first token");
    // Requests planned during the stop count their whole wait: about 16 of 20.
    assert!(first.p50 >= 200.0, "{first:?}");
    assert!(first.p90 >= 550.0, "{first:?}");
}

#[tokio::test]
async fn waits_cut_short_by_the_limit_still_count() {
    // The server answers two requests and never answers again.
    let server = Server::start(|position| {
        if position < 2 {
            tokens(1)
        } else {
            ok(vec![Step::Hang])
        }
    })
    .await;
    let limits = Limits {
        time_secs: Some(1),
        ..Limits::default()
    };
    let report = run(config(&server.url, rate(10.0), limits))
        .await
        .expect("report");
    let metrics = &report.levels[0].metrics;
    assert_eq!(metrics.stopped_by, StopReason::TimeLimit);
    assert_eq!(metrics.total_completed, 2);
    let first = metrics.first_token_percentiles.expect("first token");
    assert!(first.p90 >= 500.0, "{first:?}");
}

#[tokio::test]
async fn closed_loop_keeps_the_number_of_users() {
    let server = Server::start(|_| ok(vec![Step::Wait(200), token("a"), done()])).await;
    let begin = Instant::now();
    let report = run(config(&server.url, users(4), requests(8)))
        .await
        .expect("report");
    let elapsed = begin.elapsed();
    assert_eq!(report.levels[0].metrics.total_completed, 8);
    // Two rounds of four users; one user would need 1600 ms.
    assert!(elapsed >= Duration::from_millis(390), "{elapsed:?}");
    assert!(elapsed < Duration::from_millis(1400), "{elapsed:?}");
}

#[tokio::test]
async fn goodput_measures_requests_per_second_meeting_every_target() {
    // Two of the six answers are late.
    let server = Server::start(|position| {
        let wait = if position % 3 == 2 { 400 } else { 0 };
        ok(vec![Step::Wait(wait), token("a"), done()])
    })
    .await;
    let mut settings = config(&server.url, users(1), requests(6));
    settings.targets.first_token_ms = Some(250.0);
    let report = run(settings).await.expect("report");
    let level = &report.levels[0];
    let goodput: Goodput = level.metrics.goodput;
    assert_eq!((goodput.met_targets, goodput.judged_requests), (4, 6));
    let expected = 4.0 / level.metrics.duration_secs;
    assert!((goodput.requests_per_second - expected).abs() < 1e-6);
    assert!(!level.meets_targets);
    assert_eq!(report.highest_meeting_level, None);
}

#[tokio::test]
async fn report_measures_tokens_per_second() {
    let server = Server::start(|_| ok(vec![Step::Wait(100), token("a"), token("b"), done()])).await;
    let report = run(config(&server.url, users(1), requests(3)))
        .await
        .expect("report");
    let metrics = &report.levels[0].metrics;
    assert_eq!(metrics.total_tokens, 6);
    assert!(metrics.duration_secs >= 0.29);
    let expected = 6.0 / metrics.duration_secs;
    assert!((metrics.tokens_per_second - expected).abs() < 1e-6);
}

#[tokio::test]
async fn sweep_marks_highest_level_within_targets() {
    // The server gets slow once ten requests arrived: only the last level fails.
    let server = Server::start(|position| {
        let wait = if position >= 10 { 400 } else { 0 };
        ok(vec![Step::Wait(wait), token("a"), done()])
    })
    .await;
    let mut settings = config(&server.url, users(1), requests(5));
    settings.targets.first_token_ms = Some(250.0);
    let report = sweep(settings, &[users(2), users(1), users(3)])
        .await
        .expect("report");
    let loads: Vec<Load> = report.levels.iter().map(|level| level.load).collect();
    let highest = report.highest_meeting_level.expect("a level meets");
    assert_eq!(report.levels[highest].load, users(2));
    assert_eq!(loads.len(), 3);
    for level in &report.levels {
        assert_eq!(level.meets_targets, level.load != users(3), "{level:?}");
        assert_eq!(level.metrics.total_requests, 5);
    }
}

#[tokio::test]
async fn sweep_rejects_empty_levels() {
    let settings = config("http://127.0.0.1:9/", users(1), requests(1));
    let empty = sweep(settings.clone(), &[]).await.expect_err("no levels");
    assert_eq!(empty.kind(), ErrorKind::InvalidConfig);
    let mixed = sweep(settings.clone(), &[users(1), rate(1.0)])
        .await
        .expect_err("mixed levels");
    assert_eq!(mixed.kind(), ErrorKind::InvalidConfig);
    let invalid = sweep(settings, &[users(1), users(0)])
        .await
        .expect_err("no users");
    assert_eq!(invalid.kind(), ErrorKind::InvalidConfig);
}

#[tokio::test]
async fn report_names_the_limit_that_stopped_the_run() {
    let server = Server::start(|_| ok(vec![Step::Wait(20), token("a"), token("b"), done()])).await;
    let cases = [
        (requests(2), "request limit"),
        (
            Limits {
                time_secs: Some(1),
                ..Limits::default()
            },
            "time limit",
        ),
        (
            Limits {
                tokens_total: Some(5),
                ..Limits::default()
            },
            "token limit",
        ),
    ];
    for (limits, name) in cases {
        let report = run(config(&server.url, users(1), limits))
            .await
            .expect("report");
        assert_eq!(report.levels[0].metrics.stopped_by.to_string(), name);
        assert_eq!(
            report.to_json_value()["levels"][0]["metrics"]["stopped_by"],
            name
        );
        assert!(report.to_html().contains(name));
    }
}

#[tokio::test]
async fn token_limit_and_time_limit_stop_the_run_cleanly() {
    let server = Server::start(|_| ok(vec![token("a"), token("b"), Step::Hang])).await;
    let begin = Instant::now();
    let both = Limits {
        time_secs: Some(20),
        tokens_total: Some(2),
        ..Limits::default()
    };
    let report = run(config(&server.url, users(1), both))
        .await
        .expect("report");
    assert_eq!(report.levels[0].metrics.stopped_by, StopReason::TokenLimit);
    assert!(begin.elapsed() < Duration::from_secs(10));

    let begin = Instant::now();
    let time = Limits {
        time_secs: Some(1),
        ..Limits::default()
    };
    let report = run(config(&server.url, users(2), time))
        .await
        .expect("report");
    assert_eq!(report.levels[0].metrics.stopped_by, StopReason::TimeLimit);
    assert!(begin.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn open_loop_token_limit_stops_scheduling() {
    let server = Server::start(|_| tokens(2)).await;
    let limits = Limits {
        time_secs: Some(20),
        tokens_total: Some(4),
        ..Limits::default()
    };
    let begin = Instant::now();
    let report = run(config(&server.url, rate(10.0), limits))
        .await
        .expect("report");
    assert!(begin.elapsed() < Duration::from_secs(10));
    assert_eq!(report.levels[0].metrics.stopped_by, StopReason::TokenLimit);
    assert!(report.levels[0].metrics.total_requests <= 4);
}

#[tokio::test]
async fn cancelled_requests_are_neither_completed_nor_errors() {
    let server = Server::start(|position| {
        if position == 0 {
            tokens(1)
        } else {
            ok(vec![Step::Hang])
        }
    })
    .await;
    let limits = Limits {
        time_secs: Some(1),
        ..Limits::default()
    };
    let report = run(config(&server.url, users(1), limits))
        .await
        .expect("report");
    let level = &report.levels[0];
    let metrics = &level.metrics;
    assert_eq!((metrics.total_completed, metrics.interrupted), (1, 1));
    assert!(metrics.errors_by_kind.is_empty());
    assert_eq!(metrics.goodput.judged_requests, 1);
    assert!(level.meets_targets);
}

/// A word expected in the message, and the change that causes it.
type Edit = (&'static str, fn(&mut RunConfig));

#[tokio::test]
async fn config_validation_rejects_bad_input() {
    let good = config("http://127.0.0.1:9/", users(1), requests(1));
    let edits: [Edit; 16] = [
        ("address", |c| c.endpoint = "not an address".to_owned()),
        ("http", |c| c.endpoint = "ftp://127.0.0.1/".to_owned()),
        ("credentials", |c| {
            c.endpoint = "http://user:word@127.0.0.1/".to_owned();
        }),
        ("model", |c| c.model.clear()),
        ("prompt", |c| c.prompt.clear()),
        ("tokens per request", |c| c.max_tokens_per_request = 0),
        ("users", |c| c.load = users(0)),
        ("rate", |c| c.load = rate(0.0)),
        ("rate", |c| c.load = rate(f64::NAN)),
        ("rate", |c| c.load = rate(f64::INFINITY)),
        ("target", |c| c.targets = Targets::default()),
        ("target", |c| c.targets.gap_ms = Some(-1.0)),
        ("target", |c| c.targets.total_ms = Some(f64::NAN)),
        ("limit", |c| c.max_requests = None),
        ("limit", |c| c.max_tokens_total = Some(0)),
        ("time limit", |c| c.max_time_secs = Some(u64::MAX)),
    ];
    for (word, edit) in edits {
        let mut settings = good.clone();
        edit(&mut settings);
        // The fields are public, so `run` checks them again.
        let error = run(settings).await.expect_err(word);
        assert_eq!(error.kind(), ErrorKind::InvalidConfig, "{word}");
        assert!(error.message().contains(word), "{word}: {error}");
    }
    let error = RunConfig::new(
        "http://127.0.0.1:9/",
        "",
        "hi",
        1,
        users(1),
        loose_targets(),
        requests(1),
    )
    .expect_err("no model");
    assert_eq!(error.kind(), ErrorKind::InvalidConfig);
}

#[test]
fn load_pattern_names_match_the_specification() {
    let open = OpenLoop { rate: 2.5 };
    let closed = ClosedLoop { users: 3 };
    assert_eq!(rate(2.5), Load::Open(open));
    assert_eq!(users(3), Load::Closed(closed));
}

#[test]
fn percentiles_of_known_values_are_exact() {
    let values: Vec<f64> = (0..=100_u32).rev().map(f64::from).collect();
    let shown = Percentiles::from_values(&values).expect("values");
    let expected = Percentiles {
        p50: 50.0,
        p90: 90.0,
        p95: 95.0,
        p99: 99.0,
    };
    assert_eq!(shown, expected);
    // Between two values the result is interpolated.
    let pair = Percentiles::from_values(&[10.0, 20.0]).expect("values");
    assert!((pair.p50 - 15.0).abs() < 1e-9 && (pair.p90 - 19.0).abs() < 1e-9);
    assert_eq!(Percentiles::from_values(&[]), None);
}

/// The value with exactly `rank` values before it, found by counting, not sorting.
fn value_at(values: &[u32], rank: usize) -> f64 {
    let found = values.iter().find(|value| {
        let below = values.iter().filter(|other| other < value).count();
        let equal = values.iter().filter(|other| other == value).count();
        (below..below + equal).contains(&rank)
    });
    f64::from(*found.expect("rank inside the values"))
}

fn exact(values: &[u32], percent: usize) -> f64 {
    let position = percent * (values.len() - 1);
    let (rank, rest) = (position / 100, position % 100);
    let low = value_at(values, rank);
    if rest == 0 {
        return low;
    }
    let rest = f64::from(u32::try_from(rest).expect("under 100"));
    (low * (100.0 - rest) + value_at(values, rank + 1) * rest) / 100.0
}

proptest! {
    #[test]
    fn percentiles_match_exact_calculation(
        values in proptest::collection::vec(0_u32..100_000, 1..200)
    ) {
        let floats: Vec<f64> = values.iter().copied().map(f64::from).collect();
        let shown = Percentiles::from_values(&floats).expect("values");
        for (value, percent) in [(shown.p50, 50), (shown.p90, 90), (shown.p95, 95), (shown.p99, 99)] {
            let expected = exact(&values, percent);
            prop_assert!((value - expected).abs() < 1e-6, "p{percent}: {value} vs {expected}");
        }
    }

    #[test]
    fn percentiles_are_between_min_and_max(
        values in proptest::collection::vec(0.0_f64..1e6, 1..200)
    ) {
        let shown = Percentiles::from_values(&values).expect("values");
        let low = values.iter().copied().fold(f64::INFINITY, f64::min);
        let high = values.iter().copied().fold(0.0, f64::max);
        prop_assert!(low <= shown.p50 && shown.p50 <= shown.p90);
        prop_assert!(shown.p90 <= shown.p95 && shown.p95 <= shown.p99 && shown.p99 <= high);
    }
}
