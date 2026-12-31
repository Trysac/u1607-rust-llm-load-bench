//! The command line of `rust-llm-load-bench`.
//!
//! The API key is read from the `OPENAI_API_KEY` environment variable only.

use std::ffi::OsString;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use clap::{Args, Parser, Subcommand};

use crate::config::{ClosedLoop, Limits, Load, OpenLoop, RunConfig, Targets};
use crate::error::{Error, ErrorKind};
use crate::report::Report;

const WITHIN_TARGETS: u8 = 0;
const OUTSIDE_TARGETS: u8 = 1;
const FAILURE: u8 = 2;

#[derive(Parser, Debug)]
#[command(
    name = "rust-llm-load-bench",
    version,
    about = "Load test an OpenAI-compatible streaming endpoint"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Apply one load and report its latency. Needs at least one limit and one target
    Run(RunArgs),
}

#[derive(Args, Debug)]
struct RunArgs {
    /// Full URL of the chat completions endpoint
    #[arg(long)]
    endpoint: String,
    /// Model name
    #[arg(long)]
    model: String,
    /// Prompt sent in every request
    #[arg(long)]
    prompt: String,
    /// Most tokens asked for in one answer
    #[arg(long, default_value_t = 16)]
    max_tokens_per_request: usize,
    /// Open loop: requests started per second, whether or not the earlier ones ended
    #[arg(long, conflicts_with = "users", required_unless_present = "users")]
    rate: Option<f64>,
    /// Closed loop: users that send a request as soon as the previous one ends
    #[arg(long)]
    users: Option<usize>,
    /// Target for the time to the first token, in milliseconds
    #[arg(long)]
    first_token_ms: Option<f64>,
    /// Target for the time between tokens, in milliseconds
    #[arg(long)]
    gap_ms: Option<f64>,
    /// Target for the whole answer, in milliseconds
    #[arg(long)]
    total_ms: Option<f64>,
    /// Stop after this number of requests
    #[arg(long)]
    max_requests: Option<usize>,
    /// Stop after this number of seconds
    #[arg(long)]
    max_time_secs: Option<u64>,
    /// Stop after this number of answer tokens
    #[arg(long)]
    max_tokens_total: Option<usize>,
    /// Write the JSON report to this file instead of the standard output
    #[arg(long)]
    output_json: Option<PathBuf>,
    /// Write the HTML report to this file
    #[arg(long)]
    output_html: Option<PathBuf>,
}

impl RunArgs {
    fn config(&self) -> Result<RunConfig, Error> {
        let load = match (self.rate, self.users) {
            (Some(rate), _) => Load::Open(OpenLoop { rate }),
            (None, Some(users)) => Load::Closed(ClosedLoop { users }),
            (None, None) => return Err(invalid("--rate or --users is required")),
        };
        let targets = Targets {
            first_token_ms: self.first_token_ms,
            gap_ms: self.gap_ms,
            total_ms: self.total_ms,
        };
        if targets == Targets::default() {
            return Err(invalid(
                "at least one of --first-token-ms, --gap-ms and --total-ms is required",
            ));
        }
        RunConfig::new(
            self.endpoint.clone(),
            self.model.clone(),
            self.prompt.clone(),
            self.max_tokens_per_request,
            load,
            targets,
            Limits {
                requests: self.max_requests,
                time_secs: self.max_time_secs,
                tokens_total: self.max_tokens_total,
            },
        )
    }
}

/// Runs the program and returns its exit code.
///
/// `args` starts with the program name. The code is 0 when every judged request met the targets,
/// 1 when one did not or none could be judged, and 2 when the arguments are wrong or the run could
/// not be done; in that case the reason is written to `stderr`.
pub fn run<I, T>(args: I, stdout: &mut dyn Write, stderr: &mut dyn Write) -> u8
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(message) if message.use_stderr() => {
            // There is nowhere else to report a closed error output.
            let _ = write!(stderr, "{message}");
            return FAILURE;
        }
        Err(help) => return exit_code(print(stdout, &help.to_string()).map(|()| true), stderr),
    };
    let Commands::Run(args) = cli.command;
    exit_code(execute(&args, stdout), stderr)
}

fn exit_code(result: Result<bool, Error>, stderr: &mut dyn Write) -> u8 {
    match result {
        Ok(true) => WITHIN_TARGETS,
        Ok(false) => OUTSIDE_TARGETS,
        Err(error) => {
            // There is nowhere else to report a closed error output.
            let _ = writeln!(stderr, "error: {error}");
            FAILURE
        }
    }
}

fn execute(args: &RunArgs, stdout: &mut dyn Write) -> Result<bool, Error> {
    let config = args.config()?;
    if args.output_json.is_some() && args.output_json == args.output_html {
        return Err(invalid(
            "--output-json and --output-html name the same file",
        ));
    }
    // The files are created first: a wrong path must not cost a whole run.
    let json_file = args.output_json.as_deref().map(create).transpose()?;
    let html_file = args.output_html.as_deref().map(create).transpose()?;
    let report = measure(config)?;
    let json = report.to_json()? + "\n";
    match json_file {
        Some(mut file) => file.write_all(json.as_bytes())?,
        None => print(stdout, &json)?,
    }
    if let Some(mut file) = html_file {
        file.write_all(report.to_html().as_bytes())?;
    }
    Ok(report.highest_meeting_level.is_some())
}

fn measure(config: RunConfig) -> Result<Report, Error> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(crate::run(config))
}

fn create(path: &Path) -> Result<File, Error> {
    File::create(path).map_err(|error| {
        Error::new(
            ErrorKind::Other,
            format!("cannot create {}: {error}", path.display()),
        )
    })
}

fn print(output: &mut dyn Write, text: &str) -> Result<(), Error> {
    output.write_all(text.as_bytes())?;
    Ok(output.flush()?)
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorKind::InvalidConfig, message)
}
