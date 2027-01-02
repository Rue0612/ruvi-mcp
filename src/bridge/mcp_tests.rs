//! Unit tests for the pure-`std` JSON-RPC 2.0 MCP server, schemas and the connection question.

use std::io::Cursor;
use std::sync::mpsc;
use std::thread;

use super::*;

fn test_bridge(data_dir: &std::path::Path) -> (Bridge, Host, mpsc::Receiver<Value>) {
    let (tx, rx) = mpsc::sync_channel(16);
    let host = Host::new(tx);
    let session = Session::new(Some(data_dir.to_path_buf()), data_dir.to_path_buf());
    let bridge = Bridge::new(host.clone(), session, Reviews::default());
    (bridge, host, rx)
}

/// Serves `input` to the end and returns the answers in the order written.
fn answers(bridge: &Bridge, input: &str) -> Vec<Value> {
    let mut out = Vec::new();
    bridge
        .serve_io(&mut Cursor::new(input), &mut out, &|| {})
        .unwrap();
    String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"clientInfo":{"name":"test-agent","version":"1.0"}}}"#;

#[test]
fn tools_list_exposes_all_seven_tools_with_object_schemas() {
    let list = schemas::tools_list();
    let tools = list["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 7);
    let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "get_diagnostics",
            "get_open_buffers",
            "get_selection",
            "open_file",
            "propose_edit",
            "read_buffer",
            "show_message",
        ]
    );
    for tool in tools {
        assert_ne!(tool["description"].as_str().unwrap(), "");
        assert_eq!(tool["inputSchema"]["type"], "object");
        assert!(tool["inputSchema"]["properties"].is_object());
    }
}

#[test]
fn before_initialize_only_ping_is_answered() {
    let tmp = tempfile::tempdir().unwrap();
    let (bridge, _host, _rx) = test_bridge(tmp.path());
    let input = [
        r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_open_buffers"}}"#,
    ];
    let answers = answers(&bridge, &input.join("\n"));
    assert_eq!(answers.len(), 3, "{answers:?}");
    assert_eq!(answers[0]["result"], json!({}));
    assert_eq!(answers[1]["error"]["code"], INVALID_REQUEST);
    assert_eq!(answers[2]["error"]["code"], INVALID_REQUEST);
}

/// An answer the question did not offer, such as an old "always", denies.
#[test]
fn every_connection_asks_and_only_allow_lets_it_in() {
    let tmp = tempfile::tempdir().unwrap();
    let (bridge, host, rx) = test_bridge(tmp.path());
    let responder = thread::spawn(move || {
        for choice in [
            approvals::ALLOW,
            approvals::ALLOW,
            "always",
            approvals::DENY,
        ] {
            let asked = rx.recv().unwrap();
            assert_eq!(asked["method"], methods::UI_CONFIRM);
            host.complete(&json!({ "id": asked["id"], "result": { "choice": choice } }));
        }
    });
    let let_in: Vec<bool> = (0..4)
        .map(|_| answers(&bridge, INITIALIZE)[0]["result"].is_object())
        .collect();
    responder.join().unwrap();
    assert_eq!(let_in, [true, true, false, false]);
}

/// Calls over the limit are refused instead of piling up; the others still
/// get their answer.
#[test]
fn calls_in_flight_are_limited() {
    let tmp = tempfile::tempdir().unwrap();
    let (bridge, host, rx) = test_bridge(tmp.path());
    let responder = thread::spawn(move || {
        let asked = rx.recv().unwrap();
        host.complete(&json!({ "id": asked["id"], "result": { "choice": approvals::ALLOW } }));
        // Holds every answer until all the allowed calls wait at once.
        let waiting: Vec<Value> = (0..MAX_CALLS_IN_FLIGHT)
            .map(|_| rx.recv().unwrap())
            .collect();
        for asked in waiting {
            host.complete(&json!({ "id": asked["id"], "result": null }));
        }
    });
    let mut input = vec![INITIALIZE.to_owned()];
    input.extend((1..=MAX_CALLS_IN_FLIGHT + 1).map(|id| {
        json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": { "name": "show_message", "arguments": { "message": "hi" } } })
        .to_string()
    }));
    let answers = answers(&bridge, &input.join("\n"));
    responder.join().unwrap();
    let refused: Vec<&Value> = answers.iter().filter(|a| a["error"].is_object()).collect();
    assert_eq!(refused.len(), 1, "{answers:?}");
    assert_eq!(refused[0]["id"], MAX_CALLS_IN_FLIGHT + 1);
    assert_eq!(answers.len(), MAX_CALLS_IN_FLIGHT + 2);
}

/// Accepts nothing, like an agent that went away.
struct Broken;

impl Write for Broken {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::BrokenPipe.into())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_failed_write_ends_the_connection() {
    let tmp = tempfile::tempdir().unwrap();
    let (bridge, _host, _rx) = test_bridge(tmp.path());
    let aborted = AtomicUsize::new(0);
    let mut input = Cursor::new(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#);
    let err = bridge
        .serve_io(&mut input, Broken, &|| {
            aborted.fetch_add(1, Ordering::Relaxed);
        })
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(aborted.load(Ordering::Relaxed), 1);
}

#[test]
fn bad_json_is_answered_and_an_oversized_line_ends_the_connection() {
    let tmp = tempfile::tempdir().unwrap();
    let (bridge, _host, _rx) = test_bridge(tmp.path());
    let lines = answers(
        &bridge,
        "{not-json}\n{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"}\n",
    );
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["error"]["code"], PARSE_ERROR);
    assert_eq!(lines[1]["id"], 7);
    assert_eq!(lines[1]["result"], json!({}));

    let oversized = vec![b'a'; MAX_MCP_LINE_BYTES + 2];
    let err = bridge
        .serve_io(&mut Cursor::new(oversized), Vec::new(), &|| {})
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
}

#[test]
fn protocol_version_negotiates_known_versions_and_defaults_to_latest() {
    assert_eq!(negotiate_version(Some("2025-06-18")), "2025-06-18");
    assert_eq!(negotiate_version(Some("2024-11-05")), "2024-11-05");
    assert_eq!(negotiate_version(Some("2099-01-01")), LATEST_MCP_VERSION);
    assert_eq!(negotiate_version(None), LATEST_MCP_VERSION);
}

#[test]
fn show_message_strips_control_and_bidi_chars() {
    let tmp = tempfile::tempdir().unwrap();
    let (bridge, host, rx) = test_bridge(tmp.path());
    let responder = thread::spawn(move || {
        let confirm = rx.recv().unwrap();
        host.complete(&json!({ "id": confirm["id"], "result": { "choice": approvals::ALLOW } }));
        let notify = rx.recv().unwrap();
        assert_eq!(notify["method"], methods::UI_NOTIFY);
        let msg = notify["params"]["message"].as_str().unwrap().to_owned();
        host.complete(&json!({ "id": notify["id"], "result": null }));
        msg
    });
    let input = [
        INITIALIZE.to_owned(),
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "show_message",
                "arguments": { "message": "hi\u{001b}[31m\u{202e}world\n\tok" }
            }
        })
        .to_string(),
    ];
    let _ = answers(&bridge, &input.join("\n"));
    let shown = responder.join().unwrap();
    assert_eq!(shown, "hi[31mworld\n\tok");
}
