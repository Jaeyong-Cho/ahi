//! A Session on screen: its conversation and the composer under it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use ahi::completion::{EXIT, RESUME};
use ahi::conversation::{Item, QuestionOutcome, Status};
use ahi::language::tr;
use ahi::protocol::{PastConversation, ReadOnly, Request};
use ahi::question::Question;
use ahi::registry::{Registry, SessionId};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::IndentInline,
    text::{MarkdownExtensions, TextView, TextViewStyle},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use smol::channel::Sender;

use crate::composer::{Composer, ComposerEvent};
use crate::diagram_view::Diagrams;
use crate::permission_view::PermissionView;
use crate::question_view::{self, FormEvent, QuestionForm};
use crate::spaces_view::confirm_end;
use crate::tool_call_view::ToolCallView;

/// A card that a key is meant for.
enum Reveal {
    /// The permission request that waits.
    Permission,
    /// The end of the form in the item at this index.
    Form(usize),
}

#[derive(Clone, Copy, PartialEq)]
enum Panel {
    Model,
    Usage,
}

pub struct SessionView {
    /// Holds the Session: its conversation.
    registry: Entity<Registry>,
    id: SessionId,
    /// To the Server, which has its Agent.
    requests: Sender<Request>,
    panel: Option<Panel>,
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
    /// Set to scroll a card into view.
    reveal: Option<Reveal>,
    /// What the user has entered for each Question that waits, by its id.
    forms: HashMap<u64, (Entity<QuestionForm>, Subscription)>,
    /// The Question that was the oldest to wait, as last drawn.
    asked: Option<u64>,
    /// Set while the conversation keeps the top of that Question in view, until the user scrolls.
    pinned: bool,
    _subscriptions: [Subscription; 2],
}

impl SessionView {
    pub fn new(
        registry: Entity<Registry>,
        id: SessionId,
        requests: Sender<Request>,
        // Of the Space, when it is on this computer.
        directory: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let composer = cx.new(|cx| Composer::new(directory, window, cx));
        let subscriptions = [
            cx.subscribe_in(
                &composer,
                window,
                |this, _, event, window, cx| match event {
                    ComposerEvent::Submit(text) => this.send(text, window, cx),
                    ComposerEvent::Cancel => this.cancel(cx),
                    ComposerEvent::Resume(past) => this.resume(past, window, cx),
                },
            ),
            cx.observe(&registry, |this, _, cx| {
                this.take_commands(cx);
                cx.notify();
            }),
        ];
        let this = Self {
            registry,
            id,
            requests,
            panel: None,
            composer,
            scroll: ScrollHandle::new(),
            following: true,
            diagrams: Diagrams::new(cx),
            chosen: HashMap::new(),
            toggled: false,
            permission_focus: cx.focus_handle(),
            keyed: None,
            reveal: None,
            forms: HashMap::new(),
            asked: None,
            pinned: false,
            _subscriptions: subscriptions,
        };
        // A Session that another window left may have them already.
        this.take_commands(cx);
        // `claude --resume` asks which conversation it is to be.
        let session = this.registry.read(cx).session(id);
        if session.is_some_and(|s| s.picks && s.conversation.items().is_empty())
            && this
                .requests
                .try_send(Request::Conversations { session: id })
                .is_ok()
        {
            this.composer
                .update(cx, |composer, cx| composer.list_past(cx));
        }
        this
    }

    /// Has the composer complete the commands that the Agent has.
    fn take_commands(&self, cx: &mut Context<Self>) {
        if let Some(session) = self.registry.read(cx).session(self.id) {
            let commands = session.conversation.commands().to_vec();
            self.composer
                .update(cx, |composer, cx| composer.set_commands(&commands, cx));
        }
    }

