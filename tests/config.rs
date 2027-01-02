//! `config.toml`, which the user also edits by hand.

use std::fs;

use ahi::config::{
    Agent, AgentIcon, Config, Hint, ThemeChoice, save_font_size, save_language, save_machines_open,
    save_sidebar_width, save_theme, save_thoughts,
};
use ahi::conversation::ThoughtLevel;
use ahi::font_size::FontSize;
use ahi::language::Language;

#[test]
fn a_missing_or_malformed_file_sets_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");

    assert_eq!(Config::load(&file).language, None);
    fs::write(&file, "language = ").unwrap();
    assert_eq!(Config::load(&file).language, None);
}

#[test]
fn reads_the_language_beside_what_it_does_not_know() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    fs::write(&file, "language = \"ko\"\n[other]\nkey = 1\n").unwrap();

    assert_eq!(Config::load(&file).language, Some(Language::Korean));
}

#[test]
fn saving_the_language_keeps_the_rest_of_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    fs::write(
        &file,
        "# mine\nlanguage = \"ko\" # hangul\n\n[other]\nkey = 1\n",
    )
    .unwrap();

    save_language(&file, Language::English).unwrap();

    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "# mine\nlanguage = \"en\" # hangul\n\n[other]\nkey = 1\n"
    );
}

#[test]
fn saving_creates_the_file_and_its_directory() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(".ahi").join("config.toml");

    save_language(&file, Language::Korean).unwrap();

    assert_eq!(Config::load(&file).language, Some(Language::Korean));
}

#[test]
fn saving_leaves_a_malformed_file_alone() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    fs::write(&file, "language = ").unwrap();

    assert!(save_language(&file, Language::Korean).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "language = ");
}

#[test]
fn the_machines_are_closed_until_saved_open() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    fs::write(&file, "# mine\nlanguage = \"ko\"\n").unwrap();
    assert!(!Config::load(&file).machines_open);

    save_machines_open(&file, true).unwrap();
    assert!(Config::load(&file).machines_open);
    save_machines_open(&file, false).unwrap();

    assert!(!Config::load(&file).machines_open);
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "# mine\nlanguage = \"ko\"\nmachines_open = false\n"
    );
}

#[test]
fn a_bad_machines_open_is_a_problem_and_closes_them() {
    let config = load("machines_open = \"yes\"\n");

    assert!(!config.machines_open);
    let [problem] = &config.problems[..] else {
        panic!("{:?}", config.problems);
    };
    assert!(problem.contains("machines_open"), "{problem}");
}

#[test]
fn the_sidebar_is_as_wide_as_was_saved_last() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    fs::write(&file, "# mine\nlanguage = \"ko\"\n").unwrap();
    assert_eq!(Config::load(&file).sidebar_width, 240.);

    save_sidebar_width(&file, 300.6).unwrap();

    assert_eq!(Config::load(&file).sidebar_width, 301.);
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "# mine\nlanguage = \"ko\"\nsidebar_width = 301\n"
    );
    assert_eq!(load("sidebar_width = 200.5\n").sidebar_width, 200.5);
}

#[test]
fn a_bad_sidebar_width_is_a_problem_and_gives_the_first_one() {
    for width in ["\"wide\"", "true", "nan", "inf", "-inf"] {
        let config = load(&format!("sidebar_width = {width}\n"));

        assert_eq!(config.sidebar_width, 240., "{width}");
        let [problem] = &config.problems[..] else {
            panic!("{width}: {:?}", config.problems);
        };
        assert!(problem.contains("sidebar_width"), "{problem}");
    }
}

#[test]
fn the_text_is_as_big_as_was_saved_last() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    fs::write(&file, "# mine\nlanguage = \"ko\"\n").unwrap();
    assert_eq!(Config::load(&file).font_size, FontSize::default());

    save_font_size(&file, FontSize::new(20.)).unwrap();

    assert_eq!(Config::load(&file).font_size, FontSize::new(20.));
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "# mine\nlanguage = \"ko\"\nfont_size = 20\n"
    );
    assert_eq!(load("font_size = 99\n").font_size, FontSize::new(28.));
}

#[test]
fn a_bad_font_size_is_a_problem_and_gives_the_first_one() {
    for size in ["\"big\"", "true", "nan", "inf", "-inf"] {
        let config = load(&format!("font_size = {size}\n"));

        assert_eq!(config.font_size, FontSize::default(), "{size}");
        assert_eq!(config.problems, ["font_size: not a number"], "{size}");
    }
}

