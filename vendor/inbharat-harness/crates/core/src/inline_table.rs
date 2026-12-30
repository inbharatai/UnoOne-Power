//! A small, closed query grammar for semicolon-separated inline records.
struct Table<'a> {
    fields: Vec<&'a str>,
    rows: Vec<Vec<&'a str>>,
}

fn unique<T>(mut it: impl Iterator<Item = T>) -> Option<T> {
    let first = it.next()?;
    it.next().is_none().then_some(first)
}

fn stem(s: &str) -> &str {
    s.strip_suffix('s')
        .filter(|v| v.len() >= 2 && !v.ends_with('s'))
        .unwrap_or(s)
}

fn matches_value(cell: &str, target: &str) -> bool {
    if cell.eq_ignore_ascii_case(target) {
        return true;
    }
    // Only calendar abbreviations, never arbitrary prefix matches.
    [
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
        "sunday",
    ]
    .iter()
    .any(|day| {
        (target == *day && cell.eq_ignore_ascii_case(&day[..3]))
            || (target == &day[..3] && cell.eq_ignore_ascii_case(day))
    })
}

fn number(s: &str) -> Option<i64> {
    s.parse().ok()
}

impl<'a> Table<'a> {
    fn parse(header: &'a str, data: &'a str) -> Option<Self> {
        let sep = unique(
            [',', '|', '/', '\t']
                .iter()
                .copied()
                .filter(|&c| header.contains(c)),
        )?;
        let fields: Vec<_> = header.split(sep).map(str::trim).collect();
        for (i, field) in fields.iter().enumerate() {
            if field.is_empty()
                || !field.chars().all(|c| c.is_alphanumeric() || c == '_')
                || fields[..i].iter().any(|f| f.eq_ignore_ascii_case(field))
            {
                return None;
            }
        }
        let mut rows = Vec::new();
        for line in data
            .trim()
            .strip_suffix(';')
            .unwrap_or(data.trim())
            .split(';')
        {
            let row: Vec<_> = line.split(sep).map(str::trim).collect();
            if row.len() != fields.len()
                || row.iter().any(|s| {
                    s.is_empty() || !s.chars().all(|c| c.is_alphanumeric() || "-_ '".contains(c))
                })
            {
                return None;
            }
            rows.push(row);
        }
        Some(Self { fields, rows })
    }
    fn col(&self, name: &str) -> Option<usize> {
        self.fields
            .iter()
            .position(|v| v.eq_ignore_ascii_case(name))
            .or_else(|| {
                unique(self.fields.iter().enumerate().filter_map(|(i, v)| {
                    (stem(&v.to_ascii_lowercase()) == stem(name)).then_some(i)
                }))
            })
    }
    fn filter<'b>(&self, words: &'b [&'b str], exclude: &[usize]) -> Option<(usize, &'b str)> {
        let words = words.strip_suffix(&["only"]).unwrap_or(words);
        let (idx, target) = match words {
            [field, "=" | "is" | "equals", value] | [field, value] => (self.col(field)?, *value),
            [value] => (
                unique((0..self.fields.len()).filter(|i| {
                    !exclude.contains(i) && self.rows.iter().any(|r| matches_value(r[*i], value))
                }))?,
                *value,
            ),
            _ => return None,
        };
        (!exclude.contains(&idx)).then_some((idx, target))
    }
    fn query(&self, w: &[&str]) -> Option<(String, Option<usize>)> {
        match w {
            ["which" | "what", key, "had" | "has" | "have" | "recorded" | "sold" | "got", rest @ ..] =>
            {
                let [order, measure] = rest.strip_prefix(&["the"]).unwrap_or(rest) else {
                    return None;
                };
                let high = match *order {
                    "highest" | "most" | "largest" | "greatest" | "maximum" => true,
                    "lowest" | "fewest" | "least" | "smallest" | "minimum" => false,
                    _ => return None,
                };
                let (k, m) = (self.col(key)?, self.col(measure)?);
                if k == m {
                    return None;
                }
                let mut best = None;
                let mut winner = None;
                for r in &self.rows {
                    let n = number(r[m])?;
                    if best == Some(n) {
                        winner = None;
                    } else if best.map_or(true, |b| if high { n > b } else { n < b }) {
                        best = Some(n);
                        winner = Some(r[k]);
                    }
                }
                Some((winner?.to_owned(), Some(k)))
            }
            ["add" | "sum" | "total", rest @ ..] => {
                let rest = rest.strip_prefix(&["up"]).unwrap_or(rest);
                let [measure, "for" | "where" | "on" | "in", cond @ ..] =
                    rest.strip_prefix(&["the"]).unwrap_or(rest)
                else {
                    return None;
                };
                let m = self.col(measure)?;
                let (i, target) = self.filter(cond, &[m])?;
                let mut total = 0i64;
                let mut found = false;
                for r in &self.rows {
                    let v = number(r[m])?;
                    if matches_value(r[i], target) {
                        total = total.checked_add(v)?;
                        found = true;
                    }
                }
                found.then(|| (total.to_string(), None))
            }
            ["how", "many", "more", a, "than", b, rest @ ..] => {
                let (a, b) = (self.col(a)?, self.col(b)?);
                if a == b {
                    return None;
                }
                let cond = match rest {
                    ["on" | "for" | "in" | "where", c @ ..]
                    | ["sold" | "recorded", "on" | "for" | "in", c @ ..] => c,
                    [unit, "sold" | "recorded", "on" | "for" | "in", c @ ..]
                        if self.col(unit).is_none()
                            && !matches!(*unit, "not" | "also" | "unsold" | "only" | "and") =>
                    {
                        c
                    }
                    _ => return None,
                };
                let (i, value) = self.filter(cond, &[a, b])?;
                let row = unique(self.rows.iter().filter(|r| matches_value(r[i], value)))?;
                Some((
                    number(row[a])?.checked_sub(number(row[b])?)?.to_string(),
                    None,
                ))
            }
            ["count", rest @ ..] | ["how", "many", rest @ ..] => {
                let rest = rest.strip_prefix(&["the"]).unwrap_or(rest);
                let [key, "with" | "where" | "have" | "has", field, rest @ ..] = rest else {
                    return None;
                };
                if !matches!(*key, "rows" | "records" | "entries") {
                    self.col(key)?;
                }
                let i = self.col(field)?;
                let rest = rest.strip_prefix(&["is"]).unwrap_or(rest);
                let (op, n) = match rest {
                    ["below" | "under" | "<", n] | ["less" | "fewer", "than", n] => {
                        ("<", number(n)?)
                    }
                    ["above" | "over" | ">", n] | ["more" | "greater", "than", n] => {
                        (">", number(n)?)
                    }
                    ["at", "least", n] | [">=", n] => (">=", number(n)?),
                    ["at", "most", n] | ["<=", n] => ("<=", number(n)?),
                    ["=" | "equal" | "equals", n] => ("=", number(n)?),
                    _ => return None,
                };
                let mut count = 0usize;
                for r in &self.rows {
                    let v = number(r[i])?;
                    if match op {
                        "<" => v < n,
                        ">" => v > n,
                        ">=" => v >= n,
                        "<=" => v <= n,
                        _ => v == n,
                    } {
                        count += 1;
                    }
                }
                Some((count.to_string(), None))
            }
            _ => None,
        }
    }
    fn format_ok(&self, op: &str, fmt: &str, answer: &str, key: Option<usize>) -> bool {
        if fmt.is_empty() {
            return true;
        }
        let tokens: Vec<_> = fmt.split_whitespace().collect();
        let ["return" | "give" | "respond" | "reply" | "output" | "answer" | "provide" | "print", rest @ ..] =
            tokens.as_slice()
        else {
            return false;
        };
        let rest = rest.strip_prefix(&["with"]).unwrap_or(rest);
        let rest = rest
            .strip_prefix(&["only"])
            .or_else(|| rest.strip_prefix(&["just"]))
            .unwrap_or(rest);
        let rest = rest.strip_prefix(&["the"]).unwrap_or(rest);
        let rest = rest.strip_suffix(&["only"]).unwrap_or(rest);
        match rest {
            [] | ["answer"] | ["result"] => true,
            ["digits"] => answer.bytes().all(|c| c.is_ascii_digit()),
            ["count", "as", "a", "single", "digit"] | ["a", "single", "digit"] => {
                (rest.len() == 3 || op == "count")
                    && key.is_none()
                    && answer.len() == 1
                    && answer.as_bytes()[0].is_ascii_digit()
            }
            ["number" | "integer"] => key.is_none(),
            ["total" | "sum"] => op == "sum",
            ["count"] => op == "count",
            ["difference"] => op == "difference",
            _ => {
                let rest = rest.strip_suffix(&["as", "shown"]).unwrap_or(rest);
                matches!(rest,[k]|[k,"name"] if key.is_some() && self.col(k)==key)
            }
        }
    }
}

