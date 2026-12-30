//! Explicitly ordered, unitless calculations. Never infer operators from a
//! bag of numbers. Each step must consume its whole clause and exact result.
use crate::everyday::{SCALE, decimal, fmt};

fn exact(n: i128, d: i128) -> Option<i128> {
    if n.checked_rem(d)? != 0 {
        return None;
    }
    n.checked_div(d)
}
fn aggregate(s: &str) -> Option<i128> {
    let q = s.strip_prefix("the ").unwrap_or(s);
    let (op, list) = q.split_once(" of ")?;
    // Require a space after every delimiter to avoid parsing grouped digits
    // or decimal commas as lists. Only the final separator may be 'and'.
    let values = if let Some((left, last)) = list.rsplit_once(" and ") {
        let left = left.strip_suffix(',').unwrap_or(left);
        decimal(last)?;
        format!("{left}, {last}")
    } else {
        list.to_owned()
    };
    let mut v = values
        .split(", ")
        .map(decimal)
        .collect::<Option<Vec<_>>>()?;
    if !(2..=64).contains(&v.len()) {
        return None;
    }
    let n = v.len();
    // At most 64 bounded decimal inputs, each strictly under 10^18 scaled.
    match op {
        "sum" | "total" => Some(v.iter().sum()),
        "average" | "mean" | "arithmetic mean" => exact(v.iter().sum(), n as i128),
        "minimum" | "min" => v.into_iter().min(),
        "maximum" | "max" => v.into_iter().max(),
        "median" => {
            v.sort_unstable();
            exact(v[(n - 1) / 2] + v[n / 2], 2)
        }
        _ => None,
    }
}
fn step(x: i128, s: &str) -> Option<i128> {
    let words = s.split_whitespace().collect::<Vec<_>>();
    match words.as_slice() {
        ["add", n] => x.checked_add(decimal(n)?),
        ["subtract", n] => x.checked_sub(decimal(n)?),
        ["double", "it" | "that"] => x.checked_mul(2),
        ["triple", "it" | "that"] => x.checked_mul(3),
        ["multiply", "by", n]
        | ["multiply", "it" | "that", "by", n]
        | ["multiply", "the", "result", "by", n] => exact(x.checked_mul(decimal(n)?)?, SCALE),
        ["divide", "by", n]
        | ["divide", "it" | "that", "by", n]
        | ["divide", "the", "result", "by", n] => exact(x.checked_mul(SCALE)?, decimal(n)?),
        [op @ ("increase" | "decrease" | "reduce"), "by", n]
        | [
            op @ ("increase" | "decrease" | "reduce"),
            "it" | "that",
            "by",
            n,
        ] if x >= 0 => {
            let rate = decimal(n.strip_suffix('%')?)?;
            if rate < 0 {
                return None;
            }
            let delta = exact(x.checked_mul(rate)?, 100 * SCALE)?;
            if *op == "increase" {
                x.checked_add(delta)
            } else if delta <= x {
                x.checked_sub(delta)
            } else {
                None
            }
        }
        _ => None,
    }
}
pub(super) fn solve(raw: &str) -> Option<String> {
    if raw.len() > 1024 || raw.chars().any(char::is_control) {
        return None;
    }
    let raw = raw.strip_suffix('.').unwrap_or(raw);
    let raw = raw.strip_suffix(". what is the result?").unwrap_or(raw);
    let (body, shape) =
        if let Some((q, f)) = raw.rsplit_once("? ").or_else(|| raw.rsplit_once(". ")) {
            (q, super::output(f)?)
        } else {
            (raw.strip_suffix('?').unwrap_or(raw), "number")
        };
    let body = body.strip_prefix("please ").unwrap_or(body);
    let body = body.strip_suffix(". what is the result").unwrap_or(body);
    let body = body
        .replace(", then ", " then ")
        .replace(" and then ", " then ");
    let mut clauses = body.split(" then ").peekable();
    let initial = clauses.next()?;
    let mut x = if let Some(n) = initial
        .strip_prefix("start with ")
        .or_else(|| initial.strip_prefix("start at "))
    {
        clauses.peek()?;
        decimal(n)?
    } else {
        let q = ["what is ", "what's ", "calculate ", "compute ", "find "]
            .iter()
            .find_map(|p| initial.strip_prefix(p))
            .unwrap_or(initial);
        aggregate(q)?
    };
    for (i, part) in clauses.enumerate() {
        if i >= 12 {
            return None;
        }
        x = step(x, part)?;
        if !(-1_000_000_000_000_000_000..1_000_000_000_000_000_000).contains(&x) {
            return None;
        }
    }
    match shape {
        "number" | "answer" | "result" | "numeric answer" => Some(fmt(x)),
        "integer" | "an integer" if x % SCALE == 0 => Some(fmt(x)),
        "number with two decimal places" | "number with 2 decimal places" if x % 100 == 0 => {
            Some(format!(
                "{}{}.{:02}",
                if x < 0 { "-" } else { "" },
                x.abs() / SCALE,
                x.abs() % SCALE / 100
            ))
        }
        "digits" | "number in digits" | "whole number" if x >= 0 && x % SCALE == 0 => Some(fmt(x)),
        _ => None,
    }
}
#[cfg(test)]
mod tests {
    use crate::exact_reply::resolve;
    #[test]
    fn ordered_scalar_and_aggregates() {
        for i in 1..25 {
            let q = format!(
                "Start with {i}, then add 4, then multiply by 5, then subtract 2. Reply with digits only."
            );
            assert_eq!(resolve(&q), Some(((i + 4) * 5 - 2).to_string()));
            let q = format!(
                "Find the average of {i}, {} and {}, then double it. Give only the number.",
                i + 1,
                i + 2
            );
            assert_eq!(resolve(&q), Some(((i + 1) * 2).to_string()));
        }
        for (q, v) in [
            ("What is the median of 9, 2, 7, and -4?", "4.5"),
            (
                "Start with 8 then subtract 8.5. What is the result? Return only the number with two decimal places.",
                "-0.50",
            ),
            ("Start with 5 then triple it. What is the result?", "15"),
            (
                "Start with 80 then increase it by 25% then decrease it by 25%",
                "75",
            ),
            (
                "Calculate the sum of 1.75 and 2.50 then divide by 2",
                "2.125",
            ),
        ] {
            assert_eq!(resolve(q).as_deref(), Some(v), "{q}")
        }
    }
    #[test]
    fn refuse_implicit_steps_units_and_rounding() {
        for q in [
            "Find the sum of 3,000",
            "Find the mean of 1, 1 and 2",
            "Start with 1 then divide by 3 then multiply by 3",
            "Start with 9 then divide by 0",
            "Start with 4 then add 1 kg",
            "Start with 4 then add 1 and explain",
            "Start with 4 then add 1. Return only the date.",
            "Start with 4 then add 1. Then send.",
            "Find the mean of 1 and 2. Reply with digits only.",
        ] {
            assert_eq!(resolve(q), None, "{q}")
        }
    }
}
