//! The main column: the Terminal or the Session that `ahi::panes` puts on the left, and the Panes of
//! its Children.

use ahi::language::tr;
use ahi::panes::{Panes, share_at};
use ahi::protocol::Closing;
use ahi::registry::{Session, SessionId, Tab};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{SpacesView, shown_title, status_text, status_word};
use crate::session_view::SessionView;
use crate::terminal_view::TerminalView;

/// The border beside the Panes, while it is dragged. Nothing follows the pointer.
struct Border;

impl Render for Border {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// A Session that has been on screen.
pub(super) struct Shown {
    pub(super) view: Entity<SessionView>,
    /// Holds all of it on screen, so that the focus can be followed into it.
    within: FocusHandle,
}

impl SpacesView {
    /// What the keys go to.
    pub(super) fn focused(&self) -> Option<Tab> {
        self.panes.map(|panes| panes.focused())
    }

    /// The Sessions on screen.
    pub(super) fn visible(&self, cx: &App) -> Vec<SessionId> {
        let Some(panes) = self.panes else {
            return Vec::new();
        };
        let left = match panes.left() {
            Tab::Session(id) => Some(id),
            Tab::Terminal(_) => None,
        };
        let children = panes.children(self.registry.read(cx));
        left.into_iter().chain(children).collect()
    }

    /// Gives `tab` the focus, and puts it on screen.
    pub(super) fn select(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        let registry = self.registry.read(cx);
        let panes = match self.panes {
            Some(mut panes) => {
                panes.select(tab, registry);
                panes
            }
            None => Panes::new(tab, registry),
        };
        self.show(panes, window, cx);
        self.focus_shown(window, cx);
    }

    /// Puts the keys where [`SpacesView::focused`] says.
    fn focus_shown(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.focused() else {
            return;
        };
        match tab {
            Tab::Session(id) => {
                let view = self.views[&id].view.clone();
                view.update(cx, |view, cx| view.focus(window, cx));
            }
            Tab::Terminal(id) => {
                let view = self.terminals[&id].clone();
                view.update(cx, |view, cx| view.focus(window, cx));
            }
        }
    }

    /// Puts `panes` on screen, and leaves the keys where they are.
    fn show(&mut self, panes: Panes, window: &mut Window, cx: &mut Context<Self>) {
        self.panes = Some(panes);
        let tab = panes.focused();
        if let Some(space) = self.registry.read(cx).space_holding(tab) {
            self.front.insert(space.id, tab);
        }
        if let Tab::Session(id) = tab {
            // Else it could be under a collapsed Parent, with no row to show it.
            for ancestor in self.registry.read(cx).ancestors(id) {
                self.collapsed.remove(&ancestor);
            }
        }
        if let Tab::Terminal(id) = tab {
            self.terminals.entry(id).or_insert_with(|| {
                let (registry, requests) = (self.registry.clone(), self.requests.clone());
                cx.new(|cx| TerminalView::new(registry, id, requests, cx))
            });
        }
        self.make_views(window, cx);
        self.see(window, cx);
        cx.notify();
    }

    /// Makes the view of each Session on screen that has none, such as a Child that just opened,
    /// and tells each whether a Pane holds it and whether it has the focus.
    fn make_views(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let left = self.panes.map(|panes| panes.left());
        let visible = self.visible(cx);
        for (id, shown) in &self.views {
            if !visible.contains(id) {
                shown.view.update(cx, |view, _| view.hide());
            }
        }
        for id in visible {
            let in_pane = left != Some(Tab::Session(id));
            let focused = self.focused() == Some(Tab::Session(id));
            if let Some(shown) = self.views.get(&id) {
                shown.view.update(cx, |view, cx| {
                    view.set_in_pane(in_pane, cx);
                    view.set_focused(focused);
                });
                continue;
            }
            let (registry, requests) = (self.registry.clone(), self.requests.clone());
            let session = registry.read(cx).session(id);
            let directory = session
                .filter(|_| self.machine.is_none())
                .map(|session| session.directory.clone());
            let c_down = self.c_down.clone();
            let view = cx
                .new(|cx| SessionView::new(registry, id, requests, directory, c_down, window, cx));
            view.update(cx, |view, cx| {
                view.set_in_pane(in_pane, cx);
                view.set_focused(focused);
            });
            let within = cx.focus_handle();
            self.views.insert(id, Shown { view, within });
        }
    }

    /// Marks the Session that the keys are in, where they got there by themselves, as `Tab` takes
    /// them from button to button. Not by `on_focus_in`, which an inactive window never calls.
    pub(super) fn follow_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let within = |id: &SessionId| self.views[id].within.contains_focused(window, cx);
        let Some(id) = self.visible(cx).into_iter().find(within) else {
            return;
        };
        if self.focused() == Some(Tab::Session(id)) {
            return;
        }
        // Not while the window is being drawn.
        cx.defer_in(window, move |this, window, cx| {
            if let Some(mut panes) = this.panes {
                panes.select(Tab::Session(id), this.registry.read(cx));
                this.show(panes, window, cx);
            }
        });
    }

