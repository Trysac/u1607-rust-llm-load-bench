//! What a run measured, and how it is written as JSON and HTML.

use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::config::{Load, RunConfig, Targets};
use crate::error::{Error, ErrorKind};
use crate::sample::{Outcome, Sample};

/// Converts a count to a floating point number. Exact up to 2^53.
pub(crate) fn count(value: usize) -> f64 {
    let value = u64::try_from(value).unwrap_or(u64::MAX);
    let high = u32::try_from(value >> 32).unwrap_or(u32::MAX);
    let low = u32::try_from(value & u64::from(u32::MAX)).unwrap_or(u32::MAX);
    f64::from(high) * 4_294_967_296.0 + f64::from(low)
}

/// The limit that ended a level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// Every allowed request was sent and answered.
    RequestLimit,
    /// The time ran out.
    TimeLimit,
    /// The allowed number of answer tokens arrived.
    TokenLimit,
}

impl fmt::Display for StopReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::RequestLimit => "request limit",
            Self::TimeLimit => "time limit",
            Self::TokenLimit => "token limit",
        })
    }
}

/// Percentiles of one latency, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Percentiles {
    /// Half of the values are at or below this one.
    pub p50: f64,
    /// 90 % of the values are at or below this one.
    pub p90: f64,
    /// 95 % of the values are at or below this one.
    pub p95: f64,
    /// 99 % of the values are at or below this one.
    pub p99: f64,
}

impl Percentiles {
    /// Calculates the percentiles by linear interpolation between the two closest ranks.
    ///
    /// Returns `None` when there are no values.
    #[must_use]
    pub fn from_values(values: &[f64]) -> Option<Self> {
        let mut sorted = values.to_vec();
        sorted.sort_by(f64::total_cmp);
        let last = sorted.len().checked_sub(1)?;
        let at = |percent: usize| {
            let position = percent * last;
            let below = sorted[position / 100];
            let above = sorted[(position / 100 + 1).min(last)];
            below + (above - below) * count(position % 100) / 100.0
        };
        Some(Self {
            p50: at(50),
            p90: at(90),
            p95: at(95),
            p99: at(99),
        })
    }

    fn to_json(self) -> Value {
        json!({"p50": self.p50, "p90": self.p90, "p95": self.p95, "p99": self.p99})
    }
}

/// Waits of one kind: those that ended and those cut short, of which only a minimum is known.
#[derive(Default)]
struct Waits {
    observed: Vec<f64>,
    interrupted: Vec<f64>,
    failed: Vec<f64>,
}

impl Waits {
    fn unfinished(&mut self, outcome: Outcome, at_least_ms: f64) {
        match outcome {
            Outcome::Completed => {}
            Outcome::Interrupted => self.interrupted.push(at_least_ms),
            Outcome::Failed(_) => self.failed.push(at_least_ms),
        }
    }

    /// A wait cut short counts only when it was already longer than every finished one, so a
    /// server that stops answering makes the percentiles worse and never better.
    fn percentiles(self) -> Option<Percentiles> {
        let mut values = self.observed;
        if let Some(longest) = values.iter().copied().max_by(f64::total_cmp) {
            let cut = self.interrupted.into_iter().chain(self.failed);
            values.extend(cut.filter(|wait| *wait > longest));
        } else {
            values = self.interrupted;
        }
        Percentiles::from_values(&values)
    }
}

/// Useful throughput: only the requests that met every target count.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Goodput {
    /// Requests per second that met every target.
    pub requests_per_second: f64,
    /// Requests that met every target.
    pub met_targets: usize,
    /// Requests that could be judged. An interrupted request that was not late yet is left out.
    pub judged_requests: usize,
}

