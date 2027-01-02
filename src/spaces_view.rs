//! The sidebar of Spaces and Sessions, and the tabs of one Space over the
//! Terminal or the Session that is selected, with the Panes of its Children.
//! The Server owns them; this holds a copy of what it has, and asks it to change them.

mod panes;
mod shortcuts;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io;
use std::process::Command;
use std::rc::Rc;

use ahi::client::{self, Client, Mismatch};
use ahi::config::{self, Config};
use ahi::conversation::Status;
use ahi::language::tr;
use ahi::machines::{self, Machine};
use ahi::panes::{FIRST_SHARE, Panes, sidebar_at};
use ahi::protocol::{Closing, Ending, ListedAgent, Request, Snapshot, VERSION};
use ahi::registry::{Change, Registry, Session, SessionId, Space, SpaceId, Tab, TerminalId};
use ahi::shortcuts::CKeyDown;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, Theme, TitleBar,
    WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{DropdownMenu as _, PopupMenuItem},
    tab::{self, TabBar},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use smol::channel::{self, Receiver, Sender};

use crate::agent_icon::agent_icon;
use crate::terminal_view::TerminalView;
use crate::update_button::{UpdateButton, restart, warning};
use panes::Shown;
use shortcuts::Shortcuts;

/// Whether the Server has Terminals: its shells need to outlive the window, which it does not yet
/// where there is no socket to listen on.
const TERMINALS: bool = cfg!(unix);

/// Which of `agents` a Session starts with when the user is not asked.
const FIRST_AGENT: usize = 0;

/// The border beside the sidebar, while it is dragged. Nothing follows the pointer.
struct SidebarBorder;

