//! Below the title bar: the sidebar of Spaces and Sessions, and the Session that it selected.
//! The Server owns them; this holds a copy of what it has, and asks it to change them.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;

use ahi::client::{self, Client, Mismatch};
use ahi::config::{self, Config};
use ahi::conversation::Status;
use ahi::language::tr;
use ahi::machines::{self, Machine};
use ahi::protocol::{ListedAgent, Request, Snapshot, VERSION};
use ahi::registry::{Change, Registry, Session, SessionId, Space, space_name};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use smol::channel::{self, Receiver, Sender};

use crate::agent_icon::agent_icon;
use crate::session_view::SessionView;
use crate::update_button::{restart, warning};

/// Which of `agents` a Session starts with when the user is not asked.
const FIRST_AGENT: usize = 0;

pub struct SpacesView {
    /// The machine of the Server. `None` is this computer.
    machine: Option<Machine>,
    /// Those that can be attached to beside this computer.
    machines: Vec<Machine>,
    /// Whether the sidebar lists the machines under their heading.
    machines_open: bool,
    /// Where the user types the directory of a new Space on another machine, as no folder picker
    /// shows those of one.
    path: Entity<InputState>,
    /// Detaches from the Server when dropped or taken, with what listens to it.
    attachment: Option<Attachment>,
    /// Reaching the Server. Dropped for one that another machine was chosen over.
    attaching: Option<Task<()>>,
    /// The window's copy of what the Server holds.
    registry: Entity<Registry>,
    /// To the Server.
    requests: Sender<Request>,
    /// Those that the Server has. A new Space starts a Session of the first one.
    agents: Vec<ListedAgent>,
    /// What went wrong that belongs to no Session.
    problems: Vec<String>,
    /// The Server, when it is of another version and so was not attached to.
    mismatch: Option<Mismatch>,
    /// Until the Server has answered, or has not.
    connecting: bool,
    views: HashMap<SessionId, Entity<SessionView>>,
    selected: Option<SessionId>,
    /// The Parents whose Children the sidebar leaves out.
    collapsed: HashSet<SessionId>,
    _subscriptions: [Subscription; 2],
}

/// What holds a window to a Server.
struct Attachment {
    /// Shared with the app, which closes it as it quits: closing the window releases the views
    /// before that.
    client: Rc<RefCell<Option<Client>>>,
    _listening: Task<()>,
    _quit: Subscription,
}

impl SpacesView {
    /// Attaches to the Server of `host`, or else of the machine chosen last, and shows the Space
    /// of the current directory.
    pub fn new(
        config: Config,
        host: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let problems: Vec<String> = config.shown_problems().collect();
        // Over `ssh`, which Windows has no socket to carry through.
        let machines = match std::env::home_dir() {
            Some(home) if cfg!(unix) => machines::list(&home, &config),
            _ => Vec::new(),
        };
        let chosen = |name: &str| machines.iter().find(|m| m.name == name).cloned();
        let machine = match &host {
            Some(host) => Some(chosen(host).unwrap_or_else(|| Machine::of(host.clone()))),
            None => config.machine.as_deref().and_then(chosen),
        };
        let registry = cx.new(|_| Registry::default());
        let observed = cx.observe(&registry, |_, _, cx| cx.notify());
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
        let path = cx.new(|cx| InputState::new(window, cx));
        let typed = cx.subscribe(&path, |this, path, event, cx| {
            if let InputEvent::PressEnter { .. } = event {
                let typed = path.read(cx).value();
                let directory = PathBuf::from(typed.trim());
                if !directory.as_os_str().is_empty() {
                    this.send(Request::AddSpace { directory });
                }
            }
        });
        let mut this = Self {
            machine,
            machines,
            machines_open: config.machines_open,
            path,
            attachment: None,
            attaching: None,
            registry,
            // Nobody takes from it, until the Server is there.
            requests: channel::unbounded().0,
            agents: Vec::new(),
            problems,
            mismatch: None,
            connecting: true,
            views: HashMap::new(),
            selected: None,
            collapsed: HashSet::new(),
            _subscriptions: [observed, typed],
        };
        this.attach(window, cx);
        this
    }

