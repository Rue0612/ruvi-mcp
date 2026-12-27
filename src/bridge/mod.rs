//! Pure-`std` JSON-RPC 2.0 MCP server for one agent connection: exposes Ruvi's
//! editor as 7 MCP tools over newline-delimited JSON on a local Unix socket.

mod params;
mod schemas;
mod tools;

use std::io::{self, BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, Scope};
use std::time::Duration;

use ruvi_plugin_sdk::framing::MAX_MESSAGE_LEN;
use ruvi_plugin_sdk::host::Host;
use ruvi_plugin_sdk::jsonrpc::{
    BoundedLine, error_response, read_bounded_bytes, result_response, write_line,
};
use ruvi_plugin_sdk::mcp::{ClientInfo, DispatchAction, McpConfig, McpDispatcher, ServerInfo};
use ruvi_plugin_sdk::protocol::{
    INTERNAL_ERROR, INVALID_PARAMS, INVALID_REQUEST, PARSE_ERROR, UiConfirmResult, methods,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::approvals;
use crate::reviews::Reviews;

/// Latest MCP protocol version advertised by this server.
const LATEST_MCP_VERSION: &str = "2025-06-18";
/// MCP protocol versions negotiated verbatim when requested by a client.
const SUPPORTED_MCP_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
/// Maximum bytes accepted for a single newline-delimited MCP message.
pub const MAX_MCP_LINE_BYTES: usize = MAX_MESSAGE_LEN;
/// Write timeout preventing a stalled MCP client from blocking a worker forever.
const MCP_WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Most tool calls one agent may have waiting at once.
const MAX_CALLS_IN_FLIGHT: usize = 16;

/// Shown to agents once per connection, after `initialize`.
const INSTRUCTIONS: &str = "Tools to work with the user's Ruvi editor. Lines and columns are \
    0-based and columns count characters. Paths are relative to the project root or absolute. \
    propose_edit opens Ruvi's review: nothing changes until the user accepts, and the call \
    answers with the user's decision.";

const MCP_CONFIG: McpConfig<'static> = McpConfig {
    server: ServerInfo {
        name: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
    },
    default_version: LATEST_MCP_VERSION,
    supported_versions: SUPPORTED_MCP_VERSIONS,
    instructions: Some(INSTRUCTIONS),
    require_initialize: true,
};

/// What the plugin learned from Ruvi's `initialize`.
#[derive(Clone, Debug)]
pub struct Session {
    pub root: Option<PathBuf>,
    pub data_dir: PathBuf,
}

#[derive(Debug, Deserialize)]
struct ToolCallRequest {
    name: String,
    #[serde(default)]
    arguments: Value,
}

/// What to do with one message from the agent.
enum Step {
    /// A notification: nothing goes back.
    Silent,
    /// Answer at once.
    Reply(Value),
    /// Run a tool on its own thread; it may wait for the user.
    Call { id: Value, params: Value },
}

/// Serves one agent over newline-delimited JSON-RPC 2.0.
pub struct Bridge {
    host: Host,
    session: Session,
    reviews: Reviews,
    on_approve: Option<Arc<dyn Fn(String) + Send + Sync>>,
}

impl Bridge {
    #[must_use]
    pub const fn new(host: Host, session: Session, reviews: Reviews) -> Self {
        Self {
            host,
            session,
            reviews,
            on_approve: None,
        }
    }

    /// Attaches a callback invoked with the sanitized client label when the
    /// user approves a connection.
    #[must_use]
    pub fn with_on_approve(mut self, hook: Arc<dyn Fn(String) + Send + Sync>) -> Self {
        self.on_approve = Some(hook);
        self
    }

    /// Serves `stream` until the agent closes it, then waits for its open
    /// tool calls.
    pub fn serve(&self, stream: UnixStream) -> io::Result<()> {
        let writer = stream.try_clone()?;
        writer.set_write_timeout(Some(MCP_WRITE_TIMEOUT))?;
        let on_write_error = stream.try_clone()?;
        self.serve_io(&mut BufReader::new(stream), writer, &|| {
            // Part of a line may be out already: end the connection.
            let _ = on_write_error.shutdown(Shutdown::Both);
        })
    }

    /// [`Bridge::serve`] over any reader and writer. `abort` runs when an
    /// answer cannot be written, and must end the reader.
    fn serve_io<R: BufRead, W: Write + Send>(
        &self,
        reader: &mut R,
        writer: W,
        abort: &(dyn Fn() + Sync),
    ) -> io::Result<()> {
        let answers = Answers {
            writer: Mutex::new(writer),
            calls: AtomicUsize::new(0),
            abort,
        };
        thread::scope(|scope| {
            let mut dispatcher = McpDispatcher::new(MCP_CONFIG);
            let mut line = Vec::new();
            while read_line(reader, &mut line)? {
                match self.step(&line, &mut dispatcher) {
                    Step::Silent => {}
                    Step::Reply(answer) => answers.write(&answer)?,
                    Step::Call { id, params } => {
                        if let Err(refused) = self.start_call(scope, &answers, &id, params) {
                            answers.write(&error_response(&id, INTERNAL_ERROR, refused))?;
                        }
                    }
                }
            }
            Ok(())
        })
    }

