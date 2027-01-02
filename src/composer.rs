//! The box where the user writes the prompt and attaches images to it, with what `/` and `@` in it
//! complete to listed above it, and the past conversations that `/resume` picks from.

use std::fs::File;
use std::io::{self, Read as _};
use std::path::PathBuf;
use std::sync::Arc;

use ahi::completion::{self, CLEAR, EXIT, Kind, NEW, OWN, RESUME, Token};
use ahi::connection::Command;
use ahi::language::tr;
use ahi::prompt::{self, Composed, ImageKind, MOST_BYTES, Picture, Refusal};
use ahi::protocol::PastConversation;
use chrono::{DateTime, Local};
use gpui_kit::assets::IconName as Asset;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Enter, Escape, IndentInline, InputEvent, MoveDown, MoveUp, Textarea, TextareaState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::image_view;
use crate::session_view::one_row;

/// The most choices listed at once. The rest scroll into view as the selection moves.
const LISTED: usize = 8;

/// The fewest rows of the input, and the most it grows to before it scrolls.
const LEFT_ROWS: (usize, usize) = (2, 12);
/// In a Pane, which is low: as many as fit one of three in the smallest window that the screen
/// checks use, and one while a list needs the room.
const PANE_ROWS: (usize, usize) = (1, 3);
const PANE_ROWS_BESIDE_LIST: (usize, usize) = (1, 1);
/// The side of a small image in a Pane.
const PANE_IMAGE: Pixels = px(40.);

pub enum ComposerEvent {
    /// `Enter`, or the send or queue button, on this text. It stays until [`Composer::clear`].
    Submit(SharedString),
    /// The stop button, or `Esc` with nothing else to close.
    Cancel,
    /// The user picked this of those given to [`Composer::listed`].
    Resume(PastConversation),
    /// Why what the user just did was not done.
    Refused(&'static str),
}

/// What a file that was pasted, dropped or chosen turned out to be.
enum Attached {
    /// With no more of one that is too large than it takes to tell.
    Image(Vec<u8>),
    /// Any other file, which the Agent reads by its path.
    File(PathBuf),
}

impl Attached {
    /// Reads the file no further than its first bytes unless they say that it is an image.
    fn read(path: PathBuf) -> Self {
        let read = || -> io::Result<Option<Vec<u8>>> {
            let mut file = File::open(&path)?;
            let mut data = Vec::new();
            (&mut file).take(12).read_to_end(&mut data)?;
            if ImageKind::of(&data).is_none() {
                return Ok(None);
            }
            file.take(MOST_BYTES as u64).read_to_end(&mut data)?;
            Ok(Some(data))
        };
        // One that cannot be read, such as a directory, is the Agent's to report.
        match read() {
            Ok(Some(data)) => Self::Image(data),
            Ok(None) | Err(_) => Self::File(path),
        }
    }
}

/// What `Enter` does with the text of the input.
#[derive(Clone, Copy)]
pub enum OnEnter {
    /// It is a prompt for the Agent, which waits while a turn is open.
    Prompt,
    /// It is done at once, whether or not a turn is open.
    Act,
    /// The text stays.
    Keep,
}

/// What the button of the box does.
enum ButtonAction {
    /// `ready` when there is something that `Enter` takes.
    Send {
        ready: bool,
    },
    Queue,
    Stop,
}

impl ButtonAction {
    fn of(turn_open: bool, to_send: bool, on_enter: OnEnter) -> Self {
        match (turn_open, to_send, on_enter) {
            (true, false, _) => Self::Stop,
            (_, false, _) | (_, _, OnEnter::Keep) => Self::Send { ready: false },
            (true, true, OnEnter::Prompt) => Self::Queue,
            _ => Self::Send { ready: true },
        }
    }
}

/// What `/resume` has to pick from.
enum Past {
    Listing,
    Listed {
        conversations: Vec<PastConversation>,
        problem: Option<String>,
    },
}

/// The choices to list above the input, never none.
struct Menu {
    /// The one at the cursor that they complete. `None` when they are past conversations.
    token: Option<Token>,
    choices: Vec<Choice>,
    selected: usize,
}

#[derive(Clone)]
struct Choice {
    value: String,
    description: String,
    past: Option<PastConversation>,
}

pub struct Composer {
    prompt: Entity<TextareaState>,
    /// Set in a Pane, which is narrow and may be low: the box is tighter there, its input grows
    /// less and its attached images are smaller.
    pub in_pane: bool,
    /// The rows of the input, as they were last given.
    rows: (usize, usize),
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
    /// Of the list, which scrolls where a low Pane has no room for all of it.
    scroll: ScrollHandle,
    /// Set from a turn of the wheel over the list until the mark moves.
    wheeled: bool,
    /// Where the token started whose list `Esc` closed.
    dismissed: Option<usize>,
    /// Set while `/resume` picks: the input then filters what it lists.
    past: Option<Past>,
    turn_open: bool,
    /// Those attached to the prompt, in order.
    images: Vec<(ImageKind, Arc<Image>)>,
    /// As of the Conversation of the Session.
    takes_images: Option<bool>,
    /// The files of the drag over the window, until it is released or leaves.
    dragged: Option<ExternalPaths>,
    /// That of the text as last drawn.
    on_enter: OnEnter,
    /// What the owner puts in the row under the input, for the next frame.
    controls: Option<AnyElement>,
    _subscription: Subscription,
}

impl EventEmitter<ComposerEvent> for Composer {}

impl Composer {
    pub fn new(directory: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let prompt = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(LEFT_ROWS.0, LEFT_ROWS.1)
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
            in_pane: false,
            rows: LEFT_ROWS,
            placeholder: SharedString::default(),
            commands: Vec::new(),
            directory,
            files: Vec::new(),
            listed_for: None,
            selected: 0,
            scroll: ScrollHandle::new(),
            wheeled: false,
            dismissed: None,
            past: None,
            turn_open: false,
            images: Vec::new(),
            takes_images: None,
            dragged: None,
            on_enter: OnEnter::Prompt,
            controls: None,
            _subscription: subscription,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.prompt
            .update(cx, |prompt, cx| prompt.focus(window, cx));
    }

