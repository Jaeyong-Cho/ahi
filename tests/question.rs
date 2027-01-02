//! A Question as an Agent writes it, and the Answers that the user's drafts make.

use ahi::question::{Answer, Draft, Question};
use serde_json::json;

fn parse(value: serde_json::Value) -> Result<Question, serde_json::Error> {
    serde_json::from_value(value)
}

#[test]
fn a_question_that_cannot_be_answered_is_refused() {
    let refused = [
        json!({"questions": []}),
        json!({"questions": [{"prompt": " ", "kind": "text"}]}),
        json!({"questions": [{"prompt": "Which?", "kind": "single"}]}),
        json!({"questions": [{"prompt": "Which?", "kind": "multi", "options": ["a", "a"]}]}),
        json!({"questions": [{"prompt": "Which?", "kind": "single", "options": [""]}]}),
        json!({"questions": [{"prompt": "Sure?", "kind": "confirm", "options": ["yes"]}]}),
        json!({"questions": [{"prompt": "Which?", "kind": "slider"}]}),
    ];
    for value in refused {
        assert!(parse(value.clone()).is_err(), "accepted {value}");
    }
}

#[test]
fn a_question_reads_back_as_it_was_written() {
    let question = parse(json!({"body": "# Plan", "questions": [
        {"prompt": "Which?", "kind": "single", "options": ["a", "b"]},
        {"prompt": "Any of?", "kind": "multi", "options": ["c"], "allow_other": false},
        {"prompt": "Name?", "kind": "text"},
        {"prompt": "Sure?", "kind": "confirm"}
    ]}))
    .unwrap();

    let written = serde_json::to_value(&question).unwrap();

    assert_eq!(parse(written).unwrap(), question);
}

#[test]
fn answers_are_there_once_every_question_has_one() {
    let question = parse(json!({"questions": [
        {"prompt": "Which?", "kind": "single", "options": ["a", "b"]},
        {"prompt": "Any of?", "kind": "multi", "options": ["c", "d"]},
        {"prompt": "Name?", "kind": "text"},
        {"prompt": "Sure?", "kind": "confirm"}
    ]}))
    .unwrap();
    let mut drafts = vec![Draft::default(); 4];
    drafts[0].chosen.insert(1);
    drafts[1].chosen.insert(1);
    drafts[1].chosen.insert(0);
    drafts[1].typed = " e ".into();
    drafts[2].typed = "   ".into();
    drafts[3].confirmed = Some(false);
    assert_eq!(question.answers(&drafts), None);

    drafts[2].typed = "ahi".into();

    assert_eq!(
        question.answers(&drafts),
        Some(vec![
            Answer::Text("b".into()),
            Answer::Many(vec!["c".into(), "d".into(), "e".into()]),
            Answer::Text("ahi".into()),
            Answer::Confirm(false),
        ])
    );
}

#[test]
fn free_input_answers_only_where_the_agent_allows_it() {
    let question = parse(json!({"questions": [
        {"prompt": "Which?", "kind": "single", "options": ["a"]},
        {"prompt": "Only?", "kind": "single", "options": ["a"], "allow_other": false}
    ]}))
    .unwrap();
    let typed = Draft {
        typed: "mine".into(),
        ..Draft::default()
    };

    assert_eq!(
        question.questions[0].answer(&typed),
        Some(Answer::Text("mine".into()))
    );
    assert_eq!(question.questions[1].answer(&typed), None);
}

#[test]
fn a_question_with_a_mockup_that_cannot_be_read_says_where_in_each() {
    let body = "```mockup\n{\"type\": \"text\",}\n```\n\n```mockup\n[]\n```";
    let written = json!({"body": body, "questions": [{"prompt": "Which?", "kind": "text"}]});

    // Read from text, as `ahi-cli ask` does, so that serde_json could add a position of its own.
    let why = serde_json::from_str::<Question>(&written.to_string())
        .unwrap_err()
        .to_string();

    let (first, second) = why.split_once('\n').unwrap();
    assert!(first.starts_with("Mockup 1: "), "{why}");
    assert!(first.ends_with(" at line 1 column 17"), "{why}");
    assert!(second.starts_with("Mockup 2: "), "{why}");
    // The last line says no more than that: no position of the outer JSON follows it.
    assert!(second.ends_with("(line 1 column 1)"), "{why}");
}

#[test]
fn a_question_with_a_diagram_or_layers_that_cannot_be_drawn_is_refused() {
    let body = "```mermaid\nclassDiagram\n  class A\n```\n\n```layers\n{\"layers\": []}\n```";

    let why = parse(json!({"body": body, "questions": [{"prompt": "Which?", "kind": "text"}]}))
        .unwrap_err()
        .to_string();

    let (first, second) = why.split_once('\n').unwrap();
    assert!(first.starts_with("Diagram 1: "), "{why}");
    assert_eq!(second, "Layers 1: `layers` is empty");
}

#[test]
fn a_question_with_a_mockup_that_can_be_read_is_accepted() {
    let body = "```mockup\n{\"type\": \"text\", \"text\": \"Hi\"}\n```";

    let question =
        parse(json!({"body": body, "questions": [{"prompt": "Which?", "kind": "text"}]}));

    assert_eq!(question.unwrap().body, body);
}