impl Render for SidebarBorder {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

pub struct SpacesView {
    /// The machine of the Server. `None` is this computer.
    machine: Option<Machine>,
    /// Those that can be attached to beside this computer.
    machines: Vec<Machine>,
    /// Whether the sidebar lists the machines under their heading.
    machines_open: bool,
    /// The width chosen for the sidebar, which a narrow window shows less of.
    sidebar_width: f32,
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
    views: HashMap<SessionId, Shown>,
    /// `c` is down since a `Ctrl+C` in a Session view, on Linux.
    c_down: CKeyDown,
    terminals: HashMap<TerminalId, Entity<TerminalView>>,
    /// `None` while there is nothing to show.
    panes: Option<Panes>,
    /// The share of the width that the Panes take, in every tab.
    share: f32,
    /// The Session that the Server was last told has the focus of this window.
    told_shown: Option<SessionId>,
    /// Whether the Server was last told that this window is dark.
    told_dark: Option<bool>,
    /// The tab of each Space that this window last had in front.
    front: HashMap<SpaceId, Tab>,
    /// The Parents whose Children the sidebar leaves out.
    collapsed: HashSet<SessionId>,
    /// The Spaces whose Sessions are collapsed away.
    collapsed_spaces: HashSet<SpaceId>,
    shortcuts: Shortcuts,
    /// Under the top of the sidebar.
    update: Entity<UpdateButton>,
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
        let observed = cx.observe_in(&registry, window, |this, _, window, cx| {
            this.see(window, cx);
            cx.notify();
        });
        let activated =
            cx.observe_window_activation(window, |this, window, cx| this.see(window, cx));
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
                        this.select(Tab::Session(id), window, cx);
                    }
                });
            });
        });
        let spaces_view = cx.weak_entity();
        let update = cx.new(|cx| UpdateButton::new(spaces_view, window, cx));
        // Every change of what has the focus notifies.
        cx.observe_self(|this, _| this.tell_shown()).detach();
        cx.observe_global::<Theme>(|this, cx| this.tell_theme(cx))
            .detach();
        let mut this = Self {
            machine,
            machines,
            machines_open: config.machines_open,
            sidebar_width: config.sidebar_width,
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
            c_down: CKeyDown::default(),
            terminals: HashMap::new(),
            panes: None,
            share: FIRST_SHARE,
            told_shown: None,
            told_dark: None,
            front: HashMap::new(),
            collapsed: HashSet::new(),
            collapsed_spaces: HashSet::new(),
            shortcuts: Shortcuts::new(window, cx),
            update,
            _subscriptions: [observed, activated],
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

    fn save_sidebar_width(&self) {
        if let Some(file) = crate::config_file()
            && let Err(error) = config::save_sidebar_width(&file, self.sidebar_width)
        {
            eprintln!("could not save {}: {error}", file.display());
        }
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
        self.terminals.clear();
        self.panes = None;
        self.front.clear();
        self.collapsed.clear();
        self.collapsed_spaces.clear();
        self.shortcuts.reset();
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
                // It knows of none from this client.
                self.told_shown = None;
                self.told_dark = None;
                self.tell_theme(cx);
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
                self.send(Request::AddSpace { directory })
            }
            Some(Err(error)) => self.problems.push(error.to_string()),
            _ => {
                if let Some(tab) = self.any_tab(cx) {
                    self.select(tab, window, cx);
                }
            }
        }
    }

    /// The machine of the Server, unless it is this one.
    pub fn host(&self) -> Option<&str> {
        self.machine.as_ref().map(|machine| machine.host.as_str())
    }

    /// What a restart of the app would end: that of the Server of this computer, attached to or
    /// not.
    pub fn ending(&self, cx: &App) -> Ending {
        if self.machine.is_some() {
            return Ending::default();
        }
        match &self.mismatch {
            Some(mismatch) => mismatch.ending,
            None => self.registry.read(cx).ending(),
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
                    format!("The Server on {host} is ahi {server}, and this window is ahi {VERSION}. Run `ahi-cli server stop` on {host}, then restart ahi."),
                    format!("{host}의 Server는 ahi {server}, 이 창은 ahi {VERSION}입니다. {host}에서 `ahi-cli server stop`을 실행한 뒤 ahi를 다시 시작하세요."),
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
                warning(mismatch.ending)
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

    /// Tells the Server that the user has every Session on screen in front of them, once its turn
    /// is over.
    fn see(&self, window: &Window, cx: &App) {
        if !window.is_window_active() {
            return;
        }
        let registry = self.registry.read(cx);
        for id in self.visible(cx) {
            if registry
                .session(id)
                .is_some_and(|session| session.status() == Status::Done)
            {
                self.send(Request::Seen { session: id });
            }
        }
    }

    /// Tells the Server which Session has the focus, when that is another than it last told.
    fn tell_shown(&mut self) {
        let shown = match self.focused() {
            Some(Tab::Session(id)) => Some(id),
            _ => None,
        };
        if shown != self.told_shown {
            self.told_shown = shown;
            self.send(Request::Showing { session: shown });
        }
    }

    /// Tells the Server whether the window is dark, when that is other than it last told.
    fn tell_theme(&mut self, cx: &App) {
        let dark = cx.theme().is_dark();
        if self.told_dark != Some(dark) {
            self.told_dark = Some(dark);
            self.send(Request::Theme { dark });
        }
    }

    /// Closes it, once the user confirms what the Server says would end with it.
    fn ask_close(&self, closing: Closing) {
        self.send(Request::AskClose(closing));
    }

    fn confirm_close(
        &self,
        closing: Closing,
        agent: bool,
        program: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (title, ok) = match &closing {
            Closing::Session(id) => {
                let session = self.registry.read(cx).session(*id);
                let title = session.map(shown_title).unwrap_or_default();
                let title = tr(
                    format!("Close {title}?"),
                    format!("{title}을(를) 닫을까요?"),
                );
                (title, tr("Close Session", "Session 닫기"))
            }
            Closing::Terminal(_) => (
                tr("Close this tab?", "이 탭을 닫을까요?").to_owned(),
                tr("Close Tab", "탭 닫기"),
            ),
            &Closing::Space(space) => {
                let space = self.registry.read(cx).space(space);
                let name = space.map(Space::name).unwrap_or_default();
                let title = tr(format!("Close {name}?"), format!("{name}을(를) 닫을까요?"));
                (title, tr("Close Space", "Space 닫기"))
            }
        };
        let running = tr(
            "A program is still running in the shell.",
            "셸에서 프로그램이 아직 실행 중입니다.",
        );
        let lost = [agent.then(at_work), program.then_some(running)];
        let lost = lost.into_iter().flatten().collect::<Vec<_>>().join(" ");
        // The dialog takes the focus, and the release of a `c` still down with it.
        self.c_down.release();
        let request = move || closing.request();
        let requests = self.requests.clone();
        confirm_end(title, lost, ok, request, requests, window, cx);
    }

    /// Shows the last tab of the Space, which is given a Terminal unless it has one. Where there
    /// are no Terminals, that is a Session.
    fn show_space(&mut self, space: SpaceId, window: &mut Window, cx: &mut Context<Self>) {
        let registry = self.registry.read(cx);
        match registry.space(space).and_then(|s| s.tabs().last().copied()) {
            Some(tab) => self.select(tab, window, cx),
            None if TERMINALS => self.open_terminal(space),
            None => self.open_session(space, FIRST_AGENT),
        }
    }

    fn open_terminal(&self, space: SpaceId) {
        let from = self.front.get(&space).copied();
        self.send(Request::OpenTerminal { space, from });
    }

    /// The Session that changed last, else a Terminal.
    fn any_tab(&self, cx: &App) -> Option<Tab> {
        let registry = self.registry.read(cx);
        let session = registry.latest().map(Tab::Session);
        // A Terminal that a Session takes the place of is no tab.
        session.or_else(|| {
            let mut spaces = registry.spaces().iter().rev();
            spaces.find_map(|space| space.tabs().pop())
        })
    }

    fn send(&self, request: Request) {
        // Fails only once the Server is gone, which the window then says.
        let _ = self.requests.try_send(request);
    }

    /// Does what a change that the Server told of asks of the window.
    fn follow(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        // Ahead of all that reads what is on screen, which may have closed or opened.
        let left_there = self.settle(window, cx);
        match change {
            Change::SpaceAdded { space, yours: true } => self.show_space(space, window, cx),
            Change::SessionOpened { session, yours } => {
                // A command in the Terminal in front of the user opens one in its place.
                let opened = self.registry.read(cx).session(session);
                let terminal = opened.and_then(|s| s.terminal).map(Tab::Terminal);
                if yours || terminal.is_some_and(|tab| self.focused() == Some(tab)) {
                    self.select(Tab::Session(session), window, cx);
                }
            }
            Change::TerminalOpened {
                terminal,
                yours: true,
            } => self.select(Tab::Terminal(terminal), window, cx),
            Change::TabClosed { tab, space, place } => {
                match tab {
                    Tab::Session(id) => {
                        self.views.remove(&id);
                        self.collapsed.remove(&id);
                    }
                    Tab::Terminal(id) => {
                        self.terminals.remove(&id);
                    }
                }
                let there = self.registry.read(cx).space(space);
                if there.is_none_or(|space| space.tabs().is_empty()) {
                    self.collapsed_spaces.remove(&space);
                }
                if !left_there {
                    self.panes = None;
                    let beside = self.registry.read(cx).space(space);
                    let beside = beside.and_then(|s| s.tab_beside(place));
                    if let Some(next) = beside.or_else(|| self.any_tab(cx)) {
                        self.select(next, window, cx);
                    }
                }
            }
            Change::Busy {
                closing,
                agent,
                program,
            } => self.confirm_close(closing, agent, program, window, cx),
            Change::Copied { terminal, text } => {
                if let Some(view) = self.terminals.get(&terminal) {
                    view.update(cx, |view, _| view.copied(text));
                }
            }
            Change::Conversations {
                session,
                conversations,
                problem,
            } => {
                if let Some(Shown { view, .. }) = self.views.get(&session) {
                    view.update(cx, |view, cx| view.listed(conversations, problem, cx));
                }
            }
            Change::Image {
                session,
                file,
                picture,
            } => {
                if let Some(Shown { view, .. }) = self.views.get(&session) {
                    view.update(cx, |view, cx| view.image_came(file, picture, cx));
                }
            }
            Change::Resumed(id) => self.select(Tab::Session(id), window, cx),
            Change::Unsent { session, prompt } => {
                if let Some(Shown { view, .. }) = self.views.get(&session) {
                    view.update(cx, |view, cx| view.take_back(prompt, window, cx));
                }
            }
            Change::NeedsYou(id) => {
                let notice = self.registry.read(cx).needs_you_notice(id);
                show_notice(id, notice, cx);
            }
            Change::TurnOver { session, failed } if !window.is_window_active() => {
                let notice = self.registry.read(cx).turn_over_notice(session, failed);
                show_notice(session, notice, cx);
            }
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

    /// A new Space with a shell in the home directory of the Server. Where there are no Terminals,
    /// the user picks its directory instead.
    fn new_space(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if TERMINALS {
            self.send(Request::NewSpace);
        } else {
            self.choose_space(window, cx);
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
            let _ = this.update_in(cx, |this, _, cx| match chosen {
                Ok(Ok(Some(paths))) => {
                    if let Some(directory) = paths.into_iter().next() {
                        this.send(Request::AddSpace { directory });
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

    /// Starts a Session of the Agent at `agent` of `agents`, in the Space.
    fn open_session(&self, space: SpaceId, agent: usize) {
        let Some(agent) = self.agents.get(agent) else {
            return;
        };
        self.send(Request::OpenSession {
            space,
            agent: agent.name.clone(),
            from: self.front.get(&space).copied(),
        });
    }

    /// The tab that stands for what is selected. A Child has none of its own: that of its oldest
    /// Parent stands for it.
    fn current_tab(&self, cx: &App) -> Option<Tab> {
        let registry = self.registry.read(cx);
        Some(match self.focused()? {
            Tab::Session(id) => Tab::Session(registry.ancestors(id).last().unwrap_or(id)),
            terminal => terminal,
        })
    }

    /// The tabs of `space`, by what they are called.
    fn labelled_tabs(&self, space: &Space, cx: &App) -> Vec<(SharedString, Tab)> {
        let registry = self.registry.read(cx);
        let labelled = space.tabs().into_iter().map(|tab| {
            let label = match tab {
                Tab::Terminal(id) => {
                    // Counted with those that a Session takes the place of, to keep its name.
                    let at = space.terminals.iter().position(|t| t.id == id);
                    let number = at.map_or(0, |at| at + 1);
                    let name = registry.terminal(id).and_then(|t| t.name.clone());
                    name.unwrap_or_else(|| format!("{} {number}", tr("Terminal", "터미널")))
                }
                Tab::Session(id) => registry.session(id).map(shown_title).unwrap_or_default(),
            };
            (SharedString::from(label), tab)
        });
        labelled.collect()
    }

    /// The tabs of the Space of what is selected.
    fn tab_bar(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let space = self.registry.read(cx).space_holding(self.focused()?)?;
        let current = self.current_tab(cx)?;
        let tabs = self.labelled_tabs(space, cx);
        let selected = tabs.iter().position(|(_, tab)| *tab == current);
        let tabs = tabs.into_iter().map(|(label, tab)| {
            tab::Tab::new()
                .aria_label(tr(format!("Tab {label}"), format!("탭 {label}")))
                .label(label)
                // So that Windows takes no press for one on its caption. Elsewhere the tab
                // stops the press itself, and the block would take its hover fill.
                .when(cfg!(windows), |tab| tab.block_mouse_except_scroll())
                .on_click(cx.listener(move |this, _, window, cx| this.select(tab, window, cx)))
        });
        Some(
            TabBar::new("tabs")
                .folder()
                .flex_none()
                .max_width(px(180.))
                .when_some(selected, TabBar::selected_index)
                .children(tabs),
        )
    }

    /// The top of the main column, which moves the window where it has no tab.
    fn top_of_main(&self, cx: &Context<Self>) -> impl IntoElement {
        let bar = title_bar().pl_0();
        let bar = match self.tab_bar(cx) {
            // Out of the flow, so that many tabs scroll rather than widen the window.
            Some(tabs) => bar.bg(cx.theme().tab_bar).child(
                div()
                    .relative()
                    .flex_1()
                    .h_full()
                    .child(v_flex().absolute().inset_0().justify_end().child(tabs)),
            ),
            None => bar.bg(cx.theme().transparent),
        };
        // An id of its own, which keeps its state apart from that of the sidebar's.
        div().id("main-title-bar").child(bar)
    }

    fn sidebar(&self, width: f32, cx: &Context<Self>) -> impl IntoElement {
        // With no Server, what is picked or typed would go nowhere.
        let unattached = self.requests.is_closed();
        let spaces = self.registry.read(cx).spaces();
        // A Space is listed while something in it is open.
        let open = spaces.iter().enumerate();
        let open = open.filter(|(_, space)| !space.tabs().is_empty());
        let rows: Vec<AnyElement> = open
            .flat_map(|(index, space)| {
                let row = self.space_row(index, space, cx);
                std::iter::once(row).chain(self.session_rows(space, cx))
            })
            .collect();
        // In place of a title bar: it moves the window, beside the traffic lights of macOS.
        let top = title_bar()
            .window_controls(false)
            .bg(cx.theme().transparent)
            // Out of the flow, so that a long host name is cut off rather than widen the bar.
            .child(
                div().relative().flex_1().h_full().child(
                    h_flex()
                        .absolute()
                        .inset_0()
                        .pr_2()
                        .gap_2()
                        .child(crate::language_button())
                        .child(crate::theme::button())
                        // Names the machine of the Server, unless it is this one.
                        .children(
                            self.host()
                                .map(|host| div().min_w_0().truncate().child(host.to_owned())),
                        ),
                ),
            );
        v_flex()
            .id("sidebar")
            .w(px(width))
            .flex_none()
            .min_h_0()
            .border_r_1()
            .border_color(cx.theme().border)
            .child(top)
            .child(self.update.clone())
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .p_2()
                    .gap_3()
                    .children(self.machine_list(cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_h_0()
                            .gap_1()
                            .child(
                                h_flex()
                                    .justify_between()
                                    .child(heading(tr("Spaces", "Space")))
                                    .child(
                                        Button::new("add-space")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Plus)
                                            .accessibility_label(tr("Add Space", "Space 추가"))
                                            .tooltip(tr("Add Space", "Space 추가"))
                                            .disabled(unattached)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.new_space(window, cx)
                                            })),
                                    ),
                            )
                            // Only the rows scroll, so that the heading stays in view.
                            .child(
                                v_flex()
                                    .id("space-rows")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .gap_1()
                                    .children(rows),
                            ),
                    ),
            )
    }

    /// Over the border of a sidebar `width` wide, as `panes-border` is over that of the Panes.
    fn sidebar_border(&self, width: f32, cx: &Context<Self>) -> impl IntoElement + use<> {
        let view = cx.weak_entity();
        div()
            .id("sidebar-border")
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(width - 4.))
            .w(px(7.))
            .occlude()
            .cursor_col_resize()
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_drag(SidebarBorder, move |_, _, _, cx| {
                let border = cx.new(|_| SidebarBorder);
                // Released when the drag ends, however it ends.
                let _ = view.update(cx, |_, cx| {
                    cx.observe_release(&border, |this, _, _| this.save_sidebar_width())
                        .detach();
                });
                border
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
                .id("machine-list")
                .flex_none()
                // Leaves the Spaces their room: a longer list scrolls by itself.
                .max_h(relative(0.5))
                .overflow_y_scroll()
                .gap_1()
                .child(heading)
                .when(open, |list| list.children(rows)),
        )
    }

    /// The Space at `index`, which shows [`Space::shown_tab`] of it when clicked.
    fn space_row(&self, index: usize, space: &Space, cx: &Context<Self>) -> AnyElement {
        let name: SharedString = space.name().into();
        let shown = space.shown_tab();
        let id = space.id;
        let collapsed = self.collapsed_spaces.contains(&id);
        let status = space.status().filter(|_| collapsed);
        let status = status.map(|status| status_word(status, cx));
        let label = match status {
            Some((word, _)) => format!("{name}, {word}").into(),
            None => name.clone(),
        };
        // It stands for what is selected in it, unless a row of that Session shows it.
        let selected = self.focused().is_some_and(|tab| {
            let has_row = matches!(tab, Tab::Session(session) if self.has_row(id, session, cx));
            space.holds(tab) && !has_row
        });
        // Room for the arrow in every Space row, so that they line up.
        let arrow = (!space.sessions.is_empty()).then(|| {
            let button_id = ("collapse-space", index);
            collapse_button(button_id, &name, collapsed).on_click(cx.listener(
                move |this, _, _, cx| {
                    toggle(&mut this.collapsed_spaces, id);
                    cx.notify();
                },
            ))
        });
        h_flex()
            .gap_1()
            .child(div().w_5().flex_none().children(arrow))
            .child(
                div().flex_1().min_w_0().child(
                    Button::new(("space", index))
                        .ghost()
                        .small()
                        .w_full()
                        .selected(selected)
                        .accessibility_label(label)
                        .child(
                            h_flex()
                                .w_full()
                                .gap_2()
                                .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                                .children(status.map(status_text)),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(tab) = shown {
                                this.select(tab, window, cx);
                            }
                        })),
                ),
            )
            .children(TERMINALS.then(|| self.new_terminal_button(index, space, cx)))
            .children(self.agent_button(index, space.id, &name, cx))
            .into_any_element()
    }

    /// Whether the Session has a row: neither its Space nor a Parent above it is collapsed.
    fn has_row(&self, space: SpaceId, session: SessionId, cx: &Context<Self>) -> bool {
        let mut ancestors = self.registry.read(cx).ancestors(session);
        !self.collapsed_spaces.contains(&space)
            && !ancestors.any(|ancestor| self.collapsed.contains(&ancestor))
    }

    /// The rows of the Sessions of `space`, each followed by its Children.
    fn session_rows(&self, space: &Space, cx: &Context<Self>) -> Vec<AnyElement> {
        let name = space.name();
        let parents: HashSet<SessionId> = space.sessions.iter().filter_map(|s| s.parent).collect();
        space
            .tree()
            .into_iter()
            .filter(|(_, session)| self.has_row(space.id, session.id, cx))
            .map(|(depth, session)| {
                let collapsed = self.collapsed.contains(&session.id);
                let status = if collapsed {
                    space.most_urgent_status(session)
                } else {
                    session.status()
                };
                let row = div()
                    .flex_1()
                    .min_w_0()
                    .child(self.session_row(session, status, &name, cx));
                // Room for the toggle in every row, so that they line up.
                let toggle = parents
                    .contains(&session.id)
                    .then(|| self.collapse_toggle(session, collapsed, cx));
                h_flex()
                    // One step under its Space, and one more under each Parent.
                    .pl(px(12. * (depth + 1) as f32))
                    .child(div().w_5().flex_none().children(toggle))
                    .child(row)
                    .child(self.close_button(session, cx))
                    .into_any_element()
            })
            .collect()
    }

    fn close_button(&self, session: &Session, cx: &Context<Self>) -> impl IntoElement + use<> {
        let id = session.id;
        let title = shown_title(session);
        Button::new(SharedString::from(format!("close-{id}")))
            .ghost()
            .xsmall()
            .icon(IconName::X)
            .accessibility_label(tr(format!("Close {title}"), format!("{title} 닫기")))
            .tooltip(tr("Close Session", "Session 닫기"))
            .on_click(cx.listener(move |this, _, _, _| this.ask_close(Closing::Session(id))))
    }

    /// The `+` of the Space at `index`.
    fn new_terminal_button(
        &self,
        index: usize,
        space: &Space,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let name = space.name();
        let space = space.id;
        Button::new(("new-terminal", index))
            .ghost()
            .xsmall()
            .icon(IconName::Plus)
            .accessibility_label(tr(
                format!("New Terminal in {name}"),
                format!("{name}에 새 터미널"),
            ))
            .tooltip(tr("New Terminal", "새 터미널"))
            .on_click(cx.listener(move |this, _, _, _| this.open_terminal(space)))
    }

    /// The menu of the Agents that start a Session in the Space at `index`, beside its `+`. Where
    /// there are no Terminals it is the `+`, and asks which Agent only when there are several.
    fn agent_button(
        &self,
        index: usize,
        space: SpaceId,
        name: &str,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if TERMINALS && self.agents.is_empty() {
            return None;
        }
        let button = Button::new(("new-session", index))
            .ghost()
            .xsmall()
            .icon(if TERMINALS {
                IconName::ChevronDown
            } else {
                IconName::Plus
            })
            .disabled(self.agents.is_empty())
            .accessibility_label(tr(
                format!("New Session in {name}"),
                format!("{name}에 새 Session"),
            ))
            .tooltip(tr("New Session", "새 Session"));
        if !TERMINALS && self.agents.len() < 2 {
            let button = button
                .on_click(cx.listener(move |this, _, _, _| this.open_session(space, FIRST_AGENT)));
            return Some(button.into_any_element());
        }
        let (view, agents) = (cx.entity(), self.agents.clone());
        let menu = button.dropdown_menu(move |menu, window, _| {
            agents
                .iter()
                .enumerate()
                .fold(menu, |menu, (agent, listed)| {
                    let open = window
                        .listener_for(&view, move |this, _, _, _| this.open_session(space, agent));
                    menu.item(PopupMenuItem::new(listed.name.clone()).on_click(open))
                })
        });
        Some(menu.into_any_element())
    }

    /// Hides or shows the Children of `session`.
    fn collapse_toggle(
        &self,
        session: &Session,
        collapsed: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = session.id;
        let button_id = SharedString::from(format!("collapse-{id}"));
        collapse_button(button_id, &shown_title(session), collapsed).on_click(cx.listener(
            move |this, _, _, cx| {
                toggle(&mut this.collapsed, id);
                cx.notify();
            },
        ))
    }

    fn session_row(
        &self,
        session: &Session,
        status: Status,
        space: &str,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = session.id;
        let title = shown_title(session);
        let agent = &session.agent;
        let listed = self.agents.iter().find(|listed| listed.name == *agent);
        let icon = listed.map(|listed| listed.icon).unwrap_or_default();
        let status = status_word(status, cx);
        let word = status.0;
        Button::new(SharedString::from(format!("session-{id}")))
            .ghost()
            .small()
            .w_full()
            .selected(self.focused() == Some(Tab::Session(id)))
            .accessibility_label(format!("{title}, {agent}, {word}, {space}"))
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(agent_icon(icon, cx))
                    .child(div().flex_1().min_w_0().truncate().child(title))
                    .child(status_text(status)),
            )
            .on_click(
                cx.listener(move |this, _, window, cx| this.select(Tab::Session(id), window, cx)),
            )
    }
}

/// Adds `id` to `set`, or takes it out if it is there.
fn toggle<T: std::hash::Hash + Eq>(set: &mut HashSet<T>, id: T) {
    if !set.remove(&id) {
        set.insert(id);
    }
}

/// The arrow that hides or shows what is under `name`.
fn collapse_button(id: impl Into<ElementId>, name: &str, collapsed: bool) -> Button {
    let (icon, label) = if collapsed {
        (
            IconName::ChevronRight,
            tr(format!("Expand {name}"), format!("{name} 펼치기")),
        )
    } else {
        (
            IconName::ChevronDown,
            tr(format!("Collapse {name}"), format!("{name} 접기")),
        )
    };
    Button::new(id)
        .ghost()
        .xsmall()
        .icon(icon)
        .accessibility_label(label)
}

/// How a row words a Status, and in which color.
fn status_word(status: Status, cx: &App) -> (&'static str, Hsla) {
    match status {
        Status::Working => (tr("working", "작업 중"), cx.theme().info),
        Status::NeedsYou => (tr("needs you", "확인 필요"), cx.theme().warning),
        Status::Done => (tr("done", "완료"), cx.theme().success),
        Status::Idle => (tr("idle", "대기"), cx.theme().muted_foreground),
    }
}

/// The Status at the end of a row.
fn status_text((word, color): (&'static str, Hsla)) -> Div {
    div().flex_none().text_xs().text_color(color).child(word)
}

/// What is said of an Agent that closing would stop.
pub(crate) fn at_work() -> &'static str {
    tr(
        "Its Agent, or that of a Child Session, is still at work.",
        "이 Session이나 Child Session의 Agent가 아직 작업 중입니다.",
    )
}

/// Asks before `request` ends what `lost` says.
pub(crate) fn confirm_end(
    title: String,
    lost: String,
    ok: &'static str,
    request: impl Fn() -> Request + 'static,
    requests: Sender<Request>,
    window: &mut Window,
    cx: &mut App,
) {
    let request = Rc::new(request);
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (request, requests) = (request.clone(), requests.clone());
        dialog
            .confirm()
            .title(title.clone())
            .description(lost.clone())
            .ok_text(ok)
            .cancel_text(tr("Cancel", "취소"))
            .on_ok(move |_, _, _| {
                // Fails only once the Server is gone, which the window then says.
                let _ = requests.try_send(request());
                true
            })
    });
}

