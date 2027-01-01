//! What the chords and the `Ctrl+A` prefix of `ahi::shortcuts` do to the window, and the list or
//! the input that some of them put over it.

use std::path::PathBuf;

use ahi::keys::Key;
use ahi::language::tr;
use ahi::protocol::Request;
use ahi::registry::{Space, Tab, space_name};
use ahi::shortcuts::{Command, ListPress, Prefix, Press, list_press};
use gpui_kit::component::{
    ActiveTheme as _, Selectable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::*;

use super::{FIRST_AGENT, SpacesView, TERMINALS, confirm_end, heading, shown_tab};

pub(super) struct Shortcuts {
    prefix: Prefix,
    overlay: Option<Overlay>,
    /// Holds the focus while the prefix or a list waits for a key, so that no input method
    /// composes it into what was focused.
    keys: FocusHandle,
    /// What had the focus before `keys` or the overlay took it.
    back: Option<FocusHandle>,
    /// Set while the second `Ctrl+A` goes to what had the focus.
    passing: bool,
    _interceptor: Subscription,
}

/// What lies over the window until a key or a click is done with it.
enum Overlay {
    List {
        title: &'static str,
        rows: Vec<(SharedString, Tab)>,
        selected: usize,
    },
    Rename {
        input: Entity<InputState>,
        _typed: Subscription,
    },
}

impl Shortcuts {
    /// Takes the keys of `window` ahead of what has its focus.
    pub(super) fn new(window: &mut Window, cx: &mut Context<SpacesView>) -> Self {
        let (view, handle) = (cx.weak_entity(), window.window_handle());
        let interceptor = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() == handle {
                // Fails only once the window is gone.
                let _ = view.update(cx, |this, cx| this.key(&event.keystroke, window, cx));
            }
        });
        Self {
            prefix: Prefix::default(),
            overlay: None,
            keys: cx.focus_handle(),
            back: None,
            passing: false,
            _interceptor: interceptor,
        }
    }

    /// Drops what waits for a key, whose tabs are gone.
    pub(super) fn reset(&mut self) {
        self.prefix.disarm();
        self.overlay = None;
        self.back = None;
    }
}

