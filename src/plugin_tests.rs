//! The plugin's answers to Ruvi's life-cycle messages.

use std::fs;
use std::io::Read as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::json;

use super::*;
use crate::listener::{AcceptContext, MAX_MCP_CONNECTIONS, accept_loop, harden_socket};
use crate::peer::PeerCheck;

fn plugin() -> (Plugin, mpsc::Receiver<Value>) {
    let (tx, rx) = mpsc::sync_channel(HOST_CHANNEL_CAPACITY);
    (Plugin::new(Host::new(tx)), rx)
}

#[test]
fn initialize_answers_protocol_1_and_subscribes_to_nothing() {
    let (mut plugin, rx) = plugin();
    let data = tempfile::tempdir().unwrap();
    let message = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": 1, "ruviVersion": "0.1.0", "name": "ruvi-mcp",
        "granted": [], "dataDir": data.path(), "root": "/p" } });
    assert_eq!(plugin.handle(&message), Flow::Continue);
    let answer = rx.recv().unwrap();
    assert_eq!(answer["id"], 1);
    assert_eq!(
        answer["result"],
        json!({ "protocolVersion": 1, "subscribe": [] })
    );
}

#[test]
fn unknown_requests_get_method_not_found() {
    let (mut plugin, rx) = plugin();
    plugin.handle(&json!({ "jsonrpc": "2.0", "id": 2, "method": "ui/key", "params": {} }));
    assert_eq!(rx.recv().unwrap()["error"]["code"], METHOD_NOT_FOUND);
}

#[test]
fn without_listen_local_the_plugin_does_not_listen_and_says_why() {
    let (mut plugin, rx) = plugin();
    let data = tempfile::tempdir().unwrap();
    plugin.handle(&json!({ "id": 1, "method": "initialize", "params": {
        "protocolVersion": 1, "ruviVersion": "0.1.0", "name": "ruvi-mcp",
        "granted": ["editor-read"], "dataDir": data.path() } }));
    let _ = rx.recv();
    plugin.handle(&json!({ "method": "initialized" }));
    let logged = rx.recv().unwrap();
    assert_eq!(
        logged["method"], "log",
        "no ui grant, so the warning goes to the log"
    );
    let warning = logged["params"]["message"].as_str().unwrap();
    assert!(warning.contains("listen-local"));
    assert!(
        warning.contains("[plugin.ruvi-mcp]"),
        "warning must reference ADR-0023 table syntax: {warning}"
    );
    assert!(plugin.socket.is_none());
    assert!(plugin.snapshot().summary().contains("listen-local"));
}

#[test]
fn exit_stops_the_loop_and_shutdown_removes_the_socket() {
    let (mut plugin, rx) = plugin();
    let data = tempfile::tempdir_in("/tmp").unwrap();
    let granted: Vec<&str> = REQUIRED_GRANTS.iter().map(|c| c.name()).collect();
    plugin.handle(&json!({ "id": 1, "method": "initialize", "params": {
        "protocolVersion": 1, "ruviVersion": "0.1.0", "name": "ruvi-mcp",
        "granted": granted, "dataDir": data.path(), "root": "/p" } }));
    let _ = rx.recv();
    plugin.handle(&json!({ "method": "initialized" }));
    let socket = plugin.socket.clone().expect("listening");
    assert!(socket.exists() && sockets::info_path(&socket).exists());
    let sock_mode = fs::metadata(&socket).unwrap().permissions().mode() & 0o777;
    let info_mode = fs::metadata(sockets::info_path(&socket))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(sock_mode, sockets::SOCKET_MODE);
    assert_eq!(info_mode, sockets::PRIVATE_FILE_MODE);
    plugin.handle(&json!({ "id": 2, "method": "shutdown" }));
    assert!(!socket.exists() && !sockets::info_path(&socket).exists());
    assert_eq!(plugin.handle(&json!({ "method": "exit" })), Flow::Exit);
}

