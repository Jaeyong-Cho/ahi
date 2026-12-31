use ahi::diff::{DiffLine, lines};

#[test]
fn a_change_shows_with_the_lines_around_it() {
    use DiffLine::{Added, Gap, Kept, Removed};
    let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n";
    let new = "1\ntwo\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\nthirteen\n";

    let kept = |n: &str| Kept(n.into());
    assert_eq!(
        lines(Some(old), new),
        [
            kept("1"),
            Removed("2".into()),
            Added("two".into()),
            kept("3"),
            kept("4"),
            kept("5"),
            Gap,
            kept("10"),
            kept("11"),
            kept("12"),
            Removed("13".into()),
            Added("thirteen".into()),
        ]
    );
}

#[test]
fn a_new_file_is_all_added_lines() {
    assert_eq!(
        lines(None, "a\r\nb"),
        [DiffLine::Added("a".into()), DiffLine::Added("b".into())]
    );
}
