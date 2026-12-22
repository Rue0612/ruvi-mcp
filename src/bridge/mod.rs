//! Pure-`std` JSON-RPC 2.0 MCP server for one agent connection: exposes Ruvi's
//! editor as 7 MCP tools over newline-delimited JSON on a local Unix socket.

mod params;
mod schemas;
mod tools;

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::approvals::{self, Answer, Approvals};
use crate::framing::MAX_MESSAGE_LEN;
use crate::host::Host;
use crate::peer::{PeerCredentials, PeerIdentity};
use crate::protocol::{
    ConfirmResult, INTERNAL_ERROR, INVALID_PARAMS, INVALID_REQUEST, METHOD_NOT_FOUND, PARSE_ERROR,
    methods,
};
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

/// Shown to agents once per connection, after `initialize`.
const INSTRUCTIONS: &str = "Tools to work with the user's Ruvi editor. Lines and columns are \
    0-based and columns count characters. Paths are relative to the project root or absolute. \
    propose_edit opens Ruvi's review: nothing changes until the user accepts, and the call \
    answers with the user's decision.";

/// What the plugin learned from Ruvi's `initialize`.
#[derive(Clone, Debug)]
pub struct Session {
    pub root: Option<PathBuf>,
    pub data_dir: PathBuf,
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

/// One agent connection served over newline-delimited JSON-RPC 2.0.
pub struct Bridge {
    host: Host,
    session: Session,
    reviews: Reviews,
    approvals: Approvals,
    peer_creds: Option<PeerCredentials>,
    peer_identity: Option<PeerIdentity>,
    initialized: bool,
}

impl Bridge {
    /// Creates a bridge with a pre-resolved peer identity (used by unit tests).
    #[must_use]
    pub const fn new(
        host: Host,
        session: Session,
        reviews: Reviews,
        approvals: Approvals,
        peer_identity: Option<PeerIdentity>,
    ) -> Self {
        Self {
            host,
            session,
            reviews,
            approvals,
            peer_creds: None,
            peer_identity,
            initialized: false,
        }
    }

    /// Creates a bridge for an accepted Unix socket peer, deferring executable
    /// hashing until the client actually sends `initialize`.
    #[must_use]
    pub const fn for_peer(
        host: Host,
        session: Session,
        reviews: Reviews,
        approvals: Approvals,
        peer_creds: PeerCredentials,
    ) -> Self {
        Self {
            host,
            session,
            reviews,
            approvals,
            peer_creds: Some(peer_creds),
            peer_identity: None,
            initialized: false,
        }
    }

    /// Serves newline-delimited MCP JSON-RPC frames on `stream` until EOF or error.
    pub fn serve(&mut self, stream: UnixStream) -> io::Result<()> {
        let mut writer = stream.try_clone()?;
        let _ = writer.set_write_timeout(Some(MCP_WRITE_TIMEOUT));
        let mut reader = BufReader::new(stream);
        self.serve_io(&mut reader, &mut writer)
    }

    /// Serves newline-delimited MCP JSON-RPC frames over arbitrary reader/writer.
    pub(crate) fn serve_io<R: BufRead, W: Write>(
        &mut self,
        reader: &mut R,
        writer: &mut W,
    ) -> io::Result<()> {
        let mut line_buf = Vec::new();
        loop {
            line_buf.clear();
            let read = reader
                .by_ref()
                .take((MAX_MCP_LINE_BYTES + 1) as u64)
                .read_until(b'\n', &mut line_buf)?;
            if read == 0 {
                return Ok(());
            }
            if line_buf.len() > MAX_MCP_LINE_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "MCP message larger than the limit",
                ));
            }
            let Ok(text) = std::str::from_utf8(&line_buf) else {
                write_json_line(
                    writer,
                    &error_response(&Value::Null, PARSE_ERROR, "non-UTF-8 MCP frame"),
                )?;
                continue;
            };
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let response = match serde_json::from_str::<Value>(trimmed) {
                Ok(message) => self.handle_message(&message),
                Err(err) => Some(error_response(
                    &Value::Null,
                    PARSE_ERROR,
                    &format!("invalid JSON: {err}"),
                )),
            };
            if let Some(reply) = response {
                write_json_line(writer, &reply)?;
            }
        }
    }

    /// Handles one decoded JSON-RPC message; returns `None` for notifications.
    pub(crate) fn handle_message(&mut self, message: &Value) -> Option<Value> {
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            return message.get("id").map(|id| {
                error_response(id, INVALID_REQUEST, "JSON-RPC request must include method")
            });
        };
        let id = message.get("id")?;
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let outcome = match method {
            "initialize" => self.handle_initialize(params),
            "ping" => Ok(json!({})),
            "tools/list" => self.require_initialized().map(|()| schemas::tools_list()),
            "tools/call" => self
                .require_initialized()
                .and_then(|()| self.handle_tool_call(params)),
            _ => Err((METHOD_NOT_FOUND, format!("unknown method {method}"))),
        };
        Some(match outcome {
            Ok(result) => json!({ "jsonrpc": JSONRPC_VERSION, "id": id, "result": result }),
            Err((code, msg)) => error_response(id, code, &msg),
        })
    }

    fn require_initialized(&self) -> Result<(), (i64, String)> {
        if self.initialized {
            Ok(())
        } else {
            Err((
                INVALID_REQUEST,
                "MCP session is not initialized; call initialize first".to_owned(),
            ))
        }
    }

    fn handle_initialize(&mut self, params: Value) -> Result<Value, (i64, String)> {
        let request: InitializeRequest = if params.is_null() {
            InitializeRequest::default()
        } else {
            serde_json::from_value(params)
                .map_err(|err| (INVALID_PARAMS, format!("invalid initialize params: {err}")))?
        };
        self.approve(&request.client_info)?;
        self.initialized = true;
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

    /// Asks the user whether `client` may connect, unless its v2 identity is
    /// already always allowed. When peer binary identity cannot be verified,
    /// `"Always allow"` is never matched or saved (fail-safe to `"Allow once"`).
    fn approve(&mut self, client: &ClientInfo) -> Result<(), (i64, String)> {
        if self.peer_identity.is_none()
            && let Some(creds) = self.peer_creds.take()
        {
            self.peer_identity = crate::peer::resolve_identity(creds);
        }
        if let Some(identity) = self.peer_identity.as_ref()
            && self.approvals.is_always_allowed(&client.name, identity)
        {
            return Ok(());
        }
        let question =
            approvals::question(&client.name, &client.version, self.peer_identity.as_ref());
        let answer: ConfirmResult = self
            .host
            .request(methods::UI_CONFIRM, &question)
            .map_err(|err| (INTERNAL_ERROR, format!("cannot ask the user: {err}")))?;
        match Answer::from_choice(answer.choice.as_deref()) {
            Answer::Once => Ok(()),
            Answer::Always => {
                if let Some(identity) = self.peer_identity.as_ref()
                    && let Err(err) = self.approvals.allow_always(&client.name, identity)
                {
                    eprintln!(
                        "ruvi-mcp: cannot remember {}: {err}",
                        approvals::sanitize_display(&client.name)
                    );
                }
                Ok(())
            }
            Answer::Deny => Err((
                INVALID_REQUEST,
                "the user denied this connection in Ruvi".to_owned(),
            )),
        }
    }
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

fn error_response(id: &Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "error": { "code": code, "message": message },
    })
}

fn write_json_line<W: Write>(writer: &mut W, value: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    writer.write_all(&bytes)?;
    writer.flush()
}

#[cfg(test)]
#[path = "mcp_tests.rs"]
mod tests;
