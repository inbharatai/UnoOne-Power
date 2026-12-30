//! Narrow, exact story arithmetic. Keep measured amounts distinct from bare
//! counts, civil clock readings and durations. Never infer a response format.
const SCALE: u64 = 1000;
fn has(w: &[&str], choices: &str) -> bool {
    choices.split_whitespace().any(|c| w.contains(&c))
}
fn phrase(w: &[&str], p: &[&str]) -> bool {
    w.windows(p.len()).any(|s| s == p)
}
fn same(a: &str, b: &str) -> bool {
    a == b
        || ["s", "es"]
            .iter()
            .any(|s| a.strip_suffix(s) == Some(b) || b.strip_suffix(s) == Some(a))
        || a.strip_suffix('y')
            .is_some_and(|x| Some(x) == b.strip_suffix("ies"))
}
fn small(s: &str) -> Option<u64> {
    [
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
    ]
    .iter()
    .position(|&x| x == s)
    .map(|n| n as u64)
}
fn pair(w: &[&str]) -> Option<(u64, usize)> {
    let s = *w.first()?;
    if let Some(n) = small(s) {
        return Some((n, 1));
    }
    let tens = [
        "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ]
    .iter()
    .position(|&x| x == s)? as u64
        + 2;
    match w.get(1).and_then(|s| small(s)) {
        Some(n @ 1..=9) => Some((10 * tens + n, 2)),
        _ => Some((10 * tens, 1)),
    }
}
// Return thousandths and number of consumed tokens. Values are bounded so
// even a product of two normalized operands fits comfortably in u128.
pub(crate) fn number(w: &[&str]) -> Option<(u64, usize)> {
    let s = *w.first()?;
    let (mut n, mut len) = if s.starts_with(|c: char| c.is_ascii_digit()) {
        let (a, f) = s.split_once('.').unwrap_or((s, ""));
        if f.len() > 3 || a.len() > 9 {
            return None;
        }
        let frac = if f.is_empty() {
            0
        } else {
            f.parse::<u64>().ok()? * 10u64.pow(3 - f.len() as u32)
        };
        (a.parse::<u64>().ok()? * SCALE + frac, 1)
    } else if w.starts_with(&["half", "a"]) || w.starts_with(&["half", "an"]) {
        (500, 2)
    } else {
        let (mut x, mut i) = pair(w)?;
        if (1..10).contains(&x) && w.get(i) == Some(&"hundred") {
            x *= 100;
            i += 1;
            let j = i + usize::from(w.get(i) == Some(&"and"));
            if let Some((z, k)) = pair(&w[j..]) {
                x += z;
                i = j + k
            }
        }
        (x * SCALE, i)
    };
    if n % SCALE == 0 {
        match &w[len..] {
            ["and", "a" | "one", "half", ..] => {
                n += 500;
                len += 3
            }
            ["and", "a" | "one", "quarter", ..] => {
                n += 250;
                len += 3
            }
            ["and", "three", "quarters", ..] => {
                n += 750;
                len += 3
            }
            _ => {}
        }
    }
    Some((n, len))
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Dim {
    Count,
    Mass,
    Volume,
    Time,
    Clock,
}
use Dim::*;
fn unit(s: &str) -> Option<(Dim, u64)> {
    Some(match s.strip_suffix('s').unwrap_or(s) {
        "ml" | "milliliter" | "millilitre" => (Volume, 1),
        "l" | "liter" | "litre" => (Volume, 1000),
        "mg" | "milligram" => (Mass, 1),
        "g" | "gram" => (Mass, 1000),
        "kg" | "kilogram" | "kilo" => (Mass, 1_000_000),
        "min" | "minute" => (Time, 1),
        "hour" | "hr" => (Time, 60),
        _ => return None,
    })
}
#[derive(Clone, Copy)]
struct Term {
    at: usize,
    end: usize,
    dim: Dim,
    value: u64,
}
impl Term {
    fn whole(self) -> Option<u64> {
        (self.value % SCALE == 0).then_some(self.value / SCALE)
    }
}
fn terms(w: &[&str]) -> Option<Vec<Term>> {
    let mut v = Vec::new();
    let mut i = 0;
    while i < w.len() {
        let at = i;
        let s = w[i];
        if matches!(s, "hh:mm" | "h:mm") {
            i += 1;
            continue;
        }
        let (dim, value) = if let Some((a, b)) = s.split_once(':') {
            if a.len() > 2 || b.len() != 2 {
                return None;
            }
            let h = a.parse::<u64>().ok()?;
            let m = b.parse::<u64>().ok()?;
            if h >= 24 || m >= 60 {
                return None;
            }
            i += 1;
            (Clock, (60 * h + m) * SCALE)
        } else if let Some((n, k)) = number(&w[i..]) {
            i += k;
            let (d, f) = w.get(i).and_then(|s| unit(s)).unwrap_or((Count, 1));
            i += usize::from(d != Count);
            (d, n.checked_mul(f)?)
        } else {
            if s.contains(|c: char| c.is_ascii_digit())
                || has(&[s], "hundred thousand million half quarter quarters dozen")
            {
                return None;
            }
            i += 1;
            continue;
        };
        v.push(Term {
            at,
            end: i,
            dim,
            value,
        });
        if v.len() > 5 {
            return None;
        }
    }
    Some(v)
}
fn time(w: &[&str], q: &[&str], v: &[Term]) -> Option<String> {
    let padded = q.contains(&"hh:mm");
    let short = q.contains(&"h:mm");
    let render = |t: u64| match (padded, short) {
        (true, false) => Some(format!("{:02}:{:02}", t / 60, t % 60)),
        (false, true) => Some(format!("{}:{:02}", t / 60, t % 60)),
        _ => None,
    };
    if has(w, "break breaks pause pauses lunch")
        && !phrase(w, &["without", "a", "break"])
        && !phrase(w, &["no", "break"])
    {
        return None;
    }
    if let [a, b] = v {
        if a.dim == Clock && b.dim == Clock {
            if padded
                || short
                || !has(q, "minutes mins")
                || has(q, "hours hrs")
                || !(has(w, "from between start started starts began begins in")
                    && has(
                        &w[a.end..b.at],
                        "to until and out ended ends finished finishes",
                    ))
            {
                return None;
            }
            let start = a.whole()?;
            let end = b.whole()?;
            let next = phrase(w, &["next", "day"]) || w.contains(&"overnight");
            if next && phrase(w, &["same", "day"]) {
                return None;
            }
            return Some(
                (end + 1440 * u64::from(next))
                    .checked_sub(start)?
                    .to_string(),
            );
        }
    }
    let mut clock = None;
    let mut span = 0u64;
    let mut count = 0;
    let mut label = None;
    for t in v {
        match t.dim {
            Clock if clock.is_none() => clock = Some(t.whole()?),
            Time => {
                span = span.checked_add(t.whole()?)?;
                count += 1
            }
            Count if t.at == v[0].at => label = Some(t.whole()?),
            _ => return None,
        }
    }
    if count == 0 || span == 0 {
        return None;
    }
    if let Some(c) = clock {
        if label.is_some() || span >= 1440 || !padded || has(q, "minutes hours") {
            return None;
        }
        let latest = has(q, "leave depart departure start")
            && has(q, "latest last when time")
            && has(w, "by arrive arrival deadline reach due")
            && has(w, "take takes lasts duration requires for away");
        let finish = has(q, "end ends finish finishes ending finishing done over")
            && has(w, "start starts started begins began begin")
            && has(w, "lasts lasting takes runs duration for");
        if latest == finish || has(w, "before after") {
            return None;
        }
        if count > 1
            && !(count == 2
                && v.windows(2).any(|p| {
                    p[0].dim == Time
                        && p[1].dim == Time
                        && matches!(w[p[0].end - 1], "hours" | "hour" | "hr" | "hrs")
                        && matches!(w[p[1].end - 1], "minutes" | "minute" | "min" | "mins")
                        && matches!(&w[p[0].end..p[1].at], [] | ["and"])
                }))
        {
            return None;
        }
        render(if latest {
            (c + 1440 - span) % 1440
        } else {
            (c + span) % 1440
        })
    } else {
        if count < 2
            || label.is_some_and(|n| n != count)
            || !has(q, "combined total altogether together sum")
            || has(w, "each per")
            || has(q, "hours hrs")
        {
            return None;
        }
        if !padded && !short && has(q, "minutes mins") {
            Some(span.to_string())
        } else {
            render(span)
        }
    }
}
fn exact(n: u128, d: u128) -> Option<String> {
    (d != 0 && n % d == 0).then(|| (n / d).to_string())
}
fn measure(w: &[&str], q: &[&str], v: &[Term], asked: &[Term]) -> Option<String> {
    let mut units = q.iter().filter_map(|s| unit(s));
    let (dim, factor) = units.next()?;
    if units.next().is_some() || !matches!(dim, Mass | Volume) {
        return None;
    }
    let divisor = u128::from(factor * SCALE);
    match (v, asked) {
        ([a, b], [])
            if a.dim == dim
                && b.dim == dim
                && has(q, "left remaining remain remains remainder") =>
        {
            let mid = &w[a.end..b.at];
            let before = &w[..a.at];
            let (stock, used) = if mid.contains(&"from")
                && has(
                    before,
                    "took removed used poured drank extracted consumed subtracted",
                )
                && has(mid, "full initial original")
            {
                (b, a)
            } else if has(mid, "used removed took poured drank consumed lost spent")
                && has(
                    before,
                    "had have holds contains started full contained with",
                )
            {
                (a, b)
            } else {
                return None;
            };
            exact(u128::from(stock.value.checked_sub(used.value)?), divisor)
        }
        ([a], [b])
            if a.dim == dim
                && b.dim == Count
                && has(&q[..b.at], "into for in need needed require required") =>
        {
            let head = &w[..a.at];
            let name = *q.get(b.end)?;
            let per = matches!(head,["a"|"an"|"each"|"every",x,..] if same(x,name))
                || matches!(&w[a.end..],[..,"per",x] if same(x,name));
            if !per || !has(w, "takes needs uses requires contains per") || b.value == 0 {
                return None;
            }
            exact(
                u128::from(a.value) * u128::from(b.value),
                divisor * u128::from(SCALE),
            )
        }
        _ => None,
    }
}
fn counts(w: &[&str], q: &[&str], v: &[Term]) -> Option<String> {
    match v {
        [a, b, c]
            if has(&w[..a.at], "each every")
                && has(&w[a.end..b.at], "needs need takes requires require uses")
                && has(&w[b.end..c.at], "have has got own already")
                && has(q, "more additional short missing") =>
        {
            if !same(w.get(b.end)?, w.get(c.end)?) || !has(q, "need needed required short missing")
            {
                return None;
            }
            if let ["how", "many", "more" | "additional", x, ..] = q {
                if !matches!(*x, "do" | "are" | "will" | "does" | "is") && !same(x, w[b.end]) {
                    return None;
                }
            }
            Some(
                a.whole()?
                    .checked_mul(b.whole()?)?
                    .checked_sub(c.whole()?)?
                    .to_string(),
            )
        }
        [a, b] => {
            let mid = &w[a.end..b.at];
            let tail = &w[b.end..];
            let floor = has(q, "full complete completely fully")
                || q.windows(2).any(|p| p[0] == "whole" && p[1] != "number");
            let ceil = has(q, "minimum fewest least");
            if floor == ceil
                || has(q, "left leftover remainder more extra")
                || !has(mid, "into in among using need needs fit hold holds takes")
                || !has(mid, "hold holds fit fits capacity each per of takes")
                    && !has(tail, "each apiece per")
            {
                return None;
            }
            let name = mid
                .windows(2)
                .find(|p| matches!(p[0], "into" | "in" | "among" | "using"))
                .map(|p| p[1])
                .or_else(|| {
                    mid.windows(3)
                        .find(|p| p[0] == "each" && matches!(p[2], "holds" | "takes"))
                        .map(|p| p[1])
                })
                .or_else(|| tail.windows(2).find(|p| p[0] == "per").map(|p| p[1]))?;
            if same(name, w[a.end])
                || q.iter().any(|x| same(x, w[a.end]))
                || !q.iter().any(|s| same(name, s))
                || !matches!(tail, [] | ["each" | "apiece"] | ["per", _])
                    && !matches!(tail,[x]|[x,"each"] if same(x,w[a.end]))
            {
                return None;
            }
            let n = a.whole()?;
            let size = b.whole()?;
            let k = n.checked_div(size)?;
            Some((k + u64::from(ceil && n % size != 0)).to_string())
        }
        _ => None,
    }
}
fn normalize(raw: &str) -> Option<String> {
    if raw.len() > 900 || raw.matches('?').count() > 1 {
        return None;
    }
    let text = raw
        .to_ascii_lowercase()
        .replace('’', "'")
        .replace("24-hour", "civil")
        .replace("24 hour ", "civil ")
        .replace("leading zero", "padded");
    let mut out = String::new();
    let mut prev = ' ';
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let next = chars.peek().copied().unwrap_or(' ');
        match c {
            'a'..='z' | '0'..='9' | '\'' => {
                if prev.is_ascii_digit() && c.is_ascii_alphabetic() {
                    out.push(' ')
                }
                out.push(c)
            }
            '.' if next.is_ascii_digit() && prev.is_ascii_digit() => out.push(c),
            '.' | ',' if next.is_ascii_digit() => return None,
            ':' if prev.is_ascii_digit() || next.is_ascii_digit() || next == 'm' && prev == 'h' => {
                out.push(c)
            }
            '-' if prev.is_ascii_alphabetic() && next.is_ascii_alphabetic() => out.push(' '),
            '?' | '.' | ',' | ':' | ';' | '!' | ' ' | '\t' | '\n' | '\r' => out.push(' '),
            _ => return None,
        }
        prev = c;
    }
    Some(out)
}
pub(crate) fn resolve(raw: &str) -> Option<String> {
    let text = normalize(raw)?;
    let words: Vec<_> = text.split_whitespace().collect();
    if has(
        &words,
        "or not don't never roughly approximately about around estimate maybe nearly almost average round rounded
         extra except plus minus another later earlier delayed delay delays buffer stop stops twice double triple
         maximum less pm timezone utc gmt dst tomorrow yesterday seconds second weeks days
         explain explanation reasoning steps show describe list then also send email save post texted write create
         book schedule remind set add include translate print ignore instead json markdown words spelled currency
         decimals decimal delete call notify upload download attach append message log update store convert separately",
    ) || phrase(&words, &["more", "than"])
        || phrase(&words, &["less", "than"])
    {
        return None;
    }
    let i = words.iter().position(|s| {
        matches!(
            *s,
            "how"
                | "what"
                | "what's"
                | "when"
                | "give"
                | "find"
                | "calculate"
                | "return"
                | "output"
                | "reply"
                | "report"
                | "tell"
        )
    })?;
    let (w, q) = words.split_at(i);
    if !(has(q, "only just")
        || phrase(q, &["without", "units"])
        || phrase(q, &["no", "other", "text"])
        || phrase(q, &["no", "units"]))
    {
        return None;
    }
    // Require the answer specification to end the request. A trailing
    // instruction must not be silently discarded as narrative.
    let marker = q.iter().rposition(|s| {
        matches!(
            *s,
            "only" | "just" | "without" | "no" | "digits" | "number" | "integer" | "hh:mm" | "h:mm"
        )
    })?;
    if !q[marker + 1..].iter().all(|x| {
        has(
            &[x],
            "units unit other text please format notation time with a padded civil clock",
        )
    }) || phrase(q, &["with", "units"])
        || phrase(q, &["with", "the", "units"])
    {
        return None;
    }
    let v = terms(w)?;
    let asked = terms(q)?;
    // A conjunction in the request is valid only inside a parsed quantity.
    if q.iter()
        .enumerate()
        .any(|(i, s)| *s == "and" && !asked.iter().any(|t| t.at < i && i < t.end))
    {
        return None;
    }
    if v.iter().any(|t| matches!(t.dim, Clock | Time)) {
        if has(q, "hh:mm h:mm") && has(q, "digits integer number") || has(w, "additional am") {
            return None;
        }
        if !asked.is_empty()
            || q.iter().filter_map(|s| unit(s)).any(|(d, _)| d != Time)
            || (!has(q, "hh:mm h:mm") && !has(q, "digits number integer"))
        {
            return None;
        }
        time(w, q, &v)
    } else {
        if !has(q, "digits number integer") || has(q, "hh:mm h:mm") {
            return None;
        }
        if v.iter().any(|t| t.dim != Count) {
            measure(w, q, &v, &asked)
        } else if asked.is_empty() && !words.iter().any(|s| unit(s).is_some()) {
            counts(w, q, &v)
        } else {
            None
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn variations() {
        for (q, a) in [
            (
                "Each of my thirteen racks needs six pegs. I have twenty-three pegs. How many more do I need? Digits only.",
                "55",
            ),
            (
                "We removed 125 g from a full 2 kg jar. Give the remaining mass in grams as a number without units.",
                "1875",
            ),
            (
                "We had 2.75 litres and used 450 ml. How many millilitres remain? Only the number.",
                "2300",
            ),
            (
                "Each tray requires 0.4 kg. How many grams for three and a half trays? Number only.",
                "1400",
            ),
            (
                "My shift starts at 22:45 and lasts 2 hours and 30 minutes. Give only the finish time in HH:MM.",
                "01:15",
            ),
            (
                "I must arrive by 00:05. Travel takes thirty minutes. What's the latest departure? HH:MM only.",
                "23:35",
            ),
            (
                "I worked from 03:49 until 06:12. How many minutes? Digits only.",
                "143",
            ),
            (
                "Three tracks run 22 minutes, 29 minutes and 14 minutes. Give the combined duration as H:MM only.",
                "1:05",
            ),
        ] {
            assert_eq!(resolve(q).as_deref(), Some(a), "{q}")
        }
    }
    #[test]
    fn packing() {
        assert_eq!(
            resolve("I have 33 badges. Each box holds 8 badges. How many full boxes? Digits only.")
                .as_deref(),
            Some("4")
        );
        for n in 1..100 {
            for (mode, k) in [("full", n / 7), ("fewest", (n + 6) / 7)] {
                let q = format!(
                    "I put {n} cards into bags that hold 7 each. How many {mode} bags? Digits only."
                );
                assert_eq!(resolve(&q), Some(k.to_string()))
            }
        }
    }
    #[test]
    fn abstain() {
        for q in [
            "I have 15 cards. Each bag holds 4 coins. How many full bags? Digits only.",
            "We removed 20 ml from a full 2 kg jar. Give only the remaining number in grams.",
            "We removed 20 g from a full 2 kg jar. Give only the remaining number in liters.",
            "We removed 20 g from a full 2 kg jar. Give only the remaining whole number in kg.",
            "Each tray requires 0.4 kg. How many grams for three crates? Number only.",
            "I worked from 09:01 until 09:25. How many minutes? Digits only. File the result.",
            "I put 19 cards into bags of 0 each. How many full bags? Digits only.",
            "I put 19 cards into bags of 5 each. How many full cards? Digits only.",
            "I worked from 03:49 until 06:12 with a break. How many minutes? Digits only.",
            "I worked from 18:49 until 06:12. How many minutes? Digits only.",
            "I must arrive by 24:65. Travel takes 9 minutes. What's the latest departure? HH:MM only.",
            "I must arrive by 12:45. Travel takes 9 minutes. What's the latest departure? HH:MM only. Send an email.",
            "Three tracks run 22 minutes and 14 minutes. Give their combined length as H:MM only.",
        ] {
            assert_eq!(resolve(q), None, "{q}")
        }
    }
}
