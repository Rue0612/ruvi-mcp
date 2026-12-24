//! `ruvi-mcp`: the MCP bridge plugin for the Ruvi editor (Ruvi decision 0007).
//!
//! - `ruvi-mcp` (no arguments): plugin mode, started by Ruvi.
//! - `ruvi-mcp connect [--socket PATH]`: relay mode, started by an agent
//!   such as Claude Code (`claude mcp add ruvi -- ruvi-mcp connect`).

#[cfg(not(unix))]
compile_error!("ruvi-mcp needs Unix sockets: use Linux, macOS, or WSL on Windows");

mod approvals;
mod bridge;
mod buffers;
mod connections;
mod framing;
mod host;
mod listener;
mod panel;
mod peer;
mod plugin;
mod protocol;
mod relay;
mod reviews;
mod sockets;

use std::process::ExitCode;

const USAGE: &str = "\
ruvi-mcp: lets MCP agents read Ruvi and propose edits for review.

Usage:
  ruvi-mcp                         plugin mode (Ruvi starts this)
  ruvi-mcp connect [--socket PATH] relay an agent's stdio to the bridge
  ruvi-mcp --version | --help
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        None => run_result(plugin::run().map_err(|err| err.to_string())),
        Some("connect") => run_result(relay::run(&args[1..])),
        Some("--version" | "-V") => {
            println!("ruvi-mcp {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("--help" | "-h") => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprint!("ruvi-mcp: unknown argument {other}\n\n{USAGE}");
            ExitCode::FAILURE
        }
    };
    // Exit at once: a blocked read of stdin must not keep the process alive.
    std::process::exit(i32::from(code != ExitCode::SUCCESS));
}

fn run_result(outcome: Result<(), String>) -> ExitCode {
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("ruvi-mcp: {err}");
            ExitCode::FAILURE
        }
    }
}
