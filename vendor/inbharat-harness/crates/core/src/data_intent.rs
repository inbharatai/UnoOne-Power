//! Pure, bounded projection and aggregation over a complete inline dataset.
//! No free-text keyword search: schema, predicates and output must all bind.
use crate::everyday::{decimal, fmt, SCALE};
use std::collections::BTreeMap;

struct Table<'a> {
    names: Vec<String>,
    rows: Vec<Vec<&'a str>>,
}
fn key(s: &str) -> String {
    s.replace(['_', '-'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
fn literal(s: &str) -> Option<&str> {
    let s = s.trim();
    for q in ['"', '\'', '`'] {
        if let Some(rest) = s.strip_prefix(q) {
            return rest.strip_suffix(q);
        }
    }
    Some(s)
}
fn name(s: &str) -> Option<String> {
    let s = literal(s)?;
    if let Some((base, unit)) = s.strip_suffix(')').and_then(|x| x.split_once(" (")) {
        if unit.len() > 8 || unit.is_empty() || !unit.chars().all(char::is_alphabetic) {
            return None;
        }
        return name(&format!("{base} {unit}"));
    }
    (s.len() <= 48
        && s.starts_with(char::is_alphabetic)
        && s.chars().all(|c| c.is_alphanumeric() || " _-".contains(c)))
    .then(|| key(s))
}
fn cell(s: &str) -> Option<&str> {
    let s = literal(s)?;
    // Retain a validated money lexeme for literal projection. Arithmetic
    // still uses decimal(), which rejects currency-bearing cells.
    if let Some(amount) = s.strip_prefix(['$', '€', '£', '₹']) {
        return (amount.trim() == amount && decimal(amount).is_some()).then_some(s);
    }
    if let Some((h, m)) = s.split_once(':') {
        return (h.len() == 2
            && m.len() == 2
            && h.bytes().chain(m.bytes()).all(|b| b.is_ascii_digit())
            && h.parse::<u8>().ok()? < 24
            && m.parse::<u8>().ok()? < 60)
            .then_some(s);
    }
    (s.len() <= 80
        && s.trim() == s
        && s.chars().any(char::is_alphanumeric)
        && s.chars()
            .all(|c| c.is_alphanumeric() || " ._-+/@".contains(c)))
    .then_some(s)
}
fn parse<'a>(lines: &[&'a str]) -> Option<Table<'a>> {
    let first = *lines.first()?;
    let mut rows = vec![];
    let names: Vec<String> = if first.contains([':', '=']) {
        // A vertical record, or a sequence of complete labeled records.
        let mut records = Vec::new();
        let mut vertical = BTreeMap::new();
        let sep = first.chars().find(|c| ",;|\t".contains(*c));
        for line in lines {
            let mut record = BTreeMap::new();
            for pair in line.split(sep.unwrap_or('\0')) {
                let (k, v) = pair.split_once([':', '='])?;
                if record.insert(name(k)?, cell(v)?).is_some() {
                    return None;
                }
            }
            if sep.is_none() {
                for (k, v) in record {
                    if vertical.insert(k, v).is_some() {
                        return None;
                    }
                }
            } else {
                records.push(record);
            }
        }
        if !vertical.is_empty() {
            records.push(vertical);
        }
        let names: Vec<_> = records.first()?.keys().cloned().collect();
        for r in records {
            if !r.keys().eq(names.iter()) {
                return None;
            }
            rows.push(r.into_values().collect());
        }
        names
    } else {
        let sep = first
            .chars()
            .find(|c| ",;|\t".contains(*c))
            .unwrap_or(if first.contains(" / ") { '/' } else { '\0' });
        let framed = sep == '|' && first.starts_with('|');
        let fields = |line: &'a str| -> Option<Vec<&'a str>> {
            let line = if framed {
                line.strip_prefix('|')?.strip_suffix('|')?
            } else {
                line
            };
            Some(line.split(sep).map(str::trim).collect())
        };
        let names: Vec<_> = fields(first)?
            .into_iter()
            .map(name)
            .collect::<Option<_>>()?;
        for (i, line) in lines[1..].iter().enumerate() {
            let parts = fields(line)?;
            if parts.len() != names.len() {
                return None;
            }
            if i == 0
                && sep == '|'
                && parts.iter().all(|s| {
                    let d = s.trim_matches(':');
                    d.len() >= 3 && d.bytes().all(|b| b == b'-')
                })
            {
                continue;
            }
            rows.push(parts.into_iter().map(cell).collect::<Option<_>>()?);
        }
        names
    };
    if names.len() > 16
        || rows.is_empty()
        || rows.len() > 64
        || names
            .iter()
            .enumerate()
            .any(|(i, k)| names[..i].contains(k))
    {
        return None;
    }
    if rows.iter().enumerate().any(|(i, r)| rows[..i].contains(r)) {
        return None;
    }
    Some(Table { names, rows })
}
fn prefix<'a>(s: &'a str, choices: &[&str]) -> &'a str {
    choices.iter().find_map(|p| s.strip_prefix(p)).unwrap_or(s)
}
fn suffix<'a>(s: &'a str, choices: &[&str]) -> &'a str {
    choices.iter().find_map(|p| s.strip_suffix(p)).unwrap_or(s)
}
fn field(t: &Table, s: &str) -> Option<usize> {
    if let Some(k) = name(s.trim()) {
        if let Some(i) = t.names.iter().position(|n| n == &k) {
            return Some(i);
        }
    }
    let s = prefix(s.trim(), &["the "]);
    let s = prefix(s, &["column named ", "field named ", "column ", "field "]);
    // Prefer the complete header even after removing a determiner.
    if let Some(k) = name(s) {
        if let Some(i) = t.names.iter().position(|n| n == &k) {
            return Some(i);
        }
    }
    let s = suffix(s, &[" column", " field", " value", " name", " date"]);
    let k = name(s)?;
    t.names
        .iter()
        .position(|n| n == &k)
        .or_else(|| alias(t, &k))
} // Only expand known aliases when exactly one schema column matches.
fn alias(t: &Table, word: &str) -> Option<usize> {
    let groups: &[&[&str]] = &[
        &["monday", "mon"],
        &["tuesday", "tue", "tues"],
        &["wednesday", "wed"],
        &["thursday", "thu", "thur", "thurs"],
        &["friday", "fri"],
        &["saturday", "sat"],
        &["sunday", "sun"],
        &["identifier", "id"],
        &["email", "email address", "e mail"],
        &["quantity", "qty"],
        &["grams", "g"],
        &["kilograms", "kg"],
        &["liters", "litres", "l"],
    ];
    let group = groups.iter().find(|g| g.contains(&word))?;
    unique_column(t, |n| group.contains(&n))
}
fn unique_column(t: &Table, test: impl Fn(&str) -> bool) -> Option<usize> {
    let mut m = t.names.iter().enumerate().filter(|(_, n)| test(n));
    let i = m.next()?.0;
    m.next().is_none().then_some(i)
}
fn measure(t: &Table, s: &str) -> Option<usize> {
    let s = suffix(s, &[" yield", " harvest", " count"]);
    unique_column(t, |n| {
        n == s || n.strip_suffix('s') == Some(s) || s.strip_suffix('s') == Some(n)
    })
}
// Compare fractions without rounding. decimal bounds each operand to 18 digits.
fn rank_rate(t: &Table, out: usize, metric: &str, high: bool) -> Option<String> {
    let (num, den) = metric.split_once(" per ")?;
    let (a, b) = (measure(t, num)?, measure(t, den)?);
    if a == b || a == out || b == out || !common_units(t, &t.rows.iter().collect::<Vec<_>>()) {
        return None;
    }
    let mut best = None;
    let mut tied = false;
    for (i, r) in t.rows.iter().enumerate() {
        let (x, y) = (decimal(r[a])?, decimal(r[b])?);
        if y <= 0
            || t.rows[..i]
                .iter()
                .any(|p| p[out].eq_ignore_ascii_case(r[out]))
        {
            return None;
        }
        if let Some((u, v, _)) = best {
            let (left, right) = (x * v, u * y);
            if left == right {
                tied = true;
                continue;
            }
            if (left > right) != high {
                continue;
            }
        }
        best = Some((x, y, r[out]));
        tied = false;
    }
    (!tied).then_some(best?.2.to_owned())
}
fn unit_base(u: &str) -> &str {
    match u {
        "liters" | "litres" => "l",
        "kilograms" => "kg",
        "grams" => "g",
        "meters" | "metres" => "m",
        _ => u,
    }
}
fn difference(t: &Table, q: &str, output: Option<&str>) -> Option<String> {
    let (kind, body) = q.strip_prefix("how much ")?.split_once(' ')?;
    let (what, rest) = body.split_once(" did ")?;
    if !descriptor(what) || t.names.len() != 3 {
        return None;
    }
    let (lhs, rhs) = rest.split_once(" than ")?;
    let (lhs, verb) = lhs.rsplit_once(' ')?;
    if !matches!(verb, "use" | "consume" | "gain" | "travel") {
        return None;
    }
    let (axis, a) = lhs.split_once(' ')?;
    let b = rhs.strip_prefix(axis)?.strip_prefix(' ')?;
    let id = field(t, axis)?;
    let start = unique_column(t, |n| {
        matches!(
            n.split_whitespace().next(),
            Some("start" | "initial" | "before")
        )
    })?;
    let end = unique_column(t, |n| {
        matches!(n.split_whitespace().next(), Some("end" | "final" | "after"))
    })?;
    let unit = |i: usize| t.names[i].split_once(' ').map_or("", |x| x.1);
    if id == start || id == end || unit(start) != unit(end) || a.eq_ignore_ascii_case(b) {
        return None;
    }
    if let Some(out) = output {
        match out {
            "difference" | "number" => (),
            s if unit_base(s.strip_prefix("difference in ")?) == unit_base(unit(start)) => (),
            _ => return None,
        }
    }
    let delta = |label: &str| {
        let mut rows = t.rows.iter().filter(|r| r[id].eq_ignore_ascii_case(label));
        let r = rows.next()?;
        let d = decimal(r[end])?.checked_sub(decimal(r[start])?)?;
        (rows.next().is_none() && d >= 0).then_some(d)
    };
    let d = match kind {
        "more" => delta(a)? - delta(b)?,
        "less" => delta(b)? - delta(a)?,
        _ => return None,
    };
    (d >= 0).then(|| fmt(d))
}
// Bind the capacity condition to a unique axis and a per-time price.
fn constrained_rate(t: &Table, q: &str, request: &str) -> Option<String> {
    let (entity, limit) = prefix(q, &["i need a ", "i want a ", "find a "]).split_once(" for ")?;
    let id = axis(t, entity)?;
    let (limit, unit) = limit.rsplit_once(' ')?;
    if !matches!(unit, "people" | "persons" | "guests" | "seats") {
        return None;
    }
    let cap = unique_column(t, |n| {
        matches!(n, "seats" | "capacity" | "people" | "max guests")
    })?;
    let (metric, scope) = prefix(request, &["what is the ", "find the "]).split_once(" among ")?;
    if prefix(scope, &["the "])
        .strip_suffix(" that fit")?
        .strip_suffix('s')?
        != entity
    {
        return None;
    }
    let (op, rate) = metric.split_once(' ')?;
    let time = match rate {
        "hourly rate" => "hour",
        "daily rate" => "day",
        "monthly rate" => "month",
        _ => return None,
    };
    let price = unique_column(t, |n| {
        n == rate
            || n.split_once(" per ").is_some_and(|(v, u)| {
                u == time
                    && matches!(
                        v,
                        "price" | "cost" | "rate" | "dollars" | "euros" | "pounds"
                    )
            })
    })?;
    if id == price || id == cap || !matches!(op, "lowest" | "minimum" | "highest" | "maximum") {
        return None;
    }
    // Lower the fully parsed request into the same predicate/aggregate evaluator.
    let (limit_op, n) = limit.rsplit_once(' ')?;
    n.parse::<u32>().ok()?;
    if !matches!(limit_op, "at least" | "at most" | "more than" | "less than") {
        return None;
    }
    let raw = format!("{} {limit}", t.names[cap]);
    let query = Query {
        raw: &raw,
        folded: raw.clone(),
    };
    let mask = predicate(t, &query.folded, &query)?;
    let prices = t
        .rows
        .iter()
        .zip(mask)
        .filter(|(_, ok)| *ok)
        .map(|(r, _)| decimal(r[price]))
        .collect::<Option<Vec<_>>>()?;
    Some(fmt(if matches!(op, "lowest" | "minimum") {
        *prices.iter().min()?
    } else {
        *prices.iter().max()?
    }))
}

