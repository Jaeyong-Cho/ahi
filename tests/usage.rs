use std::time::{Duration, UNIX_EPOCH};

use ahi::usage::{nearly_full, short_count, time_left};

#[test]
fn token_counts_are_short() {
    for (count, short) in [
        (0, "0"),
        (950, "950"),
        (1_000, "1K"),
        (1_500, "1.5K"),
        (128_000, "128K"),
        (128_400, "128K"),
        (999_499, "999K"),
        (999_500, "1M"),
        (1_200_000, "1.2M"),
        (250_000_000, "250M"),
    ] {
        assert_eq!(short_count(count), short, "{count}");
    }
}

#[test]
fn usage_over_80_percent_is_nearly_full() {
    assert!(!nearly_full(80.0));
    assert!(!nearly_full(80.4));
    assert!(nearly_full(81.0));
    assert!(nearly_full(130.0));
}

#[test]
fn a_reset_reads_as_the_time_left_until_it() {
    // 2027-01-01T00:00:00Z
    let now = UNIX_EPOCH + Duration::from_secs(1_798_761_600);
    for (reset, left) in [
        ("2027-01-03T03:00:00Z", "2d 3h"),
        ("2027-01-01T03:12:00Z", "3h 12m"),
        ("2027-01-01T12:12:00+09:00", "3h 12m"),
        ("2027-01-01T00:11:30.500Z", "12m"),
        ("2026-12-31T23:00:00Z", "0m"),
    ] {
        assert_eq!(time_left(reset, now).as_deref(), Some(left), "{reset}");
    }
    assert_eq!(time_left("next week", now), None);
}
