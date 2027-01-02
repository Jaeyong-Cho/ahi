//! The window's end of the Server. Independent of GPUI.

use std::fmt;
use std::io;
use std::path::Path;
use std::process::Command;
use std::thread::JoinHandle;

use smol::channel::{Receiver, Sender};

use crate::language::tr;
use crate::machines::Machine;
use crate::protocol::{Ending, Message, Request, Snapshot, VERSION};
use crate::server;

/// The socket of the Server, in the directory of ahi.
pub const SOCKET: &str = "server.sock";

/// The Server is of another version than this program. It is the error inside the [`io::Error`]
/// that attaching to one ends with.
#[derive(Clone, Debug)]
pub struct Mismatch {
    /// That of the Server.
    pub version: String,
    /// What stopping it would end.
    pub ending: Ending,
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let server = &self.version;
        f.write_str(&tr(
            format!(
                "The Server is ahi {server}, and this is ahi {VERSION}. `ahi-cli server stop` ends it."
            ),
            format!(
                "Server는 ahi {server}, 이 프로그램은 ahi {VERSION}입니다. `ahi-cli server stop`으로 끝낼 수 있습니다."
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
                Ok(Message::Hello { version, ending }) if version != VERSION => {
                    return Err(io::Error::other(Mismatch { version, ending }));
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

/// Attaches to the Server of `machine`, over `ssh`.
pub fn remote(machine: &Machine) -> io::Result<(Client, Snapshot)> {
    #[cfg(unix)]
    return unix::through(machine.ssh());
    #[cfg(not(unix))]
    {
        let _ = machine;
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// Attaches to the Server that `command` carries on its standard input and output, as `ahi-cli
/// connect` does.
#[cfg(unix)]
pub fn through(command: Command) -> io::Result<(Client, Snapshot)> {
    unix::through(command)
}

/// Joins standard input and output to the socket of the Server of `directory`, which `server`
/// starts unless one answers. Returns once the Server hangs up.
#[cfg(unix)]
pub fn pipe(directory: &Path, server: &mut Command) -> io::Result<()> {
    unix::pipe(directory, server)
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

/// Says `request`, a [`Request::Start`], [`Request::Send`], [`Request::Wait`], [`Request::Ask`] or
/// [`Request::Run`], to the Server that runs for `directory`, and returns its [`Message::Started`],
/// [`Message::Sent`], [`Message::Waited`], [`Message::Answered`], [`Message::Ended`] or
/// [`Message::Declined`], however long that takes.
#[cfg(unix)]
pub fn ask(directory: &Path, request: Request) -> io::Result<Message> {
    let no_server = || io::Error::other(tr("no Server runs", "실행 중인 Server가 없습니다"));
    // No hello, as it is no window.
    let client = unix::attach(directory)
        .map_err(sandboxed)?
        .ok_or_else(no_server)?;
    client.send(request);
    loop {
        match client.messages.recv_blocking() {
            Ok(
                answer @ (Message::Started { .. }
                | Message::Sent { .. }
                | Message::Waited(_)
                | Message::Answered(_)
                | Message::Ended
                | Message::Declined),
            ) => {
                return Ok(answer);
            }
            Ok(Message::Refused(why) | Message::Problem(why)) => {
                return Err(io::Error::other(why));
            }
            Ok(_) => {}
            Err(_) => return Err(io::ErrorKind::ConnectionAborted.into()),
        }
    }
}

/// The error of a connect as an Agent is told of it. A sandbox refuses the socket as a file without
/// the permission is, and asking again does not help.
#[cfg(unix)]
fn sandboxed(error: io::Error) -> io::Error {
    if error.kind() != io::ErrorKind::PermissionDenied {
        return error;
    }
    io::Error::other(tr(
        format!(
            "The sandbox of this Agent blocks the Server of ahi: {error}. Do not try again. Tell \
             the user to let this Agent's sandbox use the network, or to turn that sandbox off."
        ),
        format!(
            "이 Agent의 sandbox가 ahi Server를 차단합니다: {error}. 다시 시도하지 말고, \
             사용자에게 이 Agent의 sandbox에서 네트워크를 허용하거나 그 sandbox를 끄도록 알리세요."
        ),
    ))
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

/// What an app does before it restarts: [`stop`], unless its window is that of the Server of `host`,
/// as a window on another machine ends no Server.
#[cfg(unix)]
pub fn stop_before_restart(host: Option<&str>, directory: &Path) -> io::Result<()> {
    match host {
        Some(_) => Ok(()),
        None => stop(directory),
    }
}

#[cfg(unix)]
mod unix {
    use std::fs::{self, File};
    use std::io::{self, Read as _, Write as _};
    use std::net::Shutdown;
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::os::unix::process::CommandExt as _;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    use smol::channel;

    use super::{Client, Mismatch, SOCKET};
    use crate::language::tr;
    use crate::protocol::{self, Snapshot};

    /// How long a Server has to answer after it is started.
    const START_WAIT: Duration = Duration::from_secs(10);

    /// `None` when no Server listens.
    pub(super) fn attach(directory: &Path) -> io::Result<Option<Client>> {
        dial(directory)?.map(client).transpose()
    }

    /// `None` when no Server listens.
    fn dial(directory: &Path) -> io::Result<Option<UnixStream>> {
        match UnixStream::connect(directory.join(SOCKET)) {
            Ok(stream) => Ok(Some(stream)),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    fn client(stream: UnixStream) -> io::Result<Client> {
        let (requests, outgoing) = channel::unbounded();
        let (incoming, messages) = channel::unbounded();
        let writer = protocol::bridge(stream, outgoing, incoming)?;
        Ok(Client {
            requests,
            messages,
            thread: writer,
            own: false,
        })
    }

    pub(super) fn connect(
        directory: &Path,
        server: &mut Command,
    ) -> io::Result<(Client, Snapshot)> {
        started(directory, server, || match attach(directory)? {
            Some(client) => client.greet().map(Some),
            None => Ok(None),
        })
    }

    pub(super) fn through(mut command: Command) -> io::Result<(Client, Snapshot)> {
        // A socket, so that the client is as that of the socket of a Server.
        let (near, far) = UnixStream::pair()?;
        let mut child = command
            .stdin(OwnedFd::from(far.try_clone()?))
            .stdout(OwnedFd::from(far))
            .stderr(Stdio::piped())
            .spawn()?;
        let program = command.get_program().to_string_lossy().into_owned();
        // Holds the far end, which is to close when the child does.
        drop(command);
        let mut stderr = child.stderr.take().expect("piped");
        let said = thread::spawn(move || {
            let mut said = String::new();
            let _ = stderr.read_to_string(&mut said);
            said
        });
        thread::spawn(move || child.wait());
        client(near)?.greet().map_err(|error| {
            // Said by the Server, not by the program that carries it.
            if error.get_ref().is_some_and(|e| e.is::<Mismatch>()) {
                return error;
            }
            let said = said.join().unwrap_or_default();
            match said.trim() {
                "" => io::Error::new(error.kind(), format!("{program}: {error}")),
                // Which names the program that said it.
                said => io::Error::new(error.kind(), said),
            }
        })
    }

    pub(super) fn pipe(directory: &Path, server: &mut Command) -> io::Result<()> {
        let mut from = started(directory, server, || dial(directory))?;
        let mut to = from.try_clone()?;
        thread::spawn(move || {
            let _ = io::copy(&mut io::stdin().lock(), &mut to);
            // The window is gone: the Server hangs up in turn.
            let _ = to.shutdown(Shutdown::Write);
        });
        let mut stdout = io::stdout().lock();
        io::copy(&mut from, &mut stdout)?;
        stdout.flush()
    }

    /// What `attempt` gets from the Server of `directory`, which `server` starts unless one
    /// answers.
    fn started<T>(
        directory: &Path,
        server: &mut Command,
        attempt: impl Fn() -> io::Result<Option<T>>,
    ) -> io::Result<T> {
        let deadline = Instant::now() + START_WAIT;
        let mut started: Option<Child> = None;
        loop {
            // One that is stopping takes the connection and says nothing: try again.
            match attempt() {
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
                let log = directory.join("server.log");
                let log = log.display();
                return Err(io::Error::other(tr(
                    format!("no answer from `ahi-cli server`, see {log}"),
                    format!("`ahi-cli server`가 응답하지 않습니다. {log}을(를) 확인하세요"),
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