impl SpacesView {
    fn key(&mut self, stroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.shortcuts.passing) || window.has_active_dialog(cx) {
            return;
        }
        if self.shortcuts.overlay.is_some() {
            return self.overlay_key(&stroke.key, window, cx);
        }
        // Something took the focus elsewhere.
        if self.shortcuts.prefix.armed() && !self.shortcuts.keys.is_focused(window) {
            self.shortcuts.reset();
        }
        let key = Key {
            name: &stroke.key,
            control: stroke.modifiers.control,
            alt: stroke.modifiers.alt,
            shift: stroke.modifiers.shift,
            platform: stroke.modifiers.platform,
            ..Key::default()
        };
        match self.shortcuts.prefix.press(&key, cfg!(target_os = "macos")) {
            Press::Pass => return,
            Press::Arm => {
                self.shortcuts.back = window.focused(cx);
                window.focus(&self.shortcuts.keys, cx);
            }
            Press::Wait => {}
            Press::Disarm => self.focus_back(window, cx),
            Press::Run(command) => {
                self.focus_back(window, cx);
                self.run(command, window, cx);
            }
            Press::Through => {
                self.focus_back(window, cx);
                self.shortcuts.passing = true;
                let stroke = stroke.clone();
                window.defer(cx, move |window, cx| {
                    window.dispatch_keystroke(stroke, cx);
                });
            }
        }
        cx.stop_propagation();
    }

    fn focus_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(back) = self.shortcuts.back.take() {
            window.focus(&back, cx);
        }
    }

    fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        // With no Server, there is nothing to ask of it.
        if self.requests.is_closed() {
            if command == Command::CloseWindow {
                window.remove_window();
            }
            return;
        }
        match command {
            Command::NewSpace => match self.host() {
                Some(_) => self.path.update(cx, |path, cx| path.focus(window, cx)),
                None => self.choose_space(window, cx),
            },
            Command::NewTab => {
                let Some(directory) = self.current_space(cx) else {
                    return;
                };
                if TERMINALS {
                    return self.open_terminal(&directory);
                }
                let spaces = self.registry.read(cx).spaces();
                if let Some(space) = spaces.iter().position(|s| s.directory == directory) {
                    self.open_session(space, FIRST_AGENT, cx);
                }
            }
            Command::CloseTab => match self.selected {
                Some(Tab::Session(id)) => self.close(id, window, cx),
                Some(Tab::Terminal(terminal)) => self.send(Request::CloseTerminal { terminal }),
                None => {}
            },
            Command::CloseSpace => self.close_space(window, cx),
            Command::SelectTab(at) => {
                if let Some(&(_, tab)) = self.current_tabs(cx).get(at) {
                    self.select(tab, window, cx);
                }
            }
            Command::NextTab => self.step_tab(1, window, cx),
            Command::PreviousTab => self.step_tab(-1, window, cx),
            Command::ChooseTab => {
                let current = self.current_tab(cx);
                let rows = self.current_tabs(cx);
                let selected = rows.iter().position(|&(_, tab)| Some(tab) == current);
                let title = tr("Tabs", "탭");
                self.list(title, rows, selected, window, cx);
            }
            Command::ChooseSpace => {
                let spaces = self.registry.read(cx).spaces();
                let listed = spaces.iter().filter_map(|space| {
                    let name = SharedString::from(space_name(&space.directory));
                    shown_tab(space).map(|tab| (name, tab, space))
                });
                let listed: Vec<(SharedString, Tab, &Space)> = listed.collect();
                let selected = self
                    .selected
                    .and_then(|tab| listed.iter().position(|(_, _, space)| space.holds(tab)));
                let rows = listed.into_iter().map(|(name, tab, _)| (name, tab));
                let rows = rows.collect();
                self.list("Space", rows, selected, window, cx);
            }
            Command::RenameTab => self.rename(window, cx),
            Command::CloseWindow => window.remove_window(),
        }
    }

    /// The directory of the Space of what is selected.
    fn current_space(&self, cx: &App) -> Option<PathBuf> {
        let space = self.registry.read(cx).space_holding(self.selected?)?;
        Some(space.directory.clone())
    }

    /// The tabs of the Space of what is selected, by their labels.
    fn current_tabs(&self, cx: &App) -> Vec<(SharedString, Tab)> {
        let registry = self.registry.read(cx);
        let space = self.selected.and_then(|tab| registry.space_holding(tab));
        space.map_or_else(Vec::new, |space| self.labelled_tabs(space, cx))
    }

    fn step_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let tabs = self.current_tabs(cx);
        let current = self.current_tab(cx);
        if let Some(at) = tabs.iter().position(|&(_, tab)| Some(tab) == current) {
            let next = (at as isize + step).rem_euclid(tabs.len() as isize);
            self.select(tabs[next as usize].1, window, cx);
        }
    }

    /// Closes every tab of the Space of what is selected, asking first when that ends a turn.
    fn close_space(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(directory) = self.current_space(cx) else {
            return;
        };
        let spaces = self.registry.read(cx).spaces();
        let Some(space) = spaces.iter().find(|s| s.directory == directory) else {
            return;
        };
        let busy = space.sessions.iter().any(|session| space.busy(session));
        let name = space_name(&directory);
        let request = move || Request::CloseSpace {
            directory: directory.clone(),
        };
        if !busy {
            return self.send(request());
        }
        let title = tr(format!("Close {name}?"), format!("{name}을(를) 닫을까요?"));
        let ok = tr("Close Space", "Space 닫기");
        confirm_end(title, ok, request, self.requests.clone(), window, cx);
    }

    fn list(
        &mut self,
        title: &'static str,
        rows: Vec<(SharedString, Tab)>,
        selected: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if rows.is_empty() {
            return;
        }
        self.shortcuts.back = window.focused(cx);
        window.focus(&self.shortcuts.keys, cx);
        self.shortcuts.overlay = Some(Overlay::List {
            title,
            rows,
            selected: selected.unwrap_or(0),
        });
        cx.notify();
    }

    /// Puts an input over the window for the name of the current tab.
    fn rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.current_tab(cx) else {
            return;
        };
        let registry = self.registry.read(cx);
        let name = match tab {
            Tab::Terminal(id) => registry.terminal(id).and_then(|t| t.name.clone()),
            Tab::Session(id) => registry
                .session(id)
                .and_then(|s| s.title().map(str::to_owned)),
        };
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |input, cx| {
            input.set_value(name.unwrap_or_default(), window, cx)
        });
        let typed = cx.subscribe_in(&input, window, move |this, input, event, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                let name = input.read(cx).value().to_string();
                this.send(Request::Rename { tab, name });
                this.close_overlay(window, cx);
            }
        });
        self.shortcuts.back = window.focused(cx);
        input.update(cx, |input, cx| input.focus(window, cx));
        self.shortcuts.overlay = Some(Overlay::Rename {
            input,
            _typed: typed,
        });
        cx.notify();
    }

    fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shortcuts.overlay = None;
        self.focus_back(window, cx);
        cx.notify();
    }

    /// A click elsewhere is done with the prefix and the overlay. The focus goes back ahead of
    /// the click, so that what was clicked can take it, and a menu it opens can return it.
    fn clicked_away(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shortcuts.prefix.disarm();
        self.close_overlay(window, cx);
    }

    fn overlay_key(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        match &mut self.shortcuts.overlay {
            Some(Overlay::List { rows, selected, .. }) => {
                match list_press(name, *selected, rows.len()) {
                    ListPress::Move(to) => {
                        *selected = to;
                        cx.notify();
                    }
                    ListPress::Pick(at) => {
                        let tab = rows[at].1;
                        self.pick(tab, window, cx);
                    }
                    ListPress::Cancel => self.close_overlay(window, cx),
                    ListPress::Ignore => {}
                }
                cx.stop_propagation();
            }
            // All else is typed into the input.
            Some(Overlay::Rename { .. }) if name == "escape" => {
                self.close_overlay(window, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn pick(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(window, cx);
        // It may have closed, or a Session taken its place, while it was listed.
        let space = self.registry.read(cx).space_holding(tab);
        if space.is_some_and(|space| space.tabs().contains(&tab)) {
            self.select(tab, window, cx);
        }
    }

    /// The overlay, and what holds the focus for the prefix.
    pub(super) fn shortcut_layer(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let panel = self.shortcuts.overlay.as_ref().map(|overlay| {
            let content = match overlay {
                Overlay::List {
                    title,
                    rows,
                    selected,
                } => v_flex()
                    .gap_1()
                    .child(heading(title))
                    .children(rows.iter().enumerate().map(|(at, (label, tab))| {
                        let tab = *tab;
                        Button::new(("pick", at))
                            .ghost()
                            .small()
                            .w_full()
                            .selected(at == *selected)
                            .accessibility_label(label.clone())
                            .child(
                                div()
                                    .w_full()
                                    .truncate()
                                    .child(format!("{}  {label}", at + 1)),
                            )
                            .on_click(
                                cx.listener(move |this, _, window, cx| this.pick(tab, window, cx)),
                            )
                    }))
                    .into_any_element(),
                Overlay::Rename { input, .. } => v_flex()
                    .gap_1()
                    .child(heading(tr("Rename tab", "탭 이름 바꾸기")))
                    .child(Input::new(input).small())
                    .into_any_element(),
            };
            div().flex().justify_center().pt_8().child(
                div()
                    .w(px(320.))
                    .max_h(px(400.))
                    .id("shortcut-overlay")
                    .overflow_y_scroll()
                    .occlude()
                    .on_mouse_down_out(
                        cx.listener(|this, _, window, cx| this.clicked_away(window, cx)),
                    )
                    .p_2()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().background)
                    .shadow_lg()
                    .child(content),
            )
        });
        // Over the whole window, and takes no click of its own.
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .track_focus(&self.shortcuts.keys)
                    // Of no size, so every click is outside it. The overlay sees to its own.
                    .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                        if this.shortcuts.overlay.is_none() {
                            this.clicked_away(window, cx);
                        }
                    })),
            )
            .children(panel)
    }
}
