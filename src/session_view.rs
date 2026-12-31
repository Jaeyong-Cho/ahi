//! The Session on screen: its conversation and the prompt input under it.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::{
    ActiveTheme as _,
    input::{InputEvent, Textarea, TextareaState},
    text::{MarkdownExtensions, TextView},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hai::config::Config;
use hai::connection::{self, Connection, Event};
use hai::conversation::{Conversation, Item, Status};
use hai::language::tr;

use crate::tool_call_view::ToolCallView;

pub struct SessionView {
    conversation: Conversation,
    /// The name of the Agent and its process. `None` when `config.toml` has no Agent to start, and
    /// once the app quits.
    agent: Option<(String, Connection)>,
    prompt: Entity<TextareaState>,
    /// The one the input shows. Setting it again redraws, so only a change does.
    placeholder: SharedString,
    scroll: ScrollHandle,
    /// Whether the conversation stays at its end as it grows. Scrolling away from it stops that.
    following: bool,
    /// Set by a tool call that the user opens or closes.
    toggled: Rc<Cell<bool>>,
    _subscriptions: [Subscription; 2],
}

impl SessionView {
    /// Starts the first Agent of `config` in the current directory.
    pub fn new(config: Config, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut conversation = Conversation::default();
        for problem in config.problems {
            conversation.apply(Event::Failed(format!("config.toml: {problem}")));
        }
        let agent = config.agents.into_iter().next().and_then(|agent| {
            let directory = match std::env::current_dir() {
                Ok(directory) => directory,
                Err(error) => {
                    conversation.apply(Event::Failed(error.to_string()));
                    return None;
                }
            };
            let (connection, events) = connection::connect(&agent, &directory);
            cx.spawn(async move |this, cx| {
                while let Ok(event) = events.recv().await {
                    let applied = this.update(cx, |this, cx| {
                        this.conversation.apply(event);
                        cx.notify();
                    });
                    if applied.is_err() {
                        break;
                    }
                }
            })
            .detach();
            Some((agent.name, connection))
        });
        let prompt = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .submit_on_enter(true)
        });
        prompt.update(cx, |prompt, cx| prompt.focus(window, cx));
        let subscriptions = [
            cx.subscribe_in(&prompt, window, |this, _, event, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.send(window, cx);
                }
            }),
            // Quitting drops no view, and the Agent must not outlive the app.
            cx.on_app_quit(|this, _| {
                this.agent = None;
                async {}
            }),
        ];
        Self {
            conversation,
            agent,
            prompt,
            placeholder: SharedString::default(),
            scroll: ScrollHandle::new(),
            following: true,
            toggled: Rc::default(),
            _subscriptions: subscriptions,
        }
    }

    /// One turn at a time: what is typed while the Agent works stays in the input.
    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.prompt.read(cx).value();
        let Some((_, connection)) = &self.agent else {
            return;
        };
        if text.trim().is_empty() || self.conversation.status() == Status::Working {
            return;
        }
        connection.prompt(text.to_string());
        self.prompt
            .update(cx, |prompt, cx| prompt.set_value("", window, cx));
        self.following = true;
    }

    fn item(index: usize, item: &Item, toggled: &Rc<Cell<bool>>, cx: &App) -> AnyElement {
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
            Item::Reply { text, .. } => TextView::markdown(("reply", index), text.clone())
                .markdown_extensions(MarkdownExtensions::default().raw_html(false))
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
            Item::ToolCall(call) => ToolCallView {
                call: call.clone(),
                toggled: toggled.clone(),
            }
            .into_any_element(),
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

impl Render for SessionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Set here, so that it follows the language.
        let placeholder: SharedString = match &self.agent {
            Some((name, _)) => tr(format!("Message {name}"), format!("{name}에게 메시지")).into(),
            None => tr("No Agent to start", "시작할 Agent가 없습니다").into(),
        };
        if self.placeholder != placeholder {
            self.placeholder = placeholder.clone();
            self.prompt.update(cx, |prompt, cx| {
                prompt.set_placeholder(placeholder, window, cx)
            });
        }
        let working = self.conversation.status() == Status::Working;
        // A scroll that ends at the end, or in a conversation that fits, keeps following.
        // A tool call that opens or closes stays where it is instead: the offset still is that of
        // the layout before it, which was at the end.
        if self.toggled.take() {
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
                    .children(
                        self.conversation
                            .items()
                            .iter()
                            .enumerate()
                            .map(|(index, item)| Self::item(index, item, &self.toggled, cx)),
                    )
                    .when(working, |this| {
                        this.child(
                            div()
                                .text_color(cx.theme().muted_foreground)
                                .child(tr("Working…", "작업 중…")),
                        )
                    }),
            )
            .child(div().p_4().pt_0().child(Textarea::new(&self.prompt)))
    }
}