/// What one level measured.
#[derive(Debug, Clone, PartialEq)]
pub struct Metrics {
    /// Requests started, whatever their result.
    pub total_requests: usize,
    /// Requests whose answer arrived whole.
    pub total_completed: usize,
    /// Requests cut by a limit of the run. They are neither completed nor errors.
    pub interrupted: usize,
    /// Answer tokens received.
    pub total_tokens: usize,
    /// Answer tokens received per second of the level.
    pub tokens_per_second: f64,
    /// Duration of the level in seconds.
    pub duration_secs: f64,
    /// Time to the first token, or `None` without values.
    pub first_token_percentiles: Option<Percentiles>,
    /// Time between tokens, or `None` without values.
    pub gap_percentiles: Option<Percentiles>,
    /// Time to the end of the answer, or `None` without values.
    pub total_percentiles: Option<Percentiles>,
    /// Requests per second that met every target.
    pub goodput: Goodput,
    /// Failed requests by kind of error.
    pub errors_by_kind: HashMap<ErrorKind, usize>,
    /// The limit that ended the level.
    pub stopped_by: StopReason,
}

impl Metrics {
    fn new(
        samples: &[Sample],
        duration: Duration,
        stopped_by: StopReason,
        targets: &Targets,
    ) -> Self {
        let duration_secs = duration.as_secs_f64();
        let per_second = |amount: usize| {
            if duration_secs > 0.0 {
                count(amount) / duration_secs
            } else {
                0.0
            }
        };
        let (mut first, mut gaps, mut totals) =
            (Waits::default(), Waits::default(), Waits::default());
        let mut errors_by_kind = HashMap::new();
        let (mut completed, mut interrupted, mut tokens) = (0, 0, 0);
        let (mut met, mut judged) = (0, 0);
        for sample in samples {
            tokens += sample.tokens;
            gaps.observed.extend(&sample.gaps_ms);
            if let Some(first_ms) = sample.first_token_ms {
                first.observed.push(first_ms);
                gaps.unfinished(sample.outcome, sample.stalled_ms());
            } else {
                first.unfinished(sample.outcome, sample.total_ms);
            }
            totals.unfinished(sample.outcome, sample.total_ms);
            match sample.outcome {
                Outcome::Completed => {
                    completed += 1;
                    totals.observed.push(sample.total_ms);
                }
                Outcome::Interrupted => interrupted += 1,
                Outcome::Failed(kind) => *errors_by_kind.entry(kind).or_insert(0) += 1,
            }
            if let Some(sample_met) = sample.met(targets) {
                judged += 1;
                met += usize::from(sample_met);
            }
        }
        Self {
            total_requests: samples.len(),
            total_completed: completed,
            interrupted,
            total_tokens: tokens,
            tokens_per_second: per_second(tokens),
            duration_secs,
            first_token_percentiles: first.percentiles(),
            gap_percentiles: gaps.percentiles(),
            total_percentiles: totals.percentiles(),
            goodput: Goodput {
                requests_per_second: per_second(met),
                met_targets: met,
                judged_requests: judged,
            },
            errors_by_kind,
            stopped_by,
        }
    }

    fn errors(&self) -> Vec<(String, usize)> {
        let mut errors: Vec<_> = self
            .errors_by_kind
            .iter()
            .map(|(kind, times)| (kind.to_string(), *times))
            .collect();
        errors.sort();
        errors
    }

    fn to_json(&self) -> Value {
        let errors: Map<String, Value> = self
            .errors()
            .into_iter()
            .map(|(kind, times)| (kind, json!(times)))
            .collect();
        json!({
            "total_requests": self.total_requests,
            "total_completed": self.total_completed,
            "interrupted": self.interrupted,
            "total_tokens": self.total_tokens,
            "tokens_per_second": self.tokens_per_second,
            "duration_secs": self.duration_secs,
            "first_token_percentiles": self.first_token_percentiles.map(Percentiles::to_json),
            "gap_percentiles": self.gap_percentiles.map(Percentiles::to_json),
            "total_percentiles": self.total_percentiles.map(Percentiles::to_json),
            "goodput": {
                "requests_per_second": self.goodput.requests_per_second,
                "met_targets": self.goodput.met_targets,
                "judged_requests": self.goodput.judged_requests,
            },
            "errors_by_kind": errors,
            "stopped_by": self.stopped_by.to_string(),
        })
    }
}

