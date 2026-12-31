//! A Session on screen: its conversation and the composer under it.

use std::collections::HashMap;
use std::rc::Rc;

use ahi::config::Agent;
use ahi::conversation::{Item, Status};
use ahi::language::tr;
use ahi::registry::{Registry, SessionId};
use gpui_kit::component::{
    ActiveTheme as _,
    input::IndentInline,
    text::{MarkdownExtensions, TextView, TextViewStyle},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::composer::{Composer, ComposerEvent};
use crate::diagram_view::Diagrams;
use crate::permission_view::PermissionView;
use crate::spaces_view::listen;
use crate::tool_call_view::ToolCallView;

pub struct SessionView {
    /// Holds the Session: its conversation and its Agent.
    registry: Entity<Registry>,
    id: SessionId,
    /// That of `config.toml`, to start again for a restored Session. `None` when it has it no more.
    agent: Option<Agent>,
    composer: Entity<Composer>,
    scroll: ScrollHandle,
    /// Whether the conversation stays at its end as it grows. Scrolling away from it stops that.
    following: bool,
    diagrams: Diagrams,
    /// Whether each tool call that the user clicked is open, by its id. Kept here, as the window
    /// forgets what it does not draw.
    chosen: HashMap<String, bool>,
    /// Set by a tool call that the user opens or closes.
    toggled: bool,
    /// Held by the permission card that the keys answer.
    permission_focus: FocusHandle,
    /// The permission request that the keys answer, as last drawn.
    keyed: Option<u64>,
    /// Set to scroll that card into view.
    reveal: bool,
    _subscriptions: [Subscription; 2],
}

impl SessionView {
    pub fn new(
        registry: Entity<Registry>,
        id: SessionId,
        agent: Option<Agent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let directory = registry
            .read(cx)
            .spaces()
            .iter()
            .find(|space| space.sessions.iter().any(|session| session.id == id))
            .map(|space| space.directory.clone())
            .unwrap_or_default();
        let composer = cx.new(|cx| Composer::new(directory, window, cx));
        let subscriptions = [
            cx.subscribe_in(
                &composer,
                window,
                |this, _, event, window, cx| match event {
                    ComposerEvent::Submit(text) => this.send(text, window, cx),
                    ComposerEvent::Cancel => this.cancel(cx),
                },
            ),
            cx.observe(&registry, |this, registry, cx| {
                if let Some(session) = registry.read(cx).session(this.id) {
                    let commands = session.conversation.commands().to_vec();
                    this.composer
                        .update(cx, |composer, cx| composer.set_commands(&commands, cx));
                }
                cx.notify();
            }),
        ];
        Self {
            registry,
            id,
            agent,
            composer,
            scroll: ScrollHandle::new(),
            following: true,
            diagrams: Diagrams::new(cx),
            chosen: HashMap::new(),
            toggled: false,
            permission_focus: cx.focus_handle(),
            keyed: None,
            reveal: false,
            _subscriptions: subscriptions,
        }
    }

    /// Puts the cursor in the prompt input.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.composer
            .update(cx, |composer, cx| composer.focus(window, cx));
    }

    /// One turn at a time: what is typed while the Agent works stays in the input.
    fn send(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.registry.read(cx).session(self.id) else {
            return;
        };
        if text.trim().is_empty() || session.conversation.status() != Status::Done {
            return;
        }
        // The Agent of a restored Session starts with the first prompt for it.
        if session.resumable() {
            let Some(agent) = &self.agent else {
                return;
            };
            let resumed = self.registry.update(cx, |registry, cx| {
                cx.notify();
                registry.resume(self.id, agent)
            });
            if let Some(events) = resumed {
                listen(self.registry.clone(), self.id, events, cx);
            }
        }
        let session = self.registry.read(cx).session(self.id);
        let Some(connection) = session.and_then(|session| session.connection.as_ref()) else {
            return;
        };
        connection.prompt(text.to_string());
        self.composer
            .update(cx, |composer, cx| composer.clear(window, cx));
        self.following = true;
    }

    fn cancel(&self, cx: &App) {
        if let Some(session) = self.registry.read(cx).session(self.id)
            && let Some(connection) = &session.connection
            && session.conversation.status() != Status::Done
        {
            connection.cancel();
        }
    }

    /// Puts the keys on the permission request that waits, from a prompt with nothing typed.
    fn focus_permission(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pending = self
            .registry
            .read(cx)
            .session(self.id)
            .is_some_and(|session| session.conversation.pending_permission().is_some());
        if pending && self.composer.read(cx).is_empty(cx) {
            self.permission_focus.focus(window, cx);
            self.reveal = true;
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// Whether the user sees what the card at `index` asks: all of it, or from its top when it does
    /// not fit. Otherwise scrolls it there, so that the next key press can answer.
    fn see_card(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        let view = self.scroll.bounds();
        let seen = self.scroll.bounds_for_item(index).is_some_and(|card| {
            let top = card.top() + self.scroll.offset().y;
            top >= view.top() - px(1.)
                && (top + card.size.height <= view.bottom() + px(1.)
                    // The conversation's padding, above the first card.
                    || top <= view.top() + px(16.))
        });
        if !seen {
            self.reveal = true;
            cx.notify();
        }
        seen
    }

    fn answer(&self, request: u64, choice: &str, cx: &App) {
        if let Some(session) = self.registry.read(cx).session(self.id)
            && let Some(connection) = &session.connection
        {
            connection.answer(request, choice.to_string());
        }
    }

    fn item(&self, index: usize, item: &Item, cx: &Context<Self>) -> AnyElement {
        match item {
            Item::User(text) => div()
                .self_end()
                .max_w_4_5()
                .px_3()
                .py_2()
                .rounded(cx.theme().radius)
                .bg(cx.theme().muted)
                .child(text.clone())
                .into_any_element(),
            Item::Reply { text, ended } => TextView::markdown(("reply", index), text.clone())
                .style(reply_style())
                .markdown_extensions(
                    self.diagrams
                        .extend(MarkdownExtensions::default().raw_html(false), *ended),
                )
                .into_any_element(),
            Item::Guidance(guidance) => v_flex()
                .px_3()
                .py_2()
                .gap_2()
                .rounded(cx.theme().radius)
                .bg(cx.theme().muted)
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .child(tr("What to do", "해결 방법")),
                )
                .child(
                    TextView::markdown(("guidance", index), guidance.text())
                        .markdown_extensions(MarkdownExtensions::default().raw_html(false))
                        .selectable(true),
                )
                .into_any_element(),
            Item::ToolCall(call) => {
                let id = call.id.clone();
                ToolCallView {
                    call: call.clone(),
                    chosen: self.chosen.get(&call.id).copied(),
                    on_toggle: Box::new(cx.listener(move |this, &open, _, cx| {
                        this.chosen.insert(id.clone(), open);
                        this.toggled = true;
                        cx.notify();
                    })),
                }
                .into_any_element()
            }
            Item::Permission(permission) => {
                let request = permission.id;
                let keyed = self
                    .registry
                    .read(cx)
                    .session(self.id)
                    .and_then(|session| session.conversation.pending_permission())
                    .is_some_and(|pending| pending.id == request);
                let view = cx.entity();
                let entity = view.clone();
                PermissionView {
                    permission: permission.clone(),
                    focus: keyed.then(|| self.permission_focus.clone()),
                    on_choose: Rc::new(move |choice, _, cx| {
                        view.read(cx).answer(request, choice, cx)
                    }),
                    seen: Box::new(move |_, cx| {
                        entity.update(cx, |this, cx| this.see_card(index, cx))
                    }),
                    on_cancel: Box::new(cx.listener(|this, _, _, cx| this.cancel(cx))),
                }
                .into_any_element()
            }
            Item::Error(why) => v_flex()
                .px_3()
                .py_2()
                .rounded(cx.theme().radius)
                .border_1()
                .border_color(cx.theme().danger)
                .child(
                    div()
                        .text_color(cx.theme().danger)
                        .child(tr("Error", "오류")),
                )
                .child(why.clone())
                .into_any_element(),
        }
    }
}

/// A table with more columns than fit scrolls sideways. Wrapped, its last ones are cut off.
fn reply_style() -> TextViewStyle {
    let mut table = StyleRefinement::default();
    table.overflow.x = Some(Overflow::Scroll);
    TextViewStyle::default().table(table)
}

impl Render for SessionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(session) = self.registry.read(cx).session(self.id) else {
            return v_flex();
        };
        // Set here, so that it follows the language.
        let name = &session.agent;
        let placeholder: SharedString =
            tr(format!("Message {name}"), format!("{name}에게 메시지")).into();
        let working = session.conversation.status() == Status::Working;
        let pending = session.conversation.pending_permission().map(|p| p.id);
        // The next card takes the keys over.
        if std::mem::replace(&mut self.keyed, pending) != pending
            && self.permission_focus.is_focused(window)
        {
            self.reveal = true;
        }
        let reveal = std::mem::take(&mut self.reveal)
            .then(|| {
                session
                    .conversation
                    .items()
                    .iter()
                    .position(|item| matches!(item, Item::Permission(p) if p.outcome.is_none()))
            })
            .flatten();
        // The card that had the keys is closed: the prompt takes them back.
        let answered = session.conversation.pending_permission().is_none()
            && self.permission_focus.is_focused(window);
        let read_only = (session.connection.is_none()
            && !(session.resumable() && self.agent.is_some()))
        .then(|| match &self.agent {
            Some(_) => tr(
                format!("Read only: {name} cannot continue this Session."),
                format!("읽기 전용: {name}은(는) 이 Session을 이어갈 수 없습니다."),
            ),
            None => tr(
                format!("Read only: config.toml has no Agent named {name}."),
                format!("읽기 전용: config.toml에 {name} Agent가 없습니다."),
            ),
        });
        let items: Vec<AnyElement> = session
            .conversation
            .items()
            .iter()
            .enumerate()
            .map(|(index, item)| self.item(index, item, cx))
            .collect();
        self.composer.update(cx, |composer, cx| {
            composer.set_placeholder(placeholder, window, cx);
            if answered {
                composer.focus(window, cx);
            }
        });
        // A scroll that ends at the end, or in a conversation that fits, keeps following.
        // A tool call that opens or closes stays where it is instead: the offset still is that of
        // the layout before it, which was at the end.
        if let Some(index) = reveal {
            self.following = false;
            // The least it takes to show all of the card, or its top when it does not fit.
            self.scroll.scroll_to_item(index);
        } else if std::mem::take(&mut self.toggled) {
            self.following = false;
        } else {
            self.following |= self.scroll.max_offset().y + self.scroll.offset().y <= px(1.);
        }
        // On every frame: Markdown is parsed off this thread, and grows after its event.
        if self.following {
            self.scroll.scroll_to_bottom();
        }
        v_flex()
            .flex_1()
            .min_h_0()
            .capture_action(
                cx.listener(|this, _: &IndentInline, window, cx| this.focus_permission(window, cx)),
            )
            .child(
                v_flex()
                    .id("conversation")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .on_scroll(cx.listener(|this, _, _, _| this.following = false))
                    .p_4()
                    .gap_4()
                    .children(items)
                    .when(working, |this| {
                        this.child(
                            div()
                                .text_color(cx.theme().muted_foreground)
                                .child(tr("Working…", "작업 중…")),
                        )
                    }),
            )
            .map(|this| match read_only {
                Some(why) => this.child(
                    div()
                        .p_4()
                        .text_color(cx.theme().muted_foreground)
                        .child(why),
                ),
                None => this.child(self.composer.clone()),
            })
    }
}
