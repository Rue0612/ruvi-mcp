//! Unit tests for the pure-`std` JSON-RPC 2.0 MCP server, schemas, and v2 approval fallback.

use std::io::Cursor;
use std::sync::mpsc;
use std::thread;

use super::*;

fn test_bridge(
    data_dir: &std::path::Path,
    identity: Option<PeerIdentity>,
) -> (Bridge, Host, mpsc::Receiver<Value>) {
    let (tx, rx) = mpsc::sync_channel(16);
    let host = Host::new(tx);
    let session = Session {
        root: Some(data_dir.to_path_buf()),
        data_dir: data_dir.to_path_buf(),
    };
    let bridge = Bridge::new(
        host.clone(),
        session,
        Reviews::default(),
        Approvals::new(data_dir),
        identity,
    );
    (bridge, host, rx)
}

fn fake_identity() -> PeerIdentity {
    PeerIdentity {
        exe_path: "/usr/bin/test-agent".to_owned(),
        exe_sha256: crate::sha256::digest_hex(b"agent-binary"),
    }
}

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
        assert!(!tool["description"].as_str().unwrap().is_empty());
        assert_eq!(tool["inputSchema"]["type"], "object");
        assert!(tool["inputSchema"]["properties"].is_object());
    }
}

#[test]
fn uninitialized_session_rejects_tools_and_allows_ping() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut bridge, _host, _rx) = test_bridge(tmp.path(), Some(fake_identity()));

    let ping = bridge
        .handle_message(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
        .unwrap();
    assert_eq!(ping["result"], json!({}));

    let list = bridge
        .handle_message(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }))
        .unwrap();
    assert_eq!(list["error"]["code"], INVALID_REQUEST);

    let call = bridge
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "get_open_buffers", "arguments": {} }
        }))
        .unwrap();
    assert_eq!(call["error"]["code"], INVALID_REQUEST);

    assert!(
        bridge
            .handle_message(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .is_none()
    );
}

#[test]
fn unverified_peer_cannot_persist_always_allow_even_if_host_replies_always() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut bridge, host, rx) = test_bridge(tmp.path(), None);

    let responder = thread::spawn(move || {
        let req = rx.recv().unwrap();
        assert_eq!(req["method"], methods::UI_CONFIRM);
        let choices = req["params"]["choices"].as_array().unwrap();
        assert!(
            !choices.iter().any(|c| c["id"] == approvals::ALLOW_ALWAYS),
            "unverified peer prompt must omit Always allow: {req}"
        );
        // Even if a host sends "always", the bridge must not persist an unverified entry.
        host.complete(&json!({
            "jsonrpc": "2.0",
            "id": req["id"],
            "result": { "choice": approvals::ALLOW_ALWAYS }
        }));
    });

    let init = bridge
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "test-agent", "version": "1.0" }
            }
        }))
        .unwrap();
    responder.join().unwrap();
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert!(
        !tmp.path().join(approvals::APPROVALS_FILE).exists(),
        "approved-clients.json must not be created for an unverified peer"
    );
}

#[test]
fn serve_io_rejects_oversized_mcp_line_and_reports_parse_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut bridge, _host, _rx) = test_bridge(tmp.path(), Some(fake_identity()));

    let mut bad_json =
        Cursor::new(b"{not-json}\n{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"}\n");
    let mut out = Vec::new();
    bridge.serve_io(&mut bad_json, &mut out).unwrap();
    let lines: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["error"]["code"], PARSE_ERROR);
    assert_eq!(lines[1]["id"], 7);
    assert_eq!(lines[1]["result"], json!({}));

    let oversized = vec![b'a'; MAX_MCP_LINE_BYTES + 2];
    let mut over_reader = Cursor::new(oversized);
    let mut over_out = Vec::new();
    let err = bridge
        .serve_io(&mut over_reader, &mut over_out)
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
