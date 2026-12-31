//! The built program: exit codes, output, files and the API key.

use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::Value;

use crate::server::{Server, Step, done, ok, token, tokens};

const PROGRAM: &str = env!("CARGO_BIN_EXE_rust-llm-load-bench");
const KEY: &str = "example-key-123";

/// Runs the program without blocking the local server.
async fn program(arguments: Vec<String>, key: Option<&'static str>) -> Output {
    tokio::task::spawn_blocking(move || {
        let mut command = Command::new(PROGRAM);
        command.args(arguments).env_remove("OPENAI_API_KEY");
        if let Some(key) = key {
            command.env("OPENAI_API_KEY", key);
        }
        command.output().expect("the program starts")
    })
    .await
    .expect("the program ends")
}

/// A command with a load and a limit, followed by `more`.
fn command(url: &str, more: &[&str]) -> Vec<String> {
    let common = [
        "run",
        "--endpoint",
        url,
        "--model",
        "test-model",
        "--prompt",
        "hi",
        "--users",
        "1",
        "--max-requests",
        "2",
    ];
    common
        .iter()
        .chain(more)
        .map(|word| (*word).to_owned())
        .collect()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("UTF-8")
}

/// A folder removed when the test ends.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("load-bench-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&path).expect("folder");
        Self(path)
    }

    fn file(&self, name: &str) -> String {
        self.0.join(name).to_str().expect("UTF-8 path").to_owned()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        // A leftover temporary folder must not hide the result of the test.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cli_exits_0_on_success() {
    let server = Server::start(|_| tokens(1)).await;
    let output = program(command(&server.url, &["--first-token-ms", "60000"]), None).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let report: Value = serde_json::from_slice(&output.stdout).expect("JSON on stdout");
    assert_eq!(report["levels"][0]["metrics"]["total_completed"], 2);
    assert_eq!(server.received()[0].authorization, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn cli_exits_1_when_target_not_met() {
    let server = Server::start(|_| ok(vec![Step::Wait(200), token("a"), done()])).await;
    let output = program(command(&server.url, &["--first-token-ms", "50"]), None).await;
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    let report: Value = serde_json::from_slice(&output.stdout).expect("JSON on stdout");
    assert_eq!(report["highest_meeting_level"], Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn cli_exits_2_when_missing_load_or_targets() {
    let url = "http://127.0.0.1:9/";
    let no_target = program(command(url, &[]), None).await;
    assert_eq!(no_target.status.code(), Some(2));
    assert!(text(&no_target.stderr).contains("--first-token-ms"));

    let mut no_load = command(url, &["--first-token-ms", "50"]);
    no_load.drain(7..9);
    let no_load = program(no_load, None).await;
    assert_eq!(no_load.status.code(), Some(2));
    assert!(text(&no_load.stderr).contains("--rate"));
}

#[tokio::test(flavor = "multi_thread")]
async fn cli_exits_2_on_bad_args() {
    let url = "http://127.0.0.1:9/";
    let folder = Folder::new("bad");
    let file = folder.file("same");
    let target = ["--first-token-ms", "50"];
    let cases: [&[&str]; 4] = [
        &["--unknown"],
        &["--rate", "2"],
        &["--gap-ms", "-1"],
        &["--output-json", &file, "--output-html", &file],
    ];
    for case in cases {
        let output = program(command(url, &[&target[..], case].concat()), None).await;
        assert_eq!(output.status.code(), Some(2), "{case:?}");
        assert!(output.stdout.is_empty(), "{case:?}");
        assert!(text(&output.stderr).contains("error"), "{case:?}");
    }
    let nothing = program(Vec::new(), None).await;
    assert_eq!(nothing.status.code(), Some(2));
}

#[tokio::test(flavor = "multi_thread")]
async fn cli_prints_help_and_version() {
    for (flag, shown) in [
        ("--help", "Usage: rust-llm-load-bench"),
        ("--version", env!("CARGO_PKG_VERSION")),
    ] {
        let output = program(vec![flag.to_owned()], None).await;
        assert_eq!(output.status.code(), Some(0), "{flag}");
        assert!(text(&output.stdout).contains(shown), "{flag}");
        assert!(output.stderr.is_empty(), "{flag}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cli_writes_json_and_html_reports() {
    let server = Server::start(|_| tokens(1)).await;
    let folder = Folder::new("reports");
    let (json, html) = (folder.file("report.json"), folder.file("report.html"));
    let more = [
        "--total-ms",
        "60000",
        "--output-json",
        &json,
        "--output-html",
        &html,
    ];
    let output = program(command(&server.url, &more), None).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "");
    let report: Value =
        serde_json::from_slice(&std::fs::read(&json).expect("JSON file")).expect("JSON");
    assert_eq!(report["config"]["model"], "test-model");
    let page = std::fs::read_to_string(&html).expect("HTML file");
    assert!(page.starts_with("<!DOCTYPE html>"));
}

#[tokio::test(flavor = "multi_thread")]
async fn api_key_is_read_from_env_and_never_in_a_report() {
    let server = Server::start(|_| tokens(1)).await;
    let folder = Folder::new("key");
    let html = folder.file("report.html");
    let more = ["--first-token-ms", "60000", "--output-html", &html];
    let output = program(command(&server.url, &more), Some(KEY)).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    for request in server.received() {
        assert_eq!(request.authorization, Some(format!("Bearer {KEY}")));
    }
    let page = std::fs::read_to_string(&html).expect("HTML file");
    for shown in [text(&output.stdout), text(&output.stderr), page] {
        assert!(!shown.contains(KEY));
    }
    // There is no option for the key: it would be visible in the process list.
    let option = program(command(&server.url, &["--api-key", KEY]), None).await;
    assert_eq!(option.status.code(), Some(2));
}
