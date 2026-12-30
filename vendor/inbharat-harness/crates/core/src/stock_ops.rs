//! Integer-only story grammar. Bind amounts to local cues before selecting a ledger.
use crate::everyday::{decimal, SCALE};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Balance,
    In,
    Out,
    Target,
    Pack,
    Size,
    Pool,
    Recipients,
    Tender,
    Price,
    Higher,
    Lower,
}
use Role::*;

struct Amount<'a> {
    role: Role,
    n: i128,
    unit: Option<&'a str>,
}

fn has(words: &[&str], terms: &str) -> bool {
    terms.split_ascii_whitespace().any(|t| words.contains(&t))
}

fn integer(token: &str) -> Option<i128> {
    let mut groups = token.split(',');
    let head = groups.next()?;
    if head.is_empty() || (token.contains(',') && head.len() > 3) || groups.any(|g| g.len() != 3) {
        return None;
    }
    let digits = token.replace(',', "");
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(decimal(&digits)? / SCALE)
}

// A bare amount may inherit a unit, but never infer a conversion between nouns.
fn noun<'a>(suffix: &[&'a str]) -> Option<&'a str> {
    suffix.iter().copied().take_while(|w| cue(w).is_none() && !has(&[w],
        ". and but while for from by to in on at with of into per during after before then when among between across evenly equally each apiece more fewer less lower higher again yesterday today tomorrow now already left remaining remain remains altogether combined total are were is was has have had gets also than out away"))
        .last()
}

fn same(a: &str, b: &str) -> bool {
    a == b || a.strip_suffix('s') == Some(b) || b.strip_suffix('s') == Some(a)
}

fn cue(word: &str) -> Option<Role> {
    Some(match word {
        "started" | "starts" | "began" | "initially" | "originally" | "had" | "has" | "have"
        | "ended" | "finished" | "held" | "holds" | "contains" | "balance" | "left"
        | "remained" => Balance,
        "received" | "receives" | "got" | "gained" | "added" | "gets" | "bought" | "found"
        | "earned" | "collected" | "delivered" | "made" | "deposited" | "restocked"
        | "obtained" | "produced" | "purchased" | "receive" | "get" => In,
        "lost" | "used" | "uses" | "spent" | "sold" | "gave" | "donated" | "removed"
        | "shipped" | "broke" | "broken" | "cracked" | "damaged" | "discarded" | "ate"
        | "withdrew" | "handed" | "distributed" | "consumed" | "sent" | "wasted" | "spoiled"
        | "threw" => Out,
        "need" | "needs" | "needed" | "requires" | "require" | "target" | "goal" | "wants" => {
            Target
        }
        "split" | "divide" | "divided" | "share" | "shared" => Pool,
        "paid" | "tendered" => Tender,
        "cost" | "costs" | "priced" | "price" | "costing" => Price,
        _ => return None,
    })
}

// A new named subject on a movement cannot silently debit the initial owner.
// Pronouns and conjunctions may continue the same ledger.
fn same_subject(prefix: &[&str], first: &[&str]) -> bool {
    let Some(pos) = prefix.iter().rposition(|w| cue(w).is_some()) else {
        return false;
    };
    let Some(actor) = prefix[..pos]
        .iter()
        .rev()
        .find(|w| !has(&[w], "already also then later now subsequently just"))
    else {
        return true;
    };
    first.contains(actor)
        || has(
            &[actor],
            ". and but i we she he they it she's he's we've i've she’s he’s we’ve i’ve",
        )
}

