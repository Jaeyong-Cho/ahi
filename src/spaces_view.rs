//! Below the title bar: the sidebar of Spaces and Sessions, and the Session that it selected.
//! The Server owns them; this holds a copy of what it has, and asks it to change them.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::process::Command;

use ahi::client::{self, Client, Mismatch};
use ahi::config::{self, Config};
use ahi::conversation::Status;
use ahi::language::tr;
use ahi::protocol::{Request, Snapshot, VERSION};
use ahi::registry::{Change, Registry, Session, SessionId, Space, space_name};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use smol::channel::{self, Receiver, Sender};

use crate::session_view::SessionView;
use crate::update_button::{restart, warning};

/// The machine of a Server that is not this one.
struct Remote {
    host: String,
    /// Where the user types the directory of a new Space, as no folder picker shows those of
    /// another machine.
    path: Entity<InputState>,
}

pub struct SpacesView {
    /// `None` when the Server is that of this computer.
    remote: Option<Remote>,
    /// The window's copy of what the Server holds.
    registry: Entity<Registry>,
    /// To the Server.
    requests: Sender<Request>,
    /// The names of those that the Server has. A new Session starts the first one.
    agents: Vec<String>,
    /// What went wrong that belongs to no Session.
    problems: Vec<String>,
    /// The Server, when it is of another version and so was not attached to.
    mismatch: Option<Mismatch>,
    /// Until the Server has answered, or has not.
    connecting: bool,
    views: HashMap<SessionId, Entity<SessionView>>,
    selected: Option<SessionId>,
    _subscription: Subscription,
}

