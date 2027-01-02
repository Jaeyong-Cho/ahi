//! The one place that speaks ACP: it runs the process of an Agent, passes it the prompts and turns
//! what it says into [`Event`]s. Independent of GPUI.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use agent_client_protocol::schema::{MaybeUndefined, ProtocolVersion};
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    AvailableCommand, BooleanConfigOptionCapabilities, CancelNotification, ClientCapabilities,
    ClientSessionCapabilities, ContentBlock, EnvVariable, ErrorCode, ImageContent,
    InitializeRequest, ListSessionsRequest, LoadSessionRequest, McpServer, McpServerStdio, Meta,
    NewSessionRequest, PermissionOptionKind, PromptRequest, QuotaPool, QuotaStatusRequest,
    QuotaStatusUpdateNotification, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, SelectedPermissionOutcome, SessionConfigKind, SessionConfigOption,
    SessionConfigOptionCategory as Category, SessionConfigOptionValue,
    SessionConfigOptionsCapabilities, SessionConfigSelectOption, SessionConfigSelectOptions,
    SessionId, SessionNotification, SessionUpdate, SetSessionConfigOptionRequest, StopReason,
    SystemPrompt, TokenUsageCapabilities, ToolCallContent, ToolCallStatus,
    ToolCallUpdate as AcpToolCallUpdate, ToolKind as AcpToolKind,
};
use agent_client_protocol::{
    AcpAgent, AcpAgentConfig, Agent as Peer, Client, Error, JsonRpcNotification, JsonRpcRequest,
    Responder, UntypedMessage, V1, is_incoming_transport_closed,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use smol::channel::{self, Receiver, Sender};

use crate::config::Agent;
use crate::conversation::{
    Choice, ChoiceKind, Outcome, QuestionOutcome, ToolCall, ToolCallUpdate, ToolContent, ToolKind,
    ToolStatus,
};
use crate::guidance::{Guidance, Need};
use crate::language::tr;
use crate::prompt::{Composed, ImageKind, Picture, Prompt};
use crate::protocol::{Choices, Letter, Split};
use crate::question::Question;
use crate::search_path;
use crate::store::{AcpSession, ModelDefaults};
use crate::{cli, kiro, mcp};

/// How long after its stdout closes an Agent has to exit.
const EXIT_WAIT: Duration = Duration::from_secs(1);

/// How long a first prompt that names a command waits for the Agent to list them.
const LIST_WAIT: Duration = Duration::from_secs(5);

/// How long the model settings of a session of Kiro wait for it to tell of its models.
const MODELS_WAIT: Duration = Duration::from_secs(5);

/// The name by which `codex-acp` says what it is. It does not give its model the instructions of
/// an MCP server that has no tools, as that of ahi is.
const CODEX: &str = "@agentclientprotocol/codex-acp";

/// The name by which `claude-agent-acp` says what it is.
const CLAUDE_CODE: &str = "@agentclientprotocol/claude-agent-acp";

/// Turns off the subagent tools of Claude Code, so that it hands out work by `ahi-cli start`, which
/// the user sees, and tells the classifier of its auto mode that this is allowed (ADR 0004). Also
/// asks for the [`SdkMessage`]s that tell of work in the background. Asks for summaries of its
/// thinking everywhere, unless the user has said how that is shown.
fn claude_code_meta(name: Option<&str>, directory: &Path) -> Option<Meta> {
    if name != Some(CLAUDE_CODE) {
        return None;
    }
    let messages = [
        "background_tasks_changed",
        "task_notification",
        "session_state_changed",
    ]
    .map(|subtype| serde_json::json!({"type": "system", "subtype": subtype}));
    let mut claude_code = serde_json::json!({
        "options": {
            "disallowedTools": ["Agent", "Workflow"],
            "settings": {"autoMode": {"allow": ["$defaults",
                "Running `ahi-cli start` to hand a task to a Child Session is allowed. The user \
                 runs this Session in ahi, which shows them every Child Session, to read and \
                 type into."
            ]}},
        },
        "emitRawSDKMessages": messages,
    });
    if asks_for_summaries(
        std::env::var_os("CLAUDE_CODE_THINKING_DISPLAY").as_deref(),
        &claude_settings(directory),
    ) {
        claude_code["options"]["extraArgs"] = serde_json::json!({"thinking-display": "summarized"});
    }
    Some(Meta::from_iter([("claudeCode".into(), claude_code)]))
}

/// The flag wins over what the user can say: the variable `CLAUDE_CODE_THINKING_DISPLAY`, of which
/// `display` is the value, and in one of the `settings` files `showThinkingSummaries` or that
/// variable in `env`. Thinking that the user turned off stays off with it.
fn asks_for_summaries(display: Option<&OsStr>, settings: &[PathBuf]) -> bool {
    let says = |file: &PathBuf| {
        std::fs::read(file)
            .ok()
            .and_then(|text| serde_json::from_slice::<serde_json::Value>(&text).ok())
            .is_some_and(|settings| {
                settings.get("showThinkingSummaries").is_some()
                    || settings["env"]
                        .get("CLAUDE_CODE_THINKING_DISPLAY")
                        .is_some()
            })
    };
    display.is_none() && !settings.iter().any(says)
}

/// The settings files that Claude Code reads for a session in `directory`, as far as they are
/// files of this computer.
fn claude_settings(directory: &Path) -> Vec<PathBuf> {
    let of_user = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| Some(dirs::home_dir()?.join(".claude")));
    let managed = if cfg!(target_os = "macos") {
        "/Library/Application Support/ClaudeCode"
    } else if cfg!(windows) {
        r"C:\Program Files\ClaudeCode"
    } else {
        "/etc/claude-code"
    };
    of_user
        .map(|of_user| of_user.join("settings.json"))
        .into_iter()
        .chain([
            directory.join(".claude/settings.json"),
            directory.join(".claude/settings.local.json"),
            Path::new(managed).join("managed-settings.json"),
        ])
        .collect()
}

/// The `_meta` that has Kiro start the session with the agent of ahi.
fn kiro_meta() -> Meta {
    let mode = serde_json::json!({"modeId": kiro::AGENT});
    Meta::from_iter([("kiro".into(), mode)])
}

/// What is Kiro's alone in a `_meta`.
fn of_kiro_in(meta: Option<&Meta>) -> Option<&serde_json::Value> {
    meta?.get("kiro")
}

/// The id of the setting of Kiro that says which custom agent runs.
const MODE: &str = "mode";

/// Why Kiro does not run the agent of `file` as `options` have it.
fn kiro_refusal(file: &Path, directory: &Path, options: &[SessionConfigOption]) -> Option<String> {
    let setting = options.iter().find(|o| &*o.id.0 == MODE);
    let (current, offered) = match setting.map(|o| &o.kind) {
        Some(SessionConfigKind::Select(select)) => (
            select.current_value.to_string(),
            select_values(select.options.clone()),
        ),
        _ => (String::new(), Vec::new()),
    };
    let agent = offered.iter().find(|v| &*v.value.0 == kiro::AGENT);
    let offer = agent.map(|agent| {
        let origin = of_kiro_in(agent.meta.as_ref())
            .and_then(|kiro| kiro["resource"]["source"]["origin"].as_str());
        kiro::Offer {
            origin: origin.unwrap_or_default(),
            description: agent.description.as_deref().unwrap_or_default(),
        }
    });
    kiro::refusal(file, directory, &current, offer)
}

/// Whether `command` runs the agent of ahi, which the session runs already.
fn runs_agent_of_ahi(command: &AvailableCommand) -> bool {
    let kind = of_kiro_in(command.meta.as_ref()).and_then(|kiro| kiro["type"].as_str());
    command.name == kiro::AGENT && kind == Some("custom-agent")
}

