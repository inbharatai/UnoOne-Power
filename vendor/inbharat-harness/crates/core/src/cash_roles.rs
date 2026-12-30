//! Small closed cash grammar. Money stays in minor units; counts are never prices.
#[derive(Clone, Copy)]
struct Cash(u64);
#[derive(Clone, Copy)]
struct Count(u64);

fn small(w: &str) -> Option<u64> {
    let ones = [
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
    ];
    let tens = [
        "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    ones.iter()
        .position(|x| *x == w)
        .map(|v| v as u64)
        .or_else(|| {
            tens.iter()
                .position(|x| *x == w)
                .map(|v| (v as u64 + 2) * 10)
        })
}
fn under100(w: &[&str]) -> Option<u64> {
    match w {
        [a] => small(a),
        [a, b] => {
            let x = small(a)?;
            let y = small(b)?;
            (x >= 20 && (1..10).contains(&y)).then_some(x + y)
        }
        _ => None,
    }
}
fn number(w: &[&str]) -> Option<u64> {
    if let [n] = w {
        if let Ok(v) = n.parse() {
            return Some(v);
        }
    }
    for (word, scale) in [("million", 1_000_000), ("thousand", 1000)] {
        if let Some(i) = w.iter().position(|x| *x == word) {
            let top = number(&w[..i])?;
            if !(1..1000).contains(&top) {
                return None;
            }
            let rest = &w[i + 1..];
            let low = if rest.is_empty() {
                0
            } else {
                number(rest.strip_prefix(&["and"]).unwrap_or(rest))?
            };
            return (low < scale).then_some(top * scale + low);
        }
    }
    if let [a, "hundred", tail @ ..] = w {
        let top = small(a)?;
        let low = if tail.is_empty() {
            0
        } else {
            under100(tail.strip_prefix(&["and"]).unwrap_or(tail))?
        };
        return (1..10).contains(&top).then_some(top * 100 + low);
    }
    under100(w)
}
fn dollars(s: &str) -> Option<Cash> {
    let (whole, frac) = s.split_once('.').unwrap_or((s, ""));
    let minor = match frac.len() {
        0 => 0,
        1 => frac.parse::<u64>().ok()?.checked_mul(10)?,
        2 => frac.parse().ok()?,
        _ => return None,
    };
    whole
        .parse::<u64>()
        .ok()?
        .checked_mul(100)?
        .checked_add(minor)
        .map(Cash)
}

// Reject operators, malformed punctuation inside numbers and unsupported notation.
fn normalize(raw: &str) -> Option<String> {
    if raw.len() > 1024 {
        return None;
    }
    let s = raw.to_ascii_lowercase().replace('’', "'");
    let mut clean = String::new();
    let mut prev = ' ';
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        let next = chars.peek().copied().unwrap_or(' ');
        match c {
            '.' if next.is_ascii_digit() && prev.is_ascii_digit() => clean.push(c),
            '.' | ',' | '?' | '!' | ';' | ':' if next.is_whitespace() => clean.push(' '),
            '-' if prev.is_ascii_alphabetic() && next.is_ascii_alphabetic() => clean.push(' '),
            '$' if prev.is_whitespace() => clean.push_str(" $ "),
            'a'..='z' | '0'..='9' | '\'' => clean.push(c),
            _ if c.is_whitespace() => clean.push(' '),
            _ => return None,
        }
        prev = c;
    }
    Some(clean.split_whitespace().collect::<Vec<_>>().join(" "))
}

