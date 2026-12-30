//! Closed arithmetic grammar: labels establish the roles of both operands.
//! No product lookup, implied rates, monetary actions or exchange rates.
use crate::everyday::{decimal, fmt, portion, SCALE};

const HUNDRED: i128 = 100 * SCALE;

// Keep fractional scaled units until display (including inverse tax). Like
// everyday, require an exact answer unless rounding was explicitly requested.
struct Value(i128, i128);
impl Value {
    fn render(self, cents: bool) -> Option<String> {
        let Self(n, d) = self;
        if d <= 0 {
            return None;
        }
        if !cents {
            return (n % d == 0).then(|| fmt(n / d));
        }
        let unit = d.checked_mul(SCALE / 100)?;
        let rounded = n.abs().checked_add(unit / 2)? / unit;
        let sign = if n < 0 && rounded != 0 { "-" } else { "" };
        Some(format!("{sign}{}.{:02}", rounded / 100, rounded % 100))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Tax,
    Tip,
    Discount,
    Increase,
    Decrease,
}
#[derive(Clone, Copy, PartialEq)]
enum Want {
    Part,
    Before,
    After,
}
use Kind::*;
use Want::*;

fn adjustment(base: i128, rate: i128, kind: Kind, inclusive: bool, want: Want) -> Option<Value> {
    let down = matches!(kind, Discount | Decrease);
    if down && rate > HUNDRED {
        return None;
    }
    let factor = if down { HUNDRED - rate } else { HUNDRED + rate };
    if inclusive {
        return match want {
            Before => Some(Value(base.checked_mul(HUNDRED)?, factor)),
            Part => Some(Value(base.checked_mul(rate)?, factor)),
            After => None,
        };
    }
    if want == Before {
        return None;
    }
    if let Some(delta) = portion(&fmt(base), &format!("{}%", fmt(rate))) {
        return Some(Value(
            if want == Part {
                delta
            } else if down {
                base - delta
            } else {
                base + delta
            },
            1,
        ));
    }
    Some(Value(
        base.checked_mul(if want == Part { rate } else { factor })?,
        HUNDRED,
    ))
}

fn ask(s: &str) -> &str {
    let s = [
        "what is ",
        "what are ",
        "what would be ",
        "what's ",
        "what was ",
        "what will be ",
        "how many dollars is ",
        "how much is ",
        "how much was ",
        "calculate ",
        "compute ",
        "find ",
    ]
    .iter()
    .find_map(|p| s.strip_prefix(p))
    .unwrap_or(s);
    s.strip_prefix("its ")
        .or_else(|| s.strip_prefix("the "))
        .or_else(|| s.strip_prefix("a "))
        .unwrap_or(s)
}

fn target(s: &str, kind: Kind) -> Option<Want> {
    match (kind, ask(s)) {
        (
            Tax,
            "tax"
            | "tax amount"
            | "tax included"
            | "included tax"
            | "amount of tax"
            | "how much tax"
            | "how much tax is included"
            | "how much is tax",
        )
        | (Tip, "tip" | "tip amount" | "how much tip")
        | (
            Discount,
            "discount"
            | "discount amount"
            | "savings"
            | "how much do i save"
            | "how much money will i save"
            | "how much will i save"
            | "how much money do i save"
            | "how much did i save"
            | "how much is saved"
            | "how much do you save",
        )
        | (Increase, "increase")
        | (Decrease, "decrease") => Some(Part),
        (
            Tax,
            "price before tax"
            | "amount before tax"
            | "pre-tax price"
            | "subtotal"
            | "base price"
            | "price excluding tax"
            | "pre-tax amount"
            | "pretax price",
        )
        | (Discount, "original price" | "price before discount" | "regular price")
        | (
            Tip,
            "bill before tip" | "amount before tip" | "total before tip" | "original bill"
            | "subtotal",
        )
        | (Increase | Decrease, "original price" | "original amount" | "original value")
        | (_, "starting price") => Some(Before),
        (
            Tax,
            "price including tax"
            | "price after tax"
            | "total with tax"
            | "total including tax"
            | "total after tax"
            | "total including the tax",
        )
        | (
            Tip,
            "total with tip"
            | "total including tip"
            | "total after tip"
            | "total including the tip",
        )
        | (
            Discount,
            "discounted price"
            | "sale price"
            | "sale price before tax"
            | "discounted price before tax"
            | "final price before tax"
            | "price after discount"
            | "price after the discount"
            | "what will i pay before tax"
            | "how much will i pay before tax"
            | "what will i pay"
            | "how much do i pay",
        )
        | (
            _,
            "total" | "final price" | "total price" | "final bill" | "new price" | "final cost"
            | "total cost" | "final amount" | "total amount" | "new amount" | "new value",
        ) => Some(After),
        _ => None,
    }
}

// Only consume a description as the subject of an explicit price statement.
fn price(s: &str) -> bool {
    let s = s
        .strip_prefix("the ")
        .or_else(|| s.strip_prefix("a "))
        .or_else(|| s.strip_prefix("an "))
        .unwrap_or(s);
    if matches!(
        s,
        "#" | "price is #"
            | "price was #"
            | "original price is #"
            | "original price was #"
            | "sale price is #"
            | "sale price was #"
            | "final price is #"
            | "bill is #"
            | "bill was #"
            | "my bill is #"
            | "your bill is #"
            | "total is #"
            | "subtotal is #"
            | "cost is #"
            | "# bill"
            | "# meal"
            | "# item"
            | "# purchase"
            | "# order"
            | "# price"
    ) {
        return true;
    }
    if let Some(noun) = s.strip_prefix("# ") {
        return product(noun);
    }
    [
        " marked #",
        " marked at #",
        " priced at #",
        " costs #",
        " cost #",
        " is priced at #",
        " is #",
        " was #",
    ]
    .iter()
    .any(|suffix| {
        s.strip_suffix(suffix).is_some_and(|noun| {
            product(noun)
                || matches!(noun, "it" | "subtotal")
                || (!matches!(*suffix, " is #" | " was #") && item_name(noun))
        })
    })
}

// Only allow an open item name in a strong role such as "a ... costs #"
// or "# ... is % off". Bare copulas need a known price-bearing subject.
fn item_name(noun: &str) -> bool {
    noun.len() >= 2
        && noun.bytes().all(|b| b.is_ascii_alphabetic())
        && !matches!(
            noun,
            "not"
                | "never"
                | "no"
                | "or"
                | "and"
                | "if"
                | "send"
                | "transfer"
                | "pay"
                | "buy"
                | "sell"
                | "invest"
                | "maybe"
                | "about"
                | "only"
                | "tax"
                | "discount"
                | "tip"
                | "total"
                | "savings"
                | "after"
                | "before"
                | "including"
                | "plus"
                | "minus"
                | "without"
                | "with"
        )
}
fn product(noun: &str) -> bool {
    matches!(
        noun,
        "item"
            | "product"
            | "order"
            | "purchase"
            | "ticket"
            | "shirt"
            | "jacket"
            | "book"
            | "bag"
            | "pair of shoes"
            | "service"
            | "meal"
            | "dinner"
            | "lunch"
            | "bill"
            | "cafe bill"
            | "restaurant bill"
            | "subscription"
            | "monthly rent"
            | "rent"
            | "fee"
            | "salary"
    )
}

// Allow a named object in the scope of a stated coupon, tax or markdown.
// Do not discard an arbitrary trailing word from a completed direct request.
fn priced_item(s: &str) -> bool {
    price(s)
        || ["# ", "a # ", "an # "]
            .iter()
            .any(|p| s.strip_prefix(p).is_some_and(item_name))
}

fn rate_facts(s: &str) -> Option<(Kind, bool)> {
    let s = s.strip_prefix("the ").unwrap_or(s);
    for (prefix, k) in [
        ("after % discount ", Discount),
        ("after % off ", Discount),
        ("after % tax ", Tax),
        ("after % increase ", Increase),
        ("after % decrease ", Decrease),
    ] {
        if let Some(item) = s.strip_prefix(prefix) {
            let item = if k == Discount {
                item.strip_suffix(" before tax").unwrap_or(item)
            } else {
                item
            };
            return price(item).then_some((k, true));
        }
    }
    let offer = s
        .strip_prefix("i have % ")
        .or_else(|| s.strip_prefix("i use % "))
        .or_else(|| s.strip_prefix("you have % "))
        .or_else(|| s.strip_prefix("% "));
    if let Some(item) = offer.and_then(|x| {
        x.strip_prefix("coupon for ")
            .or_else(|| x.strip_prefix("coupon on "))
            .or_else(|| x.strip_prefix("discount on "))
    }) {
        return priced_item(item).then_some((Discount, false));
    }
    if let Some((store, item)) = s.split_once(" charges % tax on ") {
        if !store
            .strip_prefix("a ")
            .or_else(|| store.strip_prefix("an "))
            .unwrap_or(store)
            .split_whitespace()
            .all(item_name)
        {
            return None;
        }
        return (matches!(
            store.split_whitespace().last()?,
            "store" | "shop" | "restaurant" | "cafe" | "market" | "hotel"
        ) && store.split_whitespace().count() <= 2
            && !store.contains(['#', '%'])
            && priced_item(item))
        .then_some((Tax, false));
    }
    // A price can precede its item ("a # ... is % off"). Split the
    // labeled adjustment before trying the conventional subject-first form.
    for (tail, k) in [
        (" is % off", Discount),
        (" is discounted by %", Discount),
        (" with % off", Discount),
        (" with % discount", Discount),
        (" plus % tax", Tax),
        (" with % tax", Tax),
        (" plus % tip", Tip),
    ] {
        if let Some(item) = s.strip_suffix(tail) {
            if ["# ", "a # ", "an # "]
                .iter()
                .any(|prefix| item.starts_with(prefix))
                && priced_item(item)
            {
                return Some((k, false));
            }
        }
    }
    let (head, tail) = s.split_once('#')?;
    let base = format!("{head}#");
    if !price(&base) {
        return None;
    }
    let t = tail.trim_start();
    if matches!(
        base.as_str(),
        "total is #" | "final price is #" | "sale price is #" | "sale price was #"
    ) && !matches!(
        t.split_whitespace().next(),
        Some("including" | "inclusive" | "includes" | "after")
    ) && t != "with % tax included"
    {
        return None;
    }
    let t = t.strip_prefix("and ").unwrap_or(t);
    match t {
        "including % tax"
        | "includes % tax"
        | "inclusive of % tax"
        | "with % tax included"
        | "after % tax"
        | "including tax at %" => Some((Tax, true)),
        "before % tax"
        | "excluding % tax"
        | "plus % tax"
        | "with % tax"
        | "tax is %"
        | "tax rate is %"
        | "before tax and tax is %"
        | "before tax tax is %"
        | "before tax and tax rate is %"
        | "before tax tax rate is %" => Some((Tax, false)),
        "including % tip" | "includes % tip" | "after % tip" | "with % tip included" => {
            Some((Tip, true))
        }
        "plus % tip" | "with % tip" | "tip is %" | "before % tip" | "i tip %" | "you tip %" => {
            Some((Tip, false))
        }
        "after % discount" | "after % off" | "after being discounted by %" => {
            Some((Discount, true))
        }
        "with % discount"
        | "before % discount"
        | "discount is %"
        | "is % off"
        | "is on sale for % off"
        | "is on sale at % off"
        | "it is % off"
        | "is discounted by %"
        | "it is discounted by %"
        | "with % off"
        | "minus %" => Some((Discount, false)),
        "after % increase" => Some((Increase, true)),
        "after % decrease" => Some((Decrease, true)),
        "rises by %" | "increases by %" | "it increases by %" | "with % increase" => {
            Some((Increase, false))
        }
        "drops by %" | "falls by %" | "decreases by %" | "it decreases by %"
        | "with % decrease" => Some((Decrease, false)),
        _ => None,
    }
}

fn rate_request(s: &str) -> Option<(Kind, bool, Want)> {
    for (subject, unit) in [
        ("monthly rent", "rent"),
        ("rent", "rent"),
        ("salary", "salary"),
        ("monthly salary", "salary"),
        ("price", "price"),
        ("cost", "cost"),
        ("fee", "fee"),
        ("monthly fee", "fee"),
    ] {
        if let Some(rest) = s.strip_prefix(subject).and_then(|x| x.strip_prefix(' ')) {
            for (verb, k) in [
                ("rises", Increase),
                ("increases", Increase),
                ("falls", Decrease),
                ("decreases", Decrease),
                ("drops", Decrease),
            ] {
                for facts in [
                    format!("{verb} by % from # "),
                    format!("{verb} from # by % "),
                ] {
                    if let Some(q) = rest.strip_prefix(&facts) {
                        if ask(q) == format!("new {unit}")
                            || ask(q) == format!("new {subject}")
                            || ask(q) == "new amount"
                        {
                            return Some((k, false, After));
                        }
                    }
                }
            }
        }
    }
    let q = ask(s);
    match q {
        "% of #" | "% of # bill" => return Some((Increase, false, Part)),
        "# plus % tax"
        | "total on # with % tax"
        | "add % tax to #"
        | "total after % tax on #"
        | "total with % tax on #" => return Some((Tax, false, After)),
        "# plus % tip" | "add % tip to #" | "total after % tip on #" | "total with % tip on #" => {
            return Some((Tip, false, After))
        }
        "% off #"
        | "take % off #"
        | "# after % discount"
        | "# minus %"
        | "price after % discount on #"
        | "sale price after % discount on #"
        | "# with % off"
        | "sale price after % off #"
        | "discounted price of # at % off" => return Some((Discount, false, After)),
        "increase # by %" | "# increased by %" | "add % to #" => {
            return Some((Increase, false, After))
        }
        "decrease # by %" | "reduce # by %" | "# decreased by %" | "subtract % from #" => {
            return Some((Decrease, false, After))
        }
        _ => {}
    }
    for (prefix, k, w) in [
        ("% tip on ", Tip, Part),
        ("% tip for ", Tip, Part),
        ("total after % tip on ", Tip, After),
        ("total after % tax on ", Tax, After),
        ("total including % tip on ", Tip, After),
        ("total including % tax on ", Tax, After),
        ("total with % tip on ", Tip, After),
        ("total with % tax on ", Tax, After),
        ("price after % discount on ", Discount, After),
        ("sale price after % discount on ", Discount, After),
        ("tip of % on ", Tip, Part),
        ("% tax on ", Tax, Part),
        ("tax of % on ", Tax, Part),
        ("% discount on ", Discount, Part),
        ("savings from % off ", Discount, Part),
    ] {
        if let Some(rest) = q.strip_prefix(prefix) {
            if price(rest) {
                return Some((k, false, w));
            }
        }
    }
    // Separate the requested quantity from its facts in either order.
    for (i, _) in s.match_indices(' ') {
        let (left, right) = (&s[..i], &s[i + 1..]);
        if let Some((k, incl)) = rate_facts(left) {
            if let Some(w) = target(right, k) {
                return Some((k, incl, w));
            }
        }
        if let Some(rest) = right
            .strip_prefix("on ")
            .or_else(|| right.strip_prefix("for "))
            .or_else(|| right.strip_prefix("of "))
        {
            if let Some((k, incl)) = rate_facts(rest) {
                if let Some(w) = target(left, k) {
                    return Some((k, incl, w));
                }
            }
        }
        if price(left) {
            match ask(right) {
                "% tip" | "tip at %" => return Some((Tip, false, Part)),
                "% tax" | "tax at %" => return Some((Tax, false, Part)),
                "total after % tip" | "total with % tip" | "total including % tip" => {
                    return Some((Tip, false, After))
                }
                "total after % tax"
                | "total with % tax"
                | "total including % tax"
                | "price after % tax" => return Some((Tax, false, After)),
                "price after % discount"
                | "sale price after % discount"
                | "final price after % discount" => return Some((Discount, false, After)),
                _ => {}
            }
        }
    }
    None
}

// A percentage of a counted population must itself be a whole count. Keep
// the unit attached through the question; do not substitute a different noun.
fn count_unit(s: &str) -> bool {
    s.ends_with('s')
        && item_name(s)
        && !matches!(
            s,
            "dollars"
                | "cents"
                | "euros"
                | "pounds"
                | "rupees"
                | "times"
                | "less"
                | "plus"
                | "minus"
                | "is"
                | "as"
        )
}
fn counted_part(s: &str, base: i128, p: i128) -> Option<Value> {
    let (context, tail) = s.split_once("% of # ")?;
    let direct = matches!(
        context,
        "" | "what is " | "what's " | "calculate " | "find "
    );
    if !direct {
        let (who, action) = context.trim_end().split_once(' ')?;
        if !matches!(
            who,
            "we" | "we're" | "they" | "they're" | "i" | "i'm" | "you" | "you're"
        ) || !matches!(
            action.strip_prefix("are ").unwrap_or(action),
            "set aside"
                | "setting aside"
                | "reserved"
                | "reserving"
                | "using"
                | "used"
                | "allocated"
                | "allocating"
                | "sold"
                | "selected"
                | "saving"
                | "saved"
        ) {
            return None;
        }
    }
    let mut tokens = tail.split_whitespace();
    let unit = tokens.next()?;
    if !count_unit(unit) || base % SCALE != 0 || p > HUNDRED {
        return None;
    }
    let rest: Vec<_> = tokens.collect();
    match rest.as_slice() {
        [] if direct => (),
        [purpose @ .., "how", "many", q, "is" | "was", "that"] if *q == unit => {
            if !purpose.is_empty() {
                let purpose = purpose.strip_prefix(&["for"])?;
                let purpose = match purpose {
                    ["a" | "an" | "the", x @ ..] => x,
                    x => x,
                };
                if !(1..=2).contains(&purpose.len())
                    || !purpose.iter().all(|x| {
                        item_name(x) && !matches!(*x, "each" | "per" | "every" | "another")
                    })
                {
                    return None;
                }
            }
        }
        _ => return None,
    }
    let n = base.checked_mul(p)?;
    (n % (HUNDRED * SCALE) == 0).then_some(Value(n, HUNDRED))
}

// A stated part and its share establish the whole, not an adjustment.
fn known_part(s: &str, part: i128, p: i128) -> Option<Value> {
    let (subject, body) = s.split_once("% of ")?;
    let words: Vec<_> = subject.split_whitespace().collect();
    match words.as_slice() {
        ["#", "is" | "represents"] | [] => (),
        [who, "raised" | "collected" | "reached" | "spent" | "saved"] if item_name(who) => (),
        _ => return None,
    }
    let body = body
        .split_once(' ')
        .and_then(|(a, b)| matches!(a, "the" | "its" | "our" | "my" | "their").then_some(b))
        .unwrap_or(body);
    let body = body.strip_prefix("fundraising ").unwrap_or(body);
    let (unit, rest) = body.split_once(' ')?;
    if !matches!(unit, "budget" | "goal" | "target" | "total" | "amount") {
        return None;
    }
    let q = if s.starts_with('#') {
        rest
    } else {
        rest.strip_prefix("equivalently # ")
            .or_else(|| rest.strip_prefix("is # "))
            .or_else(|| rest.strip_prefix("which is # "))?
    };
    let q = ask(q);
    let q = q
        .strip_prefix("full ")
        .or_else(|| q.strip_prefix("total "))
        .or_else(|| q.strip_prefix("original "))
        .unwrap_or(q);
    (q.strip_prefix("fundraising ").unwrap_or(q) == unit && p > 0)
        .then_some(Value(part.checked_mul(HUNDRED)?, p))
}

// Distinguish an absolute change from a rate on the old baseline. Require
// matching agent and activity when the two observations are separate clauses.
fn observed_change(s: &str, old: i128, new: i128, currency: Option<char>) -> Option<Value> {
    for (i, _) in s.match_indices(' ') {
        let q = ask(&s[i + 1..]);
        let q = q
            .strip_prefix("give the ")
            .or_else(|| q.strip_prefix("give "))
            .unwrap_or(q);
        let request = q.strip_prefix("percent ").unwrap_or(q);
        let delta = match request {
            "increase" if new >= old => new - old,
            "decrease" if old >= new => old - new,
            "change" => new - old,
            _ => continue,
        };
        let facts = &s[..i];
        let facts = if let Some(place) = facts.strip_prefix("at the ") {
            let (noun, rest) = place.split_once(' ')?;
            if !item_name(noun) {
                return None;
            }
            rest
        } else {
            facts
        };
        let words: Vec<_> = facts.split_whitespace().collect();
        match words.as_slice() {
            [noun, "went" | "changed", "from", "#", "to", "#"] if item_name(noun) => (),
            [who, "used", "to", verb, "#", unit, freq @ .., "now", agent, action, "#"]
                if currency.is_none()
                    && old % SCALE == 0
                    && new % SCALE == 0
                    && who == agent
                    && verb == action
                    && matches!(*who, "we" | "they" | "i" | "you")
                    && matches!(
                        *verb,
                        "make"
                            | "produce"
                            | "sell"
                            | "serve"
                            | "ship"
                            | "process"
                            | "receive"
                            | "use"
                    )
                    && count_unit(unit)
                    && matches!(
                        freq,
                        [] | [
                            "each" | "every" | "per",
                            "morning" | "evening" | "day" | "week" | "month" | "year" | "hour"
                        ]
                    ) =>
            {
                ()
            }
            _ => continue,
        }
        return if q.starts_with("percent ") {
            Some(Value(delta.checked_mul(HUNDRED)?, old))
        } else {
            Some(Value(delta, 1))
        };
    }
    None
}

// Compose two explicitly ordered adjustments. No assumption that a tip
// and tax, or two unordered offers, share a base or are cumulative.
fn chained(s: &str, base: i128, x: i128, y: i128) -> Option<(Value, bool)> {
    let (facts, q) = s.rsplit_once('%')?;
    let (desc, tail) = facts.split_once('%')?;
    let (first, second, question) = if let Some((offer, owner)) = tail.split_once(" after ") {
        if !matches!(desc, "i have " | "you have " | "" | "a " | "an ")
            || !matches!(
                offer.trim(),
                "coupon that applies" | "discount that applies" | "coupon" | "discount"
            )
        {
            return None;
        }
        let owner = owner.trim().strip_prefix("the ").unwrap_or(owner.trim());
        if !matches!(owner, "" | "shop's" | "store's" | "seller's" | "retailer's") {
            return None;
        }
        let rest = q
            .trim_start()
            .strip_prefix("markdown on ")
            .or_else(|| q.trim_start().strip_prefix("discount on "))?;
        let pos = rest
            .rmatch_indices(' ')
            .find_map(|(i, _)| priced_item(&rest[..i]).then_some(i))?;
        (Discount, Discount, &rest[pos + 1..])
    } else {
        let (before, step) = [" and then ", " then ", " followed by "]
            .iter()
            .find_map(|sep| tail.split_once(sep))?;
        let left = format!("{desc}%{before}");
        let left = left.as_str();
        let (k, false) = rate_facts(left).or_else(|| match left {
            "take % off #" | "% off #" => Some((Discount, false)),
            "increase # by %" => Some((Increase, false)),
            "decrease # by %" => Some((Decrease, false)),
            _ => None,
        })?
        else {
            return None;
        };
        let (second, question) = match step.trim() {
            "" => {
                let (label, question) = q.trim().split_once(' ')?;
                let second = match label {
                    "discount" | "off" | "markdown" => Discount,
                    "tax" if k == Discount => Tax,
                    "increase" => Increase,
                    "decrease" => Decrease,
                    _ => return None,
                };
                (second, question)
            }
            "rises by" | "increases by" => (Increase, q.trim()),
            "falls by" | "drops by" | "decreases by" => (Decrease, q.trim()),
            "is discounted by" => (Discount, q.trim()),
            _ => return None,
        };
        if matches!(k, Tip | Tax) {
            return None;
        }
        (k, second, question)
    };
    let factor = |k, rate| {
        if matches!(k, Discount | Decrease) {
            (rate <= HUNDRED).then_some(HUNDRED - rate)
        } else {
            Some(HUNDRED + rate)
        }
    };
    let product = factor(first, x)?.checked_mul(factor(second, y)?)?;
    let denom = HUNDRED * HUNDRED;
    let question = ask(question);
    let down = first == Discount && second == Discount;
    let bare = question
        .strip_suffix(" altogether")
        .or_else(|| question.strip_suffix(" in total"))
        .unwrap_or(question);
    let saved = matches!(bare, "savings" | "total savings")
        || ["how much ", "how much money ", "how many dollars "]
            .iter()
            .any(|prefix| {
                bare.strip_prefix(prefix).is_some_and(|request| {
                    matches!(
                        request,
                        "do i save" | "will i save" | "did i save" | "do you save" | "is saved"
                    )
                })
            });
    let change = product - denom;
    // Rate questions have no currency dimension. Require a nonzero baseline.
    let relative = match question {
        "net percent change" | "overall percent change" | "percent change" => Some(change),
        "net percent increase" | "overall percent increase" if change >= 0 => Some(change),
        "net percent decrease" | "overall percent decrease" if change <= 0 => Some(-change),
        "effective discount percent"
        | "overall percent discount"
        | "total percent discount"
        | "what percent do i save"
            if down =>
        {
            Some(-change)
        }
        _ => None,
    };
    if let Some(relative) = relative {
        return (base != 0).then_some((Value(relative.checked_mul(HUNDRED)?, denom), true));
    }
    let coefficient = if matches!(question, "net change" | "change in price") {
        change
    } else if down && saved {
        denom - product
    } else if matches!(
        question,
        "total" | "final amount" | "final price" | "new price" | "new value" | "how much do i pay"
    ) {
        product
    } else {
        return None;
    };
    Some((Value(base.checked_mul(coefficient)?, denom), false))
}

fn pair(s: &str, a: i128, b: i128, money: &[bool]) -> Option<Value> {
    // In "pay # for #", the object can be a count. A currency inferred
    // from the tender or output clause is not evidence of a second price.
    let [first_price, second_price] = *money else {
        return None;
    };
    let q = ask(s);
    let pct = |n: i128, d: i128| Some(Value(n.checked_mul(HUNDRED)?, d));
    let diff = |n: i128, d: i128| (n >= d).then_some(Value(n - d, 1));
    match q {
        "what percent of # is represented by #"
        | "what percent of # is #"
        | "what percent of # does # represent" => return pct(b, a),
        "# represents what percent of #"
        | "# is what percent of #"
        | "# is what percent of # total"
        | "what percent is # of #"
        | "what percent is # out of #"
        | "# out of # as a percent"
        | "# as a percent of #"
        | "ratio of # to # as a percent"
        | "what percent is # out of # total" => return pct(a, b),
        "percent increase from # to #" if b >= a => return pct(b - a, a),
        "percent decrease from # to #" | "percent discount from # to #" if b <= a => {
            return pct(a - b, a)
        }
        "percent change from # to #" => return pct(b - a, a),
        "change from # on # purchase" => return diff(a, b),
        "change from # for #"
        | "change if i pay # for #"
        | "how much change do i get if i pay # for #"
        | "how much change should i get if i pay # for #"
            if second_price =>
        {
            return diff(a, b)
        }
        "change for # paid with #" if first_price => return diff(b, a),
        "change on # purchase paid with #" => return diff(b, a),
        _ => {}
    }
    for (i, _) in s.match_indices(' ') {
        let (facts, question) = (&s[..i], ask(&s[i + 1..]));
        if matches!(
            question,
            "change"
                | "how much change"
                | "how much change do i get"
                | "how much change should i get"
                | "how much change do i get back"
                | "how much change will i get"
                | "how much change is due"
                | "how much change do you get"
        ) {
            if second_price
                && matches!(
                    facts,
                    "i paid # for #"
                        | "i pay # for #"
                        | "you pay # for #"
                        | "i paid # for # item"
                        | "you pay # for # item"
                        | "i pay # for # item"
                )
                || matches!(facts, "you pay # for # purchase" | "i pay # for # purchase")
            {
                return diff(a, b);
            }
            for payment in [
                " i pay #",
                " i paid #",
                " i pay with #",
                " i paid with #",
                " you pay #",
                " you pay with #",
                " paid #",
                " paid with #",
            ] {
                if let Some(base) = facts.strip_suffix(payment) {
                    let base = base.strip_suffix(" and").unwrap_or(base);
                    if (base != "#" || first_price) && price(base) {
                        return diff(b, a);
                    }
                }
            }
        }
        if let Some(subject) = facts
            .strip_suffix(" dropped from # to #")
            .or_else(|| facts.strip_suffix(" fell from # to #"))
        {
            let noun = subject
                .strip_prefix("a ")
                .or_else(|| subject.strip_prefix("an "))
                .unwrap_or(subject);
            if b > a || !(product(noun) || item_name(noun)) {
                return None;
            }
            if target(question, Discount) == Some(Part) {
                return diff(a, b);
            }
            if question == "percent change" {
                return pct(b - a, a);
            }
            if matches!(
                question,
                "what percent of the original price did i save"
                    | "what percent did i save"
                    | "percent discount"
                    | "percent decrease"
                    | "what percent off"
            ) {
                return pct(a - b, a);
            }
        }
        match facts {
            "original price is # and sale price is #"
            | "original price was # and sale price is #"
            | "original price is # sale price is #"
            | "original price was # sale price is #"
            | "price went from # to #"
            | "was # now #"
            | "original price # sale price #" => match question {
                "percent discount"
                | "what percent of the original price did i save"
                | "discount percent"
                | "what percent did i save"
                | "percent decrease"
                    if b <= a =>
                {
                    return pct(a - b, a)
                }
                "percent change" => return pct(b - a, a),
                "percent increase" if b >= a => return pct(b - a, a),
                _ if target(question, Discount) == Some(Part) => return diff(a, b),
                _ => {}
            },
            "sale price is # and i saved #"
            | "sale price is # i saved #"
            | "i paid # and saved #"
            | "price is # after saving #"
            | "i paid # after saving #"
                if target(question, Discount) == Some(Before) =>
            {
                return Some(Value(a + b, 1))
            }
            _ => {}
        }
        if let Some(base) = facts
            .strip_suffix(" with # discount")
            .or_else(|| facts.strip_suffix(" and i save #"))
        {
            if price(base) && target(question, Discount) == Some(After) {
                return diff(a, b);
            }
        }
    }
    None
}

// Formatting is a separate clause. Never turn an arbitrary instruction into
// permission to round, or print a currency sign for a dimensionless share.
#[derive(Default)]
struct Output {
    cents: bool,
    integer: bool,
    count: bool,
    digits: bool,
    symbol: Option<char>,
    percent: Option<bool>,
    dollars: bool,
}
impl Output {
    fn parse(mut f: &str) -> Option<Self> {
        let mut out = Self::default();
        f = f.strip_suffix(" please").unwrap_or(f);
        match f {
            "include the % sign"
            | "include the percent sign"
            | "with a percent sign"
            | "with the % sign" => {
                out.percent = Some(true);
                return Some(out);
            }
            "omit the dollar sign" | "without the dollar sign" => {
                out.dollars = true;
                return Some(out);
            }
            _ => (),
        }
        let unsigned =
            f.contains("without a currency symbol") || f.contains("without a dollar sign");
        for verb in [
            "reply ", "give ", "output ", "answer ", "return ", "use ", "print ",
        ] {
            if let Some(rest) = f.strip_prefix(verb) {
                f = rest;
                break;
            }
        }
        f = f.strip_suffix(", nothing else").unwrap_or(f);
        for prefix in ["with ", "only ", "just ", "with ", "the ", "a ", "an "] {
            f = f.strip_prefix(prefix).unwrap_or(f);
        }
        for suffix in [
            " only",
            " alone",
            ", without a currency symbol",
            " without a currency symbol",
            " without a dollar sign",
        ] {
            f = f.strip_suffix(suffix).unwrap_or(f);
        }
        for (suffix, sign) in [
            (" without %", false),
            (" without a percent sign", false),
            (" followed by %", true),
            (" with a percent sign", true),
        ] {
            if let Some(body) = f.strip_suffix(suffix) {
                out.percent = Some(sign);
                f = body.strip_suffix(" alone").unwrap_or(body);
                break;
            }
        }
        for suffix in [
            " with two decimal places",
            " and two decimal places",
            " with 2 decimal places",
            " and 2 decimal places",
        ] {
            if let Some(body) = f.strip_suffix(suffix) {
                out.cents = true;
                f = body;
                break;
            }
        }
        for noun in ["amount", "price", "total", "answer", "result", "number"] {
            if let Some(body) = f.strip_prefix(noun).and_then(|s| s.strip_prefix(" with ")) {
                f = body;
                break;
            }
        }
        let f = f
            .strip_prefix("a ")
            .or_else(|| f.strip_prefix("the "))
            .unwrap_or(f);
        match f {
            "number" | "amount" | "price" | "total" | "amount as a number" => {}
            "plain digits" | "digits" => out.digits = true,
            "count" => {
                out.integer = true;
                out.count = true
            }
            "whole number" | "integer" | "one integer" => out.integer = true,
            "whole number of dollars" | "whole dollars" => {
                out.dollars = true;
                out.integer = true;
            }
            "percent sign" | "%" if out.percent.is_none() => out.percent = Some(true),
            "dollar sign" | "$" => out.symbol = Some('$'),
            "pound sign" | "£" => out.symbol = Some('£'),
            "euro sign" | "€" => out.symbol = Some('€'),
            "rupee sign" | "₹" => out.symbol = Some('₹'),
            _ => return None,
        }
        if (out.integer || out.digits) && out.cents
            || out.symbol.is_some() && unsigned
            || out.digits && out.percent == Some(true)
        {
            return None;
        }
        Some(out)
    }
    fn render(self, v: Value, currency: Option<char>, share: bool) -> Option<String> {
        if self.count && (currency.is_some() || share)
            || self.percent.is_some() && !share
            || share && (self.symbol.is_some() || self.dollars)
            || self.symbol.is_some() && self.symbol != currency
        {
            return None;
        }
        let mut s = v.render(self.cents)?;
        if (self.integer || self.digits) && s.contains('.') || self.digits && s.starts_with('-') {
            return None;
        }
        if let Some(c) = self.symbol {
            s.insert(0, c);
        }
        if self.percent == Some(true) {
            s.push('%');
        }
        Some(s)
    }
}

// Both clauses must describe the same class and predicate, not merely
// mention two counts. This also distinguishes occupied from unoccupied.
fn share_of_group(s: &str, a: i128, b: i128) -> Option<Value> {
    let (facts, question) = s.split_once(" what percent ")?;
    let tokens: Vec<_> = facts.split_whitespace().collect();
    let tokens = match tokens.as_slice() {
        [.., "mailed", "in"] => &tokens[..tokens.len() - 1],
        t => t,
    };
    let (whole, part, unit, verb, state) = match tokens {
        ["of" | "among", "the", "#", unit, "cast" | "received" | "submitted" | "returned", "#", verb, state]
        | ["of" | "among", "the", "#", unit, "#", verb, state]
        | ["of" | "among", "#", unit, "cast" | "received" | "submitted" | "returned", "#", verb, state]
        | ["there", "are" | "were", "#", unit, "#", verb, state]
        | ["out", "of", "#", unit, "#", verb, state]
        | ["of" | "among", "#", unit, "#", verb, state] => (a, b, *unit, *verb, *state),
        ["#", "out", "of", "#", unit, verb, state] | ["#", "of", "#", unit, verb, state] => {
            (b, a, *unit, *verb, *state)
        }
        _ => return None,
    };
    if !matches!(verb, "are" | "were" | "is" | "was")
        || !unit.ends_with('s')
        || !unit.bytes().all(|c| c.is_ascii_alphabetic())
        || !state.bytes().all(|c| c.is_ascii_alphabetic())
        || part > whole
        || part % SCALE != 0
        || whole % SCALE != 0
    {
        return None;
    }
    let predicate = format!("{verb} {state}");
    let question = question
        .strip_prefix(&format!("of the {unit} "))
        .or_else(|| question.strip_prefix(&format!("of {unit} ")))
        .unwrap_or(question);
    let by_mail = state == "mailed"
        && matches!(
            question,
            "came by mail" | "arrived by mail" | "were sent by mail" | "were mailed in"
        );
    if !by_mail && question != predicate {
        return None;
    }
    Some(Value(part.checked_mul(HUNDRED)?, whole))
}

// Count × unit price; the currency must attach to the unit price, not
// the count. Refuse unpriced items, implied fees and partial counts.
fn basket(s: &str, amounts: &[i128], money: &[bool]) -> Option<Value> {
    let body = s
        .strip_prefix("i bought ")
        .or_else(|| s.strip_prefix("i buy "))
        .or_else(|| s.strip_prefix("you buy "))
        .unwrap_or(s);
    let (items, request) = body.split_once(" each ")?;
    let mut rest = request;
    let mut item = items;
    let mut total = 0i128;
    let mut n = 0;
    loop {
        let words: Vec<_> = item.split_whitespace().collect();
        let ["#", noun, "at" | "for", "#"] = words.as_slice() else {
            return None;
        };
        if !item_name(noun) || money.get(n..n + 2)? != [false, true] || amounts[n] % SCALE != 0 {
            return None;
        }
        total = total.checked_add((amounts[n] / SCALE).checked_mul(amounts[n + 1])?)?;
        n += 2;
        if rest.starts_with("and # ") {
            (item, rest) = rest[4..].split_once(" each ")?;
        } else {
            break;
        }
    }
    if n == amounts.len()
        && matches!(
            ask(rest),
            "total"
                | "total cost"
                | "total price"
                | "how much do i pay"
                | "how much did i spend"
                | "how much did i pay"
        )
    {
        return Some(Value(total, 1));
    }
    if n + 1 == amounts.len() && money[n] && amounts[n] >= total {
        let q = rest
            .strip_prefix("i paid with # ")
            .or_else(|| rest.strip_prefix("i pay with # "))?;
        let q = q.strip_prefix("with no tax or fees ").unwrap_or(q);
        if matches!(
            ask(q),
            "change"
                | "how much change do i get"
                | "how much change did i get"
                | "how many dollars in change did i get"
        ) {
            return Some(Value(amounts[n] - total, 1));
        }
    }
    None
}

pub(crate) fn resolve(raw: &str) -> Option<String> {
    if raw.len() > 512 || raw.contains(['#', '\n', '\r', ';']) {
        return None;
    }
    let lower = raw.to_ascii_lowercase().replace('’', "'");
    let normalized = lower.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut s = normalized.trim_end_matches(['?', '.']);
    let mut output = Output::default();
    let mut explicit_format = false;
    if let Some((body, f)) = s.rsplit_once("? ").or_else(|| s.rsplit_once(". ")) {
        if let Some(format) = Output::parse(f) {
            output = format;
            explicit_format = true;
            s = body;
        }
    }
    for suffix in [
        "reply with just the number",
        "answer with just the number",
        "return only the number",
        "number only",
        "just the number",
        "give only the number",
        "round to the nearest cent",
        "rounded to the nearest cent",
        "round to two decimal places",
        "to two decimal places",
        "to 2 decimal places",
        "with two decimal places",
    ] {
        if let Some(body) = s.strip_suffix(suffix) {
            if !body.ends_with(' ') || explicit_format && suffix.contains("number") {
                return None;
            }
            output.cents |= suffix.contains("decimal") || suffix.contains("cent");
            s = body.trim_end().trim_end_matches(['?', '.', ',']);
            break;
        }
    }
    if let Some(body) = s
        .strip_suffix(", with a percent sign")
        .or_else(|| s.strip_suffix(" with a percent sign"))
    {
        if explicit_format {
            return None;
        }
        output.percent = Some(true);
        s = body;
    }
    if let Some(body) = s.strip_suffix(" in whole dollars") {
        output.integer = true;
        output.dollars = true;
        s = body.trim_end_matches(',');
    }
    if output.cents && (output.integer || output.digits) {
        return None;
    }
    let dollars = output.dollars || s.ends_with(" in dollars") || s.contains("how many dollars ");
    output.dollars = dollars;
    s = s.strip_suffix(" in dollars").unwrap_or(s);
    s = s.strip_prefix("please ").unwrap_or(s);
    s = s.strip_prefix("if ").unwrap_or(s);
    s = s.strip_prefix("the ").unwrap_or(s);
    // Keep apposition distinct from an unpunctuated alternative.
    let clean = s
        .replace(", or ", " equivalently ")
        .replace(". ", " ")
        .replace(", ", " ")
        .replace("sales tax", "tax")
        .replace("percentage", "percent");
    let mut words = Vec::new();
    let mut amounts = Vec::new();
    // Parallel flags preserve which operand carried the unit (counts must not).
    let mut money = Vec::new();
    let mut rates = Vec::new();
    let mut currency = dollars.then_some('$');
    let mut tokens = clean.split_whitespace().peekable();
    while let Some(token) = tokens.next() {
        let symbol = token.starts_with(['$', '€', '£', '₹']);
        let t = if symbol {
            let c = token.chars().next()?;
            if currency.replace(c).is_some_and(|old| old != c) {
                return None;
            }
            token.strip_prefix(c)?
        } else {
            token
        };
        if symbol || t.starts_with(|c: char| c.is_ascii_digit()) {
            if t.starts_with('-') {
                return None;
            }
            let n = decimal(t.strip_suffix('%').unwrap_or(t))?;
            if t.ends_with('%') || matches!(tokens.peek(), Some(&"percent" | &"%")) {
                rates.push(n);
                if symbol || rates.len() > 2 {
                    return None;
                }
                if !t.ends_with('%') {
                    tokens.next();
                }
                words.push("%");
            } else {
                let named = matches!(tokens.peek(), Some(&"dollars" | &"dollar"));
                money.push(symbol || named);
                if named {
                    if currency.replace('$').is_some_and(|old| old != '$') {
                        return None;
                    }
                    tokens.next();
                }
                amounts.push(n);
                words.push("#");
            }
        } else if t
            .bytes()
            .all(|b| b.is_ascii_alphabetic() || matches!(b, b'-' | b'\''))
        {
            words.push(t);
        } else {
            return None;
        }
    }
    let shape = words
        .join(" ")
        .replace(" a %", " %")
        .replace(" an %", " %")
        .replace(" a #", " #")
        .replace(" an #", " #")
        .replace(" the tax rate is ", " tax rate is ")
        .replace(" the tax is ", " tax is ")
        .replace(" the discount is ", " discount is ")
        .replace(" the sale price is ", " sale price is ");
    if let ([a], [x, y]) = (amounts.as_slice(), rates.as_slice()) {
        let (v, share) = chained(&shape, *a, *x, *y)?;
        return output.render(v, currency, share);
    }
    if rates.len() > 1 {
        return None;
    }
    let rate = rates.first().copied();
    let share = rate.is_none() && shape.split_whitespace().any(|t| t == "percent");
    if (share || shape.contains(" from # to #")) && money.contains(&true) && money.contains(&false)
    {
        return None;
    }
    let result = match (amounts.as_slice(), rate) {
        ([a, b], None)
            if matches!(
                ask(&shape),
                "ratio of # to #" | "simplified ratio of # to #" | "simplify the ratio # to #"
            ) =>
        {
            if money[0] != money[1]
                || *b == 0
                || explicit_format
                || output.cents
                || dollars
                || output.percent.is_some()
                || output.integer
                || output.digits
            {
                return None;
            }
            let (mut x, mut y) = (*a, *b);
            while y != 0 {
                (x, y) = (y, x % y);
            }
            return Some(format!("{}:{}", a / x, b / x));
        }
        ([a, b], None) if shape.contains(" from # to #") || shape.contains(" used to ") => {
            pair(&shape, *a, *b, &money).or_else(|| observed_change(&shape, *a, *b, currency))?
        }
        (_, None) if shape.contains(" each ") => basket(&shape, &amounts, &money)?,
        ([a, b], None)
            if currency.is_none()
                && shape.contains(" what percent ")
                && (shape.starts_with("of ")
                    || shape.starts_with("among ")
                    || shape.starts_with("there ")
                    || shape.starts_with("out of ")
                    || shape.starts_with("# of ")
                    || shape.starts_with("# out of ")) =>
        {
            share_of_group(&shape, *a, *b)?
        }
        ([a, b], None) => pair(&shape, *a, *b, &money)?,
        ([a], Some(p))
            if matches!(
                shape.as_str(),
                "# is % of what number"
                    | "# is % of what"
                    | "% of what number is #"
                    | "% of what is #"
            ) =>
        {
            Value(a.checked_mul(HUNDRED)?, p)
        }
        ([a], Some(p)) => {
            if let Some((k, incl, w)) = rate_request(&shape) {
                adjustment(*a, p, k, incl, w)?
            } else if let Some(v) = known_part(&shape, *a, p) {
                v
            } else if currency.is_none() {
                counted_part(&shape, *a, p)?
            } else {
                return None;
            }
        }
        _ => return None,
    };
    output.render(result, currency, share)
}

#[cfg(test)]
mod tests {
    use super::resolve;
    #[test]
    fn explicit_target_units_and_signs() {
        for kind in ["tip", "tax"] {
            for (target, amount) in [("total after ", "90"), ("total with ", "90"), ("", "10")] {
                let q = format!(
                    "The bill is $80. What is the {target}12.5% {kind}? Reply with a dollar sign."
                );
                assert_eq!(resolve(&q), Some(format!("${amount}")), "{q}");
            }
        }
        assert_eq!(
            resolve("Of 24 crates, 6 are full. What percent are full? Reply with a percent sign.")
                .as_deref(),
            Some("25%")
        );
        assert_eq!(
            resolve("I paid $31 for $8. How much change do I get?").as_deref(),
            Some("23")
        );
        for q in [
            "I paid $31 for 8. How much change do I get? Reply with a dollar sign.",
            "How much change should I get if I pay $31 for 8?",
            "What is the ratio of $31 to 8?",
            "What is the 15% tip on £60? Reply with a dollar sign.",
            "What is the 15% tip on $60? Reply with a percent sign.",
            "What is the 15% tip on $60? Reply with only two digits.",
        ] {
            assert_eq!(resolve(q), None, "{q}");
        }
    }
    #[test]
    fn sequential_roles_and_observations() {
        for (q,want) in [
            ("A $90 bag is 10% off then 20% off. What is the final price?", "64.8"),
            ("A $90 bag is 10% off then 20% off. What are the total savings?", "25.2"),
            ("A 15% coupon after a 30% markdown on a $200 suitcase. How much will I save in total?", "81"),
            ("A $90 bag is 10% off then 20% off. What is the overall percentage discount? Include the percent sign.", "28%"),
            ("A $25 book is 15% off then 8% tax. What is the total?", "22.95"),
            ("Price is $240 and rises by 25% then falls by 25%. What is the net percent change?", "-6.25"),
            ("Price is $240 and rises by 25% then falls by 25%. What is the net change?", "-15"),
            ("We used to ship 75 packages per day. Now we ship 60. What is the decrease?", "15"),
            ("We used to ship 75 packages per day. Now we ship 60. What is the percent decrease?", "20"),
            ("$42 represents 15% of the budget. What is the full budget?", "280"),
            ("They allocated 15% of 200 tickets for the event. How many tickets is that?", "30"),
            ("Of the 50 forms received, 17 were mailed. What percentage arrived by mail?", "34"),
        ] {assert_eq!(resolve(q).as_deref(),Some(want),"{q}");}
        for q in [
            "A $90 bag is 10% off and 20% off. What is the final price?",
            "A $90 bag is 10% off then 120% off. What is the final price?",
            "A $90 bag is 10% off then 20% off. What is the final price? Include the percent sign.",
            "A $90 bag is 10% off then 20% tax. What is the total savings?",
            "Price changed from $25 to 30. What is the increase?",
            "We used to ship 75 packages per day. Now we receive 60. What is the decrease?",
            "We used to ship 0 packages per day. Now we ship 60. What is the percent increase?",
            "They allocated 15% of 202 tickets. How many tickets is that?",
            "They allocated 15% of 200 tickets. How many seats is that?",
            "$42 represents 0% of the budget. What is the full budget?",
            "They spent 35% of the budget or $30. What was the budget?",
            "A $45 bag is 10% off then 5% tax. What is the tax rate?",
            "A $90 bag is 10% off then 20% off then 5% off. What is the final price?",
            "A $90 bag is 10% off then 20% off. What is the net change? Include the % sign.",
        ] {
            assert_eq!(resolve(q), None, "{q}");
        }
    }
    #[test]
    fn exact_discount_round_trips() {
        for base in [1, 11, 90, 217, 10001] {
            for rate in [0, 1, 7, 25, 50, 90, 99] {
                let final_price = resolve(&format!("Take {rate}% off ${base}")).unwrap();
                let original=resolve(&format!("The price is ${final_price} after a {rate}% discount. What was the original price?"));
                assert_eq!(original, Some(base.to_string()));
            }
        }
    }
    #[test]
    fn quantities_formats_and_roles() {
        for (q,expected) in [
            ("An apron priced at £72 is 12.5% off. What is the sale price? Give the pound sign and two decimal places only.", "£63.00"),
            ("I have a 12.5% coupon on a $26 scarf. How much will I save? Return just the number.","3.25"),
            ("After a 15% discount, a rug costs $68. What was the original price? Return only the integer.","80"),
            ("The store charges 7.5% tax on a $31 bag. What is the total? Give only the amount with a dollar sign and two decimal places.","$33.33"),
            ("A $21 scarf is discounted by 20%. What is the sale price? Number only.","16.8"),
            ("A restaurant bill is $54. How many dollars is a 12.5% tip? Give the number with two decimal places.","6.75"),
            ("The bill is $69 including 15% tip. What was the bill before tip?", "60"),
            ("The price is $92 after a 15% increase. What was the original price?", "80"),
            ("Salary falls from $500 by 6%. What is the new salary?", "470"),
            ("There are 80 lockers. 36 are full. What percent are full? Return just the whole number.","45"),
            ("An umbrella fell from $39 to $27. How much did I save?", "12"),
            ("Of 40 parcels, 15 were delivered. What percentage were delivered? Give the number alone without %.","37.5"),
            ("24 out of 32 rooms are booked. What percent of the rooms are booked? Return the integer followed by %.","75%"),
            ("A ticket dropped from $60 to $45. What percent of the original price did I save? Return only the integer without a percent sign.","25"),
            ("I bought 4 books at €3.50 each and 3 pens at €1.50 each. What is the total cost?", "18.5"),
            ("I bought 2 cups at $2.75 each and 3 plates at $4 each. I paid with $20. How much change did I get?", "2.5"),
            ("What is 2.5% of 0.03? To two decimal places.","0.00"),
            ("What is 10% of $1.05? Reply with the dollar sign and two decimal places only.","$0.11"),
            ("What is the percent change from 12 to 9? Give an integer followed by %.","-25%"),
        ] {assert_eq!(resolve(q).as_deref(),Some(expected),"{q}");}
    }
    #[test]
    fn reject_inconsistent_units_or_requests() {
        for q in [
            "Of 30 tickets, 9 are sold. What percent are unsold?",
            "What is 20% of $10? Number only. Output a dollar sign and two decimal places.",
            "Of 30 tickets, 9 are sold. What percent of the seats are sold?",
            "Of 30 tickets, 32 are sold. What percent are sold?",
            "Of 5.5 tickets, 3 are sold. What percent are sold?",
            "Of 9 tickets, 1 is sold. What percent is sold? Return only an integer.",
            "What is 12% of $5? Give just the whole number of dollars, without a currency symbol.",
            "What is 12% of €5? Give a dollar sign and two decimal places.",
            "What is 12% of $5? Give the number followed by %.",
            "What percentage of $80 is $20? Return the dollar sign and two decimal places.",
            "What percentage of $80 is 20?",
            "I bought $4 books at $3 each. What is the total?",
            "I bought 2 books at $4 each and 1 pen at £3 each. What is the total?",
            "I bought 2 books at $4 each. I paid with $5. How much change did I get?",
            "I bought 2 books at $4 each with tax. What is the total?",
            "A $30 wallet is 20% off. Should I buy it?",
            "A $30 wallet is 20% off. What is the total including tax?",
            "A bill is $30. How much should I tip?",
            "A restaurant bill is $30. Pay a 10% tip.",
            "A bill is $45 including 10% tip. What is the total after tip?",
            "No store charges 5% tax on a $10 bag. What is the total?",
            "Rent rises by 4% from $900. What is the new salary?",
            "What is a 10% tip on $30 tomorrow?",
            "What is 10% of $30? Output only the whole number and a short explanation.",
            "What is 10% of $30? Reply only with the dollar sign and two decimal places, without a currency symbol.",
        ] {assert_eq!(resolve(q),None,"{q}");}
    }
    #[test]
    fn distinguish_basis_and_target() {
        let examples = [
            ("What is the ratio of 1.5 to 6?", "1:4"),
            ("What is the ratio of 1.5 to 6 as a percentage?", "25"),
            ("What is 15 percent of $60?", "9"),
            ("A meal costs $40. What is a 15% tip?", "6"),
            ("A bill is £40 with a 15% tip. What is the total?", "46"),
            ("A jacket costs €80 and is 25% off. How much do I save?", "20"),
            ("A jacket costs €80 and is 25% off. What is the sale price?", "60"),
            ("The price is 60 after a 25% discount. What was the original price?", "80"),
            ("The price is ₹120 including 20% tax. How much tax is included?", "20"),
            ("The price is ₹120 including 20% tax. What is the price before tax?", "100"),
            ("The price is ₹120 excluding 20% tax. What is the total?", "144"),
            ("What is the total with 7.5% tax on $19.99? Round to the nearest cent.", "21.49"),
            ("What is a 10% tip on $10.05 to two decimal places?", "1.01"),
            ("The bill is $12.35 and I pay with $20. How much change do I get?", "7.65"),
            ("I paid $90 and saved $10. What was the original price?", "100"),
            ("The original price was $80. The sale price is $60. What is the percentage discount?", "25"),
            ("What percentage of 80 is 20?", "25"),
            ("20 is what percent of 80?", "25"),
            ("15 is 25% of what number?", "60"),
            ("What is the percentage change from 20 to 15?", "-25"),
        ];
        for (q, expected) in examples {
            assert_eq!(resolve(q).as_deref(), Some(expected), "{q}");
        }
    }
    #[test]
    fn reject_ambiguous_or_unsupported() {
        for q in [
            "What is the ratio of 4 to 0?",
            "Pay $20 with a 10% tip",
            "What is 10% of $20 and send it?",
            "What is 10% of $-20?",
            "What is 10% of €20 in dollars?",
            "Change from $20 for £5",
            "Change from $5 for $10",
            "What is 101% off $100?",
            "The price is 50 after a 100% discount. What was the original price?",
            "What is 10% of 20 or 30?",
            "What is 10% of 20%?",
            "What is 10% of #?",
            "The bill is $10 with 20% tax. What is the tip?",
            "The total is 100 including 15% tax. How much tax is included?",
            "1 is what percent of 3?",
            "3 is what percent of 0?",
            "A bill is $50 plus 5% tax and 10% tip. What is the total?",
            "The bill is $100 with 10% tax.",
            "What is the price of a book with 10% off?",
            "What is 10% of 999999999999999999999?",
        ] {
            assert_eq!(resolve(q), None, "{q}");
        }
    }
}
