//! A Session on screen: its conversation and the composer under it.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use ahi::completion::{CLEAR, EXIT, NEW, RESUME};
use ahi::config;
use ahi::connection::Setting;
use ahi::conversation::{
    Item, QuestionOutcome, Status, ThoughtLevel, ToolCall, ToolContent, elapsed_text, thought_line,
};
use ahi::font_size::FontSize;
use ahi::language::tr;
use ahi::model_command::{self, ModelCommand};
use ahi::prompt::{Composed, Picture, Prompt};
use ahi::protocol::{Closing, PastConversation, ReadOnly, Request, child_not_cleared};
use ahi::question::Question;
use ahi::registry::{Registry, SessionId};
use ahi::shortcuts::{CKeyDown, CLOSE_WITHIN, CtrlCContext, Interrupt, InterruptAction};
use ahi::tool_group::{self, Row};
use ahi::usage::{nearly_full, short_count, time_left};
use gpui_kit::assets::IconName as Asset;
use gpui_kit::base::{ElementExt as _, TextSelection};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::IndentInline,
    popover::Popover,
    progress::Progress,
    text::{MarkdownExtensions, TextView, TextViewState, TextViewStyle},
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use smol::channel::Sender;

use crate::composer::{Composer, ComposerEvent, OnEnter};
use crate::diagram_view::Diagrams;
use crate::image_view;
use crate::layers_view;
use crate::mockup_view::Mockups;
use crate::model_picker::{self, Picker};
use crate::permission_view::PermissionView;
use crate::question_view::{self, FormEvent, QuestionForm};
use crate::queue_view;
use crate::spaces_view::{at_work, confirm_end};
use crate::theme;
use crate::tool_call_view::ToolCallView;
use crate::tool_group_view::ToolGroupView;

/// A narrower window has no usage bars in its status line: the numbers stay.
const BARS_FROM: Pixels = px(800.);

/// A card that a key is meant for.
enum Reveal {
    /// The permission request that waits.
    Permission,
    /// The end of the form in the item at this index.
    Form(usize),
}

/// How long the status line tells what became of the Agent Model Defaults.
const NOTICE: Duration = Duration::from_secs(6);

/// The angles of the spinner of the working row, in one turn.
const SPIN_STEPS: u8 = 12;

/// How long the spinner stays at each of its angles, until the next frame: a turn takes 0.8 seconds
/// at 60 Hz. Each step draws the Session again, which an animation would do on every frame.
const SPIN_STEP: Duration = Duration::from_millis(60);

/// What the height of a row follows from, besides the width of the conversation and the size of the
/// text.
#[derive(Clone, PartialEq)]
struct Shape {
    row: Row,
    /// Of the text of a Reply, and of what a tool call reported.
    length: usize,
    /// Whether a Reply has ended, and whether a tool call is open.
    flag: bool,
}

/// What floats above the status line.
enum Panel {
    Model(Picker),
    Thoughts,
    Usage,
}

/// The level of the Thoughts, which every [`SessionView`] follows.
pub struct ChosenThoughtLevel(pub ThoughtLevel);

impl Global for ChosenThoughtLevel {}

pub struct SessionView {
    /// Holds the Session: its conversation.
    registry: Entity<Registry>,
    id: SessionId,
    /// To the Server, which has its Agent.
    requests: Sender<Request>,
    panel: Option<Panel>,
    /// Held by the model picker.
    picker_focus: FocusHandle,
    /// Set from the close of a panel until the prompt takes the focus back.
    refocus: bool,
    /// Whether the focus of the window is on it.
    focused: bool,
    /// A `/model` or `/effort` that waits for the Agent to tell its settings, or to go through an
    /// apply. The composer keeps it meanwhile, and editing it there calls it off.
    waiting: Option<SharedString>,
    /// What to tell the user for a while, with the task that takes it away.
    notice: Option<(String, Task<()>)>,
    /// Which of its [`SPIN_STEPS`] angles the spinner is at.
    spun: u8,
    /// Set until its next one, which also draws the time of the turn again.
    spinning: Option<Task<()>>,
    interrupt: Interrupt,
    /// Set while the Session tells that the next `Ctrl+C` closes it. Takes that away in time.
    closing_hint: Option<Task<()>>,
    /// Set while it is in a Pane, which is narrow and may be low.
    in_pane: bool,
    /// Holds the keys of a read-only Session, which has no prompt to hold them.
    read_only_focus: FocusHandle,
    composer: Entity<Composer>,
    scroll: ScrollHandle,
    /// Whether the conversation stays at its end as it grows. Scrolling away from it stops that.
    following: bool,
    /// The item that a change of the level of the Thoughts keeps at the top of the view, until the
    /// user scrolls.
    anchor: Option<usize>,
    /// The level of the Thoughts as last drawn.
    level: ThoughtLevel,
    diagrams: Diagrams,
    mockups: Mockups,
    /// The images of the conversation that were asked of the Server, by the name of their file.
    /// `None` until it comes, and for one that cannot be read.
    images: HashMap<String, Option<Arc<Image>>>,
    /// Whether each tool call that the user clicked is open, by its id. Kept here, as the window
    /// forgets what it does not draw.
    chosen: HashMap<String, bool>,
    /// The same for Tool Groups, by the id of their first tool call.
    chosen_groups: HashMap<String, bool>,
    /// The Thoughts that the user opened or folded, against what their level does by itself, by
    /// the index of their item.
    flipped_thoughts: HashSet<usize>,
    /// [`Conversation::loads`](ahi::conversation::Conversation::loads) as last drawn.
    loads: u32,
    /// The rows of the conversation, as last drawn: those that `scroll` counts.
    rows: Vec<Row>,
    /// The shape that each row had when its height was last measured, by its place in `rows`.
    /// `None` for one that is always drawn, or whose Markdown was still being parsed.
    measured: Vec<Option<Shape>>,
    /// The width and the size of the text that they were measured at.
    measured_at: (Pixels, FontSize),
    /// The parsed Markdown of each Reply and the length of its text, by the index of its item. Kept
    /// here, as the window forgets what it does not draw.
    replies: HashMap<usize, (Entity<TextViewState>, usize)>,
    /// Set by a tool call, a Thought or a Tool Group that the user opens or closes.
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
    _subscriptions: [Subscription; 3],
}

