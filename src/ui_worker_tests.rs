//! Unit tests for [`UiWorker`] setup tab reuse, error notifications, and
//! disconnect confirmation.

use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use ruvi_plugin_sdk::host::Host;
use ruvi_plugin_sdk::protocol::ReviewId;
use serde_json::{Value, json};

use super::*;
use crate::panel::BridgeState;

fn spawn_worker() -> (Host, UiWorker, mpsc::Receiver<Value>) {
    let (tx, rx) = mpsc::sync_channel(64);
    let host = Host::new(tx);
    let worker = UiWorker::spawn(host.clone());
    (host, worker, rx)
}

fn recv_method(rx: &mpsc::Receiver<Value>, expected: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let msg = rx
            .recv_timeout(remaining)
            .unwrap_or_else(|_| panic!("timed out waiting for {expected}"));
        if msg.get("method").and_then(Value::as_str) == Some(expected) {
            return msg;
        }
    }
}

fn ok_reply(host: &Host, req: &Value, result: &Value) {
    host.complete(&json!({ "id": req["id"], "result": result }));
}

fn err_reply(host: &Host, req: &Value, message: &str) {
    host.complete(&json!({
        "id": req["id"],
        "error": { "code": -32010, "message": message }
    }));
}

fn sample_snapshot() -> PanelSnapshot {
    PanelSnapshot {
        state: BridgeState::Listening(PathBuf::from("/tmp/s.sock")),
        clients: Vec::new(),
        exe_path: "ruvi-mcp".to_owned(),
        missing_grants: Vec::new(),
        root: Some(PathBuf::from("/tmp")),
        root_is_fallback: false,
        pending_reviews: 0,
    }
}

#[test]
fn open_setup_reuses_existing_tab_via_tab_focus_and_falls_back_when_closed() {
    let (host, worker, rx) = spawn_worker();

    // Open status panel first.
    worker.open_or_update(sample_snapshot());
    let open = recv_method(&rx, methods::UI_OPEN);
    ok_reply(&host, &open, &json!({ "view": 10 }));

    // First `open_setup` opens a new tab, writes stream, then closes panel.
    worker.open_setup("/tmp".to_owned(), "guide".to_owned());
    let tab_open = recv_method(&rx, methods::TAB_OPEN);
    ok_reply(&host, &tab_open, &json!({ "tab": 7, "buffer": 21 }));
    let stream_open = recv_method(&rx, methods::EDITOR_STREAM_OPEN);
    ok_reply(&host, &stream_open, &json!({ "stream": 3 }));
    let stream_write = recv_method(&rx, methods::EDITOR_STREAM_WRITE);
    ok_reply(&host, &stream_write, &Value::Null);
    let stream_close = recv_method(&rx, methods::EDITOR_STREAM_CLOSE);
    assert_eq!(stream_close["params"]["cancel"], false);
    ok_reply(&host, &stream_close, &Value::Null);
    let panel_close = recv_method(&rx, methods::UI_CLOSE);
    assert_eq!(panel_close["params"]["view"], 10);
    ok_reply(&host, &panel_close, &Value::Null);

    // Reopen panel, then trigger `open_setup` again: should call `tab/focus`.
    worker.open_or_update(sample_snapshot());
    let reopen = recv_method(&rx, methods::UI_OPEN);
    ok_reply(&host, &reopen, &json!({ "view": 11 }));

    worker.open_setup("/tmp".to_owned(), "guide".to_owned());
    let focus = recv_method(&rx, methods::TAB_FOCUS);
    assert_eq!(focus["params"]["tab"], 7);
    ok_reply(&host, &focus, &Value::Null);
    let close_again = recv_method(&rx, methods::UI_CLOSE);
    assert_eq!(close_again["params"]["view"], 11);
    ok_reply(&host, &close_again, &Value::Null);

    // If `tab/focus` fails (user closed the tab), it opens a fresh tab.
    worker.open_setup("/tmp".to_owned(), "guide".to_owned());
    let focus_fail = recv_method(&rx, methods::TAB_FOCUS);
    err_reply(&host, &focus_fail, "tab closed");
    let tab_reopen = recv_method(&rx, methods::TAB_OPEN);
    ok_reply(&host, &tab_reopen, &json!({ "tab": 8, "buffer": 22 }));
    let stream_open2 = recv_method(&rx, methods::EDITOR_STREAM_OPEN);
    ok_reply(&host, &stream_open2, &json!({ "stream": 4 }));
    let stream_write2 = recv_method(&rx, methods::EDITOR_STREAM_WRITE);
    ok_reply(&host, &stream_write2, &Value::Null);
    let stream_close2 = recv_method(&rx, methods::EDITOR_STREAM_CLOSE);
    ok_reply(&host, &stream_close2, &Value::Null);

    host.close();
}

