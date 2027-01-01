//! Where the user writes the prompt, with what `/` and `@` in it complete to listed above it.

use std::path::PathBuf;

use ahi::completion::{self, Kind, Token};
use ahi::connection::Command;
use gpui_kit::component::{
    ActiveTheme as _, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Enter, Escape, IndentInline, InputEvent, MoveDown, MoveUp, Textarea, TextareaState},
    v_flex,
};
use gpui_kit::*;

/// The most choices listed at once. The rest scroll into view as the selection moves.
const LISTED: usize = 8;

pub enum ComposerEvent {
    /// `Enter` on this text. It stays until [`Composer::clear`].
    Submit(SharedString),
    /// `Esc` with nothing else to close.
    Cancel,
}

/// The choices for the token at the cursor, never none.
struct Menu {
    token: Token,
    choices: Vec<Choice>,
    selected: usize,
}

struct Choice {
    value: String,
    description: String,
}

pub struct Composer {
    prompt: Entity<TextareaState>,
    /// The one the input shows. Setting it again redraws, so only a change does.
    placeholder: SharedString,
    commands: Vec<Command>,
    /// The directory of the Space, whose files `@` completes to. `None` when it is on another
    /// machine.
    directory: Option<PathBuf>,
    files: Vec<String>,
    /// Where the `@` started that `files` was listed for. Each new one lists them again.
    listed_for: Option<usize>,
    selected: usize,
    /// Where the token started whose list `Esc` closed.
    dismissed: Option<usize>,
    _subscription: Subscription,
}

impl EventEmitter<ComposerEvent> for Composer {}

