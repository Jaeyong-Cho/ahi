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