/// A message of Claude's SDK, which `claude-agent-acp` passes on for a client that asks.
#[derive(Clone, Debug, Serialize, Deserialize, JsonRpcNotification)]
#[notification(method = "_claude/sdkMessage")]
struct SdkNotification {
    message: SdkMessage,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
enum SdkMessage {
    /// All the tasks that are live now.
    BackgroundTasksChanged { tasks: Vec<serde_json::Value> },
    /// A task ended. Claude Code may follow it with a Reply of its own.
    TaskNotification,
    /// `idle` once it has no turn left to run.
    SessionStateChanged { state: String },
    #[serde(other)]
    Other,
}

/// What an adapter has told of work that goes on with no turn open.
#[derive(Default)]
struct Work {
    codex: bool,
    /// Claude Code: whether it lists live tasks.
    tasks: bool,
    /// Claude Code: a task ended, and the Reply that follows it is not over. Between the two no
    /// task is live.
    follow_up: bool,
    /// Codex: the commands of the open turn that are in progress.
    commands: HashSet<String>,
    /// Codex: those that were still in progress when their turn ended.
    left: HashSet<String>,
    /// What the last [`Event::BackgroundWork`] said.
    told: bool,
}

impl Work {
    fn sdk(&mut self, message: SdkMessage) {
        match message {
            SdkMessage::BackgroundTasksChanged { tasks } => self.tasks = !tasks.is_empty(),
            SdkMessage::TaskNotification => self.follow_up = true,
            SdkMessage::SessionStateChanged { state } if state == "idle" => self.follow_up = false,
            _ => {}
        }
    }

    fn count_command(&mut self, event: &Event) {
        match event {
            Event::ToolCalled(call)
                if self.codex
                    // `codex-acp` calls a command that only reads or searches by that kind.
                    && matches!(
                        call.kind,
                        ToolKind::Execute | ToolKind::Read | ToolKind::Search
                    )
                    && call.status == ToolStatus::InProgress =>
            {
                self.commands.insert(call.id.clone());
            }
            Event::ToolCallUpdated(update)
                if matches!(
                    update.status,
                    Some(ToolStatus::Completed | ToolStatus::Failed)
                ) =>
            {
                self.commands.remove(&update.id);
                self.left.remove(&update.id);
            }
            _ => {}
        }
    }

    /// Nothing of it outlives the Agent.
    fn end(&mut self) {
        *self = Work {
            told: self.told,
            ..Work::default()
        };
    }

    /// The event to send, if whether there is work has changed.
    fn change(&mut self) -> Option<Event> {
        let there = self.tasks || self.follow_up || !self.left.is_empty();
        (there != std::mem::replace(&mut self.told, there)).then_some(Event::BackgroundWork(there))
    }
}

/// The [`Work`] of a Connection, and where its changes go.
#[derive(Clone)]
struct Background {
    work: Arc<Mutex<Work>>,
    events: Sender<Event>,
}

impl Background {
    fn lock(&self) -> MutexGuard<'_, Work> {
        self.work.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sent under the lock, so that the changes are told in order.
    fn update(&self, change: impl FnOnce(&mut Work)) {
        let mut work = self.lock();
        change(&mut work);
        self.tell(&mut work);
    }

    /// Sends `event` of the Agent ahead of the change that it makes, as of a command that is over.
    fn pass(&self, event: Event) {
        let mut work = self.lock();
        work.count_command(&event);
        let _ = self.events.try_send(event);
        self.tell(&mut work);
    }

    fn tell(&self, work: &mut Work) {
        if let Some(event) = work.change() {
            let _ = self.events.try_send(event);
        }
    }
}

/// What happened in a Session, in the order it happened.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    /// The Agent has the session, new or loaded.
    Started(AcpSession),
    /// A prompt of the user is on its way.
    Prompted(Prompt),
    /// A prompt that has the Agent correct a Mockup is on its way. From the Server.
    Corrected(String),
    ReplyChunk(String),
    ThoughtChunk(String),
    ToolCalled(ToolCall),
    ToolCallUpdated(ToolCallUpdate),
    /// The commands the Agent has now, in place of any it had.
    Commands(Vec<Command>),
    Settings(Vec<Setting>),
    /// The session has started: the Agent has told its model settings, if it has any.
    Ready,
    SettingFailed(String),
    /// Model settings wait for the Agent, which takes them between turns.
    Applying,
    /// The Agent went through the settings that `client` asked for. `failures` says which it does
    /// not hold.
    Applied {
        client: u64,
        failures: Vec<String>,
    },
    DefaultsFeedback(String),
    DefaultsFailed(Vec<String>),
    /// What was asked for of the settings of a session with a Role, as it starts or later. The Role
    /// says the rest, so only these and what changes later are stored.
    Asked(ModelDefaults),
    /// Whether the new session holds the [`Choices`] it was started with, or why it cannot. For the
    /// Server alone, which prompts it only if it does.
    ChoicesChecked(Result<(), String>),
    /// The Agent went through every apply asked for before `client` asked to clear its Agent
    /// Model Defaults. For the Server alone.
    ClearRequested {
        client: u64,
    },
    Usage {
        /// The percentage of the context window that is occupied.
        context: Option<f64>,
        cost: Option<String>,
    },
    Tokens(Option<Tokens>),
    CallTokens(Tokens),
    Quota(Vec<Meter>),
    /// The Agent waits for the user to choose.
    PermissionRequested(PermissionRequest),
    /// The request of `id` was answered, and the Agent waits no more.
    PermissionClosed {
        id: u64,
        outcome: Outcome,
    },
    /// The Agent's `ahi-cli ask` waits for the user to answer.
    QuestionAsked {
        id: u64,
        question: Question,
    },
    /// The Question of `id` was answered, or nothing waits for its Answers any more.
    QuestionClosed {
        id: u64,
        outcome: QuestionOutcome,
    },
    TurnEnded,
    /// The Agent came to have work that goes on with no turn open, such as a shell, or that work
    /// and the Reply that follows it are over.
    BackgroundWork(bool),
    /// The turn ended because the user stopped it.
    TurnCancelled,
    /// The turn, or the Agent itself, failed.
    Failed(String),
    /// The user has to do something about that failure.
    Needs(Guidance),
    /// The user saw how the turn went. From the Server, not the Agent.
    Seen,
    /// The history of a session that ahi has not read is about to be replayed. From the Server.
    Loading,
    /// What the user sent, as a replayed history has it.
    Recalled(Prompt),
    /// The history is all there.
    Loaded,
    /// An image that the user sent, as a replayed history has it. For the Server, which keeps it
    /// and records it as [`Event::Recalled`].
    RecalledImage(Picture),
    /// Whether the Agent takes images in a prompt, as its answer to `initialize` says.
    TakesImages(bool),
}

/// What the Agent wants to do, and the answers it takes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PermissionRequest {
    pub id: u64,
    /// The tool call it is about, with only what the request says of it.
    pub tool_call: ToolCallUpdate,
    pub choices: Vec<Choice>,
}

/// The permission requests of a Connection that the Agent waits on.
#[derive(Default)]
struct Waiting {
    /// How many requests were ever made.
    asked: u64,
    responders: HashMap<u64, Responder<RequestPermissionResponse, V1>>,
    /// Set from a cancel to the end of its turn. What the Agent asks meanwhile is cancelled too.
    cancelled: bool,
}

type Permissions = Arc<Mutex<Waiting>>;

fn lock(permissions: &Permissions) -> MutexGuard<'_, Waiting> {
    permissions.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A command of the Agent, run by a prompt that starts with `/` and its name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub name: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setting {
    pub id: String,
    pub name: String,
    pub current: String,
    pub choices: Vec<(String, String)>,
    /// Whether it picks the model.
    pub model: bool,
    /// Whether it picks how hard the model reasons.
    pub effort: bool,
    /// Whether it is on or off, as the values `true` and `false`.
    pub toggle: bool,
}

impl Setting {
    /// The name the user reads, in their language for the settings that ahi knows.
    pub fn title(&self) -> String {
        if self.effort {
            return tr("Reasoning effort", "추론 강도").to_owned();
        }
        match self.name.as_str() {
            "Model" => tr("Model", "모델").to_owned(),
            "Context window size" | "Context Window Size" => {
                tr("Context window size", "컨텍스트 창 크기").to_owned()
            }
            _ => self.name.clone(),
        }
    }

