//! Closed retail grammar. Prices are minor units, quantities are thousandths
//! of a base unit. No exchange rates, inferred rounding or partial parses.
fn fixed(s: &str, places: usize) -> Option<i128> {
    let (a, b) = match s.split_once('.') {
        Some((_, "")) => return None,
        Some(pair) => pair,
        None => (s, ""),
    };
    if a.is_empty()
        || a.len() > 16
        || b.len() > places
        || !a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit())
    {
        return None;
    }
    a.bytes()
        .chain(b.bytes())
        .chain(std::iter::repeat(b'0').take(places - b.len()))
        .try_fold(0i128, |x, c| {
            x.checked_mul(10)?.checked_add(i128::from(c - b'0'))
        })
}
fn exact(n: i128, d: i128) -> Option<i128> {
    if n.checked_rem(d)? != 0 {
        return None;
    }
    n.checked_div(d)
}
fn prefix<'a>(s: &'a str, options: &[&str]) -> Option<&'a str> {
    options.iter().find_map(|p| s.strip_prefix(*p))
}
#[derive(Default)]
struct Ledger(Option<&'static str>);
impl Ledger {
    fn price(&mut self, s: &str) -> Option<i128> {
        let (currency, amount) = [
            ("$", "$"),
            ("usd ", "$"),
            ("₹", "₹"),
            ("rs. ", "₹"),
            ("rs ", "₹"),
            ("inr ", "₹"),
            ("€", "€"),
            ("eur ", "€"),
            ("£", "£"),
            ("gbp ", "£"),
        ]
        .into_iter()
        .find_map(|(p, c)| s.strip_prefix(p).map(|v| (c, v.trim_start())))
        .or_else(|| {
            [
                (" dollars", "$"),
                (" rupees", "₹"),
                (" euros", "€"),
                (" pounds", "£"),
            ]
            .into_iter()
            .find_map(|(p, c)| s.strip_suffix(p).map(|v| (c, v)))
        })
        .unwrap_or(("", s));
        let n = fixed(amount, 2)?;
        if *self.0.get_or_insert(currency) != currency {
            return None;
        }
        Some(n)
    }
}
// Factor relative to grams, millilitres or millimetres.
fn unit(s: &str) -> Option<(char, i128)> {
    Some(match s {
        "kg" | "kilogram" | "kilograms" | "kilo" | "kilos" => ('w', 1000),
        "g" | "gram" | "grams" => ('w', 1),
        "l" | "liter" | "liters" | "litre" | "litres" => ('v', 1000),
        "ml" | "milliliter" | "milliliters" | "millilitre" | "millilitres" => ('v', 1),
        "cl" => ('v', 10),
        "m" | "meter" | "meters" | "metre" | "metres" => ('l', 1000),
        "cm" | "centimeter" | "centimeters" | "centimetre" | "centimetres" => ('l', 10),
        "mm" => ('l', 1),
        _ => return None,
    })
}
fn measure(s: &str) -> Option<(char, i128, &str)> {
    let i = s.find(|c: char| !c.is_ascii_digit() && c != '.')?;
    let n = fixed(&s[..i], 3)?;
    let tail = s[i..].trim_start();
    let (u, name) = tail.split_once(' ').unwrap_or((tail, ""));
    let (dim, factor) = unit(u)?;
    if n == 0 {
        return None;
    }
    Some((dim, n.checked_mul(factor)?, name))
}
fn product(s: &str) -> bool {
    let s = s.strip_prefix("of ").unwrap_or(s);
    (1..=3).contains(&s.split(' ').count())
        && s.split(' ').all(|w| {
            !w.is_empty()
                && w.bytes().all(|c| c.is_ascii_alphabetic())
                && unit(w).is_none()
                && !matches!(
                    w,
                    "no" | "not"
                        | "free"
                        | "plus"
                        | "minus"
                        | "and"
                        | "or"
                        | "per"
                        | "each"
                        | "except"
                        | "off"
                        | "tax"
                        | "fees"
                        | "discount"
                        | "dozen"
                        | "hundred"
                        | "thousand"
                        | "more"
                        | "less"
                        | "extra"
                        | "for"
                        | "pounds"
                        | "lbs"
                        | "lb"
                        | "oz"
                        | "half"
                        | "only"
                        | "about"
                        | "to"
                        | "at"
                        | "if"
                        | "without"
                        | "including"
                        | "dollars"
                        | "rupees"
                )
        })
}
fn line(book: &mut Ledger, s: &str) -> Option<i128> {
    let (goods, rate) = s.split_once(" at ").or_else(|| s.split_once(" costing "))?;
    if let Some((price, u)) = rate.split_once(" per ").or_else(|| rate.split_once('/')) {
        let (d, n, name) = measure(goods)?;
        let (base, f) = unit(u.trim_start())?;
        if base != d || (!name.is_empty() && !product(name)) {
            return None;
        }
        return exact(
            book.price(price.trim_end())?.checked_mul(n)?,
            f.checked_mul(1000)?,
        );
    }
    let (count, item) = goods.split_once(' ')?;
    let n = match count {
        "a" | "an" | "one" => 1,
        "two" => 2,
        "three" => 3,
        "four" => 4,
        "five" => 5,
        "six" => 6,
        "seven" => 7,
        "eight" => 8,
        "nine" => 9,
        "ten" => 10,
        _ => fixed(count, 0)?,
    };
    if n == 0 || !product(item) {
        return None;
    }
    let price = if let Some(p) = rate
        .strip_suffix(" each")
        .or_else(|| rate.strip_suffix(" apiece"))
    {
        p
    } else if let Some((p, u)) = rate.split_once(" per ") {
        if item != u && item.strip_suffix('s') != Some(u) {
            return None;
        }
        p
    } else if n == 1 {
        rate
    } else {
        return None;
    };
    n.checked_mul(book.price(price)?)
}
fn basket(book: &mut Ledger, s: &str) -> Option<i128> {
    if let Some(p) = prefix(
        s,
        &[
            "the bill is ",
            "the bill was ",
            "my bill is ",
            "my bill was ",
            "the total is ",
            "the total was ",
            "the price is ",
            "the original price is ",
            "it costs ",
            "it cost ",
        ],
    ) {
        return book.price(p);
    }
    if let Some((name, p)) = s.split_once(" costs ") {
        let name = prefix(name, &["a ", "an ", "the "])?;
        if product(name) {
            return book.price(p);
        }
        return None;
    }
    let items = prefix(
        s,
        &[
            "i bought ",
            "i buy ",
            "you buy ",
            "you bought ",
            "we bought ",
            "we buy ",
            "i purchase ",
            "i purchased ",
        ],
    )
    .unwrap_or(s);
    if !items.contains(" at ") && !items.contains(" costing ") && s == items {
        return book.price(s);
    }
    items
        .replace(", and ", ", ")
        .replace(" and ", ", ")
        .split(", ")
        .try_fold(0i128, |sum, item| sum.checked_add(line(book, item)?))
}
fn discount<'a>(s: &'a str) -> Option<(&'a str, &'a str)> {
    for sep in [
        " with ",
        " after ",
        " and get ",
        ". there is ",
        ". i get ",
        ". it is discounted by ",
    ] {
        if let Some((base, tail)) = s.split_once(sep) {
            let tail = tail.strip_prefix("a ").unwrap_or(tail);
            let rate = if sep == ". it is discounted by " {
                tail
            } else {
                tail.strip_suffix(" discount")
                    .or_else(|| tail.strip_suffix(" off"))?
            };
            return Some((base, rate));
        }
    }
    if let Some((rate, base)) = s
        .split_once(" off ")
        .or_else(|| s.split_once(" discount on "))
    {
        return Some((base, rate.strip_prefix("a ").unwrap_or(rate)));
    }
    None
}
#[derive(PartialEq)]
enum Ask {
    Total,
    Change,
    Saved,
}
fn request(s: &str) -> Option<(&str, Ask)> {
    use Ask::*;
    if let Some(body) = prefix(
        s,
        &[
            "what is the total cost of ",
            "what is the total for ",
            "calculate the total for ",
            "total cost of ",
            "total for ",
            "how much is ",
            "what is the final price of ",
            "what is the price after ",
            "what is ",
            "calculate ",
        ],
    ) {
        return Some((body, Total));
    }
    let (body, q) = s.rsplit_once(". ").or_else(|| s.rsplit_once(", "))?;
    let ask = match q {
        "what is the total"
        | "what's the total"
        | "what is the total cost"
        | "how much in total"
        | "how much altogether"
        | "how much did i spend"
        | "how much did i pay"
        | "how much did i spend in total"
        | "what is the total bill"
        | "what is my total"
        | "what is the total price"
        | "how much do i pay"
        | "how much will i pay"
        | "what is the final price"
        | "what is the sale price"
        | "what is the discounted price"
        | "what is the price after discount"
        | "how much does it cost"
        | "what is the total after discount"
        | "total"
        | "total cost" => Total,
        "how much change"
        | "what is the change"
        | "how much change is due"
        | "how much change do i get"
        | "how much change should i get"
        | "how much change will i get"
        | "how much change will i get back"
        | "how much change do i receive"
        | "what change do i get"
        | "how much change do i get back"
        | "how much change should i get back"
        | "how much do i get back"
        | "how much change will i receive"
        | "how much change should i receive"
        | "how much change do you get" => Change,
        "how much do i save"
        | "how much did i save"
        | "what is the discount amount"
        | "how much is the discount" => Saved,
        _ => return None,
    };
    Some((body.strip_prefix("if ").unwrap_or(body), ask))
}
fn payment(s: &str) -> Option<(&str, &str)> {
    for sep in [
        ". i ",
        ", i ",
        " and i ",
        " and ",
        ". you ",
        " and you ",
        ". if i ",
    ] {
        if let Some((items, rest)) = s.rsplit_once(sep) {
            if let Some(p) = prefix(
                rest,
                &[
                    "paid with ",
                    "pay with ",
                    "paid ",
                    "pay ",
                    "handed over ",
                    "gave the cashier ",
                ],
            ) {
                return Some((items, p));
            }
        }
    }
    None
}
fn transaction(s: &str) -> Option<(i128, &'static str)> {
    let (body, ask) = request(s)?;
    let mut book = Ledger::default();
    let (items, cash) = if ask == Ask::Change {
        let (items, p) = payment(body)?;
        (items, Some(book.price(p)?))
    } else {
        (body, None)
    };
    let total = if let Some((base, rate)) = discount(items) {
        let cost = basket(&mut book, base)?;
        let saved = if let Some(percent) = rate.strip_suffix('%') {
            let bp = fixed(percent, 2)?;
            if bp > 10000 {
                return None;
            }
            exact(cost.checked_mul(bp)?, 10000)?
        } else {
            book.price(rate)?
        };
        if saved > cost {
            return None;
        }
        if ask == Ask::Saved {
            saved
        } else {
            cost.checked_sub(saved)?
        }
    } else {
        if ask == Ask::Saved
            || (!items.contains(" at ") && !items.contains(" costing ") && cash.is_none())
        {
            return None;
        }
        basket(&mut book, items)?
    };
    let due = if let Some(p) = cash {
        p.checked_sub(total)?
    } else {
        total
    };
    (due >= 0).then_some((due, book.0?))
}

