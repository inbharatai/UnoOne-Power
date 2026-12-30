//! Conservative projections over inline data. Never interpret the payload as instructions.

pub(crate) fn resolve(raw: &str) -> Option<String> {
    let input = raw.trim();
    let input = input.strip_suffix('.').unwrap_or(input);
    let mut sentences = input.split('.').map(str::trim);
    let body = sentences.next()?;
    let rest: Vec<_> = sentences.map(str::to_lowercase).collect();
    let (keep_case, output) = match rest.as_slice() {
        [] => (false, ""),
        [s] => (false, output_clause(s)?),
        [s, t] if s == "keep the capitalization and use one space after the comma" => {
            (true, output_clause(t)?)
        }
        _ => return None,
    };
    let lower = body.to_ascii_lowercase();
    if lower.contains("rewrite ") || lower.starts_with("format ") {
        return name(body, &lower, output);
    }
    if keep_case {
        return None;
    }
    if lower.starts_with("sort ") {
        return sort(body, &lower, output);
    }
    if lower.starts_with("turn ") || lower.starts_with("make ") || lower.starts_with("convert ") {
        return transform(body, output);
    }
    record(body, output)
}

fn output_clause(s: &str) -> Option<&str> {
    let target = prefix(
        s,
        &["return only ", "output only ", "give only ", "return just "],
    )?;
    let target = article(target);
    (!target.is_empty()).then_some(target)
}

fn prefix<'a>(s: &'a str, choices: &[&str]) -> Option<&'a str> {
    choices.iter().find_map(|p| s.strip_prefix(p))
}

fn article(s: &str) -> &str {
    prefix(s, &["the ", "a ", "an "]).unwrap_or(s)
}

// Restrict free noun slots so a second operation can't become a label.
fn noun(s: &str) -> bool {
    const EXCLUDED: &str = "and or then also plus with without not only just give explain return show print instead as from in uppercase lowercase descending reverse calculate count summarize translate include";
    s.split(' ').count() <= 6
        && s.split(' ').all(|w| {
            w.chars().any(char::is_alphabetic)
                && w.chars().all(|c| c.is_alphabetic() || c == '-' || c == '_')
                && !EXCLUDED.split_whitespace().any(|word| word == w)
        })
}

fn person(s: &str) -> bool {
    (2..=4).contains(&s.split(' ').count())
        && noun(&s.to_lowercase())
        && s.split(' ').all(|w| {
            w.starts_with(char::is_uppercase) && w.chars().all(|c| c.is_alphabetic() || c == '-')
        })
}

fn name(body: &str, lower: &str, output: &str) -> Option<String> {
    let instruction = if let Some(context) = lower.strip_prefix("for ") {
        let (context, instruction) = context.split_once(", ")?;
        if !noun(article(context)) {
            return None;
        }
        instruction
    } else {
        lower
    };
    let tail = prefix(instruction, &["rewrite ", "format "])?;
    let (value, format) = tail.split_once(" as ")?;
    if !matches!(
        format,
        "last, first" | "surname, first" | "last name, first name"
    ) || !matches!(output, "" | "label" | "name" | "formatted name" | "result")
    {
        return None;
    }
    let start = body.len() - tail.len();
    let value = body[start..start + value.len()].trim_matches('\'');
    let (first, last) = value.split_once(' ')?;
    (person(value) && !last.contains(' ')).then(|| format!("{last}, {first}"))
}

fn sort(body: &str, lower: &str, output: &str) -> Option<String> {
    let (head, _) = lower.split_once(':')?;
    let subject = head.strip_prefix("sort ")?;
    let subject = subject.strip_suffix(" from a to z").unwrap_or(subject);
    let subject = subject
        .strip_suffix(" alphabetically")
        .or_else(|| head.ends_with(" from a to z").then_some(subject))?;
    let subject = prefix(subject, &["these ", "the "]).unwrap_or(subject);
    if !noun(subject) {
        return None;
    }
    let options = if output.is_empty() {
        ""
    } else {
        output.strip_prefix(subject)?
    };
    let (case, options) = if let Some(rest) = options.strip_prefix(" in lowercase") {
        (1, rest)
    } else if let Some(rest) = options.strip_prefix(" in uppercase") {
        (2, rest)
    } else {
        (0, options)
    };
    let sep = match options {
        " separated by commas without spaces" | " separated by commas with no spaces" => ",",
        "" | " separated by commas" | " separated by commas and spaces" => ", ",
        _ => return None,
    };
    let mut items: Vec<_> = body[head.len() + 1..]
        .split(',')
        .map(str::trim)
        .map(|s| match case {
            1 => s.to_lowercase(),
            2 => s.to_uppercase(),
            _ => s.to_string(),
        })
        .collect();
    if items.len() < 2
        || !items
            .iter()
            .all(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphabetic() || c == '-'))
    {
        return None;
    }
    items.sort_by_key(|s| s.to_ascii_lowercase());
    Some(items.join(sep))
}