impl SpacesView {
    /// Attaches to the Server, of `host` if there is one, and shows the Space of the current
    /// directory.
    pub fn new(
        config: Config,
        host: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let problems: Vec<String> = config
            .problems
            .into_iter()
            .map(|problem| format!("config.toml: {problem}"))
            .collect();
        let registry = cx.new(|_| Registry::default());
        let subscription = cx.observe(&registry, |_, _, cx| cx.notify());
        let (view, handle) = (cx.weak_entity(), window.window_handle());
        cx.on_system_notification_response(move |response, cx| {
            cx.activate(true);
            // Fails only once the window is gone.
            let _ = handle.update(cx, |_, window, cx| {
                window.activate_window();
                let _ = view.update(cx, |this, cx| {
                    let spaces = this.registry.read(cx).spaces();
                    let mut sessions = spaces.iter().flat_map(|space| &space.sessions);
                    let tagged = sessions.find(|s| s.id.to_string() == *response.tag);
                    if let Some(id) = tagged.map(|session| session.id) {
                        this.select(id, window, cx);
                    }
                });
            });
        });
        let remote = host.map(|host| {
            let path = cx.new(|cx| InputState::new(window, cx));
            cx.subscribe(&path, |this, path, event, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let typed = path.read(cx).value();
                    let directory = PathBuf::from(typed.trim());
                    if !directory.as_os_str().is_empty() {
                        this.send(Request::AddSpace { directory });
                    }
                }
            })
            .detach();
            Remote { host, path }
        });
        let this = Self {
            remote,
            registry,
            // Nobody takes from it, until the Server is there.
            requests: channel::unbounded().0,
            agents: Vec::new(),
            problems,
            mismatch: None,
            connecting: true,
            views: HashMap::new(),
            selected: None,
            _subscription: subscription,
        };
        this.attach(window, cx);
        this
    }

    /// Reaches the Server without holding up the window, as `ssh` may take long.
    fn attach(&self, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.host().map(str::to_owned);
        let connected = cx.background_spawn(async move { connect(host.as_deref()) });
        cx.spawn_in(window, async move |this, cx| {
            let connected = connected.await;
            // Fails only once the window is gone.
            let _ = this.update_in(cx, |this, window, cx| this.attached(connected, window, cx));
        })
        .detach();
    }

    fn attached(
        &mut self,
        connected: io::Result<(Client, Snapshot)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.connecting = false;
        cx.notify();
        match connected {
            Ok((client, snapshot)) => {
                self.requests = client.requests();
                self.agents = snapshot.agents;
                // Those of the same `config.toml` are there already.
                for problem in snapshot.problems {
                    self.report(problem, cx);
                }
                let host = self.host().map(str::to_owned);
                listen(client.messages(), self.requests.clone(), host, window, cx);
                close_on_quit(client, cx);
                self.registry.update(cx, |registry, cx| {
                    *registry = Registry::mirror(snapshot.spaces);
                    cx.notify();
                });
            }
            Err(error) => match error.get_ref().and_then(|e| e.downcast_ref::<Mismatch>()) {
                Some(found) => self.mismatch = Some(found.clone()),
                None => self.problems.push(tr(
                    format!("Could not reach the Server: {error}"),
                    format!("Server에 연결할 수 없습니다: {error}"),
                )),
            },
        }
        // The current directory is one of this computer.
        match self.remote.is_none().then(std::env::current_dir) {
            // An app opened from Finder runs in `/`, which is no project.
            Some(Ok(directory)) if directory.parent().is_some() => {
                self.add_space(directory, window, cx)
            }
            Some(Err(error)) => self.problems.push(error.to_string()),
            _ => {
                if let Some(id) = self.registry.read(cx).latest() {
                    self.select(id, window, cx);
                }
            }
        }
    }

    /// The machine of the Server, unless it is this one.
    pub fn host(&self) -> Option<&str> {
        self.remote.as_ref().map(|remote| remote.host.as_str())
    }

    /// How many Sessions a restart of the app would stop: those with a turn open in the Server of
    /// this computer, attached to or not.
    pub fn working(&self, cx: &App) -> usize {
        if self.remote.is_some() {
            return 0;
        }
        match &self.mismatch {
            Some(mismatch) => mismatch.working,
            None => self.registry.read(cx).working(),
        }
    }

    /// The offer to restart a Server of another version. That of another machine is only named,
    /// for the user to stop there.
    fn offer_restart(&self, mismatch: &Mismatch, cx: &Context<Self>) -> AnyElement {
        let server = &mismatch.version;
        if let Some(host) = self.host() {
            return div()
                .px_4()
                .py_2()
                .child(tr(
                    format!("The Server on {host} is ahi {server}, and this window is ahi {VERSION}. Run `ahi server stop` on {host}, then restart ahi."),
                    format!("{host}의 Server는 ahi {server}, 이 창은 ahi {VERSION}입니다. {host}에서 `ahi server stop`을 실행한 뒤 ahi를 다시 시작하세요."),
                ))
                .into_any_element();
        }
        v_flex()
            .items_start()
            .gap_2()
            .px_4()
            .py_2()
            .child(tr(
                format!("The Server is ahi {server}, and this window is ahi {VERSION}. Restart the Server to go on."),
                format!("Server는 ahi {server}, 이 창은 ahi {VERSION}입니다. 계속하려면 Server를 다시 시작하세요."),
            ))
            .children(
                warning(mismatch.working)
                    .map(|warning| div().text_color(cx.theme().danger).child(warning)),
            )
            .child(
                Button::new("restart-server")
                    .primary()
                    .small()
                    .label(tr("Restart Server", "Server 다시 시작"))
                    .on_click(|_, _, cx| restart(None, None, cx)),
            )
            .into_any_element()
    }

    /// Shows the last Session of the Space of `directory`, which is added, and given a Session,
    /// unless it has one.
    fn add_space(&mut self, directory: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let spaces = self.registry.read(cx).spaces();
        let found = spaces.iter().position(|s| s.directory == directory);
        match found.map(|space| (space, spaces[space].sessions.last().map(|s| s.id))) {
            Some((_, Some(id))) => self.select(id, window, cx),
            Some((space, None)) => self.open_session(space, cx),
            // Comes back here once the Server has it.
            None => self.send(Request::AddSpace { directory }),
        }
    }

    fn send(&self, request: Request) {
        // Fails only once the Server is gone, which the window then says.
        let _ = self.requests.try_send(request);
    }

    /// Does what a change that the Server told of asks of the window.
    fn follow(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        match change {
            Change::SpaceAdded {
                directory,
                yours: true,
            } => {
                if let Some(remote) = &self.remote {
                    // Kept until now, to be mended when it names no directory.
                    remote
                        .path
                        .update(cx, |path, cx| path.set_value("", window, cx));
                }
                self.add_space(directory, window, cx)
            }
            Change::SessionOpened {
                session,
                yours: true,
            } => self.select(session, window, cx),
            Change::Unsent { session, text } => {
                if let Some(view) = self.views.get(&session) {
                    view.update(cx, |view, cx| view.take_back(&text, window, cx));
                }
            }
            Change::NeedsYou(id) => notify_needs_you(self.registry.read(cx), id, cx),
            Change::Problem(problem) => self.report(problem, cx),
            _ => {}
        }
    }

    fn report(&mut self, problem: String, cx: &mut Context<Self>) {
        if !self.problems.contains(&problem) {
            self.problems.push(problem);
            cx.notify();
        }
    }

    fn choose_space(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr("Add Space", "Space 추가").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let chosen = chosen.await;
            // Fails only once the window is gone.
            let _ = this.update_in(cx, |this, window, cx| match chosen {
                Ok(Ok(Some(paths))) => {
                    if let Some(directory) = paths.into_iter().next() {
                        this.add_space(directory, window, cx);
                    }
                }
                Ok(Err(error)) => {
                    this.problems.push(error.to_string());
                    cx.notify();
                }
                // Cancelled.
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    fn open_session(&self, space: usize, cx: &App) {
        let Some(agent) = self.agents.first() else {
            return;
        };
        self.send(Request::OpenSession {
            directory: self.registry.read(cx).spaces()[space].directory.clone(),
            agent: agent.clone(),
        });
    }

    fn select(&mut self, id: SessionId, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(id);
        let view = self.views.entry(id).or_insert_with(|| {
            let (registry, requests) = (self.registry.clone(), self.requests.clone());
            let spaces = registry.read(cx).spaces().iter();
            let directory = spaces
                .filter(|_| self.remote.is_none())
                .find(|space| space.sessions.iter().any(|session| session.id == id))
                .map(|space| space.directory.clone());
            cx.new(|cx| SessionView::new(registry, id, requests, directory, window, cx))
        });
        view.update(cx, |view, cx| view.focus(window, cx));
        cx.notify();
    }

    fn sidebar(&self, cx: &Context<Self>) -> impl IntoElement {
        let spaces = self.registry.read(cx).spaces();
        let spaces: Vec<AnyElement> = spaces
            .iter()
            .enumerate()
            .map(|(index, space)| self.space(index, space, cx))
            .collect();
        v_flex()
            .id("sidebar")
            .w(px(240.))
            .flex_none()
            .min_h_0()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(cx.theme().border)
            .p_2()
            .gap_3()
            .children(spaces)
            .child(match &self.remote {
                Some(remote) => v_flex()
                    .gap_1()
                    .child(div().text_xs().child(tr(
                        format!("Add Space: a path on {}", remote.host),
                        format!("Space 추가: {}의 경로", remote.host),
                    )))
                    // With no Server, what is typed would go nowhere.
                    .child(
                        Input::new(&remote.path)
                            .small()
                            .disabled(self.requests.is_closed()),
                    )
                    .into_any_element(),
                None => Button::new("add-space")
                    .ghost()
                    .small()
                    .icon(IconName::FolderPlus)
                    .label(tr("Add Space", "Space 추가"))
                    .on_click(cx.listener(|this, _, window, cx| this.choose_space(window, cx)))
                    .into_any_element(),
            })
    }

    fn space(&self, index: usize, space: &Space, cx: &Context<Self>) -> AnyElement {
        let name = space_name(&space.directory);
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name.clone()),
                    )
                    .child(
                        Button::new(("new-session", index))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .disabled(self.agents.is_empty())
                            .accessibility_label(tr(
                                format!("New Session in {name}"),
                                format!("{name}에 새 Session"),
                            ))
                            .tooltip(tr("New Session", "새 Session"))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.open_session(index, cx)),
                            ),
                    ),
            )
            .children(
                space
                    .sessions
                    .iter()
                    .map(|session| self.session_row(session, cx)),
            )
            .into_any_element()
    }

    fn session_row(&self, session: &Session, cx: &Context<Self>) -> impl IntoElement + use<> {
        let id = session.id;
        let title = session
            .title()
            .map_or_else(|| tr("New Session", "새 Session").into(), str::to_owned);
        let (status, color) = match session.conversation.status() {
            Status::Working => (tr("working", "작업 중"), cx.theme().info),
            Status::NeedsYou => (tr("needs you", "확인 필요"), cx.theme().warning),
            Status::Done => (tr("done", "완료"), cx.theme().muted_foreground),
        };
        Button::new(SharedString::from(format!("session-{id}")))
            .ghost()
            .small()
            .w_full()
            .selected(self.selected == Some(id))
            .accessibility_label(format!("{title}, {status}"))
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(div().size_2().flex_none().rounded_full().bg(color))
                    .child(div().flex_1().min_w_0().truncate().child(title))
                    .child(div().flex_none().text_xs().text_color(color).child(status)),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.select(id, window, cx)))
    }
}