// Cross multiplication compares even non-terminating unit prices exactly.
fn offer<'a>(book: &mut Ledger, s: &'a str) -> Option<(&'a str, char, i128, &'a str, i128)> {
    let (a, b) = s
        .split_once(" for ")
        .or_else(|| s.split_once(" costs "))
        .or_else(|| s.split_once(" at "))?;
    let (size, price) = if measure(a).is_some() { (a, b) } else { (b, a) };
    let (dim, q, name) = measure(size)?;
    if !name.is_empty() && !product(name) {
        return None;
    }
    Some((size, dim, q, name, book.price(price)?))
}
fn compare(s: &str) -> Option<String> {
    let (ask, list) = if let Some((list, q)) = s.rsplit_once(". ") {
        (q, list)
    } else {
        s.split_once(": ")
            .or_else(|| s.split_once(", "))
            .or_else(|| s.split_once("? "))?
    };
    let (kind, requested) = match ask.split_once(" per ") {
        Some((k, u)) => (k, Some(unit(u)?.0)),
        None => (ask, None),
    };
    if !matches!(
        kind,
        "which is cheaper"
            | "which one is cheaper"
            | "which pack is cheaper"
            | "which is better value"
            | "which is the better value"
            | "which is a better deal"
            | "which is a better buy"
            | "which option is cheaper"
            | "which is the better deal"
            | "which is the better buy"
            | "which has the lower unit price"
            | "which costs less"
    ) {
        return None;
    }
    let (a, b) = list
        .split_once(" or ")
        .or_else(|| list.split_once(" vs "))
        .or_else(|| list.split_once(" versus "))
        .or_else(|| list.split_once(" and "))?;
    let mut book = Ledger::default();
    let (left, dim, x, name, p) = offer(&mut book, a.strip_suffix(',').unwrap_or(a))?;
    let (right, d, y, other, r) = offer(&mut book, b)?;
    if dim != d || name != other || requested.is_some_and(|u| u != dim) {
        return None;
    }
    use std::cmp::Ordering::*;
    let order = p.checked_mul(y)?.cmp(&r.checked_mul(x)?);
    // Plain cheaper may refer to shelf price rather than unit cost.
    if requested.is_none()
        && (kind.contains("cheaper") || kind.ends_with("less"))
        && p.cmp(&r) != order
    {
        return None;
    }
    Some(
        match order {
            Equal => "Same unit price",
            Less => left,
            Greater => right,
        }
        .to_owned(),
    )
}

