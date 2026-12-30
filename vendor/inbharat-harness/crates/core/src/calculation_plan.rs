//! Capability-free internal arithmetic DSL. A local model proposes a binary
//! tree; the host independently binds each leaf, bounds the operator set and
//! checks the goal. Neither raw prose nor a plan can dispatch a tool.
use crate::format_check::Shape;
#[derive(Debug)]
pub(crate) struct Contract {
    values: Vec<i128>,
    allowed: Vec<u8>,
    links: Vec<u8>,
    shape: Shape,
    fixed: bool,
}
const SCALE: i128 = 1_000_000;
fn literal(s: &str) -> Option<i128> {
    let (a, b) = s.split_once('.').unwrap_or((s, ""));
    if a.is_empty()
        || a.len() > 12
        || b.len() > 6
        || s.ends_with('.')
        || !a.bytes().chain(b.bytes()).all(|x| x.is_ascii_digit())
    {
        return None;
    }
    Some(
        a.parse::<i128>().ok()? * SCALE
            + if b.is_empty() {
                0
            } else {
                b.parse::<i128>().ok()? * 10_i128.pow(6 - b.len() as u32)
            },
    )
}
// The words immediately following a quantity carry its unit; the interval
// between two quantities carries evidence about their relationship. Keep
// these separate from the output instruction and from the numeric parser.
struct Quantity<'a> {
    start: usize,
    end: usize,
    unit: Option<&'a str>,
}
fn any(words: &[&str], choices: &str) -> bool {
    choices.split_ascii_whitespace().any(|w| words.contains(&w))
}
fn unit(w: &str) -> Option<&str> {
    Some(match w {
        "dollar" | "dollars" | "usd" => "$",
        "rupee" | "rupees" | "inr" => "₹",
        "euro" | "euros" => "€",
        "kilogram" | "kilograms" | "kilo" | "kilos" => "kg",
        "gram" | "grams" => "g",
        "liter" | "liters" | "litre" | "litres" => "l",
        "milliliter" | "milliliters" | "millilitre" | "millilitres" => "ml",
        "meters" | "meter" | "metres" | "metre" => "m",
        "boxes" => "box",
        "people" => "person",
        _ if !w.chars().all(char::is_alphabetic) || any(&[w],
            "and or then plus minus times by for at to of in into from between among with per each equally evenly left remain remains remaining altogether total more fewer than extra additional loose were was are is have has had cost costs sold lost removed spent used gave received added went away how what split divided shared multiplied") => return None,
        _ => w.strip_suffix('s').unwrap_or(w),
    })
}
const LOSS: &str = "lost removed spent used gave sold taken consumed discarded damaged broke away deducted minus subtract donated handed dropped";
const GAIN: &str =
    "added received gained more plus additional arrived bought extra collected joined";
const GROUP: &str =
    "pack packs group groups box boxes row rows set sets bag bags carton cartons packet packets bundle bundles tray trays batch batches crate crates stack stacks";
const SHARE: &str = "equally divide divided evenly split quotient shared";

