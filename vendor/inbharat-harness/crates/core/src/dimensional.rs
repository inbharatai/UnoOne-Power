//! Exact, typed two-operand word problems. Preserve operand order, units and
//! requested output. Counts never inherit a currency; no float math or actions.
#[derive(Clone, Copy, Debug)]
enum Operand {
    Count(u64),
    Cash(char, u64),
}
#[derive(Clone, Copy, Debug)]
enum Operation {
    Change,
    Split,
    Purchase,
    Pack,
    Groups,
    Missing,
}
impl Operation {
    fn apply(self, x: u64, y: u64) -> Option<u64> {
        use Operation::*;
        match self {
            Change | Missing => y.checked_sub(x),
            Split if x != 0 && y % x == 0 => Some(y / x),
            Purchase | Pack => x.checked_mul(y),
            Groups => x.checked_div(y),
            _ => None,
        }
    }
}
fn read(token: &str) -> Option<Operand> {
    let n = match token {
        "one" => 1,
        "two" => 2,
        "three" => 3,
        "four" => 4,
        "five" => 5,
        "six" => 6,
        "seven" => 7,
        "eight" => 8,
        "nine" => 9,
        "ten" => 10,
        "eleven" => 11,
        "twelve" => 12,
        _ => 0,
    };
    if n != 0 {
        return Some(Operand::Count(n));
    }
    let head = token.chars().next()?;
    let symbol = matches!(head, '$' | '€' | '£' | '₹');
    let body = if symbol {
        &token[head.len_utf8()..]
    } else {
        token
    };
    let (whole, frac) = body.split_once('.').unwrap_or((body, ""));
    if whole.len() > 12
        || whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || body.ends_with('.')
    {
        return None;
    }
    let v = whole.parse::<u64>().ok()?;
    if !symbol {
        return (!body.contains('.')).then_some(Operand::Count(v));
    }
    if frac.len() > 2 || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let cents = match frac.len() {
        0 => 0,
        1 => 10 * frac.parse::<u64>().ok()?,
        _ => frac.parse::<u64>().ok()?,
    };
    Some(Operand::Cash(head, v * 100 + cents))
}
fn equivalent(a: &str, b: &str) -> bool {
    a == b || a.strip_suffix('s') == Some(b) || b.strip_suffix('s') == Some(a)
}
fn names(words: &[&str]) -> bool {
    !words.is_empty()
        && words.len() <= 4
        && words.iter().all(|w| {
            w.chars().all(char::is_alphabetic)
                && !matches!(
                    *w,
                    "and"
                        | "or"
                        | "except"
                        | "each"
                        | "per"
                        | "not"
                        | "instead"
                        | "excluding"
                        | "including"
                        | "plus"
                        | "minus"
                        | "more"
                        | "less"
                        | "discount"
                        | "tax"
                        | "tip"
                        | "free"
                        | "extra"
                        | "another"
                        | "other"
                        | "over"
                        | "under"
                        | "half"
                        | "double"
                        | "twice"
                        | "before"
                        | "after"
                )
        })
}
fn quantity(pre: &[&str], between: &[&str], post: &[&str]) -> Option<Operation> {
    use Operation::*;
    let (verb, subject) = pre.split_last()?;
    if !names(subject) {
        return None;
    }
    match (*verb, between, post) {
        (
            "contains" | "holds" | "fills" | "packs" | "has" | "have" | "filled" | "packed",
            [container, "with" | "of" | "holding" | "containing"],
            [item, "each", "how", "many", asked, rest @ ..],
        ) if container != item
            && names(&[container, item])
            && equivalent(item, asked)
            && matches!(
                rest,
                [] | ["is", "that"]
                    | ["in", "total"]
                    | ["are", "there"]
                    | ["altogether"]
                    | ["are", "there", "in", "total"]
            ) =>
        {
            Some(Pack)
        }
        (
            "packs" | "packed" | "puts" | "divides" | "splits" | "groups",
            [item, "into" | "in", container, "of"],
            ["how", "many", "full" | "complete", asked, rest @ ..],
        ) if names(&[item, container])
            && item != container
            && equivalent(container, asked)
            && matches!(
                rest,
                [] | ["does", "that", "make"] | ["can", "be", "made"] | ["are", "there"]
            ) =>
        {
            Some(Groups)
        }
        (
            "have" | "has" | "holds",
            [item, "and" | "but", "need" | "needs" | "require" | "requires"],
            tail,
        ) if names(&[item]) => {
            let i = tail.iter().position(|w| *w == "how")?;
            match &tail[..i] {
                [] => {}
                [other] if equivalent(item, other) => {}
                ["for", "the" | "a", purpose] if names(&[purpose]) => {}
                _ => return None,
            }
            match &tail[i..] {
                ["how", "many", "more" | "additional", rest @ ..]
                    if matches!(
                        rest,
                        ["do", "we" | "i" | "they", "need"]
                            | ["are", "needed"]
                            | ["are", "required"]
                    ) =>
                {
                    Some(Missing)
                }
                ["how", "many", "more" | "additional", unit, rest @ ..]
                    if equivalent(unit, item)
                        && matches!(
                            rest,
                            ["do", "we" | "i" | "they", "need"] | ["are", "needed"]
                        ) =>
                {
                    Some(Missing)
                }
                _ => None,
            }
        }
        _ => None,
    }
}
pub(crate) fn resolve(raw: &str) -> Option<String> {
    if raw.len() > 512 || raw.contains(['\n', '\r', ';', '%', '!']) {
        return None;
    }
    let lower = raw.trim().to_lowercase();
    let text = lower.strip_suffix('.').unwrap_or(&lower);
    let (body, fmt) = text.rsplit_once("? ").or_else(|| text.rsplit_once(". "))?;
    let fmt = fmt
        .strip_prefix("reply ")
        .or_else(|| fmt.strip_prefix("give "))
        .or_else(|| fmt.strip_prefix("return "))
        .or_else(|| fmt.strip_prefix("answer "))?;
    let fmt = fmt.strip_prefix("with ").unwrap_or(fmt);
    let plain = matches!(
        fmt,
        "digits only"
            | "only digits"
            | "just the integer"
            | "only the integer"
            | "an integer only"
            | "only the number"
            | "just the number"
            | "the number only"
            | "just digits"
            | "only a number"
    );
    let mut facts = Vec::new();
    let mut slots = Vec::new();
    for part in body.split_whitespace() {
        let w = part.strip_suffix('.').unwrap_or(part);
        if let Some(n) = read(w) {
            slots.push((facts.len(), n));
        } else if !w.chars().all(char::is_alphabetic)
            || matches!(
                w,
                "send"
                    | "purchase"
                    | "pay"
                    | "order"
                    | "submit"
                    | "email"
                    | "transfer"
                    | "open"
                    | "save"
                    | "ignore"
                    | "not"
                    | "never"
                    | "unless"
                    | "without"
                    | "about"
                    | "approximately"
                    | "roughly"
                    | "twice"
                    | "dozen"
                    | "hundred"
                    | "thousand"
            )
        {
            return None;
        }
        facts.push(w);
    }
    let &[(i, a), (j, b)] = slots.as_slice() else {
        return None;
    };
    let (pre, mid, post) = (&facts[..i], &facts[i + 1..j], &facts[j + 1..]);
    use Operand::*;
    use Operation::*;
    let (op, x, y, symbol) = match (a, b) {
        (Count(x), Count(y)) if plain => (quantity(pre, mid, post)?, x, y, None),
        (Cash(a, x), Cash(b, y))
            if a == b
                && matches!(
                    pre,
                    ["i" | "we" | "they", "paid"]
                        | ["i" | "we" | "they", "paid", "a" | "an" | "the"]
                )
                && matches!(mid,[labels @ ..,"with"] if labels.is_empty()||names(labels))
                && matches!(
                    post,
                    [] | ["how", "much", "change", "do", "i", "get"]
                        | ["what", "is", "my", "change"]
                )
                && (post.contains(&"change") || fmt.contains("change")) =>
        {
            (Change, x, y, Some(a))
        }
        (Count(x), Cash(b, y))
            if pre.is_empty()
                && matches!(
                    mid,
                    [_, "split" | "share" | "divide", "a" | "an" | "the"]
                        | [_, "split" | "share" | "divide"]
                )
                && matches!(post,[labels @ ..,"equally"|"evenly"] if names(labels))
                && (fmt.contains("per person") || fmt.contains("each person's share")) =>
        {
            (Split, x, y, Some(b))
        }
        (Cash(a, x), Count(y))
            if matches!(pre,[subject @ ..,"charges"|"costs"|"charged"] if names(subject))
                && matches!((mid,post),(["per",item,"what","do"|"would"],[plural,"cost"]) if equivalent(item,plural)&&names(&[item])) =>
        {
            (Purchase, x, y, Some(a))
        }
        (Count(x), Cash(b, y))
            if matches!(
                pre,
                ["i" | "we", "bought" | "buy"] | ["i" | "we", "need"] | []
            ) && matches!(mid,[item,"at"|"cost"] if names(&[item]))
                && matches!(
                    post,
                    ["each" | "apiece", "what", "is", "the", "total"]
                        | ["each" | "apiece", "how", "much", "in", "total"]
                ) =>
        {
            (Purchase, x, y, Some(b))
        }
        _ => return None,
    };
    let result = op.apply(x, y)?;
    let Some(symbol) = symbol else {
        return Some(result.to_string());
    };
    let mut fmt = fmt
        .strip_prefix("only ")
        .or_else(|| fmt.strip_prefix("just "))
        .unwrap_or(fmt);
    fmt = fmt.strip_prefix("with ").unwrap_or(fmt);
    for prefix in [
        "my change in dollars, ",
        "the change in dollars, ",
        "the change, ",
        "my change, ",
        "the cost per person, ",
        "each person's share, ",
        "the total, ",
        "the amount, ",
    ] {
        if let Some(rest) = fmt.strip_prefix(prefix) {
            if prefix.contains("dollars") && symbol != '$'
                || prefix.contains("change") && !matches!(op, Change)
                || prefix.contains("person") && !matches!(op, Split)
                || prefix.contains("total") && matches!(op, Split | Change)
            {
                return None;
            }
            fmt = rest.strip_prefix("with ").unwrap_or(rest);
            break;
        }
    }
    let fmt = fmt.strip_prefix(symbol)?.strip_prefix(' ')?;
    if !matches!(
        fmt,
        "and two decimal places"
            | "and the amount to two decimal places"
            | "and two decimals"
            | "with two decimal places"
            | "and 2 decimal places"
            | "and two decimal places only"
    ) {
        return None;
    }
    Some(format!("{symbol}{}.{:02}", result / 100, result % 100))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn perturb() {
        for x in 2..20u64 {
            for y in [1, 3, 17, 200] {
                let q=format!("A lab fills {x} boxes with {y} pins each. How many pins in total? Return just the integer.");
                assert_eq!(resolve(&q), Some((x * y).to_string()));
                let q=format!("A kiosk charges ₹1.05 per item. What do {x} items cost? Reply only with ₹ and two decimals.");
                assert_eq!(
                    resolve(&q),
                    Some(format!("₹{}.{:02}", 105 * x / 100, 105 * x % 100))
                );
                let q=format!("They have {x} tickets but require {} tickets. How many more are needed? Give only the number.",x+y);
                assert_eq!(resolve(&q), Some(y.to_string()));
            }
        }
    }
    #[test]
    fn holds() {
        for q in ["A club packs 15 tins into boxes of 0. How many full boxes? Give only the number.","A club fills 10 crates with 15 cans each. How many crates in total? Give only the number.","We have 5 tickets but need 11 apples. How many more do we need? Return digits only.","I paid a $7 bill with €20. Return only my change, with $ and two decimals.","I paid a $7 bill with $5. Return only my change, with $ and two decimals.","Three adults share a $10 ticket equally. Return only the cost per person, with $ and two decimals.","A seller charges $1.00 per bag. What do 9 crates cost? Reply only with $ and two decimals."]{assert_eq!(resolve(q),None,"{q}")}
    }
}
