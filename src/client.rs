//! The window's end of the Server. Independent of GPUI.

use std::fmt;
use std::io;
use std::path::Path;
use std::process::Command;
use std::thread::JoinHandle;

use smol::channel::{Receiver, Sender};

use crate::language::tr;
use crate::protocol::{Message, Request, Snapshot, VERSION};
use crate::server;

/// The socket of the Server, in the directory of ahi.
pub const SOCKET: &str = "server.sock";

/// The Server is of another version than this program. It is the error inside the [`io::Error`]
/// that attaching to one ends with.
#[derive(Clone, Debug)]
pub struct Mismatch {
    /// That of the Server.
    pub version: String,
    /// How many Sessions have a turn open there.
    pub working: usize,
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let server = &self.version;
        f.write_str(&tr(
            format!(
                "The Server is ahi {server}, and this is ahi {VERSION}. `ahi server stop` ends it."
            ),
            format!(
                "Server는 ahi {server}, 이 프로그램은 ahi {VERSION}입니다. `ahi server stop`으로 끝낼 수 있습니다."
            ),
        ))
    }
}

impl std::error::Error for Mismatch {}

/// A window attached to the Server. Dropping it detaches.
pub struct Client {
    requests: Sender<Request>,
    messages: Receiver<Message>,
    /// The thread that [`Client::close`] waits for.
    thread: JoinHandle<()>,
    /// Whether the Server runs in this process, and so ends with the window.
    own: bool,
}

impl Client {
    pub fn send(&self, request: Request) {
        // Fails only once the Server is gone, which `messages` says by closing.
        let _ = self.requests.try_send(request);
    }

    /// To send requests from elsewhere. Closed once the client is.
    pub fn requests(&self) -> Sender<Request> {
        self.requests.clone()
    }

    /// Closed once the Server is gone.
    pub fn messages(&self) -> Receiver<Message> {
        self.messages.clone()
    }

    /// Detaches, with all that was sent on its way. A Server in this process saves and ends the
    /// Agents first.
    pub fn close(self) {
        if self.own {
            self.send(Request::Stop);
        }
        self.requests.close();
        let _ = self.thread.join();
    }

    fn greet(self) -> io::Result<(Client, Snapshot)> {
        self.send(Request::Hello {
            version: VERSION.to_owned(),
        });
        loop {
            match self.messages.recv_blocking() {
                Ok(Message::Snapshot(snapshot)) => return Ok((self, snapshot)),
                // Before the snapshot, which may be of a shape that this version does not know.
                Ok(Message::Hello { version, working }) if version != VERSION => {
                    return Err(io::Error::other(Mismatch { version, working }));
                }
                Ok(_) => {}
                Err(_) => return Err(io::ErrorKind::ConnectionAborted.into()),
            }
        }
    }
}

/// Attaches to the Server of the ahi directory `directory`, which `server` starts unless one
/// answers. Where there is no socket to listen on, the Server runs in this process.
pub fn connect(directory: &Path, server: &mut Command) -> io::Result<(Client, Snapshot)> {
    #[cfg(unix)]
    return unix::connect(directory, server);
    #[cfg(not(unix))]
    {
        let _ = server;
        in_process(directory)
    }
}

/// Attaches to a Server of `directory` that runs in this process, until [`Client::close`].
pub fn in_process(directory: &Path) -> io::Result<(Client, Snapshot)> {
    let (handle, thread) = server::start(directory.to_owned());
    let (requests, messages) = handle.attach();
    let client = Client {
        requests,
        messages,
        thread,
        own: true,
    };
    client.greet()
}

/// Ends the Server of `directory` and every Agent. Nothing happens when none runs.
#[cfg(unix)]
pub fn stop(directory: &Path) -> io::Result<()> {
    let Some(client) = unix::attach(directory)? else {
        return Ok(());
    };
    // No hello, as it is no window, and so one of another version is stopped too.
    client.send(Request::Stop);
    // Closed once it has ended them.
    while client.messages.recv_blocking().is_ok() {}
    Ok(())
}

#[cfg(unix)]
mod unix {
    use std::fs::{self, File};
    use std::io;
    use std::os::unix::net::UnixStream;
    use std::os::unix::process::CommandExt as _;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    use smol::channel;

    use super::{Client, Mismatch, SOCKET};
    use crate::protocol::{self, Snapshot};

    /// How long a Server has to answer after it is started.
    const START_WAIT: Duration = Duration::from_secs(10);

    /// `None` when no Server listens.
    pub(super) fn attach(directory: &Path) -> io::Result<Option<Client>> {
        let stream = match UnixStream::connect(directory.join(SOCKET)) {
            Ok(stream) => stream,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let (requests, outgoing) = channel::unbounded();
        let (incoming, messages) = channel::unbounded();
        let writer = protocol::bridge(stream, outgoing, incoming)?;
        Ok(Some(Client {
            requests,
            messages,
            thread: writer,
            own: false,
        }))
    }

    pub(super) fn connect(
        directory: &Path,
        server: &mut Command,
    ) -> io::Result<(Client, Snapshot)> {
        let deadline = Instant::now() + START_WAIT;
        let mut started: Option<Child> = None;
        loop {
            // One that is stopping takes the connection and says nothing: try again.
            let answered = match attach(directory) {
                Ok(Some(client)) => client.greet().map(Some),
                Ok(None) => Ok(None),
                Err(error) => Err(error),
            };
            match answered {
                Ok(Some(answered)) => {
                    // Reaps it, should it end before the window does.
                    if let Some(mut child) = started {
                        thread::spawn(move || child.wait());
                    }
                    return Ok(answered);
                }
                // Waiting would not change its version.
                Err(error) if error.get_ref().is_some_and(|e| e.is::<Mismatch>()) => {
                    return Err(error);
                }
                _ => {}
            }
            if Instant::now() > deadline {
                return Err(io::Error::other(format!(
                    "no answer from `ahi server`, see {}",
                    directory.join("server.log").display()
                )));
            }
            // One that exited may have found the last one still there.
            if started
                .as_mut()
                .is_none_or(|child| matches!(child.try_wait(), Ok(Some(_))))
            {
                started = Some(spawn(directory, server)?);
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Detached, so that it outlives the window and the terminal of that.
    fn spawn(directory: &Path, server: &mut Command) -> io::Result<Child> {
        fs::create_dir_all(directory)?;
        let log = File::options()
            .create(true)
            .append(true)
            .open(directory.join("server.log"))?;
        server
            .process_group(0)
            // Holds no directory of the user in use.
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
    }
}
