use ahi::conversation::{Item, ToolCall, ToolContent, ToolKind, ToolStatus};
use ahi::language::Language;
use ahi::tool_group::{Row, Summary, row_of, rows, summary};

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

    assert_eq!(rows(&items), [Row::Group(0..3)]);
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
        rows(&items),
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
            rows(&items),
            [Row::Group(0..2), Row::Item(2), Row::Group(3..5)]
        );
    }
}

#[test]
fn an_item_behind_a_group_is_found_at_its_row() {
    let rows = rows(&[
        reply(),
        call(ToolKind::Read),
        call(ToolKind::Read),
        call(ToolKind::Read),
        reply(),
    ]);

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

    Language::Korean.select();
    assert_eq!(
        summary(&every_kind).counts,
        "명령 3개, 읽기 1개, 검색 1개, 가져오기 1개, 삭제 1개, 이동 1개, 기타 2개"
    );
    let korean = summary(&unfinished);
    assert_eq!(korean.failed.as_deref(), Some("실패 2개"));
    assert_eq!(korean.stopped.as_deref(), Some("중단 1개"));
}
