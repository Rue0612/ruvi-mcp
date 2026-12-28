//! End to end: a fake Ruvi drives the plugin, and a fake agent talks MCP to
//! it through `ruvi-mcp connect`, which finds the socket by project.

mod common;

use std::path::{Path, PathBuf};

use common::{Agent, FakeRuvi, tool_output, wait_for_socket};
use serde_json::json;

/// Directories laid out the way Ruvi lays them out.
struct Dirs {
    _tmp: tempfile::TempDir,
    xdg: PathBuf,
    data: PathBuf,
    root: PathBuf,
}

fn dirs() -> Dirs {
    // Under /tmp, not the system temp dir: macOS limits socket paths to 104
    // bytes, and its per-user temp dir is already about 50.
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let xdg = base.join("share");
    let data = xdg.join("ruvi/plugin-data/ruvi-mcp");
    let root = base.join("project");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    Dirs {
        _tmp: tmp,
        xdg,
        data,
        root,
    }
}

/// Connects an agent and lets it in.
fn connect(ruvi: &mut FakeRuvi, dirs: &Dirs, cwd: &Path) -> Agent {
    let mut agent = Agent::connect(cwd, &dirs.xdg);
    let id = agent.initialize_request();
    let question = ruvi.expect_request("ui/confirm");
    assert!(
        question["params"]["message"]
            .as_str()
            .unwrap()
            .contains("test-agent 1.0")
    );
    ruvi.answer(&question, &json!({ "choice": "once" }));
    let answer = agent.response(id);
    assert!(
        answer["result"]["capabilities"]["tools"].is_object(),
        "{answer}"
    );
    agent.initialized();
    agent
}

fn state(root: &Path) -> serde_json::Value {
    json!({
        "cwd": root, "mode": "visual", "active": 1, "cursor": { "line": 0, "col": 4 },
        "selection": [{ "line": 0, "col": 3 }, { "line": 0, "col": 6 }],
        "buffers": [{ "buffer": 1, "path": root.join("src/main.rs"), "filetype": "rust",
                      "version": 7, "modified": true }]
    })
}

#[test]
fn agent_lists_tools_and_reads_the_editor() {
    let dirs = dirs();
    let mut ruvi = FakeRuvi::start();
    ruvi.initialize(&dirs.data, &dirs.root);
    let socket = wait_for_socket(&dirs.data.join("sockets"));
    let mut agent = connect(&mut ruvi, &dirs, &dirs.root.join("src"));

    let id = agent.request("tools/list", &json!({}));
    let tools = agent.response(id)["result"]["tools"].clone();
    let mut names: Vec<&str> = tools
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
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
            "show_message"
        ]
    );

    let id = agent.call(
        "read_buffer",
        &json!({ "path": "src/main.rs", "start_line": 0, "end_line": 0 }),
    );
    let asked = ruvi.expect_request("editor/state");
    ruvi.answer(&asked, &state(&dirs.root));
    let asked = ruvi.expect_request("editor/text");
    assert_eq!(
        asked["params"],
        json!({ "buffer": 1, "lines": { "start": 0, "end": 0 } })
    );
    ruvi.answer(&asked, &json!({ "text": "fn main() {}", "version": 7 }));
    let read = tool_output(&agent.response(id));
    assert_eq!(read["text"], "fn main() {}");
    assert_eq!(read["version"], 7);

    let id = agent.call("get_selection", &json!({}));
    let asked = ruvi.expect_request("editor/state");
    ruvi.answer(&asked, &state(&dirs.root));
    let asked = ruvi.expect_request("editor/text");
    ruvi.answer(&asked, &json!({ "text": "fn main() {}", "version": 7 }));
    assert_eq!(
        tool_output(&agent.response(id))["selection"]["text"],
        "main"
    );

    agent.close();
    ruvi.stop();
    assert!(!socket.exists(), "shutdown removes the socket");
}

#[test]
fn propose_edit_answers_with_the_users_decision() {
    let dirs = dirs();
    let mut ruvi = FakeRuvi::start();
    ruvi.initialize(&dirs.data, &dirs.root);
    wait_for_socket(&dirs.data.join("sockets"));
    let mut agent = connect(&mut ruvi, &dirs, &dirs.root);

    let edit = json!({ "start": { "line": 0, "col": 3 }, "end": { "line": 0, "col": 7 }, "text": "start" });
    let id = agent.call(
        "propose_edit",
        &json!({ "path": "src/main.rs", "edits": [edit], "title": "Rename" }),
    );
    let asked = ruvi.expect_request("review/propose");
    assert_eq!(asked["params"]["title"], "Rename");
    assert_eq!(
        asked["params"]["changes"][0]["path"],
        dirs.root.join("src/main.rs").to_str().unwrap()
    );
    assert_eq!(asked["params"]["changes"][0]["edits"][0], edit);
    assert!(asked["params"]["changes"][0].get("delete").is_none());
    ruvi.answer(&asked, &json!({ "review": 9 }));
    ruvi.send(
        &json!({ "jsonrpc": "2.0", "method": "review/resolved", "params": {
        "review": 9, "decision": "partial",
        "applied": [{ "path": "src/main.rs", "acceptedHunks": 1, "rejectedHunks": 1 }] } }),
    );
    let decided = tool_output(&agent.response(id));
    assert_eq!(decided["decision"], "partial");
    assert_eq!(decided["applied"][0]["acceptedHunks"], 1);
    agent.close();
    ruvi.stop();
}

