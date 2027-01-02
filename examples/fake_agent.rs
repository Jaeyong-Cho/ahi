//! An ACP Agent that plays a scenario file, for the tests and for checking the screen. It is not
//! part of the app.
//!
//! The file is a JSON list of [`Step`]s, played for each prompt.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::*;
use agent_client_protocol::{Agent, Client, Error, Responder, Result, Stdio, UntypedMessage, V1};
use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Step {
    Status,
    /// Usage near its limits, in large counts: what `Status` tells, with other numbers.
    HighUsage,
    Model,
    ModelSettings,
    /// Milliseconds until a setting is confirmed.
    SlowSelect(u64),
    /// Adds the boolean setting `fast`, for a client that takes one.
    Toggle,
    /// A loaded session tells its settings only by an update, not in the response.
    LoadOptionsByUpdate,
    ModelId(String),
    /// A chunk of the Reply.
    Reply(String),
    /// A chunk of a Thought.
    Thought(String),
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
    /// Milliseconds from the start of the session until the commands are sent.
    CommandsAfter(u64),
    /// Replies with the prompt as received.
    Prompt,
    /// Replies with the content blocks of the prompt, as ACP writes them.
    Blocks,
    /// Does not say that it takes images. Not in a turn.
    NoImages,
    /// Milliseconds until `initialize` is answered. Not in a turn.
    SlowStart(u64),
    /// Milliseconds.
    Wait(u64),
    /// Waits until the file is there in the home directory, which the test writes.
    AwaitFile(String),
    /// The process dies with this status. What it has not flushed by then is lost.
    Exit(i32),
    /// The turn fails with this message, and the Agent lives on.
    Fail(String),
    /// The turn fails because nobody is signed in.
    AuthRequired,
    /// The turn ends as cancelled, though the client did not cancel it.
    Cancelled,
    /// Replies with the directory of the session.
    Cwd,
    /// Replies with the process id.
    Pid,
    /// Starts a program that runs for a minute on its own, as a tool call may, and replies with
    /// its process id.
    Spawn,
    /// Replies with the MCP servers of the session, as ACP writes them.
    McpServers,
    /// Replies with the id of the session.
    Session,
    /// Says it is the Agent of this name, and that it takes a system prompt. Not in a turn.
    Named(String),
    /// Replies with the system prompt of the session, as ACP writes it.
    SystemPrompt,
    /// Replies with the `_meta` of the request that made or loaded the session.
    Meta,
    /// Plays these steps, only for a prompt of this text.
    When(String, Vec<Step>),
    /// Runs `ahi-cli` with these arguments in the directory of the session, as an Agent does in its
    /// shell, and replies with what it prints. `$AHI_SESSION` in them is that of the environment,
    /// and `$PROMPT` is the prompt.
    Ahi(Vec<String>),
    /// The Agent can load a session, and replays these steps as its history: replies, tool calls,
    /// or a failure to load.
    LoadSession(Vec<Step>),
    /// In the history of [`Step::LoadSession`]: what the user sent.
    Said(String),
    /// In the history: an image that the user sent, its type and its bytes in base64.
    SaidImage(String, String),
    /// The Agent can list its sessions, and has these: each an id, a title and when it was last
    /// active, as ISO 8601. One to a page.
    Listed(Vec<(String, String, String)>),
    /// Starts no session until the user signs in. Not in a turn.
    SignedOut,
    /// Offers the Role `reviewer`, which runs the model `b` until a model is selected, whatever the
    /// model setting says. With `status`. Not in a turn.
    Roles,
    /// Replies with the Role and the model that runs, as `<role>/<model>`.
    Role,
    /// Sends a message of Claude's SDK, as `claude-agent-acp` does for a client that asks for it by
    /// `emitRawSDKMessages`.
    Sdk(serde_json::Value),
    /// Answers the prompt. The steps after it are work in the background, played with no turn open.
    EndTurn,
    /// Is Kiro: says so in `_meta` of `initialize`, and offers its custom agents as the setting
    /// `mode`, those of the files in `agents` of its folder and of the workspace. A mode that it
    /// does not have is accepted and not applied. Also the command `ahi`, and the effort. Not in a
    /// turn.
    Kiro,
    /// Of Kiro: takes a `mode` and does not apply it. Not in a turn.
    KeepsMode,
    /// Of Kiro: a new session tells of its models only some time later. Not in a turn.
    ModelsLater,
    /// Of Kiro: a `session_info_update` with this `_meta.kiro`, in a turn or in the history.
    Info(serde_json::Value),
    /// Of Kiro: what the requests for the usage of the account get, one each and then the last one
    /// again. A `null` fails its request. Not in a turn.
    AccountUsage(Vec<serde_json::Value>),
}

