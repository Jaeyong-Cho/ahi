use ahi::conversation::ThoughtLevel::{Full, Hidden, Line};
use ahi::conversation::{Item, ToolCall, ToolContent, ToolKind, ToolStatus};
use ahi::language::Language;
use ahi::tool_group::{Row, Summary, row_from, row_of, rows, summary, working_thought};

fn call(kind: ToolKind) -> Item {
    titled(kind, ToolStatus::Completed, "title")
}

fn titled(kind: ToolKind, status: ToolStatus, title: &str) -> Item {
    Item::ToolCall(ToolCall {
        id: title.into(),
        title: title.into(),
        kind,
        status,
        content: Vec::new(),
    })
}

fn reply() -> Item {
    Item::Reply {
        text: "text".into(),
        ended: true,
    }
}

#[test]
fn calls_of_any_kind_in_a_row_are_one_group() {
    let items = [
        call(ToolKind::Execute),
        call(ToolKind::Read),
        call(ToolKind::Think),
    ];

    assert_eq!(rows(&items, false, Line), [Row::Group(0..3)]);
}

#[test]
fn another_item_ends_a_group_and_a_single_call_stays_a_row() {
    let items = [
        call(ToolKind::Read),
        call(ToolKind::Search),
        reply(),
        call(ToolKind::Execute),
        reply(),
    ];

    assert_eq!(
        rows(&items, false, Line),
        [Row::Group(0..2), Row::Item(2), Row::Item(3), Row::Item(4)]
    );
}

#[test]
fn a_call_that_edits_a_file_splits_and_stays_out() {
    let mut with_diff = call(ToolKind::Other);
    if let Item::ToolCall(call) = &mut with_diff {
        call.content.push(ToolContent::Diff {
            path: "a".into(),
            old: None,
            new: "a".into(),
        });
    }
    for edit in [call(ToolKind::Edit), with_diff] {
        let items = [
            call(ToolKind::Read),
            call(ToolKind::Read),
            edit,
            call(ToolKind::Read),
            call(ToolKind::Read),
        ];

        assert_eq!(
            rows(&items, false, Line),
            [Row::Group(0..2), Row::Item(2), Row::Group(3..5)]
        );
    }
}

fn thought(ended: bool) -> Item {
    Item::Thought {
        text: "text".into(),
        ended,
    }
}

#[test]
fn a_thought_between_two_calls_is_in_their_group_and_one_at_an_edge_is_not() {
    let read = || call(ToolKind::Read);
    let items = [
        thought(true),
        read(),
        thought(true),
        thought(true),
        read(),
        thought(true),
        reply(),
    ];

    assert_eq!(
        rows(&items, false, Line),
        [Row::Item(0), Row::Group(1..5), Row::Item(5), Row::Item(6)]
    );
}

#[test]
fn a_thought_alone_makes_no_group() {
    let items = [
        call(ToolKind::Read),
        thought(true),
        reply(),
        thought(true),
        thought(true),
        call(ToolKind::Edit),
    ];

    assert_eq!(
        rows(&items, false, Line),
        [0, 1, 2, 3, 4, 5].map(Row::Item).to_vec()
    );
}

#[test]
fn a_running_thought_has_no_row_only_where_the_working_row_shows_it() {
    let items = [call(ToolKind::Read), call(ToolKind::Read), thought(false)];

    assert_eq!(rows(&items, true, Line), [Row::Group(0..2)]);
    assert_eq!(rows(&items, false, Line), [Row::Group(0..2), Row::Item(2)]);
    assert_eq!(row_of(&rows(&items, true, Line), 2), None);
    assert_eq!(working_thought(&items, true, Line), Some("text"));
    for (working, level) in [(false, Line), (true, Full), (true, Hidden)] {
        assert_eq!(working_thought(&items, working, level), None);
    }
    assert_eq!(working_thought(&[thought(true)], true, Line), None);
    // An ended one has its row in a turn too.
    assert_eq!(rows(&[thought(true)], true, Line), [Row::Item(0)]);
}

#[test]
fn hidden_thoughts_are_as_if_they_were_not_there() {
    let read = || call(ToolKind::Read);
    let items = [
        thought(true),
        read(),
        thought(true),
        read(),
        thought(true),
        reply(),
        read(),
        thought(false),
    ];

    for working in [false, true] {
        let rows = rows(&items, working, Hidden);

        assert_eq!(rows, [Row::Group(1..4), Row::Item(5), Row::Item(6)]);
        assert_eq!(row_of(&rows, 0), None);
    }
}

