//! Equal shares and single-price budgets. All values are hundredths;
//! percentages are basis points. Never round a monetary result.
fn money(s: &str) -> Option<i128> {
    let (a, b) = s.split_once('.').unwrap_or((s, ""));
    if a.is_empty()
        || a.len() > 14
        || b.len() > 2
        || !a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit())
    {
        return None;
    }
    Some(a.parse::<i128>().ok()? * 100 + format!("{b:0<2}").parse::<i128>().ok()?)
}
fn small(s: &str) -> Option<usize> {
    "zero one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen".split_whitespace().position(|x|x==s).or_else(||"twenty thirty forty fifty sixty seventy eighty ninety".split_whitespace().position(|x|x==s).map(|i|20+10*i))
}
fn tokens(s: &str) -> Option<Vec<String>> {
    let mut buf = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        let digit = buf.ends_with(|x: char| x.is_ascii_digit())
            && it.peek().is_some_and(char::is_ascii_digit);
        match c {
            '$' | '₹' | '€' | '£' | '%' => {
                buf.push(' ');
                buf.push(c);
                buf.push(' ')
            }
            '.' if digit => buf.push(c),
            '.' if it.peek().is_some_and(char::is_ascii_digit) => return None,
            ',' if digit => return None,
            '-' if buf.ends_with(|x: char| x.is_ascii_alphabetic())
                && it.peek().is_some_and(char::is_ascii_alphabetic) =>
            {
                buf.push(' ')
            }
            '.' | ',' | '?' | ':' | ';' | '!' => buf.push(' '),
            _ if c.is_ascii_alphanumeric() || c.is_whitespace() || c == '\'' => buf.push(c),
            _ => return None,
        }
    }
    let mut v = vec![];
    let mut words = buf.split_whitespace().peekable();
    while let Some(w) = words.next() {
        if let Some(mut n) = small(w) {
            if n >= 20 {
                if let Some(k @ 1..=9) = words.peek().and_then(|w| small(w)) {
                    n += k;
                    words.next();
                }
            }
            v.push(n.to_string());
        } else {
            v.push(w.to_owned())
        }
    }
    Some(v)
}
fn symbol(s: &str) -> Option<&'static str> {
    Some(match s {
        "$" | "usd" | "dollar" | "dollars" => "$",
        "₹" | "inr" | "rs" | "rupee" | "rupees" => "₹",
        "£" | "gbp" | "pounds" => "£",
        "€" | "eur" | "euros" => "€",
        _ => return None,
    })
}
fn role(s: &str) -> Option<usize> {
    match s {
        "coupon" | "discount" | "off" | "voucher" => Some(0),
        "tax" | "vat" | "gst" => Some(1),
        "tip" | "gratuity" => Some(2),
        _ => None,
    }
}
fn unique<T>(slot: &mut Option<T>, v: T) -> Option<()> {
    slot.replace(v).is_none().then_some(())
}
fn adjust(base: i128, change: Option<(i128, bool)>, sign: i128) -> Option<i128> {
    let (v, pct) = change.unwrap_or_default();
    let delta = if pct {
        let x = base.checked_mul(v)?;
        if x % 10000 != 0 {
            return None;
        }
        x / 10000
    } else {
        v
    };
    let result = base.checked_add(sign * delta)?;
    (result >= 0).then_some(result)
}
pub(crate) fn resolve(raw: &str) -> Option<String> {
    if raw.len() > 1024 {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    let cut = [
        "return ",
        "answer ",
        "reply ",
        "give ",
        "respond ",
        "output ",
        "write ",
        "just the ",
        "number only",
        "digits only",
        "format ",
        "to two decimal",
        "to 2 decimal",
    ]
    .iter()
    .filter_map(|k| lower.find(k))
    .min()
    .unwrap_or(lower.len());
    let (body, fmt) = lower.split_at(cut);
    let fmt = fmt.trim().trim_end_matches('.');
    let shape = [
        "answer with ",
        "return ",
        "give ",
        "reply with ",
        "respond with ",
        "output ",
        "write ",
        "format as ",
    ]
    .iter()
    .find_map(|v| fmt.strip_prefix(v))
    .unwrap_or(fmt);
    let shape = shape
        .strip_prefix("only ")
        .or_else(|| shape.strip_prefix("just "))
        .or_else(|| shape.strip_suffix(" only"))
        .unwrap_or(shape);
    let shape = shape
        .strip_prefix("the ")
        .or_else(|| shape.strip_prefix("a "))
        .unwrap_or(shape);
    let (bare, fixed) = match shape {
        "" | "answer" | "result" | "final answer" => (false, false),
        "number" | "integer" | "digits" | "numeric answer" => (true, false),
        "number to two decimal places"
        | "number with two decimal places"
        | "number with 2 decimal places" => (true, true),
        "to two decimal places" | "to 2 decimal places" | "currency with two decimal places" => {
            (false, true)
        }
        _ => return None,
    };
    if body.split('?').next().is_some_and(|facts| {
        facts.split(['.', ',', ';']).any(|c| {
            let words: Vec<_> = c.split_whitespace().collect();
            (words.contains(&"each") || words.contains(&"apiece") || c.contains("per person"))
                && words.iter().any(|v| matches!(*v, "tip" | "tax" | "coupon"))
                && !c.contains("%")
        })
    }) {
        return None;
    }
    let words = tokens(body)?;
    let w: Vec<_> = words.iter().map(String::as_str).collect();
    let has = |s: &str| w.contains(&s);
    let any = |s: &str| s.split_whitespace().any(has);
    if any("unless but reimbursed paysback contributes contributed differently unequal waived cents penny pennies dozen bundle pack packs hundred thousand million dozen half double twice extra additional more less fewer except excluding included includes including already unequal unequally differently paid owes free fees fee charge charges delivery change round rounded nearest approximately about ratio separate instead another not don't without beforetax combined costlier refund")||body.matches('?').count()>1{return None}
    let split = any("split splits splitting divide divided share shares shared equally evenly")
        || any("bill dinner meal check") && any("each per apiece");
    let maximum = body.contains("how many") || any("maximum most");
    let left = any("left remaining leftover remain remains");
    if split && (maximum || left || !any("each per apiece share shares everyone person friend's"))
        || !split
            && (!any("budget have has had afford spend spending")
                || maximum == left
                || !any("each per apiece costs cost price"))
    {
        return None;
    }
    if !any("how what what's find calculate determine maximum split") {
        return None;
    }
    // A container capacity isn't a unit price. Bind an explicit purchase
    // target to the advertised item rather than accepting unrelated nouns.
    if left && !split {
        if any("or unless maybe approximately") {return None}
        if let Some([noun, _]) = w.windows(2).find(|p| matches!(p[1], "cost" | "costs" | "are")) {
            for group in w.windows(3) {
                if matches!(group[0], "buying" | "buy" | "bought" | "purchase")
                    && group[1].bytes().all(|b| b.is_ascii_digit())
                    && !matches!(*noun, "they" | "it" | "each" | "the")
                    && !super::commerce::tally::same(noun, group[2])
                {
                    return None;
                }
            }
        }
    }
    if maximum && !split {
        if !any("cost costs price priced buy afford purchase")
            || any("or unless maybe approximately")
            || body
                .split_once('?')
                .is_some_and(|(_, tail)| !tail.trim().is_empty())
        {
            return None;
        }
        if let Some(i) = w.windows(2).position(|p| p == ["how", "many"]) {
            let target = match &w[i + 2..] {
                ["can", _, "buy" | "afford" | "purchase"] => None,
                [u, "can", _, "buy" | "afford" | "purchase"] => Some(*u),
                ["whole", u, "can", _, "buy" | "afford" | "purchase"] => Some(*u),
                _ => return None,
            };
            if let Some(u) = target {
                if let Some([noun, _]) = w[..i]
                    .windows(2)
                    .find(|p| matches!(p[1], "cost" | "costs" | "are"))
                {
                    if !matches!(*noun, "they" | "it" | "each" | "the")
                        && !super::commerce::tally::same(noun, u)
                    {
                        return None;
                    }
                }
            }
            if w[..i].contains(&"i") && !w[i + 2..].contains(&"i") {
                return None;
            }
        }
    }
    let mut currency = None;
    let mut amounts = vec![];
    let mut count = None;
    let mut mods = [None; 3];
    for (i, &s) in w.iter().enumerate() {
        if let Some(c) = symbol(s) {
            if *currency.get_or_insert(c) != c {
                return None;
            }
        }
        if !s.bytes().any(|c| c.is_ascii_digit()) {
            continue;
        }
        let v = money(s)?;
        let mut l = i;
        let mut r = i + 1;
        if l > 0 && symbol(w[l - 1]).is_some() {
            l -= 1
        }
        if r < w.len() && symbol(w[r]).is_some() {
            r += 1
        }
        let cash = l < i || r > i + 1;
        let pct = matches!(w.get(r), Some(&"%" | &"percent"));
        if pct {
            if cash {
                return None;
            }
            r += 1
        }
        let post = w.get(r).copied().unwrap_or("");
        let pre = w[..l]
            .iter()
            .rev()
            .copied()
            .find(|x| {
                !matches!(
                    *x,
                    "is" | "of" | "a" | "an" | "at" | "was" | "worth" | "the" | "for" | "equals"
                )
            })
            .unwrap_or("");
        if !cash
            && !pct
            && split
            && (matches!(
                post,
                "friends"
                    | "people"
                    | "persons"
                    | "diners"
                    | "adults"
                    | "students"
                    | "coworkers"
                    | "roommates"
                    | "guests"
                    | "ways"
                    | "of"
                    | "members"
                    | "colleagues"
            ) || matches!(
                pre,
                "among" | "amongst" | "between" | "by" | "group" | "party" | "are"
            ))
        {
            if v % 100 != 0 || v == 0 {
                return None;
            }
            unique(&mut count, v / 100)?;
            continue;
        }
        let tag = role(post).or_else(|| {
            if post == "sales" && w.get(r + 1) == Some(&"tax") {
                Some(1)
            } else {
                role(pre)
            }
        });
        if let Some(j) = tag {
            if pct && v > 10000 {
                return None;
            }
            unique(&mut mods[j], (v, pct))?;
            continue;
        }
        if pct {
            return None;
        }
        if !split
            && !cash
            && !maximum
            && matches!(
                pre,
                "buy"
                    | "buys"
                    | "buying"
                    | "bought"
                    | "purchase"
                    | "purchases"
                    | "get"
                    | "gets"
                    | "want"
                    | "wants"
            )
        {
            if v % 100 != 0 {
                return None;
            }
            unique(&mut count, v / 100)?;
            continue;
        }
        amounts.push((v, i));
    }
    for (i, &x) in w.iter().enumerate() {
        if let Some(j) = role(x) {
            mods[j]?;
        }
        if matches!(x, "%" | "percent") && (i == 0 || money(w[i - 1]).is_none()) {
            return None;
        }
    }
    let [coupon, tax, tip] = mods;
    let facts = body
        .split('?')
        .next()?
        .split_whitespace()
        .take_while(|v| !matches!(*v, "how" | "what" | "what's"))
        .collect::<Vec<_>>();
    if split
        && [coupon, tax, tip].iter().flatten().any(|x| !x.1)
        && facts
            .iter()
            .any(|x| matches!(x.trim_end_matches(['.', ',']), "each" | "apiece" | "per"))
    {
        return None;
    }

    if split
        && (body.contains("off each")
            || body.contains("each tip")
            || body.contains("each leave")
            || body.contains("each add")
            || body.contains("each order"))
    {
        return None;
    }
    if tax.is_some() && tip.is_some_and(|x| x.1)
        || coupon.is_some()
            && (tax.is_some_and(|x| x.1) || tip.is_some_and(|x| x.1))
            && !body.contains("after the discount")
            && !body.contains("after the coupon")
    {
        return None;
    }
    let total = |n| adjust(adjust(adjust(n, coupon, -1)?, tax, 1)?, tip, 1);
    let value = if split {
        let &[(base, _)] = amounts.as_slice() else {
            return None;
        };
        let n = count?;
        let bill = total(base)?;
        if bill % n != 0 {
            return None;
        }
        bill / n
    } else {
        let &[(a, i), (b, k)] = amounts.as_slice() else {
            return None;
        };
        let unit_first = w[..i]
            .iter()
            .any(|s| matches!(*s, "costs" | "cost" | "price"))
            || w.get(i + 1) == Some(&"each")
            || w.get(i + 1) == Some(&"per")
            || w.get(k + 1) == Some(&"budget")
            || w[i + 1..k].iter().any(|s| {
                matches!(*s, "have" | "has" | "had")
                    || (*s == "budget" && w.get(i + 1) != Some(&"budget"))
            });
        let (budget, price) = if unit_first { (b, a) } else { (a, b) };
        if tip.is_some() || has("person") {
            return None;
        }
        if maximum {
            let unit = total(price)?;
            if unit == 0
                || coupon.is_some_and(|x| !x.1) && !body.contains("off each")
                || tax.is_some_and(|x| !x.1)
            {
                return None;
            }
            return Some((budget / unit).to_string());
        }
        let cost = if body.contains("off each") {
            total(price)?.checked_mul(count?)?
        } else {
            total(price.checked_mul(count?)?)?
        };
        if cost > budget {
            return None;
        }
        budget - cost
    };
    if (fmt.contains("integer") || fmt.contains("digits")) && value % 100 != 0 {
        return None;
    }
    let sign = if bare { "" } else { currency.unwrap_or("") };
    let mut answer = format!("{sign}{}.{:02}", value / 100, value % 100);
    if sign.is_empty() && !fixed {
        answer = answer
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
    Some(answer)
}
#[cfg(test)]
mod tests {
    use super::resolve;
    #[test]
    fn dinner() {
        for (q,a) in [
 ("Four friends split a dinner bill of $80. They add a fifteen percent tip. How much does each pay?","$23.00"),
 ("The bill is $70. Apply a $10 coupon and split equally among three people. What is each share? Return only the number.","20"),
 ("A meal costs 60 dollars plus 5% tax. Split it three ways. How much each? Answer with a number to two decimal places.","21.00"),
 ("I have $50. Tickets cost $8 each plus 10% tax. How many can I afford?","5"),
 ("Books cost £7 each. I have £30 and buy three books. How much is left?","£9.00")]{assert_eq!(resolve(q).as_deref(),Some(a),"{q}")}
    }
    #[test]
    fn declines() {
        for q in [
            "Two friends split $.50. How much each?",
            "Four friends split an $80 bill and tip $5 each. How much does each pay?",
            "Two friends split $40. How much each? Return the number plus 5.",
            "Split $10 among three friends. What is each share?",
            "Two friends split $20 plus €5 tip. How much each?",
            "I have $50. Tickets cost $0 each. How many can I buy?",
            "Split $100 among four friends with 10% tax and 5% tip. How much each?",
        ] {
            assert_eq!(resolve(q), None, "{q}")
        }
    }
}