fn info(kiro: serde_json::Value) -> SessionUpdate {
    let meta = Meta::from_iter([("kiro".into(), kiro)]);
    SessionUpdate::SessionInfoUpdate(SessionInfoUpdate::new().meta(meta))
}

/// The `mode` setting of Kiro, with `wanted` current if it has that agent.
fn modes(directory: &std::path::Path, wanted: Option<&str>) -> SessionConfigOption {
    let agent = |value: &str, origin: &str, description: Option<String>| {
        let resource = serde_json::json!({"source": {"origin": origin}});
        SessionConfigSelectOption::new(value.to_owned(), value.to_owned())
            .description(description)
            .meta(Meta::from_iter([(
                "kiro".into(),
                serde_json::json!({"resource": resource}),
            )]))
    };
    let home = std::env::var_os("KIRO_HOME").map(PathBuf::from);
    let home = home.unwrap_or_else(|| {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".kiro")
    });
    let mut agents = vec![agent("vibe", "bundled", None)];
    // One of the workspace takes the place of one of the same name.
    if let Some(description) = described(&directory.join(".kiro/agents")) {
        agents.push(agent("ahi", "workspace", Some(description)));
    } else if let Some(description) = described(&home.join("agents")) {
        agents.push(agent("ahi", "user", Some(description)));
    }
    let current = wanted
        .filter(|wanted| agents.iter().any(|a| &*a.value.0 == *wanted))
        .unwrap_or("vibe");
    SessionConfigOption::new(
        "mode",
        "Agent",
        SessionConfigKind::Select(SessionConfigSelect::new(current.to_owned(), agents)),
    )
    .category(SessionConfigOptionCategory::Mode)
}

/// The description of the agent `ahi` of `folder`. Kiro names an agent by its `name:` line, and of
/// two of a name the later file wins.
fn described(folder: &std::path::Path) -> Option<String> {
    let mut files: Vec<_> = std::fs::read_dir(folder)
        .ok()?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|file| file.extension().is_some_and(|e| e == "md"))
        .collect();
    files.sort();
    files.iter().rev().find_map(|file| {
        let text = std::fs::read_to_string(file).ok()?;
        let line = |key| text.lines().find_map(|l| l.strip_prefix(key));
        (line("name: ") == Some("ahi"))
            .then(|| line("description: ").unwrap_or_default().to_owned())
    })
}

/// The settings of Kiro: its model, its effort and `mode`.
fn kiro_options(
    model_id: &str,
    current: &ModelSettings,
    mode: SessionConfigOption,
) -> Vec<SessionConfigOption> {
    let mut options = models(model_id, current, false, false);
    options.truncate(1);
    options.extend([effort(&current.effort), mode]);
    options
}

/// The effort of Kiro.
fn effort(current: &str) -> SessionConfigOption {
    SessionConfigOption::new(
        "effortLevel",
        "Effort",
        SessionConfigKind::Select(SessionConfigSelect::new(
            current.to_owned(),
            ["Medium", "High"]
                .map(|v| SessionConfigSelectOption::new(v, v))
                .to_vec(),
        )),
    )
    .category(SessionConfigOptionCategory::ThoughtLevel)
}

#[derive(Clone, Serialize, Deserialize)]
struct ModelSettings {
    model: String,
    effort: String,
    context: String,
    #[serde(default)]
    fast: bool,
    #[serde(default)]
    role: Option<String>,
    /// Whether the model of the Role runs, and not that of `model`.
    #[serde(default)]
    of_role: bool,
}

impl Default for ModelSettings {
    fn default() -> Self {
        Self {
            model: "a".into(),
            effort: "Medium".into(),
            context: "32K".into(),
            fast: false,
            role: None,
            of_role: false,
        }
    }
}