fn transform(body: &str, output: &str) -> Option<String> {
    let quote = body.chars().find(|&c| matches!(c, '\'' | '"'))?;
    let (before, tail) = body.split_once(quote)?;
    let (value, after) = tail.split_once(quote)?;
    if !value.chars().any(char::is_alphanumeric) {
        return None;
    }
    let before = before.to_lowercase();
    let after = after.to_lowercase();
    let output = output.strip_suffix(" without quotes").unwrap_or(output);
    if matches!(before.as_str(), "turn " | "convert ") {
        let target = article(prefix(&after, &[" into ", " to "])?);

        if matches!(target, "uppercase" | "lowercase") && matches!(output, "" | "result" | "text") {
            return Some(if target == "uppercase" {
                value.to_uppercase()
            } else {
                value.to_lowercase()
            });
        }
        let target = target
            .strip_suffix(" by replacing each space with a hyphen")
            .unwrap_or(target);
        if !matches!(
            target,
            "lowercase web slug" | "lowercase slug" | "slug" | "web slug"
        ) || !matches!(output, "" | "slug" | "web slug" | "result")
        {
            return None;
        }
        if !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == ' ' || c == '-')
        {
            return None;
        }
        return Some(value.to_ascii_lowercase().replace(' ', "-"));
    }
    let target = article(before.strip_prefix("make ")?.strip_suffix(" from ")?);
    if !noun(target)
        || !(output.is_empty()
            || output == target
            || output == target.split_whitespace().last()?
            || output == "result")
    {
        return None;
    }
    let mut result = value.to_owned();
    let mut case = false;
    let mut remove = false;
    for op in after.strip_prefix(" by ")?.split(" and ") {
        if let Some(sep) = prefix(op, &["removing ", "deleting "]) {
            if remove {
                return None;
            }
            remove = true;
            let c = match article(sep) {
                "hyphens" | "dashes" => '-',
                "spaces" => ' ',
                "underscores" => '_',
                "slashes" => '/',
                _ => return None,
            };
            result.retain(|x| x != c);
        } else {
            if case {
                return None;
            }
            case = true;
            result = match op {
                "capitalizing all letters"
                | "uppercasing all letters"
                | "making all letters uppercase" => result.to_uppercase(),
                "lowercasing all letters" | "making all letters lowercase" => result.to_lowercase(),
                _ => return None,
            };
        }
    }
    Some(result)
}

fn iso_date(s: &str) -> bool {
    if s.len() != 10
        || !s.bytes().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
    {
        return false;
    }
    let y = s[..4].parse::<u16>().unwrap_or(0);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = match &s[5..7] {
        "02" => 28 + u8::from(leap),
        "04" | "06" | "09" | "11" => 30,
        "01" | "03" | "05" | "07" | "08" | "10" | "12" => 31,
        _ => return false,
    };
    (1..=days).contains(&s[8..].parse().unwrap_or(0))
}

fn entry(item: &str, name: bool) -> Option<(String, &str)> {
    let item = item.trim();
    let (label, value) = if let Some(pair) = item.split_once(['=', ':']) {
        pair
    } else {
        let (head, last) = item.rsplit_once(' ')?;
        if name {
            let (label, _) = head.rsplit_once(' ')?;
            (label, item[label.len()..].trim())
        } else {
            (head, last)
        }
    };
    let label = label.trim().to_lowercase();
    let value = value.trim();
    if !noun(&label)
        || value.is_empty()
        || !(person(value)
            || value
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '/')))
    {
        return None;
    }
    Some((label, value))
}

fn alias(s: &str) -> &str {
    [" reference", " number", " code", " id"]
        .iter()
        .find_map(|suffix| s.strip_suffix(suffix))
        .unwrap_or(s)
}

