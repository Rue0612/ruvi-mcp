//! Floating status panel rendering and copyable setup transcript formatting.

use super::*;

fn line_texts(view: &View) -> Vec<String> {
    view.lines
        .iter()
        .map(|line| {
            line.iter()
                .map(|span| span.text.as_str())
                .collect::<String>()
        })
        .collect()
}

fn all_text(view: &View) -> String {
    line_texts(view).join("\n")
}

fn assert_all_lines_fit(view: &View) {
    for (idx, line) in line_texts(view).iter().enumerate() {
        let len = line.chars().count();
        assert!(
            len <= PANEL_TEXT_WIDTH,
            "line {idx} is {len} cols (limit {PANEL_TEXT_WIDTH}): `{line}`"
        );
    }
}

fn base_snapshot() -> PanelSnapshot {
    PanelSnapshot {
        state: BridgeState::Listening(PathBuf::from("/tmp/ruvi/sockets/ab12cd34.sock")),
        clients: vec!["claude-code 2.1".to_owned(), "cursor 0.9".to_owned()],
        exe_path: "/usr/local/bin/ruvi-mcp".to_owned(),
        missing_grants: Vec::new(),
        root: Some(PathBuf::from("/workspace/project")),
        root_is_fallback: false,
        pending_reviews: 0,
    }
}

#[test]
fn status_view_shows_listening_state_clients_and_keys() {
    let snapshot = base_snapshot();
    let view = build_status_view(&snapshot);
    assert_eq!(view.kind, ViewKind::Float);
    assert_eq!(view.title.as_deref(), Some(PANEL_TITLE));
    assert!(!view.list);
    let wire = serde_json::to_value(&view).unwrap();
    assert!(wire.get("cursor").is_none());
    assert_all_lines_fit(&view);

    let text = all_text(&view);
    assert!(text.contains("listening"));
    assert!(text.contains("/tmp/ruvi/sockets/ab12cd34.sock"));
    assert!(text.contains("Root:    /workspace/project"));
    assert!(text.contains("Clients: 2"));
    assert!(text.contains("claude-code 2.1"));
    assert!(text.contains("cursor 0.9"));
    assert!(text.contains("claude mcp add ruvi -- /usr/local/bin/ruvi-mcp connect"));
    assert!(text.contains("\"command\": \"/usr/local/bin/ruvi-mcp\""));

    let keys: Vec<(&str, &str)> = view
        .keys
        .iter()
        .map(|k| (k.key.as_str(), k.action.as_str()))
        .collect();
    assert_eq!(
        keys,
        vec![
            ("c", actions::SETUP),
            ("r", actions::START),
            ("s", actions::STOP),
            ("d", actions::DISCONNECT),
        ]
    );
}

#[test]
fn status_view_shows_error_guidance_and_stopped_state() {
    let err_snapshot = PanelSnapshot {
        state: BridgeState::Error("socket path is too long; set $XDG_DATA_HOME".to_owned()),
        clients: Vec::new(),
        exe_path: "ruvi-mcp".to_owned(),
        missing_grants: Vec::new(),
        root: None,
        root_is_fallback: false,
        pending_reviews: 0,
    };
    let err_view = build_status_view(&err_snapshot);
    assert_all_lines_fit(&err_view);
    let err_text = all_text(&err_view);
    assert!(err_text.contains("error"));
    assert!(err_text.contains("$XDG_DATA_HOME"));
    assert!(err_text.contains("(none connected)"));

    let stopped_snapshot = PanelSnapshot {
        state: BridgeState::Stopped,
        clients: Vec::new(),
        exe_path: "ruvi-mcp".to_owned(),
        missing_grants: Vec::new(),
        root: None,
        root_is_fallback: false,
        pending_reviews: 0,
    };
    let stopped_view = build_status_view(&stopped_snapshot);
    assert_all_lines_fit(&stopped_view);
    let stopped_text = all_text(&stopped_view);
    assert!(stopped_text.contains("stopped"));
    assert!(stopped_text.contains("Socket:  none"));
}

