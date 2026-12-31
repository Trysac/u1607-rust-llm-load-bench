# Security

This tool is a load generator for OpenAI-compatible streaming endpoints. It handles an API key from the environment and parses untrusted response data.

## Threat model

Defended:
- The API key is read only from `OPENAI_API_KEY`. It is sent only as a bearer token to the configured endpoint and is not stored in `Report`, JSON output, HTML output, `ReportConfig` or `Metrics`.
- Untrusted response data is parsed incrementally. One SSE event is capped at 1 MiB (`MAX_EVENT_BYTES` in `src/sse.rs`); a longer one ends the request with `ErrorKind::Stream`.
- Event data is parsed as JSON only to read the text, the finish reason and an error of the first choice. A complete event that is not valid JSON or UTF-8 ends the request with `ErrorKind::Json`; a last event cut by the end of the stream, or a message with an `error`, ends it with `ErrorKind::Stream`. Messages without text count no token.
- The HTML report escapes `&`, `<`, `>`, `"` and `'` in every setting it shows, among them the endpoint, the model and the prompt.
- The crate forbids unsafe code with `#![forbid(unsafe_code)]`.
- Configuration validation rejects an endpoint that is not HTTP(S) or that carries credentials, an empty model or prompt, zero tokens per request, a rate that is not above 0 and up to 100,000, users outside 1 to 100,000, a time limit above one year, limits of zero, targets that are negative or not finite, and a run without any target or any limit.
- Redirects are not followed, so the prompt and the key go only to the configured endpoint.

Not defended:
- The endpoint URL is trusted as configured. The tool sends the prompt and, if set, the API key to that endpoint. There is no endpoint allowlist, certificate pinning or TLS verification override. HTTPS is supported through `reqwest` with `rustls-tls`; plain HTTP is also allowed.
- Reports contain the endpoint without its query and fragment, the model, the prompt and the limits. The prompt is not redacted and may hold sensitive data; the API key is not included.
- Response bodies are not size-limited as a whole. Each SSE event is limited to 1 MiB, but a server can send many events. A run always has at least one limit; with only a request limit, a server that never ends its answers can hold the run open, so set a time limit too.
- Non-2xx HTTP responses are recorded as `ErrorKind::HttpStatus(code)` and the request is not parsed; the response body is not examined.
- Errors returned by `reqwest`, `serde_json` and I/O are converted to `Error` with their library message; the address is left out of `reqwest` messages because its query may carry a secret. The CLI binary maps any returned `Error` to exit code 2; clap parse errors are printed by `cli::run` before returning.
- The tool does not sandbox requests, enforce authorization on the target, or protect the target from the load it generates.

## Mitigations

- API key: `OPENAI_API_KEY` is read in `run`, filtered for non-empty, and attached only to the outgoing request with an `Authorization` header marked as sensitive; it is never added to `ReportConfig`.
- Stream parsing: `EventReader::push` bounds the buffered bytes with `MAX_EVENT_BYTES`, and `Event::parse` reads each complete event.
- HTML: `escape_html` is applied to every setting and error kind written to the report; the other values are numbers or fixed texts.
- Errors: stream and HTTP status failures are counted per request in `metrics.errors_by_kind`; they do not stop the run unless a configured limit or stop condition is reached.