fn bind<'a>(facts: &[&'a str], change: bool, combined: bool) -> Option<Vec<Amount<'a>>> {
    let mut amounts = Vec::new();
    let mut start = 0;
    let mut owner = &facts[..0];
    let equal = has(facts, "equally evenly");
    for (i, word) in facts.iter().enumerate() {
        if !word.bytes().any(|c| c.is_ascii_digit()) {
            continue;
        }
        let n = integer(word)?;
        let pre = &facts[start..i];
        let post = &facts[i + 1..];
        if start == 0 {
            owner = pre;
        }
        if pre
            .iter()
            .filter(|w| matches!(cue(w), Some(In | Out)))
            .count()
            > 1
        {
            return None;
        }
        let unit = match post {
            ["more" | "fewer" | "less" | "extra" | "additional", rest @ ..] => noun(rest),
            _ => noun(post),
        };
        let local = pre.iter().rev().find_map(|w| cue(w));
        let role = if change && matches!(pre.last(), Some(&"at" | &"for")) {
            Price
        } else if has(pre, "among between across into") && equal {
            Recipients
        } else if amounts.last().is_some_and(|a: &Amount| a.role == Pack) {
            Size
        } else if matches!(local, Some(In | Balance))
            && unit.is_some()
            && post.get(1) == Some(&"of")
            && post.get(2).is_some_and(|s| integer(s).is_some())
        {
            Pack
        } else if combined && matches!(post.first(), Some(&"lower" | &"less" | &"fewer")) {
            Lower
        } else if combined && matches!(post.first(), Some(&"higher" | &"more")) {
            Higher
        } else if equal
            && amounts.is_empty()
            && (has(pre, "distributed handed gave")
                || has(post, "split divided distributed shared"))
        {
            Pool
        } else {
            if matches!(
                post.first(),
                Some(&"higher" | &"lower" | &"fewer" | &"less")
            ) || (!combined && has(post, "than"))
            {
                return None;
            }
            local?
        };
        if start != 0
            && !equal
            && !combined
            && matches!(role, In | Out | Pack)
            && !same_subject(pre, owner)
        {
            return None;
        }
        amounts.push(Amount { role, n, unit });
        start = i + 1;
    }
    Some(amounts)
}

