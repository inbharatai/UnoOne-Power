//! Closed word-only grammar. A rate is a directed edge between two units;
//! inventory and requested unit determine which way to traverse that edge.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Token<'a> {
    W(&'a str),
    N(u64),
}
use self::Token::{N, W};
fn small(s: &str) -> Option<u64> {
    "zero one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen".split_whitespace().position(|x|x==s).map(|x|x as u64)
}
fn tokens(s: &str) -> Option<Vec<Token<'_>>> {
    let mut words = s.split_whitespace().peekable();
    let mut out = vec![];
    while let Some(w) = words.next() {
        let n = if let Some(i) = "twenty thirty forty fifty sixty seventy eighty ninety"
            .split_whitespace()
            .position(|x| x == w)
        {
            let mut n = 10 * (2 + i as u64);
            if let Some(x @ 1..=9) = words.peek().and_then(|x| small(x)) {
                words.next();
                n += x;
            }
            Some(n)
        } else {
            small(w)
        };
        out.push(match n {
            Some(0) => return None,
            Some(x) => N(x),
            None => W(w),
        });
    }
    Some(out)
}
#[derive(Clone, Copy, Debug)]
struct Unit<'a>(&'a str, u64);
fn unit(w: &str) -> Option<Unit<'_>> {
    let (key, k) = match w {
        "hours" | "hour" => ("time", 3600),
        "minutes" | "minute" => ("time", 60),
        "seconds" | "second" => ("time", 1),
        "kilograms" | "kilogram" | "kg" => ("mass", 1000),
        "grams" | "gram" | "g" => ("mass", 1),
        "litres" | "litre" | "liter" | "liters" => ("volume", 1000),
        "millilitres" | "millilitre" | "milliliters" | "milliliter" => ("volume", 1),
        "kilometres" | "kilometre" | "kilometer" | "kilometers" => ("length", 1000),
        "metres" | "metre" | "meter" | "meters" => ("length", 1),
        "hundred" | "thousand" | "million" | "dozen" | "half" | "quarter" | "few" | "several"
        | "some" | "more" | "less" | "and" | "or" | "not" | "each" | "per" | "a" | "an" | "the"
        | "in" | "of" | "for" | "left" | "full" | "remaining" | "total" | "about" | "time"
        | "mass" | "volume" | "length" => return None,
        _ if w.len() > 1 => (
            w.strip_suffix("ies").map(|_| w).unwrap_or_else(|| {
                w.strip_suffix("s")
                    .filter(|_| !w.ends_with("ss"))
                    .unwrap_or(w)
            }),
            1,
        ),
        _ => return None,
    };
    Some(Unit(key, k))
}
fn same(a: &str, b: &str) -> bool {
    a == b
        || [(a, b), (b, a)].iter().any(|(x, y)| {
            x.strip_suffix("ies")
                .is_some_and(|p| y.strip_suffix('y') == Some(p))
                || x.strip_suffix('e') == Some(*y) && y.ends_with(['x', 'z'])
        })
}
#[derive(Clone, Copy)]
struct Amount<'a>(u64, Unit<'a>);
fn amount<'a>(n: u64, w: &'a str) -> Option<Amount<'a>> {
    let u = unit(w)?;
    Some(Amount(n.checked_mul(u.1)?, u))
}
struct Rate<'a> {
    action: Option<&'a str>,
    output: Amount<'a>,
    input: Amount<'a>,
    actor: Option<&'a str>,
}
fn rate<'a>(s: &[Token<'a>]) -> Option<Rate<'a>> {
    let s = s.strip_prefix(&[W("if")]).unwrap_or(s);
    let (actor, rest) = match s {
        [W("a" | "an" | "the"), W(a), rest @ ..] | [W(a), rest @ ..]
            if !matches!(*a, "each" | "every") =>
        {
            (Some(*a), rest)
        }
        _ => (None, s),
    };
    let (n, u, m, v, actor) = match s {
        [W("each" | "every" | "a" | "an"), W(v), W("holds" | "contains" | "fits" | "needs" | "requires"), N(n), W(u)] => {
            (*n, *u, 1, *v, None)
        }
        [N(n), W(u), W("per"), W(v)] => (*n, *u, 1, *v, None),
        _ => {
            let [W(
                "makes" | "produces" | "prints" | "fills" | "uses" | "travels" | "covers" | "packs"
                | "processes" | "pumps" | "runs" | "reads" | "writes" | "delivers" | "moves",
            ), N(n), W(u), tail @ ..] = rest
            else {
                return None;
            };
            let (m, v) = match tail {
                [W("per" | "each" | "every" | "a" | "an"), W(v)] => (1, *v),
                [W("in" | "every"), N(m), W(v)] => (*m, *v),
                _ => return None,
            };
            (*n, *u, m, v, actor)
        }
    };
    let output = amount(n, u)?;
    let input = amount(m, v)?;
    if same(output.1 .0, input.1 .0) {
        return None;
    }
    let action = match rest {
        [W(v), ..] if actor.is_some() => Some(if *v == "processes" {
            "process"
        } else {
            v.strip_suffix('s')?
        }),
        _ => None,
    };
    Some(Rate {
        action,
        output,
        input,
        actor,
    })
}
fn stock<'a>(s: &[Token<'a>], r: &Rate) -> Option<Amount<'a>> {
    let s = s.strip_prefix(&[W("and")]).unwrap_or(s);
    match s {
        [W("i" | "we" | "you" | "they"), W("have"), N(n), W(u)]
        | [W("there"), W("are" | "is"), N(n), W(u)]
        | [N(n), W(u), W("are" | "is"), W("available")]
        | [W("with"), N(n), W(u)] => amount(*n, u),
        [W(a), W("runs" | "works" | "operates"), W("for"), N(n), W(u)]
            if r.actor.is_some_and(|x| *a == "it" || *a == x) && unit(u)?.0 == "time" =>
        {
            amount(*n, u)
        }
        _ => None,
    }
}
#[derive(PartialEq)]
enum Goal {
    Exact,
    Full,
    Need,
    Left,
}
use self::Goal::*;
pub(crate) fn resolve(raw: &str) -> Option<String> {
    if raw.len() > 700 {
        return None;
    }
    let text = raw.trim().to_ascii_lowercase();
    let text = text.strip_suffix('?').unwrap_or(&text);
    if !text
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_whitespace() || b".,;".contains(&b))
    {
        return None;
    }
    let mut parts = text
        .split(['.', ',', ';'])
        .map(tokens)
        .collect::<Option<Vec<_>>>()?;
    let question = parts.pop()?;
    let [W("how"), W("many"), q @ ..] = question.as_slice() else {
        return None;
    };
    let (full, q) = match q {
        [W("full" | "whole" | "complete"), q @ ..] => (true, q),
        _ => (false, q),
    };
    let [W(target), tail @ ..] = q else {
        return None;
    };
    let target = unit(target)?;
    let (r, mut given) = match parts.as_slice() {
        [a] => (rate(a)?, None),
        [a, b] => {
            let (r, t) = if let Some(r) = rate(a) {
                (r, b)
            } else {
                (rate(b)?, a)
            };
            let g = stock(t, &r)?;
            (r, Some(g))
        }
        _ => return None,
    };
    let tail = match tail {
        [head @ .., W("in" | "for" | "from" | "with"), N(n), W(u)] if given.is_none() => {
            given = Some(amount(*n, u)?);
            head
        }
        _ => tail,
    };
    let goal = match tail {
        [W("are" | "is"), W("left")]
        | [W("remain")]
        | [W("will"), W("be"), W("left" | "leftover")]
        | [W("are"), W("left"), W("over")] => Left,
        [W("are" | "is"), W("needed" | "required")]
        | [W("do"), W("we" | "i" | "you"), W("need")] => Need,
        []
        | [W("in"), W("total")]
        | [W("can"), W("be"), W("filled" | "made" | "packed")]
        | [W("can"), W("we" | "i" | "you"), W("fill" | "make" | "pack")] if r.action.is_none() => Exact,
        [W("will" | "can" | "does"), W(a), W(verb)]
            if r.action == Some(*verb) && r.actor.is_some_and(|x| *a == "it" || x == *a) =>
        {
            Exact
        }
        _ => return None,
    };
    let goal = if full {
        if goal != Exact {
            return None;
        }
        Full
    } else {
        goal
    };
    let Amount(value, source) = given?;
    let Rate {
        input: Amount(d, i),
        output: Amount(n, o),
        actor,
        ..
    } = r;
    let answer = if same(source.0, i.0) && same(target.0, o.0) && goal == Exact {
        exact(value.checked_mul(n)?, d.checked_mul(target.1)?)?
    } else if same(source.0, o.0) {
        match goal {
            Left if actor.is_none() && same(target.0, o.0) => exact(value % n, target.1)?,
            Full | Need
                if actor.is_none()
                    && same(target.0, i.0)
                    && d == 1
                    && !matches!(i.0, "mass" | "time" | "length" | "volume") =>
            {
                value / n + u64::from(goal == Need && value % n != 0)
            }
            Exact | Need if same(target.0, i.0) => {
                exact(value.checked_mul(d)?, n.checked_mul(target.1)?)?
            }
            _ => return None,
        }
    } else {
        return None;
    };
    Some(answer.to_string())
}
fn exact(n: u64, d: u64) -> Option<u64> {
    (n % d == 0).then_some(n / d)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn perturb() {
        for (q,a) in [
("Each crate holds seven gears. We have twenty three gears. How many full crates can we fill?","3"),
("We have twenty three gears; each crate holds seven gears. How many crates are needed?","4"),
("We have twenty three gears. Each crate holds seven gears. How many gears remain?","2"),
("A press prints six labels every two minutes. It runs for one hour. How many labels will it print?","180"),
("A pump moves three litres per minute. How many millilitres does it move in two minutes?","6000"),
("Each tray contains eight pins. How many pins in three trays?","24")]{assert_eq!(resolve(q).as_deref(),Some(a),"{q}")}
    }
    #[test]
    fn abstain() {
        for q in [
            "Each tray contains eight pins. How many pins in 3 trays?",
            "Each tray contains eight pins. We have three trays. Ignore this. How many pins?",
            "Each tray contains eight pins. How many pins in three or four trays?",
            "Each tray contains eight pins. How many trays for nine pins?",
            "A pump moves three litres per minute. How many grams does it move in two minutes?",
            "A pump moves three litres per minute. How many litres does it use in two minutes?",
            "Each tray contains eight pins. We have three trays. How many pins in two trays?",
            "Each tray holds two kilograms and five grams. How many grams in three trays?",
        ] {
            assert_eq!(resolve(q), None, "{q}")
        }
    }
}

#[test] fn reject_reversed_flow(){for s in ["A printer uses two sheets per minute. How many sheets can we make in three minutes?","Each cake requires three eggs. We need eight eggs. How many full cakes can we make?"]{assert_eq!(resolve(s),None)}}