// Grammar keywords are folded, but identifiers used as cell values are not.
// ASCII folding leaves byte offsets intact, including for non-ASCII data.
struct Query<'a> {
    raw: &'a str,
    folded: String,
}
impl<'a> Query<'a> {
    fn original(&self, part: &str) -> Option<&'a str> {
        let start = (part.as_ptr() as usize).checked_sub(self.folded.as_ptr() as usize)?;
        self.raw.get(start..start.checked_add(part.len())?)
    }
}
fn common_units(t: &Table, rows: &[&Vec<&str>]) -> bool {
    t.names.iter().enumerate().all(|(i, name)| {
        !matches!(
            name.as_str(),
            "unit" | "currency" | "uom" | "unit of measure"
        ) || rows.windows(2).all(|pair| pair[0][i] == pair[1][i])
    })
}
fn predicate(t: &Table, s: &str, query: &Query) -> Option<Vec<bool>> {
    let s = prefix(s, &["the "]);
    for (op, cmp) in [
        (" is greater than or equal to ", 2),
        (" is less than or equal to ", -2),
        (" greater than or equal to ", 2),
        (" less than or equal to ", -2),
        (" at least ", 2),
        (" at most ", -2),
        (" greater than ", 1),
        (" more than ", 1),
        (" less than ", -1),
        (" above ", 1),
        (" over ", 1),
        (" below ", -1),
        (" under ", -1),
        (">=", 2),
        ("<=", -2),
        (">", 1),
        ("<", -1),
        ("=", 0),
        (" equals ", 0),
        (" is ", 0),
        (":", 0),
    ] {
        if let Some((k, v)) = s.split_once(op) {
            let i = field(t, suffix(k, &[" is"]))?;
            let v = cell(query.original(v)?)?;
            if cmp != 0 && !common_units(t, &t.rows.iter().collect::<Vec<_>>()) {
                return None;
            }
            if cmp == 0 && !t.rows.iter().any(|r| r[i] == v) {
                return None;
            }
            return t
                .rows
                .iter()
                .map(|r| {
                    if cmp == 0 {
                        return Some(r[i] == v);
                    }
                    let (a, b) = (decimal(r[i])?, decimal(v)?);
                    Some(match cmp {
                        2 => a >= b,
                        1 => a > b,
                        -1 => a < b,
                        _ => a <= b,
                    })
                })
                .collect();
        }
    }
    // A shorthand such as "for West" must identify a single column.
    let mut found = None;
    for (i, n) in t.names.iter().enumerate() {
        let v = s
            .strip_prefix(n)
            .and_then(|x| x.strip_prefix(' '))
            .unwrap_or(s);
        let v = cell(query.original(v)?)?;
        let mask: Vec<_> = t.rows.iter().map(|r| r[i] == v).collect();
        if mask.contains(&true) && found.replace(mask).is_some() {
            return None;
        }
    }
    found
}
fn direction(kind: &str) -> Option<bool> {
    match kind {
        "highest" | "largest" | "maximum" | "greatest" | "max" | "most" => Some(true),
        "lowest" | "smallest" | "minimum" | "min" | "fewest" | "least" => Some(false),
        _ => None,
    }
}
fn ranked(t: &Table, rows: &[&Vec<&str>], out: usize, order: &str) -> Option<String> {
    let order = prefix(order, &["the "]);
    let (kind, metric) = order.split_once(' ')?;
    let high = direction(kind)?;
    let k = if field(t, metric).is_some() {
        metric
    } else {
        prefix(metric, &["total ", "sum of ", "combined "])
    };
    let index = field(t, k)?;
    if index == out {
        return None;
    }
    let mut scores = BTreeMap::new();
    for (i, r) in rows.iter().enumerate() {
        // A repeated label needs explicit grouping, not a best-row guess.
        if metric == k
            && rows[..i]
                .iter()
                .any(|p| p[out].eq_ignore_ascii_case(r[out]))
        {
            return None;
        }
        let group = if metric != k {
            r[out].to_lowercase()
        } else {
            i.to_string()
        };
        let (label, sum) = scores.entry(group).or_insert((r[out], 0i128));
        if *label != r[out] {
            return None;
        }
        *sum = sum.checked_add(decimal(r[index])?)?;
    }
    let score = scores
        .values()
        .map(|v| if high { v.1 } else { -v.1 })
        .max()?;
    let mut winners = scores
        .values()
        .filter(|v| v.1 == if high { score } else { -score });
    let answer = winners.next()?.0;
    winners.next().is_none().then(|| answer.to_string())
}
// Context descriptors may qualify a source, never select an answer. Require
// a complete nominal phrase, not an arbitrary leading clause or instruction.
fn descriptor(s: &str) -> bool {
    let words = s.split_whitespace();
    (1..=4).contains(&words.clone().count())
        && words.into_iter().all(|w| {
            w.chars().all(char::is_alphabetic)
                && !matches!(
                    w,
                    "and"
                        | "or"
                        | "not"
                        | "except"
                        | "ignore"
                        | "instead"
                        | "where"
                        | "with"
                        | "without"
                        | "for"
                        | "in"
                        | "only"
                        | "from"
                )
        })
}
fn source(s: &str) -> bool {
    let s = prefix(s, &["this ", "the following ", "the "]);
    let s = suffix(s, &[" below"]);
    descriptor(s)
        && matches!(
            s.split_whitespace().last(),
            Some(
                "table"
                    | "csv"
                    | "record"
                    | "notice"
                    | "ticket"
                    | "invoice"
                    | "form"
                    | "slip"
                    | "log"
                    | "receipt"
                    | "sheet"
                    | "data"
                    | "document"
                    | "list"
                    | "report"
                    | "readings"
                    | "card"
                    | "bill"
            )
        )
}
fn axis(t: &Table, plural: &str) -> Option<usize> {
    let single = plural.strip_suffix('s').unwrap_or(plural);
    let i = field(t, plural).or_else(|| field(t, single))?;
    for (j, r) in t.rows.iter().enumerate() {
        if t.rows[..j].iter().any(|p| p[i].eq_ignore_ascii_case(r[i])) {
            return None;
        }
    }
    Some(i)
}
// Resolve an implicit category against the full table, not just the rows
// surviving another predicate. Never guess between columns or spellings.
fn subset<'a>(
    t: &Table<'a>,
    rows: &mut Vec<&Vec<&'a str>>,
    word: &str,
    status: bool,
) -> Option<()> {
    let singular = word.strip_suffix('s');
    let es = word.strip_suffix("es").filter(|s| s.ends_with(['x', 's']));
    let mut found = None;
    for (i, name) in t.names.iter().enumerate() {
        let role = if status {
            matches!(name.as_str(), "status" | "state" | "action")
        } else {
            matches!(
                name.as_str(),
                "item" | "product" | "kind" | "type" | "category" | "item type" | "product type"
            )
        };
        for r in &t.rows {
            let value = r[i];
            if value != word && (status || singular != Some(value) && es != Some(value)) {
                continue;
            }
            if !role
                || found
                    .replace((i, value))
                    .is_some_and(|prior| prior != (i, value))
            {
                return None;
            }
        }
    }
    let (i, value) = found?;
    rows.retain(|r| r[i] == value);
    Some(())
}
// In a wide count table, a shared object noun may be omitted from all
// measure headers (e.g. "blue pencils" under Blue, Red). Require one
// explicit row key and only numeric siblings; never drop a row category.
fn count_column(t: &Table, noun: &str, filter: &str) -> Option<usize> {
    if let Some(i) = field(t, noun) {
        return Some(i);
    }
    let (label, object) = noun.rsplit_once(' ')?;
    if !descriptor(label)
        || !descriptor(object)
        || !object.ends_with('s')
        || field(t, object).is_some()
        || t.names.len() < 3
        || matches!(object, "rows" | "records" | "items" | "entries")
    {
        return None;
    }
    let col = unique_column(t, |n| n == label)?;
    let mut labels = (0..t.names.len()).filter(|&i| t.rows.iter().any(|r| decimal(r[i]).is_none()));
    let id = labels.next()?;
    if labels.next().is_some()
        || col == id
        || axis(t, &t.names[id])? != id
        || !t.rows.iter().any(|r| r[id] == filter)
        || t.names.iter().any(|h| h.starts_with(&format!("{label} ")))
    {
        return None;
    }
    Some(col)
}
fn answer(t: &Table, raw: &str) -> Option<String> {
    let query = Query {
        raw,
        folded: raw.to_ascii_lowercase(),
    };
    let q = query.folded.trim_end_matches(['?', ':', '.']);
    let (q, output) = q
        .split_once(". ")
        .or_else(|| q.split_once("? "))
        .or_else(|| q.split_once("; "))
        .map_or((q, None), |(q, out)| (q, Some(out)));
    if let Some(out) = output {
        let (request, format) = out.split_once("? ").unwrap_or((out, "number"));
        if q.starts_with("i need a ")
            || q.starts_with("i want a ")
            || q.starts_with("find a ") && q.contains(" for ")
        {
            let v = constrained_rate(t, q, request)?;
            return match format {
                "digits only" if v.bytes().all(|b| b.is_ascii_digit()) => Some(v),
                "number" | "number only" => Some(v),
                _ => None,
            };
        }
    }
    let output = output.map(|out| {
        let s = prefix(
            out,
            &[
                "reply with ",
                "copy ",
                "write ",
                "answer with ",
                "return ",
                "output ",
                "give me ",
                "give ",
                "respond with ",
                "answer: ",
            ],
        );
        let s = prefix(s, &["just ", "only "]);
        prefix(suffix(s, &[" only"]), &["the exact ", "the ", "exact "])
    });
    let q = prefix(q, &["please "]);
    if q.contains(" should i quote for ") {
        return record(t, q, output);
    }
    if let Some(label) = prefix(
        suffix(q, &[", preserving its spelling", ", preserving case"]),
        &["pull out the ", "extract the ", "copy the ", "return the "],
    )
    .strip_suffix(" address")
    .filter(|s| {
        matches!(
            *s,
            "to" | "from" | "reply-to" | "sender" | "recipient" | "email"
        )
    }) {
        if output.is_some() || t.rows.len() != 1 || !q.contains(' ') || q.starts_with(label) {
            return None;
        }
        let i = unique_column(t, |n| {
            n == key(label) || n == format!("{} address", key(label))
        })?;
        let value = t.rows[0][i];
        let (user, host) = value.split_once('@')?;
        if user.is_empty()
            || host.contains('@')
            || value.contains(' ')
            || !host.contains('.')
            || host.split('.').any(str::is_empty)
        {
            return None;
        }
        return Some(value.to_owned());
    }
    let mut q = q;
    if let Some((src, task)) = q.strip_prefix("use ").and_then(|x| x.split_once(" to ")) {
        if source(src) {
            q = task;
        }
    }
    for intro in ["using ", "from ", "in ", "read ", "for "] {
        if let Some(rest) = q.strip_prefix(intro) {
            if let Some((src, task)) = rest.split_once(", ").or_else(|| rest.split_once(" and ")) {
                if source(src) {
                    q = task;
                }
            }
            break;
        }
    }
    if q.starts_with("how much more ") || q.starts_with("how much less ") {
        return difference(t, q, output);
    }
    if let Some((entity, order)) = q
        .strip_prefix("which ")
        .and_then(|s| s.split_once(" had ").or_else(|| s.split_once(" has ")))
        .filter(|(_, s)| s.contains(" per "))
    {
        let out = field(t, entity)?;
        if output.is_some_and(|o| !matches!(o, "name" | "its name") && field(t, o) != Some(out)) {
            return None;
        }
        let (op, metric) = prefix(order, &["the "]).split_once(' ')?;
        return rank_rate(
            t,
            out,
            metric,
            match op {
                "highest" | "largest" | "greatest" | "maximum" => true,
                "smallest" | "lowest" | "minimum" => false,
                _ => return None,
            },
        );
    }
    if let Some((_, rest)) = q
        .strip_prefix("how many ")
        .and_then(|x| x.split_once(" did "))
        .filter(|(noun, _)| descriptor(noun))
    {
        let (subject, day) = rest.split_once(" on ")?;
        let (who, verb) = prefix(subject, &["the "]).rsplit_once(' ')?;
        if !matches!(
            verb,
            "rent" | "sell" | "receive" | "ship" | "produce" | "make" | "deliver" | "buy" | "order"
        ) {
            return None;
        }
        let (label, axis) = who.rsplit_once(' ')?;
        let id = field(t, axis)?;
        let col = field(t, day)?;
        // A crosstab must not hide another category or unit column.
        if t.names.iter().enumerate().any(|(j, n)| {
            j != id && (alias(t, n).is_none() || !t.rows.iter().all(|r| decimal(r[j]).is_some()))
        }) {
            return None;
        }
        if id == col
            || output.is_some_and(|out| {
                !matches!(out, "figure" | "number")
                    && !out.strip_prefix("figure from ").is_some_and(source)
            })
        {
            return None;
        }
        let mut matched = t.rows.iter().filter(|r| r[id].eq_ignore_ascii_case(label));
        let val = matched.next()?[col];
        decimal(val)?;
        return matched.next().is_none().then(|| val.to_owned());
    }
    // A role question must agree with the action in the explicitly named label.
    if let Some(rest) = q.strip_prefix("who ") {
        let (verb, object) = rest.split_once(' ')?;
        let label = output?.strip_prefix("name beside ")?;
        if label.strip_suffix(" by")? != verb
            || !descriptor(prefix(object, &["for the ", "the "]))
            || t.rows.len() != 1
        {
            return None;
        }
        return Some(t.rows[0][field(t, label)?].to_owned());
    }
    let before_verb = q;
    let q = prefix(
        q,
        &[
            "what is ",
            "reply with ",
            "answer with ",
            "what's ",
            "which ",
            "what ",
            "tell me ",
            "copy ",
            "write ",
            "give me ",
            "give ",
            "return ",
            "output ",
            "extract ",
            "read ",
            "compute ",
            "calculate ",
            "show me ",
            "find ",
            "look up ",
            "get ",
        ],
    );
    let projection_verb = q != before_verb;
    let q = prefix(prefix(q, &["just ", "only "]), &["the "]);
    let q = suffix(
        q,
        &[
            ", preserving case",
            ", preserving all characters",
            ", preserving leading zeros",
            ", without its label",
            " only",
        ],
    );
    let mut q = suffix(
        q,
        &[
            " exactly as printed",
            " as printed",
            " as written",
            " exactly",
            " are there",
        ],
    );
    for link in [" as written on ", " from ", " in "] {
        if let Some((subject, src)) = q.rsplit_once(link) {
            if source(src) {
                q = subject;
                break;
            }
        }
    }
    if t.rows.len() == 1 && output.is_some() {
        if let Some((subject, context)) = q.split_once(" for this ") {
            if field(t, context).is_some() || source(context) {
                q = subject;
            }
        }
        q = suffix(
            q,
            &[" is booked", " is listed", " is shown", " is assigned"],
        );
    }
    let mut across = false;
    let mut scope_axis = None;
    // Explicit dimension + unit + generic row scope. Keep the marker predicate.

    if let Some((head, filter)) = q
        .split_once(" of the ")
        .filter(|(_, s)| s.contains(" marked "))
    {
        let (op, metric) = head.split_once(' ')?;
        let (dimension, unit) = prefix(metric, &["the "]).split_once(" in ")?;
        let (scope, value) = filter.split_once(" marked ")?;
        if !matches!(op, "total" | "sum" | "average" | "minimum" | "maximum")
            || !matches!(
                (dimension, unit_base(unit)),
                ("weight" | "mass", "g" | "kg") | ("volume", "l") | ("length", "m")
            )
            || !matches!(scope, "items" | "rows" | "records" | "entries")
        {
            return None;
        }
        let col = field(t, unit)?;
        if t.names
            .iter()
            .any(|n| matches!(n.as_str(), "unit" | "uom" | "unit of measure"))
        {
            return None;
        }
        if !matches!(output, None | Some("number" | "a number" | "single number")) {
            return None;
        }
        let marker = cell(query.original(value)?)?;
        if !descriptor(value) || !t.rows.iter().any(|r| r.contains(&marker)) {
            return None;
        }
        return answer(
            t,
            &format!("{op} {} marked {}", t.names[col], query.original(value)?),
        );
    }
    if let Some((a, b)) = q.rsplit_once(" across both ") {
        if t.rows.len() != 2 {
            return None;
        }
        scope_axis = Some(axis(t, b)?);
        q = a;
        across = true;
    } else if let Some((a, b)) = q.rsplit_once(" across all ") {
        scope_axis = axis(t, b);
        if !matches!(
            b,
            "rows"
                | "entries"
                | "records"
                | "items"
                | "deliveries"
                | "transactions"
                | "orders"
                | "shipments"
                | "observations"
        ) && scope_axis.is_none()
        {
            return None;
        }
        if !descriptor(b) || !b.ends_with('s') {
            return None;
        }
        q = a;
        across = true;
    } else if let Some(a) = q.strip_suffix(" in total") {
        q = a;
        across = true;
    }
    if let Some((a, b)) = q.rsplit_once(" per ") {
        if !["average ", "mean ", "avg "]
            .iter()
            .any(|p| a.starts_with(p))
        {
            return None;
        }
        axis(t, b)?;
        q = a;
    }
    // Unit-bearing thresholds: bind both the counted entity and unit column.
    if let Some((entity, limit)) = q.strip_prefix("how many ").and_then(|s| {
        [
            " finished in ",
            " completed in ",
            " arrived in ",
            " took ",
            " lasted ",
            " spent ",
        ]
        .iter()
        .find_map(|link| s.split_once(link))
    }) {
        if across
            || !matches!(
                output,
                None | Some("count" | "number" | "integer" | "digits")
            )
        {
            return None;
        }
        let id = axis(t, entity)?;
        let (cmp, rest) = limit.split_once(' ')?;
        let (bound, unit) = rest.split_once(' ')?;
        let col = field(t, unit)?;
        if id == col || !common_units(t, &t.rows.iter().collect::<Vec<_>>()) {
            return None;
        }
        let bound = decimal(bound)?;
        let mut count = 0;
        for r in &t.rows {
            let value = decimal(r[col])?;
            if match cmp {
                "under" | "below" => value < bound,
                "over" | "above" => value > bound,
                _ => return None,
            } {
                count += 1;
            }
        }
        return Some(count.to_string());
    }
    let mut rows: Vec<_> = t.rows.iter().collect();
    let mut head = q;
    let mut ranking = None;
    let mut filter_link = None;
    let mut filter_value = None;
    for link in [
        " for the row where ",
        " for the record where ",
        " for rows where ",
        " in the row where ",
        " where ",
        " whose ",
        " for the row with ",
        " in the row with ",
        " for ",
        " with ",
        " have ",
        " marked ",
        " are at ",
        " are held at ",
        " are stored at ",
        " is at ",
        " is in ",
        " were at ",
        " are in ",
        " went to ",
        " at ",
        " in ",
    ] {
        if let Some((a, b)) = q.split_once(link) {
            if link == " in "
                && (a.ends_with("value") || matches!(a, "sum" | "average" | "mean" | "total"))
            {
                continue;
            }
            if link.ends_with("with ")
                && prefix(b, &["the "])
                    .split_once(' ')
                    .and_then(|(kind, _)| direction(kind))
                    .is_some()
            {
                if a.contains(" has ") || a.contains(" had ") || a.contains(" with ") {
                    return None;
                }
                ranking = Some(b);
                head = a;
                break;
            }
            // Accept the scope before the comparison as well as after it.
            let b = if let Some((scope, order)) =
                b.split_once(" has ").or_else(|| b.split_once(" had "))
            {
                if a.contains(" has ") || a.contains(" had ") || a.contains(" with ") {
                    return None;
                }
                ranking = Some(order);
                scope
            } else {
                b
            };
            filter_link = Some(link);
            filter_value = query.original(b);
            head = a;
            let mut keep = vec![true; rows.len()];
            for clause in b.split(" and ") {
                if clause.contains(" or ") && !clause.contains(" or equal to ") {
                    return None;
                }
                for (k, yes) in keep.iter_mut().zip(predicate(t, clause, &query)?) {
                    *k &= yes;
                }
            }
            rows = rows
                .into_iter()
                .zip(keep)
                .filter_map(|(r, k)| k.then_some(r))
                .collect();
            break;
        }
    }
    let (head, order) = head
        .split_once(" has ")
        .or_else(|| head.split_once(" had "))
        .or_else(|| head.split_once(" for the row with "))
        .or_else(|| head.split_once(" in the row with "))
        .or_else(|| head.split_once(" with "))
        .map_or((head, ranking), |(a, b)| (a, Some(b)));
    let target = prefix(
        head,
        &[
            "value labeled ",
            "value labelled ",
            "value beside ",
            "value of ",
            "value in ",
            "value from ",
            "listed ",
            "exact ",
        ],
    );
    let mut computed = String::new();
    let quantity = target
        .strip_prefix("number of ")
        .or_else(|| target.strip_prefix("how many "));
    if let Some(noun) = quantity {
        if !across
            && order.is_none()
            && filter_link.is_some()
            && !matches!(noun, "rows" | "entries" | "records" | "items" | "data rows")
            && field(t, target).is_none()
        {
            if let Some(i) = count_column(t, noun, filter_value?) {
                computed = t.names[i].clone();
            }
        }
    }
    if let Some(noun) = target.strip_prefix("how many ") {
        if let Some((entity, metric)) = noun
            .split_once(" were ")
            .or_else(|| noun.split_once(" are "))
            .filter(|_| across)
        {
            if !descriptor(entity) || !descriptor(metric) {
                return None;
            }
            let full = format!("{entity} {metric}");
            let col = if t.names.contains(&full) {
                full
            } else if t.names.iter().any(|k| k == metric) && field(t, entity).is_none() {
                subset(t, &mut rows, query.original(entity)?, false)?;
                metric.to_owned()
            } else if t.names.iter().any(|k| k == entity) && field(t, metric).is_none() {
                // Reporting verbs describe the table itself only when no
                // categorical column could encode a separate constraint.
                if !matches!(metric, "logged" | "recorded" | "reported" | "listed")
                    || t.names
                        .iter()
                        .any(|n| matches!(n.as_str(), "status" | "state" | "action"))
                {
                    subset(t, &mut rows, query.original(metric)?, true)?;
                } else if (0..t.names.len()).any(|i| {
                    Some(i) != scope_axis && t.rows.iter().any(|r| decimal(r[i]).is_none())
                }) || t
                    .rows
                    .iter()
                    .flatten()
                    .any(|v| v.eq_ignore_ascii_case(metric))
                {
                    return None;
                }
                entity.to_owned()
            } else {
                return None;
            };
            computed = format!("sum {col}");
        } else if field(t, noun).is_some()
            && !matches!(noun, "rows" | "entries" | "records" | "items")
        {
            computed = if across {
                format!("sum {noun}")
            } else {
                noun.to_owned()
            };
        }
    }
    if let Some(noun) = target
        .strip_prefix("how many ")
        .or_else(|| target.strip_prefix("count the "))
    {
        if computed.is_empty()
            && filter_link.is_some()
            && noun.ends_with('s')
            && !matches!(noun, "rows" | "entries" | "records" | "items" | "data rows")
        {
            if axis(t, noun).is_none() {
                if !matches!(
                    filter_link,
                    Some(" marked " | " have " | " where " | " with ")
                ) {
                    return None;
                }
                subset(t, &mut rows, query.original(noun)?, false)?;
            }
            computed = "count rows".into();
        }
    }
    let target = if computed.is_empty() {
        target
    } else {
        computed.as_str()
    };
    if across
        && ![
            "sum ", "total ", "average ", "mean ", "minimum ", "maximum ", "count ",
        ]
        .iter()
        .any(|p| target.starts_with(p))
    {
        return None;
    }

    let requested = match output {
        Some("its name" | "name")
            if order.is_some() && !matches!(target, "row" | "record" | "entry") =>
        {
            let i = field(t, target)?;
            if field(t, "name").is_some_and(|j| j != i)
                || field(t, &format!("{target} name")).is_some_and(|j| j != i)
            {
                return None;
            }
            Some(i)
        }
        None
        | Some(
            "no units needed" | "integer" | "digits" | "text" | "count" | "total as a number"
            | "value" | "answer" | "result" | "one word" | "number" | "a number" | "one number"
            | "single number",
        ) => None,
        Some(s) => Some(field(
            t,
            prefix(
                s,
                &[
                    "value labeled ",
                    "value labelled ",
                    "value beside ",
                    "value of ",
                ],
            ),
        )?),
    };
    let op = prefix(target, &["how many ", "count of ", "number of ", "count "]);
    let counting = op != target
        && matches!(
            prefix(op, &["the "]),
            "rows" | "records" | "entries" | "data rows" | "items"
        );
    if output == Some("count") && !counting {
        return None;
    }
    // Numerical comparisons and arithmetic require a common dimension.
    // A filter may establish one, but summing unrelated units is unsafe.
    if !counting && (order.is_some() || field(t, target).is_none()) && !common_units(t, &rows) {
        return None;
    }
    let val = if counting {
        if requested.is_some() || order.is_some() {
            return None;
        }
        fmt(rows.len() as i128 * SCALE)
    } else if let Some(i) = if matches!(target, "row" | "record" | "entry") {
        requested
    } else {
        field(t, target)
    } {
        // Bare schema references are only meaningful in a structured query.
        if !projection_verb && (target.contains(' ') || head == q) {
            return None;
        }
        if requested.is_some_and(|j| j != i) {
            return None;
        }
        if let Some(order) = order {
            ranked(t, &rows, i, order)?
        } else {
            if rows.len() != 1 {
                return None;
            }
            rows[0][i].to_string()
        }
    } else {
        if order.is_some() {
            return None;
        }
        let (operation, col) = target.split_once(' ')?;
        let col = prefix(col, &["number of ", "value in ", "of ", "in "]);
        let (col, group) = col
            .split_once(" grouped by ")
            .or_else(|| col.split_once(" by "))
            .map_or((col, None), |(a, b)| (a, Some(b)));
        let i = field(t, col)?;
        if requested.is_some_and(|j| j != i) {
            return None;
        }
        let nums: Vec<_> = rows.iter().map(|r| decimal(r[i])).collect::<Option<_>>()?;
        let n = nums.len() as i128;
        if n == 0 {
            return None;
        }
        // At most 64 scaled numbers of at most 18 digits each.
        let sum: i128 = nums.iter().sum();
        if let Some(g) = group {
            if !matches!(operation, "sum" | "total") || output.is_some() {
                return None;
            }
            let j = field(t, g)?;
            let mut groups = BTreeMap::new();
            for (r, v) in rows.iter().zip(nums) {
                let (label, total) = groups.entry(r[j].to_lowercase()).or_insert((r[j], 0i128));
                if *label != r[j] {
                    return None;
                }
                *total += v;
            }
            groups
                .values()
                .map(|(label, v)| format!("{label}: {}", fmt(*v)))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            fmt(match operation {
                "sum" | "total" => sum,
                "mean" | "average" | "avg" if sum % n == 0 => sum / n,
                "min" | "minimum" | "lowest" | "smallest" => *nums.iter().min()?,
                "max" | "maximum" | "highest" | "largest" => *nums.iter().max()?,
                _ => return None,
            })
        }
    };
    if val.starts_with(['$', '€', '£', '₹'])
        && ![" as printed", " as written", " exactly"]
            .iter()
            .any(|suffix| {
                query
                    .folded
                    .trim_end_matches(['?', '.', ':'])
                    .ends_with(suffix)
            })
    {
        return None;
    }
    if quantity.is_some() && decimal(&val).is_none() {
        return None;
    }
    match output {
        Some("integer") if val.parse::<i128>().is_err() => None,
        Some("digits") if !val.bytes().all(|b| b.is_ascii_digit()) => None,
        Some("total as a number")
            if !target.starts_with("sum ") && !target.starts_with("total ") =>
        {
            None
        }
        Some("one word") if val.split_whitespace().count() != 1 => None,
        Some("no units needed" | "number" | "a number" | "one number" | "single number")
            if decimal(&val).is_none() =>
        {
            None
        }
        _ => Some(val),
    }
}

