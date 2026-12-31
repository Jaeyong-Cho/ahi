use hai::conversation::{ToolCall, ToolKind, ToolStatus};

fn call(title: &str) -> ToolCall {
    ToolCall {
        id: "1".into(),
        title: title.into(),
        kind: ToolKind::Execute,
        status: ToolStatus::Completed,
        content: Vec::new(),
    }
}

#[test]
fn a_title_of_one_line_is_the_whole_heading() {
    assert_eq!(call("ls -l").heading(), ("ls -l".into(), None));
    assert_eq!(call("ls\n").heading(), ("ls".into(), None));
}

#[test]
fn a_title_of_more_lines_shows_its_first_one_marked_and_keeps_all_of_them() {
    let title = "set -e\necho one\necho two";

    assert_eq!(call(title).heading(), ("set -e …".into(), Some(title)));
}