impl SessionView {
    pub fn new(
        registry: Entity<Registry>,
        id: SessionId,
        requests: Sender<Request>,
        // Of the Space, when it is on this computer.
        directory: Option<PathBuf>,
        // Of the window, as `Interrupt` takes it.
        c_down: CKeyDown,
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
                    ComposerEvent::Refused(why) => this.show_notice((*why).to_owned(), cx),
                },
            ),
            cx.observe_in(&registry, window, |this, _, window, cx| {
                this.send_waiting(window, cx);
                this.take_feedback(cx);
                cx.notify();
            }),
            cx.observe_global::<ChosenThoughtLevel>(|this, cx| {
                this.flipped_thoughts.clear();
                cx.notify();
            }),
        ];
        let this = Self {
            registry,
            id,
            requests,
            panel: None,
            picker_focus: cx.focus_handle(),
            refocus: false,
            focused: false,
            waiting: None,
            notice: None,
            spun: 0,
            spinning: None,
            interrupt: Interrupt::new(c_down),
            closing_hint: None,
            in_pane: false,
            read_only_focus: cx.focus_handle(),
            composer,
            scroll: ScrollHandle::new(),
            following: true,
            anchor: None,
            level: cx.global::<ChosenThoughtLevel>().0,
            diagrams: Diagrams::new(cx),
            mockups: Mockups::default(),
            images: HashMap::new(),
            chosen: HashMap::new(),
            chosen_groups: HashMap::new(),
            flipped_thoughts: HashSet::new(),
            loads: 0,
            rows: Vec::new(),
            measured: Vec::new(),
            measured_at: (px(0.), FontSize::default()),
            replies: HashMap::new(),
            toggled: false,
            permission_focus: cx.focus_handle(),
            keyed: None,
            reveal: None,
            forms: HashMap::new(),
            asked: None,
            pinned: false,
            _subscriptions: subscriptions,
        };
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

    /// Has the Server tell what the Agent of this Session offers and uses, resuming it if need be.
    fn inspect(&self) {
        self.send_request(|session| Request::Inspect { session });
    }

    /// Opens the model picker with the setting of the id `row` highlighted, or the effort.
    fn open_picker(&mut self, row: Option<String>, cx: &mut Context<Self>) {
        self.panel = Some(Panel::Model(Picker::at(row)));
        self.inspect();
        cx.notify();
    }

    pub fn edit_picker(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Picker, &[Setting]),
    ) {
        if let Some(Panel::Model(picker)) = &mut self.panel
            && let Some(session) = self.registry.read(cx).session(self.id)
        {
            edit(picker, &session.conversation.settings);
            cx.notify();
        }
    }

    /// Applies what the picker shows, and closes it.
    pub fn apply_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(Panel::Model(picker)), Some(session)) =
            (&self.panel, self.registry.read(cx).session(self.id))
        else {
            return;
        };
        let settings = picker.picks.wanted(&session.conversation.settings);
        // There is nothing to apply before the Agent offers any. With nothing picked, applying
        // still saves what the Session holds as the defaults.
        if session.conversation.settings.is_empty() {
            return;
        }
        self.send_request(|session| Request::Apply { session, settings });
        self.close_panel(window, cx);
    }

    pub fn send_request(&self, request: impl FnOnce(SessionId) -> Request) {
        // Fails only once the Server is gone, which the window then says.
        let _ = self.requests.try_send(request(self.id));
    }

    pub fn focus_picker(&self, window: &mut Window, cx: &mut App) {
        self.picker_focus.focus(window, cx);
    }

    /// Closes the panel and gives the prompt the focus back.
    fn close_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.panel = None;
        self.refocus = true;
        // On the next frame: Reply text under an outside click takes the focus later than this,
        // in a deferred call of its own.
        cx.on_next_frame(window, |this, window, cx| {
            // Not once another panel or Session has taken over.
            if std::mem::take(&mut this.refocus) && this.panel.is_none() {
                this.focus(window, cx);
            }
        });
        cx.notify();
    }

    /// Draws it for a Pane, or for the whole of the left.
    pub fn set_in_pane(&mut self, in_pane: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.in_pane, in_pane) != in_pane {
            self.composer.update(cx, |composer, cx| {
                composer.in_pane = in_pane;
                cx.notify();
            });
            // A Pane has no button that it belongs to.
            if matches!(self.panel, Some(Panel::Thoughts)) {
                self.panel = None;
            }
            cx.notify();
        }
    }

    /// Whether the focus of the window is on it. Where that leaves, its panel and what a next
    /// key would do go too.
    pub fn set_focused(&mut self, focused: bool) {
        if std::mem::replace(&mut self.focused, focused) && !focused {
            self.panel = None;
            self.refocus = false;
            self.interrupt.disarm();
            self.closing_hint = None;
        }
    }

    /// It is not on screen, so that nothing is to be sent for it later.
    pub fn hide(&mut self) {
        self.set_focused(false);
        self.waiting = None;
    }

    /// Takes the files released anywhere on the Pane that holds it.
    pub fn drop_target(&self) -> impl IntoElement + use<> {
        Composer::drop_target(self.composer.clone())
    }

    /// Puts the cursor in the prompt input.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let session = self.registry.read(cx).session(self.id);
        if session.is_some_and(|session| session.read_only.is_some()) {
            return self.read_only_focus.focus(window, cx);
        }
        self.composer
            .update(cx, |composer, cx| composer.focus(window, cx));
    }

    /// `/exit`, `/clear` and `/new` are taken at any time. `/model` and `/effort` are for ahi where
    /// the Agent offers the setting, and work while it does. A prompt that is sent while the Agent
    /// works is queued. `/resume` then stays in the input.
    fn send(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.registry.read(cx).session(self.id) else {
            return;
        };
        let attached = self.composer.read(cx).has_images();
        let nothing = text.trim().is_empty() && !attached || session.read_only.is_some();
        match submitted(text, &session.conversation) {
            // Also in a read-only Session.
            Submitted::Exit => {
                self.composer
                    .update(cx, |composer, cx| composer.clear(window, cx));
                return self.exit();
            }
            _ if nothing => return,
            Submitted::Clear => return self.clear(window, cx),
            Submitted::ResumeInTurn => return,
            Submitted::Resume => {
                // It fails once the Server is gone, and the text stays.
                let request = Request::Conversations { session: self.id };
                if self.requests.try_send(request).is_err() {
                    return;
                }
                self.composer.update(cx, |composer, cx| {
                    composer.clear(window, cx);
                    composer.list_past(cx);
                });
                self.following = true;
                self.pinned = false;
                return;
            }
            Submitted::Model(ModelCommand::Pass) => {
                let text = Some(text).filter(|text| !text.trim().is_empty());
                let prompt = Request::Prompt {
                    session: self.id,
                    prompt: Composed {
                        text: text.unwrap_or_default().to_owned(),
                        images: self.composer.read(cx).pictures(),
                    },
                };
                // It fails once the Server is gone, and what was written stays.
                if self.requests.try_send(prompt).is_err() {
                    return;
                }
                self.composer
                    .update(cx, |composer, cx| composer.clear_images(cx));
                self.following = true;
                self.pinned = false;
            }
            Submitted::Model(ModelCommand::Wait) => {
                self.waiting = Some(text.to_owned().into());
                self.inspect();
                return;
            }
            Submitted::Model(ModelCommand::Open { row, unmatched }) => {
                self.open_picker(row, cx);
                if let Some(Panel::Model(picker)) = &mut self.panel {
                    picker.unmatched = unmatched;
                }
            }
            Submitted::Model(ModelCommand::Apply { id, value }) => {
                // Resumes the Session first, if it has no Agent.
                self.inspect();
                let settings = vec![(id, value)];
                self.send_request(|session| Request::Apply { session, settings });
            }
        }
        self.composer
            .update(cx, |composer, cx| composer.clear(window, cx));
    }

    /// Sends the command that waits, once it no longer has to.
    fn send_waiting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let command = self.registry.read(cx).session(self.id).and_then(|s| {
            let c = &s.conversation;
            let text = self.waiting.as_ref()?;
            Some(model_command::interpret(
                text,
                c.offered_settings(),
                c.applying(),
            ))
        });
        let Some(command) = command.filter(|command| *command != ModelCommand::Wait) else {
            return;
        };
        // The picker would take the focus. The input keeps the command instead.
        let opens = matches!(command, ModelCommand::Open { .. });
        if let Some(text) = self.waiting.take()
            && (self.focused || !opens)
            && self.composer.read(cx).value(cx) == text
        {
            self.send(&text, window, cx);
        }
    }

    /// Shows what became of the Agent Model Defaults.
    fn take_feedback(&mut self, cx: &mut Context<Self>) {
        let id = self.id;
        let feedback = self
            .registry
            .update(cx, |registry, _| registry.take_defaults_feedback(id));
        if let Some(feedback) = feedback {
            self.show_notice(feedback, cx);
        }
    }

    /// Tells the user `text`, for [`NOTICE`].
    fn show_notice(&mut self, text: String, cx: &mut Context<Self>) {
        let expiry = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOTICE).await;
            let _ = this.update(cx, |this, cx| {
                this.notice = None;
                cx.notify();
            });
        });
        // Dropping the task of an earlier one stops it from taking this one away.
        self.notice = Some((text, expiry));
        cx.notify();
    }

    /// Moves the spinner on after [`SPIN_STEP`]. The frame that this draws asks for the next one,
    /// so it stops once the working row is no longer drawn.
    fn spin(&mut self, cx: &mut Context<Self>) {
        if self.spinning.is_some() {
            return;
        }
        self.spinning = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SPIN_STEP).await;
            let _ = this.update(cx, |this, cx| {
                this.spinning = None;
                this.spun = (this.spun + 1) % SPIN_STEPS;
                cx.notify();
            });
        }));
    }

    /// Closes this Session and its Children. The Server asks first when that ends a turn.
    fn exit(&self) {
        let closing = Closing::Session(self.id);
        // Fails only once the Server is gone, which the window then says.
        let _ = self.requests.try_send(Request::AskClose(closing));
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
        let at_work = at_work().to_owned();
        let requests = self.requests.clone();
        confirm_end(title.into(), at_work, ok, request, requests, window, cx);
    }

    /// Has a new Session open in place of this one, asking first when that ends a turn in it or
    /// below it. One with no conversation is new already, and a Child says why it cannot.
    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let registry = self.registry.read(cx);
        let Some((space, session)) = registry.space_of(self.id).zip(registry.session(self.id))
        else {
            return;
        };
        let (child, busy) = (session.parent.is_some(), space.busy(session));
        let empty = session.conversation.is_new();
        self.composer
            .update(cx, |composer, cx| composer.clear(window, cx));
        if child {
            return self.show_notice(child_not_cleared().to_owned(), cx);
        }
        if empty {
            return;
        }
        let current = self.id;
        let request = move || Request::Clear { session: current };
        if !busy {
            // Fails only once the Server is gone, which the window then says.
            let _ = self.requests.try_send(request());
            return;
        }
        let title = tr(
            "Close this Session and start a new one?",
            "이 Session을 닫고 새로 시작할까요?",
        );
        let ok = tr("Close and start", "닫고 시작");
        let at_work = at_work().to_owned();
        let requests = self.requests.clone();
        confirm_end(title.into(), at_work, ok, request, requests, window, cx);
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

    /// Puts a prompt that the Server gave back into the input.
    pub fn take_back(&mut self, prompt: Composed, window: &mut Window, cx: &mut Context<Self>) {
        self.composer
            .update(cx, |composer, cx| composer.put_back(prompt, window, cx));
    }

    /// An image that this window asked for.
    pub fn image_came(&mut self, file: String, picture: Option<Picture>, cx: &mut Context<Self>) {
        self.images.insert(file, picture.map(image_view::shown));
        cx.notify();
    }

    /// Asks the Server for the images of the conversation that it has yet to be asked for.
    fn fetch_images(&mut self, cx: &App) {
        let Some(session) = self.registry.read(cx).session(self.id) else {
            return;
        };
        let prompts = session.conversation.items().iter().filter_map(|item| {
            let Item::User(prompt) = item else {
                return None;
            };
            Some(prompt)
        });
        for image in prompts.flat_map(|prompt| &prompt.images) {
            if !self.images.contains_key(&image.file) {
                let file = image.file.clone();
                self.images.insert(file.clone(), None);
                self.send_request(|session| Request::Image { session, file });
            }
        }
    }

    /// What the user sent, in the item at `index`: its small images, and below them its text.
    fn sent(&self, index: usize, prompt: &Prompt, cx: &Context<Self>) -> AnyElement {
        let images = prompt.images.iter().enumerate().map(|(at, image)| {
            let number = at + 1;
            let image = self.images.get(&image.file).cloned().flatten();
            let small = image_view::small(image.clone(), cx);
            Button::new(SharedString::from(format!("image-{index}-{at}")))
                .ghost()
                .p_0()
                .size_auto()
                .accessibility_label(tr(
                    format!("Show image {number}"),
                    format!("이미지 {number} 크게 보기"),
                ))
                .child(small)
                .on_click(cx.listener(move |this, _, window, cx| {
                    // The button took the focus, which is to be back on the input once the large
                    // one closes.
                    this.focus(window, cx);
                    if let Some(image) = &image {
                        image_view::show_large(image.clone(), window, cx);
                    }
                }))
        });
        let text = (!prompt.text.is_empty()).then(|| {
            div()
                .px_3()
                .py_2()
                .rounded(cx.theme().radius)
                .bg(cx.theme().muted)
                .child(prompt.text.clone())
        });
        v_flex()
            .self_end()
            .items_end()
            .max_w_4_5()
            .gap_1()
            .children(
                (!prompt.images.is_empty())
                    .then(|| h_flex().flex_wrap().justify_end().gap_2().children(images)),
            )
            .children(text)
            .into_any_element()
    }

    fn cancel(&self, cx: &App) {
        if let Some(session) = self.registry.read(cx).session(self.id)
            && session.conversation.turn_open()
        {
            let session = self.id;
            let _ = self.requests.try_send(Request::Cancel { session });
        }
    }

    /// `Ctrl+C`, wherever the focus is in the Session. It comes after the key bindings, so one
    /// that copied a selection never gets here. Not a binding itself, as an action does not tell a
    /// held key from a pressed one.
    fn ctrl_c(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        if stroke.key != "c" || stroke.modifiers != Modifiers::control() {
            return;
        }
        let Some(session) = self.registry.read(cx).session(self.id) else {
            return;
        };
        let turn_open = session.conversation.turn_open();
        let prompt = session.read_only.is_none() && !self.composer.read(cx).is_empty(cx);
        let press = CtrlCContext {
            mac: cfg!(target_os = "macos"),
            linux: cfg!(target_os = "linux"),
            selection: !TextSelection::selected_text(window, cx).trim().is_empty(),
            prompt,
            turn_open,
            held: event.is_held,
        };
        match self.interrupt.press(press, Instant::now()) {
            // The key bindings copy.
            InterruptAction::Copy => return,
            InterruptAction::Ignore => {}
            InterruptAction::ClearPrompt => {
                self.closing_hint = None;
                self.composer.update(cx, |composer, cx| {
                    composer.clear(window, cx);
                    composer.clear_images(cx);
                });
            }
            InterruptAction::Cancel => {
                self.closing_hint = None;
                self.cancel(cx);
            }
            InterruptAction::Hint => {
                self.closing_hint = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(CLOSE_WITHIN).await;
                    let _ = this.update(cx, |this, cx| {
                        this.closing_hint = None;
                        cx.notify();
                    });
                }));
            }
            InterruptAction::Close => {
                self.closing_hint = None;
                self.exit();
            }
        }
        cx.stop_propagation();
        cx.notify();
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

    /// The first item of the row at the top of the view, as last drawn.
    fn top_item(&self) -> Option<usize> {
        // In the coordinates of the rows, which do not move with the scroll.
        let top = self.scroll.bounds().top() - self.scroll.offset().y;
        let row = self.rows.iter().enumerate().find(|&(row, _)| {
            let bounds = self.scroll.bounds_for_item(row);
            bounds.is_some_and(|bounds| bounds.bottom() > top + px(1.))
        });
        row.map(|(_, row)| match row {
            Row::Item(index) => *index,
            Row::Group(items) => items.start,
        })
    }

    /// Where the card of the item at `index` was last drawn.
    fn card_bounds(&self, index: usize) -> Option<Bounds<Pixels>> {
        let row = tool_group::row_of(&self.rows, index)?;
        self.scroll.bounds_for_item(row)
    }

    /// Whether the user sees what the card at `index` asks: all of it, or from its top when it does
    /// not fit. Otherwise scrolls it there, so that the next key press can answer.
    fn see_card(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        let view = self.scroll.bounds();
        let seen = self.card_bounds(index).is_some_and(|card| {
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
        let seen = self.card_bounds(index).is_some_and(|card| {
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
                        .markdown_extensions(self.blocks(index, true)),
                )
            })
            .map(|this| match outcome {
                Some(outcome) => this.child(question_view::closed(question, outcome, cx)),
                None => this.children(self.forms.get(&id).map(|(form, _)| form.clone())),
            })
            .into_any_element()
    }

    /// What has the Markdown of the item `index` show its Blocks.
    fn blocks(&self, index: usize, ended: bool) -> MarkdownExtensions {
        let markdown = MarkdownExtensions::default().raw_html(false);
        let markdown = self.diagrams.extend(markdown, ended);
        let markdown = layers_view::extend(markdown, ended);
        self.mockups.extend(markdown, index, ended)
    }

    fn answer(&self, request: u64, choice: &str) {
        let _ = self.requests.try_send(Request::Answer {
            session: self.id,
            request,
            choice: choice.to_string(),
        });
    }

    /// `group` is the id of the first call of the Tool Group that shows it.
    fn tool_call(&self, call: &ToolCall, group: Option<&str>, cx: &Context<Self>) -> AnyElement {
        let id = call.id.clone();
        let group = group.map(str::to_owned);
        ToolCallView {
            call: call.clone(),
            chosen: self.chosen.get(&call.id).copied(),
            on_toggle: Box::new(cx.listener(move |this, &open, _, cx| {
                this.chosen.insert(id.clone(), open);
                // Or folding the one call that held its group open would fold the group.
                if let Some(group) = &group {
                    this.chosen_groups.insert(group.clone(), true);
                }
                this.toggled = true;
                cx.notify();
            })),
        }
        .into_any_element()
    }

    /// The Thought at `index`: its one line, and below it its text while it is open, which it is
    /// by itself only at [`ThoughtLevel::Full`]. A click on the line opens or folds it. `group` is
    /// as in [`Self::tool_call`].
    fn thought(
        &self,
        index: usize,
        text: &str,
        ended: bool,
        group: Option<&str>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let full = cx.global::<ChosenThoughtLevel>().0 == ThoughtLevel::Full;
        let open = full != self.flipped_thoughts.contains(&index);
        let group = group.map(str::to_owned);
        let muted = cx.theme().muted_foreground;
        let line = Button::new(("thought", index))
            .ghost()
            .small()
            .max_w_full()
            .text_color(muted)
            .icon(if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            // Above its text, the first line stays while the text grows.
            .label(thought_line(text, ended || open))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.flipped_thoughts.remove(&index) {
                    this.flipped_thoughts.insert(index);
                }
                // Or folding the one item that held its group open would fold the group.
                if let Some(group) = &group {
                    this.chosen_groups.insert(group.clone(), true);
                }
                this.toggled = true;
                cx.notify();
            }));
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(
                        svg()
                            .path(Asset::Lightbulb.path())
                            .size_4()
                            .flex_none()
                            .text_color(muted),
                    )
                    .child(div().min_w_0().child(line)),
            )
            .when(open, |this| {
                this.child(
                    div().pl_6().child(
                        TextView::markdown(("thought-text", index), text.to_owned())
                            .style(reply_style())
                            .markdown_extensions(self.blocks(index, ended)),
                    ),
                )
            })
            .into_any_element()
    }

    /// The Tool Group of the items in `range`: tool calls and the Thoughts between them.
    fn tool_group(&self, range: Range<usize>, items: &[Item], cx: &Context<Self>) -> AnyElement {
        let calls: Vec<&ToolCall> = tool_group::calls(&items[range.clone()]).collect();
        let id = calls[0].id.clone();
        // A group holds hidden Thoughts without showing them.
        let hidden = cx.global::<ChosenThoughtLevel>().0 == ThoughtLevel::Hidden;
        // What the user opened stays in view, until they fold the group.
        let open = self.chosen_groups.get(&id).copied().unwrap_or_else(|| {
            calls
                .iter()
                .any(|call| self.chosen.get(&call.id) == Some(&true))
                || range
                    .clone()
                    // A group has no Thought in full, so a flipped one here was opened.
                    .any(|index| self.flipped_thoughts.contains(&index))
        });
        let views = open.then(|| {
            range
                .clone()
                .filter_map(|index| match &items[index] {
                    Item::ToolCall(call) => Some(self.tool_call(call, Some(&id), cx)),
                    Item::Thought { text, ended } if !hidden => {
                        Some(self.thought(index, text, *ended, Some(&id), cx))
                    }
                    _ => None,
                })
                .collect()
        });
        ToolGroupView {
            id: id.clone(),
            summary: tool_group::summary(&items[range]),
            items: views,
            on_toggle: Box::new(cx.listener(move |this, &open, _, cx| {
                this.chosen_groups.insert(id.clone(), open);
                this.toggled = true;
                cx.notify();
            })),
        }
        .into_any_element()
    }

    /// Gives each Reply the state that holds its Markdown, with its text as of now.
    fn update_replies(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.registry.read(cx).session(self.id) else {
            return;
        };
        let items = session.conversation.items().iter().enumerate();
        let changed: Vec<(usize, String)> = items
            .filter_map(|(index, item)| match item {
                Item::Reply { text, .. } => {
                    let held = self.replies.get(&index);
                    // A Reply only grows.
                    let same = held.is_some_and(|(_, length)| *length == text.len());
                    (!same).then(|| (index, text.clone()))
                }
                _ => None,
            })
            .collect();
        for (index, text) in changed {
            let length = text.len();
            match self.replies.get_mut(&index) {
                Some((state, held)) => {
                    state.update(cx, |state, cx| state.set_text(&text, cx));
                    *held = length;
                }
                None => {
                    let state = cx.new(|cx| TextViewState::markdown(&text, cx));
                    self.replies.insert(index, (state, length));
                }
            }
        }
    }

    /// The shape of `row`, if it may be left out while it is out of view. Not one that the window
    /// keeps something of which would be lost with it: Markdown that is not in `replies`, and the
    /// focus, which a click gives to the line of a tool call, a Thought or a Tool Group.
    fn shape(&self, row: &Row, items: &[Item]) -> Option<Shape> {
        let (mut length, mut flag) = (0, false);
        match row {
            Row::Item(index) => match &items[*index] {
                Item::Reply { text, ended } => (length, flag) = (text.len(), *ended),
                Item::ToolCall(call) => {
                    let text = |content: &ToolContent| matches!(content, ToolContent::Text(_));
                    (length, flag) = (call.content.len(), call.expands_by_default());
                    if self.chosen.contains_key(&call.id) || flag && call.content.iter().any(text) {
                        return None;
                    }
                }
                Item::Thought { .. }
                    if self.level != ThoughtLevel::Full
                        && !self.flipped_thoughts.contains(index) => {}
                Item::User(_) | Item::Correction(_) | Item::Error(_) => {}
                _ => return None,
            },
            Row::Group(range) => {
                let clicked = range.clone().any(|index| match &items[index] {
                    Item::ToolCall(ToolCall { id, .. }) => {
                        self.chosen.contains_key(id) || self.chosen_groups.contains_key(id)
                    }
                    _ => self.flipped_thoughts.contains(&index),
                });
                if clicked {
                    return None;
                }
            }
        }
        let row = row.clone();
        Some(Shape { row, length, flag })
    }

    /// The top and the bottom of what is to be drawn, in the coordinates of the rows: the view once
    /// it has scrolled to `row`, or to the end while following, and a window more on both sides.
    fn drawn_range(&self, row: Option<usize>, window: &Window) -> Range<Pixels> {
        let view = self.scroll.bounds();
        let end = -self.scroll.max_offset().y;
        let offset = match row.and_then(|row| self.scroll.bounds_for_item(row)) {
            Some(row) => view.top() - row.top(),
            None if self.following => end,
            None => self.scroll.offset().y,
        };
        let top = view.top() - offset.max(end).min(px(0.));
        // The height of the window, as that of the view may be about to change.
        let more = window.viewport_size().height;
        top - more..top + view.size.height + more
    }

    fn item(&self, index: usize, item: &Item, cx: &Context<Self>) -> AnyElement {
        match item {
            Item::Question {
                id,
                question,
                outcome,
            } => self.question(index, *id, question, outcome.as_ref(), cx),
            Item::User(prompt) => self.sent(index, prompt, cx),
            Item::Correction(_) => div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(tr(
                    "Asked the Agent to correct what could not be drawn.",
                    "그릴 수 없는 그림을 고쳐 달라고 Agent에게 요청했습니다.",
                ))
                .into_any_element(),
            // `update_replies` made its state.
            Item::Reply { ended, .. } => TextView::new(&self.replies[&index].0)
                .style(reply_style())
                .markdown_extensions(self.blocks(index, *ended))
                .into_any_element(),
            Item::Thought { text, ended } => self.thought(index, text, *ended, None, cx),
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
            Item::ToolCall(call) => self.tool_call(call, None, cx),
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
                    in_pane: self.in_pane,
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
pub(crate) fn reply_style() -> TextViewStyle {
    let mut table = StyleRefinement::default();
    table.overflow.x = Some(Overflow::Scroll);
    // The default, said here so that the columns are measured with it: they count 12px otherwise,
    // whatever the size of the text, and break their words when it is big.
    let cell = StyleRefinement::default().px_3();
    TextViewStyle::default().table(table).table_cell(cell)
}

/// What a submitted text asks of [`SessionView`].
enum Submitted {
    Exit,
    /// `/clear` or `/new`.
    Clear,
    Resume,
    /// `/resume` while a turn is open, which is not done.
    ResumeInTurn,
    /// A command for a setting, or with [`ModelCommand::Pass`] a prompt.
    Model(ModelCommand),
}

/// What `text` is in a Session with `conversation`.
fn submitted(text: &str, conversation: &ahi::conversation::Conversation) -> Submitted {
    match text.trim().strip_prefix('/') {
        Some(EXIT) => Submitted::Exit,
        Some(CLEAR | NEW) => Submitted::Clear,
        Some(RESUME) if conversation.turn_open() => Submitted::ResumeInTurn,
        Some(RESUME) => Submitted::Resume,
        _ => {
            let settings = conversation.offered_settings();
            let command = model_command::interpret(text, settings, conversation.applying());
            Submitted::Model(command)
        }
    }
}

/// What `Enter` does with `text`, as [`SessionView::send`] then does.
fn on_enter(text: &str, conversation: &ahi::conversation::Conversation) -> OnEnter {
    match submitted(text, conversation) {
        Submitted::ResumeInTurn => OnEnter::Keep,
        Submitted::Model(ModelCommand::Pass) => OnEnter::Prompt,
        _ => OnEnter::Act,
    }
}

/// The model settings and the level of the Thoughts, for the row of the composer's box.
fn controls(
    c: &ahi::conversation::Conversation,
    panel: Option<&Panel>,
    picker_focus: &FocusHandle,
    // The model settings, cut off where the Pane is too narrow, and the Context Usage. The Thought
    // Level is one for all Sessions, which the left shows.
    in_pane: bool,
    cx: &Context<SessionView>,
) -> Div {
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
    let view = cx.entity();
    let model = Popover::new("model-popover")
        .anchor(Anchor::BottomLeft)
        // The picker draws its own, which holds the focus.
        .appearance(false)
        .track_focus(picker_focus)
        .open(matches!(panel, Some(Panel::Model(_))))
        .on_open_change(cx.listener(|this, &open, window, cx| {
            if open {
                this.open_picker(None, cx);
            } else if matches!(this.panel, Some(Panel::Model(_))) {
                this.close_panel(window, cx);
            }
        }))
        .trigger(
            Button::new("model")
                .ghost()
                .xsmall()
                .map(|button| {
                    if in_pane {
                        button
                            .min_w_0()
                            .px_0p5()
                            .child(div().truncate().child(models))
                    } else {
                        button.label(models)
                    }
                })
                .accessibility_label(tr("Model settings", "모델 설정")),
        )
        .content(move |_, window, cx| {
            view.update(cx, |this, cx| {
                let session = this.registry.read(cx).session(this.id);
                match (&this.panel, session) {
                    (Some(Panel::Model(picker)), Some(session)) => {
                        let c = &session.conversation;
                        model_picker::view(picker, c, &this.picker_focus, window, cx)
                            .into_any_element()
                    }
                    _ => Empty.into_any_element(),
                }
            })
        });
    h_flex().gap_1().map(|row| {
        if in_pane {
            let usage = usage(c, matches!(panel, Some(Panel::Usage)), false, true, cx);
            row.justify_between()
                .whitespace_nowrap()
                .child(div().min_w_0().overflow_hidden().child(model))
                .child(div().flex_none().child(usage))
        } else {
            // A popover is as wide as its label unless what holds it may be narrower: only so
            // is a label that the row has no room for cut.
            row.flex_wrap().child(div().min_w_0().child(model)).child(
                div()
                    .min_w_0()
                    .child(thoughts(matches!(panel, Some(Panel::Thoughts)), cx)),
            )
        }
    })
}

/// What stands below the composer's box: the usage, and what to tell about the settings.
fn status_line(
    c: &ahi::conversation::Conversation,
    notice: Option<&str>,
    panel: Option<&Panel>,
    bars: bool,
    cx: &Context<SessionView>,
) -> Div {
    let mut line = v_flex()
        .px_4()
        .pb_2()
        .gap_1()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(h_flex().child(usage(
            c,
            matches!(panel, Some(Panel::Usage)),
            bars,
            false,
            cx,
        )));
    if c.applying() && c.turn_open() {
        line = line.child(applies_next());
    }
    if let Some(error) = &c.setting_error {
        line = line.child(error.clone());
    }
    // A failed save is among the setting errors already.
    if let Some(notice) = notice
        && !c.setting_error.as_ref().is_some_and(|e| e.contains(notice))
    {
        line = line.child(notice.to_owned());
    }
    if !c.default_failures.is_empty() {
        line = line.child(defaults_failed()).child(
            v_flex()
                .id("agent-default-failures")
                .max_h(px(72.))
                .overflow_y_scroll()
                .children(c.default_failures.iter().cloned()),
        );
    }
    line
}

/// The one row below the box of a Pane, which has no room for two: an error ahead of a note, with
/// all that there is to tell in its tooltip.
fn pane_line(
    c: &ahi::conversation::Conversation,
    notice: Option<&str>,
    closing_hint: Option<&str>,
    cx: &Context<SessionView>,
) -> Div {
    let mut errors: Vec<String> = c.setting_error.iter().cloned().collect();
    if !c.default_failures.is_empty() {
        let failures = c.default_failures.join("\n");
        errors.push(format!("{}\n{failures}", defaults_failed()));
    }
    let mut notes: Vec<String> = closing_hint.map(str::to_owned).into_iter().collect();
    // A failed save is among the setting errors already.
    if let Some(notice) = notice
        && !c.setting_error.as_ref().is_some_and(|e| e.contains(notice))
    {
        notes.push(notice.to_owned());
    }
    if c.applying() && c.turn_open() {
        notes.push(applies_next().to_owned());
    }
    // Where it is cut off, its colour still says that something failed.
    let color = if errors.is_empty() {
        cx.theme().muted_foreground
    } else {
        cx.theme().danger
    };
    let all = [errors, notes].concat();
    div()
        .px_2()
        .text_xs()
        .text_color(color)
        .children(all.first().map(|first| {
            let row = first.replace('\n', " ");
            cut_off("pane-line", row, all.join("\n"))
        }))
}

fn applies_next() -> &'static str {
    tr(
        "Model settings apply from the next prompt.",
        "모델 설정은 다음 프롬프트부터 적용됩니다.",
    )
}

fn defaults_failed() -> &'static str {
    tr(
        "Some Agent Model Defaults or Session settings could not be applied.",
        "일부 Agent Model Defaults 또는 Session 설정을 적용하지 못했습니다.",
    )
}

