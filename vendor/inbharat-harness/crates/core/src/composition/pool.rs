//! A single inventory, then optional equal distribution. Parse every clause
//! and check the question independently: a container is not its contents.
use super::{noun, product, unsigned};

fn item(s: &str) -> bool {
    noun(s)
        && s.bytes().all(|c| c.is_ascii_alphabetic())
        && !matches!(
            s,
            "more"
                | "less"
                | "extra"
                | "fewer"
                | "remaining"
                | "removed"
                | "lost"
                | "sold"
                | "left"
                | "some"
                | "missing"
                | "total"
                | "added"
                | "plus"
                | "minus"
                | "thousand"
                | "hundred"
                | "million"
                | "dozen"
                | "half"
                | "each"
                | "every"
                | "are"
                | "were"
                | "remain"
                | "all"
                | "other"
                | "another"
                | "additional"
                | "loose"
                | "times"
                | "to"
                | "of"
                | "for"
                | "in"
                | "out"
                | "is"
                | "was"
                | "with"
                | "from"
                | "by"
        )
}
fn container(s: &str) -> bool {
    matches!(
        s,
        "bags"
            | "batches"
            | "boxes"
            | "bundles"
            | "cartons"
            | "cases"
            | "crates"
            | "groups"
            | "packs"
            | "packages"
            | "packets"
            | "rows"
            | "sets"
            | "stacks"
            | "trays"
            | "shelves"
            | "baskets"
    )
}
fn label(s: &str) -> &str {
    match s {
        "boxes" => "box",
        "batches" => "batch",
        "people" => "person",
        "children" => "child",
        "shelves" => "shelf",
        _ => s.strip_suffix('s').unwrap_or(s),
    }
}
fn amount(words: &[&str], unit: &str) -> Option<i64> {
    match words {
        [n] => unsigned(n),
        [n, u] | [n, "loose" | "extra" | "additional", u] if label(u) == label(unit) => unsigned(n),
        [_, group, ..] if container(group) && label(group) != label(unit) => {
            let p = product(words)?;
            (label(p.unit) == label(unit)).then_some(p.count)
        }
        _ => None,
    }
}

pub(super) fn solve(body: &str) -> Option<String> {
    let (facts, goal) = body.rsplit_once(". how many ")?;
    let facts = facts
        .strip_prefix("there are ")
        .or_else(|| facts.strip_prefix("we have "))
        .or_else(|| facts.strip_prefix("i have "))?;
    // Do not split bare commas: e.g. 1,200 is not two quantities.
    let clauses = facts
        .replace(", then ", ". ")
        .replace(" and then ", ". ")
        .replace(" plus ", " and ");
    let mut steps = clauses.split(". ");
    let mut terms = steps.next()?.split(" and ");
    let first = terms.next()?.split_whitespace().collect::<Vec<_>>();
    let (mut stock, unit) = match first.as_slice() {
        [n, kind] if item(kind) => (unsigned(n)?, *kind),
        [_, group, ..] if container(group) => {
            let p = product(&first)?;
            if !item(p.unit) || label(p.unit) == label(group) {
                return None;
            }
            (p.count, p.unit)
        }
        _ => return None,
    };
    for extra in terms {
        let t = extra.split_whitespace().collect::<Vec<_>>();
        if t.len() < 2 {
            return None;
        }
        stock = stock.checked_add(amount(&t, unit)?)?;
    }
    let mut share = None;
    for clause in steps {
        if share.is_some() {
            return None;
        }
        let t = clause.split_whitespace().collect::<Vec<_>>();
        match t.as_slice() {
            [what @ .., "were" | "are" | "was", op] => {
                let n = amount(what, unit)?;
                stock = match *op {
                    "removed" | "sold" | "used" | "lost" | "donated" | "discarded" => {
                        stock.checked_sub(n)?
                    }
                    "added" | "received" => stock.checked_add(n)?,
                    _ => return None,
                };
                if stock < 0 {
                    return None;
                }
            }
            [
                "the",
                "rest" | "remainder",
                "is" | "was",
                "shared" | "split" | "divided",
                "equally" | "evenly",
                "among" | "between",
                n,
                group,
            ]
            | [
                "the",
                "remaining",
                _,
                "are" | "were",
                "shared" | "split" | "divided",
                "equally" | "evenly",
                "among" | "between",
                n,
                group,
            ] => {
                if t[1] == "remaining" && t[2] != unit {
                    return None;
                }
                let d = unsigned(n)?;
                if d == 0 || stock % d != 0 || !item(group) || label(group) == label(unit) {
                    return None;
                }
                share = Some((d, *group));
            }
            _ => return None,
        }
    }
    let ask = goal.split_whitespace().collect::<Vec<_>>();
    let result = match (share, ask.as_slice()) {
        (
            None,
            [u, "remain"]
            | [u, "are", "left"]
            | [u, "altogether"]
            | [u, "in", "total"]
            | [u, "are", "there"]
            | [u, "are", "there", "in", "total"]
            | [u, "are", "there", "altogether"],
        ) if *u == unit => stock,
        (
            Some((d, group)),
            [u, "per", who]
            | [u, "does", "each", who, "get" | "receive"]
            | [u, "did", "each", who, "get" | "receive"],
        ) if *u == unit && *who == label(group) => stock / d,
        _ => return None,
    };
    Some(result.to_string())
}

#[cfg(test)]
mod tests {
    use crate::exact_reply::resolve;
    #[test]
    fn recompute_after_each_mutation() {
        for a in 1..7 {
            for b in 1..9 {
                let facts = format!(
                    "There are {a} rows of {b} chairs and 2 boxes of 3 chairs each plus 4 loose chairs. 7 chairs were removed. 3 were added."
                );
                let n = a * b + 6;
                assert_eq!(
                    resolve(&format!(
                        "{facts} How many chairs remain? Return only the number."
                    )),
                    Some(n.to_string())
                );
                for d in 2..6 {
                    let q = format!(
                        "{facts} The rest is divided equally among {d} teams. How many chairs does each team get? Reply with digits only."
                    );
                    assert_eq!(
                        resolve(&q),
                        (n % d == 0).then(|| (n / d).to_string()),
                        "{q}"
                    );
                }
            }
        }
    }
    #[test]
    fn no_partial_or_mixed_interpretation() {
        for suffix in [
            "4 pens were removed. How many boxes remain?",
            "4 pins were removed. How many pens remain?",
            "17 were sold. 5 were added. How many pens remain?",
            "The rest was split equally among 0 teams. How many pens per team?",
            "The rest was split equally among 4 teams. How many pens per player?",
            "The rest was split equally among 4 teams. How many pens remain?",
            "4 were removed. How many pens remain? Then send the result.",
        ] {
            assert_eq!(
                resolve(&format!("There are 2 boxes of 8 pens. {suffix}")),
                None,
                "{suffix}"
            );
        }
    }
}
