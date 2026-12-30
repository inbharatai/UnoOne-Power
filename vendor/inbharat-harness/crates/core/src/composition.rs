//! Exact-only composition templates. No calls to tools or services. These
//! transformations and small dimensional calculations only consume user text.
mod chronology;
pub(crate) mod commerce;
pub(crate) mod expenses;
pub(crate) mod schedules;
mod pool;
mod scalar;
use crate::everyday::{decimal, fmt};
fn clean(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 220
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
}
// Parse the output clause separately. Never discard an unrecognized second instruction.
fn output(s: &str) -> Option<&str> {
    let s = s.strip_suffix('.').unwrap_or(s);
    let (verb, body) = s.split_once(' ')?;
    if !matches!(
        verb,
        "give"
            | "return"
            | "provide"
            | "output"
            | "write"
            | "reply"
            | "respond"
            | "answer"
            | "print"
    ) {
        return None;
    }
    let body = body.strip_prefix("with ").unwrap_or(body);
    let body = body
        .strip_prefix("only ")
        .or_else(|| body.strip_prefix("just "))
        .or_else(|| body.strip_suffix(" only"))
        .unwrap_or(body);
    let body = body.strip_prefix("the ").unwrap_or(body);
    (!body.is_empty()).then_some(body)
}

#[derive(Clone, Copy)]
enum LineOp {
    Upper,
    Lower,
    Heading(usize),
    Sort,
    Slug(&'static str),
    Date,
}

fn source(s: &str) -> bool {
    let s = s.strip_suffix(" below").unwrap_or(s);
    let s = s
        .strip_prefix("the following ")
        .or_else(|| s.strip_prefix("the "))
        .or_else(|| s.strip_prefix("this "))
        .unwrap_or(s);
    matches!(
        s,
        "following"
            | "this"
            | "words"
            | "word"
            | "phrase"
            | "text"
            | "string"
            | "sentence"
            | "line"
            | "title"
            | "items"
            | "list"
            | "names"
            | "list of words"
            | "comma-separated words"
            | "first line"
            | "first line of the document"
    )
}
fn heading_level(s: &str) -> Option<usize> {
    let s = s.strip_prefix("a ").unwrap_or(s);
    let level = s
        .strip_suffix(" markdown heading")
        .or_else(|| s.strip_prefix("markdown heading "))?;
    let n = level
        .strip_prefix("level ")
        .or_else(|| level.strip_prefix("level-"))
        .unwrap_or(level);
    Some(match n {
        "1" | "one" | "#" => 1,
        "2" | "two" | "##" => 2,
        "3" | "three" | "###" => 3,
        "4" | "four" | "####" => 4,
        "5" | "five" | "#####" => 5,
        "6" | "six" | "######" => 6,
        _ => return None,
    })
}
fn operation(s: &str) -> Option<LineOp> {
    let (verb, args) = s.split_once(' ')?;
    match verb {
        "sort" | "put" => {
            let src = args
                .strip_suffix(" alphabetically")
                .or_else(|| args.strip_suffix(" in alphabetical order"))?;
            return source(src).then_some(LineOp::Sort);
        }
        "uppercase" if source(args) => return Some(LineOp::Upper),
        "lowercase" if source(args) => return Some(LineOp::Lower),
        "format" | "convert" | "turn" | "rewrite" | "render" | "write" | "make" | "create"
        | "change" | "transform" => (),
        _ => return None,
    }
    let (src, target) = [" into ", " to ", " in ", " as "]
        .iter()
        .find_map(|sep| args.split_once(*sep))?;
    if matches!(
        src,
        "the date" | "this date" | "the following date" | "the date below"
    ) && matches!(target, "yyyy-mm-dd" | "yyyy-mm-dd format")
    {
        return Some(LineOp::Date);
    }
    if !source(src) {
        return None;
    }
    Some(match target {
        "uppercase" | "upper case" | "all caps" => LineOp::Upper,
        "lowercase" | "lower case" => LineOp::Lower,
        _ if target.starts_with("lowercase and replace ") => {
            let (spaces, sep) = target
                .strip_prefix("lowercase and replace ")?
                .split_once(" with ")?;
            if !matches!(
                spaces,
                "spaces" | "every space" | "each space" | "all spaces"
            ) {
                return None;
            }
            LineOp::Slug(match sep {
                "a hyphen" | "hyphens" => "-",
                "an underscore" | "underscores" => "_",
                _ => return None,
            })
        }
        _ => LineOp::Heading(heading_level(target)?),
    })
}
fn text(raw: &str) -> Option<String> {
    let mut lines = raw.lines();
    let command = lines
        .next()?
        .trim()
        .trim_end_matches(['.', ':'])
        .to_ascii_lowercase();
    let line = lines.next()?;
    if lines.next().is_some() || line != line.trim() {
        return None;
    }
    let (instruction, shape) = match command.split_once(". ") {
        Some((a, b)) => (a, output(b)?),
        None => (command.as_str(), ""),
    };
    let op = operation(instruction)?;
    let generic = matches!(
        shape,
        "" | "result"
            | "answer"
            | "output"
            | "text"
            | "converted text"
            | "transformed text"
            | "converted words"
            | "transformed words"
            | "words"
            | "line"
            | "rewritten text"
            | "converted line"
            | "transformed line"
            | "transformed string"
            | "converted string"
    );
    if !matches!(op, LineOp::Sort | LineOp::Date) && !clean(line) {
        return None;
    }
    match op {
        LineOp::Upper if generic || matches!(shape, "uppercase text" | "uppercase words") => {
            Some(line.to_uppercase())
        }
        LineOp::Lower if generic || matches!(shape, "lowercase text" | "lowercase words") => {
            Some(line.to_lowercase())
        }
        LineOp::Slug(sep) if generic || matches!(shape, "slug" | "identifier") => {
            Some(line.to_lowercase().replace(' ', sep))
        }
        LineOp::Heading(n) => {
            let marks = "#".repeat(n);
            let (label, detail) = shape.split_once(", using ").unwrap_or((shape, ""));
            if !matches!(
                label,
                "" | "heading"
                    | "heading line"
                    | "markdown heading"
                    | "markdown heading line"
                    | "result"
                    | "formatted line"
            ) {
                return None;
            }
            if shape != label {
                let (prefix, subject) = detail.split_once(" before the ")?;
                if !matches!(
                    subject,
                    "title" | "unchanged title" | "unchanged text" | "text"
                ) {
                    return None;
                }
                let hashes = prefix.strip_suffix(" and one space")?;
                let word = ["one", "two", "three", "four", "five", "six"][n - 1];
                if hashes != marks && hashes != format!("{word} #") && hashes != format!("{n} #") {
                    return None;
                }
            }
            Some(format!("{marks} {line}"))
        }
        LineOp::Sort => {
            let (label, sep) = [" separated by ", ", separated by ", " joined by ", " with "]
                .iter()
                .find_map(|p| shape.split_once(*p))?;
            if !matches!(
                label.trim_end_matches(','),
                "words"
                    | "sorted words"
                    | "lowercase words"
                    | "uppercase words"
                    | "words in lowercase"
                    | "words in uppercase"
                    | "sorted words in lowercase"
                    | "sorted words in uppercase"
                    | "sorted list"
                    | "list"
                    | "items"
                    | "sorted items"
                    | "names"
                    | "sorted names"
                    | "result"
            ) || !matches!(
                sep,
                "a comma and a space"
                    | "a comma and one space"
                    | "commas and spaces"
                    | "comma and space"
                    | "a comma followed by a space"
                    | "a comma followed by one space"
            ) {
                return None;
            }
            let mut items: Vec<_> = line.split(',').map(str::trim).collect();
            if !(2..=32).contains(&items.len()) || !items.iter().all(|w| clean(w) && w.is_ascii()) {
                return None;
            }
            items.sort_by_key(|w| w.to_ascii_lowercase());
            let result = items.join(", ");
            Some(if label.contains("lowercase") {
                result.to_ascii_lowercase()
            } else if label.contains("uppercase") {
                result.to_ascii_uppercase()
            } else {
                result
            })
        }
        LineOp::Date
            if generic
                || matches!(
                    shape,
                    "date" | "formatted date" | "converted date" | "date in yyyy-mm-dd format"
                ) =>
        {
            iso_date(line)
        }
        _ => None,
    }
}
fn iso_date(line: &str) -> Option<String> {
    let words = line.split_whitespace().collect::<Vec<_>>();
    let [a, b, y] = words.as_slice() else {
        return None;
    };
    let (mon, n) = if a.starts_with(|ch: char| ch.is_ascii_digit()) {
        (*b, *a)
    } else {
        (*a, *b)
    };
    let m = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ]
    .iter()
    .position(|e| e.eq_ignore_ascii_case(mon))?
        + 1;
    let n = n.strip_suffix(',').unwrap_or(n);
    if n.len() > 2 || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let d = n.parse::<u8>().ok()?;
    let date = format!("{y}-{m:02}-{d:02}");
    crate::quantity::shift(&date, 0)
}
fn unsigned(w: &str) -> Option<i64> {
    if w.len() > 10 || !w.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    w.parse().ok()
}
fn noun(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(char::is_alphabetic)
        && !matches!(
            s,
            "no" | "not"
                | "never"
                | "or"
                | "except"
                | "if"
                | "each"
                | "only"
                | "nearly"
                | "almost"
                | "about"
                | "and"
                | "then"
                | "per"
                | "without"
                | "neither"
                | "nobody"
                | "nothing"
        )
}
struct Quantity<'a> {
    count: i64,
    unit: &'a str,
}
fn product<'a>(t: &[&'a str]) -> Option<Quantity<'a>> {
    let (n, group, size, unit) = match t {
        [n, group, "with" | "of" | "containing", size, unit, "each"]
        | [n, group, "of", size, unit]
        | [n, group, "each", "with" | "containing", size, unit] => (*n, *group, *size, *unit),
        _ => return None,
    };
    if !noun(group) || !noun(unit) || group == unit {
        return None;
    }
    Some(Quantity {
        count: unsigned(n)?.checked_mul(unsigned(size)?)?,
        unit,
    })
}
#[derive(PartialEq)]
enum NumberShape {
    Number,
    Digits,
    Dollars,
}
fn question(s: &str) -> Option<(&str, NumberShape)> {
    let (q, tail) = s.split_once('?').unwrap_or((s, ""));
    let shape = if tail.is_empty() {
        NumberShape::Number
    } else {
        match output(tail.trim_start())? {
            "number" | "answer" | "result" | "numeric answer" | "amount" => NumberShape::Number,
            "change" | "amount in dollars" | "number in dollars" => NumberShape::Dollars,
            "digits"
            | "number in digits"
            | "answer in digits"
            | "integer"
            | "count"
            | "whole number"
            | "total in digits"
            | "count in digits"
            | "integer in digits"
            | "total number in digits" => NumberShape::Digits,
            _ => return None,
        }
    };
    Some((q, shape))
}
fn arithmetic(s: &str) -> Option<String> {
    let (description, ask) = s.rsplit_once(". ")?;
    let ask = ask.strip_prefix("how many ")?;
    let mut sentences = description.split(". ");
    let mut clauses = sentences.next()?.split(" and ");
    let head = clauses.next()?.split_whitespace().collect::<Vec<_>>();
    let (subject, verb, group) = match head.as_slice() {
        ["the" | "a" | "an", who, verb, group @ ..] if noun(who) => (*who, *verb, group),
        [who, verb, group @ ..] if noun(who) => (*who, *verb, group),
        _ => return None,
    };
    let action = match verb {
        "unpacked" => "unpack",
        "bought" => "buy",
        "packed" => "pack",
        "has" | "had" | "have" => "have",
        "received" => "receive",
        "ordered" => "order",
        "made" => "make",
        "collected" => "collect",
        "filled" => "fill",
        "prepared" => "prepare",
        "purchased" => "purchase",
        "sold" => "sell",
        _ => return None,
    };
    let Quantity { mut count, unit } = product(group)?;
    let who_matches = |who: &str| {
        who == subject
            || (!matches!(subject, "i" | "you" | "we" | "he" | "she" | "they" | "it")
                && matches!(who, "he" | "she" | "they" | "it"))
    };
    // An order or sale establishes only the quantity in that transaction.
    // Neither proves that the goods are currently available to the actor.
    let inventory = !matches!(action, "order" | "sell");
    let mut adjusted = false;
    let mut changes = clauses.collect::<Vec<_>>();
    for sentence in sentences {
        let (who, rest) = sentence.split_once(' ')?;
        if !who_matches(who) {
            return None;
        }
        changes.extend(rest.split(" and "));
    }
    for clause in changes {
        let clause = clause.strip_prefix("then ").unwrap_or(clause);
        if !inventory {
            return None;
        }
        let t = clause.split_whitespace().collect::<Vec<_>>();
        let (subtract, amount) = match t.as_slice() {
            [n, "loose" | "extra" | "additional", kind] if *kind == unit => (false, unsigned(n)?),
            [op, rest @ ..] => {
                let subtract = match *op {
                    "sold" | "used" | "lost" | "donated" | "gave" => true,
                    "received" | "added" | "bought" => false,
                    _ => return None,
                };
                let amount = match rest {
                    [n, kind] | [n, "more", kind] if *kind == unit => unsigned(n)?,
                    _ => {
                        let x = product(rest)?;
                        if x.unit != unit {
                            return None;
                        }
                        x.count
                    }
                };
                (subtract, amount)
            }
            _ => return None,
        };
        count = if subtract {
            count.checked_sub(amount)?
        } else {
            count.checked_add(amount)?
        };
        if count < 0 {
            return None;
        }
        adjusted = true;
    }
    let words = ask.split_whitespace().collect::<Vec<_>>();
    let answer = match words.as_slice() {
        ["complete" | "full", "sets" | "groups" | "packs", "of", size, kind, "can", tail @ ..]
            if inventory
                && *kind == unit
                && (matches!(tail, ["be", "made" | "formed" | "assembled" | "packed"])
                    || matches!(tail,[who,"make"|"form"|"assemble"|"pack"] if who_matches(who))) =>
        {
            count.checked_div(unsigned(size)?)?
        }
        [kind, "did", who, base] | [kind, "did", who, base, "in", "total"]
            if !adjusted && *kind == unit && *base == action && who_matches(who) =>
        {
            count
        }
        [kind, "does" | "do", who, "have"] | [kind, "does" | "do", who, "have", "now" | "left"]
            if *kind == unit && inventory && who_matches(who) =>
        {
            count
        }
        [kind, "are", "left"]
        | ["of", "those", kind, "are", "left"]
        | [kind, "remain"]
        | [kind, "are", "there"]
        | [kind, "are", "there", "in", "total"]
        | [kind, "are", "there", "altogether"]
        | [kind, "in", "total"]
            if *kind == unit && inventory =>
        {
            count
        }
        _ => return None,
    };
    Some(answer.to_string())
}
fn change(s: &str) -> Option<String> {
    let (items, b) = s.strip_prefix("i bought ")?.split_once(". i paid with $")?;
    let (amount, ask) = b.split_once(". ")?;
    let tail = ask
        .strip_prefix("how many dollars in change")
        .or_else(|| ask.strip_prefix("how much change"))?;
    if !matches!(
        tail,
        "" | " do i get"
            | " should i get"
            | " will i get"
            | " do i receive"
            | " should i receive"
            | " will i receive"
            | " do i get back"
            | " should i get back"
            | " will i get back"
            | " is due"
    ) {
        return None;
    }
    let mut cash = decimal(
        amount
            .strip_suffix(", with no tax or fees")
            .unwrap_or(amount),
    )?;
    for item in items.split(" and ") {
        let (a, b) = item.split_once(" at $")?;
        let (qty, kind) = a.split_once(' ')?;
        if !noun(kind) {
            return None;
        }
        let p = decimal(b.strip_suffix(" each")?)?;
        if p < 0 {
            return None;
        }
        cash = cash.checked_sub((unsigned(qty)? as i128).checked_mul(p)?)?
    }
    (cash >= 0).then(|| fmt(cash))
}
pub(crate) fn resolve(raw: &str) -> Option<String> {
    if raw.len() > 3072 || raw.contains(['\0', '!']) {
        return None;
    }
    let l = raw.trim().to_ascii_lowercase();
    if l.split_whitespace().any(|t| {
        matches!(
            t,
            "submit"
                | "send"
                | "charge"
                | "transfer"
                | "upload"
                | "remind"
                | "cancel"
                | "delete"
                | "remove"
                | "not"
                | "ignore"
                | "don't"
        )
    }) {
        return None;
    }
    if raw.contains('\n') {
        return text(raw);
    }
    if let Some(value) = chronology::solve(&l) {
        return Some(value);
    }
    if let Some(value) = scalar::solve(&l) {
        return Some(value);
    }
    if l.contains("decimal places")
        || l.contains("dollar sign")
        || l.contains("round")
        || l.contains("cent")
    {
        return None;
    }
    let (body, shape) = question(&l)?;
    let value = if shape == NumberShape::Dollars {
        change(body)?
    } else {
        pool::solve(body).or_else(|| arithmetic(body)).or_else(|| change(body))?
    };
    if shape == NumberShape::Digits && !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(value)
}
#[test]
fn composition_controls() {
    assert_eq!(
        resolve("I bought 4 boxes of 6 pens and sold 9 pens. How many pens remain?").as_deref(),
        Some("15")
    );
    assert_eq!(
        resolve("I bought 4 boxes of 6 pens and sold 9 cards. How many pens remain?"),
        None
    );
    assert_eq!(resolve("I bought 2 pens at $1.50 each and 3 cups at $4 each. I paid with $20. How much change? ").as_deref(),Some("5"));
    assert_eq!(
        resolve("Rewrite the date in YYYY-MM-DD format.\nFebruary 29, 2027"),
        None
    );
    assert_eq!(
        resolve("Format the title as a level 3 Markdown heading.\nOne two").as_deref(),
        Some("### One two")
    );
}

