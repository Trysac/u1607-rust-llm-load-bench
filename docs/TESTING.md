# Testing

## Running

```sh
cargo test
make ci
```

## Policy

The integration tests in `tests/api/` use the public API only. They start local HTTP/1.1 servers bound to `127.0.0.1` and check returned values, error kinds and report output. The unit tests in `src/sample.rs` and `src/sse.rs` cover how a request is judged and how a stream is parsed.

The tests named in the specification are:

- `a_stopped_server_does_not_improve_the_percentiles`: open loop at 20 requests/s against a server that stops between 200 and 1000 ms; the first-token p50 is at least 200 ms and the p90 at least 550 ms, because latency is measured from the planned start.
- `sweep_marks_highest_level_within_targets`: three closed-loop levels against a server that gets slow after ten requests; the level with two users is the highest that meets the target.
- `html_report_has_no_external_resources`: the HTML report has no scripts, links or other external resources.
- `report_names_the_limit_that_stopped_the_run`: `stopped_by` names the request, time or token limit in the value, the JSON and the HTML.
- `measurements_stay_within_documented_margin`: medians against known delays stay within the margin of 50 ms per delay documented in the README.
- `percentiles_match_exact_calculation`: property test that compares `Percentiles::from_values` with an exact calculation.
- `measures_latency_percentiles_and_errors`: request, token and error counts, the percentiles, and the body that the server receives.

Timing tests use local servers with configured delays and tolerances; they do not contact an external network, a remote service, a GPU or a real model. The README Rust example is compiled as a documentation test because `src/lib.rs` includes `README.md`.

## Tiers

`cargo test` runs the unit, integration and documentation tests. `make ci` runs the full gate. There is no separate conformance feature or external-tool test tier in the crate.

## Layout

`tests/api/main.rs` is the integration test program. Its modules are `cli`, `measure`, `report` and `stream`, with the local server in `server`. The library modules are `cli`, `config`, `error`, `report`, `run`, `sample` and `sse`; `src/bin/rust-llm-load-bench.rs` is the binary wrapper.
