//! The socket of the Server, AF_UNIX on every platform. Independent of GPUI.

use std::io::{self, Write};
use std::net::Shutdown;

#[cfg(unix)]
pub use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
pub use uds_windows::{UnixListener, UnixStream};

/// The writing end of a socket, which hangs it up when it is dropped: its reading end then ends
/// too, and so does the other side.
pub(crate) struct Hangup(UnixStream);

impl Write for Hangup {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl Drop for Hangup {
    fn drop(&mut self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

/// The two ends of `stream`, as [`crate::protocol::bridge`] takes them.
pub(crate) fn split(stream: UnixStream) -> io::Result<(UnixStream, Hangup)> {
    Ok((stream.try_clone()?, Hangup(stream)))
}