    pub fn is_empty(&self, cx: &App) -> bool {
        let prompt = self.prompt.read(cx);
        prompt.value().is_empty() && !prompt.is_composing() && self.images.is_empty()
    }

    pub fn has_images(&self) -> bool {
        !self.images.is_empty()
    }

    /// The attached images, as a prompt takes them.
    pub fn pictures(&self) -> Vec<Picture> {
        let images = self.images.iter();
        images
            .map(|(mime, image)| Picture {
                mime: *mime,
                data: image.bytes.clone(),
            })
            .collect()
    }

    pub fn clear_images(&mut self, cx: &mut Context<Self>) {
        self.images.clear();
        cx.notify();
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

    /// Fills the row under the input. Called on every frame: the render takes the element.
    pub fn set_row(
        &mut self,
        controls: AnyElement,
        turn_open: bool,
        on_enter: OnEnter,
        takes_images: Option<bool>,
    ) {
        self.takes_images = takes_images;
        self.controls = Some(controls);
        self.turn_open = turn_open;
        self.on_enter = on_enter;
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

    /// Waits for the past conversations to pick from.
    pub fn list_past(&mut self, cx: &mut Context<Self>) {
        self.past = Some(Past::Listing);
        self.mark(0);
        cx.notify();
    }

    /// The conversations that came, unless the user no longer waits for them.
    pub fn listed(
        &mut self,
        conversations: Vec<PastConversation>,
        problem: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.past.is_some() {
            self.past = Some(Past::Listed {
                conversations,
                problem,
            });
            cx.notify();
        }
    }

    /// Has the input hold `back` again, ahead of what was typed and attached since it was
    /// submitted.
    pub fn put_back(&mut self, back: Composed, window: &mut Window, cx: &mut Context<Self>) {
        let images = back.images.into_iter();
        let images = images.map(|picture| (picture.mime, image_view::shown(picture)));
        self.images.splice(0..0, images);
        cx.notify();
        let text = back.text;
        if text.is_empty() {
            return;
        }
        self.prompt.update(cx, |prompt, cx| {
            let typed = prompt.value();
            let value = if typed.is_empty() {
                text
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
        self.mark(0);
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

    /// Whether a list is open above the input, or `/resume` waits for one. A low Pane then has
    /// room for nothing else above the box, and for no attached images in it.
    pub fn is_listing(&self, cx: &App) -> bool {
        self.past.is_some() || self.menu(cx).is_some()
    }

    fn menu(&self, cx: &App) -> Option<Menu> {
        let (token, choices) = match &self.past {
            Some(past) => (None, self.past_choices(past, cx)),
            None => {
                let token = self.token(cx)?;
                if self.dismissed == Some(token.range.start) {
                    return None;
                }
                let choices = self.completions(&token);
                (Some(token), choices)
            }
        };
        let last = choices.len().checked_sub(1)?;
        Some(Menu {
            token,
            selected: self.selected.min(last),
            choices,
        })
    }

    fn completions(&self, token: &Token) -> Vec<Choice> {
        let candidates: Vec<&str> = match token.kind {
            Kind::Command => {
                let agents = self.commands.iter().map(|c| c.name.as_str());
                let agents = agents.filter(|name| !OWN.contains(name));
                OWN.into_iter().chain(agents).collect()
            }
            Kind::File => self.files.iter().map(String::as_str).collect(),
        };
        completion::matches(&token.query, &candidates)
            .into_iter()
            .map(|value| Choice {
                value: value.to_owned(),
                description: match token.kind {
                    Kind::Command if value == RESUME => tr(
                        "Open a past conversation here",
                        "지난 대화를 이 자리에서 열기",
                    )
                    .to_owned(),
                    Kind::Command if value == CLEAR || value == NEW => {
                        tr("Start a new Session here", "이 자리에서 새 Session 시작").to_owned()
                    }
                    Kind::Command if value == EXIT => {
                        tr("Close this Session", "이 Session 닫기").to_owned()
                    }
                    Kind::Command => self
                        .commands
                        .iter()
                        .find(|command| command.name == value)
                        .map(|command| command.description.clone())
                        .unwrap_or_default(),
                    Kind::File => String::new(),
                },
                past: None,
            })
            .collect()
    }

    /// Those whose title holds what the input does, in the order they came.
    fn past_choices(&self, past: &Past, cx: &App) -> Vec<Choice> {
        let Past::Listed { conversations, .. } = past else {
            return Vec::new();
        };
        let query = self.prompt.read(cx).value().to_lowercase();
        conversations
            .iter()
            .filter_map(|past| {
                let title = past.title.as_deref().unwrap_or_default();
                let title = match title.trim().lines().next() {
                    Some(line) => line.to_owned(),
                    None => tr("Untitled", "제목 없음").to_owned(),
                };
                if !title.to_lowercase().contains(&query) {
                    return None;
                }
                let when = past.changed.and_then(|at| {
                    let at = DateTime::from_timestamp_millis(at.try_into().ok()?)?;
                    Some(at.with_timezone(&Local).format("%m-%d %H:%M").to_string())
                });
                let open = past.open.then(|| tr("open", "열림").to_owned());
                let description: Vec<String> = when.into_iter().chain(open).collect();
                Some(Choice {
                    value: title,
                    description: description.join(" · "),
                    past: Some(past.clone()),
                })
            })
            .collect()
    }

    fn select(&mut self, step: isize, cx: &mut Context<Self>) {
        if let Some(menu) = self.menu(cx) {
            let length = menu.choices.len() as isize;
            self.mark((menu.selected as isize + step).rem_euclid(length) as usize);
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// Marks the choice at `index`, and scrolls its row into view.
    fn mark(&mut self, index: usize) {
        self.selected = index;
        self.wheeled = false;
        // The list starts with the first that it shows.
        self.scroll.scroll_to_item(index.min(LISTED - 1));
    }

    /// Picks the selected one of `menu`, or completes with it.
    fn choose_selected(&mut self, mut menu: Menu, window: &mut Window, cx: &mut Context<Self>) {
        let choice = menu.choices.swap_remove(menu.selected);
        self.choose(menu.token.as_ref(), choice, window, cx);
    }

    fn choose(
        &mut self,
        token: Option<&Token>,
        choice: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match (token, choice.past) {
            (Some(token), _) => self.accept(token, &choice.value, window, cx),
            (None, Some(past)) => {
                self.past = None;
                self.clear(window, cx);
                cx.emit(ComposerEvent::Resume(past));
                cx.notify();
            }
            (None, None) => {}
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
        if !enter.shift && self.pick_on_enter(window, cx) {
            cx.stop_propagation();
        }
    }

    /// What `Enter` does to a list. `true` when it then sends nothing.
    fn pick_on_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // While it picks, `Enter` sends nothing.
        let picks = self.past.is_some();
        if let Some(menu) = self.menu(cx) {
            let value = &menu.choices[menu.selected].value;
            let typed = menu.token.as_ref();
            if !typed.is_some_and(|token| self.is_typed(token, value, cx)) {
                self.choose_selected(menu, window, cx);
                return true;
            }
        }
        picks
    }

    /// Attaches the files that were pasted, dropped or chosen: images as they are, and the others
    /// as their `@` paths.
    fn attach(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        let paths = paths.to_vec();
        // Off this thread: an image may be large, or on a slow disk.
        let read = cx.background_executor().spawn(async move {
            let paths = paths.into_iter();
            paths.map(Attached::read).collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let mut files = Vec::new();
                for attached in read {
                    match attached {
                        Attached::Image(data) => this.attach_image(data, cx),
                        Attached::File(path) => files.push(path),
                    }
                }
                this.mention(&files, window, cx);
            });
        })
        .detach();
    }

    /// Whether `/resume` lists, when nothing is attached, as the input only filters the list.
    /// Tells the user so.
    fn refused_while_listing(&self, cx: &mut Context<Self>) -> bool {
        let listing = self.past.is_some();
        if listing {
            cx.emit(ComposerEvent::Refused(tr(
                "Nothing can be attached while /resume lists. Esc closes the list.",
                "/resume 목록이 열려 있는 동안에는 첨부할 수 없습니다. Esc로 닫습니다.",
            )));
        }
        listing
    }

    fn attach_image(&mut self, data: Vec<u8>, cx: &mut Context<Self>) {
        if self.refused_while_listing(cx) {
            return;
        }
        let kind = match self.takes_images {
            Some(false) => Err(Refusal::AgentTakesNone),
            _ => prompt::accept(&data, self.images.len()),
        };
        match kind {
            Ok(mime) => {
                let image = image_view::shown(Picture { mime, data });
                self.images.push((mime, image));
                cx.notify();
            }
            Err(refusal) => cx.emit(ComposerEvent::Refused(refusal.reason())),
        }
    }

    /// Attaches the image that the clipboard holds, whatever it is there as.
    fn paste_image(&mut self, image: Image, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(image.format, ImageFormat::Tiff | ImageFormat::Bmp) {
            return self.attach_image(image.bytes, cx);
        }
        let converted = cx.background_executor().spawn(async move {
            // What cannot be converted is then refused for what it is.
            image_view::as_png(&image.bytes).unwrap_or(image.bytes)
        });
        cx.spawn_in(window, async move |this, cx| {
            let data = converted.await;
            let _ = this.update(cx, |this, cx| this.attach_image(data, cx));
        })
        .detach();
    }

    /// Writes the `@` paths of `files` at the cursor. The Agent of a Session on another machine
    /// could not read them.
    fn mention(&mut self, files: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        if files.is_empty() || self.refused_while_listing(cx) {
            return;
        }
        if self.directory.is_none() {
            return cx.emit(ComposerEvent::Refused(tr(
                "Only images can be attached to a Session on another Machine.",
                "다른 Machine의 Session에는 이미지만 첨부할 수 있습니다.",
            )));
        }
        self.prompt.update(cx, |prompt, cx| {
            let value = prompt.value();
            let selected = prompt.selected_range();
            let (before, after) = (&value[..selected.start], &value[selected.end..]);
            let written = completion::attachment(before, after, files);
            prompt.replace(written, window, cx);
            prompt.focus(window, cx);
        });
        cx.notify();
    }

    fn choose_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The button took the focus.
        self.focus(window, cx);
        if self.refused_while_listing(cx) {
            return;
        }
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(tr("Attach", "첨부").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            // Else it was cancelled, or there is no dialog to show.
            if let Ok(Ok(Some(paths))) = chosen.await {
                let _ = this.update_in(cx, |this, window, cx| this.attach(&paths, window, cx));
            }
        })
        .detach();
    }

    /// Attaches the files released on it: the composer, or all of the Pane that holds it, which
    /// the release then gives the focus. `on_drop` would not after a key: it asks for hover, which
    /// gpui denies while the last input was the keyboard, and a file drag leaves it so.
    pub fn drop_target(this: Entity<Self>) -> impl IntoElement {
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                let left = this.clone();
                window.on_mouse_event(move |event: &FileDropEvent, _, _, cx| {
                    if matches!(event, FileDropEvent::Exited) {
                        left.update(cx, |this, _| this.dragged = None);
                    }
                });
                // Captured: a release anywhere ends the drag, whoever handles it.
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    this.update(cx, |this, cx| {
                        if let Some(files) = this.dragged.take()
                            && hitbox.is_hovered_at(event.position, window)
                        {
                            if this.in_pane {
                                this.focus(window, cx);
                            }
                            this.attach(files.paths(), window, cx);
                        }
                    });
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    fn button(&self, cx: &mut Context<Self>) -> Button {
        let typed = !self.value(cx).trim().is_empty() || self.has_images();
        let (to_send, on_enter) = match self.past {
            None => (typed, self.on_enter),
            // The text only filters what `/resume` lists, and `Enter` picks the selected one.
            Some(_) if self.menu(cx).is_some() => (true, OnEnter::Act),
            Some(_) => (typed, OnEnter::Keep),
        };
        let send = |id: &'static str, icon: Icon, label: &'static str| {
            Button::new(id)
                .icon(icon)
                .accessibility_label(label)
                .on_click(cx.listener(|this, _, window, cx| {
                    // The button took the focus.
                    this.focus(window, cx);
                    if !this.pick_on_enter(window, cx) {
                        cx.emit(ComposerEvent::Submit(this.value(cx)));
                    }
                }))
        };
        match ButtonAction::of(self.turn_open, to_send, on_enter) {
            ButtonAction::Send { ready } => {
                send("send", IconName::ArrowUp.into(), tr("Send", "보내기")).disabled(!ready)
            }
            ButtonAction::Queue => send("queue", Asset::ListPlus.into(), tr("Queue", "대기")),
            ButtonAction::Stop => Button::new("stop")
                .icon(IconName::Square)
                .accessibility_label(tr("Stop", "중단"))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.focus(window, cx);
                    cx.emit(ComposerEvent::Cancel);
                })),
        }
        .primary()
        .small()
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // It ends the composition of the input method, and nothing else.
        if self.prompt.read(cx).is_composing() {
            return;
        }
        if self.past.take().is_some() {
            // What was typed only filtered the list.
            self.clear(window, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        match self.menu(cx).and_then(|menu| menu.token) {
            Some(token) => {
                self.dismissed = Some(token.range.start);
                cx.stop_propagation();
                cx.notify();
            }
            None => cx.emit(ComposerEvent::Cancel),
        }
    }

    /// What `/resume` says above what it lists.
    fn past_heading(&self, listed: bool) -> Option<String> {
        let heading = match self.past.as_ref()? {
            Past::Listing => tr("Listing past conversations…", "지난 대화를 불러오는 중…").into(),
            Past::Listed {
                problem: Some(why), ..
            } => tr(
                format!("The Agent could not list its conversations: {why}"),
                format!("Agent의 대화 목록을 가져오지 못했습니다: {why}"),
            ),
            Past::Listed { conversations, .. } if conversations.is_empty() => tr(
                "No past conversation · Esc to close",
                "지난 대화 없음 · Esc로 닫기",
            )
            .into(),
            Past::Listed { .. } if !listed => {
                tr("No match · Esc to close", "일치하는 대화 없음 · Esc로 닫기").into()
            }
            Past::Listed { .. } => tr(
                "Past conversations · type to filter · Esc to close",
                "지난 대화 · 입력하면 걸러집니다 · Esc로 닫기",
            )
            .into(),
        };
        Some(heading)
    }

    /// The small ones of the attached images, each with a button that removes it.
    fn attached(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let in_pane = self.in_pane;
        let images = self.images.iter().enumerate().map(|(at, (_, image))| {
            let number = at + 1;
            let remove = Button::new(("remove-image", at))
                .secondary()
                .xsmall()
                .icon(IconName::Close)
                .accessibility_label(tr(
                    format!("Remove image {number}"),
                    format!("이미지 {number} 빼기"),
                ))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.images.remove(at);
                    // The button took the focus.
                    this.focus(window, cx);
                    cx.notify();
                }));
            div()
                .relative()
                .child(
                    image_view::small(Some(image.clone()), cx)
                        .when(in_pane, |small| small.size(PANE_IMAGE)),
                )
                .child(div().absolute().top_0().right_0().child(remove))
        });
        h_flex()
            .id("attached")
            .flex_wrap()
            .map(|row| {
                if in_pane {
                    // It gives way to the input and the send button.
                    row.gap_1().min_h_0().max_h(PANE_IMAGE).overflow_y_scroll()
                } else {
                    row.gap_2().p_1()
                }
            })
            .children(images)
    }

    fn list(&self, menu: Menu, cx: &mut Context<Self>) -> impl IntoElement {
        let first = menu.selected.saturating_sub(LISTED - 1);
        v_flex()
            .id("completions")
            .map(|list| {
                if self.in_pane {
                    // The marked row, however low the Pane.
                    list.min_h(px(34.)).mb_1()
                } else {
                    list.min_h_0().mb_2()
                }
            })
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_scroll(cx.listener(|this, _, _, _| this.wheeled = true))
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
                        let label = match &menu.token {
                            Some(token) if token.kind == Kind::Command => {
                                format!("/{}", choice.value)
                            }
                            _ => choice.value.clone(),
                        };
                        let token = menu.token.clone();
                        // A child of the full width, as a button centres its label.
                        let row = h_flex().w_full().gap_2().child(label.clone()).child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(cx.theme().muted_foreground)
                                .child(choice.description.clone()),
                        );
                        Button::new(("completion", index))
                            .ghost()
                            .small()
                            .w_full()
                            .flex_shrink_0()
                            .selected(index == menu.selected)
                            .accessibility_label(label)
                            .child(row)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.choose(token.as_ref(), choice.clone(), window, cx)
                            }))
                    }),
            )
    }
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.prompt.focus_handle(cx).is_focused(window);
        let attach = Button::new("attach")
            .ghost()
            .xsmall()
            .icon(IconName::Plus)
            .accessibility_label(tr("Attach files", "파일 첨부"))
            .on_click(cx.listener(|this, _, window, cx| this.choose_files(window, cx)));
        let row = h_flex()
            .items_end()
            .map(|row| {
                if self.in_pane {
                    row.gap_1()
                } else {
                    row.gap_2()
                }
            })
            .child(attach)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .children(self.controls.take()),
            )
            .child(self.button(cx));
        let menu = self.menu(cx);
        let listing = self.past.is_some() || menu.is_some();
        let images = self.has_images() && !(self.in_pane && listing);
        let boxed = v_flex()
            .p_1()
            // A low Pane gives the conversation what is between the input and the row.
            .map(|boxed| {
                if self.in_pane {
                    boxed.gap_0()
                } else {
                    boxed.gap_1()
                }
            })
            .rounded(cx.theme().radius_lg)
            .border_1()
            .border_color(if focused {
                cx.theme().ring
            } else {
                cx.theme().input
            })
            // In a Pane only the attached images give way.
            .when(self.in_pane && images, |boxed| boxed.min_h_0())
            .children(images.then(|| self.attached(cx)))
            .child(div().flex_shrink_0().child(
                Textarea::new(&self.prompt).appearance(false).on_paste({
                    let this = cx.entity();
                    // Copied files or a copied image. The input pastes text itself.
                    move |clipboard, window, cx| {
                        let entries = clipboard.entries();
                        let files = entries.iter().find_map(|entry| match entry {
                            ClipboardEntry::ExternalPaths(files) => Some(files),
                            _ => None,
                        });
                        if let Some(files) = files {
                            this.update(cx, |this, cx| this.attach(files.paths(), window, cx));
                            return true;
                        }
                        let image = entries.iter().find_map(|entry| match entry {
                            ClipboardEntry::Image(image) => Some(image.clone()),
                            _ => None,
                        });
                        let Some(image) = image else {
                            return false;
                        };
                        this.update(cx, |this, cx| this.paste_image(image, window, cx));
                        !entries
                            .iter()
                            .any(|entry| matches!(entry, ClipboardEntry::String(_)))
                    }
                }),
            ))
            .child(row.flex_shrink_0());
        let rows = match (self.in_pane, listing) {
            (false, _) => LEFT_ROWS,
            (true, false) => PANE_ROWS,
            (true, true) => PANE_ROWS_BESIDE_LIST,
        };
        if self.rows != rows {
            self.rows = rows;
            self.prompt
                .update(cx, |prompt, cx| prompt.set_auto_grow(rows.0, rows.1, cx));
        }
        // The list of a Pane also shrinks without the mark moving, as a note comes up below.
        if self.in_pane
            && !self.wheeled
            && let Some(menu) = &menu
        {
            self.scroll.scroll_to_item(menu.selected.min(LISTED - 1));
        }
        let heading = self.past_heading(menu.is_some()).map(|heading| {
            div()
                .flex_shrink_0()
                .pb_1()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                // A low Pane has no room for a second row.
                .child(one_row("past-heading", heading, self.in_pane))
        });
        // Captured, so that the list has its keys before the input does.
        v_flex()
            .map(|this| {
                if self.in_pane {
                    this.min_h_0().px_2().pb_1()
                } else {
                    this.px_4().pb_2()
                }
            })
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.select(-1, cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.select(1, cx)))
            .capture_action(cx.listener(Self::enter))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                if let Some(menu) = this.menu(cx) {
                    this.choose_selected(menu, window, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &Escape, window, cx| this.escape(window, cx)))
            .on_drag_move(
                cx.listener(|this, drag: &DragMoveEvent<ExternalPaths>, _, cx| {
                    this.dragged = Some(drag.drag(cx).clone());
                }),
            )
            .children(heading)
            .children(menu.map(|menu| self.list(menu, cx).into_any_element()))
            .child(boxed)
            // Last, so that nothing of the composer is in front of it. A Pane has its own.
            .children((!self.in_pane).then(|| Self::drop_target(cx.entity())))
    }
}
