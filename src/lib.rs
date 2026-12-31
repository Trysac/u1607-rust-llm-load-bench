#![doc = include_str!("../README.md")]
#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod cli;
mod config;
mod error;
pub mod report;
mod run;
mod sample;
mod sse;

pub use config::{ClosedLoop, Limits, Load, OpenLoop, RunConfig, Targets};
pub use error::{Error, ErrorKind};
pub use report::{
    CompareReport, Goodput, Level, Metrics, Percentiles, Report, ReportConfig, StopReason, compare,
};
pub use run::{run, sweep};
