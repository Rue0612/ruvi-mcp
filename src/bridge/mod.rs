//! Pure-`std` JSON-RPC 2.0 MCP server for one agent connection: exposes Ruvi's
//! editor as 7 MCP tools over newline-delimited JSON on a local Unix socket.

mod params;
mod schemas;
mod tools;

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, Scope};
use std::time::Duration;

use ruvi_plugin_sdk::framing::MAX_MESSAGE_LEN;
use ruvi_plugin_sdk::host::Host;
use ruvi_plugin_sdk::protocol::{
    INTERNAL_ERROR, INVALID_PARAMS, INVALID_REQUEST, METHOD_NOT_FOUND, PARSE_ERROR,
    UiConfirmResult, methods,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::approvals;
use crate::buffers;
use crate::reviews::Reviews;

/// JSON-RPC version string.
const JSONRPC_VERSION: &str = "2.0";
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

/// What the plugin learned from Ruvi's `initialize`, together with
/// pre-resolved session boundaries reused across MCP tool calls.
#[derive(Clone, Debug)]
pub struct Session {
    pub root: Option<PathBuf>,
    pub data_dir: PathBuf,
    resolved_root: Option<Result<PathBuf, String>>,
    resolved_data_dir: Option<Result<PathBuf, String>>,
}

impl Session {
    /// Builds a session and pre-resolves `root` and `data_dir` once so tool
    /// calls do not re-walk immutable session boundaries on every request.
    #[must_use]
    pub fn new(root: Option<PathBuf>, data_dir: PathBuf) -> Self {
        let resolved_root = root.as_deref().map(buffers::resolve_components);
        let resolved_data_dir =
            (!data_dir.as_os_str().is_empty()).then(|| buffers::resolve_components(&data_dir));
        Self {
            root,
            data_dir,
            resolved_root,
            resolved_data_dir,
        }
    }

    pub(super) fn resolved_root(&self) -> Option<Result<&Path, &str>> {
        self.resolved_root
            .as_ref()
            .map(|res| res.as_deref().map_err(String::as_str))
    }

    pub(super) fn resolved_data_dir(&self) -> Option<Result<&Path, &str>> {
        self.resolved_data_dir
            .as_ref()
            .map(|res| res.as_deref().map_err(String::as_str))
    }

    /// Returns `(raw_root, resolved_root)` when the session has a valid
    /// pre-resolved project root, allowing buffer lookups to reuse it when
    /// `state.cwd` matches.
    pub(super) fn root_pair(&self) -> Option<(&Path, &Path)> {
        let raw = self.root.as_deref()?;
        let resolved = self.resolved_root.as_ref()?.as_deref().ok()?;
        Some((raw, resolved))
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitializeRequest {
    #[serde(default)]
    protocol_version: Option<String>,
    #[serde(default)]
    client_info: ClientInfo,
}

#[derive(Debug, Default, Deserialize)]
struct ClientInfo {
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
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
            let mut initialized = false;
            let mut line = Vec::new();
            while read_line(reader, &mut line)? {
                match self.step(&line, &mut initialized) {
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
            let answer = response(&call_id, self.handle_tool_call(params));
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
    fn step(&self, line: &[u8], initialized: &mut bool) -> Step {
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
        let id = message.get("id").cloned();
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            return id.map_or(Step::Silent, |id| {
                Step::Reply(error_response(
                    &id,
                    INVALID_REQUEST,
                    "JSON-RPC request must include method",
                ))
            });
        };
        let Some(id) = id else {
            return Step::Silent;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let outcome = match method {
            "ping" => Ok(json!({})),
            "initialize" => {
                let answer = self.handle_initialize(params);
                *initialized |= answer.is_ok();
                answer
            }
            "tools/list" | "tools/call" if !*initialized => Err((
                INVALID_REQUEST,
                "MCP session is not initialized; call initialize first".to_owned(),
            )),
            "tools/list" => Ok(schemas::tools_list()),
            "tools/call" => return Step::Call { id, params },
            _ => Err((METHOD_NOT_FOUND, format!("unknown method {method}"))),
        };
        Step::Reply(response(&id, outcome))
    }

    fn handle_initialize(&self, params: Value) -> Result<Value, (i64, String)> {
        let request: InitializeRequest = if params.is_null() {
            InitializeRequest::default()
        } else {
            serde_json::from_value(params)
                .map_err(|err| (INVALID_PARAMS, format!("invalid initialize params: {err}")))?
        };
        self.approve(&request.client_info)?;
        let version = negotiate_version(request.protocol_version.as_deref());
        Ok(json!({
            "protocolVersion": version,
            "capabilities": { "tools": {} },
            "serverInfo": {
                "name": env!("CARGO_PKG_NAME"),
                "version": env!("CARGO_PKG_VERSION"),
            },
            "instructions": INSTRUCTIONS,
        }))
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
        let mut bytes = serde_json::to_vec(answer)?;
        bytes.push(b'\n');
        let mut writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        let written = writer.write_all(&bytes).and_then(|()| writer.flush());
        if written.is_err() {
            (self.abort)();
        }
        written
    }
}

/// Reads the next line into `line`; `false` at the end of input.
fn read_line<R: BufRead>(reader: &mut R, line: &mut Vec<u8>) -> io::Result<bool> {
    line.clear();
    let read = reader
        .by_ref()
        .take((MAX_MCP_LINE_BYTES + 1) as u64)
        .read_until(b'\n', line)?;
    if line.len() > MAX_MCP_LINE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "MCP message larger than the limit",
        ));
    }
    Ok(read > 0)
}

fn negotiate_version(requested: Option<&str>) -> &'static str {
    requested
        .and_then(|v| {
            SUPPORTED_MCP_VERSIONS
                .iter()
                .copied()
                .find(|&supported| supported == v)
        })
        .unwrap_or(LATEST_MCP_VERSION)
}

fn response(id: &Value, outcome: Result<Value, (i64, String)>) -> Value {
    match outcome {
        Ok(result) => json!({ "jsonrpc": JSONRPC_VERSION, "id": id, "result": result }),
        Err((code, message)) => error_response(id, code, &message),
    }
}

fn error_response(id: &Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "error": { "code": code, "message": message },
    })
}

#[cfg(test)]
#[path = "mcp_tests.rs"]
mod tests;