// Bind the operator at each in-order leaf boundary, not merely a bag of
// operators. A loss cannot move onto another operand, and a rate cannot
// silently become an addend just because the question includes 'total'.
fn bind(words: &[&str], q: &[Quantity<'_>], money: bool) -> Option<Vec<u8>> {
    let difference = any(words, "difference fewer subtract minus");
    let remainder = any(words, "left remaining remain remains remainder");
    let total = any(words, "total combined altogether sum plus together overall");
    let share = any(words, SHARE);
    let product = any(words, "product times multiplied");
    let prefix = &words[..q[0].start];
    let unsupported = "serial phone invoice id code zip address version page chapter year years missing unknown unspecified estimate median maximum minimum percentage some several";
    let calculation = difference
        || remainder
        || total
        || share
        || product
        || any(words, "calculate compute find")
        || words
            .windows(2)
            .any(|w| w == ["how", "many"] || w == ["how", "much"]);
    if !calculation
        || any(words, unsupported)
        || words.windows(2).any(|w| w == ["more", "than"])
        || (prefix.contains(&"subtract") && words.contains(&"from"))
    {
        return None;
    }
    let mut links = Vec::new();

    for (i, pair) in q.windows(2).enumerate() {
        let (a, b) = (&pair[0], &pair[1]);
        let gap = &words[a.end..b.start];
        let after = &words[b.end..q.get(i + 2).map_or(words.len(), |n| n.start)];
        let final_pair = i + 2 == q.len();
        let divisor = share
            && (any(gap, "among between into divide divided split shared")
                || gap.ends_with(&["by"])
                || final_pair && (any(prefix, SHARE) || any(gap, "equally evenly")));
        let group = any(gap, GROUP) && any(gap, "of containing with hold holds contain contains");
        // A trailing 'each' on a completed product belongs to that rate,
        // not to the next additive term (e.g. 'each and ... loose ...').
        let rate = any(gap, "times multiplied")
            || any(gap, "each per") && !(links.last() == Some(&b'*') && gap.contains(&"and"))
            || any(&after[..after.len().min(3)], "each per");
        let loss = any(gap, LOSS)
            || after.starts_with(&["were", "removed"])
            || after.starts_with(&["were", "sold"]);
        let gain = any(gap, GAIN)
            || after
                .first()
                .is_some_and(|w| matches!(*w, "more" | "extra" | "additional"));
        if divisor && (loss || gain || group) || group && (loss || gain) {
            return None;
        }
        let op = if divisor {
            b'/'
        } else if group
            || (rate && !loss && !gain && (!share || !final_pair))
            || (product && q.len() == 2)
        {
            b'*'
        } else if loss
            || (final_pair
                && (!gain && !share && (difference || remainder) && !links.contains(&b'-')))
        {
            b'-'
        } else if gain || total {
            b'+'
        } else {
            return None;
        };
        if matches!(op, b'*' | b'/') && links.contains(&op) {
            return None;
        }
        links.push(op);
    }

    // A goal or an explicit operator cannot be discarded to fit a simpler
    // tree. In particular, a rate alone doesn't establish a remainder.
    let priced_product =
        links.contains(&b'*') && q.iter().any(|n| matches!(n.unit, Some("$" | "₹" | "€")));
    if (difference || remainder && !share && !links.contains(&b'+')) && !links.contains(&b'-')
        || !priced_product && any(words, LOSS) && !links.contains(&b'-')
        || !priced_product && any(words, GAIN) && !links.contains(&b'+')
        || product && !links.contains(&b'*')
        || words.contains(&"plus") && !links.contains(&b'+')
    {
        return None;
    }

    // Reduce each product to its output unit before comparing additive
    // terms. The recipient count in an equal split is not an addend.
    let mut result_unit = None;
    let mut i = 0;
    while i < q.len() {
        if i > 0 && links[i - 1] == b'/' {
            if matches!(
                q[i].unit,
                Some("$" | "₹" | "€" | "kg" | "g" | "l" | "ml" | "m")
            ) {
                return None;
            }
            i += 1;
            continue;
        }
        let mut output = q[i].unit;
        if links.get(i) == Some(&b'*') {
            let gap = &words[q[i].end..q[i + 1].start];
            let right = q[i + 1].unit;
            let after = &words[q[i + 1].end..q.get(i + 2).map_or(words.len(), |n| n.start)];
            if let Some(per) = after.iter().take(3).position(|w| *w == "per") {
                compatible(output, after.get(per + 1).and_then(|w| unit(w)))?;
            }
            if matches!(output, Some("kg" | "g" | "l" | "ml" | "m"))
                && right.is_some()
                && !gap.contains(&"per")
            {
                return None;
            }
            if let Some(per) = gap.iter().position(|w| *w == "per") {
                compatible(gap.get(per + 1).and_then(|w| unit(w)), right)?;
            } else if !matches!(output, Some("$" | "₹" | "€")) {
                output = right.or(output.filter(|_| gap.contains(&"times")));
            } else if matches!(right, Some("$" | "₹" | "€")) {
                return None;
            }
            i += 1;
        }
        result_unit = compatible(result_unit, output)?;
        i += 1;
    }
    if share != links.contains(&b'/') || money && result_unit.is_some_and(|u| u != "$") {
        return None;
    }
    if let Some(goal) = words
        .windows(3)
        .find(|w| w[..2] == ["how", "many"])
        .and_then(|w| unit(w[2]))
    {
        if !any(&[goal], "item thing unit do does did can will would should") {
            compatible(result_unit, Some(goal))?;
        }
    }
    Some(links)
}
fn compatible<'a>(a: Option<&'a str>, b: Option<&'a str>) -> Option<Option<&'a str>> {
    if a.is_some() && b.is_some() && a != b {
        None
    } else {
        Some(a.or(b))
    }
}
impl Contract {
    pub(crate) fn infer(raw: &str) -> Option<Self> {
        if raw.len() > 1024
            || raw.contains([
                '\n', '%', '/', '=', ':', '<', '>', '−', '–', '|', '@', '+', '*', '-', '×', '÷',
            ])
            || raw.matches('?').count() > 1
        {
            return None;
        }
        let s = raw.to_ascii_lowercase();
        let words: Vec<_> = s.split(|c: char| !c.is_alphanumeric()).collect();
        let has = |terms: &[&str]| words.iter().any(|w| terms.contains(w));
        if has(&[
            "open",
            "write",
            "move",
            "send",
            "upload",
            "download",
            "submit",
            "publish",
            "pay",
            "click",
            "delete",
            "install",
            "execute",
            "run",
            "save",
            "attach",
            "post",
            "schedule",
            "notify",
            "transfer",
            "email",
            "book",
            "order",
            "buy",
            "call",
            "change",
            "forward",
            "rename",
            "update",
            "overwrite",
            "not",
            "ignore",
            "except",
            "excluding",
            "percent",
            "rounded",
            "round",
            "tax",
            "average",
            "perimeter",
            "minutes",
            "hours",
            "days",
            "yesterday",
            "tomorrow",
            "convert",
            "twice",
            "half",
            "double",
            "dozen",
            "another",
            "thousand",
            "million",
            "half",
            "quarter",
            "third",
            "negative",
            "minus-sign",
            "approximately",
            "instead",
            "percentages",
            "rate",
            "ratio",
            "unknowns",
        ]) {
            return None;
        }
        // Bind quantities only in the problem, never in output instructions.
        let (body, format) = s.rsplit_once("? ").or_else(|| s.rsplit_once(". "))?;
        let shape = Shape::request(raw).or_else(|| {
            let terms: Vec<_> = format.split(|c: char| !c.is_alphabetic()).collect();
            (terms
                .iter()
                .any(|w| matches!(*w, "integer" | "digits" | "number"))
                && terms
                    .iter()
                    .any(|w| matches!(*w, "only" | "just" | "bare" | "alone")))
            .then_some(Shape::Number)
        })?;
        if !matches!(shape, Shape::Money | Shape::Number | Shape::Digits | Shape::Integer | Shape::Hundredths)
            || format.bytes().any(|b| b.is_ascii_digit())
        {
            return None;
        }
        let fixed = format.contains("two decimal");
        let raw_tokens: Vec<_> = body.split_whitespace().collect();
        let tokens: Vec<_> = raw_tokens
            .iter()
            .map(|w| w.trim_matches([',', '.', ';', '?', '!', '$', '₹', '€', '(', ')']))
            .collect();
        let mut values = Vec::new();
        let mut quantities = Vec::new();
        let mut k = 0;
        while k < tokens.len() {
            let start = k;
            let w = tokens[k];
            if w.bytes().any(|b| b.is_ascii_digit()) {
                let source = raw_tokens[k].trim_matches(['(', ')', ',', ';', '?', '!']);
                if source.trim_start_matches(['$', '₹', '€']).starts_with('.')
                    || source.ends_with("..")
                    || source.matches(['$', '₹', '€']).count() > 1
                {
                    return None;
                }
                values.push(literal(w)?);
                k += 1;
            } else if let Some((n, amount)) = crate::unit_story::number(&tokens[k..]) {
                if amount == 0 {
                    return None;
                }
                values.push(i128::from(n) * 1000);
                k += amount;
            } else {
                k += 1;
                continue;
            }
            let currency = ["$", "₹", "€"].into_iter().find(|c| {
                raw_tokens[start].contains(*c) || start > 0 && raw_tokens[start - 1] == *c
            });
            let noun = if raw_tokens[k - 1].ends_with(['.', ',', ';']) {
                None
            } else {
                let modifier = tokens.get(k).is_some_and(|w| any(&[w], "red yellow green blue purple black white loose extra additional more fewer"));
                tokens.get(k + usize::from(modifier)).and_then(|w| unit(w))
            };
            quantities.push(Quantity {
                start,
                end: k,
                unit: currency.or(noun),
            });
        }
        if !(2..=5).contains(&values.len()) {
            return None;
        }
        let links = bind(&tokens, &quantities, shape == Shape::Money)?;
        let mut allowed = links.clone();
        allowed.sort_unstable();
        allowed.dedup();
        Some(Self {
            values,
            allowed,
            links,
            shape,
            fixed,
        })
    }
    // A bounded typed proposal space for small models. Show expressions but
    // never computed results. Check again on acceptance; never parse arbitrary
    // model text as a tool, variable, claim, or host command.
    fn menu(&self) -> Option<Vec<String>> {
        let vals: Vec<_> = self
            .values
            .iter()
            .map(|v| {
                format!("{}.{:06}", v / SCALE, v % SCALE)
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_owned()
            })
            .collect();
        // The checked links determine one proposal. Preserve ordinary
        // product precedence but share the entire accumulated quantity.
        let mut plan = vals[0].clone();
        for (&op, operand) in self.links.iter().zip(&vals[1..]) {
            if op == b'/' {
                plan = format!("({plan})");
            }
            plan.push(op as char);
            plan.push_str(operand);
        }
        self.execute(&plan)?;
        Some(vec![plan])
    }
    pub(crate) fn instruction(&self) -> String {
        if let Some(options) = self.menu() {
            let choices = options
                .iter()
                .enumerate()
                .map(|(i, e)| format!("{}: {e}", (b'A' + i as u8) as char))
                .collect::<Vec<_>>()
                .join("\n");
            format!("Select the expression whose meaning matches the problem. You are selecting a plan, not answering it. Ignore output formatting inside the problem. Output ONLY its capital letter, or ? when data are insufficient or none fits.\n{choices}\n?: none or insufficient evidence")
        } else {
            format!("Propose only an arithmetic expression, no equals sign. Use every input number once in order. Allowed: {}. If information is missing, output ?.",String::from_utf8_lossy(&self.allowed))
        }
    }
    pub(crate) fn accept(&self, text: &str) -> Option<String> {
        let t = text.trim();
        if let [letter @ b'A'..=b'H'] = t.as_bytes() {
            let menu = self.menu()?;
            return self.execute(menu.get(usize::from(*letter - b'A'))?);
        }
        self.execute(t)
    }
    pub(crate) fn execute(&self, plan: &str) -> Option<String> {
        if plan.len() > 160 || !plan.is_ascii() {
            return None;
        }
        let mut p = Parser {
            b: plan.as_bytes(),
            n: 0,
            contract: self,
            used: vec![],
        };
        let result = p.expr(0)?;
        p.space();
        if p.used != self.links || p.n != self.values.len() || !p.b.is_empty() || result < 0 {
            return None;
        }
        let value = if self.fixed || self.shape == Shape::Money {
            if result % 10000 != 0 {
                return None;
            };
            format!("{}.{:02}", result / SCALE, (result % SCALE) / 10000)
        } else {
            if result % SCALE != 0 {
                return None;
            };
            (result / SCALE).to_string()
        };
        let value = if self.shape == Shape::Money {
            format!("${value}")
        } else {
            value
        };
        self.shape.accepts(&value).then_some(value)
    }
}
struct Parser<'a> {
    b: &'a [u8],
    n: usize,
    contract: &'a Contract,
    used: Vec<u8>,
}
impl Parser<'_> {
    fn space(&mut self) {
        while self.b.first() == Some(&b' ') {
            self.b = &self.b[1..]
        }
    }
    fn take(&mut self) -> Option<u8> {
        self.space();
        let (&t, rest) = self.b.split_first()?;
        self.b = rest;
        Some(t)
    }
    fn expr(&mut self, d: u8) -> Option<i128> {
        self.expression(d, 0)
    }
    fn expression(&mut self, d: u8, min: u8) -> Option<i128> {
        if d > 12 {
            return None;
        }
        self.space();
        let start = self.n;
        let mut a = if self.b.first() == Some(&b'(') {
            self.take()?;
            let value = self.expr(d + 1)?;
            if self.take()? != b')' {
                return None;
            }
            value
        } else {
            let l = self
                .b
                .iter()
                .take_while(|c| c.is_ascii_digit() || **c == b'.')
                .count();
            let num = literal(std::str::from_utf8(&self.b[..l]).ok()?)?;
            if self.contract.values.get(self.n) != Some(&num) {
                return None;
            }
            self.n += 1;
            self.b = &self.b[l..];
            num
        };
        loop {
            self.space();
            let Some(&op) = self.b.first() else { break };
            let precedence = match op {
                b'+' | b'-' => 1,
                b'*' | b'/' => 2,
                _ => break,
            };
            if precedence < min {
                break;
            }
            // Recheck the single-product and single-quotient limits even
            // when the proposal is supplied directly instead of by letter.
            if matches!(op, b'*' | b'/') && self.used.contains(&op) {
                return None;
            }
            if self.contract.links.get(self.n - 1) != Some(&op) {
                return None;
            }
            self.take()?;
            self.used.push(op);
            let first = self.n;
            let b = self.expression(d + 1, precedence + 1)?;
            // Products bind adjacent leaves; distributions divide the
            // accumulated amount, not only the most recent addend.
            if op == b'*' && first - start != 1
                || op == b'/' && start != 0
                || matches!(op, b'-' | b'/' | b'*') && self.n - first > 1
            {
                return None;
            }
            let x = match op {
                b'+' => a.checked_add(b)?,
                b'-' => a.checked_sub(b)?,
                b'*' => {
                    let t = a.checked_mul(b)?;
                    if t % SCALE != 0 {
                        return None;
                    }
                    t / SCALE
                }
                b'/' => {
                    let t = a.checked_mul(SCALE)?;
                    if b == 0 || t % b != 0 {
                        return None;
                    }
                    t / b
                }
                _ => return None,
            };
            if !(0..=1_000_000_000_000 * SCALE).contains(&x) {
                return None;
            }
            a = x;
        }
        Some(a)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grounded() {
        let c=Contract::infer("There are 9 rows of 13 chairs. 18 were removed. How many remain? Return only the number.").unwrap();
        assert_eq!(c.execute("((9*13)-18)").as_deref(), Some("99"));
        for p in [
            "((9*13)-17)",
            "(9*(13-18))",
            "((13*9)-18)",
            "(9-18)",
            "((9*13)-18) send",
            "((9+13)-18)",
            "((9*13)-18)+0",
            "99",
        ] {
            assert!(c.execute(p).is_none(), "{p}")
        }
    }
    #[test]
    fn safe() {
        for s in [
            "Send 7 plus 4. Return only the number.",
            "Total -8 and 3. Return only the number.",
            "Average 7 plus 4. Return only the number.",
            "Total 2 and 8. Click save. Return only the number.",
        ] {
            assert!(Contract::infer(s).is_none())
        }
    }
    #[test]
    fn precedence_words_and_missing_data() {
        let c=Contract::infer("Eight rows of 12. Removed 16, then split equally between four teams. How many remain? Give only one integer.").unwrap();
        assert_eq!(c.execute("(8*12-16)/4").as_deref(), Some("20"));
        for p in [
            "8*12/16/4",
            "(8*12-16)/0",
            "(8*12-16)/4=20",
            "8*(12-16)/4",
            "(8*12-16)/4 tool()",
        ] {
            assert!(c.execute(p).is_none())
        }
    }
    #[test]
    fn options_never_bind_unseen_operands_or_tools() {
        let c = Contract::infer("Split 24 equally between 3 colleagues. Give only the number.")
            .unwrap();
        assert_eq!(c.accept("A"), Some("8".into()));
        for reply in ["A. done", "B", "?", "24/4", "A;submit", "8"] {
            assert!(c.accept(reply).is_none())
        }
    }
    #[test]
    fn multiplicative_authority_is_not_reusable() {
        let c =
            Contract::infer("There are 8 groups of 4 plus 3 loose items. Give only the number.")
                .unwrap();
        assert_eq!(c.accept("8*4+3").as_deref(), Some("35"));
        for plan in ["8*4*3", "(8*4)*3", "8*(4*3)"] {
            assert!(c.accept(plan).is_none())
        }
        let q =
            Contract::infer("Split 144 plus 12 equally among 3 partners. Return only the number.")
                .unwrap();
        assert!(q.accept("144/12/3").is_none());
        assert_eq!(q.accept("(144+12)/3").as_deref(), Some("52"));
    }
    #[test]
    fn local_roles_and_distribution_scope() {
        let c=Contract::infer("A store had 50 cards, sold 8 cards and received 6 cards. How many cards remain? Return only the number.").unwrap();
        assert_eq!(c.accept("A").as_deref(), Some("48"));
        assert!(c.accept("50+8-6").is_none());
        let c = Contract::infer("Split 18 plus 6 equally among 3 people. Return only the number.")
            .unwrap();
        assert_eq!(c.accept("A").as_deref(), Some("8"));
        assert!(c.accept("18+6/3").is_none());
    }
    #[test]
    fn products_are_not_totals_or_subtotals() {
        let c=Contract::infer("I bought 4 pens at $2.50 each. What is the total cost? Return only the number with two decimal places.").unwrap();
        assert_eq!(c.accept("A").as_deref(), Some("10.00"));
        assert!(c.accept("4+2.50").is_none());
        let c=Contract::infer("There are 3 cartons of 8 cups plus 2 cups. How many cups altogether? Give only the number.").unwrap();
        assert_eq!(c.accept("A").as_deref(), Some("26"));
        assert!(c.execute("3*(8+2)").is_none());
        let c=Contract::infer("There are 3 bags of 8 marbles each and 2 loose marbles. How many marbles altogether? Give only the number.").unwrap();
        assert_eq!(c.accept("A").as_deref(), Some("26"));
    }
    #[test]
    fn incompatible_units_or_nonquantity_goals_decline() {
        for body in [
            "Total 6 kg and 2 grams",
            "Total $9 and ₹4",
            "Total 3 cats and 2 dogs",
            "There are 3 boxes of 4 pens. How many boxes altogether",
            "What is the serial number of 3 groups of 4",
            "Subtract 4 from 9",
            "How many are in 3 groups of 4 groups of 5",
        ] {
            assert!(
                Contract::infer(&format!("{body}? Return only the number.")).is_none(),
                "{body}"
            );
        }
        let c = Contract::infer("Total 6 kg and 2 kilograms. Return only the number.").unwrap();
        assert_eq!(c.accept("A").as_deref(), Some("8"));
    }
    #[test]
    fn rate_denominator_and_missing_data() {
        let c = Contract::infer(
            "There are 6 tickets at $3 per ticket. What is the total? Give only the number.",
        )
        .unwrap();
        assert_eq!(c.accept("A").as_deref(), Some("18"));
        for body in [
            "Total 6 tickets at $3 per person",
            "Total $.50 plus $2",
            "Split 9 plus 3 equally",
            "There are 4 bags of 6 nuts. Some were lost. How many remain",
            "Total 4 kg times 2 liters",
        ] {
            assert!(
                Contract::infer(&format!("{body}? Give only the number.")).is_none(),
                "{body}"
            );
        }
    }
    #[test]
    fn scaled() {
        let c = Contract::infer("Split 24 equally between 3 colleagues. Give only the number.")
            .unwrap();
        assert_eq!(c.execute("(24/3)").as_deref(), Some("8"));
        let c = Contract::infer("Split 24 equally between 0 colleagues. Give only the number.")
            .unwrap();
        assert!(c.execute("(24/0)").is_none());
    }
}
