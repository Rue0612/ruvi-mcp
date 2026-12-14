//! The plugin's answers to Ruvi's life-cycle messages.

use serde_json::json;

use super::*;

fn plugin() -> (Plugin, mpsc::UnboundedReceiver<Value>) {
    let (tx, rx) = mpsc::unbounded_channel();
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
    assert!(
        logged["params"]["message"]
            .as_str()
            .unwrap()
            .contains("listen-local")
    );
    assert!(plugin.socket.is_none());
    assert!(plugin.status.contains("listen-local"));
}

#[tokio::test]
async fn exit_stops_the_loop_and_shutdown_removes_the_socket() {
    let (mut plugin, mut rx) = plugin();
    let data = tempfile::tempdir().unwrap();
    let granted: Vec<&str> = REQUIRED_GRANTS.to_vec();
    plugin.handle(&json!({ "id": 1, "method": "initialize", "params": {
        "protocolVersion": 1, "granted": granted, "dataDir": data.path(), "root": "/p" } }));
    let _ = rx.recv().await;
    plugin.handle(&json!({ "method": "initialized" }));
    let socket = plugin.socket.clone().expect("listening");
    assert!(socket.exists() && sockets::info_path(&socket).exists());
    plugin.handle(&json!({ "id": 2, "method": "shutdown" }));
    assert!(!socket.exists() && !sockets::info_path(&socket).exists());
    assert_eq!(plugin.handle(&json!({ "method": "exit" })), Flow::Exit);
}