#[derive(PartialEq, Clone, Copy)]
enum Display {
    Cents,
    Decimal,
    Signed,
}
// Consume only recognized format clauses. Do not infer a missing currency sign
// from the sign on the input amounts.
fn display(s: &str) -> Option<(&str, Display)> {
    let mut body = s;
    let mut sign = None;
    let mut cents = false;
    let mut decimal = false;
    let mut integer = false;
    loop {
        let Some((head, part)) = [
            "nothing else",
            "only",
            "please",
            "as digits",
            "digits",
            "as an integer",
            "in cents",
            "in dollars",
            "in usd",
            "two decimal places",
            "2 decimal places",
            "two decimals",
            "2 decimals",
            "no currency sign",
            "no currency symbol",
            "no dollar sign",
            "no symbol",
            "no $ sign",
            "no $",
            "a currency symbol",
            "a currency sign",
            "a dollar sign",
            "the dollar sign",
            "dollar sign",
            "a $ sign",
            "$ sign",
            "a $",
            "$",
            "no commas",
        ]
        .iter()
        .find_map(|p| {
            body.strip_suffix(p)
                .and_then(|h| h.strip_suffix(' '))
                .map(|h| (h, *p))
        }) else {
            break;
        };
        match part {
            "in cents" => cents = true,
            "in dollars" | "in usd" | "two decimal places" | "2 decimal places"
            | "two decimals" | "2 decimals" => decimal = true,
            "nothing else" | "only" | "please" | "no commas" => {}
            "as digits" | "digits" | "as an integer" => {
                if sign == Some(true) {
                    return None;
                }
                sign = Some(false);
                integer = true;
            }
            _ => {
                let show = !part.starts_with("no ");
                if sign.is_some_and(|x| x != show) {
                    return None;
                }
                sign = Some(show);
            }
        }
        body = head;
        for link in [
            " and", " with", " to", " using", " use", " include", " without",
        ] {
            if let Some(h) = body.strip_suffix(link) {
                if link == " without" {
                    if sign != Some(true) {
                        return None;
                    }
                    sign = Some(false);
                }
                body = h;
                break;
            }
        }
    }
    if integer && !cents {
        return None;
    }
    let mode = match (cents, decimal, sign) {
        (true, false, None | Some(false)) => Display::Cents,
        (false, _, Some(true)) => Display::Signed,
        (false, true, _) | (false, false, Some(false)) => Display::Decimal,
        _ => return None,
    };
    Some((body, mode))
}

struct Inputs<'a> {
    words: Vec<&'a str>,
    money: Vec<Cash>,
    counts: Vec<Count>,
}
fn inputs(s: &str) -> Option<Inputs<'_>> {
    let mut out = Inputs {
        words: vec![],
        money: vec![],
        counts: vec![],
    };
    let v = s.split_whitespace().collect::<Vec<_>>();
    let mut w = v.as_slice();
    let mut minor = None;
    while let Some((&first, rest)) = w.split_first() {
        let (price, cent_unit) = if first == "$" {
            let (val, tail) = rest.split_first()?;
            w = tail;
            (dollars(val)?, false)
        } else {
            let mut n = 0;
            if first.starts_with(|c: char| c.is_ascii_digit()) {
                n = 1
            } else {
                while n < w.len()
                    && (small(w[n]).is_some()
                        || matches!(w[n], "hundred" | "thousand" | "million")
                        || (n > 0
                            && w[n] == "and"
                            && matches!(w[n - 1], "hundred" | "thousand" | "million")
                            && w.get(n + 1).is_some_and(|a| small(a).is_some())))
                {
                    n += 1
                }
            }
            if n == 0 || matches!(w, ["one", "person's" | "share" | "person" | "friend's", ..]) {
                out.words.push(first);
                w = rest;
                continue;
            }
            let (num, tail) = w.split_at(n);
            match tail {
                ["cent" | "cents", t @ ..] => {
                    w = t;
                    (Cash(number(num)?), true)
                }
                ["dollar" | "dollars", t @ ..] => {
                    w = t;
                    (
                        if first.contains('.') {
                            dollars(first)?
                        } else {
                            Cash(number(num)?.checked_mul(100)?)
                        },
                        false,
                    )
                }
                _ => {
                    out.counts.push(Count(number(num)?));
                    out.words.push("#");
                    w = tail;
                    continue;
                }
            }
        };
        if minor.is_some_and(|m| m != cent_unit) {
            return None;
        }
        minor = Some(cent_unit);
        out.words.push("$");
        out.money.push(price);
    }
    Some(out)
}

