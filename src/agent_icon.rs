//! The icons of Agents, and the assets of the app with the logos among them.

use std::borrow::Cow;

use ahi::config::AgentIcon;
use gpui_kit::assets::{AllAssets, IconName};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

/// From Simple Icons (CC0-1.0): `claude.svg` of 16, and `openai.svg` of 15, the last to have it.
/// The logos are trademarks of Anthropic and OpenAI.
const CLAUDE: &str = "logos/claude.svg";
const OPENAI: &str = "logos/openai.svg";

/// [`AllAssets`] and the logos.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let logo: &[u8] = match path {
            CLAUDE => include_bytes!("../assets/claude.svg"),
            OPENAI => include_bytes!("../assets/openai.svg"),
            _ => return AllAssets.load(path),
        };
        Ok(Some(logo.into()))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        AllAssets.list(path)
    }
}

pub fn agent_icon(icon: AgentIcon, cx: &App) -> Svg {
    let (path, color) = match icon {
        AgentIcon::Claude => (CLAUDE.into(), rgb(0xd97757).into()),
        AgentIcon::Codex => (OPENAI.into(), cx.theme().foreground),
        AgentIcon::Bot => (IconName::Bot.path(), cx.theme().foreground),
    };
    svg().path(path).size_4().flex_none().text_color(color)
}