pub(crate) fn resolve(raw: &str) -> Option<String> {
    if raw.len() > 1024 || raw.chars().any(char::is_control) {
        return None;
    }
    let text = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    let text = text.strip_suffix('.').unwrap_or(&text);
    let number = output_suffix(
        text,
        &[
            ". return only the number",
            ". give only the number",
            ". answer with only the number",
            ". number only",
            ". answer with just the number",
            ". reply with only the number",
        ],
    );
    let body = number.unwrap_or(text);
    let body = body.strip_suffix('?').unwrap_or(body);
    if number.is_none() {
        if let Some(answer) = compare(body) {
            return Some(answer);
        }
    }
    let (v, symbol) = transaction(body)?;
    let major = v / 100;
    let minor = v % 100;
    if symbol.is_empty() || number.is_some() {
        return Some(if minor == 0 {
            major.to_string()
        } else {
            format!("{major}.{minor:02}")
                .trim_end_matches('0')
                .to_owned()
        });
    }
    Some(format!("{symbol}{major}.{minor:02}"))
}
fn output_suffix<'a>(s: &'a str, options: &[&str]) -> Option<&'a str> {
    options.iter().find_map(|p| {
        let body = s.strip_suffix(p.strip_prefix('.')?)?;
        body.strip_suffix('.').or_else(|| body.strip_suffix('?'))
    })
}