/// A text beside the prompt. In a Pane it is one row, cut off where that is too narrow, with all of
/// it in its tooltip.
pub fn one_row(id: &'static str, text: String, in_pane: bool) -> AnyElement {
    if !in_pane {
        return text.into_any_element();
    }
    cut_off(id, text.replace('\n', " "), text)
}

/// `row`, cut off where the Pane is too narrow for it, with `all` in its tooltip.
fn cut_off(id: &'static str, row: String, all: String) -> AnyElement {
    div()
        .id(id)
        .truncate()
        .tooltip(move |window, cx| {
            let all = all.clone();
            // Else a long one would be wider than the window.
            Tooltip::new(all).max_w(px(400.)).build(window, cx)
        })
        .child(row)
        .into_any_element()
}

/// The level of the Thoughts in the composer's box, and the popover above it that chooses it.
fn thoughts(open: bool, cx: &Context<SessionView>) -> Popover {
    use ThoughtLevel::*;

    let name = |level| match level {
        Hidden => tr("Hidden", "숨김"),
        Line => tr("One line", "한 줄"),
        Full => tr("Full", "전체"),
    };
    let level = cx.global::<ChosenThoughtLevel>().0;
    let current = name(level);
    let view = cx.entity();
    Popover::new("thoughts-popover")
        .anchor(Anchor::BottomLeft)
        .open(open)
        .on_open_change(cx.listener(|this, &open, window, cx| {
            if open {
                this.panel = Some(Panel::Thoughts);
                cx.notify();
            } else if matches!(this.panel, Some(Panel::Thoughts)) {
                // Else another panel has taken its place.
                this.close_panel(window, cx);
            }
        }))
        .trigger(Button::new("thoughts").ghost().xsmall().label(tr(
            format!("Thoughts: {current} ▾"),
            format!("추론: {current} ▾"),
        )))
        .content(move |_, _, _| {
            v_flex()
                .gap_1()
                .text_xs()
                .children([Hidden, Line, Full].map(|choice| {
                    let view = view.clone();
                    let mark = if choice == level { "✓ " } else { "" };
                    Button::new(choice.code())
                        .ghost()
                        .xsmall()
                        .selected(choice == level)
                        .label(format!("{mark}{}", name(choice)))
                        .on_click(move |_, window, cx| {
                            view.update(cx, |this, cx| this.close_panel(window, cx));
                            choose_thoughts(choice, cx);
                        })
                }))
        })
}

