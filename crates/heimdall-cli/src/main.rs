//! `heimdall`: the one binary (card R22). Everything is in the library; see its docs.

use std::process::ExitCode;

fn main() -> ExitCode {
    ExitCode::from(heimdall_cli::main_with_args(std::env::args_os()))
}
