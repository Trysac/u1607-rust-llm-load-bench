# rust-llm-load-bench

Load tests an OpenAI-compatible streaming endpoint by time to first token, token pace and the requests per second that meet configured latency targets. It measures time to first token, gap between tokens, total request duration, tokens per second, errors by kind, p50, p90, p95 and p99 percentiles, and goodput.

## Installation

The package is not published. Install from the repository:

```bash
git clone https://github.com/Trysac/u1607-rust-llm-load-bench
cd u1607-rust-llm-load-bench
cargo install --path .
```

## Usage

Set `OPENAI_API_KEY` to send a bearer token. If it is unset or empty, requests are sent without an `Authorization` header. The key is never written to a report.

```bash
rust-llm-load-bench run --endpoint http://localhost:8080/v1/chat/completions --model test --prompt hello --users 5 --first-token-ms 500 --gap-ms 50 --max-requests 10
```

Use `--rate <requests-per-second>` for open-loop load or `--users <n>` for closed-loop load; the options are mutually exclusive and one is required. At least one of `--first-token-ms`, `--gap-ms` and `--total-ms` is required. `--max-tokens-per-request` defaults to 16. `--max-requests`, `--max-time-secs` and `--max-tokens-total` stop the run when reached. The JSON report is printed to stdout unless `--output-json <path>` is given; `--output-html <path>` writes a self-contained HTML report.

Set `--max-time-secs` when the server may stop answering: a request that never ends holds the run until the time limit.

Exit codes: `0` when every judged request met every target; `1` when a request failed or missed a target, or when no request could be judged; `2` for invalid arguments or a run that could not be done. A request cut by a limit is not judged, unless it was already late.

## Library Usage

```rust,no_run
use rust_llm_load_bench::{run, ClosedLoop, Limits, Load, RunConfig, Targets};
#[tokio::main]
async fn main() -> Result<(), rust_llm_load_bench::Error> {
    let config = RunConfig::new(
        "http://localhost:8080/v1/chat/completions",
        "test",
        "hello",
        16,
        Load::Closed(ClosedLoop { users: 5 }),
        Targets { first_token_ms: Some(500.0), gap_ms: Some(50.0), total_ms: None },
        Limits { requests: Some(10), time_secs: Some(60), tokens_total: None },
    )?;
    let report = run(config).await?;
    println!("{}", report.to_json()?);
    Ok(())
}
```

`run` returns a `Report`; `report.to_json()` returns JSON text, `report.to_json_value()` a JSON value and `report.to_html()` self-contained HTML. `sweep(config, &levels)` runs several `Load` levels one after another, with the limits applied to each level, and `highest_meeting_level` is the position in `levels` of the highest load that met the targets. A level meets the targets when at least one request was judged and every judged request met them; a failed request never does. `compare(a, b)` parses two JSON report strings and returns a `CompareReport` whose `differences` list added, removed, resized or changed values by JSON path; `CompareReport` implements `Display`.

## Public API

Exports: `OpenLoop`, `ClosedLoop`, `Load`, `Targets`, `Limits`, `RunConfig`, `Report`, `ReportConfig`, `Level`, `Metrics`, `Percentiles`, `Goodput`, `StopReason`, `CompareReport`, `run`, `sweep`, `compare`, `Error`, `ErrorKind` and the modules `cli` and `report`.

- `OpenLoop { rate }` starts `rate` requests per second on a fixed schedule, whether or not the earlier ones ended. `ClosedLoop { users }` keeps `users` users busy: each sends its next request when the previous one ends. Latency is measured from the planned start of the request.
- `Targets { first_token_ms, gap_ms, total_ms }`: each field is optional, but at least one must be `Some`; values must be non-negative. A request meets a target when its measured value is less than or equal to the target.
- `Limits { requests, time_secs, tokens_total }`: each limit is optional, but at least one must be `Some`; values must be greater than zero, and `time_secs` at most one year.
- `RunConfig::new` returns `ErrorKind::InvalidConfig` for an endpoint that is not an HTTP address or carries credentials, an empty model or prompt, `max_tokens_per_request == 0`, a rate or a number of users that is not above 0 or is over 100,000, missing or negative targets, and missing or zero limits. `run` and `sweep` check the same again, because the fields are public.
- `run` reads `OPENAI_API_KEY` from the environment. If the path of the endpoint contains `/chat/completions`, the body uses `messages`; otherwise it uses `prompt`. The request sets `"stream": true` and `max_tokens` from `max_tokens_per_request`. Redirects are not followed.
- The stream parser reads the `data:` lines of Server-Sent Events. Each event with text in `choices[0].delta.content` or `choices[0].text` counts as one token, whatever the server puts in it. An answer ends at `data: [DONE]`, or at the end of the stream after a `finish_reason`; one with tokens that ends before is an `ErrorKind::Stream`. An event over 1 MiB is refused.
- `Report` has `config`, `levels` and `highest_meeting_level`. Each `Level` has `load`, `metrics` and `meets_targets`. `Metrics` has `total_requests`, `total_completed`, `interrupted`, `total_tokens`, `tokens_per_second`, `duration_secs`, `first_token_percentiles`, `gap_percentiles`, `total_percentiles`, `goodput`, `errors_by_kind` and `stopped_by`. `Goodput` has `requests_per_second` (requests that met every target, divided by the duration), `met_targets` and `judged_requests`.
- Percentiles are p50, p90, p95 and p99, interpolated between the two closest values. A wait that was cut short counts when it was already longer than every finished one, so a server that stops answering does not improve them.
- `errors_by_kind` uses `ErrorKind`: `InvalidConfig`, `Connect`, `HttpStatus(u16)`, `Stream`, `Json`, `EmptyStream` and `Other` (the enum is `#[non_exhaustive]`). `StopReason` is `RequestLimit`, `TimeLimit` or `TokenLimit`.
- `sweep` returns `ErrorKind::InvalidConfig` when `levels` is empty, holds an invalid load or mixes open and closed loops.
- `compare` returns `ErrorKind::Json` when either input is not valid JSON.
- `cli::run(args, stdout, stderr)` runs the program and returns its exit code as a `u8`; the reason for a `2` is written to `stderr`.
- The HTML report embeds its CSS and loads no external resources.

## How to verify

```bash
make ci
```

The test suite starts local servers on `127.0.0.1`; it does not use an external network or a real model. The documented margin is 50 ms for each delay of the server, to allow for scheduling jitter: the median time to first token and the median gap stay within 50 ms of the configured delay, and the median total of an answer with three delays within 150 ms.

## Security

See [docs/SECURITY.md](docs/SECURITY.md) for the threat model and security limits.
