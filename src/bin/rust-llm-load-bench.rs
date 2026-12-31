//! The `rust-llm-load-bench` program: a thin wrapper over the library's `cli::run`.

use std::process::ExitCode;

fn main() -> ExitCode {
    ExitCode::from(rust_llm_load_bench::cli::run(
        std::env::args_os(),
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    ))
}
