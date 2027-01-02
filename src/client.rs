//! The window's end of the Server. Independent of GPUI.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::net::Shutdown;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use smol::channel::{self, Receiver, Sender};

use crate::language::tr;
use crate::machines::Machine;
use crate::protocol::{self, Ending, Message, Request, Snapshot, VERSION};
use crate::socket::{self, UnixStream};

/// The socket of the Server, in the directory of ahi.
pub const SOCKET: &str = "server.sock";

/// How long a Server has to answer after it is started.
const START_WAIT: Duration = Duration::from_secs(10);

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

    /// Detaches, with all that was sent on its way.
    pub fn close(self) {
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
/// answers.
pub fn connect(directory: &Path, server: &mut Command) -> io::Result<(Client, Snapshot)> {
    started(directory, server, || match attach(directory)? {
        Some(client) => client.greet().map(Some),
        None => Ok(None),
    })
}

/// Attaches to the Server of `machine`, over `ssh`.
pub fn remote(machine: &Machine) -> io::Result<(Client, Snapshot)> {
    through(machine.ssh())
}

/// Attaches to the Server that `command` carries on its standard input and output, as `ahi-cli
/// connect` does.
pub fn through(mut command: Command) -> io::Result<(Client, Snapshot)> {
    // The window has no console, and one would flash up for `ssh`.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, crate::CREATE_NO_WINDOW);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let program = command.get_program().to_string_lossy().into_owned();
    let stdin = child.stdin.take().expect("piped");
    let stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let said = thread::spawn(move || {
        let mut said = Vec::new();
        let _ = stderr.read_to_end(&mut said);
        // Not all of what `ssh` and a shell say is UTF-8.
        String::from_utf8_lossy(&said).into_owned()
    });
    thread::spawn(move || child.wait());
    client(stdout, stdin).greet().map_err(|error| {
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

/// Joins standard input and output to the socket of the Server of `directory`, which `server`
/// starts unless one answers. Returns once the Server hangs up.
pub fn pipe(directory: &Path, server: &mut Command) -> io::Result<()> {
    let mut from = started(directory, server, || dial(directory))?;
    let mut to = from.try_clone()?;
    thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut to);
        // The window is gone: the Server hangs up in turn.
        let _ = to.shutdown(Shutdown::Write);
    });
    let mut stdout = io::stdout().lock();
    // Through a buffer of this process: for the types themselves Linux splices, which keeps a pipe
    // locked while it waits on the socket, so that its reader gets nothing of what is in it.
    io::copy(&mut (&mut from as &mut dyn io::Read), &mut stdout)?;
    stdout.flush()
}

/// Says `request`, a [`Request::Start`], [`Request::Send`], [`Request::Wait`], [`Request::Ask`] or
/// [`Request::Run`], to the Server that runs for `directory`, and returns its [`Message::Started`],
/// [`Message::Sent`], [`Message::Waited`], [`Message::Answered`], [`Message::Ended`] or
/// [`Message::Declined`], however long that takes.
pub fn ask(directory: &Path, request: Request) -> io::Result<Message> {
    let no_server = || io::Error::other(tr("no Server runs", "실행 중인 Server가 없습니다"));
    // No hello, as it is no window.
    let client = attach(directory)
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
pub fn stop(directory: &Path) -> io::Result<()> {
    let Some(client) = attach(directory)? else {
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
pub fn stop_before_restart(host: Option<&str>, directory: &Path) -> io::Result<()> {
    match host {
        Some(_) => Ok(()),
        None => stop(directory),
    }
}

/// `None` when no Server listens.
fn attach(directory: &Path) -> io::Result<Option<Client>> {
    let Some(stream) = dial(directory)? else {
        return Ok(None);
    };
    let (read, write) = socket::split(stream)?;
    Ok(Some(client(read, write)))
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

/// A client that hears the Server on `read` and says to it on `write`.
fn client(read: impl io::Read + Send + 'static, write: impl io::Write + Send + 'static) -> Client {
    let (requests, outgoing) = channel::unbounded();
    let (incoming, messages) = channel::unbounded();
    let thread = protocol::bridge(read, write, outgoing, incoming);
    Client {
        requests,
        messages,
        thread,
    }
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
        // Holds no directory of the user in use.
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    detached(server)
}

/// In a process group of its own, which no signal of the terminal of the window reaches.
#[cfg(unix)]
fn detached(server: &mut Command) -> io::Result<Child> {
    std::os::unix::process::CommandExt::process_group(server, 0).spawn()
}

/// With a console of its own that shows no window, which is what it starts inherits, and out of
/// the job of this process where that lets it, as a job may end what is in it.
#[cfg(windows)]
fn detached(server: &mut Command) -> io::Result<Child> {
    use std::os::windows::process::CommandExt as _;

    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP,
    };

    // A child inherits every inheritable handle: a Server that held those of this process would
    // keep whoever reads what this one prints waiting for as long as it runs.
    for standard in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: changes a flag of a handle of this process, and fails where it has none.
        unsafe { SetHandleInformation(GetStdHandle(standard), HANDLE_FLAG_INHERIT, 0) };
    }
    let flags = crate::CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;
    match server
        .creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB)
        .spawn()
    {
        // The job forbids it.
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            server.creation_flags(flags).spawn()
        }
        spawned => spawned,
    }
}