    /// Follows what opened and closed. `false` when the left is gone.
    pub(super) fn settle(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(old) = self.panes else {
            return true;
        };
        let mut panes = old;
        if !panes.settle(self.registry.read(cx)) {
            return false;
        }
        // This runs for every message of the Server, which mostly changes nothing here.
        if panes == old {
            self.make_views(window, cx);
            return true;
        }
        self.show(panes, window, cx);
        // Only a Pane that is gone moves the keys. One that opens takes none from what is typed.
        if panes.focused() != old.focused() {
            self.focus_shown(window, cx);
        }
        true
    }

    /// The left and, beside it, the Panes in their share of the width.
    pub(super) fn main_view(&self, panes: Panes, cx: &Context<Self>) -> AnyElement {
        let left = match panes.left() {
            Tab::Session(id) => self
                .session_area(id)
                .child(self.conversation_area(id, cx))
                .into_any_element(),
            Tab::Terminal(id) => div()
                .flex_1()
                .min_h_0()
                .child(self.terminals[&id].clone())
                .into_any_element(),
        };
        let registry = self.registry.read(cx);
        let children = panes.children(registry);
        if children.is_empty() {
            return left;
        }
        // Over the border, and wider than it. It keeps the press from what it covers, which
        // would select text or take the focus.
        let handle = div()
            .id("panes-border")
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(-4.))
            .w(px(7.))
            .occlude()
            .cursor_col_resize()
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_drag(Border, |_, _, _, cx| cx.new(|_| Border));
        let column = v_flex()
            .relative()
            .w(relative(self.share))
            .flex_none()
            .min_h_0()
            .border_l_1()
            .border_color(cx.theme().border)
            .children(children.into_iter().enumerate().filter_map(|(index, id)| {
                let session = registry.session(id)?;
                let focused = panes.focused() == Tab::Session(id);
                let pane = self
                    .session_area(id)
                    .child(self.pane_header(session, focused, cx))
                    .child(self.conversation_area(id, cx))
                    // Last, so that nothing of the Pane is in front of it.
                    .child(self.views[&id].view.read(cx).drop_target())
                    .when(index > 0, |pane| {
                        pane.border_t_1().border_color(cx.theme().border)
                    });
                Some(pane)
            }))
            .child(handle);
        h_flex()
            .flex_1()
            .items_stretch()
            .min_h_0()
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<Border>, _, cx| {
                let from_right = event.bounds.right() - event.event.position.x;
                this.share = share_at(from_right.into(), event.bounds.size.width.into());
                cx.notify();
            }))
            .child(v_flex().flex_1().min_w_0().child(left))
            .child(column)
            .into_any_element()
    }

    /// Where a Session is on screen.
    fn session_area(&self, id: SessionId) -> Div {
        v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .track_focus(&self.views[&id].within)
            // Else a press would move the focus on to the area itself, where nothing is typed.
            .on_any_mouse_down(|_, window, _| window.prevent_default())
    }

    /// The view of a Session. A press anywhere in it gives it the focus ahead of the click, so
    /// that what was clicked can then take it.
    fn conversation_area(&self, id: SessionId, cx: &Context<Self>) -> Div {
        v_flex()
            .flex_1()
            .min_h_0()
            .capture_any_mouse_down(cx.listener(move |this, _, window, cx| {
                this.press(id, window, cx);
            }))
            .child(self.views[&id].view.clone())
    }

    /// Gives a pressed Session the focus, unless it is in it already.
    fn press(&mut self, id: SessionId, window: &mut Window, cx: &mut Context<Self>) {
        if !self.views[&id].within.contains_focused(window, cx) {
            self.select(Tab::Session(id), window, cx);
        }
    }

    /// The title, Status and close button of the Pane of `session`.
    fn pane_header(
        &self,
        session: &Session,
        focused: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = session.id;
        let title = shown_title(session);
        let close = Button::new(SharedString::from(format!("close-pane-{id}")))
            .ghost()
            .xsmall()
            .icon(IconName::X)
            .accessibility_label(tr(
                format!("Close Pane {title}"),
                format!("{title} Pane 닫기"),
            ))
            .tooltip(tr("Close Session", "Session 닫기"))
            .on_click(cx.listener(move |this, _, _, _| this.ask_close(Closing::Session(id))));
        // A press on it does not reach the header, which would take the focus to this Pane.
        let close = div()
            .on_any_mouse_down(|_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .child(close);
        h_flex()
            .flex_none()
            .gap_2()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .text_sm()
            .on_any_mouse_down(cx.listener(move |this, _, window, cx| this.press(id, window, cx)))
            .when(focused, |header| {
                header
                    .bg(cx.theme().accent)
                    .border_color(cx.theme().primary)
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .child(div().flex_1().min_w_0().truncate().child(title))
            .child(status_text(status_word(session.status(), cx)))
            .child(close)
    }
}