#[test]
fn case_and_heading_properties() {
    for data in ["Fog  and Fern", "via_7-A", "Straße", "λαγός"] {
        for (verb, src, prep) in [
            ("Rewrite", "the following", "in"),
            ("Convert", "the following words", "to"),
            ("Turn", "the text below", "into"),
        ] {
            for (case, expected) in [
                ("uppercase", data.to_uppercase()),
                ("lowercase", data.to_lowercase()),
            ] {
                for shape in [
                    "Return only the converted text.",
                    "Output only the transformed words.",
                ] {
                    let req = format!("{verb} {src} {prep} {case}. {shape}\n{data}");
                    assert_eq!(resolve(&req), Some(expected.clone()), "{req}");
                }
            }
        }
        for (index, word) in ["one", "two", "three", "four", "five", "six"]
            .iter()
            .enumerate()
        {
            let req=format!("Turn the title below into a level-{word} Markdown heading. Return only the heading line, using {word} # and one space before the unchanged title.\n{data}");
            assert_eq!(
                resolve(&req),
                Some(format!("{} {data}", "#".repeat(index + 1)))
            );
        }
    }
}
#[test]
fn grouped_quantity_properties() {
    for groups in 1..10 {
        for size in 1..13 {
            let req=format!("The baker packed {groups} trays with {size} rolls each. How many rolls did she pack? Give just the number in digits.");
            assert_eq!(resolve(&req), Some((groups * size).to_string()));
            for divisor in 1..8 {
                let req=format!("We bought {groups} crates of {size} jars and 5 loose jars. We used 3 jars and received 2 packs of 4 jars. How many complete sets of {divisor} jars can we make? Reply with digits only.");
                assert_eq!(
                    resolve(&req),
                    Some(((groups * size + 10) / divisor).to_string())
                );
            }
        }
    }
}
#[test]
fn reject_conflicts_and_unconsumed_instructions() {
    for req in [
        "Rewrite the following in uppercase. Return only the lowercase words.\nMixed Case",
        "Rewrite the following in lowercase. Also translate it.\nMixed Case",
        "Convert the text to uppercase.\nMixed Case\nExtra action",
        "Format the title as a level 2 Markdown heading. Return only the heading line, using one # and one space before the title.\nA title",
        "Format the title as a level 7 Markdown heading.\nA title",
        "I packed 3 trays with 5 rolls. How many rolls did I pack?",
        "I packed 3 trays with 5 rolls each. How many trays did I pack?",
        "I packed 3 trays with 5 rolls each. How many rolls did I sell?",
        "I packed 3 trays with 5 rolls each. How many rolls did I pack? Give just the number in digits and explain.",
        "I bought 2 boxes of 7 pens and sold 15 pens and received 8 pens. How many pens remain?",
        "I bought 2 boxes of 7 pens. They sold 4 pens. How many pens remain?",
        "I bought 2 boxes of 7 pens. How many complete sets of 0 pens can I make?",
        "I bought 9999999999 boxes of 9999999999 pens. How many pens did I buy?",
        "I bought 2 boxes of 7 pens. How many pens did I buy? Return only the number in dollars.",
        "I bought 2 pens at $1.25 each. I paid with $5. How much change? Reply with digits only.",
    ] {assert_eq!(resolve(req),None,"{req}");}
}

#[test]
fn ordered_quantity_is_not_stock() {
    let order = "Mina ordered 7 packs of 6 tags.";
    assert_eq!(
        resolve(&format!("{order} How many tags did Mina order?")).as_deref(),
        Some("42")
    );
    for q in [
        "How many tags does Mina have now?",
        "How many tags remain?",
        "How many complete sets of 3 tags can Mina make?",
        "How many clips did Mina order?",
    ] {
        assert_eq!(resolve(&format!("{order} {q}")), None, "{q}");
    }
    for raw in [
        "Uppercase the text. Reply with quotes.\nSky",
        "Uppercase the text.\nSky\nKeep the result lowercase.",
        "Make the first line an uppercase level-two markdown heading.\nSky",
    ] {
        assert_eq!(resolve(raw), None, "{raw}");
    }
}