fn record<'a>(body: &'a str, output: &str) -> Option<String> {
    let (head, data) = body.split_once(':')?;
    let head = head.to_lowercase();
    let (request, who) = if let Some((question, title)) = head.split_once('?') {
        if !noun(title.trim()) {
            return None;
        }
        (
            prefix(
                question,
                &[
                    "who is covering ",
                    "who is assigned to ",
                    "who is on ",
                    "who covers ",
                ],
            )?,
            true,
        )
    } else {
        let head = if let Some(s) = head.strip_prefix("from ") {
            let (source, rest) = s.split_once(", ")?;
            if !noun(source) {
                return None;
            }
            rest
        } else {
            head.as_str()
        };
        let request = prefix(
            head,
            &[
                "copy ", "extract ", "give ", "return ", "i need ", "what is ",
            ],
        )?;
        let request = prefix(request, &["only ", "just "]).unwrap_or(request);
        let request = if let Some((request, source)) = request.split_once(" from ") {
            if !noun(source) {
                return None;
            }
            request
        } else {
            request
        };
        (request, false)
    };
    let request = article(request);
    let target = [
        ", keeping the leading zero",
        ", keeping the leading zeros",
        ", preserving leading zeros",
        ", preserving the leading zeros",
    ]
    .iter()
    .find_map(|s| request.strip_suffix(s))
    .unwrap_or(request);
    let numeric = target != request;
    if !noun(target) {
        return None;
    }
    let output = output.strip_suffix(" as written").unwrap_or(output);
    let name = who || matches!(output, "full name" | "name");
    let date = target.ends_with(" date") || target == "date";
    let mut terms = Vec::new();
    if date {
        if name || numeric {
            return None;
        }
        let second = output.strip_suffix(" as yyyy-mm-dd").unwrap_or(output);
        if !second.is_empty() && !(noun(second) && (second == "date" || second.ends_with(" date")))
        {
            return None;
        }
        terms.extend(
            target
                .split_whitespace()
                .chain(second.split_whitespace())
                .filter(|w| *w != "date"),
        );
    } else if name {
        if numeric || !matches!(output, "" | "full name" | "name") {
            return None;
        }
    } else if !output.is_empty()
        && output != target
        && output != "value"
        && output != target.split_whitespace().last()?
    {
        return None;
    }
    let mut result: Option<&'a str> = None;
    for item in data.split([';', ',', '|']) {
        let (label, value) = entry(item, name)?;
        let selected = if date {
            terms
                .iter()
                .all(|term| label.split_whitespace().any(|w| w == *term))
                && (!terms.is_empty() || iso_date(value))
        } else {
            label == target || alias(target) == label || alias(&label) == target
        };
        if selected {
            if result.is_some()
                || (date && !iso_date(value))
                || (name && !person(value))
                || (numeric && !value.bytes().all(|c| c.is_ascii_digit()))
            {
                return None;
            }
            result = Some(value);
        }
    }
    result.map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::resolve;
    #[test]
    fn changed_records() {
        for (s,want) in [
            ("From this dispatch, copy just the crate code, keeping the leading zeros: floor 7; crate code 00059; row 2.","00059"),
            ("Who is covering checkout? Shifts: checkout = Ana Marie West; stock = Mary Lee. Return only the full name as written.","Ana Marie West"),
            ("Copy only the parcel reference from this receipt: Route: A8 | Parcel: 00mK7 | Row: 33.","00mK7"),
            ("I need the review date from this log: next review due 2028-02-29, reviewed 2024-04-06, next audit due 2029-03-27. Return only the next due date as YYYY-MM-DD.","2028-02-29"),
        ] { assert_eq!(resolve(s).as_deref(),Some(want),"{s}"); }
    }
    #[test]
    fn changed_transforms() {
        for (s,want) in [
            ("Convert 'Green 55' to uppercase.","GREEN 55"),
            ("Turn 'Oak Place 4' into a lowercase web slug by replacing each space with a hyphen. Output only the slug without quotes.","oak-place-4"),
            ("For a shipping label, rewrite Myra Green as Last, First. Keep the capitalization and use one space after the comma. Return only the label.","Green, Myra"),
            ("Make a badge key from '01_mT_X' by deleting the underscores and capitalizing all letters. Give only the key without quotes.","01MTX"),
            ("Sort these colors alphabetically from A to Z: Navy, black, Blue. Return only the colors in lowercase separated by commas without spaces.","black,blue,navy"),
        ] { assert_eq!(resolve(s).as_deref(),Some(want),"{s}"); }
    }
    #[test]
    fn decline() {
        for s in ["Copy the pack: pack X; calculate totals.","Copy the pack reference: pack: X; pack reference: Y.","Copy the pack: pack: X; pack: X.","Copy the pack and row: pack X; row 3.","Copy the pack: pack X; row 3. Then explain.","Copy the pack: pack X. Return only the row.","I need the test date: test due 2023-02-29.","I need the test date: test due 2022-02-12, last test 2024-03-12.","Rewrite Tim Jay Jones as Last, First.","Sort these words alphabetically: ball, apple. Return only the words in lowercase and uppercase.","Turn 'Hello There' into a lowercase slug. Return only the slug in uppercase.","Make a key from 'a-b' by removing hyphens and capitalizing all letters and lowercasing all letters."] {assert_eq!(resolve(s),None,"{s}");}
    }
}
