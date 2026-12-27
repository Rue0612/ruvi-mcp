//! Active connection registry: capacity limits, client naming, and disconnect.

use std::io::Read as _;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::*;

#[test]
fn register_enforces_limit_and_tracks_labels() {
    let conns = Connections::new();
    let changes = Arc::new(AtomicUsize::new(0));
    let hook_changes = Arc::clone(&changes);
    conns.set_on_change(Arc::new(move || {
        hook_changes.fetch_add(1, Ordering::Relaxed);
    }));

    let (a, _a_peer) = UnixStream::pair().unwrap();
    let (b, _b_peer) = UnixStream::pair().unwrap();
    let (c, _c_peer) = UnixStream::pair().unwrap();

    let id1 = conns.try_register(a, 2).expect("first fits");
    let id2 = conns.try_register(b, 2).expect("second fits");
    assert!(conns.try_register(c, 2).is_none(), "third exceeds limit");
    assert_eq!(conns.snapshot(), vec![CONNECTING_LABEL, CONNECTING_LABEL]);

    conns.set_client_label(id1, "claude-code 2.1".to_owned());
    assert_eq!(conns.snapshot(), vec!["claude-code 2.1", CONNECTING_LABEL]);

    conns.remove(id2);
    assert_eq!(conns.snapshot(), vec!["claude-code 2.1"]);
    assert_eq!(changes.load(Ordering::Relaxed), 4);
}

#[test]
fn disconnect_all_closes_peer_streams_and_resets_count() {
    let conns = Connections::new();
    let (s1, mut p1) = UnixStream::pair().unwrap();
    let (s2, mut p2) = UnixStream::pair().unwrap();
    p1.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    p2.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let id1 = conns.try_register(s1, 4).unwrap();
    let id2 = conns.try_register(s2, 4).unwrap();
    conns.set_client_label(id1, "agent-a".to_owned());
    conns.set_client_label(id2, "agent-b".to_owned());
    assert_eq!(conns.snapshot().len(), 2);

    assert_eq!(conns.disconnect_all(), 2);
    assert_eq!(conns.snapshot(), Vec::<String>::new());

    let mut buf = [0u8; 1];
    for peer in [&mut p1, &mut p2] {
        assert_eq!(peer.read(&mut buf).unwrap(), 0, "peer must observe EOF");
    }

    // Removing already-disconnected ids is a harmless no-op.
    conns.remove(id1);
    conns.remove(id2);
    assert_eq!(conns.disconnect_all(), 0);
}