#[test]
fn accept_loop_enforces_connection_cap_and_releases_permits() {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let sock_path = tmp.path().join("cap.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();
    let owner = harden_socket(&sock_path).unwrap();
    let (tx, _rx) = mpsc::sync_channel(HOST_CHANNEL_CAPACITY);
    let session = Session {
        root: Some(tmp.path().to_path_buf()),
        data_dir: tmp.path().to_path_buf(),
    };
    let stop_flag = Arc::new(AtomicBool::new(false));
    let ctx = AcceptContext {
        peers: PeerCheck::new(owner).unwrap(),
        stop_flag: Arc::clone(&stop_flag),
        host: Host::new(tx),
        session,
        reviews: Reviews::default(),
        connections: Connections::new(),
    };
    let handle = thread::spawn(move || {
        accept_loop(&listener, &ctx);
    });

    let mut held = Vec::with_capacity(MAX_MCP_CONNECTIONS);
    for _ in 0..MAX_MCP_CONNECTIONS {
        held.push(UnixStream::connect(&sock_path).unwrap());
    }
    thread::sleep(Duration::from_millis(80));

    let mut overflow = UnixStream::connect(&sock_path).unwrap();
    overflow
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut byte = [0u8; 1];
    let read = overflow
        .read(&mut byte)
        .expect("overflow connection should close promptly");
    assert_eq!(read, 0, "connection over MAX_MCP_CONNECTIONS must get EOF");

    // Releasing one client frees a slot for a new connection.
    held.pop();
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut accepted_replacement = false;
    while Instant::now() < deadline {
        let mut replacement = UnixStream::connect(&sock_path).unwrap();
        replacement
            .set_read_timeout(Some(Duration::from_millis(120)))
            .unwrap();
        match replacement.read(&mut byte) {
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                accepted_replacement = true;
                break;
            }
            _ => thread::sleep(Duration::from_millis(20)),
        }
    }
    assert!(
        accepted_replacement,
        "replacement connection should be accepted"
    );

    stop_flag.store(true, Ordering::Release);
    let _ = UnixStream::connect(&sock_path);
    drop(held);
    let _ = handle.join();
}

fn recv_request(rx: &mpsc::Receiver<Value>, expected_method: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let msg = rx
            .recv_timeout(remaining)
            .unwrap_or_else(|_| panic!("timed out waiting for {expected_method}"));
        if msg.get("method").and_then(Value::as_str) == Some(expected_method) {
            return msg;
        }
    }
}