/// Has every Session show the Thoughts at `level`, from now on too.
fn choose_thoughts(level: ThoughtLevel, cx: &mut App) {
    // Setting it, even to what it was, would reset the opened Thoughts.
    if cx.global::<ChosenThoughtLevel>().0 != level {
        cx.set_global(ChosenThoughtLevel(level));
    }
    // Saved even then, so that it replaces a value that cannot be read.
    if let Some(file) = crate::config_file()
        && let Err(error) = config::save_thoughts(&file, level)
    {
        eprintln!("could not save {}: {error}", file.display());
    }
}

/// The usage in the status line, and the popover above it with the details.
fn usage(
    c: &ahi::conversation::Conversation,
    open: bool,
    bars: bool,
    // Only the percentage of the Context Usage, as there is no room for its name or for the Session
    // and Account Usage: the left shows its own.
    in_pane: bool,
    cx: &Context<SessionView>,
) -> Popover {
    let context = c
        .context
        .map(|(used, size)| 100.0 * used as f64 / size as f64);
    let total = count(c.tokens.as_ref().map(|t| t.total));
    // What the Pane's number is of.
    let named = in_pane.then(|| {
        let percent = context.map_or("—".into(), |percent| format!("{percent:.0}%"));
        tr(format!("Context {percent}"), format!("컨텍스트 {percent}"))
    });
    let number = level("context-bar", context, bars, cx);
    let mut summary = h_flex()
        .flex_wrap()
        .gap_x_3()
        .child(if in_pane {
            number
        } else {
            h_flex()
                .gap_1()
                .child(tr("Context", "컨텍스트"))
                .child(number)
        })
        .when(!in_pane, |summary| {
            summary.child(tr(
                format!("Session {total} tokens"),
                format!("세션 {total} 토큰"),
            ))
        });
    let meters = if in_pane { &[][..] } else { &c.quota };
    for (index, meter) in meters.iter().enumerate() {
        summary = summary.child(h_flex().gap_1().child(meter.name.clone()).child(level(
            ("quota-bar", index),
            meter.percent,
            bars,
            cx,
        )));
    }
    if c.quota.is_empty() && !in_pane {
        summary = summary.child(tr("Account —", "계정 —"));
    }
    let tokens = c.tokens.clone();
    let cost = c.cost.clone();
    let quota = c.quota.clone();
    Popover::new("usage-popover")
        .anchor(Anchor::BottomLeft)
        .open(open)
        .on_open_change(cx.listener(|this, &open, window, cx| {
            if open {
                this.panel = Some(Panel::Usage);
                this.inspect();
                cx.notify();
            } else if matches!(this.panel, Some(Panel::Usage)) {
                // Else the model picker has taken its place.
                this.close_panel(window, cx);
            }
        }))
        .trigger(
            Button::new("usage")
                .ghost()
                .xsmall()
                .h_auto()
                .min_h_5()
                .map(|button| match named {
                    Some(named) => button
                        .px_0p5()
                        .accessibility_label(named.clone())
                        .tooltip(named),
                    None => button.accessibility_label(tr("Usage", "사용량")),
                })
                .child(summary),
        )
        .content(move |_, _, cx| {
            let row = |name: &'static str, value: String| {
                h_flex().justify_between().child(name).child(value)
            };
            let mut details = v_flex()
                .id("usage-details")
                .w(px(340.))
                .max_h(px(190.))
                .overflow_y_scroll()
                .gap_1()
                .text_xs()
                .child(row(
                    tr("Input tokens", "입력 토큰"),
                    count(tokens.as_ref().and_then(|t| t.input)),
                ))
                .child(row(
                    tr("Output tokens", "출력 토큰"),
                    count(tokens.as_ref().and_then(|t| t.output)),
                ))
                .child(row(tr("Cost", "비용"), cost.clone().unwrap_or("—".into())));
            for (index, meter) in quota.iter().enumerate() {
                let reset =
                    meter
                        .reset
                        .as_deref()
                        .map(|reset| match time_left(reset, SystemTime::now()) {
                            Some(left) => {
                                tr(format!("Resets in {left}"), format!("{left} 후 초기화"))
                            }
                            None => tr(format!("Resets {reset}"), format!("초기화 {reset}")),
                        });
                details = details.child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().min_w_0().child(meter.name.clone()))
                        // One width, so that the bars line up.
                        .child(level(("reset-bar", index), meter.percent, true, cx).w(px(80.)))
                        .child(
                            div()
                                .w(px(140.))
                                .text_right()
                                .child(reset.unwrap_or("—".into())),
                        ),
                );
            }
            details
        })
}

