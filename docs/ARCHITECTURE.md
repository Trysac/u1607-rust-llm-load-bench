# Architecture

## Overview

`rust-llm-load-bench` is a Rust library and CLI for load testing OpenAI-compatible streaming endpoints. It measures key LLM serving metrics: time to first token, token gaps, total latency, and goodput (requests per second meeting latency targets).

## Components

- `config`: Types for load patterns (`OpenLoop`, `ClosedLoop`) and targets.
- `run`: Sends the streaming requests of each level, applies the limits and collects the samples.
- `sse`: Splits the response bytes into events and reads what each event says.
- `sample`: Holds what was measured in one request.
- `error`: The `Error` type and its `ErrorKind`.
- `report`: Aggregates measurements into a `Report`, computes percentiles, generates HTML and JSON, and compares reports.
- `cli`: Command-line interface using `clap`.
- `src/bin/rust-llm-load-bench.rs`: Thin binary wrapper.

## Design decisions

- **Open-loop latency**: Latency is measured from the planned send time (not actual send time) so queuing delays are not hidden.
- **Goodput**: Only requests that meet all configured targets count as good. `sweep` identifies the highest load level where at least one request was judged, every judged request met every target and none failed.
- **Self-contained HTML**: The HTML report embeds all styles inline and has no external resources.
- **Secrets**: API keys are read only from the environment and never stored in reports or logs.
