//! The HTML and JSON reports, and their comparison.

use rust_llm_load_bench::{ClosedLoop, Load, OpenLoop, compare, run, sweep};
use serde_json::Value;

use crate::server::{Server, config, requests, tokens};

const ONE_USER: Load = Load::Closed(ClosedLoop { users: 1 });

#[tokio::test]
async fn html_report_has_no_external_resources() {
    let server = Server::start(|_| tokens(2)).await;
    let levels = [
        Load::Closed(ClosedLoop { users: 1 }),
        Load::Closed(ClosedLoop { users: 2 }),
    ];
    let report = sweep(config(&server.url, ONE_USER, requests(2)), &levels)
        .await
        .expect("report");
    let html = report.to_html();
    assert!(html.starts_with("<!DOCTYPE html>"));
    for resource in [
        "<script", "<link", "<img", "<iframe", " src=", " href=", "url(", "@import",
    ] {
        assert!(!html.contains(resource), "{resource}");
    }
    for shown in [
        "Highest level within the targets: <strong>closed, 2 users</strong>.",
        "<h3>closed, 1 users</h3>",
        "request limit",
        "test-model",
    ] {
        assert!(html.contains(shown), "{shown} is not in {html}");
    }
}

#[tokio::test]
async fn html_report_escapes_config_values() {
    let server = Server::start(|_| tokens(1)).await;
    let mut settings = config(&server.url, ONE_USER, requests(1));
    settings.model = "<b>\"model\"</b>".to_owned();
    settings.prompt = "<script>alert('x & y')</script>".to_owned();
    let html = run(settings).await.expect("report").to_html();
    assert!(!html.contains("<script") && !html.contains("<b>"));
    assert!(html.contains("&lt;b&gt;&quot;model&quot;&lt;/b&gt;"));
    assert!(html.contains("x &amp; y"));
}

#[tokio::test]
async fn json_report_has_the_settings_and_every_level() {
    let server = Server::start(|_| tokens(2)).await;
    let load = Load::Open(OpenLoop { rate: 20.0 });
    let report = run(config(&server.url, load, requests(2)))
        .await
        .expect("report");
    let json: Value = serde_json::from_str(&report.to_json().expect("JSON")).expect("valid JSON");
    assert_eq!(json["config"]["endpoint"], server.url);
    assert_eq!(json["config"]["max_requests"], 2);
    assert_eq!(json["config"]["max_time_secs"], Value::Null);
    assert_eq!(json["highest_meeting_level"], 0);
    let level = &json["levels"][0];
    assert_eq!(level["load"]["open"]["rate"], 20.0);
    assert_eq!(level["meets_targets"], true);
    assert_eq!(level["metrics"]["total_tokens"], 4);
    assert!(level["metrics"]["first_token_percentiles"]["p99"].is_f64());
    assert_eq!(level["metrics"]["goodput"]["met_targets"], 2);
}

#[tokio::test]
async fn compare_reports() {
    let server = Server::start(|_| tokens(1)).await;
    let first = run(config(&server.url, ONE_USER, requests(1)))
        .await
        .expect("report")
        .to_json()
        .expect("JSON");
    let second = run(config(&server.url, ONE_USER, requests(3)))
        .await
        .expect("report")
        .to_json()
        .expect("JSON");
    let same = compare(&first, &first).expect("same");
    assert_eq!(same.to_string(), "No differences");
    let shown = compare(&first, &second).expect("changes").to_string();
    assert!(shown.contains("config.max_requests: 1 -> 3"), "{shown}");
    assert!(
        shown.contains("levels[0].metrics.total_requests: 1 -> 3"),
        "{shown}"
    );
}

#[test]
fn compare_reports_identical_and_changed_kinds() {
    let before = r#"{"x":1,"gone":true,"arr":[1,2],"b":{"c":"old"}}"#;
    let after = r#"{"x":2,"added":null,"arr":[1,2,3],"b":{"c":"new"}}"#;
    let shown = compare(before, after).expect("changes").to_string();
    for line in [
        "x: 1 -> 2",
        "gone: removed",
        "added: added",
        "arr: array length 2 vs 3",
        "b.c: \"old\" -> \"new\"",
    ] {
        assert!(
            shown.lines().any(|found| found.trim() == line),
            "{line} is not in {shown}"
        );
    }
    assert!(compare("{", "{}").is_err());
    assert!(compare("{}", "[1,").is_err());
}