fn count(tokens: Option<u64>) -> String {
    tokens.map(short_count).unwrap_or("—".into())
}

/// The end of the conversation while the Agent works: the line of its Thought, while one is
/// written and shows as one line. Background work has no turn to time.
fn working_row(spun: u8, thought: Option<String>, elapsed: Option<Duration>, cx: &App) -> Div {
    // It stands still for a user who asked for less motion.
    let step = if cx.reduce_motion() { 0 } else { spun };
    let angle = radians(f32::from(step) * std::f32::consts::TAU / f32::from(SPIN_STEPS));
    h_flex()
        .gap_2()
        .text_color(cx.theme().muted_foreground)
        // Its one gap shows the turn.
        .child(Icon::new(IconName::LoaderCircle).small().rotate(angle))
        .child(
            div()
                .min_w_0()
                .truncate()
                .child(thought.unwrap_or_else(|| tr("Working…", "작업 중…").into())),
        )
        .children(elapsed.map(|elapsed| div().flex_none().child(elapsed_text(elapsed))))
}

/// A share of a limit, as a bar and a number, both in the warning colour when nearly full.
fn level(id: impl Into<ElementId>, percent: Option<f64>, bar: bool, cx: &App) -> Div {
    let warning = percent
        .is_some_and(nearly_full)
        .then_some(cx.theme().warning);
    let bar = percent.filter(|_| bar).map(|percent| {
        Progress::new(id)
            .xsmall()
            .w(px(40.))
            .value(percent as f32)
            .when_some(warning, |this, color| this.color(color))
    });
    let number = percent.map_or("—".into(), |percent| format!("{percent:.0}%"));
    h_flex().gap_1().children(bar).child(
        div()
            .when_some(warning, |this, color| this.text_color(color))
            .child(number),
    )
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
        self.fetch_images(cx);
        let loads = self.registry.read(cx).session(self.id);
        let loads = loads.map_or(self.loads, |session| session.conversation.loads());
        if std::mem::replace(&mut self.loads, loads) != loads {
            self.flipped_thoughts.clear();
            self.anchor = None;
            self.replies.clear();
            self.measured.clear();
        }
        self.update_replies(cx);
        // The selection loses the text that is not drawn.
        let selection = TextSelection::has_selection(window, cx);
        let Some(session) = self.registry.read(cx).session(self.id) else {
            return v_flex();
        };
        // Set here, so that it follows the language.
        let name = &session.agent;
        let placeholder: SharedString =
            tr(format!("Message {name}"), format!("{name}에게 메시지")).into();
        let working = session.status() == Status::Working;
        let elapsed = session.conversation.turn_elapsed();
        let level = cx.global::<ChosenThoughtLevel>().0;
        let thought = tool_group::working_thought(session.conversation.items(), working, level)
            .map(|text| thought_line(text, false));
        // Before `rows` are those of the new level. The observer of the level runs too late for
        // this. An item that is still held has not been scrolled away from.
        if std::mem::replace(&mut self.level, level) != level {
            self.anchor = self.anchor.or_else(|| self.top_item());
        }
        let pending = session.conversation.pending_permission().map(|p| p.id);
        let new_card = std::mem::replace(&mut self.keyed, pending) != pending;
        // The next card takes the keys over.
        if new_card && self.permission_focus.is_focused(window) {
            self.reveal = Some(Reveal::Permission);
        }
        // A new Question is read from its top, unless the user is reading something else.
        let asked = waiting.first().map(|(_, id, _)| *id);
        if std::mem::replace(&mut self.asked, asked) != asked {
            self.pinned = asked.is_some() && self.following;
        }
        // So is a request in a Pane, which may be too low to show its command from the end.
        if new_card && pending.is_some() && self.in_pane {
            self.pinned = self.following;
        }
        self.rows = tool_group::rows(session.conversation.items(), working, level);
        let waiting_card = || {
            let mut items = session.conversation.items().iter();
            items.position(|item| matches!(item, Item::Permission(p) if p.outcome.is_none()))
        };
        let pinned_row = self
            .pinned
            .then(|| {
                let asked = waiting.first().map(|(index, ..)| *index);
                asked.or_else(|| self.in_pane.then(waiting_card).flatten())
            })
            .flatten()
            .and_then(|index| tool_group::row_of(&self.rows, index));
        // The row of the card, and whether it is a form.
        let reveal = self.reveal.take().and_then(|reveal| match reveal {
            Reveal::Form(index) => Some((index, true)),
            Reveal::Permission => waiting_card().map(|index| (index, false)),
        });
        let reveal = reveal
            .and_then(|(index, form)| tool_group::row_of(&self.rows, index).map(|row| (row, form)));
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
        let commands = model_command::completions(
            session.conversation.commands(),
            &session.conversation.settings,
        );
        let bars = !self.in_pane && window.viewport_size().width >= BARS_FROM;
        let notice = self.notice.as_ref().map(|(notice, _)| notice.as_str());
        let closing_hint = self.closing_hint.is_some().then(|| {
            tr(
                "Press Ctrl+C again to close this Session",
                "Ctrl+C를 한 번 더 누르면 이 Session이 닫힙니다",
            )
        });
        let line = if self.in_pane {
            pane_line(&session.conversation, notice, closing_hint, cx)
        } else {
            let panel = self.panel.as_ref();
            status_line(&session.conversation, notice, panel, bars, cx)
        };
        // A Pane with a box has it in its one row.
        let closing_hint = closing_hint.filter(|_| !self.in_pane || read_only.is_some());
        let controls = controls(
            &session.conversation,
            self.panel.as_ref(),
            &self.picker_focus,
            self.in_pane,
            cx,
        )
        .into_any_element();
        let turn_open = session.conversation.turn_open();
        let on_enter = on_enter(&self.composer.read(cx).value(cx), &session.conversation);
        let takes_images = session.conversation.takes_images;
        let listing = self.in_pane && self.composer.read(cx).is_listing(cx);
        let queue = (!listing)
            .then(|| queue_view::view(&session.queue, read_only.is_none(), self.in_pane, cx))
            .flatten();
        if working {
            self.spin(cx);
        }
        self.composer.update(cx, |composer, cx| {
            composer.set_placeholder(placeholder, window, cx);
            composer.set_commands(&commands, cx);
            composer.set_row(controls, turn_open, on_enter, takes_images);
            if answered {
                composer.focus(window, cx);
            }
        });
        // A scroll that ends at the end, or in a conversation that fits, keeps following.
        // A tool call or a Tool Group that opens or closes stays where it is instead: the offset
        // still is that of the layout before it, which was at the end.
        if let Some((row, form)) = reveal {
            self.following = false;
            self.pinned = false;
            self.anchor = None;
            let view = self.scroll.bounds();
            match self.scroll.bounds_for_item(row) {
                // A form is sent from its end. A permission request is read from its top.
                Some(card) if form && card.size.height > view.size.height => {
                    let mut offset = self.scroll.offset();
                    offset.y = view.bottom() - card.bottom();
                    self.scroll.set_offset(offset);
                }
                // The least it takes to show all of the card, or its top when it does not fit.
                _ => self.scroll.scroll_to_item(row),
            }
        } else if std::mem::take(&mut self.toggled) | self.mockups.take_toggled() {
            self.following = false;
            self.pinned = false;
            self.anchor = None;
        } else {
            self.following |= self.scroll.max_offset().y + self.scroll.offset().y <= px(1.);
        }
        // On every frame: Markdown is parsed off this thread, and grows after its event.
        let mut target = reveal.map(|(row, _)| row);
        if let Some(row) = pinned_row.filter(|_| reveal.is_none()) {
            target = Some(row);
            self.scroll.scroll_to_top_of_item(row);
        } else if self.following {
            self.anchor = None;
            self.scroll.scroll_to_bottom();
        } else if let Some(row) = self
            .anchor
            .and_then(|index| tool_group::row_from(&self.rows, index))
        {
            target = Some(row);
            self.scroll.scroll_to_top_of_item(row);
        }
        // Rows far out of view are left out, as drawing all of a long conversation takes longer than
        // a frame. Each keeps its place and its height, which scrolling goes by.
        let drawn = self.drawn_range(target, window);
        let mut measured = Vec::with_capacity(self.rows.len());
        let mut rows: Vec<AnyElement> = Vec::with_capacity(self.rows.len());
        if let Some(session) = self.registry.read(cx).session(self.id) {
            let items = session.conversation.items();
            for (place, row) in self.rows.iter().enumerate() {
                let shape = self.shape(row, items);
                let known = shape.is_some() && self.measured.get(place) == Some(&shape);
                let bounds = self.scroll.bounds_for_item(place).filter(|bounds| {
                    known
                        && !selection
                        && (bounds.bottom() < drawn.start || bounds.top() > drawn.end)
                });
                if let Some(bounds) = bounds {
                    let reply = match row {
                        Row::Item(index) => self.replies.get(index),
                        Row::Group(_) => None,
                    };
                    let space = div().flex_none().h(bounds.size.height);
                    // A click on a Reply gives it the focus, and with it the keys of the Session.
                    let space = space.when_some(reply, |space, (state, _)| {
                        space.track_focus(state.read(cx).focus_handle())
                    });
                    rows.push(space.into_any_element());
                    measured.push(shape);
                    continue;
                }
                rows.push(match row {
                    Row::Item(index) => self.item(*index, &items[*index], cx),
                    Row::Group(range) => self.tool_group(range.clone(), items, cx),
                });
                let parsing = matches!(row, Row::Item(index) if self.replies.get(index)
                    .is_some_and(|(state, _)| state.read(cx).is_parsing()));
                measured.push(shape.filter(|_| !parsing));
            }
        }
        self.measured = measured;
        let view = cx.entity();
        v_flex()
            .flex_1()
            .min_h_0()
            // Text wraps anew at another width or size, so that every row is to be measured again.
            .on_prepaint(move |bounds, window, cx| {
                view.update(cx, |this, cx| {
                    let at = (bounds.size.width, theme::font_size(cx));
                    if std::mem::replace(&mut this.measured_at, at) != at {
                        this.measured.clear();
                        cx.on_next_frame(window, |_, _, cx| cx.notify());
                    }
                })
            })
            .when(read_only.is_some(), |this| {
                this.track_focus(&self.read_only_focus)
            })
            .on_key_down(cx.listener(Self::ctrl_c))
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
                        this.anchor = None;
                    }))
                    .px_4()
                    // A low Pane has little room for it.
                    .map(|this| {
                        if listing {
                            this.py_0()
                        } else if self.in_pane {
                            this.py_2()
                        } else {
                            this.py_4()
                        }
                    })
                    .gap_4()
                    .children(rows)
                    .when(working, |this| {
                        this.child(working_row(self.spun, thought, elapsed, cx))
                    }),
            )
            .map(|this| match read_only {
                Some(why) => this.children(queue).child(
                    div()
                        .map(|this| {
                            if self.in_pane {
                                this.px_2().py_1().text_xs()
                            } else {
                                this.p_4()
                            }
                        })
                        .text_color(cx.theme().muted_foreground)
                        .child(one_row("read-only", why.into(), self.in_pane)),
                ),
                None => this
                    .children(queue)
                    .child(self.composer.clone())
                    .child(line),
            })
            .when_some(closing_hint, |this, text| {
                this.child(
                    div()
                        .map(|this| {
                            if self.in_pane {
                                this.px_2()
                            } else {
                                this.px_4().pb_2()
                            }
                        })
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(one_row("closing-hint", text.into(), self.in_pane)),
                )
            })
    }
}
