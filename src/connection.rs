//! The one place that speaks ACP: it runs the process of an Agent, passes it the prompts and turns
//! what it says into [`Event`]s. Independent of GPUI.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    CancelNotification, ContentBlock, EnvVariable, ErrorCode, InitializeRequest,
    LoadSessionRequest, McpServer, McpServerStdio, NewSessionRequest, PromptRequest, SessionId,
    SessionNotification, SessionUpdate, ToolCallContent, ToolCallStatus, ToolKind as AcpToolKind,
};
use agent_client_protocol::{
    AcpAgent, AcpAgentConfig, Agent as Peer, Client, Error, is_incoming_transport_closed,
};
use smol::channel::{self, Receiver, Sender};

use crate::config::Agent;
use crate::conversation::{ToolCall, ToolCallUpdate, ToolContent, ToolKind, ToolStatus};
use crate::guidance::{Guidance, Need};
use crate::mcp;
use crate::store::AcpSession;

/// How long after its stdout closes an Agent has to exit.
const EXIT_WAIT: Duration = Duration::from_secs(1);

const EXITED: &str = "the Agent process exited";

/// What happened in a Session, in the order it happened.
#[derive(Debug)]
pub enum Event {
    /// The Agent has the session, new or loaded.
    Started(AcpSession),
    /// A prompt of the user is on its way.
    Prompted(String),
    ReplyChunk(String),
    ToolCalled(ToolCall),
    ToolCallUpdated(ToolCallUpdate),
    /// The commands the Agent has now, in place of any it had.
    Commands(Vec<Command>),
    TurnEnded,
    /// The turn, or the Agent itself, failed.
    Failed(String),
    /// The user has to do something about that failure.
    Needs(Guidance),
}

/// A command of the Agent, run by a prompt that starts with `/` and its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub name: String,
    pub description: String,
}

/// A running Agent. Dropping it kills the process.
pub struct Connection {
    prompts: Sender<String>,
    cancels: Sender<()>,
    /// The other end of `cancels`, to drop what a new prompt makes stale.
    stale_cancels: Receiver<()>,
    events: Sender<Event>,
    /// Closing the channel stops the thread.
    running: Option<(Sender<()>, JoinHandle<()>)>,
}

impl Connection {
    /// Its Reply, or why there is none, arrives as events.
    pub fn prompt(&self, text: String) {
        // Sent from here, so that it shows while the Agent is still starting.
        let _ = self.events.try_send(Event::Prompted(text.clone()));
        while self.stale_cancels.try_recv().is_ok() {}
        let _ = self.prompts.try_send(text);
    }

    /// Asks the Agent to stop the turn of the last prompt. The turn still ends with an event.
    pub fn cancel(&self) {
        let _ = self.cancels.try_send(());
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if let Some((stop, thread)) = self.running.take() {
            drop(stop);
            let _ = thread.join();
        }
    }
}

/// Starts `agent` with a new ACP session in `directory`, for the Session that `id` names. A
/// failure to start is an event too.
pub fn connect(agent: &Agent, directory: &Path, id: &str) -> (Connection, Receiver<Event>) {
    spawn(agent, directory, id, None)
}

/// Starts `agent` with the session it knows as `session`, for the Session that `id` names. The
/// history it replays is not passed on: whoever resumes has it already.
pub fn resume(
    agent: &Agent,
    directory: &Path,
    id: &str,
    session: &str,
) -> (Connection, Receiver<Event>) {
    spawn(agent, directory, id, Some(session.to_owned()))
}