/// One load and what it measured.
#[derive(Debug, Clone, PartialEq)]
pub struct Level {
    /// The load that was applied.
    pub load: Load,
    /// What was measured under that load.
    pub metrics: Metrics,
    /// Whether every judged request met every target. Without judged requests it is `false`.
    pub meets_targets: bool,
}

impl Level {
    pub(crate) fn new(
        load: Load,
        samples: &[Sample],
        duration: Duration,
        stopped_by: StopReason,
        targets: &Targets,
    ) -> Self {
        let metrics = Metrics::new(samples, duration, stopped_by, targets);
        let Goodput {
            met_targets,
            judged_requests,
            ..
        } = metrics.goodput;
        Self {
            load,
            meets_targets: judged_requests > 0 && met_targets == judged_requests,
            metrics,
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "load": match self.load {
                Load::Open(open) => json!({"open": {"rate": open.rate}}),
                Load::Closed(closed) => json!({"closed": {"users": closed.users}}),
            },
            "metrics": self.metrics.to_json(),
            "meets_targets": self.meets_targets,
        })
    }

    fn name(&self) -> String {
        match self.load {
            Load::Open(open) => format!("open, {} requests/s", open.rate),
            Load::Closed(closed) => format!("closed, {} users", closed.users),
        }
    }
}

/// The settings shown in a report. It never holds the API key nor credentials of the endpoint.
#[derive(Debug, Clone, PartialEq)]
pub struct ReportConfig {
    /// The endpoint, without user, password, query or fragment.
    pub endpoint: String,
    /// The model name.
    pub model: String,
    /// The prompt sent in every request.
    pub prompt: String,
    /// The most tokens asked for in one answer.
    pub max_tokens_per_request: usize,
    /// The latency targets.
    pub targets: Targets,
    /// The most requests per level.
    pub max_requests: Option<usize>,
    /// The longest duration of a level, in seconds.
    pub max_time_secs: Option<u64>,
    /// The most answer tokens per level.
    pub max_tokens_total: Option<usize>,
}

impl ReportConfig {
    fn rows(&self) -> Vec<(&'static str, String)> {
        fn or_none<T: fmt::Display>(value: Option<T>, unit: &str) -> String {
            value.map_or_else(|| "none".to_owned(), |value| format!("{value}{unit}"))
        }
        vec![
            ("Endpoint", self.endpoint.clone()),
            ("Model", self.model.clone()),
            ("Prompt", self.prompt.clone()),
            (
                "Tokens per request, at most",
                self.max_tokens_per_request.to_string(),
            ),
            (
                "Target: first token",
                or_none(self.targets.first_token_ms, " ms"),
            ),
            (
                "Target: time between tokens",
                or_none(self.targets.gap_ms, " ms"),
            ),
            ("Target: total", or_none(self.targets.total_ms, " ms")),
            ("Request limit", or_none(self.max_requests, "")),
            ("Time limit", or_none(self.max_time_secs, " s")),
            ("Token limit", or_none(self.max_tokens_total, "")),
        ]
    }

    fn to_json(&self) -> Value {
        json!({
            "endpoint": self.endpoint,
            "model": self.model,
            "prompt": self.prompt,
            "max_tokens_per_request": self.max_tokens_per_request,
            "targets": {
                "first_token_ms": self.targets.first_token_ms,
                "gap_ms": self.targets.gap_ms,
                "total_ms": self.targets.total_ms,
            },
            "max_requests": self.max_requests,
            "max_time_secs": self.max_time_secs,
            "max_tokens_total": self.max_tokens_total,
        })
    }
}