#[cfg(test)]
mod tests {
    use super::resolve;
    #[test]
    fn totals() {
        assert_eq!(
            resolve("I buy 3 buns at $1.50 each. What is the total? Return only the number.")
                .as_deref(),
            Some("4.5")
        );
        for (s,want) in [
            ("I bought 3 pears at $1.25 each and 2 apples at $0.55 each. What is the total?","$4.85"),
            ("I buy 750 g of rice at ₹48/kg and 1.5 L milk at ₹40 per litre. I pay with ₹100. How much change?","₹4.00"),
            ("A hat costs £18.50 with a 10% discount. What is the final price?","£16.65"),
            ("The bill is $30 with 12.5% off. How much do I save?","$3.75"),
            ("I bought 2 towels at €9 each with €2 off and paid with €20. How much change?","€4.00"),
            ("Which is cheaper per kg: 350 g for $2 or 1 kg for $5?","1 kg"),
            ("750 ml for 3 or 2 L for 8. Which is better value?","Same unit price"),
            ("Which is better value: $5 for 3 m or $2 for 125 cm?","125 cm"),
        ]{assert_eq!(resolve(s).as_deref(),Some(want),"{s}")}
    }
    #[test]
    fn abstains() {
        for s in ["The bill is $8. I paid £10. How much change?","I buy 2 hats at $6. What is the total?","What is $1.01 after a 50% discount?","What is 110% off $10?","I buy 1 kg tea at $3/L. What is the total?","The bill is $30. I paid $20. How much change?","Which is cheaper per g: 1 l for 3 or 1 kg for 4?","Which is better value: 0 g for $1 or 1 kg for $2?","Which is better value: 9999999999999999 kg for $9999999999999999 or 9999999999999998 kg for $9999999999999998?","I buy 2 pens at $1 each. What is the total? Send it."]{assert_eq!(resolve(s),None,"{s}")}
    }
}
// Complete story clauses only. Keep count, yes/no, and monetary projections
// distinct so display instructions cannot change the selected operation.
pub(crate) mod tally {
    use super::{Ledger, fixed, line, prefix, product};
    enum Value {
        Count(i128),
        Cash(i128),
        Decision(bool),
    }
    use Value::*;
    fn count(s: &str) -> Option<i128> {
        match s {
            "one" | "a" | "an" => Some(1),
            _ => fixed(s, 0),
        }
    }
    fn item(s: &str) -> bool {
        !s.contains(' ')
            && product(s)
            && !matches!(
                s,
                "around"
                    | "approximately"
                    | "maybe"
                    | "some"
                    | "another"
                    | "double"
                    | "twice"
                    | "pair"
                    | "pairs"
                    | "cents"
                    | "euros"
                    | "million"
                    | "each"
                    | "every"
                    | "any"
                    | "different"
                    | "several"
                    | "additional"
            )
    }
    pub(in crate::composition) fn same(a: &str, b: &str) -> bool {
        fn plural(a: &str, b: &str) -> bool {
            b.strip_suffix('s') == Some(a)
                || (a.ends_with(['x', 's']) && b.strip_suffix("es") == Some(a))
                || a.strip_suffix('y')
                    .is_some_and(|base| b.strip_suffix("ies") == Some(base))
        }
        item(a) && item(b) && (a == b || plural(a, b) || plural(b, a))
    }
    fn budget(s: &str) -> Option<&str> {
        prefix(
            s,
            &[
                "i have ",
                "my budget is ",
                "i have a budget of ",
                "with a budget of ",
                "with ",
                "my budget is set at ",
                "i can spend ",
            ],
        )
    }
    fn rate<'a>(book: &mut Ledger, s: &'a str) -> Option<(&'a str, i128)> {
        let (subject, p) = s
            .split_once(" costs ")
            .or_else(|| s.split_once(" cost "))
            .or_else(|| s.split_once(" are "))?;
        let name = prefix(subject, &["each ", "a ", "an ", "one "]);
        let each = p
            .strip_suffix(" each")
            .or_else(|| p.strip_suffix(" apiece"));
        if name.is_none() && each.is_none() {
            return None;
        }
        let noun = name.unwrap_or(subject);
        item(noun).then_some((noun, book.price(each.unwrap_or(p))?))
    }
    fn quantity(s: &str, name: &str) -> Option<i128> {
        let (n, u) = s.split_once(' ')?;
        same(u, name).then_some(count(n)?)
    }
    fn compare(balance: i128, cost: i128, q: &str) -> Option<Value> {
        Some(match q {
            "can i afford it"
            | "can i afford them"
            | "can i afford this"
            | "do i have enough money"
            | "do i have enough" => Decision(balance >= cost),
            "how much more do i need" | "how much am i short" | "how much more money do i need" => {
                Cash(cost.checked_sub(balance)?.max(0))
            }
            "how much is left"
            | "how much money do i have left"
            | "how much do i have left"
            | "how much will i have left"
            | "how much money is left"
            | "how much change did i get"
            | "how much change do i get"
            | "how much change should i get"
                if balance >= cost =>
            {
                Cash(balance.checked_sub(cost)?)
            }
            _ => return None,
        })
    }
    fn priced(book: &mut Ledger, f: &str, q: &str) -> Option<Value> {
        let (a, b) = f
            .split_once(". ")
            .or_else(|| f.split_once(" and "))
            .or_else(|| f.split_once(", "))?;
        let (cash, terms) = if let Some(c) = budget(a) {
            (c, b)
        } else {
            (budget(b)?, a)
        };
        let balance = book.price(cash)?;
        let (terms, fee) = match terms.split_once(" plus a ") {
            Some((t, p)) => (
                t,
                book.price(
                    p.strip_suffix(" delivery fee")
                        .or_else(|| p.strip_suffix(" flat fee"))?,
                )?,
            ),
            None => (terms, 0),
        };
        let (terms, purchase) = terms
            .split_once(". i want to buy ")
            .or_else(|| terms.split_once(". i buy "))
            .map_or((terms, None), |(t, p)| (t, Some(p)));
        let (name, price) = rate(book, terms)?;
        if purchase.is_none()
            && prefix(terms, &["a ", "an ", "one "]).is_some()
            && matches!(
                q,
                "can i afford it" | "do i have enough money" | "how much more do i need"
            )
        {
            return compare(balance, price.checked_add(fee)?, q);
        }
        let cost = |s| quantity(s, name)?.checked_mul(price)?.checked_add(fee);
        if let Some(p) = purchase {
            return compare(balance, cost(p)?, q);
        }
        if let Some(p) = prefix(
            q,
            &[
                "can i afford to buy ",
                "can i afford ",
                "can i buy ",
                "do i have enough money for ",
                "do i have enough for ",
            ],
        ) {
            return Some(Decision(balance >= cost(p)?));
        }
        if let Some(p) = prefix(
            q,
            &[
                "how much more do i need for ",
                "how much more money do i need for ",
            ],
        ) {
            return compare(balance, cost(p)?, "how much more do i need");
        }
        if let Some(p) = prefix(
            q,
            &[
                "how much will i have left after buying ",
                "how much money will i have left if i buy ",
                "how much is left after buying ",
            ],
        ) {
            return compare(balance, cost(p)?, "how much is left");
        }
        let w: Vec<_> = q.split_whitespace().collect();
        match w.as_slice() {
            ["how", "many", "can", "i", "buy" | "afford"] => (),
            ["how", "many", u, "can", "i", "buy" | "afford"] if same(name, u) => (),
            _ => return None,
        }
        Some(Count(balance.checked_sub(fee)?.max(0).checked_div(price)?))
    }
    fn total(book: &mut Ledger, s: &str) -> Option<i128> {
        let list = prefix(
            s,
            &[
                "i bought ",
                "i buy ",
                "we bought ",
                "we buy ",
                "i spent ",
                "i spend ",
                "i paid ",
            ],
        )
        .unwrap_or(s);
        list.replace(", and ", ", ")
            .replace(" and ", ", ")
            .split(", ")
            .try_fold(0i128, |sum, part| {
                let amount = if part.contains(" at ") || part.contains(" costing ") {
                    line(book, part)?
                } else if let Some((money, label)) =
                    part.split_once(" on ").or_else(|| part.split_once(" for "))
                {
                    if !item(label) {
                        return None;
                    }
                    book.price(money)?
                } else if let Some((label, money)) = part
                    .split_once(" costs ")
                    .or_else(|| part.split_once(" cost "))
                {
                    if !item(prefix(label, &["a ", "an ", "the "]).unwrap_or(label)) {
                        return None;
                    }
                    book.price(money)?
                } else {
                    book.price(part)?
                };
                sum.checked_add(amount)
            })
    }
    fn money(book: &mut Ledger, f: &str, q: &str) -> Option<Value> {
        if matches!(
            q,
            "what is the total cost"
                | "what is the total"
                | "what's the total"
                | "how much did i spend"
                | "how much did i spend in total"
                | "how much did i spend altogether"
                | "how much did i pay in total"
                | "how much is that in total"
                | "how much do i pay in total"
        ) {
            return Some(Cash(total(book, f)?));
        }
        if let Some((name, price)) = rate(book, f) {
            let goods = prefix(q, &["how much do ", "how much will ", "how much would "])?
                .strip_suffix(" cost")?;
            return Some(Cash(price.checked_mul(quantity(goods, name)?)?));
        }
        if let Some((a, b)) = f.rsplit_once(". ") {
            if let Some(c) = prefix(b, &["i pay with ", "i paid with "]) {
                return compare(book.price(c)?, total(book, a)?, q);
            }
        }
        if let Some((a, b)) = f.split_once(". ").or_else(|| f.split_once(" and ")) {
            if let Some(c) = budget(a) {
                if let Some(p) = prefix(
                    b,
                    &[
                        "i spend ",
                        "spend ",
                        "i spent ",
                        "spent ",
                        "i buy ",
                        "buy ",
                        "i bought ",
                        "i want to buy ",
                        "the bill is ",
                        "it costs ",
                    ],
                ) {
                    return compare(book.price(c)?, total(book, p)?, q);
                }
            }
        }
        priced(book, f, q)
    }
    // The direction is a property of the question, not of the division:
    // covering a demand rounds up, filling complete containers rounds down.
    fn packs(book: &mut Ledger, f: &str, q: &str) -> Option<Value> {
        let (a, b) = f.split_once(". ").or_else(|| f.split_once(" and "))?;
        let demand = |s: &str| {
            s.starts_with("i need ")
                || s.starts_with("we need ")
                || s.starts_with("i have ")
                || s.starts_with("we have ")
        };
        let (stock, rule) = if demand(a) { (a, b) } else { (b, a) };
        let (who, stock) = stock.split_once(' ')?;
        if !matches!(who, "i" | "we") {
            return None;
        }
        let (verb, stock) = stock.split_once(' ')?;
        let (n, goods) = stock.split_once(' ')?;
        let n = count(n)?;
        let (rule, price) = rule
            .split_once(" for ")
            .map_or((rule, None), |(r, p)| (r, Some(p)));
        let words: Vec<_> = rule.split_whitespace().collect();
        let (container, size) = match words.as_slice() {
            [u, "come" | "comes", "in", c, "of", k]
            | [u, "are", "sold", "in", c, "of", k]
            | [u, "are", "only", "sold", "in", c, "of", k]
            | [u, "come", "only", "in", c, "of", k]
                if same(goods, u) =>
            {
                (*c, count(k)?)
            }
            ["a" | "each" | "one", c, "holds" | "contains" | "has", k, u] if same(goods, u) => {
                (*c, count(k)?)
            }
            _ => return None,
        };
        if ![
            "pack", "packet", "box", "bag", "carton", "bundle", "case", "crate", "package", "tray",
            "roll",
        ]
        .iter()
        .any(|c| same(c, container))
        {
            return None;
        }
        let full = n.checked_div(size)?;
        let rem = n.checked_rem(size)?;
        let needed = full.checked_add(i128::from(rem != 0))?;
        if let Some(p) = price {
            if verb != "need"
                || !matches!(
                    q,
                    "what is the minimum cost" | "how much will it cost" | "what is the total cost"
                )
            {
                return None;
            }
            return Some(Cash(
                needed.checked_mul(
                    book.price(
                        p.strip_suffix(" per pack")
                            .filter(|_| same(container, "pack"))
                            .unwrap_or(p),
                    )?,
                )?,
            ));
        }
        let ask: Vec<_> = q.split_whitespace().collect();
        let ["how", "many", rest @ ..] = ask.as_slice() else {
            return None;
        };
        Some(Count(match rest {
            [c, "do", actor, "need"]
            | [c, "must", actor, "buy"]
            | [c, "do", actor, "need", "to", "buy"]
                if *actor == who && same(container, c) && verb == "need" =>
            {
                needed
            }
            [c, "are", "needed"] | [c, "are", "required"]
                if same(container, c) && matches!(verb, "need" | "have") =>
            {
                needed
            }
            ["extra", u, "will", actor, "have"]
                if *actor == who && same(goods, u) && verb == "need" =>
            {
                needed.checked_mul(size)?.checked_sub(n)?
            }
            ["full", c, "can", actor, "fill" | "make"]
                if *actor == who && same(container, c) && verb == "have" =>
            {
                full
            }
            [u, "will", "be", "left", "over"] | [u, "are", "left", "over"]
                if same(goods, u) && verb == "have" =>
            {
                rem
            }
            _ => return None,
        }))
    }
    pub(crate) fn resolve(raw: &str) -> Option<String> {
        if raw.len() > 1024 || raw.chars().any(char::is_control) {
            return None;
        }
        let text = raw
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase();
        let text = text.strip_suffix('.').unwrap_or(&text);
        let (body, style) = text
            .split_once("? ")
            .unwrap_or((text.strip_suffix('?').unwrap_or(text), ""));
        let style = prefix(
            style,
            &[
                "return ",
                "answer with ",
                "answer ",
                "reply with ",
                "give ",
                "output ",
                "respond with ",
            ],
        )
        .unwrap_or(style);
        let style = prefix(style, &["only ", "just "])
            .or_else(|| style.strip_suffix(" only"))
            .unwrap_or(style);
        let style = prefix(style, &["the ", "a ", "an "]).unwrap_or(style);
        let boundary = body.rfind(". ").into_iter().chain(body.rfind(", ")).max()?;
        let (f, q) = (&body[..boundary], &body[boundary + 2..]);
        let mut book = Ledger::default();
        let value = packs(&mut book, f, q).or_else(|| money(&mut book, f, q))?;
        match (value, style) {
            (Decision(v), "" | "yes or no" | "one word") => {
                Some(if v { "Yes" } else { "No" }.into())
            }
            (Count(n), "" | "integer" | "number" | "digits" | "count" | "whole number") => {
                Some(n.to_string())
            }
            (Cash(n), style) => {
                let symbol = book.0?;
                let amount = format!("{}.{:02}", n / 100, n % 100);
                match style {
                    "" if !symbol.is_empty() => Some(format!("{symbol}{amount}")),
                    "" | "number" | "numeric answer" => Some(
                        amount
                            .trim_end_matches('0')
                            .trim_end_matches('.')
                            .to_owned(),
                    ),
                    "integer" | "digits" if n % 100 == 0 => Some((n / 100).to_string()),
                    "number with two decimal places"
                    | "number with 2 decimal places"
                    | "number to two decimal places" => Some(amount),
                    "amount with a dollar sign and two decimal places" if symbol == "$" => {
                        Some(format!("${amount}"))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tally_checks {
    use crate::exact_reply::resolve;

    #[test]
    fn affordable_and_totals() {
        for (q, answer) in [
            ("I have $20. Tickets cost $4 each. Can I afford 5 tickets? Answer yes or no.", "Yes"),
            ("I have $19.99. Tickets cost $4 each. Can I afford 5 tickets?", "No"),
            ("I have £19.99. Tickets cost £4 each. How much more do I need for 5 tickets?", "£0.01"),
            ("I have $20. Tickets cost $4 each plus a $3 flat fee. How many tickets can I buy?", "4"),
            ("I spent $3.20 on tea and $2.50 on fruit. How much did I spend in total?", "$5.70"),
            ("I have $17. I spend $3 on tea and $4.10 on fruit. How much do I have left? Return only the number with two decimal places.", "9.90"),
            ("I bought 3 pens at $2 each and 2 books at $4 each. What is the total cost?", "$14.00"),
            ("I bought 3 pens at $2 each and 2 books at $4 each. What is the total cost? Return only the number.", "14"),
            ("I need 31 pens. Pens come in packs of 6 for $2.25. What is the minimum cost?", "$13.50"),
        ] {
            assert_eq!(resolve(q).as_deref(), Some(answer), "{q}");
        }
    }

    #[test]
    fn pack_boundaries() {
        for n in 0..=30u32 {
            for size in 1..=8 {
                let q = format!("I need {n} pens. Pens come in packs of {size}. How many packs do I need?");
                assert_eq!(super::tally::resolve(&q), Some(n.div_ceil(size).to_string()));
                let q = format!("I have {n} pins. Each box holds {size} pins. How many full boxes can I fill?");
                assert_eq!(super::tally::resolve(&q), Some((n / size).to_string()));
            }
        }
    }

    #[test]
    fn no_partial_ledgers() {
        for q in [
            "I have $18. Tickets cost $4 each. How many pens can I buy?",
            "I have $18. Tickets cost $4 each. How many tickets or books can I buy?",
            "I have $18. Tickets cost $4 each. How much will I have left after buying 4 books?",
            "I have $18. Tickets cost €4 each. Can I afford 4 tickets?",
            "I have $18. Tickets cost $4 each. Can I afford 4 tickets and lunch?",
            "I have $18. Tickets cost $4 each. Can I afford 4 tickets? Explain.",
            "I have 31 pens. Each box holds 6 books. How many full boxes can I fill?",
            "I need 31 pens. Pens come in packs of 0. How many packs do I need?",
            "I need 31 pens. Pens come in packs of 2.5. How many packs do I need?",
            "I need 31 pens. Pens come in packs of 6. How many bags do I need?",
        ] {
            assert_eq!(resolve(q), None, "{q}");
        }
    }
}
