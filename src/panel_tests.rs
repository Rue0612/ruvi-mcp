//! Floating status panel rendering and copyable setup transcript formatting.

use super::*;

fn all_text(view: &View) -> String {
    view.lines
        .iter()
        .map(|line| {
            line.iter()
                .map(|span| span.text.as_str())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn status_view_shows_listening_state_clients_and_keys() {
    let snapshot = PanelSnapshot {
        state: BridgeState::Listening(PathBuf::from("/tmp/ruvi/sockets/ab12cd34.sock")),
        clients: vec!["claude-code 2.1".to_owned(), "cursor 0.9".to_owned()],
        exe_path: "/usr/local/bin/ruvi-mcp".to_owned(),
    };
    let view = build_status_view(&snapshot);
    assert_eq!(view.kind, "float");
    assert_eq!(view.title.as_deref(), Some(PANEL_TITLE));
    assert!(!view.list);

    let text = all_text(&view);
    assert!(text.contains("listening"));
    assert!(text.contains("/tmp/ruvi/sockets/ab12cd34.sock"));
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
    };
    let err_text = all_text(&build_status_view(&err_snapshot));
    assert!(err_text.contains("error"));
    assert!(err_text.contains("$XDG_DATA_HOME"));
    assert!(err_text.contains("(none connected)"));

    let stopped_snapshot = PanelSnapshot {
        state: BridgeState::Stopped,
        clients: Vec::new(),
        exe_path: "ruvi-mcp".to_owned(),
    };
    let stopped_text = all_text(&build_status_view(&stopped_snapshot));
    assert!(stopped_text.contains("stopped"));
    assert!(stopped_text.contains("Socket:  none"));
}

#[test]
fn status_view_emits_long_error_details_without_hardcoded_wrapping() {
    let long_err = "socket path /very/long/project/directory/name/exceeds/sixty-six/columns/easily; set $XDG_DATA_HOME to a shorter directory";
    assert!(long_err.len() > 66);
    let snapshot = PanelSnapshot {
        state: BridgeState::Error(long_err.to_owned()),
        clients: Vec::new(),
        exe_path: "ruvi-mcp".to_owned(),
    };
    let view = build_status_view(&snapshot);
    let expected = format!("  {long_err}");
    let matching_lines: Vec<String> = view
        .lines
        .iter()
        .map(|line| {
            line.iter()
                .map(|span| span.text.as_str())
                .collect::<String>()
        })
        .filter(|line| line.contains("socket path"))
        .collect();
    assert_eq!(matching_lines, vec![expected]);
}

#[test]
fn setup_transcript_contains_generic_json_and_claude_command() {
    let snapshot = PanelSnapshot {
        state: BridgeState::Listening(PathBuf::from("/tmp/s/abc12345.sock")),
        clients: Vec::new(),
        exe_path: "/opt/my path/ruvi-mcp".to_owned(),
    };
    let text = build_setup_transcript(&snapshot);
    assert!(text.contains("\"mcpServers\""));
    assert!(text.contains("\"command\": \"/opt/my path/ruvi-mcp\""));
    assert!(text.contains("\"connect\""));
    assert!(text.contains("claude mcp add ruvi -- '/opt/my path/ruvi-mcp' connect"));
    assert!(text.contains("Active socket: /tmp/s/abc12345.sock"));
}
