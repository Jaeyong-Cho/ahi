//! The Server: the one owner of the Registry, its Store and the Connections to the Agents. A window
//! is a client of it, over its socket, or over channels where it runs inside the window's process.
//! Independent of GPUI.
//!
//! Everything that happens goes through one channel that one loop takes from, so that the snapshot
//! a window gets and the changes after it neither lose nor repeat anything.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use smol::channel::{self, Receiver, Sender};

use crate::config::{Agent, Config};
use crate::connection::{self, Event};
use crate::conversation::{QuestionOutcome, Status};
use crate::language::{Language, tr};
use crate::protocol::{
    Awaited, Choices, Letter, ListedAgent, Message, Reason, Request, Snapshot, VERSION, Waited,
};
use crate::question::{Answer, Question};
use crate::registry::{Registry, SessionId};
use crate::store::Store;

/// How long a change waits for more of them before it is saved: a Reply grows many times a second.
const SAVE_DELAY: Duration = Duration::from_millis(500);

/// Tells the clients apart.
type ClientId = u64;

enum Input {
    Attached(ClientId, Sender<Message>),
    Request(ClientId, Request),
    Gone(ClientId),
    Agent(SessionId, Event),
    /// The time of the [`Waiter`] of this client is over.
    TimedOut(ClientId),
}

/// A client of the Server: a window, or one that only commands it.
struct AttachedClient {
    messages: Sender<Message>,
    /// Whether it said hello, and so has a snapshot to apply changes to and tells the user of
    /// them. A client that only commands the Server says none, and is no window.
    greeted: bool,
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

/// Runs a Server of the ahi directory `directory` on a thread of its own, until a client says
/// [`Request::Stop`].
pub fn start(directory: PathBuf) -> (Handle, JoinHandle<()>) {
    let (inputs, received) = channel::unbounded();
    let handle = Handle(inputs.clone());
    let thread = thread::spawn(move || {
        smol::block_on(serve(directory, inputs, received));
    });
    (handle, thread)
}

/// Runs the Server of `directory` in this process, listening on its socket until it is stopped.
/// Returns at once when another one already runs.
#[cfg(unix)]
pub fn run(directory: PathBuf) -> std::io::Result<()> {
    use std::fs::{self, File, TryLockError};
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::UnixListener;

    fs::create_dir_all(&directory)?;
    // Held until the process ends. Only its holder touches the socket.
    let lock = File::options()
        .create(true)
        .append(true)
        .open(directory.join("server.lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(()),
        Err(TryLockError::Error(error)) => return Err(error),
    }
    let socket = directory.join(crate::client::SOCKET);
    // Left by a Server that was killed.
    match fs::remove_file(&socket) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let listener = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;

    let (inputs, received) = channel::unbounded();
    let handle = Handle(inputs.clone());
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (requests, messages) = handle.attach();
            if let Err(error) = crate::protocol::bridge(stream, messages, requests) {
                eprintln!("could not serve a client: {error}");
            }
        }
    });
    // The clients are told that it is over only once the socket is gone.
    let _clients = smol::block_on(serve(directory, inputs, received));
    fs::remove_file(socket)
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

/// A [`Request::Start`] with choices that its Agent has yet to take. Until it does, its Child is
/// no Session to anyone: no window has it, `ahi wait` does not await it and it is not prompted.
struct Starting {
    client: ClientId,
    task: String,
}

struct Server {
    directory: PathBuf,
    registry: Registry,
    /// What went wrong that belongs to no Session, for every window that attaches.
    problems: Vec<String>,
    /// By the Session they are for, the oldest first. Only one with a turn open has any, and they
    /// end with the Server.
    inboxes: HashMap<SessionId, VecDeque<Letter>>,
    /// By the Child.
    starting: HashMap<SessionId, Starting>,
    /// By the client that waits. They end with the turn of the Session they are of.
    waiters: HashMap<ClientId, Waiter>,
    /// By the client that asks, the Session and the Question it waits with. They end with the
    /// turn of the Session.
    askers: HashMap<ClientId, (SessionId, u64)>,
    /// The id of the latest Question.
    asked: u64,
    clients: HashMap<ClientId, AttachedClient>,
    /// To itself, for what the Agents say.
    inputs: Sender<Input>,
}