#[test]
fn status_view_wraps_long_paths_commands_clients_and_errors_to_56_columns() {
    let long_socket = PathBuf::from(
        "/Users/alice/Library/Application Support/ruvi/plugin-data/ruvi-mcp/sockets/ab12cd34ef56.sock",
    );
    let long_root = PathBuf::from(
        "/Users/alice/workspace/organization-name/very-long-repository-name-without-spaces/subproject",
    );
    let long_exe = "/Users/alice/.local/share/ruvi/plugins/ruvi-mcp/target/release/ruvi-mcp-binary";
    let long_client = "very-long-mcp-client-identifier-without-spaces-0123456789abcdef 9.8.7";

    let listening = PanelSnapshot {
        state: BridgeState::Listening(long_socket),
        clients: vec![long_client.to_owned()],
        exe_path: long_exe.to_owned(),
        missing_grants: vec![
            "editor-read".to_owned(),
            "project-read".to_owned(),
            "review".to_owned(),
        ],
        root: Some(long_root),
        root_is_fallback: true,
        pending_reviews: 3,
    };
    let listening_view = build_status_view(&listening);
    assert_all_lines_fit(&listening_view);

    let err_snapshot = PanelSnapshot {
        state: BridgeState::Error(
            "cannot bind Unix socket /Users/alice/Library/ApplicationSupport/ruvi/plugin-data/ruvi-mcp/sockets/0123456789abcdef.sock: path exceeds SUN_LEN; set $XDG_DATA_HOME to a shorter directory and run :mcp start".to_owned(),
        ),
        clients: Vec::new(),
        exe_path: long_exe.to_owned(),
        missing_grants: vec!["listen-local".to_owned()],
        root: Some(PathBuf::from("/tmp/fallback-data-dir")),
        root_is_fallback: true,
        pending_reviews: 0,
    };
    let err_view = build_status_view(&err_snapshot);
    assert_all_lines_fit(&err_view);
}

#[test]
fn status_view_shows_degraded_status_for_missing_grants_fallback_root_and_pending_reviews() {
    let snapshot = PanelSnapshot {
        state: BridgeState::Listening(PathBuf::from("/tmp/ruvi/sockets/ab12cd34.sock")),
        clients: vec!["claude-code 2.1".to_owned()],
        exe_path: "ruvi-mcp".to_owned(),
        missing_grants: vec!["review".to_owned(), "project-read".to_owned()],
        root: Some(PathBuf::from("/tmp/ruvi/data")),
        root_is_fallback: true,
        pending_reviews: 2,
    };
    let view = build_status_view(&snapshot);
    assert_all_lines_fit(&view);

    let text = all_text(&view);
    assert!(text.contains("degraded (missing grants)"), "{text}");
    assert!(!text.contains("Status:  listening"), "{text}");
    assert!(text.contains("Warning: missing grants"), "{text}");
    assert!(text.contains("review, project-read"), "{text}");
    assert!(text.contains("Fallback: no project root"), "{text}");
    assert!(text.contains("--socket"), "{text}");
    assert!(text.contains("RUVI_MCP_SOCKET"), "{text}");
    assert!(
        text.contains("Reviews: 2 pending (d will cancel)"),
        "{text}"
    );

    // Ensure degraded status uses warn style rather than ok.
    let status_line = &view.lines[0];
    assert_eq!(status_line[1].style, Style::Warn);
}

#[test]
fn setup_transcript_contains_generic_json_and_claude_command() {
    let snapshot = PanelSnapshot {
        state: BridgeState::Listening(PathBuf::from("/tmp/s/abc12345.sock")),
        clients: Vec::new(),
        exe_path: "/opt/my path/ruvi-mcp".to_owned(),
        missing_grants: Vec::new(),
        root: Some(PathBuf::from("/tmp/s/data")),
        root_is_fallback: true,
        pending_reviews: 0,
    };
    let text = build_setup_transcript(&snapshot);
    assert!(text.contains("\"mcpServers\""));
    assert!(text.contains("\"command\": \"/opt/my path/ruvi-mcp\""));
    assert!(text.contains("\"connect\""));
    assert!(text.contains("claude mcp add ruvi -- '/opt/my path/ruvi-mcp' connect"));
    assert!(text.contains("Active socket: /tmp/s/abc12345.sock"));
    assert!(text.contains("Bound root: /tmp/s/data (fallback:"));
}

#[test]
fn status_view_escapes_special_characters_in_generic_json_and_fits_width() {
    let exe_path = r#"/opt/my "quoted"\path/ruvi-mcp"#;
    let snapshot = PanelSnapshot {
        state: BridgeState::Listening(PathBuf::from("/tmp/s/abc12345.sock")),
        clients: Vec::new(),
        exe_path: exe_path.to_owned(),
        missing_grants: Vec::new(),
        root: Some(PathBuf::from("/workspace/project")),
        root_is_fallback: false,
        pending_reviews: 0,
    };
    let view = build_status_view(&snapshot);
    assert_all_lines_fit(&view);

    let lines = line_texts(&view);
    let start = lines
        .iter()
        .position(|line| line == "Generic JSON:")
        .expect("Generic JSON header")
        + 1;
    let end = lines
        .iter()
        .position(|line| line == "Claude Code:")
        .expect("Claude Code header");
    let snippet = lines[start..end]
        .iter()
        .map(|line| line.trim())
        .collect::<Vec<_>>()
        .join(" ");
    let parsed: serde_json::Value = serde_json::from_str(&format!("{{{snippet}}}"))
        .unwrap_or_else(|err| panic!("invalid JSON snippet `{snippet}`: {err}"));
    assert_eq!(parsed["ruvi"]["command"], exe_path);
    assert_eq!(parsed["ruvi"]["args"], json!(["connect"]));
}