#[test]
fn open_setup_keeps_panel_open_and_notifies_on_tab_or_stream_error() {
    let (host, worker, rx) = spawn_worker();

    // Open panel.
    worker.open_or_update(sample_snapshot());
    let open = recv_method(&rx, methods::UI_OPEN);
    ok_reply(&host, &open, &json!({ "view": 15 }));

    // 1. `tab/open` fails -> ui/notify error, panel stays open.
    worker.open_setup("/tmp".to_owned(), "guide".to_owned());
    let tab_open = recv_method(&rx, methods::TAB_OPEN);
    err_reply(&host, &tab_open, "permission denied");
    let notify = recv_method(&rx, methods::UI_NOTIFY);
    assert_eq!(notify["params"]["level"], "error");
    assert!(
        notify["params"]["message"]
            .as_str()
            .unwrap()
            .contains("cannot open setup tab")
    );
    ok_reply(&host, &notify, &Value::Null);

    // Panel is still tracked as open, so `refresh_if_open` sends `ui/update`.
    worker.refresh_if_open(sample_snapshot());
    let update = recv_method(&rx, methods::UI_UPDATE);
    assert_eq!(update["params"]["view"], 15);
    ok_reply(&host, &update, &Value::Null);

    // 2. `editor/stream/write` fails -> cancels stream, notifies error, panel stays open.
    worker.open_setup("/tmp".to_owned(), "guide".to_owned());
    let tab_open2 = recv_method(&rx, methods::TAB_OPEN);
    ok_reply(&host, &tab_open2, &json!({ "tab": 9, "buffer": 30 }));
    let stream_open = recv_method(&rx, methods::EDITOR_STREAM_OPEN);
    ok_reply(&host, &stream_open, &json!({ "stream": 6 }));
    let stream_write = recv_method(&rx, methods::EDITOR_STREAM_WRITE);
    err_reply(&host, &stream_write, "stream write failed");
    let stream_cancel = recv_method(&rx, methods::EDITOR_STREAM_CLOSE);
    assert_eq!(stream_cancel["params"]["cancel"], true);
    ok_reply(&host, &stream_cancel, &Value::Null);
    let notify2 = recv_method(&rx, methods::UI_NOTIFY);
    assert_eq!(notify2["params"]["level"], "error");
    assert!(
        notify2["params"]["message"]
            .as_str()
            .unwrap()
            .contains("cannot write setup guide")
    );
    ok_reply(&host, &notify2, &Value::Null);

    // Panel is still open.
    worker.refresh_if_open(sample_snapshot());
    let update2 = recv_method(&rx, methods::UI_UPDATE);
    assert_eq!(update2["params"]["view"], 15);
    ok_reply(&host, &update2, &Value::Null);

    host.close();
}

#[test]
fn confirm_disconnect_cancels_reviews_only_when_user_confirms() {
    let (host, worker, rx) = spawn_worker();
    let reviews = Reviews::default();
    let connections = Connections::new();

    // Register a pending review waiter.
    let reviews_for_wait = reviews.clone();
    let waiter = thread::spawn(move || reviews_for_wait.wait(ReviewId(42)));
    let deadline = Instant::now() + Duration::from_secs(2);
    while reviews.pending_count() == 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(reviews.pending_count(), 1);

    // 1. User declines -> review stays pending, notification emitted.
    worker.confirm_disconnect(1, reviews.clone(), connections.clone(), sample_snapshot);
    let confirm1 = recv_method(&rx, methods::UI_CONFIRM);
    ok_reply(&host, &confirm1, &json!({ "choice": CONFIRM_KEEP }));
    let notify1 = recv_method(&rx, methods::UI_NOTIFY);
    assert!(
        notify1["params"]["message"]
            .as_str()
            .unwrap()
            .contains("cancelled")
    );
    ok_reply(&host, &notify1, &Value::Null);
    assert_eq!(reviews.pending_count(), 1);

    // 2. User confirms -> review is cancelled and waiter returns None.
    worker.confirm_disconnect(1, reviews.clone(), connections.clone(), sample_snapshot);
    let confirm2 = recv_method(&rx, methods::UI_CONFIRM);
    ok_reply(&host, &confirm2, &json!({ "choice": CONFIRM_DISCONNECT }));
    let notify2 = recv_method(&rx, methods::UI_NOTIFY);
    assert!(
        notify2["params"]["message"]
            .as_str()
            .unwrap()
            .contains("cancelled 1 pending review(s)")
    );
    ok_reply(&host, &notify2, &Value::Null);
    assert_eq!(reviews.pending_count(), 0);
    assert_eq!(waiter.join().unwrap(), None);

    host.close();
}

