//! The plugin's answers to Ruvi's life-cycle messages.

use std::io::Read as _;
use std::time::{Duration, Instant};

use serde_json::json;

use super::*;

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
        "protocolVersion": 1, "granted": ["editor-read"], "dataDir": data.path() } }));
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
    assert!(plugin.status.contains("listen-local"));
}

#[test]
fn exit_stops_the_loop_and_shutdown_removes_the_socket() {
    let (mut plugin, rx) = plugin();
    let data = tempfile::tempdir_in("/tmp").unwrap();
    let granted: Vec<&str> = REQUIRED_GRANTS.to_vec();
    plugin.handle(&json!({ "id": 1, "method": "initialize", "params": {
        "protocolVersion": 1, "granted": granted, "dataDir": data.path(), "root": "/p" } }));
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
    let expected_uid = harden_socket(&sock_path).unwrap();
    let (tx, _rx) = mpsc::sync_channel(HOST_CHANNEL_CAPACITY);
    let session = Session {
        root: Some(tmp.path().to_path_buf()),
        data_dir: tmp.path().to_path_buf(),
    };
    let approvals = Approvals::new(tmp.path());
    let stop_flag = Arc::new(AtomicBool::new(false));
    let ctx = AcceptContext {
        expected_uid,
        stop_flag: Arc::clone(&stop_flag),
        host: Host::new(tx),
        session,
        reviews: Reviews::default(),
        approvals,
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