#[test]
fn full_thoughts_are_items_that_split_groups() {
    let read = || call(ToolKind::Read);
    let items = [
        read(),
        read(),
        thought(true),
        read(),
        thought(true),
        read(),
        read(),
        thought(false),
    ];

    for working in [false, true] {
        assert_eq!(
            rows(&items, working, Full),
            [
                Row::Group(0..2),
                Row::Item(2),
                Row::Item(3),
                Row::Item(4),
                Row::Group(5..7),
                Row::Item(7)
            ]
        );
    }
}

#[test]
fn an_item_behind_a_group_is_found_at_its_row() {
    let rows = rows(
        &[
            reply(),
            call(ToolKind::Read),
            call(ToolKind::Read),
            call(ToolKind::Read),
            reply(),
        ],
        false,
        Line,
    );

    assert_eq!(row_of(&rows, 0), Some(0));
    assert_eq!(row_of(&rows, 2), Some(1));
    assert_eq!(row_of(&rows, 4), Some(2));
    assert_eq!(row_of(&rows, 5), None);
}

/// The language is that of the whole process, so everything that reads a text is here.
#[test]
fn a_group_is_summed_up_in_the_current_language() {
    use ToolKind::*;
    use ToolStatus::*;

    let every_kind = [
        Other, Move, Delete, Fetch, Search, Read, Execute, Think, Execute, Execute,
    ]
    .map(call);
    let one_of_each = [Execute, Read, Search, Fetch, Delete, Move, Other].map(call);
    let two_of_each = [one_of_each.clone(), one_of_each.clone()].concat();
    let unfinished = [
        titled(Execute, InProgress, "first"),
        titled(Read, Failed, "broken"),
        titled(Read, Stopped, "cut off"),
        titled(Read, Failed, "broken too"),
        titled(Execute, Pending, "cargo test\n--release"),
        titled(Read, Completed, "done"),
    ];

    Language::English.select();
    assert_eq!(
        summary(&every_kind),
        Summary {
            counts: "3 commands, 1 read, 1 search, 1 fetch, 1 delete, 1 move, 2 other".into(),
            running: None,
            failed: None,
            stopped: None,
        }
    );
    assert_eq!(
        summary(&one_of_each).counts,
        "1 command, 1 read, 1 search, 1 fetch, 1 delete, 1 move, 1 other"
    );
    assert_eq!(
        summary(&two_of_each).counts,
        "2 commands, 2 reads, 2 searches, 2 fetches, 2 deletes, 2 moves, 2 other"
    );
    assert_eq!(
        summary(&unfinished),
        Summary {
            counts: "2 commands, 4 reads".into(),
            running: Some("cargo test …".into()),
            failed: Some("2 failed".into()),
            stopped: Some("1 stopped".into()),
        }
    );

    let with_thoughts = [
        call(ToolKind::Read),
        thought(true),
        thought(true),
        call(ToolKind::Read),
    ];
    assert_eq!(summary(&with_thoughts).counts, "2 reads");

    Language::Korean.select();
    assert_eq!(
        summary(&every_kind).counts,
        "명령 3개, 읽기 1개, 검색 1개, 가져오기 1개, 삭제 1개, 이동 1개, 기타 2개"
    );
    let korean = summary(&unfinished);
    assert_eq!(korean.failed.as_deref(), Some("실패 2개"));
    assert_eq!(korean.stopped.as_deref(), Some("중단 1개"));
}

#[test]
fn an_item_without_a_row_is_followed_by_the_next_one_that_has_it() {
    let items = [
        thought(true),
        call(ToolKind::Read),
        thought(true),
        call(ToolKind::Read),
        reply(),
        thought(true),
        reply(),
    ];
    let found = |level, index| row_from(&rows(&items, false, level), index);

    // The group that holds it, or its own row.
    assert_eq!(found(Line, 2), Some(1));
    assert_eq!(found(Full, 2), Some(2));
    // A hidden one has none.
    assert_eq!(found(Hidden, 0), Some(0));
    assert_eq!(found(Hidden, 5), Some(2));
    assert_eq!(found(Hidden, 7), None);
}
