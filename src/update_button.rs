//! The button that installs a newer release and restarts into it, and what is said when that fails.

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use ahi::language::tr;
use ahi::update::{Repository, Version};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    tooltip::Tooltip,
};
use gpui_kit::*;

const INTERVAL: Duration = Duration::from_secs(5 * 60);

/// Where the update to a newer release stands.
enum Update {
    None,
    /// With why the last install of it failed.
    Available(Version, Option<String>),
    Installing,
    /// With the path to restart from.
    Installed(PathBuf),
}

pub struct UpdateButton {
    update: Update,
    /// Replaced, and so dropped, when the window is activated again.
    check: Task<()>,
}

/// Checks now and then at every interval, until dropped.
fn check(cx: &Context<UpdateButton>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        loop {
            let found = cx
                .background_spawn(async { Repository::default().check() })
                .await;
            if this.update(cx, |this, cx| this.checked(found, cx)).is_err() {
                break;
            }
            cx.background_executor().timer(INTERVAL).await;
        }
    })
}

impl UpdateButton {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.check = check(cx);
            }
        })
        .detach();
        Self {
            update: Update::None,
            check: check(cx),
        }
    }

    /// Offers the release that a check found, keeping why it failed to install.
    fn checked(&mut self, found: io::Result<Option<Version>>, cx: &mut Context<Self>) {
        match found {
            Ok(Some(version))
                if matches!(self.update, Update::None)
                    || matches!(self.update, Update::Available(old, _) if old != version) =>
            {
                self.update = Update::Available(version, None);
                cx.notify();
            }
            Ok(_) => {}
            Err(error) => eprintln!("{}: {error}", tr("Update check", "업데이트 확인")),
        }
    }

    fn install(&mut self, version: Version, cx: &mut Context<Self>) {
        self.update = Update::Installing;
        cx.notify();
        let work = cx.background_spawn(async move { Repository::default().install(version) });
        cx.spawn(async move |this, cx| {
            let installed = work.await;
            // Fails only once the window is gone.
            let _ = this.update(cx, |this, cx| {
                this.update = match installed {
                    Ok(path) => Update::Installed(path),
                    Err(error) => Update::Available(version, Some(error.to_string())),
                };
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for UpdateButton {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let row = h_flex().gap_2().mr_2();
        let button = Button::new("update").primary().small();
        let button = match &self.update {
            Update::None => return row,
            &Update::Available(version, _) => button
                .icon(IconName::Download)
                .label(tr("Update", "업데이트"))
                .tooltip(tr(
                    format!("Install v{version}"),
                    format!("v{version} 설치"),
                ))
                .on_click(cx.listener(move |this, _, _, cx| this.install(version, cx))),
            Update::Installing => button
                .label(tr("Installing…", "설치 중…"))
                .loading(true)
                .disabled(true),
            Update::Installed(path) => {
                let path = path.clone();
                button
                    .label(tr("Restart", "다시 시작"))
                    .tooltip(tr("Restart into the new version", "새 버전으로 다시 시작"))
                    .on_click(move |_, _, cx| {
                        cx.set_restart_path(path.clone());
                        cx.restart();
                    })
            }
        };
        let failure = match &self.update {
            Update::Available(_, Some(error)) => Some(error),
            _ => None,
        };
        row.child(div().occlude().child(button))
            .children(failure.map(|error| {
                let said: SharedString = tr(
                    format!("The update could not be installed: {error}"),
                    format!("업데이트를 설치하지 못했습니다: {error}"),
                )
                .into();
                div()
                    .id("update-problem")
                    .occlude()
                    .max_w(px(480.))
                    .truncate()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(said.clone())
                    // Says all of it, when the title bar has no room for that.
                    .tooltip(move |window, cx| Tooltip::new(said.clone()).build(window, cx))
            }))
    }
}
