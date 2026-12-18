//! Workspace checks that cargo itself can't express (ADR-0043). Run as `cargo xtask <command>`.
//!
//! - `check-layers`: every crate is in the layer table, depends only downward, and adapters depend
//!   only on what the adapter SDK allows (docs/02 §5).

// A command-line tool: it talks to the person through stdout and stderr.
#![allow(clippy::print_stdout, clippy::print_stderr)]

mod layers;
mod workspace;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("check-layers") => check_layers(),
        _ => {
            eprintln!("usage: cargo xtask check-layers");
            ExitCode::from(2)
        }
    }
}

fn check_layers() -> ExitCode {
    let packages = match workspace::load() {
        Ok(packages) => packages,
        Err(message) => {
            eprintln!("check-layers: {message}");
            return ExitCode::from(2);
        }
    };
    let problems = layers::check(&packages);
    if problems.is_empty() {
        println!("check-layers: {} crates, all dependencies point downward", packages.len());
        return ExitCode::SUCCESS;
    }
    for problem in &problems {
        eprintln!("check-layers: {problem}");
    }
    eprintln!(
        "check-layers: {} problem(s); the layer table is in docs/02-architecture.md §5",
        problems.len()
    );
    ExitCode::FAILURE
}
