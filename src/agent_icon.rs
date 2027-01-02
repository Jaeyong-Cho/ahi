//! The icons of Agents, and the assets of the app with the logos among them.

use std::borrow::Cow;

use ahi::config::AgentIcon;
use gpui_kit::assets::{AllAssets, IconName};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

/// From LobeHub Icons (MIT, see `assets/LICENSE-LobeHub.txt`). The logos are trademarks of
/// Anthropic and OpenAI.
const CLAUDE: &str = "logos/claude.svg";
const CODEX: &str = "logos/codex.svg";

/// [`AllAssets`] and the logos.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let logo: &[u8] = match path {
            CLAUDE => include_bytes!("../assets/claude.svg"),
            CODEX => include_bytes!("../assets/codex.svg"),
            _ => return AllAssets.load(path),
        };
        Ok(Some(logo.into()))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        AllAssets.list(path)
    }
}

pub fn agent_icon(icon: AgentIcon, cx: &App) -> AnyElement {
    // `svg()` paints one color, so the logos, which have their own colors, are images. Their files
    // say 16 wide, not `1em`: an image is rasterized at twice what the file says.
    let logo = match icon {
        AgentIcon::Claude => CLAUDE,
        AgentIcon::Codex => CODEX,
        AgentIcon::Bot => {
            return svg()
                .path(IconName::Bot.path())
                .size_4()
                .flex_none()
                .text_color(cx.theme().foreground)
                .into_any_element();
        }
    };
    img(logo).size_4().flex_none().into_any_element()
}