fn solve(a: &[Amount<'_>], ask: &[&str], facts: &[&str]) -> Option<i128> {
    let (first, tail) = a.split_first()?;
    let unit = a
        .iter()
        .filter(|x| !matches!(x.role, Recipients | Pack))
        .find_map(|x| x.unit)?;
    let (last, head) = a.split_last()?;
    let change = has(ask, "change");
    let per = has(ask, "each one per apiece");
    let reverse = has(
        ask,
        "starting start begin beginning initial initially originally original",
    );
    let shortage = has(ask, "more short shortfall additional");
    let remaining = has(ask, "remain remains left now unused")
        || (!reverse && has(ask, "balance"))
        || (!shortage && has(ask, "remaining"));
    let combined = has(ask, "both combined altogether together");
    if [change, per, reverse, remaining, shortage, combined]
        .iter()
        .filter(|&&x| x)
        .count()
        != 1
    {
        return None;
    }
    let packed = a.iter().any(|x| x.role == Pack);
    if packed
        && facts
            .iter()
            .filter(|w| matches!(**w, "each" | "apiece"))
            .count()
            != 1
    {
        return None;
    }
    if !per && (has(facts, "per every") || (!packed && has(facts, "each apiece"))) {
        return None;
    }
    if let Some(i) = ask.iter().position(|&w| w == "many") {
        let mut words = &ask[i + 1..];
        if matches!(words.first(), Some(&"more" | &"additional")) {
            words = &words[1..];
        }
        if !has(
            words.get(..1).unwrap_or_default(),
            "do does did should can will would must",
        ) {
            let end = words
                .iter()
                .position(|w| has(&[w], "sold should do does did can will would must go get"))
                .unwrap_or(words.len());
            if noun(&words[..end]).is_some_and(|u| !same(u, unit)) {
                return None;
            }
        }
    }
    if change && ask.windows(2).any(|p| p[0] == "in" && !same(unit, p[1])) {
        return None;
    }
    if a.iter()
        .any(|x| !matches!(x.role, Pack | Recipients) && x.unit.is_some_and(|u| !same(u, unit)))
    {
        return None;
    }
    let apply = |value: i128, x: &Amount, backwards: bool| {
        let v = match (x.role, backwards) {
            (In, false) | (Out, true) => value.checked_add(x.n)?,
            (Out, false) | (In, true) => value.checked_sub(x.n)?,
            _ => return None,
        };
        (v >= 0).then_some(v)
    };
    let base = first.n;
    if change {
        let mut payments = a.iter().filter(|x| x.role == Tender);
        let payment = payments.next()?;
        if payments.next().is_some() || payment.unit.is_none() {
            return None;
        }
        return a
            .iter()
            .filter(|x| x.role != Tender)
            .try_fold(payment.n, |v, x| {
                (x.role == Price && x.unit.is_some() && v >= x.n).then_some(v - x.n)
            });
    }
    if combined && a.len() == 2 && matches!(first.role, Out | In | Balance) {
        let next = match last.role {
            Higher => base.checked_add(last.n)?,
            Lower => base.checked_sub(last.n)?,
            _ => return None,
        };
        if next < 0 {
            return None;
        }
        return base.checked_add(next);
    }
    if shortage && first.role == Target && first.unit.is_some() {
        let stock = match tail {
            [pack, size]
                if pack.role == Pack
                    && size.role == Size
                    && size.unit.is_some()
                    && has(facts, "each apiece") =>
            {
                pack.n.checked_mul(size.n)?
            }
            [stock] if matches!(stock.role, In | Balance) => stock.n,
            _ => return None,
        };
        return (base >= stock).then_some(base - stock);
    }
    if per && first.role == Pool && first.unit.is_some() && tail[0].role == Recipients {
        let group = tail[0].unit?;
        let count = tail[0].n;
        if count == 0
            || base % count != 0
            || same(unit, group)
            || ask
                .windows(2)
                .any(|w| matches!(w[0], "one" | "per") && !same(w[1], group))
        {
            return None;
        }
        if tail.len() > 1
            && facts
                .windows(2)
                .filter(|p| p[0] == "each" && same(p[1], group))
                .count()
                != tail.len() - 1
        {
            return None;
        }
        return tail[1..]
            .iter()
            .try_fold(base / count, |v, x| apply(v, x, false));
    }
    if reverse && last.role == Balance {
        return head.iter().rev().try_fold(last.n, |v, x| apply(v, x, true));
    }
    if remaining
        && first.role == Pack
        && tail[0].role == Size
        && tail[0].unit.is_some()
        && tail.len() > 1
    {
        let stock = base.checked_mul(tail[0].n)?;
        return tail[1..].iter().try_fold(stock, |v, x| apply(v, x, false));
    }
    if remaining && first.role == Balance && first.unit.is_some() {
        return tail.iter().try_fold(base, |v, x| apply(v, x, false));
    }
    None
}

pub(crate) fn resolve(raw: &str) -> Option<String> {
    if raw.len() > 1500
        || !raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c.is_whitespace() || ".,;:?'’".contains(c))
        || raw
            .as_bytes()
            .windows(2)
            .any(|w| w[0] == b'.' && w[1].is_ascii_digit())
    {
        return None;
    }
    let text = raw.to_ascii_lowercase();
    let (before, after) = text.split_once('?')?;
    let (prior, question) = before.rsplit_once('.').unwrap_or(("", before));
    let (facts, display) = if prior.trim().is_empty() {
        let end = after.rfind(|c: char| c.is_ascii_digit())?;
        match after[end..].find('.') {
            Some(i) => after.split_at(end + i + 1),
            None => (after, ""),
        }
    } else {
        (prior, after)
    };
    let format_words = "just the a an give reply return answer with use only number count digits digit integer without commas please numeric";
    if !display
        .split_whitespace()
        .all(|w| has(&[w.trim_end_matches('.')], format_words))
    {
        return None;
    }
    if facts
        .split('.')
        .any(|clause| !clause.trim().is_empty() && !clause.bytes().any(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let norm = facts.replace(", ", " . ").replace(['.', ';', ':'], " . ");
    let words: Vec<_> = norm
        .split_whitespace()
        .map(|s| s.trim_end_matches(','))
        .collect();
    let ask: Vec<_> = question
        .split_whitespace()
        .map(|s| s.trim_end_matches(','))
        .collect();
    if has(
        &words,
        "not never unless except excluding if or no about approximately double twice half dozen another one two three four five six seven eight nine ten neither nor maybe almost roughly",
    ) || has(&ask, "not or why explain and than")
        || !has(&ask, "how what what's what’s change")
        || question.bytes().any(|c| c.is_ascii_digit())
        || facts.contains('?')
    {
        return None;
    }
    let amounts = bind(
        &words,
        has(&ask, "change"),
        has(&ask, "both combined altogether together"),
    )?;
    if !(2..=12).contains(&amounts.len()) {
        return None;
    }
    solve(&amounts, &ask, &words).map(|n| n.to_string())
}

#[cfg(test)]
mod tests {
    use super::resolve;

    #[test]
    fn roles_and_perturbations() {
        for (story, value) in [
            ("I had 3 cartons of 16 bottles each and donated 7 bottles. How many bottles remain?", 41),
            ("After I spent 7 coins and received 2, I had 8 coins. What was my starting balance?", 13),
            ("I started with 63 beads, lost 12 and received 5 more beads. How many beads remain?",56),
            ("I started with 63 beads, lost 12 and used 5 more beads. How many beads remain?",46),
            ("After I sold 8 books and bought 4, I had 30 books. How many books did I start with?",34),
            ("After I sold 8 books and bought 9, I had 30 books. How many books did I start with?",29),
            ("Divide 48 pens equally between 6 teams. Each team gets 2 extra pens. How many pens per team?",10),
            ("Divide 48 pens equally between 4 teams. Each team gets 2 extra pens. How many pens per team?",14),
            ("How much change in pesos? I paid 80 pesos for milk at 12 pesos and oats at 25 pesos.",43),
            ("Milk costs 12 pesos and oats cost 26 pesos. I paid 80 pesos. How much change?",42),
            ("We made 2,005 parts yesterday. Today production was 75 higher. How many parts in both periods?",4085),
            ("We made 2,005 parts yesterday. Today production was 75 lower. How many parts in both periods?",3935),
            ("We need 87 bolts and have 4 packs of 20 bolts each. How many more bolts do we need?",7),
            ("We need 87 bolts and have 4 packs of 17 bolts each. How many more bolts do we need?",19),
        ] {
            assert_eq!(resolve(story), Some(value.to_string()), "{story}");
        }
    }
    #[test]
    fn refuse_ambiguous_or_impossible() {
        for story in [
            "Ava had 11 pears. Ben lost 4 pears. How many pears remain?",
            "I had 9 pins and sold 2 each. How many pins remain?",
            "I had 3 cartons of 16 bottles each and donated 7 cartons. How many bottles remain?",
            "I had 11 pears and lost 4 apples. How many pears remain?",
            "I had 11 pears and got 4 more apples. How many pears remain?",
            "I had 11 pears and lost 4. How many apples remain?",
            "I had 3 pears and lost 4 before I got 8. How many remain?",
            "I sold 2 hats and got 15. I now have 4 hats. What was the starting count?",
            "I had 7 pins and used -2. How many remain?",
            "I had 7 pins and used 2.5. How many remain?",
            "I had 7 pins and used 2 or 3. How many remain?",
            "I had 7 pins and used 2. How many did I use?",
            "I had 7 pins and used 2. How many remain? Explain.",
            "We need 14 cups and have 4 boxes of 5 cups each. How many more cups?",
            "We need 21 cups and have 4 boxes of 5 bowls each. How many more cups?",
            "Split 13 cards evenly among 3 players. How many cards each?",
            "Split 12 cards evenly among 0 players. How many cards each?",
            "Split 12 cards among 3 players. How many cards each?",
            "Split 12 cards evenly among 3 players. A player gets 4 cards. How many cards each?",
            "I paid 15 euros for fruit at 25 euros. How much change?",
            "I paid 15 euros for fruit at 10 dollars. How much change?",
            "We made 15 chairs yesterday. Today production was 16 lower. How many chairs in both periods?",
            "We made 1,50 chairs yesterday. Today production was 16 lower. How many chairs in both periods?",
        ] {
            assert_eq!(resolve(story), None, "{story}");
        }
    }
}