/// The result of a run or a sweep.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// The settings shared by every level.
    pub config: ReportConfig,
    /// The levels, in the order in which they ran.
    pub levels: Vec<Level>,
    /// Position in `levels` of the highest load that met the targets.
    pub highest_meeting_level: Option<usize>,
}

impl Report {
    pub(crate) fn new(config: &RunConfig, levels: Vec<Level>) -> Result<Self, Error> {
        let highest_meeting_level = levels
            .iter()
            .enumerate()
            .filter(|(_, level)| level.meets_targets)
            .max_by(|(_, a), (_, b)| a.load.size().total_cmp(&b.load.size()))
            .map(|(index, _)| index);
        Ok(Self {
            config: ReportConfig {
                endpoint: config.printable_endpoint()?,
                model: config.model.clone(),
                prompt: config.prompt.clone(),
                max_tokens_per_request: config.max_tokens_per_request,
                targets: config.targets,
                max_requests: config.max_requests,
                max_time_secs: config.max_time_secs,
                max_tokens_total: config.max_tokens_total,
            },
            levels,
            highest_meeting_level,
        })
    }

    /// The report as a JSON value, with the same names as the fields.
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        json!({
            "config": self.config.to_json(),
            "levels": self.levels.iter().map(Level::to_json).collect::<Vec<_>>(),
            "highest_meeting_level": self.highest_meeting_level,
        })
    }

    /// The report as indented JSON text.
    ///
    /// # Errors
    ///
    /// Returns an error when the text cannot be written.
    pub fn to_json(&self) -> Result<String, Error> {
        Ok(serde_json::to_string_pretty(&self.to_json_value())?)
    }

    /// The report as one HTML page that needs no other file.
    #[must_use]
    pub fn to_html(&self) -> String {
        let mut html = String::new();
        // Writing to a `String` cannot fail.
        let _ = self.write_html(&mut html);
        html
    }

    fn write_html(&self, html: &mut String) -> fmt::Result {
        html.push_str(HTML_HEAD);
        html.push_str("<h2>Settings</h2>\n<table>\n");
        for (name, value) in self.config.rows() {
            writeln!(
                html,
                "<tr><th>{name}</th><td>{}</td></tr>",
                escape_html(&value)
            )?;
        }
        html.push_str("</table>\n<h2>Levels</h2>\n<p>");
        if let Some(level) = self
            .highest_meeting_level
            .and_then(|index| self.levels.get(index))
        {
            write!(
                html,
                "Highest level within the targets: <strong>{}</strong>.",
                level.name()
            )?;
        } else {
            html.push_str("No level met the targets.");
        }
        html.push_str(
            "</p>\n<table>\n<tr><th>Load</th><th>Targets met</th><th>Goodput (requests/s)</th>\
             <th>Tokens/s</th><th>Requests</th><th>Completed</th><th>Interrupted</th>\
             <th>Seconds</th><th>Stopped by</th></tr>\n",
        );
        for level in &self.levels {
            let metrics = &level.metrics;
            writeln!(
                html,
                "<tr><td>{}</td><td>{}</td><td>{:.2}</td><td>{:.2}</td><td>{}</td><td>{}</td>\
                 <td>{}</td><td>{:.2}</td><td>{}</td></tr>",
                level.name(),
                if level.meets_targets { "yes" } else { "no" },
                metrics.goodput.requests_per_second,
                metrics.tokens_per_second,
                metrics.total_requests,
                metrics.total_completed,
                metrics.interrupted,
                metrics.duration_secs,
                metrics.stopped_by,
            )?;
        }
        html.push_str("</table>\n");
        for level in &self.levels {
            write_level(html, level)?;
        }
        html.push_str("</body>\n</html>\n");
        Ok(())
    }
}