/// Attaches to the Server of `host`, or to that of this computer, which is started unless it runs.
fn connect(host: Option<&str>) -> io::Result<(Client, Snapshot)> {
    if let Some(host) = host {
        return client::remote(host);
    }
    let directory = config::directory()
        .ok_or_else(|| io::Error::other(tr("no home directory", "홈 디렉터리가 없습니다")))?;
    let mut server = Command::new(std::env::current_exe()?);
    client::connect(&directory, server.arg("server"))
}

/// Applies what the Server says to the window's copy, until it is gone.
fn listen(
    messages: Receiver<ahi::protocol::Message>,
    requests: Sender<Request>,
    host: Option<String>,
    window: &mut Window,
    cx: &mut Context<SpacesView>,
) {
    cx.spawn_in(window, async move |this, cx| {
        while let Ok(message) = messages.recv().await {
            let followed = this.update_in(cx, |this, window, cx| {
                let change = this.registry.update(cx, |registry, cx| {
                    cx.notify();
                    registry.follow(message)
                });
                this.follow(change, window, cx);
            });
            // Fails only once the window is gone.
            if followed.is_err() {
                return;
            }
        }
        // So that no prompt typed from now on is taken for sent.
        requests.close();
        let _ = this.update(cx, |this, cx| {
            this.registry.update(cx, |registry, cx| {
                registry.close_turns();
                cx.notify();
            });
            let stopped = match &host {
                // It may well go on there.
                Some(host) => tr(
                    format!("Lost the Server of {host}. Restart ahi to go on."),
                    format!(
                        "{host}의 Server와 연결이 끊겼습니다. 계속하려면 ahi를 다시 시작하세요."
                    ),
                ),
                None => tr(
                    "The Server stopped. Restart ahi to go on.",
                    "Server가 멈췄습니다. 계속하려면 ahi를 다시 시작하세요.",
                )
                .to_string(),
            };
            this.report(stopped, cx);
        });
    })
    .detach();
}

