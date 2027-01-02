//! The Server: the one owner of the Registry, its Store and the Connections to the Agents. A window
//! is a client of it, over its socket.
//! Independent of GPUI.
//!
//! Everything that happens goes through one channel that one loop takes from, so that the snapshot
//! a window gets and the changes after it neither lose nor repeat anything.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use smol::channel::{self, Receiver, Sender};

use crate::config::{Agent, Config};
use crate::connection::{self, Event, Listed};
use crate::conversation::{QuestionOutcome, Status, TurnEnd};
use crate::language::{Language, tr};
use crate::prompt::{self, Composed, Image, ImageKind, Picture, Prompt, Refusal};
use crate::protocol::{
    Awaited, Choices, Closing, Letter, ListedAgent, Message, Reason, Request, Snapshot,
    TurnOutcome, VERSION, Waited, child_not_cleared,
};
use crate::question::{Answer, Question};
use crate::queue::{Queue, QueuedPrompt};
use crate::registry::{Registry, Session, SessionId, SpaceId, Tab, TerminalId};
use crate::screen::Size;
use crate::shim::{Past, Program, Start};
use crate::socket::{self, UnixListener};
use crate::store::Store;
use crate::terminal::Shell;

/// How long a change waits for more of them before it is saved: a Reply grows many times a second.
const SAVE_DELAY: Duration = Duration::from_millis(500);

/// How long what a shell prints waits for more of it before the windows are told: one frame.
const FRAME: Duration = Duration::from_millis(16);

/// How often the records of long-closed Sessions are removed.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// How many messages a window may have yet to take before its screens are held back.
const BACKLOG: usize = 8;

/// Tells the clients apart.
type ClientId = u64;

enum Input {
    Attached(ClientId, Sender<Message>),
    Request(ClientId, Request),
    Gone(ClientId),
    Agent(SessionId, Event),
    /// The time of the [`Waiter`] of this client is over.
    TimedOut(ClientId),
    /// The shell of the Terminal has printed something.
    Printed(TerminalId),
    /// The windows are to be told what the Terminal shows.
    Flush(TerminalId),
    /// The shell of the Terminal is over.
    Exited(TerminalId),
    /// A day has passed since the records of long-closed Sessions were last removed.
    DayPassed,
    /// What an Agent listed, for the [`Request::Conversations`] of this client about the Session.
    Listed(ClientId, SessionId, Result<Vec<Listed>, String>),
    /// What an Agent listed, to continue the last conversation for the command of this client.
    Continued(ClientId, Asked, Result<Vec<Listed>, String>),
}

/// What a command asked of a Session whose conversation the user is yet to pick.
struct Unpicked {
    model: Option<String>,
    prompt: Option<String>,
}

/// A [`Request::Run`] that the Server took.
struct Asked {
    terminal: TerminalId,
    agent: Agent,
    directory: PathBuf,
    model: Option<String>,
    prompt: Option<String>,
}

/// A client of the Server: a window, or one that only commands it.
struct AttachedClient {
    messages: Sender<Message>,
    /// Whether it said hello, and so has a snapshot to apply changes to and tells the user of
    /// them. A client that only commands the Server says none, and is no window.
    greeted: bool,
    /// The Session that has its focus.
    shows: Option<SessionId>,
}

/// To attach clients to a running Server.
#[derive(Clone)]
pub struct Handle(Sender<Input>);

impl Handle {
    /// The two ends of a new client. Dropping the sender detaches it.
    pub fn attach(&self) -> (Sender<Request>, Receiver<Message>) {
        static ATTACHED: AtomicU64 = AtomicU64::new(0);
        let id = ATTACHED.fetch_add(1, Ordering::Relaxed);
        let (messages, received) = channel::unbounded();
        let (requests, asked) = channel::unbounded();
        let inputs = self.0.clone();
        let _ = inputs.try_send(Input::Attached(id, messages));
        thread::spawn(move || {
            while let Ok(request) = asked.recv_blocking() {
                let _ = inputs.try_send(Input::Request(id, request));
            }
            let _ = inputs.try_send(Input::Gone(id));
        });
        (requests, received)
    }
}

/// Runs the Server of `directory` in this process, listening on its socket until it is stopped.
/// Returns at once when another one already runs.
pub fn run(directory: PathBuf) -> std::io::Result<()> {
    use std::fs::{self, File, TryLockError};

    // On macOS the window starts this from a thread that blocks signals, which a process inherits.
    // Without SIGCHLD neither the Server nor an Agent is told that a child of theirs ended.
    // SAFETY: the set is initialized before it is read. No other thread has started yet.
    #[cfg(unix)]
    unsafe {
        let mut none = std::mem::zeroed();
        libc::sigemptyset(&mut none);
        libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
    }

    fs::create_dir_all(&directory)?;
    // Held until the process ends. Only its holder touches the socket.
    let lock = File::options()
        .create(true)
        // Windows locks no file that is open only to append.
        .read(true)
        .append(true)
        .open(directory.join("server.lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(()),
        Err(TryLockError::Error(error)) => return Err(error),
    }
    // The Server is in no job of its own, which would also end what has a window of its own, such
    // as an editor started from a Terminal. An Agent has one by `ahi-cli job`, and a shell and the
    // console programs in it end with its pseudo console.
    #[cfg(windows)]
    {
        // A Server is started as a process group of its own, which ignores Ctrl+C, as then would
        // all that it starts, the shells of its Terminals too.
        // SAFETY: with no handler, it only says whether Ctrl+C is ignored.
        unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0) };
        if let Err(error) = crate::shim::link_commands(&directory) {
            eprintln!("could not set up the commands of a Terminal: {error}");
        }
    }
    let socket = directory.join(crate::client::SOCKET);
    // Left by a Server that was killed.
    match fs::remove_file(&socket) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let listener = UnixListener::bind(&socket)?;
    // On Windows it has the ACL of the directory, which is that of `%APPDATA%`: the user, SYSTEM
    // and Administrators.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    }

    let (inputs, received) = channel::unbounded();
    let handle = Handle(inputs.clone());
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (requests, messages) = handle.attach();
            match socket::split(stream) {
                Ok((read, write)) => {
                    crate::protocol::bridge(read, write, messages, requests);
                }
                Err(error) => eprintln!("could not serve a client: {error}"),
            }
        }
    });
    // The clients are told that it is over only once the socket is gone.
    let _clients = smol::block_on(serve(directory, inputs, received));
    fs::remove_file(socket)
}

/// `ahi-cli job <server> <program> [<argument>...]`, which an Agent runs as: the program and all
/// that it starts are in a job of their own, which ends with this process, and this process ends
/// with the Server, of that process id.
#[cfg(windows)]
pub(crate) fn run_in_job(mut args: crate::cli::Args) -> std::process::ExitCode {
    let server = args.next().and_then(|id| id.to_str()?.parse::<u32>().ok());
    let (Some(server), Some(program)) = (server, args.next()) else {
        return std::process::ExitCode::FAILURE;
    };
    let _ = (server, end_with as fn(u32) -> std::io::Result<()>);
    let status = end_what_it_starts_with_it()
        .and_then(|()| Command::new(&program).args(args).status());
    match status {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => {
            eprintln!("{}: {error}", program.display());
            std::process::ExitCode::FAILURE
        }
    }
}

/// Ends this process once the one of `id` is over, which an Agent that reads on past the end of
/// its input would not.
#[cfg(windows)]
fn end_with(id: u32) -> std::io::Result<()> {
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};

    use windows_sys::Win32::System::Threading::{
        INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    // SAFETY: it takes no pointer.
    let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, id) };
    if process.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: a handle that was just opened, and that is closed only with this.
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    std::thread::spawn(move || {
        // SAFETY: the handle is open while this runs.
        unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) };
        std::process::exit(1);
    });
    Ok(())
}

