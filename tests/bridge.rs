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

/// Connects an agent and lets it in with `choice` ("once" or "always").
fn connect(ruvi: &mut FakeRuvi, dirs: &Dirs, cwd: &Path, choice: &str) -> Agent {
    let mut agent = Agent::connect(cwd, &dirs.xdg);
    let id = agent.initialize_request();
    let question = ruvi.expect_request("ui/confirm");
    assert!(
        question["params"]["message"]
            .as_str()
            .unwrap()
            .contains("test-agent 1.0")
    );
    ruvi.answer(&question, &json!({ "choice": choice }));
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
    let mut agent = connect(&mut ruvi, &dirs, &dirs.root.join("src"), "once");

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
    let initial_choice = if cfg!(target_os = "linux") {
        "always"
    } else {
        "once"
    };
    let mut agent = connect(&mut ruvi, &dirs, &dirs.root, initial_choice);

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

    // On Linux, "always" binds (client_name, peer_exe_path, peer_exe_sha256) in
    // schema v2 so the next connection from the same binary asks nothing. On
    // non-Linux Unix without `/proc/<pid>/exe`, the bridge fails safe to "once".
    let mut again = Agent::connect(&dirs.root, &dirs.xdg);
    let id = again.initialize_request();
    #[cfg(target_os = "linux")]
    {
        let stored: serde_json::Value = serde_json::from_slice(
            &std::fs::read(dirs.data.join("approved-clients.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(stored["version"], 2);
        assert_eq!(stored["clients"][0]["client_name"], "test-agent");
        assert!(stored["clients"][0]["peer_exe_path"].is_string());
        assert_eq!(
            stored["clients"][0]["peer_exe_sha256"]
                .as_str()
                .unwrap()
                .len(),
            64
        );
        assert!(again.response(id)["result"].is_object());
    }
    #[cfg(not(target_os = "linux"))]
    {
        let question = ruvi.expect_request("ui/confirm");
        let choices = question["params"]["choices"].as_array().unwrap();
        assert!(
            !choices.iter().any(|c| c["id"] == "always"),
            "non-Linux peers without verified exe identity must not offer Always allow"
        );
        ruvi.answer(&question, &json!({ "choice": "once" }));
        assert!(again.response(id)["result"].is_object());
    }
    again.close();
    ruvi.stop();
}

#[test]
fn v1_approvals_file_is_invalidated_and_reapproved_cleanly() {
    let dirs = dirs();
    let approvals_path = dirs.data.join("approved-clients.json");
    std::fs::write(&approvals_path, r#"{"clients":["test-agent"]}"#).unwrap();

    let mut ruvi = FakeRuvi::start();
    ruvi.initialize(&dirs.data, &dirs.root);
    wait_for_socket(&dirs.data.join("sockets"));

    // Even though "test-agent" was listed in v1, the bridge must still ask.
    let mut agent = Agent::connect(&dirs.root, &dirs.xdg);
    let id = agent.initialize_request();
    let question = ruvi.expect_request("ui/confirm");
    let choice = if cfg!(target_os = "linux") {
        "always"
    } else {
        "once"
    };
    ruvi.answer(&question, &json!({ "choice": choice }));
    assert!(agent.response(id)["result"].is_object());
    agent.close();

    #[cfg(target_os = "linux")]
    {
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&approvals_path).unwrap()).unwrap();
        assert_eq!(stored["version"], 2);
        assert_eq!(stored["clients"][0]["client_name"], "test-agent");
    }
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
    let mut agent = connect(&mut ruvi, &dirs, &dirs.root, "once");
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
    let mut agent = connect(&mut ruvi, &dirs, &dirs.root, "once");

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