/// Takes `received` until a client says stop, then saves and ends the Agents. Returns the clients,
/// which see that it is over once they are dropped.
async fn serve(
    directory: PathBuf,
    inputs: Sender<Input>,
    received: Receiver<Input>,
) -> HashMap<ClientId, AttachedClient> {
    let (registry, problems) = Registry::load(Store::new(directory.clone()));
    let mut server = Server {
        directory,
        registry,
        problems,
        inboxes: HashMap::new(),
        starting: HashMap::new(),
        waiters: HashMap::new(),
        askers: HashMap::new(),
        asked: 0,
        clients: HashMap::new(),
        inputs,
    };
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
                };
                self.clients.insert(id, client);
            }
            Input::Gone(id) => {
                self.clients.remove(&id);
                self.waiters.remove(&id);
                self.starting.retain(|&child, starting| {
                    let stays = starting.client != id;
                    if !stays {
                        self.registry.remove(child);
                    }
                    stays
                });
                if let Some((session, question)) = self.askers.remove(&id) {
                    self.cancel_question(session, question);
                }
            }
            Input::TimedOut(client) => {
                if let Some(waiter) = self.waiters.remove(&client) {
                    self.waited(client, &waiter, Reason::Timeout);
                }
            }
            // Recorded as the prompt was taken, ahead of anything else in the queue.
            Input::Agent(_, Event::Prompted(_)) => {}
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
                if let Some(starting) = self.starting.remove(&session) {
                    match checked {
                        Ok(()) => self.begin_child(starting.client, session, &starting.task),
                        Err(why) => self.refuse_child(starting.client, session, why),
                    }
                }
            }
            Input::Agent(session, Event::Failed(why)) if self.starting.contains_key(&session) => {
                let starting = self.starting.remove(&session).expect("just found");
                self.refuse_child(starting.client, session, why);
            }
            Input::Agent(session, event) => self.record(session, event),
            Input::Request(_, Request::Stop) => return false,
            Input::Request(client, request) => self.request(client, request),
        }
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
                    let working = self.registry.working();
                    let _ = window
                        .messages
                        .try_send(Message::Hello { version, working });
                    let _ = window.messages.try_send(Message::Snapshot(snapshot));
                }
            }
            Request::AddSpace { directory } => {
                let Some(directory) = self.directory_named(client, &directory) else {
                    return;
                };
                self.registry.add_space(directory.clone());
                self.broadcast(|id| Message::SpaceAdded {
                    directory: directory.clone(),
                    yours: id == client,
                });
            }
            Request::OpenSession { directory, agent } => {
                let Some(agent) = self.agent(client, &agent) else {
                    return;
                };
                let space = self.registry.add_space(directory.clone());
                let (id, events) = self.registry.open_session(space, &agent);
                self.forward(id, events);
                self.opened(client, id);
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
            Request::Prompt { session, text } => {
                if !self.prompt(client, session, &text) {
                    self.tell(client, Message::Unsent { session, text });
                }
            }
            Request::Cancel { session } => {
                if let Some(open) = self.registry.session(session)
                    && let Some(connection) = &open.connection
                    && open.conversation.status() != Status::Done
                {
                    connection.cancel();
                    // Its Agent may not end the turn before its `ahi wait` or `ahi ask` returns.
                    self.end_waits(session);
                    for question in self.end_asks(session) {
                        self.cancel_question(session, question);
                    }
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

    /// Tells the windows of the new Session of `id`, which `client` asked for.
    fn opened(&self, client: ClientId, id: SessionId) {
        let space = self.registry.space_of(id).expect("just opened");
        let session = self.registry.session(id).expect("just opened");
        let session = session.snapshot(None);
        self.broadcast(|window| Message::SessionOpened {
            directory: space.directory.clone(),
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
        let Some(parent) = self.registry.keyed(parent) else {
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
            self.starting.insert(id, Starting { client, task });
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
        self.registry.remove(id);
        self.tell(client, Message::Refused(why));
    }

    fn send(&mut self, client: ClientId, from: String, to: &str, text: String) {
        if self.registry.keyed(&from).is_none() {
            return self.tell(client, Message::Refused(no_session(&from)));
        }
        let Some(receiver) = self.registry.keyed(to) else {
            return self.tell(client, Message::Refused(no_session(to)));
        };
        let (id, queued) = (receiver.id, receiver.conversation.status() != Status::Done);
        let letter = Letter { from, text };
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
        if waiting.conversation.status() == Status::Done {
            return self.tell(client, Message::Refused(wait_ended()));
        }
        let from = waiting.id;
        let awaited: Result<Vec<SessionId>, &String> = if sessions.is_empty() {
            let space = self.registry.space_of(from).expect("found above");
            let children = space
                .sessions
                .iter()
                .filter(|s| s.parent == Some(from) && !self.starting.contains_key(&s.id));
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
                    let statuses = waiter.awaited.iter().filter_map(|&id| {
                        let session = self.registry.session(id)?;
                        Some(session.conversation.status())
                    });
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

    fn waited(&self, client: ClientId, waiter: &Waiter, reason: Reason) {
        let sessions = waiter.awaited.iter().filter_map(|&id| {
            let session = self.registry.session(id)?;
            let reply = session.conversation.latest_reply().map(str::to_owned);
            Some(Awaited {
                id: self.registry.key(id)?.to_owned(),
                status: session.conversation.status(),
                reply,
            })
        });
        let sessions = sessions.collect();
        self.tell(client, Message::Waited(Waited { reason, sessions }));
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
        if asking.conversation.status() == Status::Done {
            return self.tell(client, Message::Refused(question_cancelled()));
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

    /// Refuses every `ahi ask` of `session`, and returns the ids of their Questions.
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

    /// Starts a turn of `id` with the oldest letter for it.
    fn deliver(&mut self, id: SessionId) {
        let Some(letter) = self.inboxes.get(&id).and_then(VecDeque::front) else {
            return;
        };
        let text = self.wrapped(letter);
        if self.start_turn(id, &text)
            && let Some(inbox) = self.inboxes.get_mut(&id)
        {
            inbox.pop_front();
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
            if let Some(events) = self.registry.resume(id, &agent) {
                self.forward(id, events);
            }
        }
    }

    /// One turn at a time.
    fn prompt(&mut self, client: ClientId, id: SessionId, text: &str) -> bool {
        let Some(session) = self.registry.session(id) else {
            return false;
        };
        if session.conversation.status() != Status::Done {
            return false;
        }
        self.resume(client, id);
        self.start_turn(id, text)
    }

    /// Prompts the Agent of `id`, which has no turn open. Whether it has one to prompt.
    fn start_turn(&mut self, id: SessionId, text: &str) -> bool {
        let session = self.registry.session(id);
        let Some(connection) = session.and_then(|session| session.connection.as_ref()) else {
            return false;
        };
        connection.prompt(text.to_owned());
        self.record(id, Event::Prompted(text.to_owned()));
        true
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
            let why = tr(
                format!("config.toml has no Agent named {name}."),
                format!("config.toml에 {name} Agent가 없습니다."),
            );
            self.tell(client, Message::Problem(why));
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
            session.is_some_and(|session| session.conversation.status() != Status::Done)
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
        // A window that got the event notifies of it itself.
        if needs_you && !self.clients.values().any(|client| client.greeted) {
            // In the language that `config.toml` now says.
            self.config();
            if let Some((title, body)) = self.registry.needs_you_notice(session) {
                notify(&title, &body);
            }
        }
        // However the turn ended.
        if was_open && !open(&self.registry) {
            // First, so that no dead wait takes what was sent.
            self.end_waits(session);
            // The conversation has closed their Questions with the turn.
            self.end_asks(session);
            self.deliver(session);
        }
        // After the delivery, as a Session with a letter goes on working.
        self.settle();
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
        for problem in self.registry.save() {
            if !self.problems.contains(&problem) {
                self.problems.push(problem.clone());
                self.broadcast(|_| Message::Problem(problem.clone()));
            }
        }
    }
}

fn no_session(key: &str) -> String {
    tr(
        format!("There is no Session {key}."),
        format!("{key} Session이 없습니다."),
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
