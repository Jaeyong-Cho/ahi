//! An ACP Agent that plays a scenario file, for the tests and for checking the screen. It is not
//! part of the app.
//!
//! The file is a JSON list of [`Step`]s, played for each prompt.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::*;
use agent_client_protocol::{Agent, Client, Error, Result, Stdio};
use serde::Deserialize;

#[derive(Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Step {
    /// A chunk of the Reply.
    Reply(String),
    /// A call of a tool, as ACP writes its `tool_call`.
    Tool(ToolCall),
    /// A change of an earlier call, as ACP writes its `tool_call_update`.
    ToolUpdate(ToolCallUpdate),
    /// Asks for permission, waits for the answer and replies with it: the id of the chosen
    /// option, or "denied by cancel".
    Permission {
        #[serde(rename = "toolCall")]
        tool_call: ToolCallUpdate,
        options: Vec<PermissionOption>,
    },
    /// Waits for a cancel and then carries on, as an Agent that was about to ask something does.
    AwaitCancel,
    /// The commands the Agent has, each a name and a description. Sent once the session starts,
    /// not in a turn.
    Commands(Vec<(String, String)>),
    /// Milliseconds.
    Wait(u64),
    /// The process dies with this status. What it has not flushed by then is lost.
    Exit(i32),
    /// The turn fails with this message, and the Agent lives on.
    Fail(String),
    /// The turn fails because nobody is signed in.
    AuthRequired,
    /// Replies with the directory of the session.
    Cwd,
    /// Replies with the process id.
    Pid,
}

fn main() -> Result<()> {
    let file = std::env::args().nth(1).expect("the scenario file");
    let text = std::fs::read_to_string(&file).expect("a readable scenario file");
    let steps: Vec<Step> = serde_json::from_str(&text).expect("a list of steps");

    let directory = Arc::new(Mutex::new(PathBuf::new()));
    let commands: Vec<AvailableCommand> = steps
        .iter()
        .filter_map(|step| match step {
            Step::Commands(commands) => Some(commands),
            _ => None,
        })
        .flatten()
        .map(|(name, description)| AvailableCommand::new(name.clone(), description.clone()))
        .collect();
    // A cancel of the client ends the turn that is waiting.
    let (cancel, cancelled) = smol::channel::unbounded::<()>();

    smol::block_on(
        Agent
            .v1()
            .name("fake")
            .on_receive_request(
                async |request: InitializeRequest, responder, _| {
                    responder.respond(InitializeResponse::new(request.protocol_version))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                {
                    let directory = directory.clone();
                    async move |request: NewSessionRequest, responder, cx: ConnectionTo<Client>| {
                        *directory.lock().unwrap() = request.cwd;
                        responder.respond(NewSessionResponse::new("session"))?;
                        if commands.is_empty() {
                            return Ok(());
                        }
                        cx.send_notification(SessionNotification::new(
                            "session",
                            SessionUpdate::AvailableCommandsUpdate(AvailableCommandsUpdate::new(
                                commands.clone(),
                            )),
                        ))
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: PromptRequest, responder, cx: ConnectionTo<Client>| {
                    let steps = steps.clone();
                    let connection = cx.clone();
                    // A cancel from before this turn is not for it.
                    while cancelled.try_recv().is_ok() {}
                    let cancelled = cancelled.clone();
                    let directory = directory.lock().unwrap().display().to_string();
                    // A turn that waits must not hold up the messages after it.
                    cx.spawn(async move {
                        let update = |update: SessionUpdate| {
                            connection.send_notification(SessionNotification::new(
                                request.session_id.clone(),
                                update,
                            ))
                        };
                        let reply = |text: String| {
                            update(SessionUpdate::AgentMessageChunk(ContentChunk::new(
                                text.into(),
                            )))
                        };
                        for step in steps {
                            match step {
                                Step::Reply(text) => reply(text)?,
                                Step::Tool(call) => update(SessionUpdate::ToolCall(call))?,
                                Step::ToolUpdate(change) => {
                                    update(SessionUpdate::ToolCallUpdate(change))?
                                }
                                Step::Permission { tool_call, options } => {
                                    let request = RequestPermissionRequest::new(
                                        request.session_id.clone(),
                                        tool_call,
                                        options,
                                    );
                                    let response =
                                        connection.send_request(request).block_task().await?;
                                    match response.outcome {
                                        RequestPermissionOutcome::Selected(chosen) => {
                                            reply(chosen.option_id.to_string())?
                                        }
                                        _ => {
                                            reply("denied by cancel".into())?;
                                            return responder.respond(PromptResponse::new(
                                                StopReason::Cancelled,
                                            ));
                                        }
                                    }
                                }
                                Step::Wait(milliseconds) => {
                                    let wait = async {
                                        smol::Timer::after(Duration::from_millis(milliseconds))
                                            .await;
                                        false
                                    };
                                    let cancel = async { cancelled.recv().await.is_ok() };
                                    if smol::future::or(wait, cancel).await {
                                        reply("cancelled".into())?;
                                        return responder
                                            .respond(PromptResponse::new(StopReason::Cancelled));
                                    }
                                }
                                Step::AwaitCancel => {
                                    let _ = cancelled.recv().await;
                                }
                                Step::Commands(_) => {}
                                Step::Exit(status) => std::process::exit(status),
                                Step::Fail(message) => {
                                    return responder
                                        .respond_with_error(Error::new(-32603, message));
                                }
                                Step::AuthRequired => {
                                    return responder.respond_with_error(Error::auth_required());
                                }
                                Step::Cwd => reply(directory.clone())?,
                                Step::Pid => reply(std::process::id().to_string())?,
                            }
                        }
                        responder.respond(PromptResponse::new(StopReason::EndTurn))
                    })
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_notification(
                async move |_: CancelNotification, _| {
                    let _ = cancel.try_send(());
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .connect_to(Stdio::new()),
    )
}
