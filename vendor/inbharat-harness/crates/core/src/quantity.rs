//! Compositional value requests. Parses an instruction, data and a requested
//! display type. Only pure, same-message transforms. No model tool grammar.
use crate::everyday::{calculate, decimal, field, fmt, interval, minutes, portion, table, SCALE};
fn strip_display(q: &str) -> (&str, &str) {
    let s = q.trim().trim_end_matches(['?', '.']);
    let l = s.to_ascii_lowercase();
    let mut cuts: Vec<usize> = l
        .match_indices(['?', '!', '.'])
        .filter_map(|(i, _)| s.get(i + 1..)?.starts_with(' ').then_some(i))
        .collect();
    while let Some(i) = cuts.pop() {
        let tail = l[i + 1..].trim();
        if !tail.starts_with(['r', 'g', 'a', 'o', 'p', 'j', 'd', 'u', 'c', 'n']) {
            continue;
        }
        if ![
            "reply ", "return ", "give ", "answer ", "output ", "print ", "just ", "provide ",
            "use ", "only ", "display ", "copy ", "number ", "integer ",
        ]
        .iter()
        .any(|p| tail.starts_with(p))
        {
            continue;
        }
        if tail.contains(" and ") && !tail.contains(" and no currency symbol")
            || tail.contains("digits") && tail.contains("decimal")
            || tail.contains(" in dollars")
        {
            continue;
        }
        let permitted = tail.split_whitespace().all(|w| {
            matches!(
                w.trim_matches(','),
                "reply"
                    | "return"
                    | "copy"
                    | "give"
                    | "answer"
                    | "output"
                    | "just"
                    | "only"
                    | "provide"
                    | "print"
                    | "use"
                    | "display"
                    | "me"
                    | "in"
                    | "the"
                    | "a"
                    | "an"
                    | "with"
                    | "to"
                    | "24-hour"
                    | "time"
                    | "hh:mm"
                    | "yyyy-mm-dd"
                    | "date"
                    | "integer"
                    | "result"
                    | "format"
                    | "number"
                    | "amount"
                    | "total"
                    | "count"
                    | "heading"
                    | "name"
                    | "value"
                    | "word"
                    | "code"
                    | "id"
                    | "as"
                    | "printed"
                    | "exact"
                    | "text"
                    | "changed"
                    | "converted"
                    | "resulting"
                    | "phrase"
                    | "quotes"
                    | "quotation"
                    | "marks"
                    | "without"
                    | "no"
                    | "and"
                    | "dollars"
                    | "dollar"
                    | "currency"
                    | "symbol"
                    | "sign"
                    | "percent"
                    | "two"
                    | "2"
                    | "decimal"
                    | "places"
                    | "digits"
                    | "minutes"
                    | "hours"
                    | "unit"
                    | "units"
                    | "alone"
                    | "one"
                    | "%"
                    | "answer."
            )
        });
        if permitted && tail.len() < 120 {
            return (s[..i].trim(), &s[i + 1..]);
        }
    }
    (s, "")
}
fn money(raw: &str) -> Option<&str> {
    let t = raw.trim();
    let v = t.strip_prefix(['$', '€', '£', '₹']).unwrap_or(t);
    if v != v.trim() {
        return None;
    }
    decimal(v)?;
    Some(v)
}
fn pct(body: &str) -> Option<String> {
    let l = body.to_ascii_lowercase();
    let (context, ask) = l.split_once(". ")?;
    if context.contains([';', ':'])
        || ask.contains([';', ':', '.'])
        || ask
            .split_whitespace()
            .any(|w| w.chars().any(|c| c.is_ascii_digit()))
    {
        return None;
    }
    let t = context.split_whitespace().collect::<Vec<_>>();
    // Tax, markup and rebates are not commutative: only one adjustment.
    let numeric: Vec<_> = t
        .iter()
        .filter(|x| x.chars().any(|c| c.is_ascii_digit()))
        .collect();
    if numeric.len() != 2 {
        return None;
    }
    if ask.starts_with("what percentage ") || ask.starts_with("what percent ") {
        let (den, key, num, verb, state) = match t.as_slice() {
            ["of" | "out", den, key, num, verb, state] => (*den, *key, *num, *verb, *state),
            _ => return None,
        };
        let k = key.strip_suffix(',')?;
        if !ask.ends_with(&format!(" of {k} {verb} {state}"))
            && ask != format!("what percentage {verb} {state}")
            && ask != format!("what percent {verb} {state}")
        {
            return None;
        }
        let a = decimal(num)?;
        let b = decimal(den)?;
        if a < 0 || b <= 0 || a > b || a * 100 * SCALE % b != 0 {
            return None;
        }
        return Some(fmt(a * 100 * SCALE / b));
    }
    let (base, tail) = context
        .split_once(" before ")
        .or_else(|| context.split_once(" with "))?;
    let (subj, raw) = base.rsplit_once(' ')?;
    if !subject(subj)
        || ![" costs", " is", " was", " cost"]
            .iter()
            .any(|x| subj.ends_with(x))
    {
        return None;
    }
    let n = money(raw)?;
    let k = tail
        .strip_prefix("a ")
        .or_else(|| tail.strip_prefix("an "))
        .unwrap_or(tail);
    let (rate, what) = k.split_once(' ')?;
    let adjustment = portion(n, rate)?;
    let b = decimal(n)?;
    if b < 0 || adjustment < 0 {
        return None;
    }
    if ask.contains("tax") && !what.ends_with("tax")
        || (ask.contains("sale price") || ask.contains("discount")) && what != "discount"
    {
        return None;
    }
    let final_cost = match what {
        "discount" | "rebate" | "reduction" if adjustment <= b => b - adjustment,
        "sales tax" | "tax" | "markup" | "surcharge" | "tip" => b + adjustment,
        _ => return None,
    };
    if ![
        "what is the sale price",
        "what is the final price",
        "what is the total",
        "what is the price after discount",
        "how much do i pay",
        "what is the discounted price",
        "what is the final cost",
        "what is the price including tax",
    ]
    .iter()
    .any(|p| {
        ask.strip_prefix(p).is_some_and(|r| {
            matches!(
                r,
                "" | " in dollars"
                    | " including tax"
                    | " after tax"
                    | " after the discount"
                    | " in rupees"
                    | " including the tax"
            )
        })
    }) {
        return None;
    }
    if ask.contains("dollar") && !base.contains('$')
        || ask.contains("rupees") && !base.contains('₹')
    {
        return None;
    }
    Some(fmt(final_cost))
}
fn groups(q: &str) -> Option<String> {
    let lower = q.to_ascii_lowercase();
    let q = lower.strip_suffix(". what is the result").unwrap_or(&lower);
    if let Some(rest) = q
        .strip_prefix("double the sum of ")
        .or_else(|| q.strip_prefix("triple the sum of "))
    {
        let (a, b) = rest.split_once(" and ")?;
        return Some(fmt(
            (decimal(a)? + decimal(b)?) * if q.starts_with("double") { 2 } else { 3 }
        ));
    }
    let (manifest, ask) = q.split_once(". ")?;
    let fields: Vec<_> = manifest.split_whitespace().collect();
    if let ["i" | "we", "packed" | "bought" | "have" | "received", qty, unit, "with" | "of", n, kind, "each", "and", op @ ..] =
        fields.as_slice()
    {
        if !unit.chars().all(char::is_alphabetic)
            || !kind.chars().all(char::is_alphabetic)
            || ask != format!("how many {kind} are left")
        {
            return None;
        }
        let amount = match op {
            ["gave", "away", a, k] | ["sold" | "used" | "lost" | "donated", a, k] if k == kind => {
                *a
            }
            _ => return None,
        };
        let total = crate::tools::bounded_arith_eval(&format!(
            "{} * {} - {}",
            qty.parse::<u32>().ok()?,
            n.parse::<u32>().ok()?,
            amount.parse::<u32>().ok()?
        ))
        .ok()?;
        return (total >= 0).then(|| total.to_string());
    }
    None
}
fn duration(s: &str) -> Option<i32> {
    let (n, u) = s.split_once(' ')?;
    if !matches!(u, "minutes" | "minute" | "hours" | "hour") {
        return None;
    }
    let v = n.parse::<u16>().ok()? as i32;
    let n = v * if u.starts_with('h') { 60 } else { 1 };
    (n <= 1440).then_some(n)
}
pub(crate) fn shift(day: &str, n: i32) -> Option<String> {
    let mut parts = day.split('-');
    let (mut y, mut m, mut d) = (
        parts.next()?.parse::<i32>().ok()?,
        parts.next()?.parse::<i32>().ok()?,
        parts.next()?.parse::<i32>().ok()?,
    );
    if parts.next().is_some() || n.unsigned_abs() > 3660 || day != format!("{y:04}-{m:02}-{d:02}") {
        return None;
    }
    let end = |y: i32, m: i32| match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=9999).contains(&y) || !(1..=12).contains(&m) || d < 1 || d > end(y, m) {
        return None;
    }
    for _ in 0..n.unsigned_abs() {
        d += n.signum();
        if d == 0 {
            m -= 1;
            if m == 0 {
                m = 12;
                y -= 1
            }
            d = end(y, m)
        } else if d > end(y, m) {
            m += 1;
            d = 1;
            if m > 12 {
                m = 1;
                y += 1
            }
        }
    }
    (1..=9999)
        .contains(&y)
        .then(|| format!("{y:04}-{m:02}-{d:02}"))
}
fn relative(q: &str) -> Option<String> {
    let l = q.to_ascii_lowercase();
    let q = l.trim_end_matches('?');
    if let Some(s) = q
        .strip_prefix("how many minutes pass ")
        .or_else(|| q.strip_prefix("how many minutes are there "))
    {
        let s = [
            " on the same morning",
            " on the same day",
            " on the same afternoon",
        ]
        .into_iter()
        .find_map(|end| s.strip_suffix(end))
        .unwrap_or(s);
        return interval(&format!("how many minutes {s}"));
    }
    let (desc, ask) = q.split_once(". ").unwrap_or((q, ""));
    if let Some((before, after)) = desc.split_once(" days ") {
        let k = before.strip_suffix(" calendar").unwrap_or(before);
        let n = k.split_whitespace().last()?.parse::<u16>().ok()? as i32;
        let pre = k.rsplit_once(' ').map_or("", |(p, _)| p);
        if !matches!(
            pre,
            "" | "what date is" | "what is the date" | "what date falls" | "which date is"
        ) && !(pre.ends_with(" is")
            && (pre.starts_with("my ") || pre.starts_with("the "))
            && subject(pre))
        {
            return None;
        }
        if !ask.is_empty()
            && !(matches!(ask, "what is the date" | "what date is it")
                || ask
                    .strip_prefix("what is the date of that ")
                    .is_some_and(|x| {
                        x.chars().all(char::is_alphabetic) && pre.ends_with(&format!(" {x} is"))
                    }))
        {
            return None;
        }
        if !ask.is_empty() && !ask.starts_with("what is the date") && !ask.starts_with("what date")
        {
            return None;
        }
        if let Some(date) = after.strip_prefix("after ") {
            return shift(date, n);
        }
        if let Some(date) = after.strip_prefix("before ") {
            return shift(date, -n);
        }
    }
    let (head, t) = desc.split_once(" at ")?;
    if !subject(head)
        || !matches!(
            head.split_whitespace().last()?,
            "begins" | "starts" | "leaves" | "departs" | "opens"
        )
    {
        return None;
    }
    let v = if let Some((time, delta)) = t.split_once(" and lasts ") {
        if !matches!(
            ask,
            "when does it end"
                | "what time does it end"
                | "what is the end time"
                | "when will it end"
        ) {
            return None;
        }
        minutes(time)? + duration(delta)?
    } else {
        let (plan, ask) = ask.split_once(". ")?;
        if !matches!(ask, "what time should i arrive" | "when should i arrive") {
            return None;
        }
        let s = plan
            .strip_prefix("i need to arrive ")
            .or_else(|| plan.strip_prefix("i must arrive "))?;
        let d = s
            .strip_suffix(" before departure")
            .or_else(|| s.strip_suffix(" early"))?;
        minutes(t)? - duration(d)?
    };
    let v = v.rem_euclid(1440);
    Some(format!("{:02}:{:02}", v / 60, v % 60))
}
fn quoted(q: &str) -> Option<String> {
    let items: Vec<_> = q.split('"').collect();
    let [before, text, after] = items.as_slice() else {
        return None;
    };
    let b = before.trim().to_ascii_lowercase();
    let a = after.trim().to_ascii_lowercase();
    if text.is_empty() || text.len() > 400 || text.chars().any(char::is_control) {
        return None;
    }
    match b.as_str() {
        "write" | "convert" | "change" | "convert the phrase" | "convert the text"
        | "change the phrase" | "turn" | "turn the phrase" => match a.as_str() {
            "in all capitals" | "in uppercase" | "in upper case" | "to uppercase"
            | "into uppercase" | "to upper case" => Some(text.to_uppercase()),
            "to lowercase" | "into lowercase" | "to lower case" => Some(text.to_lowercase()),
            _ => None,
        },
        "replace each space in"
        | "replace every space in"
        | "replace spaces in"
        | "replace all spaces in" => match a.as_str() {
            "with a hyphen" | "with hyphens" | "with a dash" => Some(text.replace(' ', "-")),
            "with an underscore" | "with underscores" => Some(text.replace(' ', "_")),
            _ => None,
        },
        _ => None,
    }
}
fn multi_quoted(q: &str) -> Option<String> {
    let (raw, ask) = q.split_once(". ")?;
    let request = ask.to_ascii_lowercase();
    if matches!(
        request.as_str(),
        "what is the venue name" | "what is the venue" | "where is it held"
    ) {
        let (event, v) = raw
            .split_once(" takes place in ")
            .or_else(|| raw.split_once(" is held at "))?;
        if !subject(&event.to_ascii_lowercase()) {
            return None;
        }
        let v = v.strip_prefix('"')?.strip_suffix('"')?;
        return (!v.is_empty() && !v.contains('"')).then(|| v.to_owned());
    }
    let key = request
        .strip_prefix("what is the ")?
        .strip_suffix(" label")?;
    let chunks: Vec<_> = raw.split('"').collect();
    if chunks.len() < 5 || chunks.len() % 2 == 0 || chunks.last()?.trim() != "" {
        return None;
    }
    let mut found = None;
    for pair in chunks.chunks_exact(2) {
        let label = pair[0].to_ascii_lowercase();
        let tag = label
            .trim_end()
            .strip_suffix(" labeled")
            .or_else(|| label.trim_end().strip_suffix(" marked"))?
            .split_whitespace()
            .last()?;
        if tag == key {
            if found.is_some() {
                return None;
            }
            found = Some(pair[1].to_owned())
        }
    }
    found.filter(|w| w.len() <= 180 && !w.is_empty())
}
fn record(q: &str, rows: &str, printed: bool) -> Option<String> {
    let lower = q.to_ascii_lowercase();
    let q = lower
        .strip_prefix("what is the ")
        .or_else(|| lower.strip_prefix("extract the "))
        .unwrap_or(&lower);
    let q = q
        .strip_prefix("copy only the ")
        .or_else(|| q.strip_prefix("copy just the "))
        .or_else(|| q.strip_prefix("return the "))
        .or_else(|| q.strip_prefix("copy the "))
        .unwrap_or(q);
    let k = [
        " on this bill",
        " as printed",
        " from this receipt",
        " from the record",
        " from this record",
    ]
    .iter()
    .find_map(|p| q.strip_suffix(p))
    .unwrap_or(q);
    let k = if let Some(s) = k.strip_prefix("what ") {
        s.replace(" is ", " ")
    } else {
        k.to_string()
    };
    let mut data = std::collections::BTreeMap::new();
    for line in rows.lines() {
        let (n, v) = line.split_once(':')?;
        let name = n.trim().to_ascii_lowercase();
        let v = v.trim();
        if name.is_empty()
            || !name.chars().all(|c| c.is_alphanumeric() || c == ' ')
            || v.is_empty()
            || v.len() > 100
            || data.insert(name, v).is_some()
        {
            return None;
        }
    }
    let value = *data.get(&k)?;
    if let Some(x) = money(value) {
        Some(
            if printed || q.ends_with(" as printed") {
                value
            } else {
                x
            }
            .to_owned(),
        )
    } else if k
        .split_whitespace()
        .any(|w| matches!(w, "total" | "tax" | "amount" | "price" | "cost" | "balance"))
    {
        None
    } else if value
        .chars()
        .all(|c| c.is_alphanumeric() || "-_/ ".contains(c))
    {
        Some(value.to_string())
    } else {
        None
    }
}
fn grid(q: &str, rows: &str) -> Option<String> {
    let ask = q.to_ascii_lowercase();
    let h = rows.lines().next()?;
    let sep = h.chars().find(|x| matches!(x, ',' | '|' | '\t'))?;
    let keys = h
        .split(sep)
        .map(|n| n.trim().to_ascii_lowercase())
        .collect::<Vec<_>>();
    if keys.len() < 2
        || keys
            .iter()
            .any(|k| k.is_empty() || !k.chars().all(|c| c.is_alphanumeric() || c == ' '))
        || keys.iter().collect::<std::collections::BTreeSet<_>>().len() != keys.len()
    {
        return None;
    }
    let ask = ask
        .strip_suffix(" in this table")
        .or_else(|| ask.strip_suffix(" in the table"))
        .unwrap_or(&ask);
    let ask = ask.strip_suffix(" in dollars").unwrap_or(ask);
    if let Some(ask) = ask.strip_prefix("how many ") {
        if let Some((kind, tag)) = ask.split_once(" are listed as ") {
            if kind.contains(' ')
                || tag.contains(' ')
                || keys.len() != 2
                || !matches!(keys[0].as_str(), "name" | "id" | "item")
            {
                return None;
            }
            return grid(&format!("how many {kind} have the {} {tag}", keys[1]), rows);
        }
        if let Some((kind, filter)) = ask.split_once(" have the ") {
            if kind.contains(' ') {
                return None;
            }
            let (col, val) = filter.split_once(' ')?;
            let j = keys.iter().position(|x| x == col)?;
            // Generic row requests need no entity column. Otherwise both
            // predicates must be independently bound, including zero matches.
            let entity = match kind {
                "rows" | "entries" | "records" | "items" => None,
                _ => {
                    let mut cols = keys.iter().enumerate().filter(|(_, k)| {
                        matches!(k.as_str(), "item" | "product" | "kind" | "type")
                    });
                    let (i, _) = cols.next()?;
                    if i == j || cols.next().is_some() {
                        return None;
                    }
                    Some(i)
                }
            };
            let mut count = 0;
            let mut known = entity.is_none();
            for row in rows.lines().skip(1) {
                let fields = row.split(sep).map(str::trim).collect::<Vec<_>>();
                if fields.len() != keys.len()
                    || fields.iter().any(|x| x.is_empty() || x.contains('"'))
                {
                    return None;
                }
                if entity.is_some_and(|i| !same_unit(kind, &fields[i].to_ascii_lowercase())) {
                    continue;
                }
                known = true;
                if fields[j].eq_ignore_ascii_case(val) {
                    count += 1;
                }
            }
            return (known && rows.lines().count() > 1 && val.chars().all(char::is_alphanumeric))
                .then(|| count.to_string());
        }
        if let Some(label) = ask.strip_suffix(" in total") {
            let key = label.replace(" were ", " ").replace(" are ", " ");
            if keys.contains(&key) {
                return table(&format!("sum {key}"), rows);
            }
            // A verb missing from the measure must be an explicit status.
            let (noun, verb) = key.split_once(' ')?;
            if !matches!(
                verb,
                "filled" | "sold" | "packed" | "made" | "shipped" | "delivered" | "received"
            ) || keys.iter().any(|k| k == verb)
            {
                return None;
            }
            let i = keys.iter().position(|k| k == noun)?;
            let j = keys.iter().position(|k| k == "status")?;
            let mut sum = None;
            for row in rows.lines().skip(1) {
                let fields = row.split(sep).map(str::trim).collect::<Vec<_>>();
                if fields.len() != keys.len()
                    || fields.iter().any(|x| x.is_empty() || x.contains('"'))
                {
                    return None;
                }
                let n = decimal(fields[i])?;
                if fields[j].eq_ignore_ascii_case(verb) {
                    sum = Some(sum.unwrap_or(0) + n);
                }
            }
            return sum.map(fmt);
        }
    }
    let a = ask
        .strip_prefix("what is the ")
        .or_else(|| ask.strip_prefix("find the "))
        .unwrap_or(ask);
    let (op, k) = a.split_once(' ')?;
    let k = k
        .strip_prefix("value in the ")
        .or_else(|| k.strip_prefix("of the "))
        .unwrap_or(k);
    let k = k.strip_suffix(" column").unwrap_or(k);
    let cols: Vec<_> = keys
        .iter()
        .filter(|header| {
            k == header.as_str()
                || matches!(
                    (k, header.as_str()),
                    ("delivery fee", "fee") | ("unit price", "price") | ("shipping cost", "cost")
                )
        })
        .collect();
    if cols.len() != 1 {
        return None;
    }
    table(&format!("{op} {}", cols[0]), rows)
}
pub(super) fn answer(s: &str) -> Option<String> {
    let first = s.lines().next()?;
    let (q, format) = strip_display(first);
    let q = q
        .strip_prefix("Please ")
        .or_else(|| q.strip_prefix("please "))
        .unwrap_or(q);
    let q = q.trim_end_matches(['?', '.']);
    let val = if let Some((_, body)) = s.split_once('\n') {
        let lower = q.to_ascii_lowercase();
        let first = body.lines().next()?;
        if lower.contains("heading") && !lower.contains("first line") && body.lines().count() != 1 {
            return None;
        }
        heading(&lower, first)
            .or_else(|| grid(q, body))
            .or_else(|| record(q, body, format.to_ascii_lowercase().contains("as printed")))
    } else {
        let l = q.to_ascii_lowercase();
        let direct = if let Some((desc, ask)) = l.split_once(". ") {
            let a = ask.strip_prefix("what is the ").unwrap_or(ask);
            if matches!(
                a,
                "weight in kilograms" | "weight in kg" | "weight in grams"
            ) {
                let (_, facts) = desc.split_once(" weighs ")?;
                let (v, rest) = facts.split_once(' ')?;
                let unit = rest.split_whitespace().next()?;
                if (unit == "kg" && !a.ends_with("grams")
                    || unit == "kg" && a.ends_with("kilograms")
                    || unit == "g" && a.ends_with(" grams"))
                    && (rest == unit
                        || rest
                            .strip_prefix(unit)
                            .and_then(|r| r.strip_prefix(" and "))
                            .and_then(|r| r.split_once(" costs "))
                            .is_some_and(|(subj, price)| subject(subj) && money(price).is_some()))
                    && subject(desc.split_once(" weighs ")?.0)
                {
                    decimal(v).map(fmt)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        direct
            .or_else(|| story(q))
            .or_else(|| clock_story(q))
            .or_else(|| pct(q))
            .or_else(|| groups(q))
            .or_else(|| relative(q))
            .or_else(|| interval(q))
            .or_else(|| quoted(q))
            .or_else(|| multi_quoted(q))
            .or_else(|| calculate(q))
            .or_else(|| q.split_once(':').and_then(|(k, d)| field(k, d.trim())))
    }?;
    let f = format
        .split_whitespace()
        .map(|word| word.trim_matches(','))
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    // Unsupported shape constraints are not decorative prose. Only strip
    // exclusion clauses for symbols we can prove are absent.
    let bare = f
        .replace("without a dollar sign", "")
        .replace("without a percent sign", "")
        .replace("without the percent sign", "")
        .replace("without the dollar sign", "")
        .replace("without a currency symbol", "")
        .replace("no currency symbol", "");
    if (bare != f && val.contains(['$', '£', '€', '₹', '%']))
        || bare
            .split_whitespace()
            .any(|w| matches!(w, "sign" | "symbol" | "%"))
        || f.contains("digits")
            && f.split_whitespace()
                .any(|w| matches!(w, "no" | "without" | "one" | "two" | "2" | "decimal"))
        || f.contains("decimal")
            && !(f.contains("two decimal places") || f.contains("2 decimal places"))
        || f.contains("minutes") && !q.to_ascii_lowercase().starts_with("how many minutes ")
        || f.contains("hours")
        || f.contains("event name")
        || f.contains("project name")
        || f.contains("answer and")
    {
        return None;
    }
    if f.contains("integer") && val.parse::<i64>().is_err()
        || f.contains("digits") && !val.bytes().all(|b| b.is_ascii_digit())
        || f.contains("hh:mm") && minutes(&val).is_none()
        || f.contains("number") && decimal(&val).is_none()
    {
        return None;
    }
    if f.contains("decimal places") {
        if f.contains("quotes") || f.contains("quotation") {
            return None;
        }
        let v = decimal(&val)?;
        if v % 100 != 0 {
            return None;
        }
        return Some(format!(
            "{}{}.{:02}",
            if v < 0 { "-" } else { "" },
            v.abs() / SCALE,
            v.abs() % SCALE / 100
        ));
    }
    if f.contains("quotes") || f.contains("quotation marks") {
        if f.contains("without") || f.contains("no quotes") || f.contains("no quotation") {
            return Some(val);
        }
        return (quoted(q).is_some() && !val.contains('"')).then(|| format!("\"{val}\""));
    }
    Some(val)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn precedence_does_not_imply_rounding() {
        assert_eq!(
            answer("Calculate (21 + 3) / 8 + 11. Give just the number.").as_deref(),
            Some("14")
        );
        assert_eq!(
            answer("Compute (14 + 5) / 8 - 4. Return only the number."),
            None
        );
    }
    #[test]
    fn labels_are_not_guessed() {
        assert_eq!(answer("What is the transfer code? Copy only the exact code.\nAmount: 500\nTransfer code: LK-44").as_deref(),Some("LK-44"));
        assert_eq!(answer("What is the transfer code? Copy only the exact code.\nTransfer code: X\nTransfer code: Z"),None);
    }
    #[test]
    fn bind_prices_and_units() {
        for fee in ["tax", "tip"] {
            for (target, expected) in [
                ("the", "9"),
                ("the total after", "81"),
                ("the total with", "81"),
            ] {
                let q = format!("The subtotal is $72. What is {target} 12.5% {fee}?");
                assert_eq!(answer(&q).as_deref(), Some(expected), "{q}");
            }
        }
        for (q, expected) in [
            (
                "How many crates were packed in total?\nstatus,crates\npacked,9\nreceived,14",
                "9",
            ),
            (
                "How many lamps have the color blue?\nitem,color\nlamp,red\nvase,blue",
                "0",
            ),
            (
                "Divide 24 cards equally among 4 children. How many cards does each child get?",
                "6",
            ),
            (
                "I have 5 green pins and 3 white pins. How many white pins?",
                "3",
            ),
            (
                "The lobby opens 35 minutes before a 12:00 show. When does the lobby open?",
                "11:25",
            ),
            ("What is the price as printed?\nPrice: £07.30", "£07.30"),
            (
                "Change \"SUMMER\" to lowercase. Reply with quotes.",
                "\"summer\"",
            ),
            (
                "Make the first line a lowercase level-three markdown heading.\nNew Part",
                "### new part",
            ),
        ] {
            assert_eq!(answer(q).as_deref(), Some(expected), "{q}");
        }
    }
    #[test]
    fn unbound_predicates_and_constraints() {
        for q in [
            "How many bags were shipped in total?\nbags,id\n12,A",
            "How many lamps have the color blue?\nname,color\nX,blue",
            "Split 24 cards equally among 4 children and an adult. How many cards does each child get?",
            "Split 24 cards equally among 4 children. How many dice does each child get?",
            "Split 24 cards equally among 4 children. How many cards does each parent get?",
            "I have 5 white pins and lose 1 white pin. How many white pins?",
            "The class starts at 11:00 and lasts 2 hours. When does it not end?",
            "The class starts at 11:00 and lasts 2 hours. When does recess end?",
            "The lobby opens 35 minutes before a 12:00 show. When does the lobby close?",
            "The lobby opens 35 minutes before a 12:00 show. When does the show open?",
            "The class runs from 10:30 to 12:00. How many minutes remain?",
            "The festival never takes place in \"Hall B\". Where is it held?",
            "Lowercase this markdown heading.\n# Summer\nKeep uppercase.",
            "Calculate 3 + 4. Reply with two digits.",
            "Calculate 3 + 4. Reply with only the number without digits.",
            "Calculate 3 + 4. Reply with a dollar sign.",
            "Calculate 3 + 4. Reply with a percent sign.",
        ] {assert_eq!(answer(q), None, "{q}");}
    }
    #[test]
    fn no_conditional_execution() {
        for raw in [
            "Delete files then calculate 4 + 7",
            "Total sales:\nuser,sales\nX,=2+3",
            "What is 4 percent of 5 and charge it?",
            "What time is 7 hours after 25:01?",
            "Transfer 12.50 to a user",
        ] {
            assert_eq!(answer(raw), None, "{raw}")
        }
    }
}

// Require a declarative description. This list only restricts acceptance;
// it never grants execution or expands permissions.
fn subject(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s.split_whitespace().all(|x| {
            x.chars().all(char::is_alphabetic)
                && !matches!(
                    x,
                    "not"
                        | "no"
                        | "except"
                        | "if"
                        | "unless"
                        | "never"
                        | "buy"
                        | "sell"
                        | "order"
                        | "send"
                        | "delete"
                        | "transfer"
                        | "pay"
                        | "schedule"
                        | "remind"
                        | "cancelled"
                        | "canceled"
                        | "postponed"
                        | "cancel"
                        | "change"
                        | "without"
                        | "or"
                        | "and"
                )
        })
}
// A closed noun comparison, not a suffix search across the surrounding clause.
fn same_unit(a: &str, b: &str) -> bool {
    fn plural(one: &str, many: &str) -> bool {
        matches!((one, many), ("person", "people") | ("child", "children"))
            || many.strip_suffix('s') == Some(one)
            || (one.ends_with(['x', 's', 'z']) || one.ends_with("ch") || one.ends_with("sh"))
                && many.strip_suffix("es") == Some(one)
    }
    a == b || plural(a, b) || plural(b, a)
}

fn story(line: &str) -> Option<String> {
    let l = line.to_ascii_lowercase();
    let (facts, ask) = l.split_once(". ")?;
    if facts.contains([';', ':'])
        || ask.contains([';', ':'])
        || ask.contains(". ")
        || facts.split_whitespace().any(|s| {
            matches!(
                s,
                "not"
                    | "no"
                    | "never"
                    | "unless"
                    | "except"
                    | "excluding"
                    | "buy"
                    | "pay"
                    | "send"
                    | "transfer"
                    | "remind"
                    | "schedule"
            )
        })
    {
        return None;
    }
    let tokens: Vec<_> = facts.split_whitespace().collect();
    if let Some((lhs, rhs)) = facts
        .strip_prefix("split ")
        .or_else(|| facts.strip_prefix("divide "))
        .and_then(|v| {
            v.split_once(" equally among ")
                .or_else(|| v.split_once(" equally between "))
        })
    {
        let (amount, goods) = lhs.split_once(' ')?;
        let (people, recipients) = rhs.split_once(' ')?;
        let (requested, who) = ask
            .strip_prefix("how many ")?
            .strip_suffix(" get")?
            .split_once(" does each ")?;
        if !subject(goods)
            || goods.contains(' ')
            || !subject(recipients)
            || recipients.contains(' ')
            || !same_unit(goods, requested)
            || !same_unit(recipients, who)
        {
            return None;
        }
        let total = decimal(amount)?;
        let count = decimal(people)?;
        if count <= 0 || count % SCALE != 0 || total < 0 {
            return None;
        }
        let n = total.checked_mul(SCALE)?;
        return (n % count == 0).then(|| fmt(n / count));
    }
    if let Some((a, b)) = facts.split_once(" each and ") {
        let (head, item) = a.split_once(" of ").or_else(|| a.split_once(" with "))?;
        let (base, unit) = head.rsplit_once(' ')?;
        let (subj, n) = base.rsplit_once(' ')?;
        let (mult, thing) = item.split_once(' ')?;
        let b = b
            .strip_prefix("gave away ")
            .or_else(|| b.strip_prefix("sold "))
            .or_else(|| b.strip_prefix("used "))
            .or_else(|| b.strip_prefix("lost "))?;
        let (k, other) = b.split_once(' ')?;
        if !subject(subj)
            || !subject(unit)
            || !subject(thing)
            || thing != other
            || !(ask == "how many remain"
                || ask == format!("how many {thing} are left")
                || ask == format!("how many {thing} remain"))
        {
            return None;
        }
        return Some(
            n.parse::<u64>()
                .ok()?
                .checked_mul(mult.parse().ok()?)?
                .checked_sub(k.parse().ok()?)?
                .to_string(),
        );
    }
    if let Some(key) = ask
        .strip_prefix("how many ")
        .filter(|k| !k.starts_with("dollars is "))
    {
        // Only look up a static list of holdings. No unparsed actions or owners.
        if key.split_whitespace().count() != 2 {
            return None;
        }
        let inventory = ["i have ", "we have ", "there are "]
            .into_iter()
            .find_map(|p| facts.strip_prefix(p))?;
        let mut found = None;
        for phrase in inventory.split(" and ") {
            let (n, unit) = phrase.split_once(' ')?;
            let n = decimal(n)?;
            if n < 0 || !subject(unit) || unit.split_whitespace().count() > 2 {
                return None;
            }
            if same_unit(unit, key) && found.replace(fmt(n)).is_some() {
                return None;
            }
        }
        return found;
    }
    if ask.starts_with("how many dollars is ") || ask.starts_with("what is ") {
        let amounts: Vec<_> = tokens.iter().filter(|x| x.starts_with('$')).collect();
        if amounts.len() != 1 {
            return None;
        }
        let (base, amount) = facts.rsplit_once(' ')?;
        if let Some(x) = ask
            .strip_suffix(" tip")
            .or_else(|| ask.strip_suffix(" tax"))
        {
            if !subject(base) || !base.ends_with(" is") {
                return None;
            }
            let request = x
                .strip_prefix("what is ")
                .or_else(|| x.strip_prefix("how many dollars is "))?;
            let (target, rate) = request.rsplit_once(' ').unwrap_or(("", request));
            let n = amount.strip_prefix('$')?;
            let part = portion(n, rate)?;
            let value = decimal(n)?;
            if value < 0 || part < 0 {
                return None;
            }
            return match target {
                "" | "a" | "the" => Some(fmt(part)),
                "the total with" | "the total after" | "the total including" => {
                    Some(fmt(value + part))
                }
                _ => None,
            };
        }
        if let Some(head) = facts.strip_suffix(" off") {
            if !matches!(
                ask,
                "what is the discounted price in dollars"
                    | "what is the sale price"
                    | "what is the final price"
                    | "what is the price after discount"
            ) {
                return None;
            }
            let (desc, rate) = head.rsplit_once(" is ")?;
            let n = money(amounts[0])?;
            if !subject(desc.replace(*amounts[0], "").trim()) {
                return None;
            }
            let v = decimal(n)?;
            let p = portion(n, rate)?;
            return (v >= p && p >= 0).then(|| fmt(v - p));
        }
        for (verb, sign) in [
            (" rises by ", 1),
            (" increases by ", 1),
            (" falls by ", -1),
            (" decreases by ", -1),
        ] {
            if let Some((title, rest)) = facts.split_once(verb) {
                let (rate, val) = rest.split_once(" from ")?;
                let item = ask
                    .strip_prefix("what is the new ")?
                    .trim_end_matches(" in dollars");
                if !subject(title) || !(title == item || title.ends_with(&format!(" {item}"))) {
                    return None;
                }
                let n = money(val)?;
                let change = portion(n, rate)?;
                let value = decimal(n)? + sign * change;
                return (value >= 0 && change >= 0).then(|| fmt(value));
            }
        }
    }
    None
}
fn clock_story(body: &str) -> Option<String> {
    let l = body.to_ascii_lowercase();
    let (facts, ask) = l.split_once(". ")?;
    if facts.split_whitespace().any(|v| {
        matches!(
            v,
            "not" | "or" | "never" | "cancel" | "send" | "remind" | "schedule"
        )
    }) || ask.contains(['.', ';'])
    {
        return None;
    }
    if let Some((head, span)) = facts.split_once(" from ") {
        if !subject(head)
            || !matches!(
                ask,
                "how many minutes elapsed"
                    | "how many minutes passed"
                    | "how many minutes is that"
                    | "how many minutes does it last"
                    | "how many minutes long is it"
            )
        {
            return None;
        }
        return interval(&format!(
            "minutes from {}",
            span.trim_end_matches(" on the same day")
        ));
    }
    let tokens = facts.split_whitespace().collect::<Vec<_>>();
    let idx = tokens.iter().position(|s| s.contains(':'))?;
    let start = minutes(tokens[idx])?;
    let question = [
        "when does ",
        "when will ",
        "what time does ",
        "what time will ",
    ]
    .into_iter()
    .find_map(|p| ask.strip_prefix(p))?;
    let (who, verb) = question.rsplit_once(' ')?;
    let binds = |head: &[&str]| {
        let Some((_, name)) = head.split_last() else {
            return false;
        };
        let name = name.join(" ");
        let bare = name
            .strip_prefix("a ")
            .or_else(|| name.strip_prefix("an "))
            .or_else(|| name.strip_prefix("the "))
            .unwrap_or(&name);
        subject(&name) && (who == "it" || who.strip_prefix("the ").unwrap_or(who) == bare)
    };
    let value = if let [head @ .., "at", _, "and", "lasts" | "takes" | "runs", n, unit] =
        tokens.as_slice()
    {
        if head.is_empty()
            || !matches!(head.last()?, &"starts" | &"begins" | &"opens")
            || !binds(head)
            || !(matches!(verb, "end" | "finish")
                || verb == "close" && head.last() == Some(&"opens"))
        {
            return None;
        }
        start + duration(&format!("{n} {unit}"))?
    } else if let [head @ .., n, "minutes", "before", "a" | "an"] = &tokens[..idx] {
        let tail = &tokens[idx + 1..];
        if !binds(head)
            || who == "it"
            || !subject(&tail.join(" "))
            || !matches!(verb, "close" | "start" | "open" | "end")
            || head.last()?.strip_suffix('s')? != verb
        {
            return None;
        }
        start - duration(&format!("{n} minutes"))?
    } else {
        return None;
    };
    let v = value.rem_euclid(1440);
    Some(format!("{:02}:{:02}", v / 60, v % 60))
}
fn heading(q: &str, first: &str) -> Option<String> {
    if first.is_empty()
        || first.len() > 200
        || !q.contains("heading")
        || ![
            "format ",
            "turn ",
            "change ",
            "make ",
            "convert ",
            "uppercase ",
            "lowercase ",
        ]
        .iter()
        .any(|a| q.starts_with(a))
        || q.contains(" and then ")
        || q.contains([';', '?', '!'])
    {
        return None;
    }
    let words: Vec<_> = q.split_whitespace().collect();
    if words.iter().any(|w| {
        !matches!(
            w.trim_matches(','),
            "change"
                | "format"
                | "make"
                | "the"
                | "of"
                | "first"
                | "line"
                | "turn"
                | "convert"
                | "a"
                | "an"
                | "into"
                | "as"
                | "to"
                | "document"
                | "document's"
                | "heading"
                | "this"
                | "below"
                | "markdown"
                | "by"
                | "adding"
                | "using"
                | "its"
                | "prefix"
                | "level-one"
                | "level-two"
                | "level-three"
                | "#"
                | "##"
                | "###"
                | "and"
                | "one"
                | "space"
                | "single"
                | "spacing"
                | "markers"
                | "uppercase"
                | "lowercase"
                | "keeping"
                | "preserving"
        )
    }) {
        return None;
    }
    if first.starts_with('#') {
        return match (q.contains("lowercase"), q.contains("uppercase")) {
            (true, false) => Some(first.to_lowercase()),
            (false, true) => Some(first.to_uppercase()),
            _ => None,
        };
    }
    if !q.contains("first line") || !q.contains("markdown") {
        return None;
    }
    let candidates: Vec<_> = [
        ("level-one", "#"),
        ("level-two", "##"),
        ("level-three", "###"),
    ]
    .into_iter()
    .filter(|(key, marker)| words.contains(key) || words.contains(marker))
    .collect();
    let title = match (words.contains(&"uppercase"), words.contains(&"lowercase")) {
        (true, true) => return None,
        (true, false) => first.to_uppercase(),
        (false, true) => first.to_lowercase(),
        _ => first.to_owned(),
    };
    (candidates.len() == 1).then(|| format!("{} {title}", candidates[0].1))
}