/// The agent keeps working while the user reads a review.
#[test]
fn other_requests_are_answered_while_a_review_is_open() {
    let dirs = dirs();
    let mut ruvi = FakeRuvi::start();
    ruvi.initialize(&dirs.data, &dirs.root);
    wait_for_socket(&dirs.data.join("sockets"));
    let mut agent = connect(&mut ruvi, &dirs, &dirs.root);

    let review = agent.call(
        "propose_edit",
        &json!({ "path": "src/main.rs", "edits": [] }),
    );
    let asked = ruvi.expect_request("review/propose");
    ruvi.answer(&asked, &json!({ "review": 1 }));

    let ping = agent.request("ping", &json!({}));
    assert!(agent.response(ping)["result"].is_object());
    let buffers = agent.call("get_open_buffers", &json!({}));
    let asked = ruvi.expect_request("editor/state");
    ruvi.answer(&asked, &state(&dirs.root));
    assert_eq!(tool_output(&agent.response(buffers))["active"], 1);

    ruvi.send(
        &json!({ "jsonrpc": "2.0", "method": "review/resolved", "params": {
        "review": 1, "decision": "rejected", "applied": [] } }),
    );
    assert_eq!(tool_output(&agent.response(review))["decision"], "rejected");
    agent.close();
    ruvi.stop();
}

/// Approvals saved by older versions let nobody in, and none are saved.
#[test]
fn saved_approvals_are_ignored_and_every_connection_asks() {
    let dirs = dirs();
    let saved = dirs.data.join("approved-clients.json");
    let old = r#"{"clients":["test-agent"]}"#;
    std::fs::write(&saved, old).unwrap();
    let mut ruvi = FakeRuvi::start();
    ruvi.initialize(&dirs.data, &dirs.root);
    wait_for_socket(&dirs.data.join("sockets"));
    for _ in 0..2 {
        connect(&mut ruvi, &dirs, &dirs.root).close();
    }
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), old);
    ruvi.stop();
}

/// Ruvi runs plugins in their own process namespace, where the kernel hides
/// who is on the other side of the socket.
#[cfg(target_os = "linux")]
#[test]
fn agents_connect_when_the_plugin_runs_in_a_sandbox() {
    let dirs = dirs();
    let Some(mut ruvi) = FakeRuvi::start_sandboxed(&dirs.data) else {
        return;
    };
    ruvi.initialize(&dirs.data, &dirs.root);
    wait_for_socket(&dirs.data.join("sockets"));
    let mut agent = connect(&mut ruvi, &dirs, &dirs.root);
    let id = agent.request("tools/list", &json!({}));
    assert!(agent.response(id)["result"]["tools"].is_array());
    agent.close();
    ruvi.stop();
}

#[test]
fn a_denied_agent_cannot_connect() {
    let dirs = dirs();
    let mut ruvi = FakeRuvi::start();
    ruvi.initialize(&dirs.data, &dirs.root);
    wait_for_socket(&dirs.data.join("sockets"));
    let mut agent = Agent::connect(&dirs.root, &dirs.xdg);
    let id = agent.initialize_request();
    let question = ruvi.expect_request("ui/confirm");
    ruvi.answer(&question, &json!({ "choice": "no" }));
    let answer = agent.response(id);
    assert!(answer["error"].is_object(), "{answer}");
    agent.close();
    ruvi.stop();
}

#[test]
fn ruvi_errors_reach_the_agent_as_tool_errors() {
    let dirs = dirs();
    let mut ruvi = FakeRuvi::start();
    ruvi.initialize(&dirs.data, &dirs.root);
    wait_for_socket(&dirs.data.join("sockets"));
    let mut agent = connect(&mut ruvi, &dirs, &dirs.root);
    let id = agent.call("open_file", &json!({ "path": "src/missing.rs" }));
    let asked = ruvi.expect_request("editor/open");
    ruvi.send(&json!({ "jsonrpc": "2.0", "id": asked["id"],
                       "error": { "code": -32010, "message": "cannot open file" } }));
    let answer = agent.response(id);
    assert_eq!(answer["result"]["isError"], true, "{answer}");
    assert!(
        tool_output(&answer)
            .as_str()
            .unwrap()
            .contains("cannot open file")
    );
    agent.close();
    ruvi.stop();
}