    /// Puts the cursor in the prompt input.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.composer
            .update(cx, |composer, cx| composer.focus(window, cx));
    }

    /// One turn at a time: what is typed while the Agent works stays in the input. `/exit` is
    /// taken at any time.
    fn send(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if text.trim().strip_prefix('/') == Some(EXIT) {
            self.composer
                .update(cx, |composer, cx| composer.clear(window, cx));
            return self.exit(window, cx);
        }
        let Some(session) = self.registry.read(cx).session(self.id) else {
            return;
        };
        if text.trim().is_empty()
            || session.conversation.status().turn_open()
            || session.read_only.is_some()
        {
            return;
        }
        let resume = text.trim().strip_prefix('/') == Some(RESUME);
        let request = if resume {
            Request::Conversations { session: self.id }
        } else {
            Request::Prompt {
                session: self.id,
                text: text.to_string(),
            }
        };
        // It fails once the Server is gone, and the text stays.
        if self.requests.try_send(request).is_err() {
            return;
        }
        self.composer.update(cx, |composer, cx| {
            composer.clear(window, cx);
            if resume {
                composer.list_past(cx);
            }
        });
        self.following = true;
        self.pinned = false;
    }

    /// Closes this Session and its Children, asking first when that ends a turn.
    fn exit(&self, window: &mut Window, cx: &mut Context<Self>) {
        let registry = self.registry.read(cx);
        let Some((space, session)) = registry.space_of(self.id).zip(registry.session(self.id))
        else {
            return;
        };
        let current = self.id;
        let request = move || Request::Close { session: current };
        if !space.busy(session) {
            let _ = self.requests.try_send(request());
            return;
        }
        let title = tr("Close this Session?", "이 Session을 닫을까요?");
        let ok = tr("Close Session", "Session 닫기");
        confirm_end(title.into(), ok, request, self.requests.clone(), window, cx);
    }

    /// Has `past` open in place of this Session, asking first when that ends a turn below it.
    fn resume(&self, past: &PastConversation, window: &mut Window, cx: &mut Context<Self>) {
        let registry = self.registry.read(cx);
        let Some((space, session)) = registry.space_of(self.id).zip(registry.session(self.id))
        else {
            return;
        };
        let (current, conversation) = (self.id, past.id.clone());
        let request = move || Request::Resume {
            session: current,
            conversation: conversation.clone(),
        };
        // One that is open is only selected, and nothing closes.
        if past.open || !space.busy(session) {
            let _ = self.requests.try_send(request());
            return;
        }
        let title = tr(
            "Close this Session and open the other?",
            "이 Session을 닫고 다른 대화를 열까요?",
        );
        let ok = tr("Close and open", "닫고 열기");
        confirm_end(title.into(), ok, request, self.requests.clone(), window, cx);
    }

    /// What `/resume` of this Session has to pick from.
    pub fn listed(
        &mut self,
        conversations: Vec<PastConversation>,
        problem: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.composer.update(cx, |composer, cx| {
            composer.listed(conversations, problem, cx)
        });
    }

    /// Puts a prompt that the Server did not take back into the input.
    pub fn take_back(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.composer
            .update(cx, |composer, cx| composer.put_back(text, window, cx));
    }

    fn cancel(&self, cx: &App) {
        if let Some(session) = self.registry.read(cx).session(self.id)
            && session.conversation.status().turn_open()
        {
            let session = self.id;
            let _ = self.requests.try_send(Request::Cancel { session });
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
            self.reveal = Some(Reveal::Permission);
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
            self.reveal = Some(Reveal::Permission);
            cx.notify();
        }
        seen
    }

    /// Whether the user sees the end of the card at `index`, where its form is sent from, and all
    /// of it when it fits. Otherwise scrolls it into view, so that the next key press can send.
    fn see_form(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        let view = self.scroll.bounds();
        let seen = self.scroll.bounds_for_item(index).is_some_and(|card| {
            let top = card.top() + self.scroll.offset().y;
            let bottom = top + card.size.height;
            bottom <= view.bottom() + px(1.)
                && bottom > view.top()
                && (top >= view.top() - px(1.) || card.size.height > view.size.height)
        });
        if !seen {
            self.reveal = Some(Reveal::Form(index));
            cx.notify();
        }
        seen
    }

    /// Makes the form of each Question that waits, and drops those of the others.
    fn update_forms(
        &mut self,
        waiting: &[(usize, u64, Question)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut focused = false;
        self.forms.retain(|id, (form, _)| {
            let waits = waiting.iter().any(|(_, waiting, _)| waiting == id);
            focused |= !waits && form.read(cx).has_focus(window, cx);
            waits
        });
        for (_, id, question) in waiting {
            let id = *id;
            if self.forms.contains_key(&id) {
                continue;
            }
            let form = cx.new(|cx| QuestionForm::new(id, question.clone(), window, cx));
            let subscription = cx.subscribe(&form, move |this, _, event, cx| {
                let FormEvent::Submit { answers, keyed } = event;
                let index = this.registry.read(cx).session(this.id).and_then(|session| {
                    let items = session.conversation.items();
                    items.iter().position(|item| {
                        matches!(item, Item::Question { id: asked, outcome: None, .. } if *asked == id)
                    })
                });
                // A key may be meant for something else that the user looks at.
                if index.is_some_and(|index| !*keyed || this.see_form(index, cx)) {
                    let _ = this.requests.try_send(Request::Submit {
                        session: this.id,
                        question: id,
                        answers: answers.clone(),
                    });
                    this.following = true;
                    this.pinned = false;
                }
            });
            self.forms.insert(id, (form, subscription));
        }
        // The prompt takes the keys back from a form that is gone.
        if focused {
            self.composer
                .update(cx, |composer, cx| composer.focus(window, cx));
        }
    }

    fn question(
        &self,
        index: usize,
        id: u64,
        question: &Question,
        outcome: Option<&QuestionOutcome>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let heading = match outcome {
            None => tr("Question", "질문"),
            Some(QuestionOutcome::Answered(_)) => tr("Answered", "답변함"),
            Some(QuestionOutcome::Cancelled) => tr("Cancelled", "취소됨"),
        };
        v_flex()
            .px_3()
            .py_2()
            .gap_2()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(match outcome {
                None => cx.theme().warning,
                Some(_) => cx.theme().border,
            })
            .child(div().font_weight(FontWeight::BOLD).child(heading))
            .when(!question.body.trim().is_empty(), |this| {
                this.child(
                    TextView::markdown(("question", index), question.body.clone())
                        .style(reply_style())
                        .markdown_extensions(
                            self.diagrams
                                .extend(MarkdownExtensions::default().raw_html(false), true),
                        ),
                )
            })
            .map(|this| match outcome {
                Some(outcome) => this.child(question_view::closed(question, outcome, cx)),
                None => this.children(self.forms.get(&id).map(|(form, _)| form.clone())),
            })
            .into_any_element()
    }

    fn answer(&self, request: u64, choice: &str) {
        let _ = self.requests.try_send(Request::Answer {
            session: self.id,
            request,
            choice: choice.to_string(),
        });
    }

    fn item(&self, index: usize, item: &Item, cx: &Context<Self>) -> AnyElement {
        match item {
            Item::Question {
                id,
                question,
                outcome,
            } => self.question(index, *id, question, outcome.as_ref(), cx),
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
                    on_choose: Rc::new(move |choice, _, cx| view.read(cx).answer(request, choice)),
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

fn status_line(
    c: &ahi::conversation::Conversation,
    panel: Option<Panel>,
    cx: &Context<SessionView>,
) -> Div {
    let context = c
        .context
        .map(|(used, size)| format!("{:.0}%", 100.0 * used as f64 / size as f64))
        .unwrap_or("—".into());
    let count = |v: Option<u64>| v.map(|n| n.to_string()).unwrap_or("—".into());
    let tokens = c.tokens.as_ref();
    let models = c
        .settings
        .iter()
        .map(|s| {
            let current = s
                .choices
                .iter()
                .find(|(v, _)| v == &s.current)
                .map(|(_, n)| n.as_str())
                .unwrap_or(&s.current);
            if s.toggle {
                format!("{}: {current}", s.name)
            } else {
                current.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" · ");
    let models = if models.is_empty() {
        tr("Model —", "모델 —").to_owned()
    } else {
        format!("{models} ▾")
    };
    let meters = c
        .quota
        .iter()
        .map(|m| {
            format!(
                "{} {}",
                m.name,
                m.percent.map(|p| format!("{p:.0}%")).unwrap_or("—".into())
            )
        })
        .collect::<Vec<_>>();
    let quota = if meters.is_empty() {
        tr("Account —", "계정 —").to_owned()
    } else {
        meters.join(" · ")
    };
    let total = count(tokens.map(|t| t.total));
    let summary = tr(
        format!("Context {context}     Session {total} tokens     {quota}"),
        format!("컨텍스트 {context}     세션 {total} 토큰     {quota}"),
    );
    let mut buttons = h_flex().flex_wrap().gap_1();
    for (kind, id, label, name) in [
        (
            Panel::Model,
            "model",
            models,
            tr("Model settings", "모델 설정"),
        ),
        (Panel::Usage, "usage", summary, tr("Usage", "사용량")),
    ] {
        buttons = buttons.child(
            Button::new(id)
                .ghost()
                .xsmall()
                .label(label)
                .accessibility_label(name)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.panel = (this.panel != Some(kind)).then_some(kind);
                    if this.panel.is_some() {
                        let _ = this
                            .requests
                            .try_send(Request::Inspect { session: this.id });
                    }
                    cx.notify();
                })),
        );
    }
    let mut line = v_flex()
        .px_4()
        .pb_2()
        .gap_1()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(buttons);
    if let Some(error) = &c.setting_error {
        line = line.child(error.clone());
    }
    if !c.default_failures.is_empty() {
        line = line
            .child(tr(
                "Some Agent Model Defaults or Session settings could not be applied.",
                "일부 Agent Model Defaults 또는 Session 설정을 적용하지 못했습니다.",
            ))
            .child(
                v_flex()
                    .id("agent-default-failures")
                    .max_h(px(72.))
                    .overflow_y_scroll()
                    .children(c.default_failures.iter().cloned()),
            );
    }
    match panel {
        None => return line,
        Some(Panel::Model) => return line.child(model_settings(c, cx)),
        Some(Panel::Usage) => {}
    }
    let input = count(tokens.and_then(|t| t.input));
    let output = count(tokens.and_then(|t| t.output));
    let cost = c.cost.as_deref().unwrap_or("—");
    let mut details = v_flex()
        .id("usage-details")
        .max_h(px(190.))
        .overflow_y_scroll()
        .gap_1()
        .child(tr(
            format!("Input {input}   Output {output}   Cost {cost}"),
            format!("입력 {input}   출력 {output}   비용 {cost}"),
        ));
    for (meter, label) in c.quota.iter().zip(meters) {
        let reset = meter.reset.as_deref().unwrap_or("—");
        details = details.child(tr(
            format!("{label}   Resets {reset}"),
            format!("{label}   초기화 {reset}"),
        ));
    }
    line.child(details)
}

fn model_settings(
    c: &ahi::conversation::Conversation,
    cx: &Context<SessionView>,
) -> impl IntoElement {
    let mut details = v_flex()
        .id("model-settings")
        .max_h(px(190.))
        .overflow_y_scroll()
        .gap_1();
    if c.settings.is_empty() {
        details = details.child(tr(
            "No model settings available.",
            "사용 가능한 모델 설정이 없습니다.",
        ));
    }
    for (index, s) in c.settings.iter().enumerate() {
        details = details.child(match s.name.as_str() {
            "Model" => tr("Model", "모델").to_owned(),
            "Reasoning Effort" | "Reasoning effort" | "Effort" => {
                tr("Reasoning effort", "추론 강도").to_owned()
            }
            "Context window size" | "Context Window Size" => {
                tr("Context window size", "컨텍스트 창 크기").to_owned()
            }
            _ => s.name.clone(),
        });
        let mut choices = h_flex().flex_wrap().gap_1();
        for (i, (value, name)) in s.choices.iter().enumerate() {
            let id = s.id.clone();
            let value = value.clone();
            let label = if value == s.current {
                format!("✓ {name}")
            } else {
                name.clone()
            };
            choices = choices.child(
                Button::new((SharedString::from(format!("setting-{index}")), i))
                    .ghost()
                    .xsmall()
                    .label(label)
                    .accessibility_label(name.clone())
                    .on_click(cx.listener(move |this, _, _, _| {
                        let _ = this.requests.try_send(Request::Select {
                            session: this.id,
                            id: id.clone(),
                            value: value.clone(),
                        });
                    })),
            );
        }
        details = details.child(choices);
    }
    let actions = h_flex()
        .gap_1()
        .child(
            Button::new("save-agent-defaults")
                .ghost()
                .xsmall()
                .label(tr(
                    "Save as Agent Model Defaults",
                    "Agent Model Defaults로 저장",
                ))
                .disabled(c.settings.is_empty())
                .on_click(cx.listener(|this, _, _, _| {
                    let _ = this
                        .requests
                        .try_send(Request::SaveAgentDefaults { session: this.id });
                })),
        )
        .child(
            Button::new("clear-agent-defaults")
                .ghost()
                .xsmall()
                .label(tr(
                    "Clear Agent Model Defaults",
                    "Agent Model Defaults 해제",
                ))
                .on_click(cx.listener(|this, _, _, _| {
                    let _ = this
                        .requests
                        .try_send(Request::ClearAgentDefaults { session: this.id });
                })),
        );
    let picker = v_flex().gap_1().child(details).child(actions);
    picker.children(c.defaults_feedback.iter().cloned())
}

impl Render for SessionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let waiting: Vec<(usize, u64, Question)> = self
            .registry
            .read(cx)
            .session(self.id)
            .map(|session| {
                let items = session.conversation.items().iter().enumerate();
                items
                    .filter_map(|(index, item)| match item {
                        Item::Question {
                            id,
                            question,
                            outcome: None,
                        } => Some((index, *id, question.clone())),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.update_forms(&waiting, window, cx);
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
            self.reveal = Some(Reveal::Permission);
        }
        // A new Question is read from its top, unless the user is reading something else.
        let asked = waiting.first().map(|(_, id, _)| *id);
        if std::mem::replace(&mut self.asked, asked) != asked {
            self.pinned = asked.is_some() && self.following;
        }
        let pinned_item = waiting
            .first()
            .map(|(index, ..)| *index)
            .filter(|_| self.pinned);
        // The index of the card, and whether it is a form.
        let reveal = self.reveal.take().and_then(|reveal| match reveal {
            Reveal::Form(index) => Some((index, true)),
            Reveal::Permission => session
                .conversation
                .items()
                .iter()
                .position(|item| matches!(item, Item::Permission(p) if p.outcome.is_none()))
                .map(|index| (index, false)),
        });
        // The card that had the keys is closed: the prompt takes them back.
        let answered = session.conversation.pending_permission().is_none()
            && self.permission_focus.is_focused(window);
        let read_only = session.read_only.map(|why| match why {
            ReadOnly::AgentCannotContinue => tr(
                format!("Read only: {name} cannot continue this Session."),
                format!("읽기 전용: {name}은(는) 이 Session을 이어갈 수 없습니다."),
            ),
            ReadOnly::NoSuchAgent => tr(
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
        let line = status_line(&session.conversation, self.panel, cx);
        self.composer.update(cx, |composer, cx| {
            composer.set_placeholder(placeholder, window, cx);
            if answered {
                composer.focus(window, cx);
            }
        });
        // A scroll that ends at the end, or in a conversation that fits, keeps following.
        // A tool call that opens or closes stays where it is instead: the offset still is that of
        // the layout before it, which was at the end.
        if let Some((index, form)) = reveal {
            self.following = false;
            self.pinned = false;
            let view = self.scroll.bounds();
            match self.scroll.bounds_for_item(index) {
                // A form is sent from its end. A permission request is read from its top.
                Some(card) if form && card.size.height > view.size.height => {
                    let mut offset = self.scroll.offset();
                    offset.y = view.bottom() - card.bottom();
                    self.scroll.set_offset(offset);
                }
                // The least it takes to show all of the card, or its top when it does not fit.
                _ => self.scroll.scroll_to_item(index),
            }
        } else if std::mem::take(&mut self.toggled) {
            self.following = false;
            self.pinned = false;
        } else {
            self.following |= self.scroll.max_offset().y + self.scroll.offset().y <= px(1.);
        }
        // On every frame: Markdown is parsed off this thread, and grows after its event.
        if let Some(index) = pinned_item.filter(|_| reveal.is_none()) {
            self.scroll.scroll_to_top_of_item(index);
        } else if self.following {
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
                    .on_scroll(cx.listener(|this, _, _, _| {
                        this.following = false;
                        this.pinned = false;
                    }))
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
                None => this.child(self.composer.clone()).child(line),
            })
    }
}
