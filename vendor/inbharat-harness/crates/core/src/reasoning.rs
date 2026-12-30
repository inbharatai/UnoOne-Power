//! Closed scalar requests. A parse binds every token before evaluation. No
//! inferred rounding, implicit units, approximate values or open-ended prose.
use crate::everyday::{SCALE, decimal, fmt};

#[derive(Clone, Copy)]
enum Select {
    Min,
    Max,
    Count,
}
#[derive(Clone, Copy)]
enum Division {
    Full,
    Needed,
    Remainder,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Dimension {
    Mass,
    Volume,
    Length,
    Time,
}
#[derive(Clone, Copy)]
struct Unit(Dimension, i128);
fn unit(s: &str) -> Option<Unit> {
    use Dimension::*;
    Some(match s {
        "mg" | "milligram" | "milligrams" => Unit(Mass, 1),
        "g" | "gram" | "grams" => Unit(Mass, 1000),
        "kg" | "kilogram" | "kilograms" => Unit(Mass, 1_000_000),
        "ml" | "milliliter" | "milliliters" | "millilitre" | "millilitres" => Unit(Volume, 1),
        "l" | "liter" | "liters" | "litre" | "litres" => Unit(Volume, 1000),
        "mm" | "millimeter" | "millimeters" => Unit(Length, 1),
        "cm" | "centimeter" | "centimeters" => Unit(Length, 10),
        "m" | "meter" | "meters" | "metre" | "metres" => Unit(Length, 1000),
        "km" | "kilometer" | "kilometers" => Unit(Length, 1_000_000),
        "s" | "second" | "seconds" => Unit(Time, 1),
        "min" | "minute" | "minutes" => Unit(Time, 60),
        "h" | "hour" | "hours" => Unit(Time, 3600),
        _ => return None,
    })
}
struct Measure(Dimension, i128);
impl Measure {
    fn new(n: &str, u: &str) -> Option<Self> {
        let Unit(d, k) = unit(u)?;
        let x = decimal(n)?;
        (x >= 0).then_some(Self(d, x.checked_mul(k)?))
    }
}
// Magnitudes are fixed point; integer ranges and division operate on unscaled
// values. The only path out of a measurement is a dimension-checked projection.
enum Op {
    Scalar(i128),
    Extreme(Select, i128, i128),
    Range {
        lo: i128,
        hi: i128,
        step: i128,
        select: Select,
    },
    Divide(Division, i128, i128),
    MeasureSum(Measure, Vec<(bool, Measure)>, Unit),
}
impl Op {
    fn evaluate(self) -> Option<String> {
        use Select::*;
        let result = match self {
            Self::Scalar(x) => fmt(x),
            Self::Extreme(Min, a, b) => fmt(a.min(b)),
            Self::Extreme(Max, a, b) => fmt(a.max(b)),
            Self::Extreme(Count, ..) => return None,
            Self::Range {
                lo,
                hi,
                step,
                select,
            } => {
                if lo > hi || step <= 0 {
                    return None;
                }
                // Euclidean residues also cover ranges crossing zero.
                let first = lo.checked_add((-lo).rem_euclid(step))?;
                let last = hi - hi.rem_euclid(step);
                match select {
                    Min if first <= hi => first,
                    Max if last >= lo => last,
                    Count if first > hi => 0,
                    Count => (last - first) / step + 1,
                    _ => return None,
                }
                .to_string()
            }
            Self::Divide(mode, total, size) => {
                if total < 0 || size <= 0 {
                    return None;
                }
                let (q, r) = (total / size, total % size);
                match mode {
                    Division::Full => q,
                    Division::Needed => q + i128::from(r != 0),
                    Division::Remainder => r,
                }
                .to_string()
            }
            Self::MeasureSum(Measure(dim, mut sum), terms, Unit(target, k)) => {
                if target != dim {
                    return None;
                }
                for (subtract, Measure(d, x)) in terms {
                    if d != dim {
                        return None;
                    }
                    sum = if subtract {
                        sum.checked_sub(x)?
                    } else {
                        sum.checked_add(x)?
                    };
                }
                if sum % k != 0 {
                    return None;
                }
                fmt(sum / k)
            }
        };
        // Keep both operands and results within the shared decimal envelope.
        decimal(&result)?;
        Some(result)
    }
}
fn integer(n: &str) -> Option<i128> {
    (!n.contains('.')).then_some(decimal(n)? / SCALE)
}
fn natural(n: &str) -> Option<i128> {
    integer(n).filter(|&v| v >= 0)
}
fn magnitude(t: &[&str]) -> Option<i128> {
    let (n, k) = match t {
        [n] => (*n, 1),
        [n, "thousand"] => (*n, 1_000),
        [n, "million"] => (*n, 1_000_000),
        [n, "billion"] => (*n, 1_000_000_000),
        _ => return None,
    };
    decimal(n)?.checked_mul(k)
}
fn select(s: &str) -> Option<Select> {
    Some(match s {
        "smallest" | "smaller" | "least" | "minimum" | "lower" => Select::Min,
        "largest" | "larger" | "greatest" | "maximum" | "higher" => Select::Max,
        _ => return None,
    })
}
fn range(mut t: &[&str], select: Select) -> Option<Op> {
    let step = if let [prefix @ .., "divisible", "by", n] = t {
        t = match (select, prefix) {
            (Select::Count, [bounds @ .., "that", "are"] | [bounds @ .., "are"]) => bounds,
            (Select::Min | Select::Max, [bounds @ .., "that", "is"]) => bounds,
            _ => prefix,
        };
        natural(n)?
    } else {
        1
    };
    let (lo, hi) = match t {
        ["from", a, "to", b, "inclusive"]
        | ["between", a, "and", b, "inclusive"]
        | ["from", a, "through", b] => (integer(a)?, integer(b)?),
        ["greater", "than", a, "and", "less", "than", b]
        | ["strictly", "between", a, "and", b]
        | ["between", a, "and", b, "exclusive"] => {
            let (a, b) = (integer(a)?, integer(b)?);
            if a >= b {
                return None;
            }
            if b - a == 1 && matches!(select, Select::Count) && step > 0 {
                return Some(Op::Scalar(0));
            }
            (a + 1, b - 1)
        }
        ["at", "least", a, "and", "at", "most", b] => (integer(a)?, integer(b)?),
        ["at", "least", a, "and", "less", "than", b] => (integer(a)?, integer(b)? - 1),
        ["greater", "than", a, "and", "at", "most", b] => (integer(a)? + 1, integer(b)?),
        _ => return None,
    };
    Some(Op::Range {
        lo,
        hi,
        step,
        select,
    })
}
fn parse(t: &[&str]) -> Option<Op> {
    use Division::*;
    match t {
        ["how", "many", "integers", rest @ ..] | ["count", "the", "integers", rest @ ..] => {
            return range(rest, Select::Count);
        }
        ["which", "is", op, a @ ..] => {
            let i = a.iter().position(|&s| s == "or")?;
            let (x, y) = a.split_at(i);
            let mut x = x.to_vec();
            let last = x.last_mut()?;
            *last = last.strip_suffix(',').unwrap_or(last);
            let (left, right) = (magnitude(&x)?, magnitude(&y[1..])?);
            if left == right {
                return None;
            } // neither choice is strictly larger
            return Some(Op::Extreme(
                select(op.strip_suffix(',').unwrap_or(op))?,
                left,
                right,
            ));
        }
        [
            "how",
            "many",
            "full",
            "groups",
            "of",
            b,
            "can",
            "be",
            "made",
            "from",
            a,
        ] => return Some(Op::Divide(Full, natural(a)?, natural(b)?)),
        [
            "how",
            "many",
            "boxes",
            "are",
            "needed",
            "for",
            a,
            "items",
            "at",
            b,
            "items",
            "per",
            "box",
        ]
        | [
            "how",
            "many",
            "buses",
            "are",
            "needed",
            "for",
            a,
            "passengers",
            "at",
            b,
            "passengers",
            "per",
            "bus",
        ] => return Some(Op::Divide(Needed, natural(a)?, natural(b)?)),
        [
            "how",
            "many",
            "full",
            b,
            u,
            "containers",
            "can",
            "be",
            "filled",
            "from",
            a,
            v,
        ]
        | [
            "how",
            "many",
            b,
            u,
            "containers",
            "are",
            "needed",
            "for",
            a,
            v,
        ] => {
            let (total, size) = (Measure::new(a, v)?, Measure::new(b, u)?);
            if total.0 != size.0 || !matches!(total.0, Dimension::Volume | Dimension::Mass) {
                return None;
            }
            return Some(Op::Divide(
                if t[2] == "full" { Full } else { Needed },
                total.1,
                size.1,
            ));
        }
        _ => {}
    }
    let t = match t {
        ["what", "is", "the", rest @ ..]
        | ["what", "is", rest @ ..]
        | ["find", "the", rest @ ..]
        | ["calculate" | "compute" | "find", rest @ ..] => rest,
        _ => t,
    };
    Some(match t {
        [
            "length",
            "of",
            "the",
            "overlap",
            "between",
            a,
            "to",
            b,
            "and",
            c,
            "to",
            d,
        ]
        | ["overlap", "length", "of", a, "to", b, "and", c, "to", d] => {
            let (a, b, c, d) = (decimal(a)?, decimal(b)?, decimal(c)?, decimal(d)?);
            if a > b || c > d {
                return None;
            }
            Op::Scalar((b.min(d) - a.max(c)).max(0))
        }
        [op, "integer", rest @ ..] => return range(rest, select(op)?),
        [op, "of", a, "and", b] => {
            let (left,right)=(decimal(a)?,decimal(b)?);
            if left==right && matches!(*op,"larger"|"smaller"|"greater"|"lesser"|"higher"|"lower"){return None}
            Op::Extreme(select(op)?,left,right)
        },
        ["absolute", "value", "of", a] | ["magnitude", "of", a] => Op::Scalar(decimal(a)?.abs()),
        ["distance", "between", a, "and", b]
        | ["absolute", "difference", "between", a, "and", b] => {
            Op::Scalar((decimal(a)? - decimal(b)?).abs())
        }
        [a, k @ ("thousand" | "million" | "billion"), "in", "digits"] => {
            let value = magnitude(&[a, k])?;
            if value < 0 || value % SCALE != 0 {
                return None;
            }
            Op::Scalar(value)
        }
        [a, "mod" | "modulo", b]
        | ["remainder", "of", a, "divided", "by", b]
        | ["remainder", "when", a, "is", "divided", "by", b] => {
            Op::Divide(Remainder, natural(a)?, natural(b)?)
        }
        ["integer", "quotient", "of", a, "divided", "by", b] => {
            Op::Divide(Full, natural(a)?, natural(b)?)
        }
        [a, u, rest @ .., "in", target] if !rest.is_empty() && rest.len() <= 18 => {
            let mut terms = Vec::new();
            for chunk in rest.chunks(3) {
                let [op, b, v] = chunk else { return None };
                let minus = match *op {
                    "+" | "plus" => false,
                    "-" | "minus" => true,
                    _ => return None,
                };
                terms.push((minus, Measure::new(b, v)?));
            }
            Op::MeasureSum(Measure::new(a, u)?, terms, unit(target)?)
        }
        _ => return None,
    })
}
// A presentation clause is optional, but if supplied it must be consumed
// exactly. The common resolver also checks the requested result shape.
fn request(s: &str) -> Option<&str> {
    let s = s.strip_suffix('.').unwrap_or(s);
    let Some(i) = s.rfind("? ").into_iter().chain(s.rfind(". ")).max() else {
        return Some(s.strip_suffix('?').unwrap_or(s));
    };
    let suffix = &s[i + 2..];
    let tail = [
        "reply with ",
        "respond with ",
        "return ",
        "give ",
        "output ",
        "answer with ",
    ]
    .iter()
    .find_map(|p| suffix.strip_prefix(p))
    .unwrap_or(suffix);
    let noun = tail
        .strip_prefix("only ")
        .or_else(|| tail.strip_prefix("just "))
        .or_else(|| tail.strip_suffix(" only"))?;
    matches!(
        noun.strip_prefix("the ").unwrap_or(noun),
        "number" | "integer" | "digits" | "count" | "result" | "answer"
    )
    .then_some(&s[..i])
}
pub(crate) fn resolve(raw: &str) -> Option<String> {
    if raw.len() > 512 || raw.chars().any(char::is_control) {
        return None;
    }
    let raw = raw.trim();
    let lower = raw.to_ascii_lowercase();
    let body = request(&lower)?;
    // SI symbols are case sensitive; do not silently interpret Mm as mm.
    for word in raw[..body.len()].split_whitespace() {
        if word.len() <= 3
            && unit(&word.to_ascii_lowercase()).is_some()
            && word.bytes().any(|b| b.is_ascii_uppercase())
            && !matches!(word, "L" | "mL")
        {
            return None;
        }
    }
    let tokens: Vec<_> = body.split_whitespace().collect();
    let result = parse(&tokens)?.evaluate()?;
    crate::format_check::Shape::request(raw)
        .is_none_or(|s| s.accepts(&result))
        .then_some(result)
}

#[cfg(test)]
mod tests {
    use crate::exact_reply::resolve;
    fn check(q: &str, expected: impl ToString) {
        assert_eq!(resolve(q), Some(expected.to_string()), "{q}");
    }
    #[test]
    fn signed_values_and_scales() {
        for n in 1..10 {
            check(
                &format!("Which is larger, {n}.5 thousand or {n}499?"),
                n * 1000 + 500,
            );
            check(
                &format!("What is the magnitude of -{n}.003?"),
                format!("{n}.003"),
            );
            check(
                &format!(
                    "What is the absolute difference between -{n} and {n}? Return only the number."
                ),
                2 * n,
            );
        }
    }
    #[test]
    fn bounded_multiples_against_enumeration() {
        for lo in -5..=2 {
            for hi in [2, 7] {
                for step in [1, 2, 5] {
                    let v: Vec<_> = (lo..=hi).filter(|n| n % step == 0).collect();
                    let bounds = format!("at least {lo} and at most {hi} divisible by {step}");
                    check(&format!("How many integers {bounds}?"), v.len());
                    for (op, x) in [("smallest", v.first()), ("largest", v.last())] {
                        let q =
                            format!("Find the {op} integer {bounds}. Reply with only the integer.");
                        assert_eq!(resolve(&q), x.map(ToString::to_string), "{q}");
                    }
                }
                if hi > lo {
                    check(
                        &format!("How many integers strictly between {lo} and {hi}?"),
                        hi - lo - 1,
                    );
                }
            }
        }
    }
    #[test]
    fn floor_ceiling_and_remainder_are_distinct() {
        for total in [0u32, 1, 11, 12, 13, 30] {
            for size in [1, 3, 4, 9] {
                check(
                    &format!(
                        "What is the remainder when {total} is divided by {size}? Digits only."
                    ),
                    total % size,
                );
                check(
                    &format!(
                        "How many boxes are needed for {total} items at {size} items per box?"
                    ),
                    total.div_ceil(size),
                );
                check(
                    &format!("How many full groups of {size} can be made from {total}?"),
                    total / size,
                );
                check(
                    &format!("How many full {size}00 mL containers can be filled from {total} L?"),
                    total * 10 / size,
                );
                check(
                    &format!("How many {size}00 mL containers are needed for {total} L?"),
                    (total * 10).div_ceil(size),
                );
            }
        }
    }
    #[test]
    fn intersections_and_mixed_constraints() {
        for n in 1..=8 {
            check(
                &format!("What is the overlap length of -1 to 6 and {n} to 9?"),
                (6 - n).max(0),
            );
            check(
                &format!(
                    "How many integers at least 0 and less than {} are divisible by {n}?",
                    n * 4
                ),
                4,
            );
            check(
                &format!(
                    "Find the smallest integer greater than {n} and at most {} that is divisible by {n}.",
                    3 * n
                ),
                2 * n,
            );
        }
    }
    #[test]
    fn dimensional_projection() {
        for (a, b, k) in [
            ("kg", "g", 1000),
            ("km", "m", 1000),
            ("L", "mL", 1000),
            ("hour", "minutes", 60),
        ] {
            for n in 1..5 {
                check(
                    &format!(
                        "Calculate {n} {a} plus 31 {b} minus 2 {b} in {b}. Return only the number."
                    ),
                    n * k + 29,
                );
            }
        }
        check("What is 1 kg - 5 g in kg?", "0.995");
    }
    #[test]
    fn reject_non_exact_or_partial_requests() {
        for q in [
            "What is 1 kg - 5 g in kg? Return only the integer.",
            "What is 1 kg plus 4 m in g?",
            "1 Mm + 2 mm in mm",
            "1 mg + 2 mg in kg",
            "What is 5 mod 0?",
            "Which is larger, 1 thousand or 1000?",
            "What is the overlap length of 5 to 3 and 2 to 4?",
            "Find the largest integer from 3 through 6 divisible by 4 and 5",
            "What is 1.0001 thousand in digits?",
            "What is -9 modulo 4?",
            "What is 1.2 mod 4?",
            "How many integers between 1 and 4?",
            "Find the smallest integer at least 8 and at most 7",
            "How many integers from 3 through 8 divisible by 0?",
            "How many full 7 L containers can be filled from 2 kg?",
            "How many boxes are needed for 8 items at 0 items per box?",
            "Which is larger, 2 million or 4 million or 7 million?",
            "Which is smaller, 1 or 2? Give only the answer and explain.",
        ] {
            assert_eq!(resolve(q), None, "{q}");
        }
        for q in [
            "What is the remainder when 93 is divided by 12",
            "Calculate 32 g plus 1 kg in grams",
            "How many full groups of 5 can be made from 100",
            "Find the largest integer from 1 through 8",
        ] {
            for modifier in [
                "except one",
                "approximately",
                "or 7",
                "unless empty",
                "and then add 4",
                "rounded up",
            ] {
                let raw = format!("{q} {modifier}? Reply with only the number.");
                assert_eq!(resolve(&raw), None, "{raw}");
            }
        }
    }
}

#[test]fn strict_choice_does_not_break_equal_ties(){assert!(resolve("What is the larger of 5 and 5?").is_none());}
