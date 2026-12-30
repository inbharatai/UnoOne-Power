//! Whole-request grammar. No content from pages, procedures, history or tools.
//! Decimal arithmetic uses scaled integers, rejecting implicit rounding. This
//! module does NOT authorize actions. It is used only on the checked L0 lane.
pub(crate) const SCALE: i128 = 10_000;
pub(crate) fn decimal(s: &str) -> Option<i128> {
    let raw = s.trim();
    let x = raw.strip_prefix('-').unwrap_or(raw);
    let (whole, f) = x.split_once('.').unwrap_or((x, ""));
    if whole.len() > 14
        || whole.is_empty()
        || f.len() > 4
        || x.ends_with('.')
        || !whole.bytes().chain(f.bytes()).all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let val = whole.parse::<i128>().ok()? * SCALE
        + if f.is_empty() {
            0
        } else {
            f.parse::<i128>().ok()? * 10i128.pow(4 - f.len() as u32)
        };
    Some(if raw.starts_with('-') { -val } else { val })
}
pub(crate) fn fmt(n: i128) -> String {
    let v = n.abs();
    let raw = format!(
        "{}{}.{:04}",
        if n < 0 { "-" } else { "" },
        v / SCALE,
        v % SCALE
    );
    raw.trim_end_matches('0').trim_end_matches('.').to_string()
}
pub(crate) fn portion(base: &str, p: &str) -> Option<i128> {
    let x = decimal(base)?.checked_mul(decimal(p.strip_suffix('%')?)?)?;
    if x % (100 * SCALE) != 0 {
        return None;
    }
    Some(x / (100 * SCALE))
}
pub(crate) fn calculate(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let body = [
        "what is ",
        "what's ",
        "calculate ",
        "compute ",
        "evaluate ",
        "solve ",
        "work out ",
        "find ",
    ]
    .into_iter()
    .find_map(|prefix| lower.strip_prefix(prefix))
    .unwrap_or(&lower);
    let body = body.trim();
    if ['-', '/'].iter().any(|sep| {
        body.matches(*sep).count() == 2
            && body
                .split(*sep)
                .all(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit()))
    }) {
        return None;
    }
    let t: Vec<_> = body.split_whitespace().collect();
    let val = match t.as_slice() {
        [p, "of", n] => portion(n, p)?,
        ["increase", n, "by", p]
        | ["add", p, "to", n]
        | ["add", p, "tax", "to", n]
        | [n, "plus", p, "tax"] => decimal(n)? + portion(n, p)?,
        ["decrease" | "reduce", n, "by", p]
        | ["take", p, "off", n]
        | [n, "after", p, "discount"]
        | [n, "after", "a", p, "discount"] => decimal(n)? - portion(n, p)?,
        ["add", x, "and", y] => decimal(x)? + decimal(y)?,
        ["subtract", x, "from", y] if x.ends_with('%') => decimal(y)? - portion(y, x)?,
        ["subtract", x, "from", y] => decimal(y)? - decimal(x)?,
        [x, "+" | "plus", y] => decimal(x)? + decimal(y)?,
        [x, "-" | "minus", y] => decimal(x)? - decimal(y)?,
        [x, "*" | "times" | "×", y] | ["multiply", x, "by", y] => {
            let p = decimal(x)?.checked_mul(decimal(y)?)?;
            if p % SCALE != 0 {
                return None;
            }
            p / SCALE
        }
        [x, "/" | "÷", y] | [x, "divided", "by", y] | ["divide", x, "by", y] => {
            let a = decimal(x)? * SCALE;
            let d = decimal(y)?;
            if d == 0 || a % d != 0 {
                return None;
            }
            a / d
        }
        _ => {
            // Consume whole operator words, never substrings of unknown words.
            if t.windows(2)
                .any(|pair| matches!(pair, ["plus" | "minus", "plus" | "minus"]))
            {
                return None;
            }
            let mut words = t.into_iter();
            let mut expr = String::new();
            while let Some(word) = words.next() {
                let op = match word {
                    "divided" if words.next()? == "by" => "/",
                    "multiplied" if words.next()? == "by" => "*",
                    "times" => "*",
                    "plus" => "+",
                    "minus" => "-",
                    other => other,
                };
                if !expr.is_empty() {
                    expr.push(' ')
                }
                expr.push_str(op);
            }
            let expr = expr.replace('×', "*");
            // Preserve the existing expression precedence and overflow checks. Its
            // exact-division setting refuses fractional intermediates.
            if !expr.contains(['+', '*', '-', '^', '/'])
                || expr.contains('%')
                || !expr
                    .chars()
                    .all(|c| c.is_ascii_digit() || "()+- */^".contains(c))
                || expr.contains("--")
            {
                return None;
            }
            return crate::tools::evaluate_arithmetic(&expr, true)
                .ok()
                .map(|v| v.to_string());
        }
    };
    Some(fmt(val))
}
pub(crate) fn minutes(s: &str) -> Option<i32> {
    let s = s.trim();
    let (h, m) = s.split_once(':')?;
    if h.len() > 2 || m.len() != 2 || !h.bytes().chain(m.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h = h.parse::<i32>().ok()?;
    let m = m.parse::<i32>().ok()?;
    (h < 24 && m < 60).then_some(60 * h + m)
}
pub(crate) fn interval(body: &str) -> Option<String> {
    let l = body.to_ascii_lowercase();
    let t = l.trim();
    if let Some(x) = t
        .strip_prefix("how many minutes ")
        .or_else(|| t.strip_prefix("minutes "))
    {
        let (a, b) = if let Some(s) = x.strip_prefix("between ") {
            s.split_once(" and ")?
        } else {
            x.strip_prefix("from ")?.split_once(" to ")?
        };
        let mut y = minutes(b.strip_suffix(" the next day").unwrap_or(b))?;
        if b.ends_with(" the next day") {
            y += 1440
        }
        let x = minutes(a)?;
        return (y >= x).then(|| (y - x).to_string());
    }
    let t = t.strip_prefix("what time is ").unwrap_or(t);
    let (duration, origin, sign) = if let Some((a, b)) = t.split_once(" after ") {
        (a, b, 1)
    } else if let Some((a, b)) = t.split_once(" before ") {
        (a, b, -1)
    } else {
        return None;
    };
    let (n, u) = duration.split_once(' ')?;
    if !n.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let n = n.parse::<i32>().ok()?;
    let factor = match u {
        "minutes" | "minute" => 1,
        "hours" | "hour" => 60,
        _ => return None,
    };
    let delta = n.checked_mul(factor)?;
    if delta > 1440 {
        return None;
    }
    let m = (minutes(origin)? + sign * delta).rem_euclid(1440);
    Some(format!("{:02}:{:02}", m / 60, m % 60))
}
pub(crate) fn table(command: &str, body: &str) -> Option<String> {
    let lines = body.trim().lines().collect::<Vec<_>>();
    if lines.len() < 2 || lines.len() > 65 {
        return None;
    }
    let sep = if lines[0].contains('\t') {
        '\t'
    } else if lines[0].contains('|') {
        '|'
    } else {
        ','
    };
    let headers = lines[0]
        .split(sep)
        .map(|x| x.trim().to_ascii_lowercase())
        .collect::<Vec<_>>();
    if headers.len() < 2
        || headers.len() > 16
        || headers
            .iter()
            .any(|x| x.is_empty() || !x.chars().all(|c| c.is_alphanumeric() || " _-".contains(c)))
        || headers
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != headers.len()
    {
        return None;
    }
    let c = command.to_ascii_lowercase();
    let c = c
        .strip_suffix(" in this csv")
        .or_else(|| c.strip_suffix(" in the table"))
        .unwrap_or(&c);
    let c = c
        .strip_prefix("what is the ")
        .or_else(|| c.strip_prefix("find the "))
        .unwrap_or(c);
    let (op, k) = c.split_once(' ')?;
    let k = k.strip_prefix("the ").unwrap_or(k);
    let k = k.strip_prefix("of ").unwrap_or(k);
    let k = k.strip_prefix("column ").unwrap_or(k);
    let k = k.strip_suffix(" column").unwrap_or(k);
    let count = op == "count" && matches!(k, "rows" | "data rows");
    let idx = if count {
        0
    } else {
        headers.iter().position(|x| x == k)?
    };
    let mut vals = Vec::new();
    for line in &lines[1..] {
        let v = line.split(sep).map(str::trim).collect::<Vec<_>>();
        if v.len() != headers.len()
            || v.iter()
                .any(|s| s.is_empty() || s.contains(['"', ';', '|', ':']))
        {
            return None;
        }
        vals.push(if count { SCALE } else { decimal(v[idx])? })
    }
    let total: i128 = vals.iter().sum();
    Some(fmt(match op {
        "sum" | "total" => total,
        "max" | "maximum" | "highest" => *vals.iter().max()?,
        "min" | "minimum" | "lowest" => *vals.iter().min()?,
        "count" if count => total,
        "mean" | "average" if total % (vals.len() as i128) == 0 => total / (vals.len() as i128),
        _ => return None,
    }))
}
pub(crate) fn field(command: &str, data: &str) -> Option<String> {
    let l = command.to_ascii_lowercase();
    let k = [
        "extract ", "return ", "find ", "give me ", "what is ", "read ",
    ]
    .iter()
    .find_map(|x| l.strip_prefix(x))?;
    let k = k.strip_prefix("the ").unwrap_or(k);
    let k = k
        .strip_suffix(" from this record")
        .or_else(|| k.strip_suffix(" from this invoice"))
        .unwrap_or(k);
    let k = k
        .strip_prefix("value of ")
        .or_else(|| k.strip_prefix("field "))
        .unwrap_or(k)
        .trim_matches('"');
    if k.is_empty() || !k.chars().all(|c| c.is_alphanumeric() || " _-".contains(c)) {
        return None;
    }
    if let Some(map) = crate::scalar_record::scalar_record(data) {
        return map.get(k).map(|v| v.to_string());
    }
    let mut map = std::collections::BTreeMap::new();
    let sep = if data.contains(';') {
        ';'
    } else if data.contains('|') {
        '|'
    } else {
        '\n'
    };
    for pair in data.split(sep) {
        let (key, v) = pair.trim().split_once(['=', ':'])?;
        let name = key.trim().to_ascii_lowercase();
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_alphanumeric() || " _-".contains(c))
        {
            return None;
        }
        let value = v.trim();
        let v = if value.starts_with('"') {
            let x = value.strip_prefix('"')?.strip_suffix('"')?;
            if !x.chars().all(|c| c.is_alphanumeric() || " -_".contains(c)) {
                return None;
            }
            x
        } else if decimal(value).is_some() || value.chars().all(char::is_alphanumeric) {
            value
        } else {
            return None;
        };
        if v.is_empty() || v.len() > 80 || map.insert(name, v).is_some() {
            return None;
        }
    }
    map.get(k).map(|s| s.to_string())
}
fn parts(raw: &str) -> (&str, &str) {
    let s = raw.trim();
    let lower = s.to_ascii_lowercase();
    let s0 = lower.trim_end_matches('.');
    for tail in [
        "reply with only the number",
        "reply with just the number",
        "reply with only the digits",
        "reply with digits only",
        "reply with only digits",
        "number only",
        "digits only",
        "answer with just the number",
        "answer with the number only",
        "return only the number",
        "give only the number",
        "just the number",
        "reply with the number only",
        "answer only with the number",
        "reply with the value only",
        "return only the value",
        "just the value",
        "answer only",
        "reply with only the result",
        "reply with only the text",
        "reply with only the heading",
        "reply with only the name",
        "reply with the name only",
        "reply with the project name only",
        "reply with only the event name",
        "reply in hh:mm",
        "hh:mm only",
    ] {
        if let Some(head) = s0.strip_suffix(tail) {
            if head.ends_with([' ', '\n']) && head.trim_end().ends_with(['.', '?', ':', '!']) {
                return (s[..head.trim_end().len() - 1].trim(), &s[head.len()..]);
            }
        }
    }
    (s.trim_end_matches(['?', '.']), "")
}
pub(crate) fn resolve(raw: &str) -> Option<String> {
    if raw.len() > 4096
        || raw
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        || raw.replace("\r\n", "\n").contains('\r')
    {
        return None;
    }
    // Literal payloads must bypass sentence and display-clause stripping.
    if let Some((key, payload)) = raw.trim_start().split_once(':') {
        let key = key.to_ascii_lowercase();
        if matches!(
            key.strip_prefix("please ").unwrap_or(&key),
            "copy exactly"
                | "copy this code exactly. output only the code"
                | "repeat exactly"
                | "return exactly"
        ) {
            let text = payload.strip_prefix(' ').unwrap_or(payload);
            return (!text.is_empty()
                && text.len() <= 300
                && text.trim() == text
                && text
                    .chars()
                    .all(|c| c.is_alphanumeric() || " -_.?".contains(c))
                && !text.contains(". ")
                && !text.contains("? "))
            .then(|| text.to_owned());
        }
    }
    if let Some(v) = crate::quantity::answer(raw.trim()) {
        return Some(v);
    }
    let (s, fmt) = parts(raw);
    let s = s
        .strip_prefix("Please ")
        .or_else(|| s.strip_prefix("please "))
        .unwrap_or(s);
    let result = if let Some((key, data)) = s
        .split_once(':')
        .filter(|(k, _)| !k.ends_with(|ch: char| ch.is_ascii_digit()))
    {
        let data = data.trim();
        let text = if data.starts_with('"') {
            data.strip_prefix('"')?.strip_suffix('"')?
        } else {
            data
        };
        if data.contains('\n') {
            table(key, data).or_else(|| field(key, data))
        } else {
            field(key, data)
                .or_else(|| crate::exact_reply::transform(&format!("{key}: {text}")))
                .or_else(|| {
                    if text.len() > 300
                        || !text
                            .chars()
                            .all(|x| x.is_alphanumeric() || " -_".contains(x))
                    {
                        return None;
                    }
                    match key.to_ascii_lowercase().as_str() {
                        "count the words" | "count words" => {
                            Some(text.split_whitespace().count().to_string())
                        }
                        _ => None,
                    }
                })
        }
    } else {
        interval(s)
            .or_else(|| crate::exact_reply::compare(s))
            .or_else(|| calculate(s))
    }?;
    let f = fmt.to_ascii_lowercase();
    if f.contains("digit") && !result.bytes().all(|b| b.is_ascii_digit())
        || f.contains("number") && decimal(&result).is_none()
        || f.contains("hh:mm") && minutes(&result).is_none()
        || f.contains("name") && crate::exact_reply::compare(s).is_none()
    {
        return None;
    }
    Some(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn value_units() {
        for (q, want) in [
            ("How many minutes between 05:43 and 13:20?", "457"),
            ("Increase 45.80 by 15%", "52.67"),
            ("What time is 30 minutes after 23:51?", "00:21"),
            ("Compute (25 minus 6) times 4", "76"),
            (
                "Sum the price column:\nproduct,price\nx,10.33\ny,-2.50",
                "7.83",
            ),
            (
                "Find the bus route: coach=B; bus route=\"River Walk\"",
                "River Walk",
            ),
        ] {
            assert_eq!(resolve(q).as_deref(), Some(want), "{q}")
        }
    }
    #[test]
    fn literal_and_operator_boundaries() {
        assert_eq!(
            resolve("Repeat exactly: phase-2...?").as_deref(),
            Some("phase-2...?")
        );
        for q in [
            "Calculate 7 plusminus 2",
            "Calculate 7 plus minus 2",
            "Evaluate 8times3",
            "Compute 6 divided by2",
        ] {
            assert_eq!(resolve(q), None, "{q}");
        }
        assert_eq!(calculate("(14 plus 6) divided by 4").as_deref(), Some("5"));
    }
    #[test]
    fn abstention() {
        for q in [
            "Sum cost:\na,cost,cost\n1,0,0",
            "Show 80% of my emails",
            "Convert 1 Mg to mg",
            "10 / 0",
            "1 / 3",
            "How many minutes between 23:00 and 01:00?",
            "Subtract 9 from 1. Digits only.",
            "Find the tax: tax=3; Tax=5",
            "Add 45 and 23 then order food",
            "2025-12-04",
        ] {
            assert_eq!(resolve(q), None, "{q}")
        }
    }
}
