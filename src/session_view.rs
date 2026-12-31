//! A Session on screen: its conversation and the composer under it.

use std::collections::HashMap;

use ahi::conversation::{Item, Status};
use ahi::language::tr;
use ahi::registry::{Registry, SessionId};
use gpui_kit::component::{
    ActiveTheme as _,
    text::{MarkdownExtensions, TextView, TextViewStyle},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::composer::{Composer, ComposerEvent};
use crate::diagram_view::Diagrams;
use crate::tool_call_view::ToolCallView;

pub struct SessionView {
    /// Holds the Session: its conversation and its Agent.
    registry: Entity<Registry>,
    id: SessionId,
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
    _subscriptions: [Subscription; 2],
}

impl SessionView {
    pub fn new(
        registry: Entity<Registry>,
        id: SessionId,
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
            composer,
            scroll: ScrollHandle::new(),
            following: true,
            diagrams: Diagrams::new(cx),
            chosen: HashMap::new(),
            toggled: false,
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
        let Some(connection) = &session.connection else {
            return;
        };
        if text.trim().is_empty() || session.conversation.status() == Status::Working {
            return;
        }
        connection.prompt(text.to_string());
        self.composer
            .update(cx, |composer, cx| composer.clear(window, cx));
        self.following = true;
    }

    fn cancel(&self, cx: &App) {
        if let Some(session) = self.registry.read(cx).session(self.id)
            && let Some(connection) = &session.connection
            && session.conversation.status() == Status::Working
        {
            connection.cancel();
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
        let items: Vec<AnyElement> = session
            .conversation
            .items()
            .iter()
            .enumerate()
            .map(|(index, item)| self.item(index, item, cx))
            .collect();
        self.composer.update(cx, |composer, cx| {
            composer.set_placeholder(placeholder, window, cx)
        });
        // A scroll that ends at the end, or in a conversation that fits, keeps following.
        // A tool call that opens or closes stays where it is instead: the offset still is that of
        // the layout before it, which was at the end.
        if std::mem::take(&mut self.toggled) {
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
            .child(self.composer.clone())
    }
}
