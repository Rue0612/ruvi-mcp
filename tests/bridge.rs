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
