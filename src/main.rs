//! Binary entry point: parse, dispatch, and map the outcome to an exit code (`FR-13`).
//!
//! The sub-command parser is not in the tree yet, so this entry point reports the one fact that
//! holds for every invocation it currently receives — no usable command line — and exits `2`, the
//! argument-error code `FR-13` fixes for `clap`. The dispatch to the `build` and `serve` commands
//! replaces this message and this exit path when the parser lands.

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("error: a subcommand is required: build or serve");
    ExitCode::from(2)
}
