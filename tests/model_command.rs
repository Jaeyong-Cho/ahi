//! `/model` and `/effort` in the prompt, which ahi handles itself.

use ahi::connection::{Command, Setting};
use ahi::model_command::{ModelCommand, completions, interpret};

fn setting(id: &str, model: bool, effort: bool, choices: &[(&str, &str)]) -> Setting {
    Setting {
        id: id.into(),
        name: id.into(),
        current: choices[0].0.into(),
        choices: choices
            .iter()
            .map(|&(value, name)| (value.into(), name.into()))
            .collect(),
        model,
        effort,
        toggle: false,
    }
}

fn offered() -> Vec<Setting> {
    vec![
        setting("model", true, false, &[("a", "Atlas"), ("b", "Birch 4")]),
        setting(
            "reasoning_effort",
            false,
            true,
            &[("m", "Medium"), ("h", "High")],
        ),
    ]
}

fn asked(text: &str) -> ModelCommand {
    interpret(text, Some(&offered()), false)
}

fn apply(id: &str, value: &str) -> ModelCommand {
    ModelCommand::Apply {
        id: id.into(),
        value: value.into(),
    }
}

fn open(row: Option<&str>) -> ModelCommand {
    ModelCommand::Open {
        row: row.map(Into::into),
        unmatched: None,
    }
}

#[test]
fn a_command_alone_opens_the_picker_at_its_setting() {
    assert_eq!(asked("/model"), open(None));
    assert_eq!(asked("/model "), open(None));
    assert_eq!(asked("/effort"), open(Some("reasoning_effort")));
}

#[test]
fn a_value_is_applied_by_name_or_id_in_any_case() {
    assert_eq!(asked("/model birch 4"), apply("model", "b"));
    assert_eq!(asked("/model B "), apply("model", "b"));
    assert_eq!(asked("/effort HIGH"), apply("reasoning_effort", "h"));
    assert_eq!(asked("/effort m"), apply("reasoning_effort", "m"));
}

#[test]
fn a_value_that_no_choice_has_in_full_opens_the_picker_and_says_so() {
    let unmatched = |row: Option<&str>, setting: &str, value: &str| ModelCommand::Open {
        row: row.map(Into::into),
        unmatched: Some((setting.into(), value.into())),
    };
    assert_eq!(asked("/model birch"), unmatched(None, "model", "birch"));
    assert_eq!(
        asked("/effort max"),
        unmatched(Some("reasoning_effort"), "reasoning_effort", "max")
    );
}

#[test]
fn anything_else_passes_to_the_agent() {
    for text in [
        "hello",
        "/models",
        " /model",
        "say /model",
        "/model a\nand explain it",
        "/compact",
    ] {
        assert_eq!(asked(text), ModelCommand::Pass, "{text:?}");
    }
}

#[test]
fn the_command_of_a_setting_the_agent_does_not_offer_passes_to_it() {
    let model_only = &offered()[..1];
    assert_eq!(
        interpret("/effort high", Some(model_only), false),
        ModelCommand::Pass
    );
    assert_eq!(interpret("/model", Some(&[]), false), ModelCommand::Pass);
}

#[test]
fn a_command_waits_while_an_apply_may_yet_offer_its_setting() {
    // The apply can be of a model that has an effort, where the one in use has none.
    let model_only = &offered()[..1];
    assert_eq!(
        interpret("/effort high", Some(model_only), true),
        ModelCommand::Wait
    );
    // What is offered applies behind the pending one.
    assert_eq!(
        interpret("/model atlas", Some(model_only), true),
        apply("model", "a")
    );
    assert_eq!(
        interpret("hello", Some(model_only), true),
        ModelCommand::Pass
    );
}

#[test]
fn a_command_waits_until_the_agent_has_told_its_settings() {
    assert_eq!(interpret("/model", None, false), ModelCommand::Wait);
    assert_eq!(interpret("/effort high", None, false), ModelCommand::Wait);
    assert_eq!(interpret("hello", None, false), ModelCommand::Pass);
}

#[test]
fn the_menu_lists_the_commands_of_offered_settings_once() {
    let listed = |agent: &[&str], settings: &[Setting]| -> Vec<String> {
        let agent: Vec<Command> = agent
            .iter()
            .map(|&name| Command {
                name: name.into(),
                description: "of the Agent".into(),
            })
            .collect();
        completions(&agent, settings)
            .into_iter()
            .map(|command| command.name)
            .collect()
    };
    assert_eq!(
        listed(&["compact"], &offered()),
        ["model", "effort", "compact"]
    );
    assert_eq!(
        listed(&["compact", "model"], &offered()),
        ["model", "effort", "compact"]
    );
    assert_eq!(
        listed(&["effort", "compact"], &offered()[..1]),
        ["model", "effort", "compact"]
    );
    assert_eq!(listed(&["model"], &[]), ["model"]);
}