fn noun(w: &[&str]) -> bool {
    (1..=5).contains(&w.len())
        && w.iter().all(|x| {
            x.chars().all(|c| c.is_ascii_alphabetic() || c == '\'')
                && !matches!(
                    *x,
                    "and"
                        | "or"
                        | "plus"
                        | "minus"
                        | "not"
                        | "except"
                        | "but"
                        | "free"
                        | "extra"
                        | "half"
                        | "double"
                        | "dozen"
                        | "tax"
                        | "tip"
                        | "discount"
                        | "coupon"
                        | "shipping"
                        | "per"
                        | "each"
                        | "then"
                        | "explain"
                        | "print"
                        | "write"
                        | "give"
                        | "return"
                        | "ignore"
                        | "change"
                        | "dollars"
                        | "cents"
                        | "one"
                        | "no"
                )
        })
}
fn trim<'a>(w: &'a [&'a str], opts: &[&'a str]) -> &'a [&'a str] {
    for p in opts {
        let tokens = p.split_whitespace().collect::<Vec<_>>();
        if let Some(t) = w.strip_prefix(tokens.as_slice()) {
            return t;
        }
    }
    w
}
fn request<'a>(w: &'a [&'a str]) -> &'a [&'a str] {
    let w = trim(w, &["please"]);
    let w = trim(
        w,
        &[
            "how much is",
            "what is",
            "what's",
            "give me",
            "tell me",
            "give",
            "write",
            "return",
            "reply",
            "answer",
            "print",
            "output",
            "provide",
            "report",
            "find",
            "calculate",
        ],
    );
    let w = trim(w, &["only", "just"]);
    trim(w, &["my", "our", "the", "your"])
}
fn total(w: &[&str]) -> bool {
    matches!(
        request(w),
        [] | ["total"]
            | ["total", "cost" | "price" | "amount" | "charge"]
            | ["cost"]
            | ["final", "total" | "amount" | "price" | "cost"]
            | ["final", "dollar", "amount"]
            | ["answer"]
            | ["result"]
            | ["amount"]
            | ["dollar", "amount"]
    )
}
// Unit labels must agree: a rate per box is not a rate per pencil.
fn same_unit(items: &[&str], unit: &str) -> bool {
    items.last().is_some_and(|x| {
        *x == unit || x.strip_suffix('s') == Some(unit) || x.strip_suffix("es") == Some(unit)
    })
}
fn unit_price(w: &[&str]) -> bool {
    let Some(i) = w.iter().position(|x| *x == "$") else {
        return false;
    };
    let (items, tail) = match (&w[..i], &w[i + 1..]) {
        (["#", items @ .., "cost" | "are"], tail) => (items, tail),
        (prefix, ["for", "#", rest @ ..])
            if matches!(
                prefix,
                ["i" | "we", "paid"]
                    | ["i" | "we", "spent"]
                    | ["they", "charge"]
                    | ["the", "store", "charges"]
            ) =>
        {
            let Some(k) = rest.iter().position(|x| {
                matches!(
                    *x,
                    "what" | "what's" | "give" | "return" | "how" | "write" | "find"
                )
            }) else {
                return false;
            };
            (&rest[..k], &rest[k..])
        }
        _ => return false,
    };
    let tail = trim(tail, &["in total", "altogether", "total"]);
    noun(items)
        && match request(tail) {
            ["price" | "cost" | "charge", "per", unit] => same_unit(items, unit),
            ["unit", "price" | "cost"]
            | ["price" | "cost" | "charge", "each"]
            | ["how", "much", "does", "each", "cost"] => true,
            _ => false,
        }
}
fn product(w: &[&str]) -> bool {
    let w = trim(
        w,
        &[
            "how much do",
            "how much does",
            "what is the total cost of",
            "what is the cost of",
            "what's the total for",
            "calculate the total for",
            "i bought",
            "i buy",
            "we buy",
            "we bought",
            "i need",
            "we need",
            "buy",
        ],
    );
    match w {
        [prefix @ .., "$", "per", unit, "for", "#", last]
            if matches!(
                prefix,
                [] | ["they", "charge"] | ["the", "store", "charges"] | ["at"]
            ) =>
        {
            same_unit(&[last], unit)
        }
        ["#", "$", rest @ ..] => {
            let Some(i) = rest.iter().position(|x| {
                matches!(
                    *x,
                    "cost" | "come" | "in" | "total" | "each" | "what" | "give" | "return"
                )
            }) else {
                return false;
            };
            noun(&rest[..i])
                && total(trim(
                    &rest[i..],
                    &[
                        "cost in total",
                        "cost altogether",
                        "cost together",
                        "cost",
                        "come to",
                        "in total",
                        "each",
                    ],
                ))
        }
        ["#", rest @ ..] => {
            let Some(i) = rest.iter().position(|x| *x == "$") else {
                return false;
            };
            let items = match &rest[..i] {
                [items @ .., "at" | "cost" | "are" | "for"] => items,
                items => items,
            };
            let after = &rest[i + 1..];
            noun(items)
                && match after {
                    ["each" | "apiece", t @ ..] => total(t),
                    ["per", unit, t @ ..] => same_unit(items, unit) && total(t),
                    _ => rest[..i].last() == Some(&"at") && total(after),
                }
        }
        _ => false,
    }
}
fn split(w: &[&str]) -> bool {
    let w = trim(w, &["we", "i", "they", "please"]);
    let active = matches!(
        w.first(),
        Some(&("split" | "share" | "divide" | "divided" | "shared"))
    );
    let w = if active { &w[1..] } else { w };
    let w = trim(w, &["a", "an", "the", "our"]);
    let Some(i) = w
        .iter()
        .position(|x| matches!(*x, "between" | "among" | "by" | "across"))
    else {
        return false;
    };
    let before = trim(
        w[..i]
            .strip_suffix(&["equally"])
            .or_else(|| w[..i].strip_suffix(&["evenly"]))
            .unwrap_or(&w[..i]),
        &["a", "the"],
    );
    let ok = match before {
        ["$", items @ .., "is", "split" | "shared" | "divided"] => items.is_empty() || noun(items),
        ["$", items @ ..] => active && (items.is_empty() || noun(items)),
        [items @ .., "of", "$"] => active && noun(items),
        _ => false,
    };
    if !ok {
        return false;
    }
    let ["#", rest @ ..] = &w[i + 1..] else {
        return false;
    };
    let rest = trim(
        rest,
        &[
            "people",
            "persons",
            "friends",
            "roommates",
            "diners",
            "guests",
            "students",
            "customers",
            "workers",
            "adults",
            "children",
            "kids",
            "siblings",
            "players",
            "travelers",
            "ways",
            "us",
        ],
    );
    let rest = trim(rest, &["equally", "evenly"]);
    matches!(
        request(rest),
        [
            "one" | "each",
            "person's" | "friend's" | "roommate's" | "diner's",
            "share"
        ] | ["one", "share"]
            | ["each", "share"]
            | ["share", "per", "person"]
            | ["amount", "per", "person"]
            | ["per", "person"]
            | ["how", "much", "does", "each", "person", "pay"]
            | ["how", "much", "does", "each", "pay"]
            | ["how", "much", "each"]
            | ["each"]
    )
}
fn change(w: &[&str]) -> Option<bool> {
    let a = w.iter().position(|x| *x == "$")?;
    let b = w.iter().rposition(|x| *x == "$")?;
    let end = trim(&w[b + 1..], &["bill", "note", "in cash"]);
    if !matches!(
        request(end),
        ["change"]
            | ["change", "due"]
            | ["how", "much", "change"]
            | ["how", "much", "change", "do", "i", "get"]
            | ["how", "much", "change", "should", "i", "get"]
            | ["how", "much", "change", "will", "i", "get", "back"]
    ) {
        return None;
    }
    let tender = |x: &[&str]| {
        let x = trim(x, &["and", "but"]);
        let x = trim(x, &["i", "we", "you", "they", "she", "he"]);
        matches!(
            x,
            ["paid" | "pay"]
                | ["paid" | "pay", "with"]
                | ["paid" | "pay", "with", "a" | "an"]
                | ["handed", "over"]
                | ["gave", "the", "cashier"]
        )
    };
    let cost = |x: &[&str]| {
        matches!(x,[item @ ..,"cost"|"costs"|"was"|"is"|"came"] if noun(item))
            || matches!(x,[item @ ..,"came","to",] if noun(item))
    };
    let mid = &w[a + 1..b];
    if cost(&w[..a]) && tender(mid) {
        Some(false)
    } else if tender(&w[..a])
        && (cost(trim(mid, &["bill and", "and", "bill"]))
            || matches!(mid, ["for", "a" | "an"] | ["bill", "for", "a" | "an"]))
    {
        Some(true)
    } else {
        None
    }
}
fn order(w: &[&str], values: &[Cash]) -> Option<Cash> {
    let w = trim(w, &["take", "apply", "use", "subtract", "start with"]);
    let w = trim(w, &["a", "an", "the"]);
    let [a, b, shipping] = values else {
        return None;
    };
    let (base, discount, rest) = match w {
        ["$", "coupon" | "discount", "off" | "from" | "to" | "on", t @ ..] => {
            let ["$", tail @ ..] = trim(t, &["a", "an", "the"]) else {
                return None;
            };
            (
                *b,
                *a,
                trim(tail, &["order", "purchase", "subtotal", "item", "bill"]),
            )
        }
        ["$", "order" | "purchase" | "subtotal" | "item" | "bill", t @ ..] => {
            let ["$", "coupon" | "discount", tail @ ..] = trim(
                trim(t, &["minus", "with", "less", "apply", "subtract"]),
                &["a", "an", "the"],
            ) else {
                return None;
            };
            (*a, *b, tail)
        }
        _ => return None,
    };
    let shipping_clause = trim(
        rest,
        &["and then add", "and add", "then add", "plus", "add"],
    );
    if shipping_clause.len() == rest.len() {
        return None;
    }
    let ["$", after @ ..] = shipping_clause else {
        return None;
    };
    let ["shipping", tail @ ..] = trim(after, &["for", "in"]) else {
        return None;
    };
    if !total(tail) {
        return None;
    }
    base.0
        .checked_sub(discount.0)?
        .checked_add(shipping.0)
        .map(Cash)
}

pub(crate) fn resolve(raw: &str) -> Option<String> {
    let text = normalize(raw)?;
    let (body, mode) = display(&text)?;
    let data = inputs(body)?;
    let w = data.words.as_slice();
    let Cash(n) = match (data.money.as_slice(), data.counts.as_slice()) {
        ([price], [Count(n)]) if *n > 0 && product(w) => Cash(price.0.checked_mul(*n)?),
        ([price], [Count(n)]) if *n > 0 && (split(w) || unit_price(w)) && price.0 % n == 0 => {
            Cash(price.0 / n)
        }
        ([a, b], []) => Cash(if change(w)? {
            a.0.checked_sub(b.0)?
        } else {
            b.0.checked_sub(a.0)?
        }),
        (values @ [_, _, _], []) => order(w, values)?,
        _ => return None,
    };
    Some(match mode {
        Display::Cents => n.to_string(),
        Display::Decimal | Display::Signed => format!(
            "{}{}.{:02}",
            if mode == Display::Signed { "$" } else { "" },
            n / 100,
            n % 100
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::resolve;
    #[test]
    fn exact_roles() {
        for (prompt, answer) in [
            ("The meal costs $8.70 and she paid with a $50 note. Give the change in cents.","4130"),
            ("I paid $12 and my book cost $4.9. What is my change in dollars?", "7.10"),
            ("How much do twenty-seven $1.05 notebooks cost altogether? With a dollar sign and 2 decimals.","$28.35"),
            ("I bought one hundred and six stamps at 35 cents each. Give the total in dollars.","37.10"),
            ("They charge $2 per ride for thirteen rides. Use a dollar sign and two decimal places.","$26.00"),
            ("Seven pencils cost $3.85 in total. What is the price per pencil in cents?", "55"),
            ("Split a $78 bill evenly between twelve friends. Give each person's share in dollars.","6.50"),
            ("Apply a $3.75 coupon to an $18 order plus $1.25 for shipping. Return the final total in cents.","1550"),
            ("An $80 purchase minus a $12 coupon plus $2.65 shipping. Give the total with two decimals.","70.65"),
        ] { assert_eq!(resolve(prompt).as_deref(),Some(answer),"{prompt}"); }
    }
    #[test]
    fn reject_incomplete_or_ambiguous() {
        for prompt in [
            "Split $40 among three people. Give each share in cents.",
            "Divide $6 among zero people. Give each share in dollars.",
            "My tea cost $7 and I paid $4. Give my change in dollars.",
            "My tea cost $7 and I paid 900 cents. Give my change in dollars.",
            "My tea cost $7 and I paid $10 plus $2. Give my change in dollars.",
            "My tea cost $7 and I paid $10. Give my change in dollars and explain.",
            "My tea cost $7 and I paid $10. Give my change in cents with two decimal places.",
            "How much do two $0.123 passes cost in total? Use a dollar sign.",
            "How much do nine $99999999999999999 passes cost in total? Use a dollar sign.",
            "How much do nine $999999999999999999 passes cost in total? Use a dollar sign.",
            "I bought five pens at $4 per box. Give the total in dollars.",
            "I bought five pens for $4. Give the total in dollars.",
            "Take a $20 coupon off a $10 order and add $18 shipping. Return the amount in dollars.",
            "Take a $2 coupon off a $10 order and add $1 shipping and tax. Return the amount in dollars.",
            "How much do two $3 passes cost? Write a poem. Use a dollar sign.",
        ] {assert_eq!(resolve(prompt),None,"{prompt}");}
    }
}