    /// Runs one tool call on its own thread, so that an open review does not
    /// hold up the agent's other requests.
    fn start_call<'scope, W: Write + Send>(
        &'scope self,
        scope: &'scope Scope<'scope, '_>,
        answers: &'scope Answers<'scope, W>,
        id: &Value,
        params: Value,
    ) -> Result<(), &'static str> {
        // Only the reading thread adds calls, so the count cannot pass the limit.
        if answers.calls.load(Ordering::Acquire) >= MAX_CALLS_IN_FLIGHT {
            return Err("too many tool calls are waiting; try again after one ends");
        }
        answers.calls.fetch_add(1, Ordering::AcqRel);
        let call_id = id.clone();
        let spawned = thread::Builder::new().spawn_scoped(scope, move || {
            let answer = result_response(&call_id, self.handle_tool_call(params));
            // The writer already ended the connection on an error.
            let _ = answers.write(&answer);
            answers.calls.fetch_sub(1, Ordering::AcqRel);
        });
        if spawned.is_err() {
            answers.calls.fetch_sub(1, Ordering::AcqRel);
            return Err("cannot start a thread for this call");
        }
        Ok(())
    }

    /// Decides what one line from the agent asks for.
    fn step(&self, line: &[u8], dispatcher: &mut McpDispatcher<'_>) -> Step {
        let Ok(text) = std::str::from_utf8(line) else {
            return Step::Reply(error_response(
                &Value::Null,
                PARSE_ERROR,
                "non-UTF-8 MCP frame",
            ));
        };
        if text.trim().is_empty() {
            return Step::Silent;
        }
        let message: Value = match serde_json::from_str(text) {
            Ok(message) => message,
            Err(err) => {
                let text = format!("invalid JSON: {err}");
                return Step::Reply(error_response(&Value::Null, PARSE_ERROR, &text));
            }
        };
        match dispatcher.dispatch(&message, schemas::tools_list, |init| {
            self.approve(&init.client_info)
        }) {
            DispatchAction::Silent => Step::Silent,
            DispatchAction::Reply(answer) => Step::Reply(answer),
            DispatchAction::ToolCall { id, params } => Step::Call { id, params },
        }
    }

    fn handle_tool_call(&self, params: Value) -> Result<Value, (i64, String)> {
        let call: ToolCallRequest = serde_json::from_value(params)
            .map_err(|err| (INVALID_PARAMS, format!("invalid tools/call params: {err}")))?;
        let outcome = self.call_tool(&call.name, call.arguments)?;
        let (text, is_error) = match outcome {
            Ok(text) => (text, false),
            Err(err) => (err, true),
        };
        Ok(json!({
            "content": [{ "type": "text", "text": text }],
            "isError": is_error,
        }))
    }

    /// Asks the user whether `client` may connect.
    fn approve(&self, client: &ClientInfo) -> Result<(), (i64, String)> {
        let question = approvals::question(&client.name, &client.version);
        let answer: UiConfirmResult = self
            .host
            .request(methods::UI_CONFIRM, &question)
            .map_err(|err| (INTERNAL_ERROR, format!("cannot ask the user: {err}")))?;
        if approvals::is_allowed(answer.choice.as_deref()) {
            if let Some(hook) = &self.on_approve {
                hook(approvals::format_client_label(
                    &client.name,
                    &client.version,
                ));
            }
            Ok(())
        } else {
            Err((
                INVALID_REQUEST,
                "the user denied this connection in Ruvi".to_owned(),
            ))
        }
    }
}

/// The answers of one connection, written whole by whichever thread has one.
struct Answers<'a, W> {
    writer: Mutex<W>,
    calls: AtomicUsize,
    abort: &'a (dyn Fn() + Sync),
}

impl<W: Write> Answers<'_, W> {
    fn write(&self, answer: &Value) -> io::Result<()> {
        let mut writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        let written = write_line(&mut *writer, answer);
        if written.is_err() {
            (self.abort)();
        }
        written
    }
}

/// Reads the next line into `line`; `false` at the end of input.
fn read_line<R: BufRead>(reader: &mut R, line: &mut Vec<u8>) -> io::Result<bool> {
    match read_bounded_bytes(reader, line, MAX_MCP_LINE_BYTES)? {
        BoundedLine::Eof => Ok(false),
        BoundedLine::Line(_) => Ok(true),
        BoundedLine::TooLong => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "MCP message larger than the limit",
        )),
    }
}

#[cfg(test)]
fn negotiate_version(requested: Option<&str>) -> &'static str {
    ruvi_plugin_sdk::mcp::negotiate_version(requested, SUPPORTED_MCP_VERSIONS, LATEST_MCP_VERSION)
}

#[cfg(test)]
#[path = "mcp_tests.rs"]
mod tests;