#[test]
fn a_thought_is_one_line_until_another_level_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    assert_eq!(Config::load(&file).thoughts, ThoughtLevel::Line);
    fs::write(&file, "# mine\nlanguage = \"ko\"\n").unwrap();
    assert_eq!(Config::load(&file).thoughts, ThoughtLevel::Line);

    for (level, written) in [
        (ThoughtLevel::Hidden, "hidden"),
        (ThoughtLevel::Full, "full"),
        (ThoughtLevel::Line, "line"),
    ] {
        save_thoughts(&file, level).unwrap();

        assert_eq!(Config::load(&file).thoughts, level);
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            format!("# mine\nlanguage = \"ko\"\nthoughts = \"{written}\"\n")
        );
    }
}

#[test]
fn a_bad_level_of_thoughts_is_a_problem_and_shows_one_line() {
    for value in ["\"all\"", "\"Full\"", "true"] {
        let config = load(&format!("thoughts = {value}\n"));

        assert_eq!(config.thoughts, ThoughtLevel::Line, "{value}");
        let [problem] = &config.problems[..] else {
            panic!("{value}: {:?}", config.problems);
        };
        assert!(problem.contains("thoughts"), "{problem}");
    }
}

#[test]
fn the_theme_is_light_until_another_one_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    assert_eq!(Config::load(&file).theme, ThemeChoice::Light);
    fs::write(&file, "# mine\nlanguage = \"ko\"\n").unwrap();
    assert_eq!(Config::load(&file).theme, ThemeChoice::Light);

    for (theme, written) in [
        (ThemeChoice::System, "system"),
        (ThemeChoice::Dark, "dark"),
        (ThemeChoice::Light, "light"),
    ] {
        save_theme(&file, theme).unwrap();

        assert_eq!(Config::load(&file).theme, theme);
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            format!("# mine\nlanguage = \"ko\"\ntheme = \"{written}\"\n")
        );
    }
}

#[test]
fn a_bad_theme_is_a_problem_and_shows_light() {
    for value in ["\"black\"", "\"Dark\"", "true"] {
        let config = load(&format!("theme = {value}\n"));

        assert_eq!(config.theme, ThemeChoice::Light, "{value}");
        let [problem] = &config.problems[..] else {
            panic!("{value}: {:?}", config.problems);
        };
        assert!(problem.contains("theme"), "{problem}");
    }
}

fn load(text: &str) -> Config {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    fs::write(&file, text).unwrap();
    Config::load(&file)
}

fn names(config: &Config) -> Vec<&str> {
    config
        .agents
        .iter()
        .map(|agent| agent.name.as_str())
        .collect()
}

const CODEX: &str = "[[agents]]\nname = \"Codex\"\ncommand = \"codex-acp\"\n";

#[test]
fn reads_the_agents_in_their_order() {
    let config = load(&format!(
        "{CODEX}[[agents]]\nname = \"Gemini\"\ncommand = \"gemini\"\nargs = [\"--acp\"]\n"
    ));

    assert_eq!(names(&config), ["Codex", "Gemini"]);
    assert_eq!(
        config.agents[1],
        Agent {
            name: "Gemini".into(),
            command: "gemini".into(),
            args: vec!["--acp".into()],
            setup: None,
            login: None,
            icon: AgentIcon::Bot,
        }
    );
    assert!(config.problems.is_empty());
}

#[test]
fn claude_code_codex_and_kiro_are_the_agents_when_none_is_listed() {
    let missing = Config::load(&tempfile::tempdir().unwrap().path().join("config.toml"));
    for config in [missing, load("language = \"ko\"\n"), load("agents = []\n")] {
        assert_eq!(names(&config), ["Claude Code", "Codex", "Kiro"]);
        assert_eq!(
            config.agents[0].args,
            ["-y", "@agentclientprotocol/claude-agent-acp"]
        );
        assert_eq!(
            config.agents[1].args,
            ["-y", "@agentclientprotocol/codex-acp"]
        );
        let kiro = &config.agents[2];
        assert_eq!(kiro.command, "kiro-cli");
        assert_eq!(kiro.args, ["acp", "--agent-engine", "v3"]);
        assert_eq!(kiro.icon, AgentIcon::Bot);
        assert!(config.problems.is_empty(), "{:?}", config.problems);
    }
}

