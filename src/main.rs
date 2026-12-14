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
mod framing;
mod host;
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
        None => block_on(async { plugin::run().await.map_err(|err| err.to_string()) }),
        Some("connect") => block_on(relay::run(&args[1..])),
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

fn block_on(work: impl Future<Output = Result<(), String>>) -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_io()
        // rmcp bounds its close-time flush with a timer.
        .enable_time()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("ruvi-mcp: cannot start: {err}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(work) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("ruvi-mcp: {err}");
            ExitCode::FAILURE
        }
    }
}
