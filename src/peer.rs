//! Checks that a socket peer is the user who owns the socket.
//!
//! The socket's permissions already keep other users out; this still holds if
//! they are lost or the file system ignores them. The kernel records the uid
//! at `connect`, and gives it even when a sandbox hides the peer's process id.

use std::io;
use std::os::unix::net::UnixStream;

use tokio::net;
use tokio::runtime::{Builder, Runtime};

/// Accepts peers of one user only.
pub struct PeerCheck {
    owner: u32,
    /// tokio reads credentials from its own streams, which need a runtime. It
    /// runs no task and no thread.
    runtime: Runtime,
}

impl PeerCheck {
    /// A check that lets in only peers whose uid is `owner`.
    pub fn new(owner: u32) -> io::Result<Self> {
        let runtime = Builder::new_current_thread().enable_io().build()?;
        Ok(Self { owner, runtime })
    }

    /// Gives `stream` back, blocking, when its peer is the owner. Any error
    /// closes it.
    pub fn verify(&self, stream: UnixStream) -> io::Result<UnixStream> {
        let _guard = self.runtime.enter();
        stream.set_nonblocking(true)?;
        let stream = net::UnixStream::from_std(stream)?;
        let uid = stream.peer_cred()?.uid();
        if uid != self.owner {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("the peer has uid {uid}, not {}", self.owner),
            ));
        }
        let stream = stream.into_std()?;
        stream.set_nonblocking(false)?;
        Ok(stream)
    }
}

#[cfg(test)]
#[path = "peer_tests.rs"]
mod tests;
