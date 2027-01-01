//! What the user has to do when their Agent cannot work. Independent of GPUI.

use serde::{Deserialize, Serialize};

use crate::config::Agent;
use crate::language::tr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Need {
    /// The Agent did not start.
    Setup,
    /// The Agent wants the user to sign in.
    Login,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Guidance {
    pub need: Need,
    pub agent: Agent,
}

impl Guidance {
    /// Markdown, in the current language: the Agent's own words from `config.toml`, or else what
    /// holds for any Agent.
    pub fn text(&self) -> String {
        let Agent {
            name,
            command,
            setup,
            login,
            ..
        } = &self.agent;
        let own = match self.need {
            Need::Setup => setup,
            Need::Login => login,
        };
        if let Some(hint) = own {
            return hint.text().to_owned();
        }
        match self.need {
            Need::Setup => tr(
                format!(
                    "Make sure that `{command}`, the command of {name} in `config.toml`, is \
                     installed and runs in a terminal. Then send your message again."
                ),
                format!(
                    "`config.toml`에 있는 {name}의 명령 `{command}`가 설치되어 있고 터미널에서 \
                     실행되는지 확인한 뒤 메시지를 다시 보내세요."
                ),
            ),
            Need::Login => tr(
                format!("Sign in to {name} with its own tool, then send your message again."),
                format!("{name}의 도구로 로그인한 뒤 메시지를 다시 보내세요."),
            ),
        }
    }
}
