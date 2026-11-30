//! Binary entry point: parse, dispatch, and map the outcome to an exit code (`FR-13`).
//!
//! This file holds no logic of its own. `clap` parses the command line, which is where `--help` and
//! `--version` print to `stdout` and exit `0`, and where an unknown sub-command, an unknown option, a
//! missing option value or an unexpected extra positional prints to `stderr` and exits `2`
//! (AAP 0.4.2). Everything that gets past the parser is [`mkslides::cli::run`], whose success is
//! exit `0` with `stdout` empty, and whose failure is one `error: …` line on `stderr` and exit `1`.

use std::process::ExitCode;

use clap::Parser;

use mkslides::cli::{run, Cli};
use mkslides::error::report_error;

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            report_error(&error);
            // Every row of AAP 0.4.7 exits `1`; the tool's other code, `2`, belongs to `clap`'s
            // argument errors and never reaches this arm.
            ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(1))
        }
    }
}