/// Detaches when the app quits, with all that was sent on its way. A Server in this process saves
/// and ends the Agents. The app holds this, not a view: closing the window releases the views
/// before the app quits.
fn close_on_quit(client: Client, cx: &mut App) {
    let mut client = Some(client);
    cx.on_app_quit(move |_| {
        if let Some(client) = client.take() {
            client.close();
        }
        async {}
    })
    .detach();
}

/// The OS notification that a Session needs the user.
fn notify_needs_you(registry: &Registry, id: SessionId, cx: &App) {
    let Some((title, body)) = registry.needs_you_notice(id) else {
        return;
    };
    cx.show_system_notification(SystemNotification {
        tag: id.to_string().into(),
        title: title.into(),
        body: body.into(),
        actions: Vec::new(),
    });
}

impl Render for SpacesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.selected.map(|id| self.views[&id].clone());
        let empty: SharedString = match (self.connecting, self.agents.first()) {
            (true, _) => match self.host() {
                Some(host) => tr(
                    format!("Connecting to {host}…"),
                    format!("{host}에 연결하는 중…"),
                )
                .into(),
                None => tr("Connecting…", "연결하는 중…").into(),
            },
            (false, Some(_)) => tr(
                "Add a directory as a Space to start.",
                "디렉터리를 Space로 추가해 시작하세요.",
            )
            .into(),
            (false, None) => tr("No Agent to start", "시작할 Agent가 없습니다").into(),
        };
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .child(self.sidebar(cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .children(self.problems.iter().map(|problem| {
                        div()
                            .px_4()
                            .py_2()
                            .text_color(cx.theme().danger)
                            .child(problem.clone())
                    }))
                    .children(self.registry.read(cx).refused().map(|why| {
                        div()
                            .px_4()
                            .py_2()
                            .text_color(cx.theme().danger)
                            .child(why.to_owned())
                    }))
                    .children(
                        self.mismatch
                            .as_ref()
                            .map(|mismatch| self.offer_restart(mismatch, cx)),
                    )
                    .when(view.is_none() && self.mismatch.is_none(), |this| {
                        this.child(
                            div()
                                .p_4()
                                .text_color(cx.theme().muted_foreground)
                                .child(empty),
                        )
                    })
                    .children(view),
            )
    }
}