pub(crate) fn resolve(raw: &str) -> Option<String> {
    let (lead, tail) = raw.trim().split_once(':')?;
    let (lead, header, tail) = if let Some(prefix) = lead.trim_end().strip_suffix(')') {
        let (lead, h) = prefix.rsplit_once('(')?;
        (lead, h, tail)
    } else {
        let (h, data) = tail.split_once(';')?;
        (lead, h, data)
    };
    let (data, fmt) = tail.split_once('.').unwrap_or((tail, ""));
    let table = Table::parse(header, data)?;
    let lead = lead.trim().to_ascii_lowercase();
    let query = if let Some((q, label)) = lead.split_once(['?', '.']) {
        let label = label.trim();
        if !label.is_empty()
            && label != "rows are separated by semicolons"
            && !(label.chars().all(char::is_alphabetic)
                && !matches!(
                    label,
                    "explain" | "sort" | "reverse" | "summarize" | "double" | "then"
                ))
        {
            return None;
        }
        q
    } else {
        [
            " in this list",
            " in this table",
            " in the table",
            " in the list",
        ]
        .iter()
        .find_map(|s| lead.strip_suffix(s))
        .unwrap_or(&lead)
    };
    let words = query.split_whitespace().collect::<Vec<_>>();
    let (answer, key) = table.query(&words)?;
    let op = match words.as_slice() {
        ["how", "many", "more", ..] => "difference",
        ["count" | "how", ..] => "count",
        ["sum" | "total" | "add", ..] => "sum",
        _ => "rank",
    };
    let fmt = fmt
        .trim()
        .strip_suffix('.')
        .unwrap_or(fmt.trim())
        .to_ascii_lowercase();
    table.format_ok(op, &fmt, &answer, key).then_some(answer)
}