/// That of the component library is as high whatever the size of the text, which cuts off big tabs.
/// The traffic lights of macOS keep their size, so it gets no lower.
fn title_bar() -> TitleBar {
    TitleBar::new()
        .h(rems(34. / 16.))
        .min_h(px(34.))
        .border_b_0()
}

fn heading(text: &'static str) -> impl IntoElement {
    div().font_weight(FontWeight::SEMIBOLD).child(text)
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
    let directory = config::directory().ok_or_else(|| io::Error::other(config::no_home()))?;
    let mut server = Command::new(ahi::cli::program()?);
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

/// Shows the OS notification of the Session, which `notice` is the title and body of.
fn show_notice(id: SessionId, notice: Option<(String, String)>, cx: &App) {
    let Some((title, body)) = notice else {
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.follow_focus(window, cx);
        let width = sidebar_at(self.sidebar_width, window.viewport_size().width.into());
        let view = self.panes.map(|panes| self.main_view(panes, cx));
        let startable = TERMINALS || !self.agents.is_empty();
        let hint = !self.connecting && startable;
        let empty: SharedString = match (self.connecting, startable) {
            (true, _) => match self.host() {
                Some(host) => tr(
                    format!("Connecting to {host}…"),
                    format!("{host}에 연결하는 중…"),
                )
                .into(),
                None => tr("Connecting…", "연결하는 중…").into(),
            },
            (false, true) => {
                let chord = if cfg!(target_os = "macos") {
                    "⌘N"
                } else {
                    "Ctrl+Shift+N"
                };
                tr(
                    format!("Press {chord} to add a Space."),
                    format!("{chord}을 눌러 Space를 추가하세요."),
                )
                .into()
            }
            (false, false) => tr("No Agent to start", "시작할 Agent가 없습니다").into(),
        };
        div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            // Here, as the view that took the press may be gone. Whatever the modifiers: Ctrl
            // may come up first.
            .capture_key_up(cx.listener(|this, event: &KeyUpEvent, _, _| {
                if event.keystroke.key == "c" {
                    this.c_down.release();
                }
            }))
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<SidebarBorder>, window, cx| {
                    let from_left = event.event.position.x - event.bounds.left();
                    let window = window.viewport_size().width.into();
                    this.sidebar_width = sidebar_at(from_left.into(), window);
                    cx.notify();
                }),
            )
            .child(self.sidebar(width, cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(self.top_of_main(cx))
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
                                // The hint on what to do is in the middle of the empty screen.
                                .when(hint, |this| {
                                    this.flex_1().flex().items_center().justify_center()
                                })
                                .text_color(cx.theme().muted_foreground)
                                .child(empty),
                        )
                    })
                    .children(view),
            )
            .child(self.sidebar_border(width, cx))
            .child(self.shortcut_layer(cx))
    }
}
