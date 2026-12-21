//! The plugin's answers to Ruvi's life-cycle messages.

use std::time::Duration;

use serde_json::json;
use tokio::io::AsyncReadExt;

use super::*;

fn plugin() -> (Plugin, mpsc::Receiver<Value>) {
    let (tx, rx) = mpsc::channel(HOST_CHANNEL_CAPACITY);
    (Plugin::new(Host::new(tx)), rx)
}

#[tokio::test]
async fn initialize_answers_protocol_1_and_subscribes_to_nothing() {
    let (mut plugin, mut rx) = plugin();
    let data = tempfile::tempdir().unwrap();
    let message = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": 1, "ruviVersion": "0.1.0", "name": "ruvi-mcp",
        "granted": [], "dataDir": data.path(), "root": "/p" } });
    assert_eq!(plugin.handle(&message), Flow::Continue);
    let answer = rx.recv().await.unwrap();
    assert_eq!(answer["id"], 1);
    assert_eq!(
        answer["result"],
        json!({ "protocolVersion": 1, "subscribe": [] })
    );
}

#[tokio::test]
async fn unknown_requests_get_method_not_found() {
    let (mut plugin, mut rx) = plugin();
    plugin.handle(&json!({ "jsonrpc": "2.0", "id": 2, "method": "ui/key", "params": {} }));
    assert_eq!(rx.recv().await.unwrap()["error"]["code"], METHOD_NOT_FOUND);
}

#[tokio::test]
async fn without_listen_local_the_plugin_does_not_listen_and_says_why() {
    let (mut plugin, mut rx) = plugin();
    let data = tempfile::tempdir().unwrap();
    plugin.handle(&json!({ "id": 1, "method": "initialize", "params": {
        "protocolVersion": 1, "granted": ["editor-read"], "dataDir": data.path() } }));
    let _ = rx.recv().await;
    plugin.handle(&json!({ "method": "initialized" }));
    let logged = rx.recv().await.unwrap();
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

#[tokio::test]
async fn exit_stops_the_loop_and_shutdown_removes_the_socket() {
    let (mut plugin, mut rx) = plugin();
    let data = tempfile::tempdir_in("/tmp").unwrap();
    let granted: Vec<&str> = REQUIRED_GRANTS.to_vec();
    plugin.handle(&json!({ "id": 1, "method": "initialize", "params": {
        "protocolVersion": 1, "granted": granted, "dataDir": data.path(), "root": "/p" } }));
    let _ = rx.recv().await;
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

#[tokio::test]
async fn peer_allowed_matches_owner_uid_and_rejects_mismatch() {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let sock_path = tmp.path().join("peer.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();
    let expected_uid = harden_socket(&sock_path).unwrap();
    let client = UnixStream::connect(&sock_path).await.unwrap();
    let (server, _) = listener.accept().await.unwrap();

    assert!(peer_allowed(&server, expected_uid));
    assert!(!peer_allowed(&server, expected_uid.wrapping_add(1)));
    drop(client);
}

#[tokio::test]
async fn accept_loop_enforces_connection_cap_and_releases_permits() {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let sock_path = tmp.path().join("cap.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();
    let expected_uid = harden_socket(&sock_path).unwrap();
    let (tx, _rx) = mpsc::channel(HOST_CHANNEL_CAPACITY);
    let session = Session {
        root: Some(tmp.path().to_path_buf()),
        data_dir: tmp.path().to_path_buf(),
    };
    let approvals = Approvals::new(tmp.path());
    let handle = tokio::spawn(accept_loop(
        listener,
        expected_uid,
        Host::new(tx),
        session,
        Reviews::default(),
        approvals,
    ));

    let mut held = Vec::with_capacity(MAX_MCP_CONNECTIONS);
    for _ in 0..MAX_MCP_CONNECTIONS {
        held.push(UnixStream::connect(&sock_path).await.unwrap());
    }
    // Give accept_loop a moment to acquire all permits.
    tokio::time::sleep(Duration::from_millis(50)).await;

    let mut overflow = UnixStream::connect(&sock_path).await.unwrap();
    let mut byte = [0u8; 1];
    let read = tokio::time::timeout(Duration::from_secs(2), overflow.read(&mut byte))
        .await
        .expect("overflow connection should close promptly")
        .unwrap();
    assert_eq!(read, 0, "connection over MAX_MCP_CONNECTIONS must get EOF");

    // Releasing one client frees a permit for a new connection.
    held.pop();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut accepted_replacement = false;
    while tokio::time::Instant::now() < deadline {
        let mut replacement = UnixStream::connect(&sock_path).await.unwrap();
        if tokio::time::timeout(Duration::from_millis(100), replacement.read(&mut byte))
            .await
            .is_err()
        {
            accepted_replacement = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        accepted_replacement,
        "replacement connection should be accepted"
    );

    handle.abort();
}