#[test]
fn path_escape_and_data_dir_are_blocked_by_bridge() {
    let dirs = dirs();
    let mut ruvi = FakeRuvi::start();
    ruvi.initialize(&dirs.data, &dirs.root);
    wait_for_socket(&dirs.data.join("sockets"));
    let mut agent = connect(&mut ruvi, &dirs, &dirs.root);

    let escape_id = agent.call("open_file", &json!({ "path": "../outside.rs" }));
    let escape_answer = agent.response(escape_id);
    assert_eq!(escape_answer["result"]["isError"], true, "{escape_answer}");
    assert!(
        tool_output(&escape_answer)
            .as_str()
            .unwrap()
            .contains("outside the project root")
    );

    let approvals_path = dirs.data.join("approved-clients.json");
    let data_id = agent.call(
        "propose_edit",
        &json!({ "path": approvals_path, "edits": [] }),
    );
    let data_answer = agent.response(data_id);
    assert_eq!(data_answer["result"]["isError"], true, "{data_answer}");

    agent.close();
    ruvi.stop();
}

fn render_view_lines(msg: &serde_json::Value) -> String {
    msg["params"]["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| {
            line.as_array()
                .unwrap()
                .iter()
                .map(|span| span["text"].as_str().unwrap())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn mcp_panel_tracks_clients_disconnects_and_opens_setup_tab() {
    let dirs = dirs();
    let mut ruvi = FakeRuvi::start();
    ruvi.initialize(&dirs.data, &dirs.root);
    let socket = wait_for_socket(&dirs.data.join("sockets"));
    let sock_name = socket.file_name().unwrap().to_str().unwrap();
    assert!(
        sock_name.len() < 20,
        "expected compact socket name, got {sock_name}"
    );

    let agent = connect(&mut ruvi, &dirs, &dirs.root);

    // Run `:mcp` to open the floating status panel.
    ruvi.send(&json!({
        "jsonrpc": "2.0", "id": 50, "method": "command/run",
        "params": { "name": "Mcp", "args": "" }
    }));
    let mut saw_cmd_reply = false;
    let open = loop {
        let msg = ruvi.recv();
        if msg.get("id") == Some(&json!(50)) {
            assert_eq!(msg["result"], json!(null));
            saw_cmd_reply = true;
            continue;
        }
        if msg.get("method") == Some(&json!("ui/open")) {
            break msg;
        }
    };
    if !saw_cmd_reply {
        let reply = ruvi.recv();
        assert_eq!(reply["id"], 50);
        assert_eq!(reply["result"], json!(null));
    }
    assert_eq!(open["params"]["kind"], "float");
    let rendered = render_view_lines(&open);
    assert!(rendered.contains("listening"), "{rendered}");
    let unwrapped: String = rendered.lines().map(str::trim).collect::<Vec<_>>().join("");
    assert!(
        unwrapped.contains(&socket.display().to_string()),
        "{rendered}"
    );
    assert!(rendered.contains("Clients: 1"), "{rendered}");
    assert!(rendered.contains("test-agent 1.0"), "{rendered}");
    ruvi.answer(&open, &json!({ "view": 3 }));

    // Press `d` in the panel to disconnect all active clients.
    ruvi.send(&json!({
        "jsonrpc": "2.0", "method": "ui/key",
        "params": { "view": 3, "action": "disconnect" }
    }));
    let mut saw_update = false;
    let mut saw_notify = false;
    while !(saw_update && saw_notify) {
        let msg = ruvi.recv();
        match msg.get("method").and_then(serde_json::Value::as_str) {
            Some("ui/update") => {
                assert_eq!(msg["params"]["view"], 3);
                let updated_text = render_view_lines(&msg);
                assert!(updated_text.contains("Clients: 0"), "{updated_text}");
                ruvi.answer(&msg, &json!(null));
                saw_update = true;
            }
            Some("ui/notify") => {
                assert!(
                    msg["params"]["message"]
                        .as_str()
                        .unwrap()
                        .contains("disconnected 1 active client(s)")
                );
                ruvi.answer(&msg, &json!(null));
                saw_notify = true;
            }
            _ => {}
        }
    }

    // Press `c` in the panel to open the copyable read-only setup tab;
    // the panel closes only after setup succeeds.
    ruvi.send(&json!({
        "jsonrpc": "2.0", "method": "ui/key",
        "params": { "view": 3, "action": "setup" }
    }));
    let tab = ruvi.expect_request("tab/open");
    assert_eq!(tab["params"]["transcript"], true);
    ruvi.answer(&tab, &json!({ "tab": 2, "buffer": 11 }));

    let stream_open = ruvi.expect_request("editor/stream/open");
    assert_eq!(stream_open["params"]["buffer"], 11);
    ruvi.answer(&stream_open, &json!({ "stream": 4 }));

    let stream_write = ruvi.expect_request("editor/stream/write");
    let setup_text = stream_write["params"]["text"].as_str().unwrap();
    assert!(setup_text.contains("\"mcpServers\""), "{setup_text}");
    assert!(
        setup_text.contains("claude mcp add ruvi --"),
        "{setup_text}"
    );
    ruvi.answer(&stream_write, &json!(null));

    let stream_close = ruvi.expect_request("editor/stream/close");
    assert_eq!(stream_close["params"]["cancel"], false);
    ruvi.answer(&stream_close, &json!(null));

    let closed = ruvi.expect_request("ui/close");
    assert_eq!(closed["params"]["view"], 3);
    ruvi.answer(&closed, &json!(null));

    agent.close();
    ruvi.stop();
}