impl Composer {
    pub fn new(directory: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let prompt = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .submit_on_enter(true)
        });
        let subscription = cx.subscribe(&prompt, |this, prompt, event, cx| match event {
            InputEvent::PressEnter { shift: false, .. } => {
                cx.emit(ComposerEvent::Submit(prompt.read(cx).value()));
            }
            InputEvent::Change => this.changed(cx),
            _ => {}
        });
        Self {
            prompt,
            placeholder: SharedString::default(),
            commands: Vec::new(),
            directory,
            files: Vec::new(),
            listed_for: None,
            selected: 0,
            dismissed: None,
            _subscription: subscription,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.prompt
            .update(cx, |prompt, cx| prompt.focus(window, cx));
    }

    pub fn is_empty(&self, cx: &App) -> bool {
        let prompt = self.prompt.read(cx);
        prompt.value().is_empty() && !prompt.is_composing()
    }

    pub fn value(&self, cx: &App) -> SharedString {
        self.prompt.read(cx).value()
    }

    pub fn set_placeholder(
        &mut self,
        placeholder: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.placeholder != placeholder {
            self.placeholder = placeholder.clone();
            self.prompt.update(cx, |prompt, cx| {
                prompt.set_placeholder(placeholder, window, cx)
            });
        }
    }

    pub fn set_commands(&mut self, commands: &[Command], cx: &mut Context<Self>) {
        if self.commands != commands {
            self.commands = commands.to_vec();
            cx.notify();
        }
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt
            .update(cx, |prompt, cx| prompt.set_value("", window, cx));
        self.listed_for = None;
        self.dismissed = None;
    }

    /// Has the input hold `text` again, ahead of what was typed since it was submitted.
    pub fn put_back(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt.update(cx, |prompt, cx| {
            let typed = prompt.value();
            let value = if typed.is_empty() {
                text.to_owned()
            } else {
                format!("{text}\n{typed}")
            };
            let end = value.len();
            prompt.set_value(value, window, cx);
            // `set_value` leaves the cursor of a multi-line input at the start.
            prompt.set_selected_range(end..end, cx);
        });
    }

    fn token(&self, cx: &App) -> Option<Token> {
        let prompt = self.prompt.read(cx);
        completion::token(&prompt.value(), prompt.cursor())
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        let token = self.token(cx);
        let start = token.as_ref().map(|token| token.range.start);
        self.selected = 0;
        if self.dismissed != start {
            self.dismissed = None;
        }
        let file_start = start.filter(|_| token.is_some_and(|token| token.kind == Kind::File));
        if file_start.is_some()
            && file_start != self.listed_for
            && let Some(directory) = self.directory.clone()
        {
            let files = cx
                .background_executor()
                .spawn(async move { completion::files(&directory) });
            cx.spawn(async move |this, cx| {
                let files = files.await;
                let _ = this.update(cx, |this, cx| {
                    this.files = files;
                    cx.notify();
                });
            })
            .detach();
        }
        self.listed_for = file_start;
        cx.notify();
    }

    fn menu(&self, cx: &App) -> Option<Menu> {
        let token = self.token(cx)?;
        if self.dismissed == Some(token.range.start) {
            return None;
        }
        let candidates: Vec<&str> = match token.kind {
            Kind::Command => self.commands.iter().map(|c| c.name.as_str()).collect(),
            Kind::File => self.files.iter().map(String::as_str).collect(),
        };
        let choices: Vec<Choice> = completion::matches(&token.query, &candidates)
            .into_iter()
            .map(|value| Choice {
                value: value.to_owned(),
                description: match token.kind {
                    Kind::Command => self
                        .commands
                        .iter()
                        .find(|command| command.name == value)
                        .map(|command| command.description.clone())
                        .unwrap_or_default(),
                    Kind::File => String::new(),
                },
            })
            .collect();
        let last = choices.len().checked_sub(1)?;
        Some(Menu {
            token,
            selected: self.selected.min(last),
            choices,
        })
    }

    fn select(&mut self, step: isize, cx: &mut Context<Self>) {
        if let Some(menu) = self.menu(cx) {
            let length = menu.choices.len() as isize;
            self.selected = (menu.selected as isize + step).rem_euclid(length) as usize;
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn accept(&mut self, token: &Token, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.dismissed = Some(token.range.start);
        self.prompt.update(cx, |prompt, cx| {
            let replacement = completion::replacement(token, &prompt.value(), value);
            prompt.set_selected_range(token.range.clone(), cx);
            prompt.replace(replacement, window, cx);
            prompt.focus(window, cx);
        });
        cx.notify();
    }

    /// Whether the word at the cursor already reads as `value` chosen, so that there is nothing to
    /// complete.
    fn is_typed(&self, token: &Token, value: &str, cx: &App) -> bool {
        let text = self.prompt.read(cx).value();
        text[token.range.clone()] == *completion::replacement(token, &text, value).trim_end()
    }

    fn enter(&mut self, enter: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        // `Shift+Enter` is a new line.
        if enter.shift {
            return;
        }
        if let Some(menu) = self.menu(cx) {
            let value = &menu.choices[menu.selected].value;
            if !self.is_typed(&menu.token, value, cx) {
                self.accept(&menu.token, value, window, cx);
                cx.stop_propagation();
            }
        }
    }

    fn escape(&mut self, cx: &mut Context<Self>) {
        // It ends the composition of the input method, and nothing else.
        if self.prompt.read(cx).is_composing() {
            return;
        }
        match self.menu(cx) {
            Some(menu) => {
                self.dismissed = Some(menu.token.range.start);
                cx.stop_propagation();
                cx.notify();
            }
            None => cx.emit(ComposerEvent::Cancel),
        }
    }

    fn list(&self, menu: Menu, cx: &mut Context<Self>) -> impl IntoElement {
        let first = menu.selected.saturating_sub(LISTED - 1);
        v_flex()
            .mb_2()
            .p_1()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .children(
                menu.choices
                    .into_iter()
                    .enumerate()
                    .skip(first)
                    .take(LISTED)
                    .map(|(index, choice)| {
                        let label = match menu.token.kind {
                            Kind::Command => format!("/{}", choice.value),
                            Kind::File => choice.value.clone(),
                        };
                        let token = menu.token.clone();
                        // A child of the full width, as a button centres its label.
                        let row = h_flex().w_full().gap_2().child(label.clone()).child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(cx.theme().muted_foreground)
                                .child(choice.description),
                        );
                        Button::new(("completion", index))
                            .ghost()
                            .small()
                            .w_full()
                            .selected(index == menu.selected)
                            .accessibility_label(label)
                            .child(row)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.accept(&token, &choice.value, window, cx)
                            }))
                    }),
            )
    }
}

impl Render for Composer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let menu = self.menu(cx);
        // Captured, so that the list has its keys before the input does.
        v_flex()
            .p_4()
            .pt_0()
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.select(-1, cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.select(1, cx)))
            .capture_action(cx.listener(Self::enter))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                if let Some(menu) = this.menu(cx) {
                    let value = &menu.choices[menu.selected].value;
                    this.accept(&menu.token, value, window, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| this.escape(cx)))
            .children(menu.map(|menu| self.list(menu, cx).into_any_element()))
            .child(Textarea::new(&self.prompt))
    }
}
