//! The button that installs a newer release and restarts into it, and what is said when that fails.
//! And the restart of the Server, so that the one that answers is of the app's version.

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use ahi::language::tr;
use ahi::protocol::Ending;
use ahi::update::{Repository, Version};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::*;

use crate::spaces_view::SpacesView;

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
    /// Knows what a restart would end.
    spaces: WeakEntity<SpacesView>,
    /// Replaced, and so dropped, when the window is activated again.
    check: Task<()>,
}

/// What restarting the Server would end, to be said before it is done.
pub fn warning(ending: Ending) -> Option<SharedString> {
    let Ending {
        working,
        sessions,
        shells,
    } = ending;
    // An older Server counts only those at work.
    let sessions = sessions.max(working);
    if sessions == 0 && shells == 0 {
        return None;
    }
    let mut said = tr(
        format!("Restarting ends Sessions: {sessions}, shells: {shells}."),
        format!("다시 시작하면 Session {sessions}개와 셸 {shells}개가 끝납니다."),
    );
    if working > 0 {
        said.push(' ');
        said.push_str(&tr(
            format!("Working Sessions: {working}, whose turns stop."),
            format!("작업 중인 Session {working}개는 작업이 끊깁니다."),
        ));
    }
    Some(said.into())
}

/// Ends the Server, and with it every Agent, and restarts the app, from `path` when a release was
/// installed there. The app then starts a Server of its own version. With `host`, the window is
/// that of another machine, and only the app restarts.
pub fn restart(path: Option<PathBuf>, host: Option<String>, cx: &mut App) {
    let stopped = cx.background_spawn(async move {
        // Elsewhere the Server is in this process, and ends with it.
        #[cfg(unix)]
        if let Some(directory) = ahi::config::directory() {
            ahi::client::stop_before_restart(host.as_deref(), &directory)?;
        }
        io::Result::Ok(())
    });
    cx.spawn(async move |cx| {
        // The restarted app offers to restart a Server that is still there.
        if let Err(error) = stopped.await {
            eprintln!("{}: {error}", tr("Server restart", "Server 다시 시작"));
        }
        cx.update(|cx| {
            if let Some(path) = path {
                cx.set_restart_path(path);
            }
            cx.restart();
        });
    })
    .detach();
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
    pub fn new(
        spaces: WeakEntity<SpacesView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.check = check(cx);
            }
        })
        .detach();
        Self {
            update: Update::None,
            spaces,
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
        let button = Button::new("update").primary().small();
        let button = match &self.update {
            // Takes no room.
            Update::None => return div(),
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
                let spaces = self.spaces.upgrade();
                let host = spaces.and_then(|spaces| spaces.read(cx).host().map(str::to_owned));
                button
                    .label(tr("Restart", "다시 시작"))
                    .tooltip(tr("Restart into the new version", "새 버전으로 다시 시작"))
                    .on_click(move |_, _, cx| restart(Some(path.clone()), host.clone(), cx))
            }
        };
        let said: Option<SharedString> = match &self.update {
            Update::Available(_, Some(error)) => Some(
                tr(
                    format!("The update could not be installed: {error}"),
                    format!("업데이트를 설치하지 못했습니다: {error}"),
                )
                .into(),
            ),
            Update::Installed(_) => self
                .spaces
                .upgrade()
                .and_then(|spaces| warning(spaces.read(cx).ending(cx))),
            _ => None,
        };
        v_flex()
            .px_2()
            .pt_2()
            .gap_1()
            .child(h_flex().child(button))
            .children(said.map(|said| {
                div()
                    .id("update-note")
                    .truncate()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(said.clone())
                    // Says all of it, when the sidebar has no room for that.
                    .tooltip(move |window, cx| Tooltip::new(said.clone()).build(window, cx))
            }))
    }
}