#[test]
fn open_setup_opens_fresh_tab_when_transcript_text_changes_and_reuses_new_tab() {
    let (host, worker, rx) = spawn_worker();

    // First `open_setup` opens tab 7 with initial transcript.
    worker.open_setup("/tmp".to_owned(), "socket: /tmp/a.sock".to_owned());
    let tab1 = recv_method(&rx, methods::TAB_OPEN);
    ok_reply(&host, &tab1, &json!({ "tab": 7, "buffer": 21 }));
    let sopen1 = recv_method(&rx, methods::EDITOR_STREAM_OPEN);
    ok_reply(&host, &sopen1, &json!({ "stream": 1 }));
    let swrite1 = recv_method(&rx, methods::EDITOR_STREAM_WRITE);
    assert_eq!(swrite1["params"]["text"], "socket: /tmp/a.sock");
    ok_reply(&host, &swrite1, &Value::Null);
    let sclose1 = recv_method(&rx, methods::EDITOR_STREAM_CLOSE);
    ok_reply(&host, &sclose1, &Value::Null);

    // Unchanged text reuses tab 7 via `tab/focus`.
    worker.open_setup("/tmp".to_owned(), "socket: /tmp/a.sock".to_owned());
    let focus1 = recv_method(&rx, methods::TAB_FOCUS);
    assert_eq!(focus1["params"]["tab"], 7);
    ok_reply(&host, &focus1, &Value::Null);

    // Open status panel, then trigger `open_setup` with updated text: must open a fresh tab and close panel.
    worker.open_or_update(sample_snapshot());
    let panel = recv_method(&rx, methods::UI_OPEN);
    ok_reply(&host, &panel, &json!({ "view": 12 }));

    worker.open_setup("/tmp".to_owned(), "socket: /tmp/b.sock".to_owned());
    let tab2 = recv_method(&rx, methods::TAB_OPEN);
    ok_reply(&host, &tab2, &json!({ "tab": 8, "buffer": 22 }));
    let sopen2 = recv_method(&rx, methods::EDITOR_STREAM_OPEN);
    ok_reply(&host, &sopen2, &json!({ "stream": 2 }));
    let swrite2 = recv_method(&rx, methods::EDITOR_STREAM_WRITE);
    assert_eq!(swrite2["params"]["text"], "socket: /tmp/b.sock");
    ok_reply(&host, &swrite2, &Value::Null);
    let sclose2 = recv_method(&rx, methods::EDITOR_STREAM_CLOSE);
    ok_reply(&host, &sclose2, &Value::Null);
    let close_panel = recv_method(&rx, methods::UI_CLOSE);
    assert_eq!(close_panel["params"]["view"], 12);
    ok_reply(&host, &close_panel, &Value::Null);

    // Calling again with the new text focuses tab 8.
    worker.open_setup("/tmp".to_owned(), "socket: /tmp/b.sock".to_owned());
    let focus2 = recv_method(&rx, methods::TAB_FOCUS);
    assert_eq!(focus2["params"]["tab"], 8);
    ok_reply(&host, &focus2, &Value::Null);

    host.close();
}

#[test]
fn the_disconnect_question_offers_the_safe_answer_first() {
    let question = disconnect_question(1);
    let first = &question.choices[0];
    assert_eq!(first.id, CONFIRM_KEEP);
    assert_eq!(question.default_id.as_deref(), Some(CONFIRM_KEEP));
    for choice in &question.choices {
        assert!(!matches!(choice.shortcut, Some('j' | 'k' | 'q')));
    }
}