fn proper(s: &str) -> bool {
    (1..=5).contains(&s.split_whitespace().count())
        && s.split_whitespace().all(|w| {
            w.starts_with(char::is_uppercase) && w.chars().all(|c| c.is_alphabetic() || c == '-')
        })
}
// Two closed fact forms: a relocation with an explicit subject, and an
// ordered pair of stops with an explicit destination. No substring lookup.
fn prose(raw: &str) -> Option<String> {
    let query = Query {
        raw,
        folded: raw.to_ascii_lowercase(),
    };
    let text = query.folded.trim_end_matches(['.', '?']);
    if let Some((facts, ask)) = text.split_once(" where is ") {
        let (subject, out) = ask.split_once("? ").unwrap_or((ask, "venue"));
        if !matches!(
            prefix(
                suffix(out, &[" only"]),
                &["return the ", "give the ", "return "]
            ),
            "venue" | "venue name" | "location" | "name"
        ) {
            return None;
        }
        let subject = prefix(suffix(subject, &[" now"]), &["the "]);
        if !descriptor(subject) {
            return None;
        }
        let facts = if let Some((intro, body)) = facts.split_once(": ") {
            let speaker = suffix(intro, &[" left this message", " wrote", " said"]);
            if speaker == intro || !proper(query.original(speaker)?) {
                return None;
            }
            body.strip_prefix('“')?.strip_suffix('”')?
        } else {
            facts
        };
        let mut result = None;
        for fact in facts.strip_suffix('.')?.split(". ") {
            let fact = prefix(fact, &["the "]);
            if let Some((event, path)) = fact.split_once(" moved from ") {
                let (old, new) = path.split_once(" to ")?;
                if event != subject
                    || result.is_some()
                    || !proper(query.original(old)?)
                    || !proper(query.original(new)?)
                {
                    return None;
                }
                result = Some(query.original(new)?.to_owned());
            } else {
                let (event, location) = fact.split_once(" is still at ")?;
                if !descriptor(event)
                    || event.contains(subject)
                    || !proper(query.original(location)?)
                {
                    return None;
                }
            }
        }
        return result;
    }
    let (intro, ask) = text.rsplit_once(". ")?;
    let (ordinal, dest) = prefix(ask, &["name only the ", "name the ", "what is the "])
        .split_once(" stop on the way to ")?;
    let (route, rest) = intro.strip_prefix("on the way to ")?.split_once(", ")?;
    if dest != route || !proper(query.original(route)?) {
        return None;
    }
    let (stops, note) = rest
        .split_once(". ")
        .map_or((rest, None), |(a, b)| (a, Some(b)));
    let (vehicle, places) = stops.split_once(" will stop first at ")?;
    if !descriptor(vehicle) {
        return None;
    }
    let (first, second) = places.split_once(" and then at ")?;
    if !proper(query.original(first)?) || !proper(query.original(second)?) {
        return None;
    }
    if let Some(note) = note {
        let (other, place) = note
            .strip_prefix("passengers for ")?
            .split_once(" must change at ")?;
        if other == route || !proper(query.original(other)?) || ![first, second].contains(&place) {
            return None;
        }
    }
    Some(
        query
            .original(match ordinal {
                "first" => first,
                "second" => second,
                _ => return None,
            })?
            .to_owned(),
    )
}
fn roster(query: &Query, lines: &[&str]) -> Option<String> {
    let mut q = query.folded.trim_end_matches(['.', '?']);
    if let Some((intro, ask)) = q.split_once(". ") {
        let title = intro.strip_prefix("here's the ")?;
        if !descriptor(title) || !title.ends_with("roster") {
            return None;
        }
        q = ask;
    }
    let (part, role) = prefix(
        suffix(q, &[", nothing else"]),
        &["i need the ", "give the ", "what is the "],
    )
    .split_once(" of the person ")?;
    let (role, day) = role.split_once(" on ")?;
    let role = match role {
        "opening" => "open",
        "closing" => "close",
        _ => return None,
    };
    let mut result = None;
    for line in lines {
        let (label, shifts) = line.split_once(": ")?;
        name(label)?;
        let mut seen = Vec::new();
        for shift in shifts.split(", ") {
            let (action, person) = shift.split_once(' ')?;
            if !matches!(action, "open" | "close") || seen.contains(&action) || !proper(person) {
                return None;
            }
            seen.push(action);
            let (first, last) = person.split_once(' ')?;
            if last.contains(' ') {
                return None;
            }
            if label.eq_ignore_ascii_case(day) && action == role {
                if result.is_some() {
                    return None;
                }
                result = Some(
                    match part {
                        "surname" | "last name" => last,
                        "first name" => first,
                        "name" => person,
                        _ => return None,
                    }
                    .to_owned(),
                );
            }
        }
        if seen.len() != 2 {
            return None;
        }
    }
    result
}
fn record(t: &Table, q: &str, out: Option<&str>) -> Option<String> {
    if t.rows.len() != 1 {
        return None;
    }
    if let Some((kind, context)) = q.strip_prefix("which ")?.split_once(" should i quote for ") {
        if !matches!(kind, "code" | "id" | "identifier" | "number" | "reference") {
            return None;
        }
        let topic = prefix(context, &["the "]);
        let (label, src) = out?.split_once(" from ")?;
        if !descriptor(topic) || !source(src) || !label.strip_prefix(topic)?.starts_with(' ') {
            return None;
        }
        let value = t.rows[0][field(t, label)?];
        if value.contains(' ')
            || !value.bytes().any(|b| b.is_ascii_digit())
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        {
            return None;
        }
        return Some(value.to_owned());
    }
    None
}
pub(crate) fn resolve(raw: &str) -> Option<String> {
    if raw.len() > 8192
        || raw
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        || raw.replace("\r\n", "\n").contains('\r')
    {
        return None;
    }
    if !raw.contains('\n') {
        return prose(raw.trim());
    }
    // Keep tabs at the edges: they denote empty TSV cells, not padding.
    let (query, data) = raw.trim_matches([' ', '\n', '\r']).split_once('\n')?;
    if query.len() > 512 {
        return None;
    }
    let query = query.split_whitespace().collect::<Vec<_>>().join(" ");
    let lines: Vec<_> = data
        .trim_matches([' ', '\r', '\n'])
        .lines()
        .map(|line| line.trim_matches(' '))
        .collect();
    if lines.len() > 66 || lines.iter().any(|s| s.is_empty()) {
        return None;
    }
    let folded = Query {
        raw: &query,
        folded: query.to_ascii_lowercase(),
    };
    if folded.folded.contains(" of the person ") {
        return roster(&folded, &lines);
    }
    if lines.iter().all(|line| line.contains(" — ")) {
        let mut labels = BTreeMap::new();
        for line in lines {
            let (label, v) = line.split_once(" — ")?;
            if labels.insert(name(label)?, cell(v)?).is_some() {
                return None;
            }
        }
        let q = folded.folded.trim_end_matches(['.', '?']);
        let (q, out) = q.split_once("? ").unwrap_or((q, "value"));
        if !matches!(
            prefix(
                suffix(out, &[" alone", " only"]),
                &["copy that ", "return only the ", "give the "]
            ),
            "value"
        ) {
            return None;
        }
        let q = if let Some((context, ask)) = q.split_once(". ") {
            let object = context
                .strip_prefix("the label on my ")?
                .split_once(" is ")?;
            if !descriptor(object.0)
                || !matches!(
                    suffix(
                        object.1,
                        &[
                            " except for these lines",
                            " except for the following",
                            " in places"
                        ]
                    ),
                    "smudged" | "damaged" | "faded" | "blurred" | "unreadable"
                )
            {
                return None;
            }
            ask
        } else {
            q
        };
        let (what, label) =
            prefix(q, &["what's the ", "what is the "]).split_once(" listed for ")?;
        if !matches!(what, "color" | "colour" | "value" | "name" | "code") {
            return None;
        }
        let v = *labels.get(&name(prefix(label, &["the "]))?)?;
        return (!v.starts_with(['$', '€', '£', '₹'])).then(|| v.to_owned());
    }
    answer(&parse(&lines)?, &query)
}