fn models(
    id: &str,
    current: &ModelSettings,
    toggle: bool,
    roles: bool,
) -> Vec<SessionConfigOption> {
    let mut options = vec![
        SessionConfigOption::new(
            id.to_owned(),
            "Model",
            SessionConfigKind::Select(SessionConfigSelect::new(
                current.model.clone(),
                vec![
                    SessionConfigSelectOption::new("a", "Atlas"),
                    SessionConfigSelectOption::new("b", "Birch"),
                ],
            )),
        )
        .category(SessionConfigOptionCategory::Model),
    ];
    if current.model == "b" {
        let large = if current.effort == "High" {
            "128K"
        } else {
            "64K"
        };
        for (id, name, value, choices) in [
            ("effort", "Effort", &current.effort, ["Medium", "High"]),
            (
                "context_window_size",
                "Context window size",
                &current.context,
                ["32K", large],
            ),
        ] {
            options.push(SessionConfigOption::new(
                id,
                name,
                SessionConfigKind::Select(SessionConfigSelect::new(
                    value.clone(),
                    choices
                        .into_iter()
                        .map(|v| SessionConfigSelectOption::new(v, v))
                        .collect::<Vec<_>>(),
                )),
            ));
        }
    }
    if toggle {
        options.push(
            SessionConfigOption::new(
                "fast",
                "Fast mode",
                SessionConfigKind::Boolean(SessionConfigBoolean::new(current.fast)),
            )
            .category(SessionConfigOptionCategory::ModelConfig),
        );
    }
    if roles {
        options.push(SessionConfigOption::new(
            "agent",
            "Agent",
            SessionConfigKind::Select(SessionConfigSelect::new(
                current.role.clone().unwrap_or_else(|| "default".into()),
                vec![
                    SessionConfigSelectOption::new("default", "Default"),
                    SessionConfigSelectOption::new("reviewer", "reviewer"),
                ],
            )),
        ));
    }
    options
}