#[test]
fn a_default_agent_says_in_both_languages_how_to_set_it_up_and_sign_in() {
    let config = load("");
    for agent in &config.agents {
        for hint in [&agent.setup, &agent.login] {
            let Some(Hint::Each { en, ko }) = hint else {
                panic!("{}: {hint:?}", agent.name);
            };
            assert!(en.contains(&agent.name), "{en}");
            assert!(ko.contains(&agent.name), "{ko}");
        }
    }
    let Some(Hint::Each { en, ko }) = &config.agents[1].login else {
        panic!("{:?}", config.agents[1].login);
    };
    let command = "npx @agentclientprotocol/codex-acp cli login";
    assert!(en.contains(command) && ko.contains(command), "{en}\n{ko}");
}

fn icons(config: &Config) -> Vec<AgentIcon> {
    config.agents.iter().map(|agent| agent.icon).collect()
}

#[test]
fn an_agent_has_the_icon_that_the_file_gives_it_or_else_the_bot() {
    let listed = load(
        "[[agents]]\nname = \"a\"\ncommand = \"a\"\nicon = \"claude\"\n\
         [[agents]]\nname = \"b\"\ncommand = \"b\"\nicon = \"codex\"\n\
         [[agents]]\nname = \"c\"\ncommand = \"c\"\nicon = \"bot\"\n\
         [[agents]]\nname = \"Claude Code\"\ncommand = \"claude\"\n",
    );

    assert_eq!(
        icons(&listed),
        [
            AgentIcon::Claude,
            AgentIcon::Codex,
            AgentIcon::Bot,
            AgentIcon::Bot
        ]
    );
    assert!(listed.problems.is_empty(), "{:?}", listed.problems);
    let defaults = icons(&load(""));
    assert_eq!(
        defaults,
        [AgentIcon::Claude, AgentIcon::Codex, AgentIcon::Bot]
    );
}

#[test]
fn an_unknown_icon_is_a_problem_and_keeps_the_agent() {
    for icon in ["\"gemini\"", "\"Claude\"", "1"] {
        let config = load(&format!("{CODEX}icon = {icon}\n"));

        assert_eq!(names(&config), ["Codex"], "{icon}");
        assert_eq!(icons(&config), [AgentIcon::Bot], "{icon}");
        let [problem] = &config.problems[..] else {
            panic!("{icon}: {:?}", config.problems);
        };
        assert!(problem.contains("Codex: icon"), "{problem}");
    }
}

#[test]
fn a_bad_value_costs_only_itself() {
    let config = load(&format!(
        "language = \"fr\"\n[[agents]]\nname = \"no command\"\n{CODEX}"
    ));

    assert_eq!(config.language, None);
    assert_eq!(names(&config), ["Codex"]);
    let [language, agent] = &config.problems[..] else {
        panic!("{:?}", config.problems);
    };
    assert!(language.contains("language"), "{language}");
    assert!(agent.contains("command"), "{agent}");
}

#[test]
fn does_not_start_another_agent_in_place_of_unreadable_ones() {
    for text in ["language = ", "agents = 1\n", "[[agents]]\nname = \"a\"\n"] {
        let config = load(text);

        assert!(config.agents.is_empty(), "{text:?}: {:?}", config.agents);
        assert_eq!(config.problems.len(), 1, "{text:?}: {:?}", config.problems);
    }
}

#[test]
fn reads_what_to_tell_the_user_about_an_agent() {
    let config = load(&format!(
        "{CODEX}setup = \"install codex\"\nlogin = {{ en = \"sign in\", ko = \"로그인\" }}\n"
    ));

    let agent = &config.agents[0];
    assert_eq!(agent.setup, Some(Hint::Same("install codex".into())));
    assert_eq!(
        agent.login,
        Some(Hint::Each {
            en: "sign in".into(),
            ko: "로그인".into()
        })
    );
}

#[test]
fn the_directory_of_ahi_is_that_of_the_platform() {
    let (variable, name) = if cfg!(windows) {
        ("APPDATA", "ahi")
    } else {
        ("HOME", ".ahi")
    };
    let base = std::path::PathBuf::from(std::env::var_os(variable).unwrap());

    assert_eq!(ahi::config::directory(), Some(base.join(name)));
}