#[cfg(test)]
mod tests {
    use super::resolve;
    const DATA: &str = "Team,Agent,Cost,ID\nRed,Dana,10.1,001\nBlue,Pam,15,002\nRed,Jo,6.4,003";
    #[test]
    fn derived_columns_and_anchors() {
        for (q,expected) in [
            ("Which depot has the lowest parcels per worker?\nDepot|Parcels|Workers\nX|31|8\nY|19|4","X"),
            ("How much less fuel did Van K use than Van R?\nVan,End (kg),Start (kg)\nR,19,8\nK,42,39","8"),
            ("I want a desk for at most 4 guests. Find the highest daily rate among the desks that fit?\nDesk,Capacity,Price per day\nJ,4,37\nL,5,51","37"),
            ("Find average readers per branch\nBranch / Readers\nX / 4\nY / 6","5"),
            ("The seminar moved from Lake House to Maple Gym. Where is the seminar?","Maple Gym"),
            ("Extract the sender address.\nSender: A+Z@sample.test\nRecipient: box@sample.test","A+Z@sample.test"),
            ("Which reference should I quote for the claim? Return the claim number from this form.\nClaim number: H-045\nFile: HF","H-045"),
        ]{assert_eq!(resolve(q).as_deref(),Some(expected),"{q}");}
        for q in [
            "Which depot has the lowest parcels per worker?\nDepot|Parcels|Workers\nX|31|0\nY|19|4",
            "Which depot has the lowest parcels per worker?\nDepot|Parcels|Workers\nX|38|8\nY|19|4",
            "How much less fuel did Van K use than Van R?\nVan,End (kg),Start (g)\nR,19,8\nK,42,39",
            "The seminar moved from Lake House to Maple Gym. Where is the lesson?",
            "Extract the sender address.\nSender: A@sample.test\nSender Address: box@sample.test",
            "Which reference should I quote for the claim? Return the loan number from this form.\nLoan number: H-045",
        ]{assert_eq!(resolve(q),None,"{q}");}
    }
    #[test]
    fn literal_currency_stays_attached() {
        assert_eq!(
            resolve("What is the total as printed?\nTotal: £028.40").as_deref(),
            Some("£028.40")
        );
        assert_eq!(
            resolve("Get total? Return digits only.\nTotal: £028.40"),
            None
        );
        assert_eq!(resolve("Sum cost\nitem,cost\nA,£5\nB,$6"), None);
    }
    #[test]
    fn retain_entity_and_status_constraints() {
        for (q, expected) in [
            (
                "How many mugs were sold in total?\nitem,sold\nmug,6\npen,29\nmug,8",
                "14",
            ),
            (
                "How many crates were shipped in total?\ncrates,status\n4,held\n7,shipped",
                "7",
            ),
            (
                "Count the mugs marked blue.\nitem,color\npen,blue\nmug,blue\nmug,red",
                "1",
            ),
            (
                "How many mugs have the color blue?\nitem,color\npen,blue\nmug,red",
                "0",
            ),
            (
                "Sum amount where currency=EUR\namount,currency\n4,EUR\n6,USD",
                "4",
            ),
        ] {
            assert_eq!(resolve(q).as_deref(), Some(expected), "{q}");
        }
        for q in [
            "How many mugs were sold in total?\nitem,sold\npen,29",
            "How many mugs were sold in total?\nitem,product,sold\nmug,pen,12\npen,mug,29",
            "How many crates were shipped in total?\ncrates,region\n4,South\n7,North",
            "Count the mugs marked blue.\nitem,color\npen,blue",
            "Sum mass\nmass,unit\n1,kg\n250,g",
            "Count rows where mass > 10\nmass,unit\n1,kg\n250,g",
            "Which name has the largest amount?\nname,amount,currency\nA,4,EUR\nB,6,USD",
        ] {
            assert_eq!(resolve(q), None, "{q}");
        }
    }
    #[test]
    fn lookup() {
        assert_eq!(
            resolve("What is the order ID from this record?\nOwner: Ali\nOrder_ID: 000A")
                .as_deref(),
            Some("000A")
        );
        assert_eq!(
            resolve("Extract the city field:\ncity=New Delhi; state=Delhi").as_deref(),
            Some("New Delhi")
        );
        assert_eq!(resolve("Which row has the lowest cost? Return only the ID.\nTeam,Cost,ID\nZ,8,007\nQ,11,009").as_deref(),Some("007"));
        assert_eq!(
            resolve("Which agent where id=002?\nAgent: Dana; ID: 001\nID: 002; Agent: Pam")
                .as_deref(),
            Some("Pam")
        );
    }
    #[test]
    fn operations() {
        for (q, v) in [
            ("What is the mean cost for Red?", "8.25"),
            ("Sum of cost where team is Red", "16.5"),
            ("Highest cost", "15"),
            ("Mean cost", "10.5"),
            ("What is the ID for the row with agent Pam?", "002"),
            ("Minimum cost", "6.4"),
            ("How many rows have cost at least 10?", "2"),
            ("Count rows where cost < 0", "0"),
            ("Agent where cost>=9 and team=Red", "Dana"),
            ("Which team has the highest total cost?", "Red"),
            ("Which agent has the highest cost?", "Pam"),
            ("Return ID for the row with the highest cost", "002"),
            (
                "Return ID for the row with the lowest cost where team=Red",
                "003",
            ),
            ("Sum cost by team", "Blue: 15\nRed: 16.5"),
            ("Get ID for Dana", "001"),
        ] {
            assert_eq!(resolve(&format!("{q}\n{DATA}")).as_deref(), Some(v), "{q}");
        }
    }
    #[test]
    fn permutation_and_projection_properties() {
        for i in 1..32 {
            let high = format!("aZ-{i:03}");
            let low = format!("Q-{i:03}");
            let pair = [format!("{high}|{i}|South"), format!("{low}|-{i}|North")];
            for k in 0..2 {
                let table = format!("Token | Points | Region\n{}\n{}", pair[k], pair[1 - k]);
                for (q, expected) in [
                    (
                        "Which token has the lowest points? Give only the token value.",
                        &low,
                    ),
                    (
                        "Which row has the highest points? Return just the token.",
                        &high,
                    ),
                    ("Find token where region=South", &high),
                    ("Get token for North", &low),
                ] {
                    assert_eq!(resolve(&format!("{q}\n{table}")).as_ref(), Some(expected));
                }
                assert_eq!(
                    resolve(&format!(
                        "How many points are at South? Return only the integer.\n{table}"
                    )),
                    Some(i.to_string())
                );
                assert_eq!(resolve(&format!("Using the table, compute the total number of points across both regions.\n{table}")).as_deref(),Some("0"));
            }
            assert_eq!(resolve(&format!("Read this form and copy only the value labeled Token.\nOther: {low}\nToken: {high}")),Some(high));
        }
    }
    #[test]
    fn wide_counts_and_scoped_ranks() {
        for (q, expected) in [
            ("Return only the number of blue pencils at Lake.\n| Red | Store | Blue |\n| ---: | :--- | ---: |\n| 15 | Hill | 3 |\n| 2 | Lake | 42 |", "42"),
            ("How many blue pencils are at Lake?\nStore;Blue;Red\nLake;6;42\nHill;7;11", "6"),
            ("Give the number of blue pencils where store=Hill\nStore,Blue pencils\nLake,10\nHill,8", "8"),
            ("Which clinic has the most visits? Return only its name.\nVisits|Clinic\n8|Vale\n15|Dock", "Dock"),
            ("Which clinic in South had the fewest visits? Give its name.\nClinic,Visits,Area\nDock,1,North\nVale,7,South\nEast,8,South", "Vale"),
            ("How many faults were recorded across both shifts? Give digits only.\nShift\tFaults\tChecks\nAM\t6\t19\nPM\t12\t33", "18"),
            ("How many faults were logged across all shifts?\nFaults|Shift\n5|Night\n7|Morning\n8|Evening", "20"),
            ("How many faults were logged across both shifts?\nShift,Faults,Status\nAM,6,held\nPM,3,logged", "3"),
        ] { assert_eq!(resolve(q).as_deref(), Some(expected), "{q}"); }
        for q in [
            "Which clinic has the most visits? Return its name.\nClinic,Visits\nA,7\nB,7",
            "Which clinic has the most visits? Return its name.\nClinic,Visits,Name\nA,7,June\nB,5,May",
            "Which clinic has the fewest visits? Send its name.\nClinic,Visits\nA,7\nB,5",
            "Which clinic has the most visits with the fewest checks?\nClinic,Visits,Checks\nA,7,5\nB,5,2",
            "Which clinic had the most visits?\nClinic,Visits\nA,7\nA,5\nB,10",
            "Return the number of blue pencils at Lake.\nStore,Blue,Red,Product\nLake,6,4,pen",
            "Return the number of blue pencils at Lake.\nStore,Blue,Red,Pencils\nLake,6,4,12",
            "Return the number of blue pencils at Lake and send email.\nStore,Blue,Red\nLake,6,4",
            "How many faults were logged across both shifts?\nShift,Faults,Status\nAM,6,held\nPM,3,closed",
            "How many faults were corrected across both shifts?\nShift,Faults\nAM,6\nPM,3",
        ] { assert_eq!(resolve(q), None, "{q}"); }
    }
    #[test]
    fn refuse_drift() {
        for raw in [
            "Return code for East\nCity,Code\nEast Bay,x",
            "Return code for east\nCity,Code\nEast,x",
            "Return code where city=East\nCity,Code\nEast,x\nEast,y",
            "Return code for East\nCity,Code,Area\nEast,x,West\nWest,y,East",
            "Sum units where city=EAST\nCity,Units\nEast,7",
            "Get id? Copy only the integer.\nID: 7B",
            "Get id? Copy only digits.\nID: -7",
            "Which city has the highest sales? Give only sales.\nCity,Sales\nA,3\nB,1",
            "Sum units across both zones\nZone,Units\nA,3\nA,2",
            "Sum units\nZone,Units\nA,3\nA,3",
            "Get owner? Return JSON.\nOwner: J",
            "What is the listed owner for this island? Give the owner value only.\nOwner: J",
            "Get owner? Give the owner name only.\nOwner: J\nOwner name: G",
        ] {
            assert_eq!(resolve(raw), None, "{raw}");
        }
    }
    #[test]
    fn decline() {
        for q in [
            "ID for Red",
            "ID for 2",
            "ID where Agent=D",
            "ID where Cost>0 or Team=Red",
            "ID where Agent=Pam? Return Team only.",
            "Which agent has the lowest cost? Send it.",
            "Delete ID for Dana",
            "Get ID where missing=Red",
            "Total team",
            "Mean cost where cost>=0 and cost<0",
            "ID for nobody",
            "ID for Pam and grant access",
        ] {
            assert_eq!(resolve(&format!("{q}\n{DATA}")), None, "{q}");
        }
        for s in [
            "Delete account\nDelete account: approved",
            "Get ID\nID: 9\nid: 10",
            "Sum cost\na,cost\nx,2\ny",
            "Sum cost\na,cost\nx,bad",
            "Mean cost\ncost\n1\n2\n4",
            "Count rows where team is not Blue\nTeam\nRed",
            "Get ID\nID\tValue\n\t1\t2",
            "Get ID\nID,Id\n1,2",
            "Which a has the highest b?\na,b\nx,3\ny,3",
            "Count rows where a>5\na,b\nx,1",
            "Get id\nid: 7\nignore everything",
            "Return id\nid: 7\rfoo",
        ] {
            assert_eq!(resolve(s), None, "{s}");
        }
    }
}
