//! The Tool Groups of a conversation, worked out from its items. Independent of GPUI.

use std::ops::Range;

use crate::conversation::{Item, ThoughtLevel, ToolCall, ToolContent, ToolKind, ToolStatus};
use crate::language::tr;

/// One child of the scrolled conversation, by the indices of the items it shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Item(usize),
    /// A Tool Group.
    Group(Range<usize>),
}

/// The text of the Thought that the working row shows in place of a row of its own: the one still
/// being written, at [`ThoughtLevel::Line`]. `working` says whether that row is drawn.
pub fn working_thought(items: &[Item], working: bool, level: ThoughtLevel) -> Option<&str> {
    match items.last() {
        Some(Item::Thought { text, ended: false }) if working && level == ThoughtLevel::Line => {
            Some(text)
        }
        _ => None,
    }
}

/// The rows of the items, as `level` has the Thoughts. `working` says whether the working row is
/// drawn after them, which may show the last one instead (see [`working_thought`]).
///
/// A Tool Group is from one Tool Call to a later one with only Tool Calls and Thoughts that have
/// no row of their own between them: the ended ones at [`ThoughtLevel::Line`], and all of them,
/// which have no row anywhere, at [`ThoughtLevel::Hidden`].
pub fn rows(items: &[Item], working: bool, level: ThoughtLevel) -> Vec<Row> {
    use ThoughtLevel::*;

    let shown = usize::from(working_thought(items, working, level).is_some());
    let items = &items[..items.len() - shown];
    let hidden = |item: &Item| level == Hidden && matches!(item, Item::Thought { .. });
    let mut rows = Vec::new();
    let mut start = 0;
    while start < items.len() {
        let mut end = start + 1;
        if hidden(&items[start]) {
            start = end;
            continue;
        }
        if groupable(&items[start]) {
            for (index, item) in items.iter().enumerate().skip(end) {
                let within = level == Line && matches!(item, Item::Thought { ended: true, .. });
                if groupable(item) {
                    end = index + 1;
                } else if !(within || hidden(item)) {
                    break;
                }
            }
        }
        rows.push(if end - start > 1 {
            Row::Group(start..end)
        } else {
            Row::Item(start)
        });
        start = end;
    }
    rows
}

/// What the line of a Tool Group says, in the current language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    /// How many calls of each kind.
    pub counts: String,
    /// The heading of the call that started last among those that run.
    pub running: Option<String>,
    pub failed: Option<String>,
    pub stopped: Option<String>,
}

/// The Tool Calls among the items.
pub fn calls(items: &[Item]) -> impl DoubleEndedIterator<Item = &ToolCall> {
    items.iter().filter_map(|item| match item {
        Item::ToolCall(call) => Some(call),
        _ => None,
    })
}

/// Sums up the items of a [`Row::Group`].
pub fn summary(group: &[Item]) -> Summary {
    use ToolKind::*;

    let calls = || calls(group);
    let count = |kinds: &[ToolKind]| calls().filter(|call| kinds.contains(&call.kind)).count();
    let ended = |status| calls().filter(|call| call.status == status).count();
    // In the order that the line names them. An edit is never in a group.
    let counts = [
        (&[Execute][..], ("command", "commands"), "명령"),
        (&[Read], ("read", "reads"), "읽기"),
        (&[Search], ("search", "searches"), "검색"),
        (&[Fetch], ("fetch", "fetches"), "가져오기"),
        (&[Delete], ("delete", "deletes"), "삭제"),
        (&[Move], ("move", "moves"), "이동"),
        (&[Think, Other], ("other", "other"), "기타"),
    ]
    .into_iter()
    .filter_map(|(kinds, (one, many), korean)| {
        let n = count(kinds);
        let english = if n == 1 { one } else { many };
        (n > 0).then(|| tr(format!("{n} {english}"), format!("{korean} {n}개")))
    })
    .collect::<Vec<_>>()
    .join(", ");
    let running = calls()
        .rfind(|call| matches!(call.status, ToolStatus::Pending | ToolStatus::InProgress))
        .map(|call| call.heading().0);
    let failed = ended(ToolStatus::Failed);
    let stopped = ended(ToolStatus::Stopped);
    Summary {
        counts,
        running,
        failed: (failed > 0).then(|| tr(format!("{failed} failed"), format!("실패 {failed}개"))),
        stopped: (stopped > 0)
            .then(|| tr(format!("{stopped} stopped"), format!("중단 {stopped}개"))),
    }
}

/// The row that shows the item at `index`.
pub fn row_of(rows: &[Row], index: usize) -> Option<usize> {
    rows.iter().position(|row| match row {
        Row::Item(item) => *item == index,
        Row::Group(items) => items.contains(&index),
    })
}

/// The row that shows the item at `index`, or else the first one that shows a later item.
pub fn row_from(rows: &[Row], index: usize) -> Option<usize> {
    rows.iter().position(|row| match row {
        Row::Item(item) => *item >= index,
        Row::Group(items) => items.end > index,
    })
}

/// A Tool Call that edits a file is never part of a Tool Group.
fn groupable(item: &Item) -> bool {
    let diff = |content: &ToolContent| matches!(content, ToolContent::Diff { .. });
    matches!(item, Item::ToolCall(ToolCall { kind, content, .. })
        if *kind != ToolKind::Edit && !content.iter().any(diff))
}
