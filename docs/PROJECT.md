# Project record

## Objective

Load test a model server by first token latency, token pace and the requests per second that meet configured targets.

## Scope

- In scope: open-loop (`OpenLoop { rate }`) and closed-loop (`ClosedLoop { users }`) load against an OpenAI-compatible streaming endpoint; measuring time to first token, gap between tokens, total duration, tokens per second, errors by kind, p50/p90/p95/p99 percentiles and goodput; `Targets` for first token, gap and total latency; `Limits` on requests, time and total tokens; `sweep` over load levels with `highest_meeting_level`; JSON reports, self-contained HTML reports and `compare` of two JSON reports; the `rust-llm-load-bench` CLI and its exit codes; reading `OPENAI_API_KEY` from the environment.
- Out of scope: the quality of the model answers, distributed load generation, protocols other than OpenAI-compatible HTTP streaming, and real model evaluation.

## Timeline

| Date | Event                                                 |
| ---- | ----------------------------------------------------- |
| 2026 | Repository created from the factory utility template. |

## Effort metrics

Measured values only; a value that has not been measured stays "pending measurement".

| Metric                  | Value               |
| ----------------------- | ------------------- |
| Tokens (input / output) | 4808924 / 215881    |
| Hours (human)           | pending measurement |
| Cost (USD)              | 0.2992              |
