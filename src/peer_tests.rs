//! Which peers pass the uid check.

use std::fs;
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::Duration;

use ruvi_plugin_sdk::unix_socket::PeerVerifier;

/// How long the peer waits before it writes.
const WRITE_DELAY: Duration = Duration::from_millis(50);

fn my_uid() -> u32 {
    let dir = tempfile::tempdir().unwrap();
    fs::metadata(dir.path()).unwrap().uid()
}

/// The stream comes back usable: a read waits for data instead of failing.
#[test]
fn the_owner_passes_and_the_stream_still_blocks() {
    let (server, mut client) = UnixStream::pair().unwrap();
    let check = PeerVerifier::new(my_uid()).unwrap();
    let (mut server, _creds) = check.verify(server).unwrap();
    let writer = thread::spawn(move || {
        thread::sleep(WRITE_DELAY);
        client.write_all(b"hi").unwrap();
    });
    let mut read = [0; 2];
    server.read_exact(&mut read).unwrap();
    writer.join().unwrap();
    assert_eq!(&read, b"hi");
}

#[test]
fn another_user_is_refused_and_the_connection_closes() {
    let (server, mut client) = UnixStream::pair().unwrap();
    let check = PeerVerifier::new(my_uid().wrapping_add(1)).unwrap();
    let err = check.verify(server).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(client.read(&mut [0]).unwrap(), 0);
}