fn spawn(
    agent: &Agent,
    directory: &Path,
    id: &str,
    resumed: Option<String>,
) -> (Connection, Receiver<Event>) {
    let (prompts, queued) = channel::unbounded();
    let (events, received) = channel::unbounded();
    let (cancels, cancelled) = channel::unbounded();
    let stale_cancels = cancelled.clone();
    let (stop, stopped) = channel::bounded::<()>(1);
    let process = AcpAgent::new(AcpAgentConfig::new(&agent.command).args(agent.args.clone()));
    let directory = directory.to_owned();
    let servers = mcp_servers(id);
    let sender = events.clone();
    let agent = agent.clone();
    let thread = thread::spawn(move || {
        let work = async {
            let mut started = false;
            let outcome = run(
                &agent,
                process,
                (directory, servers, resumed),
                &queued,
                &cancelled,
                &sender,
                &mut started,
            );
            let Err(error) = outcome.await else {
                return;
            };
            // An Agent that never had a session is not set up.
            let need = need(&error).or((!started).then_some(Need::Setup));
            report(&sender, &agent, describe(&error), need);
            // Whatever is sent to a dead Agent fails the same way.
            while queued.recv().await.is_ok() {
                report(&sender, &agent, describe(&error), need);
            }
        };
        smol::block_on(smol::future::or(work, async {
            let _ = stopped.recv().await;
        }));
    });
    let connection = Connection {
        prompts,
        cancels,
        stale_cancels,
        events,
        running: Some((stop, thread)),
    };
    (connection, received)
}

