//! The language of the texts. It holds for the whole process, so one test does all the switching.

use std::sync::Arc;
use std::time::Duration;

use ahi::block::diagram::{self, Measure};
use ahi::conversation::{elapsed_text, thought_line};
use ahi::language::{Language, tr};

#[test]
fn switching_changes_the_texts() {
    let text = || tr("Documents", "문서");

    assert_eq!(text(), "Documents");
    Language::Korean.select();
    assert_eq!(text(), "문서");
    Language::current().other().select();
    assert_eq!(text(), "Documents");

    // What the user is shown of a diagram that ahi does not draw.
    Language::Korean.select();
    let measure: Measure = Arc::new(|_, _, _| 0.0);
    let why = diagram::build("classDiagram\n  class A", measure).unwrap_err();
    assert!(why.ends_with("만 그립니다"), "{why}");
    Language::English.select();

    // A Thought with nothing but marks still has a line.
    assert_eq!(thought_line("---", true), "Thought");
    Language::Korean.select();
    assert_eq!(thought_line("---", true), "추론");
    Language::English.select();

    for (seconds, english, korean) in [
        (0, "0s", "0초"),
        (5, "5s", "5초"),
        (59, "59s", "59초"),
        (65, "1m 05s", "1분 5초"),
        (3599, "59m 59s", "59분 59초"),
        (3720, "1h 02m", "1시간 2분"),
        (90000, "25h 00m", "25시간 0분"),
    ] {
        let elapsed = Duration::from_millis(seconds * 1000 + 999);
        assert_eq!(elapsed_text(elapsed), english);
        Language::Korean.select();
        assert_eq!(elapsed_text(elapsed), korean);
        Language::English.select();
    }
}

#[test]
fn only_a_korean_locale_starts_in_korean() {
    for locale in ["ko", "ko-KR", "ko_KR"] {
        assert_eq!(Language::of_locale(locale), Language::Korean, "{locale}");
    }
    // `kok` is Konkani.
    for locale in ["en-US", "kok-IN", "ja-JP", ""] {
        assert_eq!(Language::of_locale(locale), Language::English, "{locale}");
    }
}
