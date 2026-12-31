//! Below the title bar: the sidebar of Spaces and Sessions, and the Session that it selected.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hai::config::{Agent, Config};
use hai::conversation::Status;
use hai::language::tr;
use hai::registry::{Registry, Session, SessionId, Space};

use crate::session_view::SessionView;

pub struct SpacesView {
    registry: Entity<Registry>,
    /// The Agent that a new Session starts. `None` when `config.toml` has no Agent to start.
    agent: Option<Agent>,
    /// What went wrong that belongs to no Session.
    problems: Vec<String>,
    views: HashMap<SessionId, Entity<SessionView>>,
    selected: Option<SessionId>,
    _subscriptions: [Subscription; 2],
}

impl SpacesView {
    /// Opens a Session of the first Agent of `config` in the current directory.
    pub fn new(config: Config, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let registry = cx.new(|_| Registry::default());
        let subscriptions = [
            cx.observe(&registry, |_, _, cx| cx.notify()),
            // Quitting drops no view, and no Agent may outlive the app.
            cx.on_app_quit(|this, cx| {
                this.registry
                    .update(cx, |registry, _| registry.disconnect());
                async {}
            }),
        ];
        let (view, handle) = (cx.weak_entity(), window.window_handle());
        cx.on_system_notification_response(move |response, cx| {
            cx.activate(true);
            // Fails only once the window is gone.
            let _ = handle.update(cx, |_, window, cx| {
                window.activate_window();
                let _ = view.update(cx, |this, cx| {
                    let mut sessions = this.views.keys();
                    if let Some(&id) = sessions.find(|id| id.to_string() == *response.tag) {
                        this.select(id, window, cx);
                    }
                });
            });
        });
        let mut this = Self {
            registry,
            agent: config.agents.into_iter().next(),
            problems: config
                .problems
                .into_iter()
                .map(|problem| format!("config.toml: {problem}"))
                .collect(),
            views: HashMap::new(),
            selected: None,
            _subscriptions: subscriptions,
        };
        match std::env::current_dir() {
            // An app opened from Finder runs in `/`, which is no project.
            Ok(directory) if directory.parent().is_some() => this.add_space(directory, window, cx),
            Ok(_) => {}
            Err(error) => this.problems.push(error.to_string()),
        }
        this
    }

    /// Adds the Space of `directory` and shows its last Session, which is opened if it has none.
    fn add_space(&mut self, directory: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let (space, last) = self.registry.update(cx, |registry, cx| {
            let space = registry.add_space(directory);
            cx.notify();
            (
                space,
                registry.spaces()[space].sessions.last().map(|s| s.id),
            )
        });
        match last {
            Some(id) => self.select(id, window, cx),
            None => self.open_session(space, window, cx),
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

    fn open_session(&mut self, space: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(agent) = &self.agent else {
            return;
        };
        let (id, events) = self.registry.update(cx, |registry, cx| {
            cx.notify();
            registry.open_session(space, agent)
        });
        let registry = self.registry.clone();
        cx.spawn(async move |_, cx| {
            while let Ok(event) = events.recv().await {
                registry.update(cx, |registry, cx| {
                    if registry.apply(id, event) {
                        notify_needs_you(registry, id, cx);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
        let view = cx.new(|cx| SessionView::new(self.registry.clone(), id, window, cx));
        self.views.insert(id, view);
        self.select(id, window, cx);
    }

    fn select(&mut self, id: SessionId, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(id);
        self.views[&id].update(cx, |view, cx| view.focus(window, cx));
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
            .child(
                Button::new("add-space")
                    .ghost()
                    .small()
                    .icon(IconName::FolderPlus)
                    .label(tr("Add Space", "Space 추가"))
                    .on_click(cx.listener(|this, _, window, cx| this.choose_space(window, cx))),
            )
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
                            .disabled(self.agent.is_none())
                            .accessibility_label(tr(
                                format!("New Session in {name}"),
                                format!("{name}에 새 Session"),
                            ))
                            .tooltip(tr("New Session", "새 Session"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_session(index, window, cx)
                            })),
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

/// What a Space is called: the name of its directory.
fn space_name(directory: &Path) -> String {
    directory
        .file_name()
        .map_or(directory.as_os_str(), |name| name)
        .to_string_lossy()
        .into_owned()
}

/// The OS notification that a Session needs the user.
fn notify_needs_you(registry: &Registry, id: SessionId, cx: &App) {
    let Some(space) = registry
        .spaces()
        .iter()
        .find(|space| space.sessions.iter().any(|session| session.id == id))
    else {
        return;
    };
    let title = registry.session(id).and_then(Session::title).unwrap_or("");
    cx.show_system_notification(SystemNotification {
        tag: id.to_string().into(),
        title: space_name(&space.directory).into(),
        body: tr(format!("Needs you: {title}"), format!("확인 필요: {title}")).into(),
        actions: Vec::new(),
    });
}

impl Render for SpacesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.selected.map(|id| self.views[&id].clone());
        let empty = match self.agent {
            Some(_) => tr(
                "Add a directory as a Space to start.",
                "디렉터리를 Space로 추가해 시작하세요.",
            ),
            None => tr("No Agent to start", "시작할 Agent가 없습니다"),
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
                    .when(view.is_none(), |this| {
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