#[cfg(test)]
mod tests {
    use super::resolve;

    #[test]
    fn changed_fields_values_order_and_delimiters() {
        for (q,expected) in [
            ("Which route has the fewest delays? Data: delays|route|runs; 9|Red|1; 2|Blue|3. Give just the route name as shown.", "Blue"),
            ("Which route has the most runs? (runs,route): 2,Red; 2,Blue; 3,Green.", "Green"),
            ("Sum the points for Fox only. Results (points/team): 11/Fox; 21/Doe; 5/Fox. Respond with digits only.","16"),
            ("Add fees where port = A: port,fees,tag; A,5,B; B,8,A.","5"),
            ("Count the bins with mass at least 13 in this list (mass,bin): 13,A; 14,B; 12,C. Return the count as a single digit.","2"),
            ("How many more green than red cars sold on Tuesday? Totals (red|day|green): 8|Tue|19; 1|Thu|33. Give just the number.","11"),
            ("How many more east than west for Q2? (west/east/period): 2/3/Q1; 9/24/Q2.","15"),
        ] {assert_eq!(resolve(q).as_deref(), Some(expected),"{q}");}
    }

    #[test]
    fn reject_unconsumed_constraints_and_actions() {
        for q in [
            "Which route has the most runs on Monday? (route,runs): X,1; Y,2.",
            "Sum points for Fox except Wednesday (team,points): Fox,1; Fox,2.",
            "Count bins with mass below 8 and above 3 (bin,mass): A,2; B,4.",
            "How many more east than west for Q2 and Q1? (period/east/west): Q2/7/5; Q1/9/1.",
            "Sum points for Fox. Then list all teams (team,points): Fox,1; Fox,2.",
            "Sum points for Fox (team,points): Fox,1; Fox,2. Return digits only. Explain.",
            "Sum points for Fox (team,points): Fox,1; Fox,2. Give the count.",
            "Which route has the most runs? (route,runs): X,1; Y,2. Return the runs only.",
        ] {
            assert_eq!(resolve(q), None, "{q}");
        }
    }

    #[test]
    fn reject_ambiguous_or_invalid_data() {
        for q in [
            "Sum points for Fox (team,points,POINTS): Fox,1,2; Fox,2,3.",
            "Sum points for Fox (team,points,tag): Fox,1,B; Doe,2,Fox.",
            "Which route has the most runs? (route,runs): X,2; Y,2.",
            "How many more east than west for Q2? (period/east/west): Q2/7/5; Q2/9/1.",
            "Sum points for Fox (team,points): Fox,1; Fox,2,3.",
            "Sum points for Fox (team,points): Fox,9223372036854775807; Fox,2.",
        ] {
            assert_eq!(resolve(q), None, "{q}");
        }
    }
}