async fn run(
    agent: &Agent,
    process: AcpAgent,
    (directory, servers, resumed): (PathBuf, Vec<McpServer>, Option<String>),
    prompts: &Receiver<String>,
    cancels: &Receiver<()>,
    events: &Sender<Event>,
    started: &mut bool,
) -> Result<(), Error> {
    // Set while a loaded session replays its history.
    let replaying = Arc::new(AtomicBool::new(false));
    Client
        .v1()
        .name("ahi")
        .on_receive_notification(
            {
                let events = events.clone();
                let replaying = replaying.clone();
                async move |notification: SessionNotification, _| {
                    // The commands are not history, and may follow the replay at once.
                    if replaying.load(Ordering::Relaxed)
                        && !matches!(
                            notification.update,
                            SessionUpdate::AvailableCommandsUpdate(_)
                        )
                    {
                        return Ok(());
                    }
                    let event = match notification.update {
                        SessionUpdate::AgentMessageChunk(chunk) => match chunk.content {
                            ContentBlock::Text(text) => Some(Event::ReplyChunk(text.text)),
                            _ => None,
                        },
                        SessionUpdate::AvailableCommandsUpdate(update) => Some(Event::Commands(
                            update
                                .available_commands
                                .into_iter()
                                .map(|command| Command {
                                    name: command.name,
                                    description: command.description,
                                })
                                .collect(),
                        )),
                        SessionUpdate::ToolCall(call) => Some(Event::ToolCalled(ToolCall {
                            id: call.tool_call_id.to_string(),
                            title: call.title,
                            kind: tool_kind(call.kind),
                            status: tool_status(call.status),
                            content: tool_content(call.content),
                        })),
                        SessionUpdate::ToolCallUpdate(update) => {
                            Some(Event::ToolCallUpdated(ToolCallUpdate {
                                id: update.tool_call_id.to_string(),
                                title: update.fields.title,
                                kind: update.fields.kind.map(tool_kind),
                                status: update.fields.status.map(tool_status),
                                content: update.fields.content.map(tool_content),
                            }))
                        }
                        _ => None,
                    };
                    if let Some(event) = event {
                        let _ = events.try_send(event);
                    }
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_with(process, async |connection: ConnectionTo<Peer>| {
            let loads = connection
                .send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await?
                .agent_capabilities
                .load_session;
            let session = match resumed {
                None => {
                    connection
                        .send_request(NewSessionRequest::new(directory).mcp_servers(servers))
                        .block_task()
                        .await?
                        .session_id
                }
                Some(id) => {
                    // It was set up well enough to have had the session.
                    *started = true;
                    replaying.store(true, Ordering::Relaxed);
                    let id = SessionId::new(id);
                    connection
                        .send_request(
                            LoadSessionRequest::new(id.clone(), directory).mcp_servers(servers),
                        )
                        .block_task()
                        .await?;
                    replaying.store(false, Ordering::Relaxed);
                    id
                }
            };
            *started = true;
            let _ = events.try_send(Event::Started(AcpSession {
                id: session.to_string(),
                loads,
            }));
            loop {
                let prompt = async { Ok::<_, Error>(prompts.recv().await.ok()) };
                // An Agent that exits between turns, with status 0, would otherwise go unnoticed.
                let exit = async {
                    connection.incoming_closed().await;
                    // Stdout closes before the exit is seen. A failed exit ends the connection
                    // meanwhile, with its status and what the Agent wrote to stderr.
                    smol::Timer::after(EXIT_WAIT).await;
                    Err(Error::internal_error().data(EXITED))
                };
                let Some(text) = smol::future::or(prompt, exit).await? else {
                    return Ok(());
                };
                let turn = connection
                    .send_request(PromptRequest::new(session.clone(), vec![text.into()]))
                    .block_task();
                // Sent after the prompt, so that a cancel made while the Agent started counts.
                let cancel = async {
                    while cancels.recv().await.is_ok() {
                        connection.send_notification(CancelNotification::new(session.clone()))?;
                    }
                    smol::future::pending().await
                };
                match smol::future::or(turn, cancel).await {
                    Ok(_) => {
                        let _ = events.try_send(Event::TurnEnded);
                    }
                    // Returned, it becomes the exit status of an Agent that failed.
                    Err(error) if is_incoming_transport_closed(&error) => return Err(error),
                    Err(error) => report(events, agent, describe(&error), need(&error)),
                }
            }
        })
        .await
}

/// What an Agent is to run for the Session `id`: the MCP mode of this program. Empty when the
/// system cannot say where this program is, and the Agent then does without it.
fn mcp_servers(id: &str) -> Vec<McpServer> {
    std::env::current_exe()
        .into_iter()
        .map(|program| {
            McpServer::Stdio(
                McpServerStdio::new("ahi", program)
                    .args(vec![mcp::COMMAND.into()])
                    .env(vec![EnvVariable::new(mcp::SESSION, id)]),
            )
        })
        .collect()
}

fn need(error: &Error) -> Option<Need> {
    (error.code == ErrorCode::AuthRequired).then_some(Need::Login)
}

fn report(events: &Sender<Event>, agent: &Agent, why: String, need: Option<Need>) {
    let _ = events.try_send(Event::Failed(why));
    if let Some(need) = need {
        let _ = events.try_send(Event::Needs(Guidance {
            need,
            agent: agent.clone(),
        }));
    }
}

fn tool_kind(kind: AcpToolKind) -> ToolKind {
    match kind {
        AcpToolKind::Read => ToolKind::Read,
        AcpToolKind::Edit => ToolKind::Edit,
        AcpToolKind::Delete => ToolKind::Delete,
        AcpToolKind::Move => ToolKind::Move,
        AcpToolKind::Search => ToolKind::Search,
        AcpToolKind::Execute => ToolKind::Execute,
        AcpToolKind::Think => ToolKind::Think,
        AcpToolKind::Fetch => ToolKind::Fetch,
        _ => ToolKind::Other,
    }
}

fn tool_status(status: ToolCallStatus) -> ToolStatus {
    match status {
        ToolCallStatus::InProgress => ToolStatus::InProgress,
        ToolCallStatus::Completed => ToolStatus::Completed,
        ToolCallStatus::Failed => ToolStatus::Failed,
        _ => ToolStatus::Pending,
    }
}

/// What of the content ahi can show: text, diffs and terminals.
fn tool_content(content: Vec<ToolCallContent>) -> Vec<ToolContent> {
    content
        .into_iter()
        .filter_map(|content| match content {
            ToolCallContent::Content(content) => match content.content {
                ContentBlock::Text(text) => Some(ToolContent::Text(text.text)),
                _ => None,
            },
            ToolCallContent::Diff(diff) => Some(ToolContent::Diff {
                path: diff.path,
                old: diff.old_text,
                new: diff.new_text,
            }),
            ToolCallContent::Terminal(terminal) => {
                Some(ToolContent::Terminal(terminal.terminal_id.to_string()))
            }
            _ => None,
        })
        .collect()
}

/// The error without the JSON around it.
fn describe(error: &Error) -> String {
    if is_incoming_transport_closed(error) {
        return EXITED.to_owned();
    }
    match error.data.as_ref().and_then(|data| data.as_str()) {
        Some(data) => data.to_owned(),
        None => error.message.clone(),
    }
}
