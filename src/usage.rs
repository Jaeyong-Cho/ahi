//! How usage reads on screen. Independent of GPUI.

use std::time::SystemTime;

use jiff::Timestamp;

use crate::language::tr;

/// A token count: `950`, `128K`, `1.2M`.
pub fn short_count(count: u64) -> String {
    if count < 1000 {
        return count.to_string();
    }
    let (mut value, mut unit) = (count as f64 / 1e3, "K");
    // From here it would round to 1000K.
    if value >= 999.5 {
        (value, unit) = (value / 1e3, "M");
    }
    let digits = if value < 99.95 {
        format!("{value:.1}")
    } else {
        format!("{value:.0}")
    };
    format!("{}{unit}", digits.trim_end_matches(".0"))
}

/// Whether this much of a limit, as shown in whole percent, is over 80%.
pub fn nearly_full(percent: f64) -> bool {
    percent.round() > 80.0
}

/// How long from `now` until `reset`, an RFC 3339 time: `2d 3h`, `3h 12m`, `12m`. A part of a
/// minute counts as one. `None` when `reset` is not such a time.
pub fn time_left(reset: &str, now: SystemTime) -> Option<String> {
    let reset: Timestamp = reset.parse().ok()?;
    let now = Timestamp::try_from(now).ok()?;
    let minutes = ((reset.as_second() - now.as_second()).max(0) + 59) / 60;
    let (days, hours, minutes) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    Some(if days > 0 {
        tr(format!("{days}d {hours}h"), format!("{days}일 {hours}시간"))
    } else if hours > 0 {
        tr(
            format!("{hours}h {minutes}m"),
            format!("{hours}시간 {minutes}분"),
        )
    } else {
        tr(format!("{minutes}m"), format!("{minutes}분"))
    })
}