    /// Lists the machines or not, and remembers the choice.
    fn set_machines_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.machines_open = open;
        if let Some(file) = crate::config_file()
            && let Err(error) = config::save_machines_open(&file, open)
        {
            eprintln!("could not save {}: {error}", file.display());
        }
        cx.notify();
    }

    /// Leaves the Server for that of `machine`, and remembers the choice. The Agents go on where
    /// they are. Nothing of the Server before stays.
    fn switch(&mut self, machine: Option<Machine>, window: &mut Window, cx: &mut Context<Self>) {
        // The same one again only when it is lost.
        if machine == self.machine && (self.connecting || !self.requests.is_closed()) {
            return;
        }
        if let Some(file) = crate::config_file()
            && let Err(error) =
                config::save_machine(&file, machine.as_ref().map(|m| m.name.as_str()))
        {
            eprintln!("could not save {}: {error}", file.display());
        }
        // Closing waits for what was sent to be on its way.
        if let Some(client) = self
            .attachment
            .take()
            .and_then(|attachment| attachment.client.take())
        {
            cx.background_spawn(async move { client.close() }).detach();
        }
        self.machine = machine;
        self.requests = channel::unbounded().0;
        self.registry.update(cx, |registry, cx| {
            *registry = Registry::default();
            cx.notify();
        });
        self.agents.clear();
        self.problems.clear();
        self.mismatch = None;
        self.connecting = true;
        self.views.clear();
        self.selected = None;
        self.collapsed.clear();
        self.path
            .update(cx, |path, cx| path.set_value("", window, cx));
        self.attach(window, cx);
        cx.notify();
    }

    /// Reaches the Server without holding up the window, as `ssh` may take long.
    fn attach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let machine = self.machine.clone();
        let connected = cx.background_spawn(async move { connect(machine.as_ref()) });
        self.attaching = Some(cx.spawn_in(window, async move |this, cx| {
            let connected = connected.await;
            // Fails only once the window is gone.
            let _ = this.update_in(cx, |this, window, cx| this.attached(connected, window, cx));
        }));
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
                let listening = listen(client.messages(), self.requests.clone(), host, window, cx);
                let client = Rc::new(RefCell::new(Some(client)));
                self.attachment = Some(Attachment {
                    _quit: close_on_quit(client.clone(), cx),
                    _listening: listening,
                    client,
                });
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
        match self.machine.is_none().then(std::env::current_dir) {
            // An app opened from Finder runs in `/`, and one from a launcher of Windows or Linux
            // in the home directory. Neither is a project.
            Some(Ok(directory))
                if directory.parent().is_some()
                    && dirs::home_dir().as_ref() != Some(&directory) =>
            {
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
        self.machine.as_ref().map(|machine| machine.host.as_str())
    }

    /// How many Sessions a restart of the app would stop: those with a turn open in the Server of
    /// this computer, attached to or not.
    pub fn working(&self, cx: &App) -> usize {
        if self.machine.is_some() {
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
            Some((space, None)) => self.open_session(space, FIRST_AGENT, cx),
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
                // Kept until now, to be mended when it names no directory.
                self.path
                    .update(cx, |path, cx| path.set_value("", window, cx));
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

    /// Starts a Session of the Agent at `agent` of `agents`, in the Space at `space`.
    fn open_session(&self, space: usize, agent: usize, cx: &App) {
        let Some(agent) = self.agents.get(agent) else {
            return;
        };
        self.send(Request::OpenSession {
            directory: self.registry.read(cx).spaces()[space].directory.clone(),
            agent: agent.name.clone(),
        });
    }

    fn select(&mut self, id: SessionId, window: &mut Window, cx: &mut Context<Self>) {
        let old = self.selected.replace(id).filter(|old| *old != id);
        if let Some(view) = old.and_then(|old| self.views.get(&old)) {
            view.update(cx, |view, _| view.hide());
        }
        // Else it could be under a collapsed Parent, with no row to show it.
        for ancestor in self.registry.read(cx).ancestors(id) {
            self.collapsed.remove(&ancestor);
        }
        let view = self.views.entry(id).or_insert_with(|| {
            let (registry, requests) = (self.registry.clone(), self.requests.clone());
            let session = registry.read(cx).session(id);
            let directory = session
                .filter(|_| self.machine.is_none())
                .map(|session| session.directory.clone());
            cx.new(|cx| SessionView::new(registry, id, requests, directory, window, cx))
        });
        view.update(cx, |view, cx| view.focus(window, cx));
        cx.notify();
    }

    fn sidebar(&self, cx: &Context<Self>) -> impl IntoElement {
        // With no Server, what is picked or typed would go nowhere.
        let unattached = self.requests.is_closed();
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
            .children(self.machine_list(cx))
            .children(spaces)
            .child(match self.host() {
                Some(host) => v_flex()
                    .gap_1()
                    .child(div().text_xs().child(tr(
                        format!("Add Space: a path on {host}"),
                        format!("Space 추가: {host}의 경로"),
                    )))
                    .child(Input::new(&self.path).small().disabled(unattached))
                    .into_any_element(),
                None => Button::new("add-space")
                    .ghost()
                    .small()
                    .icon(IconName::FolderPlus)
                    .label(tr("Add Space", "Space 추가"))
                    .disabled(unattached)
                    .on_click(cx.listener(|this, _, window, cx| this.choose_space(window, cx)))
                    .into_any_element(),
            })
    }

    /// This computer and the others, when there are others. Closed, only the heading.
    fn machine_list(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        if self.machines.is_empty() && self.machine.is_none() {
            return None;
        }
        // One that `--connect` named is listed while it is attached to.
        let unlisted = self
            .machine
            .as_ref()
            .filter(|machine| !self.machines.contains(machine));
        let machines = std::iter::once(None)
            .chain(unlisted.map(Some))
            .chain(self.machines.iter().map(Some));
        let open = self.machines_open;
        let rows = machines.enumerate().map(|(index, machine)| {
            let (icon, name): (_, SharedString) = match machine {
                Some(machine) => (IconName::Server, machine.name.clone().into()),
                None => (IconName::Laptop, tr("This computer", "이 컴퓨터").into()),
            };
            let machine = machine.cloned();
            Button::new(("machine", index))
                .ghost()
                .small()
                .w_full()
                .selected(machine == self.machine)
                .accessibility_label(name.clone())
                .child(
                    h_flex()
                        .w_full()
                        .gap_1()
                        .child(Icon::new(icon))
                        .child(div().min_w_0().truncate().child(name)),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.set_machines_open(false, cx);
                    this.switch(machine.clone(), window, cx)
                }))
        });
        let (chevron, label) = if open {
            (IconName::ChevronDown, tr("Collapse Machines", "머신 접기"))
        } else {
            (IconName::ChevronRight, tr("Expand Machines", "머신 펼치기"))
        };
        let heading = Button::new("machines")
            .ghost()
            .small()
            .w_full()
            .accessibility_label(label)
            .child(
                h_flex().w_full().gap_1().child(Icon::new(chevron)).child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(tr("Machines", "머신")),
                ),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.set_machines_open(!open, cx)));
        Some(
            v_flex()
                .gap_1()
                .child(heading)
                .when(open, |list| list.children(rows)),
        )
    }

    fn space(&self, index: usize, space: &Space, cx: &Context<Self>) -> AnyElement {
        let name = space_name(&space.directory);
        let parents: HashSet<SessionId> = space.sessions.iter().filter_map(|s| s.parent).collect();
        // Rows deeper than this are below a collapsed Parent.
        let mut hidden_below = None;
        let rows: Vec<AnyElement> = space
            .tree()
            .into_iter()
            .filter_map(|(depth, session)| {
                if hidden_below.is_some_and(|parent| depth > parent) {
                    return None;
                }
                let collapsed = self.collapsed.contains(&session.id);
                hidden_below = collapsed.then_some(depth);
                let status = if collapsed {
                    space.most_urgent_status(session)
                } else {
                    session.conversation.status()
                };
                let row = div()
                    .flex_1()
                    .min_w_0()
                    .child(self.session_row(session, status, cx));
                // Room for the toggle in every row, so that they line up.
                let toggle = (!parents.is_empty()).then(|| {
                    let toggle = parents
                        .contains(&session.id)
                        .then(|| self.collapse_toggle(session, collapsed, cx));
                    div().w_5().flex_none().children(toggle)
                });
                Some(
                    h_flex()
                        .pl(px(12. * depth as f32))
                        .children(toggle)
                        .child(row)
                        .into_any_element(),
                )
            })
            .collect();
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
                    .child(self.new_session_button(index, &name, cx)),
            )
            .children(rows)
            .into_any_element()
    }

    /// The `+` of the Space at `index`. It asks which Agent, when there is more than one.
    fn new_session_button(&self, index: usize, name: &str, cx: &Context<Self>) -> AnyElement {
        let button = Button::new(("new-session", index))
            .ghost()
            .xsmall()
            .icon(IconName::Plus)
            .disabled(self.agents.is_empty())
            .accessibility_label(tr(
                format!("New Session in {name}"),
                format!("{name}에 새 Session"),
            ))
            .tooltip(tr("New Session", "새 Session"));
        if self.agents.len() < 2 {
            return button
                .on_click(
                    cx.listener(move |this, _, _, cx| this.open_session(index, FIRST_AGENT, cx)),
                )
                .into_any_element();
        }
        let (view, agents) = (cx.entity(), self.agents.clone());
        button
            .dropdown_menu(move |menu, window, _| {
                agents
                    .iter()
                    .enumerate()
                    .fold(menu, |menu, (agent, listed)| {
                        let open = window.listener_for(&view, move |this, _, _, cx| {
                            this.open_session(index, agent, cx)
                        });
                        menu.item(PopupMenuItem::new(listed.name.clone()).on_click(open))
                    })
            })
            .into_any_element()
    }

    /// Hides or shows the Children of `session`.
    fn collapse_toggle(
        &self,
        session: &Session,
        collapsed: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = session.id;
        let title = shown_title(session);
        let (icon, label) = if collapsed {
            (
                IconName::ChevronRight,
                tr(format!("Expand {title}"), format!("{title} 펼치기")),
            )
        } else {
            (
                IconName::ChevronDown,
                tr(format!("Collapse {title}"), format!("{title} 접기")),
            )
        };
        Button::new(SharedString::from(format!("collapse-{id}")))
            .ghost()
            .xsmall()
            .icon(icon)
            .accessibility_label(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.collapsed.remove(&id) {
                    this.collapsed.insert(id);
                }
                cx.notify();
            }))
    }

    fn session_row(
        &self,
        session: &Session,
        status: Status,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = session.id;
        let title = shown_title(session);
        let agent = &session.agent;
        let listed = self.agents.iter().find(|listed| listed.name == *agent);
        let icon = listed.map(|listed| listed.icon).unwrap_or_default();
        let (status, color) = match status {
            Status::Working => (tr("working", "작업 중"), cx.theme().info),
            Status::NeedsYou => (tr("needs you", "확인 필요"), cx.theme().warning),
            Status::Done => (tr("done", "완료"), cx.theme().muted_foreground),
        };
        Button::new(SharedString::from(format!("session-{id}")))
            .ghost()
            .small()
            .w_full()
            .selected(self.selected == Some(id))
            .accessibility_label(format!("{title}, {agent}, {status}"))
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(agent_icon(icon, cx))
                    .child(div().flex_1().min_w_0().truncate().child(title))
                    .child(div().flex_none().text_xs().text_color(color).child(status)),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.select(id, window, cx)))
    }
}

/// What a row calls `session`.
fn shown_title(session: &Session) -> String {
    session
        .title()
        .map_or_else(|| tr("New Session", "새 Session").into(), str::to_owned)
}

/// Attaches to the Server of `machine`, or to that of this computer, which is started unless it runs.
fn connect(machine: Option<&Machine>) -> io::Result<(Client, Snapshot)> {
    if let Some(machine) = machine {
        return client::remote(machine);
    }
    let directory = config::directory().ok_or_else(|| io::Error::other(crate::no_home()))?;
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
) -> Task<()> {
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
}

/// Detaches when the app quits, with all that was sent on its way. A Server in this process saves
/// and ends the Agents.
fn close_on_quit(client: Rc<RefCell<Option<Client>>>, cx: &mut App) -> Subscription {
    cx.on_app_quit(move |_| {
        if let Some(client) = client.take() {
            client.close();
        }
        async {}
    })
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