/// Puts this process in a job that ends all that is in it once this process is over: what an Agent
/// starts would stay, as Windows ends no process group. A Server that one of them starts may leave.
#[cfg(windows)]
fn end_what_it_starts_with_it() -> std::io::Result<()> {
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // SAFETY: the job has no name and default security, and `limits` is of the class and the size
    // that are told. Its handle is never closed, so that it is when this process ends.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        let set = !job.is_null()
            && SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            ) != 0
            && AssignProcessToJobObject(job, GetCurrentProcess()) != 0;
        if !set {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// A [`Request::Wait`] that is not over.
struct Waiter {
    /// The one whose Agent waits, which has a turn open.
    from: SessionId,
    awaited: Vec<SessionId>,
    all: bool,
    /// Says that the time is over, unless it is dropped first.
    _timeout: smol::Task<()>,
}

/// A Child whose Agent is yet to be ready for it. Until then it is no Session to anyone: no
/// window has it, `ahi-cli wait` does not await it and it is not prompted.
enum Starting {
    /// A [`Request::Start`] with choices that its Agent has yet to take.
    New { client: ClientId, task: String },
    /// A closed Child that is opened again, with each [`Request::Send`] that waits for it, the
    /// oldest first.
    Reopened(Vec<(ClientId, Letter)>),
}

struct Server {
    directory: PathBuf,
    registry: Registry,
    /// What went wrong that belongs to no Session, for every window that attaches.
    problems: Vec<String>,
    /// By the Session they are for, the oldest first. Only one with a turn open, or with Queued
    /// Prompts to go out ahead of them, has any, and they end with the Server.
    inboxes: HashMap<SessionId, VecDeque<Letter>>,
    /// By the Child.
    starting: HashMap<SessionId, Starting>,
    /// By the client that waits. They end with the turn of the Session they are of.
    waiters: HashMap<ClientId, Waiter>,
    /// By the client that asks, the Session and the Question it waits with. They end with the
    /// turn of the Session.
    askers: HashMap<ClientId, (SessionId, u64)>,
    /// By the Terminal a command was typed in, the client that waits for its Session to close.
    commands: HashMap<TerminalId, ClientId>,
    /// The prompts of commands that wait for the history of their Session to be read.
    awaiting_history: HashMap<SessionId, String>,
    /// Until the user picks its conversation, or prompts it as it is.
    unpicked: HashMap<SessionId, Unpicked>,
    /// The id of the latest Question.
    asked: u64,
    /// The Sessions whose open turn the user cancelled.
    stopping: HashSet<SessionId>,
    /// The id of the latest Queued Prompt.
    last_queued: u64,
    terminals: HashMap<TerminalId, OpenTerminal>,
    /// Whether the window that told last is dark, which every shell reads.
    dark: Arc<AtomicBool>,
    /// The windows that a screen was held back from, which are owed the whole of it.
    behind: HashSet<(ClientId, TerminalId)>,
    clients: HashMap<ClientId, AttachedClient>,
    /// To itself, for what the Agents say.
    inputs: Sender<Input>,
}

struct OpenTerminal {
    shell: Shell,
    /// The window that typed into it last, whose size it has.
    typist: Option<ClientId>,
    /// Whether an [`Input::Flush`] of it is on its way: never more than one is.
    flush_pending: bool,
}

/// Takes `received` until a client says stop, then saves and ends the Agents. Returns the clients,
/// which see that it is over once they are dropped.
async fn serve(
    directory: PathBuf,
    inputs: Sender<Input>,
    received: Receiver<Input>,
) -> HashMap<ClientId, AttachedClient> {
    let (registry, problems) = Registry::load(Store::new(directory.clone()));
    // Above those of the restored ones, so that no two share an id.
    let restored = registry.sessions().flat_map(|s| &s.queue.prompts);
    let last_queued = restored.map(|prompt| prompt.id).max().unwrap_or(0);
    let mut server = Server {
        directory,
        registry,
        problems,
        inboxes: HashMap::new(),
        starting: HashMap::new(),
        waiters: HashMap::new(),
        askers: HashMap::new(),
        commands: HashMap::new(),
        awaiting_history: HashMap::new(),
        unpicked: HashMap::new(),
        asked: 0,
        stopping: HashSet::new(),
        last_queued,
        terminals: HashMap::new(),
        dark: Arc::default(),
        behind: HashSet::new(),
        clients: HashMap::new(),
        inputs,
    };
    server.remove_long_closed();
    let inputs = server.inputs.clone();
    // Ends when it is dropped, with the Server.
    let _daily = smol::spawn(async move {
        loop {
            smol::Timer::after(DAY).await;
            let _ = inputs.try_send(Input::DayPassed);
        }
    });
    server.restore_terminals();
    let mut save_at = None;
    loop {
        let input = async { received.recv().await.ok() };
        let input = match save_at {
            None => input.await,
            // The timer first, so that a Reply that keeps coming does not put the save off.
            Some(at) => {
                let due = async {
                    smol::Timer::at(at).await;
                    None
                };
                let next = smol::future::or(due, input).await;
                if next.is_none() {
                    server.save();
                    save_at = None;
                    continue;
                }
                next
            }
        };
        // Never closed, as the Server holds a sender itself.
        let Some(input) = input else {
            break;
        };
        if !server.handle(input) {
            break;
        }
        if save_at.is_none() && server.registry.unsaved() {
            save_at = Some(Instant::now() + SAVE_DELAY);
        }
    }
    // A shell may have moved without printing.
    let terminals: Vec<TerminalId> = server.terminals.keys().copied().collect();
    for id in terminals {
        server.locate(id);
    }
    // A Child that is not yet reopened stays closed.
    for (&id, starting) in &server.starting {
        if matches!(starting, Starting::Reopened(_)) {
            server.registry.close(id);
        }
    }
    server.follow_first_tabs();
    server.save();
    server.registry.disconnect();
    server.clients
}

impl Server {
    /// Whether to go on.
    fn handle(&mut self, input: Input) -> bool {
        match input {
            Input::Attached(id, messages) => {
                let client = AttachedClient {
                    messages,
                    greeted: false,
                    shows: None,
                };
                self.clients.insert(id, client);
            }
            Input::Gone(id) => {
                self.clients.remove(&id);
                self.waiters.remove(&id);
                self.behind.retain(|&(client, _)| client != id);
                for terminal in self.terminals.values_mut() {
                    terminal.typist.take_if(|typist| *typist == id);
                }
                self.starting.retain(|&child, starting| {
                    // What was sent to a closed Child still opens it.
                    let stays = !matches!(starting, Starting::New { client, .. } if *client == id);
                    if !stays {
                        self.registry.discard(child);
                    }
                    stays
                });
                if let Some((session, question)) = self.askers.remove(&id) {
                    self.cancel_question(session, question);
                }
                // A command that was ended takes its Session with it.
                let mut commands = self.commands.iter();
                if let Some((&terminal, _)) = commands.find(|(_, client)| **client == id) {
                    self.commands.remove(&terminal);
                    if let Some(session) = self.covering(terminal) {
                        self.close(session);
                    }
                }
            }
            Input::Printed(terminal) => self.flush_later(terminal),
            Input::Flush(terminal) => {
                if let Some(open) = self.terminals.get_mut(&terminal) {
                    open.flush_pending = false;
                }
                self.locate(terminal);
                self.flush(terminal);
            }
            Input::Exited(terminal) => self.close_terminal(terminal),
            Input::DayPassed => self.remove_long_closed(),
            Input::TimedOut(client) => {
                if let Some(waiter) = self.waiters.remove(&client) {
                    self.waited(client, &waiter, Reason::Timeout);
                }
            }
            Input::Listed(client, session, listed) => self.listed(client, session, listed),
            Input::Continued(client, command, listed) => self.continued(client, command, listed),
            Input::Agent(session, Event::ClearRequested { client }) => {
                self.set_agent_defaults(client, session, false);
            }
            Input::Agent(
                session,
                Event::Applied {
                    client,
                    mut failures,
                },
            ) => {
                // Saved first, so that whoever sees the apply as over finds the defaults there.
                failures.extend(self.set_agent_defaults(client, session, true));
                self.record(session, Event::Applied { client, failures });
            }
            Input::Agent(session, Event::ChoicesChecked(checked)) => {
                // A reopened Child goes on without a choice that is gone, and is ready after.
                if let Some(Starting::New { client, task }) = self.starting.get(&session) {
                    let (client, task) = (*client, task.clone());
                    self.starting.remove(&session);
                    match checked {
                        Ok(()) => self.begin_child(client, session, &task),
                        Err(why) => self.refuse_child(client, session, why),
                    }
                }
            }
            Input::Agent(session, Event::Failed(why)) if self.starting.contains_key(&session) => {
                let starting = self.starting.remove(&session).expect("just found");
                self.refuse_starting(session, starting, why);
                // A wait for a Child that was to reopen has no new turn to wait for.
                self.settle();
            }
            Input::Agent(session, Event::Ready)
                if matches!(self.starting.get(&session), Some(Starting::Reopened(_))) =>
            {
                // Ahead of the snapshot that the windows get, which holds what came of it.
                self.record(session, Event::Ready);
                if let Some(Starting::Reopened(letters)) = self.starting.remove(&session) {
                    self.finish_reopening(session, letters);
                }
            }
            Input::Agent(session, Event::RecalledImage(picture)) => {
                self.recall_image(session, picture);
            }
            Input::Agent(session, event) => self.record(session, event),
            Input::Request(_, Request::Stop) => return false,
            Input::Request(client, request) => self.request(client, request),
        }
        // Whatever it was may have taken the last reason of a Child to stay open.
        self.close_finished_children();
        // Whatever it was may have changed a first tab, or where one is.
        self.follow_first_tabs();
        true
    }

    fn request(&mut self, client: ClientId, request: Request) {
        match request {
            // The version is for the window to judge.
            Request::Hello { .. } => {
                let config = self.config();
                let mut problems = self.problems.clone();
                // A window on another machine cannot read the file itself.
                problems.extend(config.shown_problems());
                let mut spaces = self.registry.snapshot(&config.agents);
                for space in &mut spaces {
                    let sessions = &mut space.sessions;
                    sessions.retain(|session| !self.starting.contains_key(&session.id));
                }
                let snapshot = Snapshot {
                    spaces,
                    agents: config
                        .agents
                        .into_iter()
                        .map(|a| ListedAgent {
                            name: a.name,
                            icon: a.icon,
                        })
                        .collect(),
                    problems,
                };
                if let Some(window) = self.clients.get_mut(&client) {
                    window.greeted = true;
                    let version = VERSION.to_owned();
                    let mut ending = self.registry.ending();
                    // What is yet to start is no Session to the user.
                    ending.sessions -= self.starting.len();
                    let _ = window.messages.try_send(Message::Hello { version, ending });
                    let _ = window.messages.try_send(Message::Snapshot(snapshot));
                }
            }
            Request::AddSpace { directory } => {
                let Some(directory) = self.directory_named(client, &directory) else {
                    return;
                };
                let space = self.registry.find_or_add_space(directory);
                self.space_added(space, Some(client));
            }
            Request::NewSpace => self.new_space(client),
            Request::OpenSession { space, agent, from } => {
                let Some(agent) = self.agent(client, &agent) else {
                    return;
                };
                let Some(directory) = self.start_directory(space, from) else {
                    return;
                };
                let (id, events) = self.registry.open_in(space, &agent, directory, None);
                self.forward(id, events);
                self.opened(client, id);
            }
            Request::OpenTerminal { space, from } => self.open_terminal(client, space, from),
            Request::Run {
                terminal,
                program,
                directory,
                start,
            } => self.run_command(client, &terminal, program, directory, start),
            Request::Input {
                terminal,
                text,
                size,
            } => {
                if let Some(open) = self.terminals.get_mut(&terminal) {
                    open.typist = Some(client);
                    let scrolled = open.shell.scroll_to_bottom();
                    // Before the input, so that what reads it is at the size of who typed it.
                    self.resize(terminal, size);
                    if let Some(open) = self.terminals.get(&terminal) {
                        open.shell.write(text);
                    }
                    if scrolled {
                        self.flush(terminal);
                    }
                }
            }
            Request::Scroll { terminal, lines } => {
                if let Some(open) = self.terminals.get(&terminal) {
                    open.shell.scroll(lines);
                    self.flush(terminal);
                }
            }
            Request::Copy { terminal, from, to } => {
                if let Some(open) = self.terminals.get(&terminal) {
                    let text = open.shell.text(from, to);
                    self.tell(client, Message::Copied { terminal, text });
                }
            }
            Request::Resize { terminal, size } => {
                let open = self.terminals.get(&terminal);
                if open.is_some_and(|open| open.typist.is_none_or(|typist| typist == client)) {
                    self.resize(terminal, size);
                }
            }
            Request::Start {
                parent,
                task,
                agent,
                title,
                directory,
                choices,
            } => self.start_child(client, &parent, task, agent, title, directory, choices),
            Request::Send { from, to, text } => self.send(client, from, &to, text),
            Request::Wait {
                from,
                sessions,
                all,
                timeout,
            } => self.wait(client, &from, &sessions, all, Duration::from_secs(timeout)),
            Request::Inspect { session } => self.resume(client, session),
            Request::Apply { session, settings } => {
                let Some(s) = self.registry.session(session) else {
                    return;
                };
                if let Some(connection) = &s.connection {
                    connection.apply(client, settings);
                } else {
                    let why = tr(
                        "This setting is no longer available.",
                        "이 설정은 더 이상 사용할 수 없습니다.",
                    );
                    self.record(session, Event::SettingFailed(why.into()));
                }
            }
            Request::ClearAgentDefaults { session } => self.clear_agent_defaults(client, session),
            Request::Prompt { session, prompt } => {
                self.unpicked.remove(&session);
                self.take_prompt(client, session, prompt);
            }
            Request::Unqueue {
                session,
                prompt,
                edit,
            } => {
                let unsent = self.change_queue(session, |server| {
                    let removed = server.registry.queue_mut(session)?.remove(prompt)?.prompt;
                    // Read and deleted before the windows are told of the queue.
                    let unsent = edit.then(|| server.composed(session, &removed));
                    server.remove_images(session, &removed.images);
                    // It may be the one that the others, or a letter, waited behind.
                    server.send_if_idle(session);
                    unsent
                });
                // With no prompt left to send, no event follows to end a wait for the Session.
                self.settle();
                if let Some(prompt) = unsent {
                    self.tell(client, Message::Unsent { session, prompt });
                }
            }
            Request::Image { session, file } => {
                let picture = self.picture(session, &file);
                let image = Message::Image {
                    session,
                    file,
                    picture,
                };
                self.tell(client, image);
            }
            Request::SendQueued { session } => {
                self.unpicked.remove(&session);
                self.send_held(client, session);
            }
            Request::Cancel { session } => {
                if let Some(open) = self.registry.session(session)
                    && let Some(connection) = &open.connection
                    && open.conversation.turn_open()
                {
                    connection.cancel();
                    // What waits is held from now, so that a later prompt can send it on.
                    self.stopping.insert(session);
                    self.hold_queue(session);
                    // Its Agent may not end the turn before its `ahi-cli wait` or `ahi-cli ask`
                    // returns.
                    self.end_waits(session);
                    for question in self.end_asks(session) {
                        self.cancel_question(session, question);
                    }
                }
            }
            Request::Close { session } => self.close(session),
            Request::CloseTerminal { terminal } => self.close_terminal(terminal),
            Request::CloseSpace { space } => self.close_space(space),
            Request::AskClose(closing) => self.ask_close(client, closing),
            Request::Rename { tab, name } => {
                let name = name.trim();
                let name = (!name.is_empty()).then(|| name.to_owned());
                if self.registry.rename(tab, name.clone()) {
                    self.broadcast(|_| Message::Renamed {
                        tab,
                        name: name.clone(),
                    });
                }
            }
            Request::Conversations { session } => self.list(client, session),
            Request::Resume {
                session,
                conversation,
            } => self.open_conversation(client, session, &conversation),
            Request::Clear { session } => self.clear(client, session),
            Request::Seen { session } => {
                let shown = self.registry.session(session);
                // A turn that is open now is yet to be seen.
                if shown.is_some_and(|s| s.status() == Status::Done) {
                    self.record(session, Event::Seen);
                }
            }
            Request::Theme { dark } => self.dark.store(dark, Ordering::Relaxed),
            Request::Showing { session } => {
                if let Some(window) = self.clients.get_mut(&client) {
                    window.shows = session;
                }
            }
            Request::Answer {
                session,
                request,
                choice,
            } => {
                if let Some(session) = self.registry.session(session)
                    && let Some(connection) = &session.connection
                {
                    connection.answer(request, choice);
                }
            }
            Request::Submit {
                session,
                question,
                answers,
            } => self.submit(session, question, answers),
            Request::Ask { from, question } => self.ask(client, &from, question),
            Request::Stop => unreachable!("handled as it arrives"),
        }
    }

    /// Behind the applies that its Agent has yet to go through, if it runs one.
    fn clear_agent_defaults(&mut self, client: ClientId, session: SessionId) {
        let open = self.registry.session(session);
        match open.and_then(|open| open.connection.as_ref()) {
            Some(connection) => connection.clear_defaults(client),
            None => {
                self.set_agent_defaults(client, session, false);
            }
        }
    }

    /// Saves the confirmed settings of `session` as Agent Model Defaults, or clears those, and
    /// tells `client`. Returns what kept it from saving or clearing.
    fn set_agent_defaults(
        &mut self,
        client: ClientId,
        session: SessionId,
        save: bool,
    ) -> Option<String> {
        let open = self.registry.session(session)?;
        let agent = open.agent.clone();
        let confirmed = &open.conversation.settings;
        let mut failure = None;
        let message = if save && confirmed.is_empty() {
            tr(
                "No confirmed model settings to save.",
                "저장할 확인된 모델 설정이 없습니다.",
            )
            .to_owned()
        } else {
            let settings = save.then(|| connection::values(confirmed));
            let written = self.registry.set_agent_defaults(&agent, settings);
            let failed = written.is_err();
            let message = match written {
                Ok(()) if save => tr(
                    format!("Agent Model Defaults saved for {agent}."),
                    format!("{agent}의 Agent Model Defaults를 저장했습니다."),
                ),
                Ok(()) => tr(
                    format!("Agent Model Defaults cleared for {agent}."),
                    format!("{agent}의 Agent Model Defaults를 해제했습니다."),
                ),
                Err(error) if save => tr(
                    format!("Could not save Agent Model Defaults for {agent}. {error}"),
                    format!("{agent}의 Agent Model Defaults를 저장하지 못했습니다. {error}"),
                ),
                Err(error) => tr(
                    format!("Could not clear Agent Model Defaults for {agent}. {error}"),
                    format!("{agent}의 Agent Model Defaults를 해제하지 못했습니다. {error}"),
                ),
            };
            failure = failed.then(|| message.clone());
            message
        };
        self.tell(
            client,
            Message::Event {
                session,
                event: Event::DefaultsFeedback(message),
            },
        );
        failure
    }

    /// Asks the Agent of the Session what it has, which comes back as [`Input::Listed`].
    fn list(&mut self, client: ClientId, session: SessionId) {
        let Some(open) = self.registry.session(session) else {
            return;
        };
        let (name, directory) = (open.agent.clone(), open.directory.clone());
        let Some(agent) = self.agent(client, &name) else {
            return;
        };
        let listed = connection::list(&agent, &directory);
        let inputs = self.inputs.clone();
        smol::spawn(async move {
            if let Ok(listed) = listed.recv().await {
                let _ = inputs.try_send(Input::Listed(client, session, listed));
            }
        })
        .detach();
    }

    fn listed(&self, client: ClientId, session: SessionId, listed: Result<Vec<Listed>, String>) {
        let Some(open) = self.registry.session(session) else {
            return;
        };
        let (listed, problem) = match listed {
            Ok(listed) => (listed, None),
            Err(why) => (Vec::new(), Some(why)),
        };
        let mut conversations = self
            .registry
            .conversations(&open.agent, &open.directory, listed);
        // It is what the user would leave.
        conversations.retain(|past| {
            let of = self.registry.conversation(&open.agent, &past.id);
            // Nor can one that is being reopened be picked.
            of.is_none_or(|of| of.id != session && !self.starting.contains_key(&of.id))
        });
        let message = Message::Conversations {
            session,
            conversations,
            problem,
        };
        self.tell(client, message);
    }

    /// Has `conversation` of the Agent of `current` open in place of that.
    fn open_conversation(&mut self, client: ClientId, current: SessionId, conversation: &str) {
        let Some(session) = self.registry.session(current).filter(|s| s.open) else {
            return;
        };
        let (name, directory) = (session.agent.clone(), session.directory.clone());
        let place = session.place;
        let known = self.registry.conversation(&name, conversation);
        // One listed before its reopening began: the Child shows once its Agent is ready.
        if known.is_some_and(|s| self.starting.contains_key(&s.id)) {
            return;
        }
        if let Some(open) = known.filter(|s| s.open) {
            let session = open.id;
            return self.tell(client, Message::Resumed { session });
        }
        let known = known.map(|session| session.id);
        // Before anything is closed for it.
        if self.agent(client, &name).is_none() {
            return;
        }
        if let Some(Err(why)) = known.map(|id| self.registry.recall(id)) {
            return self.tell(client, Message::Problem(why));
        }
        let space = self.registry.space_of(current).expect("found above").id;
        self.replace(client, current, |server, model| {
            let registry = &mut server.registry;
            let id = registry.reopen(&name, conversation, space, directory.clone(), place);
            let id = id.expect("recalled above");
            if model.is_some() {
                registry.direct(id, directory, model);
            }
            if registry.session(id).is_some_and(Session::unread) {
                server.resume(client, id);
            }
            id
        });
    }

    /// Has a new Session of the Agent of `current` open in place of that.
    fn clear(&mut self, client: ClientId, current: SessionId) {
        let Some(session) = self.registry.session(current).filter(|s| s.open) else {
            return;
        };
        // Its Parent knows it by its id.
        if session.parent.is_some() {
            let why = child_not_cleared().to_owned();
            return self.tell(client, Message::Problem(why));
        }
        let name = session.agent.clone();
        // Before anything is closed for it.
        if !session.directory.is_dir() {
            let why = not_a_directory(&session.directory);
            return self.tell(client, Message::Problem(why));
        }
        let Some(agent) = self.agent(client, &name) else {
            return;
        };
        if !connection::has_program(&agent) {
            let why = tr("no such program", "프로그램이 없습니다");
            let why = format!("{why}: {}", agent.command);
            return self.tell(client, Message::Problem(why));
        }
        self.replace(client, current, |server, model| {
            let (id, events) = server.registry.open_like(current, &agent, model);
            server.forward(id, events);
            id
        });
    }

    /// Closes `current` and has the Session that `open` gives take its place. `open` is given the
    /// model that `current` was still to take.
    fn replace(
        &mut self,
        client: ClientId,
        current: SessionId,
        open: impl FnOnce(&mut Self, Option<String>) -> SessionId,
    ) {
        let terminal = self.registry.session(current).and_then(|s| s.terminal);
        let unpicked = self.unpicked.remove(&current);
        let (model, prompt) = unpicked.map_or((None, None), |asked| (asked.model, asked.prompt));
        // Closed first, as the one to open may be below it. Told last, so that no window has
        // nothing selected in between.
        let closed = self.registry.close(current);
        let id = open(self, model);
        // The command that waits in its Terminal now waits for this one.
        if let Some(terminal) = terminal {
            self.registry.take_over(id, terminal);
        }
        self.opened(client, id);
        self.closed(closed);
        self.prompt_for_command(client, id, prompt);
    }

    fn ask_close(&mut self, client: ClientId, closing: Closing) {
        let (agent, program) = self.at_stake(&closing);
        if agent || program {
            let message = Message::Busy {
                closing,
                agent,
                program,
            };
            return self.tell(client, message);
        }
        self.request(client, closing.request());
    }

    /// Whether an Agent at work, and whether a program in a shell, would end with `closing`.
    fn at_stake(&self, closing: &Closing) -> (bool, bool) {
        let (sessions, terminals): (Vec<SessionId>, Vec<TerminalId>) = match *closing {
            Closing::Session(session) => (vec![session], Vec::new()),
            Closing::Terminal(terminal) => (
                self.covering(terminal).into_iter().collect(),
                vec![terminal],
            ),
            Closing::Space(space) => {
                let space = self.registry.space(space);
                space.map_or_else(Default::default, |space| {
                    let sessions = space.sessions.iter().map(|s| s.id);
                    let terminals = space.terminals.iter().map(|t| t.id);
                    (sessions.collect(), terminals.collect())
                })
            }
        };
        let agent = sessions.into_iter().any(|id| {
            let space = self.registry.space_of(id);
            let session = space.zip(self.registry.session(id));
            session.is_some_and(|(space, session)| space.busy(session))
        });
        let program = terminals.into_iter().any(|id| {
            let open = self.terminals.get(&id);
            open.is_some_and(|open| open.shell.running(self.commands.contains_key(&id)))
        });
        (agent, program)
    }

    fn close(&mut self, session: SessionId) {
        let closed = self.registry.close(session);
        self.closed(closed);
    }

    fn close_space(&mut self, space: SpaceId) {
        self.registry.abandon_space(space);
        let Some(space) = self.registry.space(space) else {
            return;
        };
        // Closing one closes those below it, and closing again does nothing.
        let sessions: Vec<SessionId> = space.sessions.iter().map(|s| s.id).collect();
        let terminals: Vec<TerminalId> = space.terminals.iter().map(|t| t.id).collect();
        for id in terminals {
            self.close_terminal(id);
        }
        for id in sessions {
            self.close(id);
        }
    }

    /// Closes every Child that has no reason left to stay open. Closing one may take the last
    /// reason of its Parent.
    fn close_finished_children(&mut self) {
        while let Some(id) = self.finished_child() {
            self.close(id);
        }
    }

    /// An open Child that a turn of ended, with no reason to stay.
    fn finished_child(&self) -> Option<SessionId> {
        let finished = self.registry.sessions().find(|session| {
            let id = session.id;
            session.parent.is_some()
                && session.open
                && session.ended_since_start
                && !session.prompted
                // Nor is there work of its Agent in the background.
                && !session.status().at_work()
                && !self.starting.contains_key(&id)
                && self.inboxes.get(&id).is_none_or(VecDeque::is_empty)
                && session.queue.prompts.is_empty()
                && !self
                    .registry
                    .sessions()
                    .any(|below| below.open && below.parent == Some(id))
                && !self.clients.values().any(|client| client.shows == Some(id))
        });
        finished.map(|session| session.id)
    }

    /// Ends what goes with the Sessions that the Registry closed, and tells the windows.
    fn closed(&mut self, sessions: Vec<SessionId>) {
        for id in sessions {
            // One that had yet to start is not to start now.
            if let Some(starting) = self.starting.remove(&id) {
                let key = self
                    .registry
                    .key(id)
                    .expect("closed, not removed")
                    .to_owned();
                let why = tr(
                    format!("The Session {key} was closed before it started."),
                    format!("{key} Session은 시작하기 전에 닫혔습니다."),
                );
                self.refuse_starting(id, starting, why);
                continue;
            }
            self.inboxes.remove(&id);
            self.end_waits(id);
            self.end_asks(id);
            self.awaiting_history.remove(&id);
            self.unpicked.remove(&id);
            self.stopping.remove(&id);
            self.broadcast(|_| Message::SessionClosed { session: id });
            let terminal = self.registry.session(id).and_then(|s| s.terminal);
            if let Some(terminal) = terminal
                && self.covering(terminal).is_none()
                && let Some(client) = self.commands.remove(&terminal)
            {
                self.tell(client, Message::Ended);
            }
        }
        // Those that await one of them are told where it stands.
        self.settle();
    }

    /// The open Session that takes the tab of the Terminal.
    fn covering(&self, terminal: TerminalId) -> Option<SessionId> {
        let space = self.registry.space_holding(Tab::Terminal(terminal))?;
        space.cover(terminal).map(|session| session.id)
    }

    fn run_command(
        &mut self,
        client: ClientId,
        terminal: &str,
        program: Program,
        directory: PathBuf,
        start: Start,
    ) {
        let mut terminals = self.terminals.keys();
        let found = terminals.find(|&&id| terminal_name(id) == terminal);
        // One of an earlier Server, or a Terminal that another command already has.
        let Some(&terminal) = found.filter(|id| !self.commands.contains_key(id)) else {
            return self.tell(client, Message::Declined);
        };
        let agents = self.config().agents;
        let agent = agents.into_iter().find(|a| a.name == program.agent());
        let Some(agent) = agent.filter(|_| directory.is_dir()) else {
            return self.tell(client, Message::Declined);
        };
        self.commands.insert(terminal, client);
        // While the shell is still where the command was typed. PowerShell has said nothing since
        // its last prompt, which the line of the command may have moved it from.
        #[cfg(windows)]
        self.terminals[&terminal].shell.set_directory(&directory);
        self.locate(terminal);
        let Start {
            past,
            model,
            prompt,
        } = start;
        let command = Asked {
            terminal,
            agent,
            directory,
            model,
            prompt,
        };
        match past {
            Past::New => self.open_new(client, command, false),
            Past::Pick => self.open_new(client, command, true),
            Past::Resume(conversation) => self.open_past(client, command, &conversation),
            Past::Continue => {
                let listed = connection::list(&command.agent, &command.directory);
                let inputs = self.inputs.clone();
                smol::spawn(async move {
                    if let Ok(listed) = listed.recv().await {
                        let _ = inputs.try_send(Input::Continued(client, command, listed));
                    }
                })
                .detach();
            }
        }
    }

    fn continued(&mut self, client: ClientId, command: Asked, listed: Result<Vec<Listed>, String>) {
        // It may have been ended while the Agent listed.
        if self.commands.get(&command.terminal) != Some(&client) {
            return;
        }
        // Those that ahi stored are there even when the Agent cannot say.
        let listed = listed.unwrap_or_default();
        let conversations =
            self.registry
                .conversations(&command.agent.name, &command.directory, listed);
        // The last one, which is refused while it is open.
        match conversations.into_iter().next() {
            Some(past) => self.open_past(client, command, &past.id),
            None => self.refuse_command(
                client,
                command.terminal,
                tr(
                    "There is no conversation to continue in this directory.",
                    "이 디렉터리에 이어서 할 대화가 없습니다.",
                )
                .to_owned(),
            ),
        }
    }

    fn refuse_command(&mut self, client: ClientId, terminal: TerminalId, why: String) {
        self.commands.remove(&terminal);
        self.tell(client, Message::Refused(why));
    }

    /// The Space of the Terminal, which is there.
    fn space_of_terminal(&self, terminal: TerminalId) -> SpaceId {
        let space = self.registry.space_holding(Tab::Terminal(terminal));
        space.expect("it has a shell").id
    }

    fn open_new(&mut self, client: ClientId, command: Asked, picks: bool) {
        let space = self.space_of_terminal(command.terminal);
        let model = command.model.clone();
        let (id, events) = self
            .registry
            .open_in(space, &command.agent, command.directory, model);
        self.registry.take_over(id, command.terminal);
        if picks {
            self.registry.pick(id);
        }
        self.forward(id, events);
        self.opened(client, id);
        if picks {
            let (model, prompt) = (command.model, command.prompt);
            self.unpicked.insert(id, Unpicked { model, prompt });
        } else {
            self.prompt_for_command(client, id, command.prompt);
        }
    }

    /// As [`Server::open_new`], for `conversation` of the Agent.
    fn open_past(&mut self, client: ClientId, command: Asked, conversation: &str) {
        let name = &command.agent.name;
        let known = self.registry.conversation(name, conversation);
        if known.is_some_and(|session| session.open) {
            let why = tr(
                "That conversation is already open.",
                "그 대화는 이미 열려 있습니다.",
            );
            return self.refuse_command(client, command.terminal, why.to_owned());
        }
        let space = self.space_of_terminal(command.terminal);
        let directory = command.directory.clone();
        // The place is that of the Terminal, which it is given next.
        let id = self
            .registry
            .reopen(name, conversation, space, directory.clone(), 0);
        let id = match id {
            Ok(id) => id,
            Err(why) => return self.refuse_command(client, command.terminal, why),
        };
        self.registry.take_over(id, command.terminal);
        self.registry.direct(id, directory, command.model);
        if self.registry.session(id).is_some_and(Session::unread) {
            self.resume(client, id);
        }
        self.opened(client, id);
        self.prompt_for_command(client, id, command.prompt);
    }

    fn prompt_for_command(&mut self, client: ClientId, id: SessionId, prompt: Option<String>) {
        let Some(prompt) = prompt else { return };
        if !self.prompt(client, id, &prompt) {
            // Its history is still being read.
            self.awaiting_history.insert(id, prompt);
        }
    }

    /// Tells the windows of a Space, which `asker` asked to add.
    fn space_added(&self, id: SpaceId, asker: Option<ClientId>) {
        let space = self.registry.space(id).expect("just added");
        self.broadcast(|window| Message::SpaceAdded {
            space: id,
            directory: space.directory.clone(),
            home: space.home,
            yours: asker == Some(window),
        });
    }

    /// Tells the windows of the Spaces that are now elsewhere.
    fn follow_first_tabs(&mut self) {
        for id in self.registry.follow_first_tabs() {
            let space = self.registry.space(id).expect("it moved");
            self.broadcast(|_| Message::SpaceMoved {
                space: id,
                directory: space.directory.clone(),
                home: space.home,
            });
        }
    }

    fn new_space(&mut self, client: ClientId) {
        let Some(home) = dirs::home_dir() else {
            let why = tr("no home directory", "홈 디렉터리가 없습니다");
            return self.tell(client, Message::Problem(why.to_owned()));
        };
        let space = self.registry.new_space(home.clone());
        match self.start_terminal(space, &home) {
            // Not `yours`, which has the window give the Space a tab: it gets one next.
            Ok(terminal) => {
                self.space_added(space, None);
                self.terminal_opened(client, space, terminal);
            }
            Err(why) => {
                self.registry.discard_space(space);
                self.tell(client, Message::Problem(why));
            }
        }
    }

    /// Where a new tab of the Space is to start: where the tab `from` now is, else the one that
    /// choosing the Space shows, else the Space itself. `None` when there is no such Space.
    fn start_directory(&mut self, id: SpaceId, from: Option<Tab>) -> Option<PathBuf> {
        let space = self.registry.space(id)?;
        // A closed Session is still held, and is no longer a tab to follow.
        let from = from.filter(|&tab| match tab {
            Tab::Session(id) => space.sessions.iter().any(|s| s.id == id && s.open),
            Tab::Terminal(_) => space.holds(tab),
        });
        let tab = from.or_else(|| space.shown_tab());
        if let Some(Tab::Terminal(id)) = tab {
            // It may have moved without printing anything.
            self.locate(id);
        }
        let space = self.registry.space(id)?;
        let directory = tab.and_then(|tab| space.directory_of(tab));
        let directory = directory.unwrap_or(&space.directory).to_owned();
        Some(or_home(directory))
    }

    fn open_terminal(&mut self, client: ClientId, space: SpaceId, from: Option<Tab>) {
        let Some(directory) = self.start_directory(space, from) else {
            return;
        };
        match self.start_terminal(space, &directory) {
            Ok(terminal) => self.terminal_opened(client, space, terminal),
            Err(why) => self.tell(client, Message::Problem(why)),
        }
    }

    /// A new Terminal in the Space, with its shell running, or why there is none.
    fn start_terminal(&mut self, space: SpaceId, directory: &Path) -> Result<TerminalId, String> {
        let id = self.registry.open_terminal(space);
        let started = self.start_shell(id, directory);
        if started.is_err() {
            self.registry.close_terminal(id);
        }
        started.map(|()| id)
    }

    /// Tells the windows of the new Terminal, which `client` asked for.
    fn terminal_opened(&self, client: ClientId, space: SpaceId, id: TerminalId) {
        let terminal = self.registry.terminal(id).expect("just opened");
        self.broadcast(|window| Message::TerminalOpened {
            space,
            terminal: terminal.clone(),
            yours: window == client,
        });
    }

    /// Starts a new shell for each restored Terminal, in the directory that the last one was in.
    fn restore_terminals(&mut self) {
        let terminals = self.registry.spaces().iter().flat_map(|s| &s.terminals);
        let restored: Vec<(TerminalId, PathBuf)> =
            terminals.map(|t| (t.id, t.directory.clone())).collect();
        for (id, last) in restored {
            let directory = or_home(last);
            if let Err(why) = self.start_shell(id, &directory) {
                self.registry.close_terminal(id);
                self.problems.push(why);
            }
        }
    }

    /// Starts the shell of the Terminal of `id`, or says why it cannot.
    fn start_shell(&mut self, id: TerminalId, directory: &Path) -> Result<(), String> {
        let (printed, exited) = (self.inputs.clone(), self.inputs.clone());
        let shell = Shell::spawn(
            directory,
            &self.directory,
            &terminal_name(id),
            self.dark.clone(),
            move || {
                let _ = printed.try_send(Input::Printed(id));
            },
            move || {
                let _ = exited.try_send(Input::Exited(id));
            },
        );
        let shell = shell.map_err(|error| {
            tr(
                format!("Could not start a shell: {error}"),
                format!("셸을 시작할 수 없습니다: {error}"),
            )
        })?;
        self.registry.show(id, shell.screen().0);
        let typist = None;
        let open = OpenTerminal {
            shell,
            typist,
            flush_pending: false,
        };
        self.terminals.insert(id, open);
        Ok(())
    }

    /// Notes where the shell of the Terminal now is, for a restart to start there.
    fn locate(&mut self, id: TerminalId) {
        let open = self.terminals.get(&id);
        if let Some(directory) = open.and_then(|open| open.shell.directory()) {
            self.registry.locate(id, directory);
        }
    }

    fn resize(&mut self, id: TerminalId, size: Size) {
        let open = self.terminals.get_mut(&id);
        // The shell may print nothing about it.
        if open.is_some_and(|open| open.shell.resize(size)) {
            self.flush(id);
        }
    }

    /// Tells the windows what changed of what the Terminal shows. One that has yet to take what
    /// it was told is told the whole screen later, so that a flood of output piles up nowhere.
    fn flush(&mut self, id: TerminalId) {
        let Some(open) = self.terminals.get(&id) else {
            return;
        };
        let (screen, drawing) = open.shell.screen();
        if drawing {
            return self.flush_later(id);
        }
        let update = self.registry.show(id, screen);
        let shown = &self.registry.terminal(id).expect("it has a shell").screen;
        let mut held_back = false;
        for (&client, window) in self.clients.iter().filter(|(_, c)| c.greeted) {
            let owed = self.behind.contains(&(client, id));
            if !owed && update.is_none() {
                continue;
            }
            if window.messages.len() > BACKLOG {
                self.behind.insert((client, id));
                held_back = true;
                continue;
            }
            let update = match &update {
                Some(update) if !owed => update.clone(),
                _ => shown.whole(),
            };
            self.behind.remove(&(client, id));
            let _ = window.messages.try_send(Message::TerminalScreen {
                terminal: id,
                update,
            });
        }
        if held_back {
            self.flush_later(id);
        }
    }

    /// Has the Terminal of `id` flushed in a frame, unless that is to happen already. Each flush
    /// that asks for another would otherwise add to those that what the shell prints asks for.
    fn flush_later(&mut self, id: TerminalId) {
        let Some(open) = self.terminals.get_mut(&id) else {
            return;
        };
        if std::mem::replace(&mut open.flush_pending, true) {
            return;
        }
        let inputs = self.inputs.clone();
        smol::spawn(async move {
            smol::Timer::after(FRAME).await;
            let _ = inputs.try_send(Input::Flush(id));
        })
        .detach();
    }

    fn close_terminal(&mut self, id: TerminalId) {
        if self.terminals.remove(&id).is_none() {
            return;
        }
        self.behind.retain(|&(_, terminal)| terminal != id);
        // Its command is gone with the shell, and the Session with that.
        self.commands.remove(&id);
        if let Some(session) = self.covering(id) {
            self.close(session);
        }
        self.registry.close_terminal(id);
        self.broadcast(|_| Message::TerminalClosed { terminal: id });
    }

    /// Tells the windows of the new Session of `id`, which `client` asked for.
    fn opened(&self, client: ClientId, id: SessionId) {
        let agents = self.config().agents;
        let space = self.registry.space_of(id).expect("just opened");
        let session = self.registry.session(id).expect("just opened");
        let session = session.snapshot(session.read_only(&agents));
        self.broadcast(|window| Message::SessionOpened {
            space: space.id,
            session: session.clone(),
            yours: window == client,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn start_child(
        &mut self,
        client: ClientId,
        parent: &str,
        task: String,
        agent: Option<String>,
        title: Option<String>,
        directory: Option<PathBuf>,
        choices: Choices,
    ) {
        let Some(parent) = self.registry.keyed(parent).filter(|parent| parent.open) else {
            return self.tell(client, Message::Refused(no_session(parent)));
        };
        let name = agent.unwrap_or_else(|| parent.agent.clone());
        let directory = directory.unwrap_or_else(|| parent.directory.clone());
        let parent = parent.id;
        if !directory.is_dir() {
            return self.tell(client, Message::Refused(not_a_directory(&directory)));
        }
        let Some(agent) = self.agent(client, &name) else {
            return;
        };
        let at_once = choices == Choices::default();
        let opened = self
            .registry
            .open_child(parent, &agent, directory, title, choices);
        let (id, events) = opened.expect("the Parent is there");
        self.forward(id, events);
        if at_once {
            self.begin_child(client, id, &task);
        } else {
            self.starting.insert(id, Starting::New { client, task });
        }
    }

    /// Shows the Child of `id` to the windows, prompts it with its task and tells `client`, which
    /// asked for it, what it is.
    fn begin_child(&mut self, client: ClientId, id: SessionId, task: &str) {
        self.opened(client, id);
        self.prompt(client, id, task);
        let session = self.registry.key(id).expect("just opened").to_owned();
        self.tell(client, Message::Started { session });
    }

    /// Removes a Child that did not start, and tells `client` why.
    fn refuse_child(&mut self, client: ClientId, id: SessionId, why: String) {
        self.registry.discard(id);
        self.tell(client, Message::Refused(why));
    }

    /// Gives up on the Child of `id`: a new one is removed, a reopened one stays closed.
    fn refuse_starting(&mut self, id: SessionId, starting: Starting, why: String) {
        match starting {
            Starting::New { client, .. } => self.refuse_child(client, id, why),
            Starting::Reopened(letters) => {
                self.registry.close(id);
                for (client, _) in letters {
                    self.tell(client, Message::Refused(why.clone()));
                }
            }
        }
    }

    /// Starts the Agent of the closed Child of `id` again, to go on with it for `letter`, which
    /// `client` sent. `to` is what that named it.
    fn reopen_child(&mut self, client: ClientId, id: SessionId, to: &str, letter: Letter) {
        let Some(session) = self.registry.session(id) else {
            return;
        };
        let parent = session.parent.and_then(|id| self.registry.session(id));
        // A Parent that is only being reopened is still closed.
        if !parent.is_some_and(|parent| parent.open && !self.starting.contains_key(&parent.id)) {
            let why = tr(
                format!("The Session {to} is closed."),
                format!("{to} Session은 닫혔습니다."),
            );
            return self.tell(client, Message::Refused(why));
        }
        if !session.directory.is_dir() {
            let why = not_a_directory(&session.directory);
            return self.tell(client, Message::Refused(why));
        }
        let name = session.agent.clone();
        let agents = self.config().agents;
        let Some(agent) = agents.into_iter().find(|agent| agent.name == name) else {
            return self.tell(client, Message::Refused(no_agent(&name)));
        };
        if let Err(why) = self.registry.reopen_child(id) {
            return self.tell(client, Message::Refused(why));
        }
        let Some(events) = self.registry.resume(id, &agent) else {
            self.registry.close(id);
            let why = tr(
                format!("The Session {to} is closed, and its Agent cannot continue it."),
                format!("{to} Session은 닫혔고, Agent가 이어서 할 수 없습니다."),
            );
            return self.tell(client, Message::Refused(why));
        };
        self.forward(id, events);
        self.starting
            .insert(id, Starting::Reopened(vec![(client, letter)]));
    }

    /// Shows the reopened Child of `id` to the windows and delivers what was sent to it: the
    /// first of `letters` starts its turn and the others wait for the next ones.
    fn finish_reopening(&mut self, id: SessionId, letters: Vec<(ClientId, Letter)>) {
        let (clients, letters): (Vec<ClientId>, Vec<Letter>) = letters.into_iter().unzip();
        self.opened(clients[0], id);
        self.inboxes.entry(id).or_default().extend(letters);
        self.deliver(id);
        for (before, client) in clients.into_iter().enumerate() {
            let queued = before > 0;
            self.tell(client, Message::Sent { queued });
        }
    }

    fn send(&mut self, client: ClientId, from: String, to: &str, text: String) {
        if self.registry.keyed(&from).is_none() {
            return self.tell(client, Message::Refused(no_session(&from)));
        }
        let Some(receiver) = self.registry.keyed(to) else {
            return self.tell(client, Message::Refused(no_session(to)));
        };
        let (id, open) = (receiver.id, receiver.open);
        let queued = receiver.conversation.turn_open() || receiver.queue.waits();
        let letter = Letter { from, text };
        if !open {
            return self.reopen_child(client, id, to, letter);
        }
        if let Some(Starting::Reopened(letters)) = self.starting.get_mut(&id) {
            return letters.push((client, letter));
        }
        if queued {
            self.inboxes.entry(id).or_default().push_back(letter);
            self.settle();
        } else if !self.prompt(client, id, &self.wrapped(&letter)) {
            let why = tr(
                format!("The Session {to} takes no prompt."),
                format!("{to} Session은 프롬프트를 받을 수 없습니다."),
            );
            return self.tell(client, Message::Refused(why));
        }
        self.tell(client, Message::Sent { queued });
    }

    fn wait(
        &mut self,
        client: ClientId,
        from: &str,
        sessions: &[String],
        all: bool,
        timeout: Duration,
    ) {
        let Some(waiting) = self.registry.keyed(from) else {
            return self.tell(client, Message::Refused(no_session(from)));
        };
        // Else it would stay to take what is sent to a later turn.
        if !waiting.conversation.turn_open() {
            return self.tell(client, Message::Refused(wait_ended()));
        }
        let from = waiting.id;
        let awaited: Result<Vec<SessionId>, &String> = if sessions.is_empty() {
            let space = self.registry.space_of(from).expect("found above");
            let children = space.sessions.iter().filter(|s| {
                let new = matches!(self.starting.get(&s.id), Some(Starting::New { .. }));
                (s.open || s.untold) && s.parent == Some(from) && !new
            });
            Ok(children.map(|child| child.id).collect())
        } else {
            sessions
                .iter()
                .map(|key| self.registry.keyed(key).map(|s| s.id).ok_or(key))
                .collect()
        };
        let awaited = match awaited {
            Ok(awaited) if !awaited.is_empty() => awaited,
            Ok(_) => {
                let why = tr(
                    "There is no Child Session to wait for.",
                    "기다릴 Child Session이 없습니다.",
                );
                return self.tell(client, Message::Refused(why.to_owned()));
            }
            Err(key) => return self.tell(client, Message::Refused(no_session(key))),
        };
        let inputs = self.inputs.clone();
        let _timeout = smol::spawn(async move {
            smol::Timer::after(timeout).await;
            let _ = inputs.try_send(Input::TimedOut(client));
        });
        let waiter = Waiter {
            from,
            awaited,
            all,
            _timeout,
        };
        self.waiters.insert(client, waiter);
        self.settle();
    }

    /// Answers every wait that is over.
    fn settle(&mut self) {
        let clients: Vec<ClientId> = self.waiters.keys().copied().collect();
        for client in clients {
            let waiter = &self.waiters[&client];
            let inbox = self.inboxes.get_mut(&waiter.from);
            let reason = match inbox.and_then(VecDeque::pop_front) {
                Some(message) => Reason::Message { message },
                None => {
                    let statuses = waiter
                        .awaited
                        .iter()
                        .filter_map(|&id| Some(self.awaited_status(self.registry.session(id)?)));
                    let statuses: Vec<Status> = statuses.collect();
                    let working = |status: &Status| *status == Status::Working;
                    let over = if waiter.all {
                        !statuses.iter().any(working)
                    } else {
                        !statuses.iter().all(working)
                    };
                    if !over {
                        continue;
                    }
                    if statuses.contains(&Status::NeedsYou) {
                        Reason::NeedsYou
                    } else {
                        Reason::Done
                    }
                }
            };
            let waiter = self.waiters.remove(&client).expect("still there");
            self.waited(client, &waiter, reason);
        }
    }

    /// Whether the closed Child of `id` is being opened again.
    fn reopening(&self, id: SessionId) -> bool {
        matches!(self.starting.get(&id), Some(Starting::Reopened(_)))
    }

    /// Whether a new turn of `session` is to start by itself, and none is open: it is being opened
    /// again, or its Queued Prompts wait for its Agent.
    fn turn_to_come(&self, session: &Session) -> bool {
        self.reopening(session.id) || session.queue.waits() && !session.conversation.turn_open()
    }

    /// The Status that `ahi-cli wait` goes by. A Session with a turn to come is working until it.
    fn awaited_status(&self, session: &Session) -> Status {
        if self.turn_to_come(session) {
            Status::Working
        } else {
            session.status()
        }
    }

    fn waited(&mut self, client: ClientId, waiter: &Waiter, reason: Reason) {
        let mut problems = Vec::new();
        let sessions = waiter.awaited.iter().filter_map(|&id| {
            let session = self.registry.session(id)?;
            // What an earlier turn came to is not what is waited for.
            let earlier = self.turn_to_come(session);
            let reply = self.registry.latest_reply(session, &mut problems);
            let reply = reply.filter(|_| !earlier);
            let end = session.conversation.turn_end.as_ref().filter(|_| !earlier);
            let (outcome, error) = match end {
                Some(TurnEnd::Completed) => (Some(TurnOutcome::Completed), None),
                Some(TurnEnd::Cancelled) => (Some(TurnOutcome::Cancelled), None),
                Some(TurnEnd::Failed(why)) => (Some(TurnOutcome::Failed), Some(why.clone())),
                None => (None, None),
            };
            Some(Awaited {
                id: self.registry.key(id)?.to_owned(),
                outcome,
                error,
                status: self.awaited_status(session),
                reply,
            })
        });
        let sessions = sessions.collect();
        self.report(problems);
        self.tell(client, Message::Waited(Waited { reason, sessions }));
        for &id in &waiter.awaited {
            // Only its Parent, and only of a turn that is over.
            if self.registry.session(id).is_some_and(|session| {
                session.parent == Some(waiter.from) && !self.awaited_status(session).at_work()
            }) {
                self.registry.told(id);
            }
        }
    }

    /// Ends what the Agent of `session` waits for, as its turn is over.
    fn end_waits(&mut self, session: SessionId) {
        let clients = self.waiters.iter();
        let ended: Vec<ClientId> = clients
            .filter(|(_, waiter)| waiter.from == session)
            .map(|(&client, _)| client)
            .collect();
        for client in ended {
            self.waiters.remove(&client);
            self.tell(client, Message::Refused(wait_ended()));
        }
    }

    fn ask(&mut self, client: ClientId, from: &str, question: Question) {
        let Some(asking) = self.registry.keyed(from) else {
            return self.tell(client, Message::Refused(no_session(from)));
        };
        // Else no turn would end the Question.
        if !asking.conversation.turn_open() {
            return self.tell(client, Message::Refused(question_cancelled()));
        }
        // Checked here too: `ahi-cli` may be of an earlier ahi than this Server.
        if let Err(why) = question.drawable() {
            return self.tell(client, Message::Refused(why));
        }
        let session = asking.id;
        self.asked += 1;
        let id = self.asked;
        self.askers.insert(client, (session, id));
        self.record(session, Event::QuestionAsked { id, question });
    }

    fn submit(&mut self, session: SessionId, id: u64, answers: Vec<Answer>) {
        let mut askers = self.askers.iter();
        // Another window may have answered first.
        let Some((&client, _)) = askers.find(|(_, asked)| **asked == (session, id)) else {
            return;
        };
        self.askers.remove(&client);
        self.tell(client, Message::Answered(answers.clone()));
        let outcome = QuestionOutcome::Answered(answers);
        self.record(session, Event::QuestionClosed { id, outcome });
    }

    /// Refuses every `ahi-cli ask` of `session`, and returns the ids of their Questions.
    fn end_asks(&mut self, session: SessionId) -> Vec<u64> {
        let ended: Vec<(ClientId, u64)> = self
            .askers
            .iter()
            .filter(|(_, (asking, _))| *asking == session)
            .map(|(&client, &(_, id))| (client, id))
            .collect();
        for &(client, _) in &ended {
            self.askers.remove(&client);
            self.tell(client, Message::Refused(question_cancelled()));
        }
        ended.into_iter().map(|(_, id)| id).collect()
    }

    fn cancel_question(&mut self, session: SessionId, id: u64) {
        let outcome = QuestionOutcome::Cancelled;
        self.record(session, Event::QuestionClosed { id, outcome });
    }

    /// The prompt that delivers `letter`.
    fn wrapped(&self, letter: &Letter) -> String {
        let sender = self.registry.keyed(&letter.from);
        let title = sender.and_then(|session| session.title()).unwrap_or("");
        letter.wrapped(title)
    }

    /// Starts a turn of `id` with the oldest letter for it, and its Agent again should that have
    /// died. A letter is taken once, so that an Agent that keeps dying ends with them.
    fn deliver(&mut self, id: SessionId) {
        // The prompts of the user go first.
        if self.registry.session(id).is_some_and(|s| s.queue.waits()) {
            return;
        }
        let Some(letter) = self.inboxes.get_mut(&id).and_then(VecDeque::pop_front) else {
            return;
        };
        let text = self.wrapped(&letter);
        let session = self.registry.session(id).filter(|s| s.resumable());
        if let Some(name) = session.map(|s| s.agent.clone()) {
            let mut agents = self.config().agents.into_iter();
            if let Some(agent) = agents.find(|agent| agent.name == name) {
                self.start_again(id, &agent);
            }
        }
        let session = self.registry.session(id);
        if session.is_some_and(|s| s.conversation.turn_open()) {
            // Its history is being read, and it is prompted after that.
            self.awaiting_history.insert(id, text);
        } else if !self.start_turn(id, text.into()) {
            // No Agent is left to take any of them.
            self.inboxes.remove(&id);
        }
    }

    fn resume(&mut self, client: ClientId, id: SessionId) {
        let Some(session) = self.registry.session(id) else {
            return;
        };
        if session.resumable() {
            let name = session.agent.clone();
            let Some(agent) = self.agent(client, &name) else {
                return;
            };
            self.start_again(id, &agent);
        }
    }

    /// Starts an Agent to go on with the Session of `id`, which is resumable.
    fn start_again(&mut self, id: SessionId, agent: &Agent) {
        let unread = self.registry.session(id).is_some_and(Session::unread);
        if let Some(events) = self.registry.resume(id, agent) {
            // Ahead of what the Agent replays, and of any prompt.
            if unread {
                self.record(id, Event::Loading);
            }
            self.forward(id, events);
        }
    }

    /// A prompt of the user for `id`: it joins the queue, which a turn starts with at once when
    /// none is open. One that no Agent can take goes back to `client`.
    fn take_prompt(&mut self, client: ClientId, id: SessionId, composed: Composed) {
        let kept = self
            .revive(client, id)
            .then(|| self.keep_images(id, &composed));
        let kept = kept.and_then(|kept| {
            kept.map_err(|why| self.tell(client, Message::Problem(why)))
                .ok()
        });
        let Some(prompt) = kept else {
            let unsent = Message::Unsent {
                session: id,
                prompt: composed,
            };
            return self.tell(client, unsent);
        };
        self.change_queue(id, |server| {
            server.last_queued += 1;
            let queued = QueuedPrompt {
                id: server.last_queued,
                prompt,
            };
            if let Some(queue) = server.registry.queue_mut(id) {
                queue.push(queued);
            }
            server.send_if_idle(id);
        });
    }

    /// Lifts the hold of the queue of `id`, if it has one and an Agent can take it.
    fn send_held(&mut self, client: ClientId, id: SessionId) {
        let held = self.registry.session(id).is_some_and(|s| s.queue.held);
        if !held || !self.revive(client, id) {
            return;
        }
        self.change_queue(id, |server| {
            if let Some(queue) = server.registry.queue_mut(id) {
                queue.held = false;
            }
            server.send_if_idle(id);
        });
    }

    /// Has an Agent for the prompts of `id`, starting it again if need be. Whether there is one.
    fn revive(&mut self, client: ClientId, id: SessionId) -> bool {
        // Its history may be read first, which is a turn of its own.
        if self
            .registry
            .session(id)
            .is_some_and(|s| !s.conversation.turn_open())
        {
            self.resume(client, id);
        }
        let session = self.registry.session(id);
        session.is_some_and(|s| s.connection.is_some())
    }

    fn store(&self) -> Store {
        Store::new(self.directory.clone())
    }

    /// `composed` as the Server keeps it, with its images written beside the transcript of `id`,
    /// or why they are not taken.
    fn keep_images(&self, id: SessionId, composed: &Composed) -> Result<Prompt, String> {
        let mut prompt = Prompt::from(composed.text.clone());
        if composed.images.is_empty() {
            return Ok(prompt);
        }
        let session = self.registry.session(id).expect("it takes the prompt");
        if session.conversation.takes_images == Some(false) {
            return Err(Refusal::AgentTakesNone.reason().to_owned());
        }
        // All of them are checked before any is written.
        let images = composed.images.iter().enumerate();
        let kinds = images
            .map(|(before, picture)| prompt::accept(&picture.data, before))
            .collect::<Result<Vec<ImageKind>, Refusal>>()
            .map_err(|refusal| refusal.reason().to_owned())?;
        let key = self.registry.key(id).expect("found above");
        let store = self.store();
        for (kind, picture) in kinds.into_iter().zip(&composed.images) {
            match store.save_image(key, kind, &picture.data) {
                Ok(image) => prompt.images.push(image),
                Err(error) => {
                    self.remove_images(id, &prompt.images);
                    return Err(error.to_string());
                }
            }
        }
        Ok(prompt)
    }

    fn picture(&self, id: SessionId, file: &str) -> Option<Picture> {
        let data = self.store().read_image(self.registry.key(id)?, file).ok()?;
        let mime = ImageKind::of(&data)?;
        Some(Picture { mime, data })
    }

    /// `prompt` with the bytes of its images, as an Agent or a window gets it.
    fn composed(&self, id: SessionId, prompt: &Prompt) -> Composed {
        let images = prompt.images.iter();
        let images: Vec<Picture> = images
            .filter_map(|image| self.picture(id, &image.file))
            .collect();
        if images.len() < prompt.images.len() {
            let why = tr(
                "An image of a prompt could not be read, and was left out.",
                "프롬프트의 이미지를 읽지 못해 빼고 보냅니다.",
            );
            self.broadcast(|_| Message::Problem(why.to_owned()));
        }
        Composed {
            text: prompt.text.clone(),
            images,
        }
    }

    fn remove_images(&self, id: SessionId, images: &[Image]) {
        if let Some(key) = self.registry.key(id) {
            self.store().remove_images(key, images);
        }
    }

    /// Keeps an image of a replayed history, as a part of what the user sent.
    fn recall_image(&mut self, id: SessionId, picture: Picture) {
        let Some(key) = self.registry.key(id) else {
            return;
        };
        match self.store().save_image(key, picture.mime, &picture.data) {
            Ok(image) => {
                let part = Prompt {
                    images: vec![image],
                    ..Prompt::default()
                };
                self.record(id, Event::Recalled(part));
            }
            Err(error) => self.broadcast(|_| Message::Problem(error.to_string())),
        }
    }

    /// Goes on with `id`, if it has no turn open: with its queue, else with a letter.
    fn send_if_idle(&mut self, id: SessionId) {
        let session = self.registry.session(id);
        if session.is_some_and(|s| !s.conversation.turn_open()) && !self.send_queued(id) {
            self.deliver(id);
        }
    }

    /// Starts a turn of `id`, which has none open, with what of its queue is next. Whether it did.
    fn send_queued(&mut self, id: SessionId) -> bool {
        self.hold_refused_images(id);
        let Some(prompt) = self.registry.take_queued_turn(id) else {
            return false;
        };
        // Only now: a Queued Prompt that is deleted is none that the Session was given.
        self.registry.prompted(id);
        self.start_turn(id, prompt)
    }

    /// Holds the queue of `id` when its next turn has images and its Agent takes none, for the
    /// user to take them back.
    fn hold_refused_images(&mut self, id: SessionId) {
        let refused = self.registry.session(id).is_some_and(|s| {
            s.conversation.takes_images == Some(false)
                && !s.queue.held
                && s.queue.next_has_images(s.conversation.commands())
        });
        if refused {
            if let Some(queue) = self.registry.queue_mut(id) {
                queue.hold();
            }
            let why = Refusal::AgentTakesNone.reason();
            self.broadcast(|_| Message::Problem(why.to_owned()));
        }
    }

    /// Does `change`, and tells the windows of the queue of `id` if it is another one after.
    fn change_queue<T>(&mut self, id: SessionId, change: impl FnOnce(&mut Self) -> T) -> T {
        let queue = |server: &Self| server.registry.session(id).map(|s| s.queue.clone());
        let before = queue(self);
        let changed = change(self);
        if let Some(queue) = queue(self).filter(|queue| Some(queue) != before.as_ref()) {
            self.broadcast(|_| Message::Queue {
                session: id,
                queue: queue.clone(),
            });
        }
        changed
    }

    fn hold_queue(&mut self, id: SessionId) {
        self.change_queue(id, |server| server.registry.queue_mut(id).map(Queue::hold));
    }

    /// One turn at a time.
    fn prompt(&mut self, client: ClientId, id: SessionId, text: &str) -> bool {
        let Some(session) = self.registry.session(id) else {
            return false;
        };
        if session.conversation.turn_open() {
            return false;
        }
        self.resume(client, id);
        // It may have its history to read first.
        let session = self.registry.session(id);
        if session.is_some_and(|s| s.conversation.turn_open()) {
            return false;
        }
        self.start_turn(id, text.into())
    }

    /// Prompts the Agent of `id`, which has no turn open. Whether it has one to prompt.
    fn start_turn(&mut self, id: SessionId, prompt: Prompt) -> bool {
        let composed = self.composed(id, &prompt);
        let session = self.registry.session(id);
        let Some(connection) = session.and_then(|session| session.connection.as_ref()) else {
            return false;
        };
        connection.prompt(composed);
        self.record(id, Event::Prompted(prompt));
        true
    }

    /// Starts what follows the turn of `id` that `ended`: the first of these that there is.
    fn follow_turn(&mut self, id: SessionId, ended: &Event) {
        // The prompt of a command, which waited for the history to be read.
        if let Some(prompt) = self.awaiting_history.remove(&id) {
            self.start_turn(id, prompt.into());
        } else if !self.change_queue(id, |server| server.send_queued(id))
            && !(matches!(ended, Event::TurnEnded) && self.correct(id))
        {
            self.deliver(id);
        }
    }

    /// Has the Agent of `id`, whose turn just ended, correct the Blocks that cannot be drawn, once
    /// for each prompt of the user. Whether there was one to correct.
    fn correct(&mut self, id: SessionId) -> bool {
        let Some(session) = self.registry.session(id) else {
            return false;
        };
        if let Some(connection) = &session.connection
            && let Some(text) = session.conversation.correction_due()
        {
            connection.prompt(text.clone().into());
            self.record(id, Event::Corrected(text));
            return true;
        }
        false
    }

    /// The directory that the user means by `typed`, which may start with `~` or be relative to the
    /// home directory, as for `ssh`. Tells the client when it is none.
    fn directory_named(&self, client: ClientId, typed: &Path) -> Option<PathBuf> {
        let below = typed.strip_prefix("~").unwrap_or(typed);
        // Joining an absolute path gives that path. The components drop a trailing slash.
        let directory: PathBuf = dirs::home_dir()?.join(below).components().collect();
        if directory.is_dir() {
            return Some(directory);
        }
        self.tell(client, Message::Refused(not_a_directory(&directory)));
        None
    }

    fn tell(&self, client: ClientId, message: Message) {
        if let Some(window) = self.clients.get(&client) {
            let _ = window.messages.try_send(message);
        }
    }

    /// The Agent that `config.toml` now lists as `name`. Tells the client when there is none.
    fn agent(&mut self, client: ClientId, name: &str) -> Option<Agent> {
        let agent = self.config().agents.into_iter().find(|a| a.name == name);
        if agent.is_none() {
            self.tell(client, Message::Problem(no_agent(name)));
        }
        agent
    }

    /// Read each time, so that what the user changes holds without a restart of the Server. The
    /// window tells of what is wrong in it.
    fn config(&self) -> Config {
        let config = Config::load(&self.directory.join("config.toml"));
        config.language.unwrap_or_else(Language::system).select();
        config
    }

    fn forward(&self, id: SessionId, events: Receiver<Event>) {
        let inputs = self.inputs.clone();
        smol::spawn(async move {
            while let Ok(event) = events.recv().await {
                let _ = inputs.try_send(Input::Agent(id, event));
            }
        })
        .detach();
    }

    fn record(&mut self, session: SessionId, event: Event) {
        let open = |registry: &Registry| {
            let session = registry.session(session);
            session.is_some_and(|session| session.conversation.turn_open())
        };
        // Its snapshot, once it begins, holds what came of this. An Agent that was removed may
        // still have events on their way.
        if self.starting.contains_key(&session) || self.registry.session(session).is_none() {
            self.registry.apply(session, event);
            return;
        }
        let was_open = open(&self.registry);
        let needs_you = self.registry.apply(session, event.clone());
        self.broadcast(|_| Message::Event {
            session,
            event: event.clone(),
        });
        if needs_you {
            self.notify_unwatched(|registry| registry.needs_you_notice(session));
        }
        // However the turn ended.
        if was_open && !open(&self.registry) {
            // First, so that no dead wait takes what was sent.
            self.end_waits(session);
            // The conversation has closed their Questions with the turn.
            self.end_asks(session);
            // The Agent that was stopped, or failed, is not to go on by itself. The user's cancel
            // held the queue already, and a prompt since then has sent it on.
            let by_user = self.stopping.remove(&session);
            if matches!(event, Event::Failed(_))
                || matches!(event, Event::TurnCancelled) && !by_user
            {
                self.hold_queue(session);
            }
            self.follow_turn(session, &event);
            if matches!(event, Event::TurnEnded | Event::Failed(_)) {
                self.turn_over(session, matches!(event, Event::Failed(_)));
            }
        } else if matches!(event, Event::Failed(_)) {
            // An Agent that could not start took none of the prompts that waited for it.
            self.hold_queue(session);
            self.change_queue(session, |server| server.send_if_idle(session));
        }
        // Prompts with images waited for the Agent to say whether it takes them.
        if matches!(event, Event::TakesImages(_)) {
            self.change_queue(session, |server| server.send_if_idle(session));
        }
        // After the delivery, as a Session with a letter goes on working.
        self.settle();
    }

    /// Tells that a turn of `id` completed or failed, unless it is a Child or another turn
    /// follows by itself.
    fn turn_over(&self, id: SessionId, failed: bool) {
        let over = self.registry.session(id).is_some_and(|session| {
            session.parent.is_none()
                && !session.conversation.turn_open()
                && !self.turn_to_come(session)
        });
        if over {
            self.broadcast(|_| Message::TurnOver {
                session: id,
                failed,
            });
            self.notify_unwatched(|registry| registry.turn_over_notice(id, failed));
        }
    }

    /// Notifies of `notice` with no window attached. One that is notifies of it itself.
    fn notify_unwatched(&self, notice: impl FnOnce(&Registry) -> Option<(String, String)>) {
        if self.clients.values().any(|client| client.greeted) {
            return;
        }
        // In the language that `config.toml` now says.
        self.config();
        if let Some((title, body)) = notice(&self.registry) {
            notify(&title, &body);
        }
    }

    fn broadcast(&self, message: impl Fn(ClientId) -> Message) {
        for (&id, client) in &self.clients {
            if client.greeted {
                // Unbounded, so that a slow window holds nothing up. Fails once it is gone.
                let _ = client.messages.try_send(message(id));
            }
        }
    }

    fn save(&mut self) {
        let problems = self.registry.save();
        self.report(problems);
    }

    fn remove_long_closed(&mut self) {
        let problems = self.registry.remove_long_closed(SystemTime::now());
        self.report(problems);
    }

    fn report(&mut self, problems: Vec<String>) {
        for problem in problems {
            if !self.problems.contains(&problem) {
                self.problems.push(problem.clone());
                self.broadcast(|_| Message::Problem(problem.clone()));
            }
        }
    }
}

/// How a shell of this Server is told which Terminal it is in. That of an earlier Server, which a
/// program may have kept, names none of this one.
fn terminal_name(id: TerminalId) -> String {
    format!("{}-{id}", std::process::id())
}

fn no_session(key: &str) -> String {
    tr(
        format!("There is no Session {key}."),
        format!("{key} Session이 없습니다."),
    )
}

fn no_agent(name: &str) -> String {
    tr(
        format!("config.toml has no Agent named {name}."),
        format!("config.toml에 {name} Agent가 없습니다."),
    )
}

fn wait_ended() -> String {
    tr(
        "The turn is over, and the wait with it.",
        "turn이 끝나 wait도 끝났습니다.",
    )
    .to_owned()
}

fn question_cancelled() -> String {
    tr(
        "The question was cancelled, as its turn is over or was cancelled.",
        "turn이 끝났거나 취소되어 질문이 취소됐습니다.",
    )
    .to_owned()
}

/// `directory`, or the home directory should it be gone.
fn or_home(directory: PathBuf) -> PathBuf {
    let home = (!directory.is_dir()).then(dirs::home_dir).flatten();
    home.unwrap_or(directory)
}

fn not_a_directory(directory: &Path) -> String {
    let shown = directory.display();
    tr(
        format!("{shown} is not a directory."),
        format!("{shown}은(는) 디렉터리가 아닙니다."),
    )
}

/// Has the system's notifier show `title` and `body`. They are its arguments, never part of the
/// script.
fn notify(title: &str, body: &str) {
    let mut command = if cfg!(target_os = "macos") {
        let mut osascript = Command::new("osascript");
        for line in [
            "on run argv",
            "display notification (item 2 of argv) with title (item 1 of argv)",
            "end run",
        ] {
            osascript.args(["-e", line]);
        }
        osascript
    } else {
        Command::new("notify-send")
    };
    command.args(["--", title, body]);
    // Waited for elsewhere: the loop takes every client and Agent.
    thread::spawn(move || match command.status() {
        Ok(status) if status.success() => {}
        Ok(status) => eprintln!("the notifier failed: {status}"),
        Err(error) => eprintln!("could not notify: {error}"),
    });
}
