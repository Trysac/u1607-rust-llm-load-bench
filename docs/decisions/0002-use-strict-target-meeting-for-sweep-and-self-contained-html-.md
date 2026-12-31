# Use strict target meeting for sweep and self-contained HTML reports

Status: accepted (generated, pending human review)

## Context

The specification requires goodput as requests per second meeting all targets and sweep to mark the highest level within targets. Reports must be self-contained HTML with no external resources, and API keys must never appear in reports.

## Decision

Implement goodput as the rate of requests that meet every configured latency target. Sweep levels are considered meeting if all requests meet targets and there are no errors. HTML reports inline all styles and data. API keys are read only from environment variables and never stored in config or reports.

## Consequences

The sweep criterion is strict; a single failed request marks a level as not meeting. This may be too conservative for some deployments but matches the acceptance test. HTML reports are larger but fully portable. API keys are secure but the tool requires the environment variable to be set.