fn render_view_lines(view: &Value) -> String {
    view["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| {
            line.as_array()
                .unwrap()
                .iter()
                .map(|s| s["text"].as_str().unwrap())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn msg_text(req: &Value) -> &str {
    req["params"]["message"].as_str().unwrap()
}

fn init_with_grants(plugin: &mut Plugin, rx: &mpsc::Receiver<Value>, data_dir: &Path, root: &Path) {
    let granted: Vec<&str> = REQUIRED_GRANTS.iter().map(|c| c.name()).collect();
    plugin.handle(&json!({ "id": 1, "method": "initialize", "params": {
        "protocolVersion": 1, "ruviVersion": "0.1.0", "name": "ruvi-mcp",
        "granted": granted, "dataDir": data_dir, "root": root } }));
    let _ = rx.recv().unwrap();
    plugin.handle(&json!({ "method": "initialized" }));
}

#[test]
fn mcp_subcommands_open_panel_setup_tab_and_control_listener() {
    let (mut plugin, rx) = plugin();
    let data = tempfile::tempdir_in("/tmp").unwrap();
    init_with_grants(&mut plugin, &rx, data.path(), data.path());

    // `:mcp` opens the floating status panel.
    plugin.handle(
        &json!({ "id": 10, "method": "command/run", "params": { "name": "Mcp", "args": "" } }),
    );
    let open_req = recv_request(&rx, methods::UI_OPEN);
    assert_eq!(open_req["params"]["kind"], "float");
    assert_eq!(open_req["params"]["title"], "MCP Bridge");
    plugin.handle(&json!({ "id": open_req["id"], "result": { "view": 42 } }));

    // `:mcp status` updates the already-open panel.
    plugin.handle(&json!({ "id": 11, "method": "command/run", "params": { "name": "Mcp", "args": "status" } }));
    let update_req = recv_request(&rx, methods::UI_UPDATE);
    assert_eq!(update_req["params"]["view"], 42);
    plugin.handle(&json!({ "id": update_req["id"], "result": null }));

    // `:mcp setup` opens a read-only transcript tab and closes the panel after success.
    plugin.handle(
        &json!({ "id": 12, "method": "command/run", "params": { "name": "Mcp", "args": "Setup" } }),
    );
    let tab_req = recv_request(&rx, methods::TAB_OPEN);
    assert_eq!(tab_req["params"]["transcript"], true);
    plugin.handle(&json!({ "id": tab_req["id"], "result": { "tab": 7, "buffer": 99 } }));

    let stream_open = recv_request(&rx, methods::EDITOR_STREAM_OPEN);
    assert_eq!(stream_open["params"]["buffer"], 99);
    plugin.handle(&json!({ "id": stream_open["id"], "result": { "stream": 5 } }));

    let stream_write = recv_request(&rx, methods::EDITOR_STREAM_WRITE);
    let written = stream_write["params"]["text"].as_str().unwrap();
    assert!(written.contains("\"mcpServers\""));
    assert!(written.contains("claude mcp add ruvi --"));
    plugin.handle(&json!({ "id": stream_write["id"], "result": null }));

    let stream_close = recv_request(&rx, methods::EDITOR_STREAM_CLOSE);
    assert_eq!(stream_close["params"]["cancel"], false);
    plugin.handle(&json!({ "id": stream_close["id"], "result": null }));

    let close_req = recv_request(&rx, methods::UI_CLOSE);
    assert_eq!(close_req["params"]["view"], 42);
    plugin.handle(&json!({ "id": close_req["id"], "result": null }));

    // `:mcp stop` stops the listener and removes the socket; `:mcp start` starts it again.
    let first_socket = plugin.socket.clone().expect("listening");
    plugin.handle(
        &json!({ "id": 13, "method": "command/run", "params": { "name": "Mcp", "args": "stop" } }),
    );
    let stop_notify = recv_request(&rx, methods::UI_NOTIFY);
    assert_eq!(stop_notify["params"]["level"], "info");
    assert_eq!(stop_notify["params"]["message"], "listener stopped");
    plugin.handle(&json!({ "id": stop_notify["id"], "result": null }));
    assert!(plugin.socket.is_none());
    assert!(!first_socket.exists());
    assert_eq!(plugin.bridge_state(), BridgeState::Stopped);

    plugin.handle(
        &json!({ "id": 14, "method": "command/run", "params": { "name": "Mcp", "args": "start" } }),
    );
    let start_notify = recv_request(&rx, methods::UI_NOTIFY);
    assert_eq!(start_notify["params"]["level"], "info");
    let start_msg = start_notify["params"]["message"].as_str().unwrap();
    assert!(
        start_msg.starts_with("listening on "),
        "expected unprefixed start message, got: {start_msg}"
    );
    plugin.handle(&json!({ "id": start_notify["id"], "result": null }));
    assert!(plugin.socket.is_some());
    assert!(matches!(plugin.bridge_state(), BridgeState::Listening(_)));

    // Unknown subcommand returns Ok(null) and emits a user-facing `ui/notify` error.
    plugin.handle(
        &json!({ "id": 15, "method": "command/run", "params": { "name": "Mcp", "args": "bogus" } }),
    );
    let mut saw_ok = false;
    let mut saw_error_notify = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    while !(saw_ok && saw_error_notify) {
        let msg = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        if msg.get("id") == Some(&json!(15)) {
            assert_eq!(msg["result"], Value::Null);
            assert!(msg.get("error").is_none());
            saw_ok = true;
        } else if msg.get("method").and_then(Value::as_str) == Some(methods::UI_NOTIFY) {
            assert_eq!(msg["params"]["level"], "error");
            assert!(msg["params"]["message"].as_str().unwrap().contains("bogus"));
            plugin.handle(&json!({ "id": msg["id"], "result": null }));
            saw_error_notify = true;
        }
    }

    plugin.shutdown_all();
    plugin.host.close();
}

#[test]
fn missing_grants_and_fallback_root_appear_in_snapshot_and_panel() {
    let (mut plugin, rx) = plugin();
    let data = tempfile::tempdir_in("/tmp").unwrap();
    plugin.handle(&json!({ "id": 1, "method": "initialize", "params": {
        "protocolVersion": 1,
        "ruviVersion": "0.1.0",
        "name": "ruvi-mcp",
        "granted": ["ui", "listen-local"],
        "dataDir": data.path()
    } }));
    let _ = rx.recv().unwrap();
    plugin.handle(&json!({ "method": "initialized" }));
    let warn = recv_request(&rx, methods::UI_NOTIFY);
    plugin.handle(&json!({ "id": warn["id"], "result": null }));

    let snap = plugin.snapshot();
    assert!(snap.root_is_fallback);
    assert_eq!(snap.root.as_deref(), Some(data.path()));
    assert!(snap.missing_grants.iter().any(|g| g == "review"));
    assert!(snap.missing_grants.iter().any(|g| g == "editor-read"));

    plugin.handle(
        &json!({ "id": 2, "method": "command/run", "params": { "name": "Mcp", "args": "" } }),
    );
    let open = recv_request(&rx, methods::UI_OPEN);
    let rendered = render_view_lines(&open["params"]);
    assert!(rendered.contains("degraded (missing grants)"), "{rendered}");
    assert!(rendered.contains("Fallback: no project root"), "{rendered}");
    plugin.handle(&json!({ "id": open["id"], "result": { "view": 1 } }));

    plugin.shutdown_all();
    plugin.host.close();
}

#[test]
fn panel_actions_notify_and_disconnect_confirms_when_reviews_are_pending() {
    let (mut plugin, rx) = plugin();
    let data = tempfile::tempdir_in("/tmp").unwrap();
    init_with_grants(&mut plugin, &rx, data.path(), data.path());

    // `s` (stop) emits notification.
    plugin.handle(&json!({ "method": "ui/key", "params": { "view": 1, "action": "stop" } }));
    let stop_note = recv_request(&rx, methods::UI_NOTIFY);
    assert!(msg_text(&stop_note).contains("stopped"));
    plugin.handle(&json!({ "id": stop_note["id"], "result": null }));

    // `r` (start) emits notification.
    plugin.handle(&json!({ "method": "ui/key", "params": { "view": 1, "action": "start" } }));
    let start_note = recv_request(&rx, methods::UI_NOTIFY);
    assert!(msg_text(&start_note).contains("listening"));
    plugin.handle(&json!({ "id": start_note["id"], "result": null }));

    // `d` (disconnect) with no pending reviews notifies directly.
    plugin.handle(&json!({ "method": "ui/key", "params": { "view": 1, "action": "disconnect" } }));
    let disc_note = recv_request(&rx, methods::UI_NOTIFY);
    assert!(msg_text(&disc_note).contains("no active clients"));
    plugin.handle(&json!({ "id": disc_note["id"], "result": null }));

    // `d` (disconnect) with a pending review prompts via `ui/confirm`.
    let reviews = plugin.reviews.clone();
    let waiter = thread::spawn(move || reviews.wait(ruvi_plugin_sdk::protocol::ReviewId(77)));
    let deadline = Instant::now() + Duration::from_secs(2);
    while plugin.reviews.pending_count() == 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    plugin.handle(&json!({ "method": "ui/key", "params": { "view": 1, "action": "disconnect" } }));
    let confirm = recv_request(&rx, methods::UI_CONFIRM);
    assert!(msg_text(&confirm).contains("1 edit review"));
    plugin.handle(&json!({ "id": confirm["id"], "result": { "choice": "disconnect" } }));
    let confirmed_note = recv_request(&rx, methods::UI_NOTIFY);
    assert!(msg_text(&confirmed_note).contains("cancelled 1 pending"));
    plugin.handle(&json!({ "id": confirmed_note["id"], "result": null }));
    assert_eq!(waiter.join().unwrap(), None);

    plugin.shutdown_all();
    plugin.host.close();
}

#[test]
fn mcp_setup_shortcut_command_opens_setup_tab() {
    let (mut plugin, rx) = plugin();
    let data = tempfile::tempdir_in("/tmp").unwrap();
    init_with_grants(&mut plugin, &rx, data.path(), data.path());

    plugin.handle(&json!({
        "id": 20, "method": "command/run", "params": { "name": "McpSetup", "args": "" }
    }));
    let tab_req = recv_request(&rx, methods::TAB_OPEN);
    assert_eq!(tab_req["params"]["title"], "MCP Setup");
    plugin.handle(&json!({ "id": tab_req["id"], "result": { "tab": 3, "buffer": 12 } }));
    let stream_open = recv_request(&rx, methods::EDITOR_STREAM_OPEN);
    plugin.handle(&json!({ "id": stream_open["id"], "result": { "stream": 1 } }));
    let stream_write = recv_request(&rx, methods::EDITOR_STREAM_WRITE);
    plugin.handle(&json!({ "id": stream_write["id"], "result": null }));
    let stream_close = recv_request(&rx, methods::EDITOR_STREAM_CLOSE);
    plugin.handle(&json!({ "id": stream_close["id"], "result": null }));

    plugin.shutdown_all();
    plugin.host.close();
}

#[test]
fn retry_after_failed_listen_succeeds_without_restart() {
    let (mut plugin, rx) = plugin();
    let data = tempfile::tempdir_in("/tmp").unwrap();
    // Block `sockets` directory creation with a regular file.
    let blocker = data.path().join(sockets::SOCKETS_DIR);
    fs::write(&blocker, "not a directory").unwrap();

    init_with_grants(&mut plugin, &rx, data.path(), data.path());
    assert!(plugin.socket.is_none());
    assert!(matches!(plugin.bridge_state(), BridgeState::Error(_)));

    // Clear the blocker and retry via panel `r` (`start`) action.
    fs::remove_file(&blocker).unwrap();
    plugin.handle(&json!({ "method": "ui/key", "params": { "view": 1, "action": "start" } }));
    assert!(plugin.socket.is_some());
    assert!(matches!(plugin.bridge_state(), BridgeState::Listening(_)));

    plugin.shutdown_all();
    plugin.host.close();
}

#[test]
fn long_data_dir_reports_xdg_data_home_guidance() {
    let (mut plugin, rx) = plugin();
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let deep = tmp
        .path()
        .join("a".repeat(40))
        .join("b".repeat(40))
        .join("c".repeat(40));
    fs::create_dir_all(&deep).unwrap();

    init_with_grants(&mut plugin, &rx, &deep, tmp.path());
    assert!(plugin.socket.is_none());
    match plugin.bridge_state() {
        BridgeState::Error(msg) => {
            assert!(msg.contains("$XDG_DATA_HOME"), "{msg}");
            assert!(msg.contains(":mcp start"), "{msg}");
        }
        other => panic!("expected path-length Error state, got {other:?}"),
    }

    plugin.shutdown_all();
    plugin.host.close();
}

#[test]
fn pending_review_lifecycle_refreshes_open_status_panel() {
    use ruvi_plugin_sdk::protocol::ReviewId;
    let (mut plugin, rx) = plugin();
    let data = tempfile::tempdir_in("/tmp").unwrap();
    init_with_grants(&mut plugin, &rx, data.path(), data.path());
    plugin.handle(
        &json!({ "id": 10, "method": "command/run", "params": { "name": "Mcp", "args": "" } }),
    );
    let open = recv_request(&rx, methods::UI_OPEN);
    plugin.handle(&json!({ "id": open["id"], "result": { "view": 5 } }));
    let next_update = |p: &mut Plugin| {
        let req = recv_request(&rx, methods::UI_UPDATE);
        let text = render_view_lines(&req["params"]);
        p.handle(&json!({ "id": req["id"], "result": null }));
        text
    };
    let w1 = thread::spawn({
        let r = plugin.reviews.clone();
        move || r.wait(ReviewId(101))
    });
    assert!(next_update(&mut plugin).contains("Reviews: 1 pending (d will cancel)"));
    plugin.handle(&json!({ "method": methods::REVIEW_RESOLVED, "params": { "review": 101, "decision": "accepted", "applied": [] } }));
    assert!(!next_update(&mut plugin).contains("Reviews:"));
    assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
    assert!(w1.join().unwrap().is_some());
    let w2 = thread::spawn({
        let r = plugin.reviews.clone();
        move || r.wait(ReviewId(102))
    });
    assert!(next_update(&mut plugin).contains("Reviews: 1 pending"));
    plugin.reviews.cancel_all();
    assert!(!next_update(&mut plugin).contains("Reviews:"));
    assert_eq!(w2.join().unwrap(), None);
    plugin.shutdown_all();
    plugin.host.close();
}
