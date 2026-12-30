//! Civil calendar arithmetic. No current date, implicit zone, or inferred rollover.
use crate::{everyday::minutes, quantity::shift};

const DAY: i64 = 1440;

// Days since Monday 0001-01-01. Validate through the same Gregorian calendar
// as date shifts; intermediate values are bounded by year <= 9999.
fn ordinal(date: &str) -> Option<i64> {
    shift(date, 0)?;
    let mut parts = date.split('-');
    let y = parts.next()?.parse::<i64>().ok()?;
    let m = parts.next()?.parse::<usize>().ok()?;
    let d = parts.next()?.parse::<i64>().ok()?;
    let prior = y - 1;
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let base = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334][m - 1];
    Some(
        prior * 365 + prior / 4 - prior / 100 + prior / 400 + base + i64::from(leap && m > 2) + d
            - 1,
    )
}

fn date(s: &str) -> Option<String> {
    shift(s, 0).or_else(|| super::iso_date(s))
}

// Keep the notation, so an omitted meridiem cannot inherit one from its peer.
fn clock(s: &str) -> Option<(i64, bool)> {
    if let Some(bare) = s.strip_suffix("am").or_else(|| s.strip_suffix("pm")) {
        let bare = bare.trim_end();
        let t = if bare.contains(':') {
            minutes(bare)?
        } else {
            minutes(&format!("{bare}:00"))?
        };
        if !(1..=12).contains(&(t / 60)) {
            return None;
        }
        return Some((
            i64::from(t % 720) + if s.ends_with("pm") { 720 } else { 0 },
            true,
        ));
    }
    Some((i64::from(minutes(s)?), false))
}

fn stamp(s: &str) -> Option<(String, i64, bool)> {
    let (day, time) = if let Some((time, day)) = s.split_once(" on ") {
        (day, time)
    } else {
        s.split_once(" at ").or_else(|| s.split_once(' '))?
    };
    let (t, meridian) = clock(time)?;
    Some((date(day)?, t, meridian))
}

// Compound quantities must be ordered, nonrepeating and completely consumed.
fn span(s: &str, calendar: bool, timed: bool) -> Option<i64> {
    let mut words = s.split_whitespace().peekable();
    let mut total = 0i64;
    let mut previous = i64::MAX;
    loop {
        let n = words.next()?;
        if !n.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let n = n.parse::<i64>().ok()?;
        let unit = words.next()?;
        let factor = match unit {
            "week" | "weeks" if calendar => 7 * DAY,
            "day" | "days" if calendar => DAY,
            "calendar" if calendar && matches!(words.next()?, "day" | "days") => DAY,
            "hour" | "hours" | "hr" | "hrs" if timed => 60,
            "minute" | "minutes" | "min" | "mins" if timed => 1,
            _ => return None,
        };
        if factor >= previous {
            return None;
        }
        total = total.checked_add(n.checked_mul(factor)?)?;
        previous = factor;
        match words.peek() {
            None => return Some(total),
            Some(&"and") => {
                words.next();
            }
            _ => (),
        }
    }
}

fn interval(a: &str, b: &str) -> Option<i64> {
    if let (Some((da, x, p)), Some((db, y, q))) = (stamp(a), stamp(b)) {
        if p != q {
            return None;
        }
        return (ordinal(&db)? - ordinal(&da)?)
            .checked_mul(DAY)?
            .checked_add(y - x);
    }
    let (b, extra) = if let Some(end) = b
        .strip_suffix(" on the next day")
        .or_else(|| b.strip_suffix(" the next day"))
        .or_else(|| b.strip_suffix(" on the following day"))
    {
        (end, DAY)
    } else {
        (b.strip_suffix(" on the same day").unwrap_or(b), 0)
    };
    let (x, p) = clock(a)?;
    let (y, q) = clock(b)?;
    (p == q && (x != y || extra > 0)).then_some(extra + y - x)
}

fn elapsed(s: &str, shape: &str) -> Option<String> {
    let (unit, rest) = if let Some(r) = s.strip_prefix("calendar days ") {
        ("calendar days", r)
    } else {
        s.split_once(' ')?
    };
    let rest = [
        "are there ",
        "elapse ",
        "elapsed ",
        "pass ",
        "passed ",
        "are ",
    ]
    .into_iter()
    .find_map(|p| rest.strip_prefix(p))
    .unwrap_or(rest);
    let (a, b) = if let Some(r) = rest.strip_prefix("between ") {
        r.split_once(" and ")?
    } else {
        rest.strip_prefix("from ")?.split_once(" to ")?
    };
    if !matches!(
        shape,
        "" | "answer" | "result" | "number" | "integer" | "digits" | "whole number"
    ) && shape != unit
        && shape != format!("number of {unit}")
    {
        return None;
    }
    let n = match unit {
        "days" | "calendar days" | "weeks" => {
            let days = ordinal(&date(b)?)? - ordinal(&date(a)?)?;
            if unit == "weeks" {
                if days % 7 != 0 {
                    return None;
                }
                days / 7
            } else {
                days
            }
        }
        "minutes" | "hours" => {
            let mins = interval(a, b)?;
            if unit == "hours" {
                if mins % 60 != 0 {
                    return None;
                }
                mins / 60
            } else {
                mins
            }
        }
        _ => return None,
    };
    (n >= 0).then(|| n.to_string())
}

fn offset(s: &str) -> Option<(&str, &str, i64)> {
    if let Some((amount, anchor)) = s.split_once(" after ") {
        Some((anchor, amount, 1))
    } else if let Some((amount, anchor)) = s.split_once(" before ") {
        Some((anchor, amount, -1))
    } else if let Some((anchor, amount)) = s.split_once(" plus ") {
        Some((anchor, amount, 1))
    } else {
        let (anchor, amount) = s.split_once(" minus ")?;
        Some((anchor, amount, -1))
    }
}