fn main() -> Result<()> {
    let file = std::env::args().nth(1).expect("the scenario file");
    let text = std::fs::read_to_string(&file).expect("a readable scenario file");
    let steps: Vec<Step> = serde_json::from_str(&text).expect("a list of steps");

    let directory = Arc::new(Mutex::new(PathBuf::new()));
    let servers = Arc::new(Mutex::new(String::new()));
    let status = steps.iter().any(|s| matches!(s, Step::Status));
    let commands: Vec<AvailableCommand> = steps
        .iter()
        .filter_map(|step| match step {
            Step::Commands(commands) => Some(commands),
            _ => None,
        })
        .flatten()
        .map(|(name, description)| AvailableCommand::new(name.clone(), description.clone()))
        .chain(steps.iter().filter(|s| matches!(s, Step::Kiro)).map(|_| {
            AvailableCommand::new("ahi", "ahi").meta(Meta::from_iter([(
                "kiro".into(),
                serde_json::json!({"type": "custom-agent"}),
            )]))
        }))
        .collect();
    let commands_after = steps.iter().find_map(|step| match step {
        Step::CommandsAfter(milliseconds) => Some(Duration::from_millis(*milliseconds)),
        _ => None,
    });
    let history: Option<Vec<Step>> = steps.iter().find_map(|step| match step {
        Step::LoadSession(history) => Some(history.clone()),
        _ => None,
    });
    let loads = history.is_some();
    let listed = steps.iter().find_map(|step| match step {
        Step::Listed(listed) => Some(listed.clone()),
        _ => None,
    });
    let lists = listed.is_some();
    let named = steps.iter().find_map(|step| match step {
        Step::Named(name) => Some(name.clone()),
        _ => None,
    });
    let system_prompt = Arc::new(Mutex::new(String::new()));
    let meta = Arc::new(Mutex::new(String::new()));
    // A cancel of the client ends the turn that is waiting.
    let (cancel, cancelled) = smol::channel::unbounded::<()>();

    let model = Arc::new(Mutex::new(ModelSettings::default()));
    let tunable = steps.iter().any(|step| matches!(step, Step::ModelSettings));
    let model_id = steps
        .iter()
        .find_map(|step| match step {
            Step::ModelId(id) => Some(id.as_str()),
            _ => None,
        })
        .unwrap_or("model")
        .to_owned();
    let delay = steps.iter().find_map(|step| match step {
        Step::SlowSelect(milliseconds) => Some(Duration::from_millis(*milliseconds)),
        _ => None,
    });
    let signed_out = steps.iter().any(|step| matches!(step, Step::SignedOut));
    let kiro = steps.iter().any(|step| matches!(step, Step::Kiro));
    let keeps_mode = steps.iter().any(|step| matches!(step, Step::KeepsMode));
    let models_later = steps.iter().any(|step| matches!(step, Step::ModelsLater));
    let mut account = steps
        .iter()
        .find_map(|step| match step {
            Step::AccountUsage(answers) => Some(answers.clone()),
            _ => None,
        })
        .unwrap_or_default()
        .into_iter();
    let mut last_account = serde_json::Value::Null;
    // The mode that Kiro has applied.
    let mode = Arc::new(Mutex::new(String::from("vibe")));
    let toggles = steps.iter().any(|step| matches!(step, Step::Toggle));
    let images = !steps.iter().any(|step| matches!(step, Step::NoImages));
    let slow_start = steps.iter().find_map(|step| match step {
        Step::SlowStart(milliseconds) => Some(Duration::from_millis(*milliseconds)),
        _ => None,
    });
    let roles = steps.iter().any(|step| matches!(step, Step::Roles));
    let by_update = steps
        .iter()
        .any(|step| matches!(step, Step::LoadOptionsByUpdate));
    // Whether to offer `fast`, as the client takes a boolean setting.
    let toggle = Arc::new(AtomicBool::new(false));
    let profile =
        |dir: &std::path::Path, session: &SessionId| dir.join(format!("fake-model-{session}.json"));
    smol::block_on(
        Agent
            .v1()
            .name("fake")
            .on_receive_request(
                {
                    let model = model.clone();
                    let model_id = model_id.clone();
                    let toggle = toggle.clone();
                    let mode = mode.clone();
                    let directory = directory.clone();
                    async move |r: SetSessionConfigOptionRequest, responder, _| {
                        if let Some(delay) = delay {
                            smol::Timer::after(delay).await;
                        }
                        let id = r.config_id.to_string();
                        let mut current = model.lock().unwrap();
                        let mut mode = mode.lock().unwrap();
                        match r.value {
                            SessionConfigOptionValue::ValueId { value } if kiro && id == "mode" => {
                                if !keeps_mode {
                                    *mode = value.to_string();
                                }
                            }
                            SessionConfigOptionValue::ValueId { value }
                                if kiro && id == "effortLevel" =>
                            {
                                current.effort = value.to_string();
                            }
                            SessionConfigOptionValue::Boolean { value } if id == "fast" => {
                                current.fast = value;
                            }
                            SessionConfigOptionValue::ValueId { value } if id == model_id => {
                                *current = ModelSettings {
                                    model: value.to_string(),
                                    fast: current.fast,
                                    role: current.role.take(),
                                    ..ModelSettings::default()
                                };
                            }
                            SessionConfigOptionValue::ValueId { value }
                                if roles && id == "agent" =>
                            {
                                let value = value.to_string();
                                current.role = (value != "default").then_some(value);
                                current.of_role = current.role.is_some();
                            }
                            SessionConfigOptionValue::ValueId { value }
                                if tunable && id == "effort" =>
                            {
                                current.effort = value.to_string();
                                current.context = "32K".into();
                            }
                            SessionConfigOptionValue::ValueId { value }
                                if tunable && id == "context_window_size" =>
                            {
                                current.context = value.to_string();
                            }
                            _ => {
                                return responder
                                    .respond_with_error(Error::new(-32603, "Setting unavailable"));
                            }
                        }
                        let toggle = toggle.load(Ordering::Relaxed);
                        let mut options = models(&model_id, &current, toggle, roles);
                        if kiro {
                            let mode = modes(&directory.lock().unwrap(), Some(&mode));
                            options = kiro_options(&model_id, &current, mode);
                        }
                        responder.respond(SetSessionConfigOptionResponse::new(options))
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                {
                    let toggle = toggle.clone();
                    async move |request: InitializeRequest, responder, _| {
                        let takes_boolean = request
                            .client_capabilities
                            .session
                            .and_then(|session| session.config_options)
                            .is_some_and(|options| options.boolean.is_some());
                        toggle.store(toggles && takes_boolean, Ordering::Relaxed);
                        if let Some(delay) = slow_start {
                            smol::Timer::after(delay).await;
                        }
                        let mut capabilities = AgentCapabilities::new()
                            .load_session(loads)
                            .prompt_capabilities(PromptCapabilities::new().image(images));
                        let mut response = InitializeResponse::new(request.protocol_version);
                        let mut sessions = SessionCapabilities::new();
                        if lists {
                            sessions = sessions.list(SessionListCapabilities::new());
                        }
                        if let Some(name) = named.clone() {
                            sessions =
                                sessions.system_prompt(SessionSystemPromptCapabilities::new());
                            response = response.agent_info(Implementation::new(name, "0"));
                        }
                        capabilities = capabilities.session_capabilities(sessions);
                        if kiro {
                            capabilities = capabilities
                                .meta(Meta::from_iter([("kiro".into(), serde_json::json!({}))]));
                        }
                        responder.respond(response.agent_capabilities(capabilities))
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: ListSessionsRequest, responder, _| {
                    let listed = listed.clone().unwrap_or_default();
                    let page: usize = request.cursor.map_or(0, |cursor| cursor.parse().unwrap());
                    let sessions = listed.iter().skip(page).take(1);
                    let sessions = sessions.map(|(id, title, updated)| {
                        SessionInfo::new(id.clone(), request.cwd.clone().unwrap_or_default())
                            .title(title.clone())
                            .updated_at(updated.clone())
                    });
                    let next = (page + 1 < listed.len()).then(|| (page + 1).to_string());
                    let response = ListSessionsResponse::new(sessions.collect::<Vec<_>>());
                    responder.respond(response.next_cursor(next))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                {
                    let directory = directory.clone();
                    let servers = servers.clone();
                    let commands = commands.clone();
                    let system_prompt = system_prompt.clone();
                    let meta = meta.clone();
                    let model_id = model_id.clone();
                    let toggle = toggle.clone();
                    let mode = mode.clone();
                    async move |request: NewSessionRequest, responder, cx: ConnectionTo<Client>| {
                        if signed_out {
                            return responder.respond_with_error(Error::auth_required());
                        }
                        *directory.lock().unwrap() = request.cwd;
                        *servers.lock().unwrap() = serde_json::to_string(&request.mcp_servers)?;
                        *system_prompt.lock().unwrap() =
                            serde_json::to_string(&request.system_prompt)?;
                        *meta.lock().unwrap() = serde_json::to_string(&request.meta)?;
                        let session = format!("session-{}", std::process::id());
                        let mut response = NewSessionResponse::new(session.clone());
                        if status {
                            let toggle = toggle.load(Ordering::Relaxed);
                            response = response.config_options(models(
                                &model_id,
                                &ModelSettings::default(),
                                toggle,
                                roles,
                            ));
                        }
                        if kiro {
                            let wanted = request.meta.as_ref();
                            let wanted = wanted.and_then(|m| m["kiro"]["modeId"].as_str());
                            let wanted = wanted.filter(|_| !keeps_mode);
                            let option = modes(&directory.lock().unwrap(), wanted);
                            let SessionConfigKind::Select(select) = &option.kind else {
                                unreachable!()
                            };
                            *mode.lock().unwrap() = select.current_value.to_string();
                            let current = ModelSettings::default();
                            let options = kiro_options(&model_id, &current, option.clone());
                            if models_later {
                                response = response.config_options(vec![option]);
                                let (cx, id) = (cx.clone(), session.clone());
                                cx.clone().spawn(async move {
                                    smol::Timer::after(Duration::from_millis(300)).await;
                                    cx.send_notification(SessionNotification::new(
                                        id,
                                        SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(
                                            options,
                                        )),
                                    ))
                                })?;
                            } else {
                                response = response.config_options(options);
                            }
                        }
                        responder.respond(response)?;
                        announce(&cx, session, &commands, commands_after)
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                {
                    let directory = directory.clone();
                    let servers = servers.clone();
                    let system_prompt = system_prompt.clone();
                    let meta = meta.clone();
                    let model = model.clone();
                    let model_id = model_id.clone();
                    let toggle = toggle.clone();
                    let mode = mode.clone();
                    async move |request: LoadSessionRequest, responder, cx: ConnectionTo<Client>| {
                        *directory.lock().unwrap() = request.cwd;
                        *servers.lock().unwrap() = serde_json::to_string(&request.mcp_servers)?;
                        *system_prompt.lock().unwrap() =
                            serde_json::to_string(&request.system_prompt)?;
                        *meta.lock().unwrap() = serde_json::to_string(&request.meta)?;
                        let id = request.session_id.to_string();
                        for step in history.iter().flatten() {
                            let update = match step.clone() {
                                Step::Reply(text) => {
                                    SessionUpdate::AgentMessageChunk(ContentChunk::new(text.into()))
                                }
                                Step::Thought(text) => {
                                    SessionUpdate::AgentThoughtChunk(ContentChunk::new(text.into()))
                                }
                                Step::Said(text) => {
                                    SessionUpdate::UserMessageChunk(ContentChunk::new(text.into()))
                                }
                                Step::SaidImage(mime, data) => {
                                    SessionUpdate::UserMessageChunk(ContentChunk::new(
                                        ContentBlock::Image(ImageContent::new(data, mime)),
                                    ))
                                }
                                Step::Tool(call) => SessionUpdate::ToolCall(call),
                                Step::Info(kiro) => info(kiro),
                                // A session that takes this long to load.
                                Step::Wait(milliseconds) => {
                                    let wait = Duration::from_millis(milliseconds);
                                    smol::Timer::after(wait).await;
                                    continue;
                                }
                                Step::Fail(message) => {
                                    return responder
                                        .respond_with_error(Error::new(-32603, message));
                                }
                                _ => continue,
                            };
                            cx.send_notification(SessionNotification::new(id.clone(), update))?;
                        }
                        let mut response = LoadSessionResponse::new();
                        if status {
                            let file = profile(&directory.lock().unwrap(), &request.session_id);
                            let mut current = model.lock().unwrap();
                            if let Ok(contents) = std::fs::read(file) {
                                *current = serde_json::from_slice(&contents)?;
                            }
                            let toggle = toggle.load(Ordering::Relaxed);
                            let options = models(&model_id, &current, toggle, roles);
                            if by_update {
                                cx.send_notification(SessionNotification::new(
                                    id.clone(),
                                    SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(
                                        options,
                                    )),
                                ))?;
                            } else {
                                response = response.config_options(options);
                            }
                        }
                        if kiro {
                            let current = model.lock().unwrap().clone();
                            // The mode that the session had.
                            let mode = mode.lock().unwrap().clone();
                            let mode = modes(&directory.lock().unwrap(), Some(&mode));
                            let options = kiro_options(&model_id, &current, mode);
                            response = response.config_options(options);
                        }
                        responder.respond(response)?;
                        announce(&cx, id, &commands, commands_after)
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: PromptRequest, responder, cx: ConnectionTo<Client>| {
                    let steps = steps.clone();
                    let model = model.lock().unwrap().clone();
                    if loads {
                        let file = profile(&directory.lock().unwrap(), &request.session_id);
                        std::fs::write(file, serde_json::to_vec(&model)?)
                            .map_err(Error::into_internal_error)?;
                    }
                    let connection = cx.clone();
                    // A cancel from before this turn is not for it.
                    while cancelled.try_recv().is_ok() {}
                    let cancelled = cancelled.clone();
                    let directory = directory.lock().unwrap().display().to_string();
                    let servers = servers.lock().unwrap().clone();
                    let system_prompt = system_prompt.lock().unwrap().clone();
                    let meta = meta.lock().unwrap().clone();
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
                        let prompt: String = request
                            .prompt
                            .iter()
                            .filter_map(|block| match block {
                                ContentBlock::Text(text) => Some(text.text.as_str()),
                                _ => None,
                            })
                            .collect();
                        let steps = steps.into_iter().flat_map(|step| match step {
                            Step::When(text, steps) if text == prompt => steps,
                            Step::When(..) => Vec::new(),
                            step => vec![step],
                        });
                        // `None` once the prompt is answered.
                        let mut responder = Some(responder);
                        for step in steps {
                            match step {
                                Step::Sdk(message) => {
                                    connection.send_notification(UntypedMessage::new(
                                        "_claude/sdkMessage",
                                        serde_json::json!({
                                            "sessionId": request.session_id,
                                            "message": message,
                                        }),
                                    )?)?;
                                }
                                Step::EndTurn => {
                                    if let Some(responder) = responder.take() {
                                        responder
                                            .respond(PromptResponse::new(StopReason::EndTurn))?;
                                    }
                                }
                                Step::Status => {
                                    update(SessionUpdate::TokenUsage(TokenUsage::new(
                                        Usage::new(100).input_tokens(80).output_tokens(20),
                                    )))?;
                                    update(SessionUpdate::UsageUpdate(
                                        UsageUpdate::new(4200, 10000).cost(Cost::new(0.03, "USD")),
                                    ))?;
                                    connection.send_notification(
                                        QuotaStatusUpdateNotification::new(vec![QuotaPool::new(
                                            "account",
                                            vec![
                                                QuotaMeter::new("weekly")
                                                    .label("Weekly")
                                                    .used_percent(61.),
                                            ],
                                        )]),
                                    )?;
                                }
                                Step::HighUsage => {
                                    update(SessionUpdate::TokenUsage(TokenUsage::new(
                                        Usage::new(1_200_000)
                                            .input_tokens(128_000)
                                            .output_tokens(950),
                                    )))?;
                                    update(SessionUpdate::UsageUpdate(
                                        UsageUpdate::new(9000, 10000).cost(Cost::new(12.5, "USD")),
                                    ))?;
                                    let reset = jiff::Timestamp::now()
                                        + jiff::SignedDuration::from_mins(3 * 60 + 12);
                                    connection.send_notification(
                                        QuotaStatusUpdateNotification::new(vec![QuotaPool::new(
                                            "account",
                                            vec![
                                                QuotaMeter::new("weekly")
                                                    .label("Weekly")
                                                    .used_percent(95.)
                                                    .resets_at(reset.to_string()),
                                                QuotaMeter::new("monthly")
                                                    .label("Monthly")
                                                    .used_percent(12.),
                                            ],
                                        )]),
                                    )?;
                                }
                                Step::Reply(text) => reply(text)?,
                                Step::Info(kiro) => update(info(kiro))?,
                                Step::Thought(text) => update(SessionUpdate::AgentThoughtChunk(
                                    ContentChunk::new(text.into()),
                                ))?,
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
                                            return answer(responder, StopReason::Cancelled);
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
                                        return answer(responder, StopReason::Cancelled);
                                    }
                                }
                                Step::AwaitFile(name) => {
                                    let home = std::env::var_os("HOME").unwrap_or_default();
                                    let file = PathBuf::from(home).join(name);
                                    while !file.exists() {
                                        smol::Timer::after(Duration::from_millis(10)).await;
                                    }
                                }
                                Step::Cancelled => {
                                    return answer(responder, StopReason::Cancelled);
                                }
                                Step::AwaitCancel => {
                                    let _ = cancelled.recv().await;
                                }
                                Step::Commands(_)
                                | Step::CommandsAfter(_)
                                | Step::LoadSession(_)
                                | Step::Said(_)
                                | Step::SaidImage(..)
                                | Step::NoImages
                                | Step::SlowStart(_)
                                | Step::Listed(_)
                                | Step::Named(_)
                                | Step::ModelId(_)
                                | Step::SlowSelect(_)
                                | Step::Toggle
                                | Step::LoadOptionsByUpdate
                                | Step::SignedOut
                                | Step::Roles
                                | Step::Kiro
                                | Step::KeepsMode
                                | Step::ModelsLater
                                | Step::AccountUsage(_)
                                | Step::When(..) => {}
                                Step::Model => reply(model.model.clone())?,
                                Step::Role => {
                                    let role = model.role.as_deref().unwrap_or("default");
                                    let runs = if model.of_role { "b" } else { &model.model };
                                    reply(format!("{role}/{runs}"))?
                                }
                                Step::ModelSettings => {
                                    let fast = if model.fast { "/fast" } else { "" };
                                    reply(format!(
                                        "{}/{}/{}{fast}",
                                        model.model, model.effort, model.context
                                    ))?
                                }
                                Step::Prompt => reply(prompt.clone())?,
                                Step::Blocks => reply(serde_json::to_string(&request.prompt)?)?,
                                Step::Ahi(args) => {
                                    let output = smol::process::Command::new("ahi-cli")
                                        .args(args.iter().map(|arg| {
                                            let session = std::env::var("AHI_SESSION");
                                            arg.replace(
                                                "$AHI_SESSION",
                                                &session.unwrap_or_default(),
                                            )
                                            .replace("$PROMPT", &prompt)
                                        }))
                                        .current_dir(&directory)
                                        .output()
                                        .await
                                        .map_err(Error::into_internal_error)?;
                                    let printed = [output.stdout, output.stderr].concat();
                                    reply(String::from_utf8_lossy(&printed).into_owned())?
                                }
                                Step::Session => reply(request.session_id.to_string())?,
                                Step::Exit(status) => std::process::exit(status),
                                Step::Fail(message) => {
                                    return match responder {
                                        Some(responder) => responder
                                            .respond_with_error(Error::new(-32603, message)),
                                        None => Ok(()),
                                    };
                                }
                                Step::AuthRequired => {
                                    return match responder {
                                        Some(responder) => {
                                            responder.respond_with_error(Error::auth_required())
                                        }
                                        None => Ok(()),
                                    };
                                }
                                Step::Cwd => reply(directory.clone())?,
                                Step::Pid => reply(std::process::id().to_string())?,
                                Step::Spawn => {
                                    let (program, args): (_, &[&str]) = if cfg!(windows) {
                                        ("ping", &["-n", "60", "127.0.0.1"])
                                    } else {
                                        ("sleep", &["60"])
                                    };
                                    let child = std::process::Command::new(program)
                                        .args(args)
                                        .stdin(std::process::Stdio::null())
                                        .stdout(std::process::Stdio::null())
                                        .stderr(std::process::Stdio::null())
                                        .spawn()
                                        .map_err(Error::into_internal_error)?;
                                    reply(child.id().to_string())?
                                }
                                Step::McpServers => reply(servers.clone())?,
                                Step::SystemPrompt => reply(system_prompt.clone())?,
                                Step::Meta => reply(meta.clone())?,
                            }
                        }
                        answer(responder, StopReason::EndTurn)
                    })
                },
                agent_client_protocol::on_receive_request!(),
            )
            // Last, as it takes any request.
            .on_receive_request(
                async move |request: UntypedMessage,
                            responder: Responder<serde_json::Value, V1>,
                            _| {
                    if request.method() != "_kiro/account/getUsage" {
                        return responder.respond_with_error(Error::method_not_found());
                    }
                    last_account = account.next().unwrap_or_else(|| last_account.clone());
                    match &last_account {
                        serde_json::Value::Null => {
                            responder.respond_with_error(Error::method_not_found())
                        }
                        answer => responder.respond(answer.clone()),
                    }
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

/// Ends the turn of the prompt that `responder` answers, unless it has ended.
fn answer(responder: Option<Responder<PromptResponse, V1>>, reason: StopReason) -> Result<()> {
    match responder {
        Some(responder) => responder.respond(PromptResponse::new(reason)),
        None => Ok(()),
    }
}

fn announce(
    client: &ConnectionTo<Client>,
    session: String,
    commands: &[AvailableCommand],
    after: Option<Duration>,
) -> Result<()> {
    if commands.is_empty() {
        return Ok(());
    }
    let notification = SessionNotification::new(
        session,
        SessionUpdate::AvailableCommandsUpdate(AvailableCommandsUpdate::new(commands.to_vec())),
    );
    let Some(after) = after else {
        return client.send_notification(notification);
    };
    let connection = client.clone();
    client.spawn(async move {
        smol::Timer::after(after).await;
        connection.send_notification(notification)
    })
}