const HTML_HEAD: &str = "<!DOCTYPE html>
<html lang=\"en\">
<head>
<meta charset=\"utf-8\">
<title>LLM load test</title>
<style>
body { font-family: sans-serif; margin: 2rem auto; max-width: 70rem; padding: 0 1rem; }
table { border-collapse: collapse; margin-bottom: 1rem; }
th, td { border: 1px solid #999; padding: 0.3rem 0.6rem; text-align: left; }
</style>
</head>
<body>
<h1>LLM load test</h1>
";

fn write_level(html: &mut String, level: &Level) -> fmt::Result {
    writeln!(html, "<h3>{}</h3>", level.name())?;
    html.push_str(
        "<table>\n<tr><th>Milliseconds</th><th>p50</th><th>p90</th><th>p95</th><th>p99</th></tr>\n",
    );
    for (name, percentiles) in [
        ("First token", level.metrics.first_token_percentiles),
        ("Between tokens", level.metrics.gap_percentiles),
        ("Total", level.metrics.total_percentiles),
    ] {
        if let Some(Percentiles { p50, p90, p95, p99 }) = percentiles {
            writeln!(
                html,
                "<tr><th>{name}</th><td>{p50:.1}</td><td>{p90:.1}</td><td>{p95:.1}</td>\
                 <td>{p99:.1}</td></tr>"
            )?;
        } else {
            writeln!(
                html,
                "<tr><th>{name}</th><td colspan=\"4\">no values</td></tr>"
            )?;
        }
    }
    html.push_str("</table>\n");
    let errors = level.metrics.errors();
    if errors.is_empty() {
        html.push_str("<p>No errors.</p>\n");
        return Ok(());
    }
    html.push_str("<table>\n<tr><th>Error</th><th>Requests</th></tr>\n");
    for (kind, times) in errors {
        writeln!(
            html,
            "<tr><td>{}</td><td>{times}</td></tr>",
            escape_html(&kind)
        )?;
    }
    html.push_str("</table>\n");
    Ok(())
}

fn escape_html(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// The result of comparing two JSON reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareReport {
    /// List of differences in human-readable form.
    pub differences: Vec<String>,
}

impl fmt::Display for CompareReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.differences.is_empty() {
            write!(f, "No differences")
        } else {
            write!(f, "Differences:\n{}", self.differences.join("\n"))
        }
    }
}

/// Compares two JSON report strings and returns a [`CompareReport`] listing differences.
///
/// # Errors
///
/// Returns [`Error`] if either string is not valid JSON.
pub fn compare(a: &str, b: &str) -> Result<CompareReport, Error> {
    let va: Value = serde_json::from_str(a)?;
    let vb: Value = serde_json::from_str(b)?;
    let mut differences = Vec::new();
    diff_values(&va, &vb, "", &mut differences);
    Ok(CompareReport { differences })
}

fn diff_values(a: &Value, b: &Value, path: &str, diffs: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(ma), Value::Object(mb)) => {
            for (k, v) in ma {
                let new_path = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                if let Some(vb) = mb.get(k) {
                    diff_values(v, vb, &new_path, diffs);
                } else {
                    diffs.push(format!("{new_path}: removed"));
                }
            }
            for k in mb.keys() {
                if !ma.contains_key(k) {
                    let new_path = if path.is_empty() {
                        k.clone()
                    } else {
                        format!("{path}.{k}")
                    };
                    diffs.push(format!("{new_path}: added"));
                }
            }
        }
        (Value::Array(va), Value::Array(vb)) => {
            if va.len() == vb.len() {
                for (i, (ea, eb)) in va.iter().zip(vb.iter()).enumerate() {
                    diff_values(ea, eb, &format!("{path}[{i}]"), diffs);
                }
            } else {
                diffs.push(format!("{path}: array length {} vs {}", va.len(), vb.len()));
            }
        }
        (Value::Null, Value::Null) => {}
        (Value::Bool(x), Value::Bool(y)) if x == y => {}
        (Value::Number(x), Value::Number(y)) if x == y => {}
        (Value::String(x), Value::String(y)) if x == y => {}
        _ => {
            diffs.push(format!("{path}: {a} -> {b}"));
        }
    }
}