pub(super) fn solve(s: &str) -> Option<String> {
    if s.len() > 512
        || !s.is_ascii()
        || s.chars().any(char::is_control)
        || !s.bytes().any(|b| b.is_ascii_digit())
    {
        return None;
    }
    let (body, shape) = match s.split_once("? ").or_else(|| s.split_once(". ")) {
        Some((q, request)) => (q, super::output(request)?),
        None => (s.strip_suffix(['?', '.']).unwrap_or(s), ""),
    };
    if let Some(q) = body.strip_prefix("how many ") {
        return elapsed(q, shape);
    }
    let (kind, q) = [
        "what day of the week is ",
        "what weekday is ",
        "what day of the week was ",
        "what date and time is ",
        "what time will it be ",
        "what time is ",
        "what date will it be ",
        "what date is ",
        "what is the date ",
        "what date falls ",
    ]
    .into_iter()
    .find_map(|p| body.strip_prefix(p).map(|q| (p, q)))?;
    let generic = matches!(shape, "" | "answer" | "result");
    if kind.contains("week") {
        if !generic
            && !matches!(
                shape,
                "weekday" | "day of the week" | "day name" | "weekday name"
            )
        {
            return None;
        }
        let day = date(q)?;
        return Some(
            [
                "Monday",
                "Tuesday",
                "Wednesday",
                "Thursday",
                "Friday",
                "Saturday",
                "Sunday",
            ][(ordinal(&day)? % 7) as usize]
                .to_owned(),
        );
    }
    let (anchor, amount, sign) = offset(q)?;
    let dated = stamp(anchor);
    let timed = dated.is_some() || kind.contains("time");
    let (base, t) = match dated {
        Some((d, t, _)) => (Some(d), t),
        None if kind.contains("time") => (None, clock(anchor)?.0),
        None => (Some(date(anchor)?), 0),
    };
    let delta = span(amount, base.is_some(), timed)?;
    let value = t.checked_add(delta.checked_mul(sign)?)?;
    let day = match base {
        Some(d) => Some(shift(&d, i32::try_from(value.div_euclid(DAY)).ok()?)?),
        None if delta <= DAY => None,
        _ => return None,
    };
    let t = value.rem_euclid(DAY);
    let time = format!("{:02}:{:02}", t / 60, t % 60);
    if kind.contains("date and time") {
        return (generic || matches!(shape, "date and time" | "yyyy-mm-dd hh:mm"))
            .then_some(format!("{} {time}", day?));
    }
    if kind.contains("date") {
        return day.filter(|_| {
            generic || matches!(shape, "date" | "yyyy-mm-dd" | "date in yyyy-mm-dd format")
        });
    }
    match shape {
        "time in 12-hour format" | "12-hour time" | "time with am/pm" => Some(format!(
            "{}:{:02} {}",
            (t / 60 + 11) % 12 + 1,
            t % 60,
            if t < 720 { "AM" } else { "PM" }
        )),
        "time"
        | "hh:mm"
        | "time in hh:mm"
        | "time in hh:mm format"
        | "time in 24-hour format"
        | "24-hour time" => Some(time),
        _ if generic => Some(time),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_offsets_and_differences() {
        for (q, want) in [
            (
                "What date and time is 1 hour and 15 minutes before 2024-03-01 at 00:10?",
                "2024-02-29 22:55",
            ),
            (
                "What date is 11:55 pm on December 31, 2026 plus 10 minutes?",
                "2027-01-01",
            ),
            (
                "What time will it be 2 hours 7 minutes after 11:59 AM? Reply with only the time in 12-hour format.",
                "2:06 PM",
            ),
            ("What time is 00:12 minus 39 minutes?", "23:33"),
            (
                "What date falls 1 week and 2 days after 1900-02-23?",
                "1900-03-04",
            ),
            ("What day of the week was 1 January 2000?", "Saturday"),
            (
                "How many calendar days are there between 2000-02-28 and 2000-03-01?",
                "2",
            ),
            (
                "How many minutes elapsed from 2023-12-31 22:15 to 2024-01-02 00:30? Return only the number.",
                "1575",
            ),
            ("How many hours from 11 PM to 1 AM on the next day?", "2"),
        ] {
            assert_eq!(super::super::resolve(q).as_deref(), Some(want), "{q}");
        }
    }

    #[test]
    fn incomplete_ambiguous_or_out_of_domain() {
        for q in [
            "what time is 5 minutes before 13:25 pm?",
            "what date is 30 minutes after 2024-05-09?",
            "what time is 1 hour after 9:30 if delayed?",
            "what date is 5 business days after 2025-03-01?",
            "what date is 1 day before 0001-01-01?",
            "what date is 1 day after 9999-12-31?",
            "what weekday is 1900-02-29?",
            "what weekday is 04/05/2026?",
            "what date is 9223372036854775807 weeks after 2023-01-01?",
            "what date and time is 9223372036854775807 minutes after 2025-01-01 01:01?",
            "how many minutes from 23:40 to 00:30?",
            "how many minutes from 8:00 to 11:00 pm?",
            "how many minutes from 08:00 to 11:00 except lunch?",
            "how many hours from 07:00 to 08:30?",
            "how many days between 2023-01-01 and 2023-01-03 inclusive?",
            "what time is 10 minutes after 09:00 utc?",
            "what time is 10 minutes after 09:00? reply only with the date.",
            "do not answer what time is 10 minutes after 09:00?",
            "what weekday is 2026-04-12? send it to my team.",
        ] {
            assert_eq!(solve(q), None, "{q}");
        }
    }
}
