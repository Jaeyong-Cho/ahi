//! A Question in the conversation: a form while the Agent waits, and what was answered once it
//! does not.

use ahi::conversation::QuestionOutcome;
use ahi::language::tr;
use ahi::question::{Answer, Draft, Input as Kind, Question};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState},
    radio::Radio,
    v_flex,
};
use gpui_kit::*;

pub enum FormEvent {
    /// The user asks to send these.
    Submit {
        answers: Vec<Answer>,
        /// A key, not a click, which may come while the form is out of sight.
        keyed: bool,
    },
}

/// What the user has entered for a Question that waits.
pub struct QuestionForm {
    id: u64,
    question: Question,
    drafts: Vec<Draft>,
    /// The text input of each of the questions that takes one.
    inputs: Vec<Option<Entity<InputState>>>,
    /// Around the whole form, to tell whether it has the keys.
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<FormEvent> for QuestionForm {}

impl QuestionForm {
    pub fn new(id: u64, question: Question, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        let inputs = question
            .questions
            .iter()
            .enumerate()
            .map(|(index, field)| {
                let typed = match &field.input {
                    Kind::Single { allow_other, .. } | Kind::Multi { allow_other, .. } => {
                        *allow_other
                    }
                    Kind::Text => true,
                    Kind::Confirm => false,
                };
                typed.then(|| {
                    let input = cx.new(|cx| InputState::new(window, cx));
                    subscriptions.push(cx.subscribe(&input, move |this, input, event, cx| {
                        match event {
                            InputEvent::Change => {
                                this.typed(index, input.read(cx).value().to_string(), cx)
                            }
                            InputEvent::PressEnter { .. } => this.submit(true, cx),
                            _ => {}
                        }
                    }));
                    input
                })
            })
            .collect();
        Self {
            id,
            drafts: vec![Draft::default(); question.questions.len()],
            question,
            inputs,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    fn typed(&mut self, index: usize, text: String, cx: &mut Context<Self>) {
        // What the user types for one choice takes the place of the chosen one.
        if matches!(self.question.questions[index].input, Kind::Single { .. }) && !text.is_empty() {
            self.drafts[index].chosen.clear();
        }
        self.drafts[index].typed = text;
        cx.notify();
    }

    /// Chooses `option` of the question at `index`, which holds one only when `single`.
    fn choose(
        &mut self,
        (index, option): (usize, usize),
        single: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let chosen = &mut self.drafts[index].chosen;
        if single {
            *chosen = [option].into();
            self.drafts[index].typed.clear();
            if let Some(input) = &self.inputs[index] {
                input.update(cx, |input, cx| input.set_value("", window, cx));
            }
        } else if !chosen.remove(&option) {
            chosen.insert(option);
        }
        cx.notify();
    }

    fn submit(&mut self, keyed: bool, cx: &mut Context<Self>) {
        if let Some(answers) = self.question.answers(&self.drafts) {
            cx.emit(FormEvent::Submit { answers, keyed });
        }
    }

    fn options(
        &self,
        index: usize,
        options: &[String],
        single: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        options
            .iter()
            .enumerate()
            .map(|(option, label)| {
                let id = SharedString::from(format!("question-{}-{index}-{option}", self.id));
                let checked = self.drafts[index].chosen.contains(&option);
                let choose = cx.listener(move |this, _: &bool, window, cx| {
                    this.choose((index, option), single, window, cx)
                });
                if single {
                    Radio::new(id)
                        .label(label.clone())
                        .checked(checked)
                        .on_click(choose)
                        .into_any_element()
                } else {
                    Checkbox::new(id)
                        .label(label.clone())
                        .checked(checked)
                        .on_click(choose)
                        .into_any_element()
                }
            })
            .collect()
    }

    fn confirm(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let choices = [(true, tr("Yes", "예")), (false, tr("No", "아니요"))];
        h_flex().gap_4().children(choices.map(|(value, label)| {
            let id = SharedString::from(format!("question-{}-{index}-{value}", self.id));
            Radio::new(id)
                .label(label)
                .checked(self.drafts[index].confirmed == Some(value))
                .on_click(cx.listener(move |this, _: &bool, _, cx| {
                    this.drafts[index].confirmed = Some(value);
                    cx.notify();
                }))
        }))
    }
}

impl Render for QuestionForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut fields = Vec::new();
        for (index, field) in self.question.questions.clone().iter().enumerate() {
            let mut shown = v_flex().gap_1().child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(field.prompt.clone()),
            );
            match &field.input {
                Kind::Single { options, .. } => {
                    shown = shown.children(self.options(index, options, true, cx));
                }
                Kind::Multi { options, .. } => {
                    shown = shown.children(self.options(index, options, false, cx));
                }
                Kind::Confirm => shown = shown.child(self.confirm(index, cx)),
                Kind::Text => {}
            }
            if let Some(input) = &self.inputs[index] {
                let placeholder: SharedString = match field.input {
                    Kind::Text => tr("Your answer", "답변"),
                    _ => tr("Or your own answer", "또는 직접 입력"),
                }
                .into();
                // Set here, so that it follows the language.
                input.update(cx, |input, cx| {
                    input.set_placeholder(placeholder, window, cx)
                });
                shown = shown.child(Input::new(input).small());
            }
            fields.push(shown);
        }
        let complete = self.question.answers(&self.drafts).is_some();
        v_flex()
            .track_focus(&self.focus)
            .gap_3()
            .children(fields)
            .child(
                h_flex().child(
                    Button::new(SharedString::from(format!("question-{}-send", self.id)))
                        .primary()
                        .small()
                        .label(tr("Send answer", "답변 보내기"))
                        .disabled(!complete)
                        .on_click(cx.listener(|this, click: &ClickEvent, _, cx| {
                            this.submit(click.is_keyboard(), cx)
                        })),
                ),
            )
    }
}

/// What a Question that waits no more shows below its body: each question and its Answer.
pub fn closed(question: &Question, outcome: &QuestionOutcome, cx: &App) -> impl IntoElement {
    let answers = match outcome {
        QuestionOutcome::Answered(answers) => answers.as_slice(),
        QuestionOutcome::Cancelled => &[],
    };
    v_flex()
        .gap_1()
        .children(question.questions.iter().enumerate().map(|(index, field)| {
            let answer = answers.get(index).map(|answer| match answer {
                Answer::Confirm(true) => tr("Yes", "예").to_owned(),
                Answer::Confirm(false) => tr("No", "아니요").to_owned(),
                Answer::Text(text) => text.clone(),
                Answer::Many(all) => all.join(", "),
            });
            v_flex()
                .child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child(field.prompt.clone()),
                )
                .children(answer)
        }))
}