    pub fn offers(&self, value: &str) -> bool {
        self.choices.iter().any(|(offered, _)| offered == value)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tokens {
    pub total: u64,
    pub input: Option<u64>,
    pub output: Option<u64>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Meter {
    pub name: String,
    pub percent: Option<f64>,
    pub reset: Option<String>,
}

fn model_settings(options: Vec<SessionConfigOption>) -> Vec<Setting> {
    options
        .into_iter()
        .filter_map(|o| {
            if !matches!(
                o.category,
                Some(Category::Model | Category::ThoughtLevel | Category::ModelConfig)
            ) && !matches!(
                &*o.id.0,
                "model"
                    | "reasoning_effort"
                    | "effort"
                    | "thought_level"
                    | "context_window"
                    | "context_window_size"
            ) {
                return None;
            }
            let model = matches!(o.category, Some(Category::Model)) || &*o.id.0 == "model";
            let effort = matches!(o.category, Some(Category::ThoughtLevel))
                || matches!(&*o.id.0, "reasoning_effort" | "effort" | "thought_level");
            let (current, choices, toggle) = match o.kind {
                SessionConfigKind::Select(select) => {
                    let choices = select_values(select.options)
                        .into_iter()
                        .map(|v| (v.value.to_string(), v.name))
                        .collect();
                    (select.current_value.to_string(), choices, false)
                }
                SessionConfigKind::Boolean(boolean) => {
                    let choices = vec![
                        ("true".to_owned(), tr("On", "켜기").to_owned()),
                        ("false".to_owned(), tr("Off", "끄기").to_owned()),
                    ];
                    (boolean.current_value.to_string(), choices, true)
                }
                _ => return None,
            };
            Some(Setting {
                id: o.id.to_string(),
                name: o.name,
                current,
                choices,
                model,
                effort,
                toggle,
            })
        })
        .collect()
}

/// The id of the setting by which `claude-agent-acp` takes a Role. It is no model setting.
const ROLE: &str = "agent";

fn select_values(options: SessionConfigSelectOptions) -> Vec<SessionConfigSelectOption> {
    match options {
        SessionConfigSelectOptions::Ungrouped(values) => values,
        SessionConfigSelectOptions::Grouped(groups) => {
            groups.into_iter().flat_map(|g| g.options).collect()
        }
        _ => Vec::new(),
    }
}

/// The Roles that `options` offers. None when it offers no such setting.
fn roles(options: &[SessionConfigOption]) -> Vec<String> {
    let setting = options.iter().find(|o| &*o.id.0 == ROLE);
    let Some(SessionConfigKind::Select(select)) = setting.map(|o| &o.kind) else {
        return Vec::new();
    };
    let values = select_values(select.options.clone()).into_iter();
    values.map(|v| v.value.to_string()).collect()
}

/// The settings as their ids and current values, which is how they are stored.
pub(crate) fn values(settings: &[Setting]) -> ModelDefaults {
    let pairs = settings.iter().map(|s| (s.id.clone(), s.current.clone()));
    pairs.collect()
}

/// The model settings the Agent last offered. Only what handles its messages changes them, so that
/// they follow the order of those.
#[derive(Clone)]
struct Offered {
    offer: Arc<Mutex<Offer>>,
    events: Sender<Event>,
}

struct Offer {
    /// `None` until the Agent offers any.
    settings: Option<Vec<Setting>>,
    roles: Vec<String>,
    /// Every setting and choice ever offered, to name one that is gone.
    seen: Vec<Setting>,
    /// Whether the session still starts, and so nothing is told of it.
    held: bool,
}

impl Offered {
    fn new(events: Sender<Event>) -> Self {
        let offer = Offer {
            settings: None,
            roles: Vec::new(),
            seen: Vec::new(),
            held: true,
        };
        Self {
            offer: Arc::new(Mutex::new(offer)),
            events,
        }
    }

    fn get(&self) -> Vec<Setting> {
        let offer = self.offer.lock().unwrap_or_else(PoisonError::into_inner);
        offer.settings.clone().unwrap_or_default()
    }

    /// Waits for a model setting, which Kiro may tell of only after it has the session.
    async fn wait_for_models(&self) {
        let told = async {
            while !self.get().iter().any(|setting| setting.model) {
                smol::Timer::after(Duration::from_millis(50)).await;
            }
        };
        let late = async {
            smol::Timer::after(MODELS_WAIT).await;
        };
        smol::future::or(told, late).await;
    }

    fn roles(&self) -> Vec<String> {
        let offer = self.offer.lock().unwrap_or_else(PoisonError::into_inner);
        offer.roles.clone()
    }

    fn set(&self, options: Vec<SessionConfigOption>) {
        let mut offer = self.offer.lock().unwrap_or_else(PoisonError::into_inner);
        offer.roles = roles(&options);
        let settings = model_settings(options);
        for setting in &settings {
            match offer.seen.iter_mut().find(|s| s.id == setting.id) {
                Some(seen) => {
                    for choice in &setting.choices {
                        if !seen.offers(&choice.0) {
                            seen.choices.push(choice.clone());
                        }
                    }
                }
                None => offer.seen.push(setting.clone()),
            }
        }
        offer.settings = Some(settings);
        self.tell(&offer);
    }

    /// The names of the setting of `id` and of its `value`, as the picker showed them. The raw
    /// ones where the Agent never offered them.
    fn names(&self, id: &str, value: &str) -> (String, String) {
        let offer = self.offer.lock().unwrap_or_else(PoisonError::into_inner);
        let setting = offer.seen.iter().find(|s| s.id == id);
        let choice = setting.and_then(|s| s.choices.iter().find(|(v, _)| v == value));
        (
            setting.map_or_else(|| id.to_owned(), Setting::title),
            choice.map_or_else(|| value.to_owned(), |(_, name)| name.clone()),
        )
    }

    fn release(&self) {
        let mut offer = self.offer.lock().unwrap_or_else(PoisonError::into_inner);
        offer.held = false;
        self.tell(&offer);
    }

    /// Sent under the lock, so that no older settings are told after newer ones.
    fn tell(&self, offer: &Offer) {
        if let (false, Some(settings)) = (offer.held, &offer.settings) {
            let _ = self.events.try_send(Event::Settings(settings.clone()));
        }
    }
}

/// Sends `request`, and runs `then` on its response before any later message of the Agent is
/// handled.
async fn in_order<R: JsonRpcRequest>(
    connection: &ConnectionTo<Peer>,
    request: R,
    then: impl FnOnce(&R::Response) + Send + 'static,
) -> Result<R::Response, Error> {
    let (answer, answered) = channel::bounded(1);
    connection
        .prepare_request(request)
        .on_receiving_result(async move |result| {
            if let Ok(response) = &result {
                then(response);
            }
            let _ = answer.try_send(result);
            Ok(())
        })?;
    answered.recv().await.map_err(Error::into_internal_error)?
}

/// Asks the Agent for `value`, if it offers it at this moment.
async fn select(
    connection: &ConnectionTo<Peer>,
    session: &SessionId,
    offered: &Offered,
    id: &str,
    value: &str,
) -> Result<(), Error> {
    let settings = offered.get();
    let setting = settings
        .iter()
        .find(|s| s.id == id && s.choices.iter().any(|(v, _)| v == value));
    let Some(setting) = setting else {
        return Err(Error::invalid_params().data(tr(
            "This setting or value is no longer available.",
            "이 설정 또는 값은 더 이상 사용할 수 없습니다.",
        )));
    };
    let value = if setting.toggle {
        SessionConfigOptionValue::boolean(value == "true")
    } else {
        SessionConfigOptionValue::value_id(value.to_owned())
    };
    set_option(connection, session, offered, id, value).await
}

async fn set_option(
    connection: &ConnectionTo<Peer>,
    session: &SessionId,
    offered: &Offered,
    id: &str,
    value: SessionConfigOptionValue,
) -> Result<(), Error> {
    let request = SetSessionConfigOptionRequest::new(session.clone(), id.to_owned(), value);
    let offered = offered.clone();
    in_order(connection, request, move |response| {
        offered.set(response.config_options.clone());
    })
    .await?;
    Ok(())
}

/// Gives the session `role`, and says why it cannot have it, if it cannot.
async fn apply_role(
    connection: &ConnectionTo<Peer>,
    session: &SessionId,
    offered: &Offered,
    role: &str,
) -> Result<Result<(), String>, Error> {
    let roles = offered.roles();
    if roles.is_empty() {
        return Ok(Err(none_offered("Role")));
    }
    if !roles.iter().any(|offered| offered == role) {
        return Ok(Err(not_available("Role", role, &roles)));
    }
    let value = SessionConfigOptionValue::value_id(role.to_owned());
    match set_option(connection, session, offered, ROLE, value).await {
        Ok(()) => Ok(Ok(())),
        Err(error) if is_incoming_transport_closed(&error) => Err(error),
        Err(error) => Ok(Err(describe(&error))),
    }
}

/// Brings the session to the `wanted` settings, and returns those it does not hold in the end. One
/// setting can reset another, or offer what it lacked, so it goes on until nothing changes.
///
/// With a Role, each is asked for even if the Agent says it holds it: it does not say what the
/// Role set.
async fn apply_settings(
    connection: &ConnectionTo<Peer>,
    session: &SessionId,
    offered: &Offered,
    mut wanted: ModelDefaults,
    has_role: bool,
) -> Result<Vec<String>, Error> {
    let first = offered.get();
    wanted.sort_by_key(|(id, _)| !first.iter().any(|s| &s.id == id && s.model));
    let mut reasons = HashMap::new();
    for round in 0..=wanted.len() {
        let before = offered.get();
        for (id, value) in &wanted {
            let held = offered
                .get()
                .iter()
                .any(|s| &s.id == id && &s.current == value);
            if held && !(has_role && round == 0) {
                continue;
            }
            match select(connection, session, offered, id, value).await {
                Ok(()) => reasons.remove(id),
                Err(error) if is_incoming_transport_closed(&error) => return Err(error),
                Err(error) => reasons.insert(id.clone(), describe(&error)),
            };
        }
        if offered.get() == before {
            break;
        }
    }
    let held = values(&offered.get());
    wanted.retain(|setting| !held.contains(setting));
    Ok(wanted
        .into_iter()
        .map(|(id, value)| {
            let reason = reasons.remove(&id).unwrap_or_else(|| {
                tr(
                    "The Agent did not confirm this value.",
                    "Agent가 이 값을 확인하지 않았습니다.",
                )
                .to_owned()
            });
            let now = held.iter().find(|(held, _)| held == &id);
            let now = now.map_or_else(String::new, |(_, now)| {
                let now = offered.names(&id, now).1;
                tr(format!(" It is {now}."), format!(" 현재 값은 {now}입니다."))
            });
            let (setting, value) = offered.names(&id, &value);
            format!("{setting} = {value}. {reason}{now}")
        })
        .collect())
}

/// A Role that a reopened session cannot have, as a failed Agent Model Default is told.
fn role_failure(role: &str, why: &str) -> String {
    format!("{ROLE} = {role}. {why}")
}

fn none_offered(name: &str) -> String {
    tr(
        format!("This Agent offers no {name} to choose."),
        format!("이 Agent는 선택할 {name}을(를) 제공하지 않습니다."),
    )
}

fn not_available(name: &str, value: &str, values: &[String]) -> String {
    let values = values.join(", ");
    tr(
        format!("The {name} `{value}` is not available. Available: {values}"),
        format!("{name} `{value}`은(는) 사용할 수 없습니다. 가능한 값: {values}"),
    )
}

/// Puts `value` of the setting that `picks` in `wanted`, in place of any it had, if the Agent
/// offers it at this moment. `name` is what the user calls that setting.
fn choose(
    offered: &[Setting],
    name: &str,
    picks: fn(&Setting) -> bool,
    value: &str,
    wanted: &mut ModelDefaults,
) -> Result<(String, String), String> {
    let Some(setting) = offered.iter().find(|s| picks(s)) else {
        return Err(none_offered(name));
    };
    if !setting.choices.iter().any(|(v, _)| v == value) {
        let values: Vec<String> = setting.choices.iter().map(|(v, _)| v.clone()).collect();
        return Err(not_available(name, value, &values));
    }
    let chosen = (setting.id.clone(), value.to_owned());
    wanted.retain(|(id, _)| id != &chosen.0);
    wanted.push(chosen.clone());
    Ok(chosen)
}

/// [`apply_settings`] with `choices` in place of what `wanted` has of the same settings. Returns
/// the failures of that, and why the session does not hold the choices, if it does not.
async fn apply_choices(
    connection: &ConnectionTo<Peer>,
    session: &SessionId,
    offered: &Offered,
    mut wanted: ModelDefaults,
    choices: &Choices,
) -> Result<(Vec<String>, Result<(), String>), Error> {
    let mut chosen = Vec::new();
    // First, so that the settings after it win over those of the Role.
    let mut role_refused = None;
    if let Some(role) = &choices.role
        && let Err(why) = apply_role(connection, session, offered, role).await?
    {
        if choices.model.is_some() || choices.effort.is_some() {
            return Ok((Vec::new(), Err(why)));
        }
        // A reopened Role Child comes here, and is still to have its other settings.
        role_refused = Some((role_failure(role, &why), why));
    }
    if let Some(value) = &choices.model {
        let name = tr("model", "모델");
        match choose(&offered.get(), name, |s| s.model, value, &mut wanted) {
            Ok(choice) => chosen.push(choice),
            Err(why) => return Ok((Vec::new(), Err(why))),
        }
    }
    if let Some(value) = &choices.effort {
        // What the Agent offers of effort depends on the model, so that one is selected first.
        let settings = offered.get();
        let model = settings.iter().find(|s| s.model);
        let change = model.and_then(|model| {
            wanted
                .iter()
                .find(|(id, to)| id == &model.id && to != &model.current)
        });
        if let Some((id, to)) = change {
            match select(connection, session, offered, id, to).await {
                Err(error) if is_incoming_transport_closed(&error) => return Err(error),
                Err(error) if choices.model.is_some() => {
                    return Ok((Vec::new(), Err(describe(&error))));
                }
                // A default, which `apply_settings` reports.
                _ => {}
            }
        }
        let name = tr("effort", "추론 강도");
        match choose(&offered.get(), name, |s| s.effort, value, &mut wanted) {
            Ok(choice) => chosen.push(choice),
            Err(why) => return Ok((Vec::new(), Err(why))),
        }
    }
    let has_role = choices.role.is_some();
    if has_role {
        let _ = offered.events.try_send(Event::Asked(wanted.clone()));
    }
    let mut failures = apply_settings(connection, session, offered, wanted, has_role).await?;
    if let Some((failure, why)) = role_refused {
        failures.insert(0, failure);
        return Ok((failures, Err(why)));
    }
    let held = values(&offered.get());
    let checked = if chosen.iter().all(|choice| held.contains(choice)) {
        Ok(())
    } else {
        Err(failures.join("\n"))
    };
    Ok((failures, checked))
}

fn quota(pools: Vec<QuotaPool>) -> Event {
    Event::Quota(
        pools
            .into_iter()
            .flat_map(|p| {
                p.meters.into_iter().map(|m| Meter {
                    name: m.label.unwrap_or_else(|| m.meter_id.0.to_string()),
                    percent: m.used_percent,
                    reset: m.resets_at,
                })
            })
            .collect(),
    )
}

enum Operation {
    Prompt(Composed),
    Apply {
        client: u64,
        settings: ModelDefaults,
    },
    /// [`Connection::clear_defaults`] behind an apply.
    ClearDefaults {
        client: u64,
    },
}

/// How the ACP session comes to be, and the model settings to bring it to.
enum Startup {
    New(ModelDefaults, Choices),
    Resume {
        session: String,
        settings: ModelDefaults,
        /// Whether the history it replays is passed on, as ahi does not have it.
        recall: bool,
        /// The Role it had.
        role: Option<String>,
    },
}

/// The ends that the thread of a Connection holds.
struct Channels {
    prompts: Receiver<Operation>,
    cancels: Receiver<()>,
    events: Sender<Event>,
    permissions: Permissions,
    /// How many applies are not through yet.
    applying: Arc<AtomicUsize>,
    background: Background,
}

/// A running Agent. Dropping it kills the process.
pub struct Connection {
    prompts: Sender<Operation>,
    cancels: Sender<()>,
    /// The other end of `cancels`, to drop what a new prompt makes stale.
    stale_cancels: Receiver<()>,
    events: Sender<Event>,
    permissions: Permissions,
    applying: Arc<AtomicUsize>,
    /// Closing the channel stops the thread.
    running: Option<(Sender<()>, JoinHandle<()>)>,
}

impl Connection {
    /// Whether it takes no more prompts, as its Agent failed and another can load the session.
    pub(crate) fn is_closed(&self) -> bool {
        self.prompts.is_closed()
    }

    /// Its Reply, or why there is none, arrives as events. Whoever prompts records
    /// [`Event::Prompted`] before it takes any of them, as an Agent can fail at once.
    pub fn prompt(&self, prompt: Composed) {
        while self.stale_cancels.try_recv().is_ok() {}
        let _ = self.prompts.try_send(Operation::Prompt(prompt));
    }
    /// Brings the session to `settings`, the model first, once no turn is open.
    /// [`Event::Applied`] ends it.
    pub fn apply(&self, client: u64, settings: ModelDefaults) {
        self.applying.fetch_add(1, Ordering::SeqCst);
        // Sent first, so that it comes before what the apply comes to.
        let _ = self.events.try_send(Event::Applying);
        let _ = self.prompts.try_send(Operation::Apply { client, settings });
    }

    /// Has [`Event::ClearRequested`] follow the applies before it. Without any it follows at once,
    /// and does not wait for a turn to end.
    pub(crate) fn clear_defaults(&self, client: u64) {
        let queued = self.applying.load(Ordering::SeqCst) > 0
            && self
                .prompts
                .try_send(Operation::ClearDefaults { client })
                .is_ok();
        if !queued {
            let _ = self.events.try_send(Event::ClearRequested { client });
        }
    }

    /// Gives the Agent the user's choice for the request of `id`. Nothing happens if it no longer
    /// waits.
    pub fn answer(&self, id: u64, choice: String) {
        let Some(responder) = lock(&self.permissions).responders.remove(&id) else {
            return;
        };
        // Sent first, so that it comes before what the Agent does with it.
        let _ = self.events.try_send(Event::PermissionClosed {
            id,
            outcome: Outcome::Chosen(choice.clone()),
        });
        let chosen = RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(choice));
        // Fails only once the Agent is gone, which its Session reports.
        let _ = responder.respond(RequestPermissionResponse::new(chosen));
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
/// failure to start is an event too. With any `choices`, [`Event::ChoicesChecked`] follows.
pub fn connect(
    agent: &Agent,
    directory: &Path,
    id: &str,
    defaults: ModelDefaults,
    choices: Choices,
) -> (Connection, Receiver<Event>) {
    spawn(agent, directory, id, Startup::New(defaults, choices))
}

/// Starts `agent` with the session it knows as `session`, for the Session that `id` names. The
/// history it replays is not passed on: whoever resumes has it already. The session is brought back
/// to `role` and `settings`.
pub fn resume(
    agent: &Agent,
    directory: &Path,
    id: &str,
    session: &str,
    settings: ModelDefaults,
    role: Option<String>,
) -> (Connection, Receiver<Event>) {
    let startup = Startup::Resume {
        session: session.to_owned(),
        settings,
        recall: false,
        role,
    };
    spawn(agent, directory, id, startup)
}

/// As [`resume`], for a session whose history ahi does not have: it is passed on, and then
/// [`Event::Loaded`]. The session keeps its own settings, but for those in `settings`.
pub fn load(
    agent: &Agent,
    directory: &Path,
    id: &str,
    session: &str,
    settings: ModelDefaults,
) -> (Connection, Receiver<Event>) {
    let startup = Startup::Resume {
        session: session.to_owned(),
        settings,
        recall: true,
        // One that ahi does not have has none.
        role: None,
    };
    spawn(agent, directory, id, startup)
}

/// How long an Agent has to list its sessions.
const LIST_SESSIONS_WAIT: Duration = Duration::from_secs(60);

/// A session as the Agent lists it.
#[derive(Clone, Debug)]
pub struct Listed {
    pub id: String,
    pub title: Option<String>,
    /// ISO 8601, of its last activity.
    pub updated: Option<String>,
}

/// The sessions that `agent` has of `directory`, by a process of its own, or why not. None for one
/// that cannot list its sessions, or cannot load them again.
pub fn list(agent: &Agent, directory: &Path) -> Receiver<Result<Vec<Listed>, String>> {
    let (answer, answered) = channel::bounded(1);
    let mut process = process_of(agent);
    if let Some(path) = path_with_cli() {
        process = process.env("PATH", path);
    }
    let process = AcpAgent::new(process);
    let directory = directory.to_owned();
    thread::spawn(move || {
        let listed = Client.v1().name("ahi").connect_with(
            process,
            async |connection: ConnectionTo<Peer>| {
                let request = InitializeRequest::new(ProtocolVersion::V1);
                let initialized = connection.send_request(request).block_task().await?;
                let capabilities = initialized.agent_capabilities;
                let lists = capabilities.session_capabilities.list.is_some();
                if !lists || !capabilities.load_session {
                    return Ok(Vec::new());
                }
                let mut listed = Vec::new();
                let mut cursors = HashSet::new();
                let mut cursor = None;
                loop {
                    let request = ListSessionsRequest::new()
                        .cwd(directory.clone())
                        .cursor(cursor);
                    let page = connection.send_request(request).block_task().await?;
                    listed.extend(page.sessions.into_iter().map(|session| Listed {
                        id: session.session_id.to_string(),
                        title: session.title,
                        updated: session.updated_at,
                    }));
                    // One that repeats would never end.
                    match page.next_cursor {
                        Some(next) if cursors.insert(next.clone()) => cursor = Some(next),
                        _ => return Ok(listed),
                    }
                }
            },
        );
        let late = async {
            smol::Timer::after(LIST_SESSIONS_WAIT).await;
            let why = tr("the Agent did not answer", "Agent가 응답하지 않습니다");
            Err(Error::internal_error().data(why))
        };
        let listed = smol::block_on(smol::future::or(listed, late));
        let _ = answer.try_send(listed.map_err(|error| describe(&error)));
    });
    answered
}

/// The process to start for `agent`. On Windows it is an `ahi-cli` that runs the Agent in a job of
/// its own: killing it, which is how an Agent ends there, ends all that the Agent started.
fn process_of(agent: &Agent) -> AcpAgentConfig {
    // Not beside a test of a Connection alone, which has no `ahi-cli`.
    #[cfg(windows)]
    if let Some(cli) = cli::program().ok().filter(|cli| cli.is_file()) {
        let server = std::process::id().to_string();
        let job = [cli::JOB.to_owned(), server, agent.command.clone()];
        return AcpAgentConfig::new(cli).args(job.into_iter().chain(agent.args.clone()));
    }
    AcpAgentConfig::new(&agent.command).args(agent.args.clone())
}

fn spawn(
    agent: &Agent,
    directory: &Path,
    id: &str,
    startup: Startup,
) -> (Connection, Receiver<Event>) {
    let (prompts, queued) = channel::unbounded();
    let (events, received) = channel::unbounded();
    let (cancels, cancelled) = channel::unbounded();
    let stale_cancels = cancelled.clone();
    let (stop, stopped) = channel::bounded::<()>(1);
    // So that what the Agent runs in its shell knows its Session.
    let mut process = process_of(agent).env(mcp::SESSION, id);
    if let Some(path) = path_with_cli() {
        process = process.env("PATH", path);
    }
    let process = AcpAgent::new(process);
    let directory = directory.to_owned();
    let servers = mcp_servers(id);
    let permissions = Permissions::default();
    let applying = Arc::new(AtomicUsize::new(0));
    let channels = Channels {
        prompts: queued,
        cancels: cancelled,
        events: events.clone(),
        permissions: permissions.clone(),
        applying: applying.clone(),
        background: Background {
            work: Arc::default(),
            events: events.clone(),
        },
    };
    let agent = agent.clone();
    let thread = thread::spawn(move || {
        let work = async {
            // Whether the Agent can load its session. `None` until it has one.
            let mut loads = None;
            let outcome = run(
                &agent,
                process,
                (directory, servers, startup),
                &channels,
                &mut loads,
            );
            let Err(error) = outcome.await else {
                return;
            };
            // An Agent that never had a session is not set up.
            let need = need(&error).or(loads.is_none().then_some(Need::Setup));
            // Closed before the report, so that whoever reads it sees that it is.
            if loads != Some(false) {
                channels.prompts.close();
            }
            report(&channels.events, &agent, describe(&error), need);
            // Its work ended with it. Told after why, so that who waits for that work gets both.
            channels.background.update(Work::end);
            // No other Agent can go on with its session, so each prompt fails the same way.
            while loads == Some(false)
                && let Ok(operation) = channels.prompts.recv().await
            {
                match operation {
                    Operation::ClearDefaults { client } => {
                        let event = Event::ClearRequested { client };
                        let _ = channels.events.try_send(event);
                    }
                    _ => report(&channels.events, &agent, describe(&error), need),
                }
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
        permissions,
        applying,
        running: Some((stop, thread)),
    };
    (connection, received)
}

async fn run(
    agent: &Agent,
    process: AcpAgent,
    (directory, servers, startup): (PathBuf, Vec<McpServer>, Startup),
    channels: &Channels,
    session_loads: &mut Option<bool>,
) -> Result<(), Error> {
    let Channels {
        prompts,
        cancels,
        events,
        permissions,
        applying,
        background,
    } = channels;
    // The names of the skills, from each list of commands.
    let (listed, lists) = channel::unbounded();
    // Set while a loaded session replays its history.
    let replaying = Arc::new(AtomicBool::new(false));
    // Set while a history that ahi has not read replays.
    let recalling = Arc::new(AtomicBool::new(false));
    let active = Arc::new(std::sync::OnceLock::<SessionId>::new());
    if let Startup::Resume { session: id, .. } = &startup {
        let _ = active.set(SessionId::new(id.clone()));
    }
    let offered = Offered::new(events.clone());
    // Whether the Agent is Kiro, which it says in its answer to `initialize`.
    let of_kiro = Arc::new(AtomicBool::new(false));
    Client
        .v1()
        .name("ahi")
        .on_receive_notification(
            {
                let events = events.clone();
                async move |update: QuotaStatusUpdateNotification, _| {
                    let _ = events.try_send(quota(update.pools));
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_notification(
            {
                let events = events.clone();
                let replaying = replaying.clone();
                let recalling = recalling.clone();
                let active = active.clone();
                let offered = offered.clone();
                let background = background.clone();
                let of_kiro = of_kiro.clone();
                // Kiro tells of these two apart, and an `Event::Usage` takes the place of both.
                let (mut context, mut cost) = (None, None);
                async move |notification: SessionNotification, _| {
                    if active
                        .get()
                        .is_some_and(|id| id != &notification.session_id)
                        && matches!(
                            notification.update,
                            SessionUpdate::UsageUpdate(_)
                                | SessionUpdate::TokenUsage(_)
                                | SessionUpdate::ConfigOptionUpdate(_)
                                | SessionUpdate::SessionInfoUpdate(_)
                        )
                    {
                        return Ok(());
                    }
                    // Current settings and usage may arrive during replay.
                    if replaying.load(Ordering::Relaxed)
                        && !matches!(
                            notification.update,
                            SessionUpdate::AvailableCommandsUpdate(_)
                                | SessionUpdate::ConfigOptionUpdate(_)
                                | SessionUpdate::UsageUpdate(_)
                                | SessionUpdate::SessionInfoUpdate(_)
                        )
                    {
                        return Ok(());
                    }
                    let event = match notification.update {
                        SessionUpdate::UserMessageChunk(chunk)
                            if recalling.load(Ordering::Relaxed) =>
                        {
                            match chunk.content {
                                ContentBlock::Text(text) => Some(Event::Recalled(text.text.into())),
                                ContentBlock::Image(image) => recalled_image(&image.data),
                                _ => None,
                            }
                        }
                        SessionUpdate::ConfigOptionUpdate(u) => {
                            offered.set(u.config_options);
                            None
                        }
                        SessionUpdate::TokenUsage(u) => {
                            let t = u.usage;
                            Some(Event::CallTokens(Tokens {
                                total: t.total_tokens,
                                input: t.input_tokens,
                                output: t.output_tokens,
                            }))
                        }
                        SessionUpdate::UsageUpdate(u) => {
                            match u.cumulative_usage {
                                MaybeUndefined::Value(c) => {
                                    let t = c.usage;
                                    let _ = events.try_send(Event::Tokens(Some(Tokens {
                                        total: t.total_tokens,
                                        input: t.input_tokens,
                                        output: t.output_tokens,
                                    })));
                                }
                                MaybeUndefined::Null => {
                                    let _ = events.try_send(Event::Tokens(None));
                                }
                                _ => {}
                            }
                            Some(Event::Usage {
                                context: (u.size > 0)
                                    .then(|| 100.0 * u.used as f64 / u.size as f64),
                                cost: u.cost.map(|c| format!("{} {}", c.amount, c.currency)),
                            })
                        }
                        SessionUpdate::SessionInfoUpdate(update)
                            if of_kiro.load(Ordering::Relaxed) =>
                        {
                            let told = of_kiro_in(update.meta.as_ref());
                            told.and_then(kiro::told).map(|told| {
                                match told {
                                    kiro::Told::Context(percent) => context = Some(percent),
                                    kiro::Told::Cost(total) => cost = Some(total),
                                }
                                Event::Usage {
                                    context,
                                    cost: cost.clone(),
                                }
                            })
                        }
                        SessionUpdate::AgentMessageChunk(chunk) => match chunk.content {
                            ContentBlock::Text(text) => Some(Event::ReplyChunk(text.text)),
                            _ => None,
                        },
                        SessionUpdate::AgentThoughtChunk(chunk) => match chunk.content {
                            ContentBlock::Text(text) => Some(Event::ThoughtChunk(text.text)),
                            _ => None,
                        },
                        SessionUpdate::AvailableCommandsUpdate(update) => {
                            let mut commands: Vec<Command> = update
                                .available_commands
                                .into_iter()
                                .filter(|command| {
                                    !(of_kiro.load(Ordering::Relaxed) && runs_agent_of_ahi(command))
                                })
                                .map(|command| Command {
                                    name: command.name,
                                    description: command.description,
                                })
                                .collect();
                            // Sent first, so that whoever has the commands can run them.
                            let _ = listed.try_send(name_skills(&mut commands));
                            Some(Event::Commands(commands))
                        }
                        SessionUpdate::ToolCall(call) => Some(Event::ToolCalled(ToolCall {
                            id: call.tool_call_id.to_string(),
                            title: call.title,
                            kind: tool_kind(call.kind),
                            status: tool_status(call.status),
                            content: tool_content(call.content),
                        })),
                        SessionUpdate::ToolCallUpdate(update) => {
                            Some(Event::ToolCallUpdated(tool_call_update(update)))
                        }
                        _ => None,
                    };
                    if let Some(event) = event {
                        background.pass(event);
                    }
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_notification(
            {
                let background = background.clone();
                async move |notification: SdkNotification, _| {
                    background.update(|work| work.sdk(notification.message));
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            {
                let events = events.clone();
                let permissions = permissions.clone();
                async move |request: RequestPermissionRequest, responder, _| {
                    let mut waiting = lock(&permissions);
                    if waiting.cancelled {
                        return responder.respond(RequestPermissionResponse::new(
                            RequestPermissionOutcome::Cancelled,
                        ));
                    }
                    waiting.asked += 1;
                    let id = waiting.asked;
                    waiting.responders.insert(id, responder);
                    let _ = events.try_send(Event::PermissionRequested(PermissionRequest {
                        id,
                        tool_call: tool_call_update(request.tool_call),
                        choices: request
                            .options
                            .into_iter()
                            .filter_map(|option| {
                                Some(Choice {
                                    id: option.option_id.to_string(),
                                    name: option.name,
                                    kind: choice_kind(option.kind)?,
                                })
                            })
                            .collect(),
                    }));
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(process, async |connection: ConnectionTo<Peer>| {
            let initialized = connection
                .send_request(
                    InitializeRequest::new(ProtocolVersion::V1).client_capabilities(
                        ClientCapabilities::new().session(
                            ClientSessionCapabilities::new()
                                .config_options(
                                    SessionConfigOptionsCapabilities::new()
                                        .boolean(BooleanConfigOptionCapabilities::new()),
                                )
                                .token_usage(TokenUsageCapabilities::new()),
                        ),
                    ),
                )
                .block_task()
                .await?;
            let kiro_here = of_kiro_in(initialized.agent_capabilities.meta.as_ref()).is_some();
            let takes_images = initialized.agent_capabilities.prompt_capabilities.image;
            let _ = events.try_send(Event::TakesImages(takes_images));
            let loads = initialized.agent_capabilities.load_session;
            let session_capabilities = initialized.agent_capabilities.session_capabilities;
            let name = initialized
                .agent_info
                .as_ref()
                .map(|info| info.name.as_str());
            // Codex gets them here instead, after the developer instructions of its user.
            let system_prompt = (session_capabilities.system_prompt.is_some()
                && name == Some(CODEX))
            .then(|| SystemPrompt::new(vec![mcp::instructions().into()]));
            of_kiro.store(kiro_here, Ordering::Relaxed);
            // The file of the agent that Kiro is to run, which takes the place of the MCP server.
            let agent_file = match kiro_here.then(kiro::write_agent).transpose() {
                Ok(file) => file,
                Err(why) => return Err(unfit(session_loads, why)),
            };
            let servers = if kiro_here { Vec::new() } else { servers };
            let meta = claude_code_meta(name, &directory);
            background.lock().codex = name == Some(CODEX);
            // `role` is that of a resumed session. That of a new one is among its `choices`.
            let (session, options, wanted, choices, role) = match startup {
                Startup::New(wanted, choices) => {
                    let meta = if kiro_here { Some(kiro_meta()) } else { meta };
                    let request = NewSessionRequest::new(directory.clone())
                        .mcp_servers(servers)
                        .system_prompt(system_prompt)
                        .meta(meta);
                    let offered = offered.clone();
                    let result = in_order(&connection, request, move |response| {
                        if let Some(options) = &response.config_options {
                            offered.set(options.clone());
                        }
                    })
                    .await?;
                    let options = result.config_options.unwrap_or_default();
                    (result.session_id, options, wanted, choices, None)
                }
                Startup::Resume {
                    session: id,
                    settings: wanted,
                    recall,
                    role,
                } => {
                    // It was set up well enough to have had the session.
                    *session_loads = Some(true);
                    replaying.store(!recall, Ordering::Relaxed);
                    recalling.store(recall, Ordering::Relaxed);
                    let id = SessionId::new(id);
                    let request = LoadSessionRequest::new(id.clone(), directory.clone())
                        .mcp_servers(servers)
                        .system_prompt(system_prompt)
                        .meta(meta);
                    let told = offered.clone();
                    let loaded = in_order(&connection, request, move |response| {
                        if let Some(options) = &response.config_options {
                            told.set(options.clone());
                        }
                    })
                    .await?;
                    let mut options = loaded.config_options.unwrap_or_default();
                    replaying.store(false, Ordering::Relaxed);
                    if recalling.swap(false, Ordering::Relaxed) {
                        let _ = events.try_send(Event::Loaded);
                    }
                    // A session has the mode that it had last, which may not be that of ahi.
                    if kiro_here {
                        let value = SessionConfigOptionValue::value_id(kiro::AGENT);
                        let request = SetSessionConfigOptionRequest::new(id.clone(), MODE, value);
                        let told = offered.clone();
                        let set = in_order(&connection, request, move |response| {
                            told.set(response.config_options.clone());
                        })
                        .await?;
                        options = set.config_options;
                    }
                    (id, options, wanted, Choices::default(), role)
                }
            };
            // Before any prompt, and before the model settings, which the mode can change.
            if let Some(file) = &agent_file
                && let Some(why) = kiro_refusal(file, &directory, &options)
            {
                return Err(unfit(session_loads, why));
            }
            // With a Role, what the Agent says it holds need not be what runs.
            let has_role = role.is_some() || choices.role.is_some();
            let _ = active.set(session.clone());
            *session_loads = Some(loads);
            let _ = events.try_send(Event::Started(AcpSession {
                id: session.to_string(),
                loads,
                unread: false,
            }));
            let picks = choices.model.is_some() || choices.effort.is_some();
            if kiro_here && (picks || !wanted.is_empty()) {
                offered.wait_for_models().await;
            }
            if choices != Choices::default() {
                let (failures, checked) =
                    apply_choices(&connection, &session, &offered, wanted, &choices).await?;
                offered.release();
                let _ = events.try_send(Event::DefaultsFailed(failures));
                let _ = events.try_send(Event::ChoicesChecked(checked));
            } else if wanted.is_empty() && role.is_none() {
                offered.release();
            } else {
                let mut refused = None;
                if let Some(role) = &role {
                    let applied = apply_role(&connection, &session, &offered, role).await?;
                    refused = applied.err().map(|why| role_failure(role, &why));
                }
                let mut failures =
                    apply_settings(&connection, &session, &offered, wanted, has_role).await?;
                offered.release();
                failures.splice(0..0, refused);
                let _ = events.try_send(Event::DefaultsFailed(failures));
            }
            let _ = events.try_send(Event::Ready);
            if initialized.agent_capabilities.quota.is_some() {
                let agent = connection.clone();
                let events = events.clone();
                connection.spawn(async move {
                    if let Ok(q) = agent
                        .send_request(QuotaStatusRequest::new())
                        .block_task()
                        .await
                    {
                        let _ = events.try_send(quota(q.pools));
                    }
                    Ok(())
                })?;
            }
            if kiro_here {
                ask_account(&connection, events)?;
            }
            let mut skills = Skills {
                lists,
                sent: HashMap::new(),
                first: true,
            };
            loop {
                let prompt = async { Ok::<_, Error>(prompts.recv().await.ok()) };
                // An Agent that exits between turns, with status 0, would otherwise go unnoticed.
                let exit = async {
                    connection.incoming_closed().await;
                    // Stdout closes before the exit is seen. A failed exit ends the connection
                    // meanwhile, with its status and what the Agent wrote to stderr.
                    smol::Timer::after(EXIT_WAIT).await;
                    Err(Error::internal_error().data(exited()))
                };
                let Some(text) = smol::future::or(prompt, exit).await? else {
                    return Ok(());
                };
                let content = match text {
                    Operation::Prompt(prompt) => content(&mut skills, prompt).await,
                    Operation::Apply { client, settings } => {
                        let mut asked = settings.clone();
                        let failures =
                            apply_settings(&connection, &session, &offered, settings, has_role)
                                .await?;
                        if has_role {
                            // One that the Agent already reported is no change, and is stored too.
                            let held = values(&offered.get());
                            asked.retain(|setting| held.contains(setting));
                            let _ = events.try_send(Event::Asked(asked));
                        }
                        let _ = events.try_send(Event::Applied { client, failures });
                        // After what it came to is sent, for `clear_defaults` to follow it.
                        applying.fetch_sub(1, Ordering::SeqCst);
                        continue;
                    }
                    Operation::ClearDefaults { client } => {
                        let _ = events.try_send(Event::ClearRequested { client });
                        continue;
                    }
                };
                // Those of an earlier turn that failed, or of a replayed history.
                background.lock().commands.clear();
                let turn = connection
                    .send_request(PromptRequest::new(session.clone(), content))
                    .block_task();
                // Sent after the prompt, so that a cancel made while the Agent started counts.
                let cancel = async {
                    while cancels.recv().await.is_ok() {
                        connection.send_notification(CancelNotification::new(session.clone()))?;
                        cancel_permissions(permissions, events);
                    }
                    smol::future::pending().await
                };
                let outcome = smol::future::or(turn, cancel).await;
                let cancelled = {
                    let mut waiting = lock(permissions);
                    // A turn that ended without waiting for its answers takes none.
                    waiting.responders.clear();
                    std::mem::take(&mut waiting.cancelled)
                };
                // Returned, it becomes the exit status of an Agent that failed.
                let outcome = match outcome {
                    Err(error) if is_incoming_transport_closed(&error) => return Err(error),
                    outcome => outcome,
                };
                // Its commands go on, however the turn ended. Told before the end, so that no wait
                // sees the work over in between.
                background.update(|work| work.left.extend(work.commands.drain()));
                match outcome {
                    Ok(response) => {
                        let stopped = cancelled || response.stop_reason == StopReason::Cancelled;
                        let _ = events.try_send(if stopped {
                            Event::TurnCancelled
                        } else {
                            Event::TurnEnded
                        });
                    }
                    Err(error) => report(events, agent, describe(&error), need(&error)),
                }
                if kiro_here {
                    ask_account(&connection, events)?;
                }
            }
        })
        .await
}

/// Asks Kiro for the usage of the account, which nothing waits for. One that it cannot tell
/// changes nothing.
fn ask_account(connection: &ConnectionTo<Peer>, events: &Sender<Event>) -> Result<(), Error> {
    let request = UntypedMessage::new(kiro::ACCOUNT_USAGE, serde_json::json!({}))?;
    let (agent, events) = (connection.clone(), events.clone());
    connection.spawn(async move {
        let answer = agent.send_request(request).block_task().await;
        if let Some(meters) = answer.ok().and_then(kiro::account) {
            let _ = events.try_send(Event::Quota(meters));
        }
        Ok(())
    })
}

/// The blocks of `prompt`: its text, unless images are all it has, and then those.
async fn content(skills: &mut Skills, prompt: Composed) -> Vec<ContentBlock> {
    let mut content = Vec::new();
    if !prompt.text.is_empty() || prompt.images.is_empty() {
        content.push(skills.as_sent(prompt.text).await.into());
    }
    content.extend(prompt.images.into_iter().map(|picture| {
        let data = STANDARD.encode(picture.data);
        ContentBlock::Image(ImageContent::new(data, picture.mime.mime()))
    }));
    content
}

/// The event of an image in a replayed history. `None` for one that ahi cannot show.
fn recalled_image(base64: &str) -> Option<Event> {
    let data = STANDARD.decode(base64).ok()?;
    let mime = ImageKind::of(&data)?;
    Some(Event::RecalledImage(Picture { mime, data }))
}

/// Takes the `$` off the name of each skill, as `codex-acp` lists them, unless another command
/// has the name without it. Returns the name the Agent takes by the name each skill now has.
fn name_skills(commands: &mut [Command]) -> HashMap<String, String> {
    let taken: HashSet<String> = commands
        .iter()
        .map(|command| command.name.clone())
        .collect();
    let mut skills = HashMap::new();
    for command in commands {
        let Some(name) = command.name.strip_prefix('$') else {
            continue;
        };
        let sent = command.name.clone();
        if !taken.contains(name) {
            command.name = name.to_owned();
        }
        skills.insert(command.name.clone(), sent);
    }
    skills
}

/// The skills of an Agent, as its lists of commands name them.
struct Skills {
    /// What [`name_skills`] returned for each list.
    lists: Receiver<HashMap<String, String>>,
    /// That of the last list taken.
    sent: HashMap<String, String>,
    /// Whether no prompt was sent yet.
    first: bool,
}

impl Skills {
    /// The prompt `text` as the Agent takes it: one that runs a skill, or delivers a letter that
    /// does, names it by its own name.
    async fn as_sent(&mut self, text: String) -> String {
        let Split {
            head,
            text: body,
            tail,
        } = Letter::split(&text);
        let command = body.strip_prefix('/');
        // The first prompt may be here before the commands it names one of.
        if std::mem::take(&mut self.first) && command.is_some() && self.lists.is_empty() {
            let list = async { self.lists.recv().await.ok() };
            let late = async {
                smol::Timer::after(LIST_WAIT).await;
                None
            };
            if let Some(list) = smol::future::or(list, late).await {
                self.sent = list;
            }
        }
        while let Ok(list) = self.lists.try_recv() {
            self.sent = list;
        }
        let Some(rest) = command else {
            return text;
        };
        let (name, rest) = rest.split_at(rest.find(char::is_whitespace).unwrap_or(rest.len()));
        match self.sent.get(name) {
            Some(sent) => format!("{head}{sent}{rest}{tail}"),
            None => text,
        }
    }
}

/// ACP has a cancelled turn answer all that it asked with `Cancelled`.
fn cancel_permissions(permissions: &Permissions, events: &Sender<Event>) {
    let mut waiting = lock(permissions);
    waiting.cancelled = true;
    for (id, responder) in waiting.responders.drain() {
        let _ = events.try_send(Event::PermissionClosed {
            id,
            outcome: Outcome::Cancelled,
        });
        // Fails only once the Agent is gone, which its Session reports.
        let _ = responder.respond(RequestPermissionResponse::new(
            RequestPermissionOutcome::Cancelled,
        ));
    }
}

fn choice_kind(kind: PermissionOptionKind) -> Option<ChoiceKind> {
    match kind {
        PermissionOptionKind::AllowOnce => Some(ChoiceKind::AllowOnce),
        PermissionOptionKind::AllowAlways => Some(ChoiceKind::AllowAlways),
        PermissionOptionKind::RejectOnce => Some(ChoiceKind::RejectOnce),
        PermissionOptionKind::RejectAlways => Some(ChoiceKind::RejectAlways),
        // A kind that ahi does not know is not offered, as it cannot say what it does.
        _ => None,
    }
}

fn tool_call_update(update: AcpToolCallUpdate) -> ToolCallUpdate {
    ToolCallUpdate {
        id: update.tool_call_id.to_string(),
        title: update.fields.title,
        kind: update.fields.kind.map(tool_kind),
        status: update.fields.status.map(tool_status),
        content: update.fields.content.map(tool_content),
    }
}

/// Whether there is a program to start `agent` with.
pub fn has_program(agent: &Agent) -> bool {
    let path = path_with_cli().map(Into::into);
    let path = path.or_else(|| std::env::var_os("PATH"));
    search_path::finds(&agent.command, &path.unwrap_or_default())
}

/// The `PATH` of this process, with the directory of `ahi-cli` last, so that an Agent finds it
/// wherever it was installed and keeps finding its own programs first.
fn path_with_cli() -> Option<String> {
    let program = cli::program().ok()?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    #[cfg(windows)]
    let path = crate::search_path::with_installed(path);
    let paths = std::env::split_paths(&path).chain([program.parent()?.to_owned()]);
    std::env::join_paths(paths).ok()?.into_string().ok()
}

/// What an Agent is to run for the Session `id`: the MCP mode of `ahi-cli`. Empty when the
/// system cannot say where that is, and the Agent then does without it.
fn mcp_servers(id: &str) -> Vec<McpServer> {
    cli::program()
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

/// Why a session of Kiro cannot go on as it is. The Agent is installed, and the next prompt starts
/// one anew, which is what it would not be after [`Need::Setup`] or with `session_loads` unset.
fn unfit(session_loads: &mut Option<bool>, why: String) -> Error {
    *session_loads = Some(true);
    Error::internal_error().data(why)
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

fn exited() -> String {
    tr(
        "The Agent process exited.",
        "Agent 프로세스가 종료됐습니다.",
    )
    .to_owned()
}

/// The error without the JSON around it.
fn describe(error: &Error) -> String {
    if is_incoming_transport_closed(error) {
        return exited();
    }
    match error.data.as_ref().and_then(|data| data.as_str()) {
        Some(data) => data.to_owned(),
        None => error.message.clone(),
    }
}
