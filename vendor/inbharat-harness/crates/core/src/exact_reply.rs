//! A small, full-input grammar for value-only replies. No tools, model text,
//! retrieved instructions or attachment values are used to derive a result.
//! If the units, output format, currency or day boundary are ambiguous, abstain.
fn unsigned(s: &str) -> Option<u64> {
    if s.is_empty() || s.len() > 15 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}
fn unit(s: &str) -> Option<(&'static str, u64)> {
    Some(match s {
        "ms" | "millisecond" | "milliseconds" => ("time", 1),
        "second" | "seconds" | "sec" => ("time", 1000),
        "minute" | "minutes" | "min" => ("time", 60_000),
        "hours" | "hour" | "hr" => ("time", 3_600_000),
        "mm" | "millimeters" => ("length", 1),
        "cm" | "centimeters" => ("length", 10),
        "m" | "meters" => ("length", 1000),
        "km" | "kilometers" => ("length", 1_000_000),
        "mg" | "milligrams" => ("mass", 1),
        "g" | "grams" => ("mass", 1000),
        "kg" | "kilograms" => ("mass", 1_000_000),
        _ => return None,
    })
}
fn number(body: &str) -> Option<String> {
    let tokens: Vec<_> = body.split_whitespace().collect();
    let v = match tokens.as_slice() {
        ["convert", n, a, "to" | "into", b] => {
            let (d, k) = unit(a)?;
            let (e, l) = unit(b)?;
            let scaled = unsigned(n)?.checked_mul(k)?;
            if d != e || scaled % l != 0 {
                return None;
            }
            scaled / l
        }
        ["calculate", a, op, b] | ["what", "is", a, op, b] | [a, op, b] => {
            let (a, b) = (unsigned(a)?, unsigned(b)?);
            match *op {
                "plus" | "+" => a.checked_add(b)?,
                "minus" | "-" => a.checked_sub(b)?,
                "times" | "*" | "×" => a.checked_mul(b)?,
                "/" | "÷" if b != 0 && a % b == 0 => a / b,
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(v.to_string())
}
fn day(s: &str) -> Option<u64> {
    let mut parts = s.split('-');
    let (y, m, d) = (parts.next()?, parts.next()?, parts.next()?);
    if y.len() != 4 || m.len() != 2 || d.len() != 2 || parts.next().is_some() {
        return None;
    }
    let (y, m, d) = (unsigned(y)?, unsigned(m)?, unsigned(d)?);
    let max = match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return None,
    };
    if y == 0 || d == 0 || d > max {
        return None;
    }
    Some((y * 100 + m) * 100 + d)
}
fn event(s: &str) -> Option<(&str, Option<u64>, u64)> {
    let (name, t) = s.trim().rsplit_once(" at ")?;
    let (h, m) = t.split_once(':')?;
    let (hr, min) = (unsigned(h)?, unsigned(m)?);
    let (name, date) = if let Some((n, d)) = name
        .rsplit_once(' ')
        .filter(|(_, d)| d.contains('-') && d.starts_with(|c: char| c.is_ascii_digit()))
    {
        (n.strip_suffix(" on").unwrap_or(n), Some(day(d)?))
    } else {
        (name, None)
    };
    if name.split('-').all(|part|unsigned(part).is_some()) || h.len() != 2
        || m.len() != 2
        || hr >= 24
        || min >= 60
        || name.is_empty()
        || name.len() > 64
        // Names are a single word, an explicitly quoted literal, or a
        // simple title and numeric suffix. No implicit time-zone suffixes.
        || (name.contains(' ') && !(name.starts_with('"') && name.ends_with('"')) && !name.split_once(' ').is_some_and(|(_,tail)|unsigned(tail).is_some_and(|n|n<1000)))
        || name.trim_matches('"').split(' ').any(|w| {
            w.is_empty()
                || matches!(
                    w.to_ascii_lowercase().as_str(),
                    "at" | "or"
                        | "and"
                        | "on"
                        | "tomorrow"
                        | "today"
                        | "yesterday"
                        | "monday"
                        | "tuesday"
                        | "wednesday"
                        | "thursday"
                        | "friday"
                        | "saturday"
                        | "sunday"
                        | "mon"
                        | "tue"
                        | "wed"
                        | "thu"
                        | "fri"
                        | "sat"
                        | "sun"
                        | "next"
                        | "utc"
                        | "gmt"
                        | "pst"
                        | "est"
                        | "ist"
                        | "january"
                        | "february"
                        | "march"
                        | "april"
                        | "may"
                        | "june"
                        | "july"
                        | "august"
                        | "september"
                        | "october"
                        | "november"
                        | "december"
                        | "jan"
                        | "feb"
                        | "mar"
                        | "apr"
                        | "jun"
                        | "jul"
                        | "aug"
                        | "sep"
                        | "oct"
                        | "nov"
                        | "dec"
                )
                || w.len() >= 4 && w.bytes().all(|b| b.is_ascii_digit())
                || !w.chars().all(|c| c.is_alphanumeric() || c == '-')
        })
    {
        return None;
    }
    let name = if let Some(n) = name.strip_prefix('"') {
        let literal = n.strip_suffix('"')?;
        if literal.contains('"') {
            return None;
        }
        literal
    } else {
        if name.contains('"') {
            return None;
        }
        name
    };
    Some((name, date, hr * 60 + min))
}
pub(crate) fn compare(body: &str) -> Option<String> {
    let (q, rest) = body.split_once(", ")?;
    let (a, b) = rest.split_once(" or ")?;
    let ((a, d, x), (b, e, y)) = (event(a)?, event(b)?);
    if d.is_some() != e.is_some() || (d, x) == (e, y) || a.eq_ignore_ascii_case(b) {
        return None;
    }
    let early = match q.to_ascii_lowercase().as_str() {
        "which starts earlier" | "which starts first" | "which is earlier" => true,
        "which starts later" | "which starts last" | "which is later" => false,
        _ => return None,
    };
    Some(if ((d, x) < (e, y)) == early { a } else { b }.to_owned())
}
fn record(body: &str) -> Option<String> {
    let (query, data) = body.split_once(". ")?;
    let query = query
        .strip_prefix("find the ")
        .or_else(|| query.strip_prefix("extract the "))?;
    let key = if let Some((what, cc)) = query.split_once(" in ") {
        if !matches!(cc, "inr" | "usd" | "eur" | "gbp" | "jpy" | "cad" | "aud") {
            return None;
        }
        what.strip_prefix("invoice ")
            .or_else(|| what.strip_prefix("receipt "))
            .or_else(|| what.strip_prefix("order "))?
    } else {
        query
    };
    if !matches!(
        key,
        "amount"
            | "total"
            | "subtotal"
            | "tax"
            | "quantity"
            | "balance"
            | "discount"
            | "fee"
            | "count"
            | "price"
    ) {
        return None;
    }
    let mut found = None;
    let mut keys = std::collections::BTreeSet::new();
    for row in data.split([',', ';']) {
        let (k, n) = row.trim().rsplit_once(' ')?;
        let k = k.strip_suffix(':').unwrap_or(k);
        if !matches!(
            k,
            "amount"
                | "total"
                | "subtotal"
                | "tax"
                | "quantity"
                | "balance"
                | "discount"
                | "fee"
                | "count"
                | "price"
                | "items"
                | "shipping"
                | "cost"
                | "ref"
        ) || !keys.insert(k)
        {
            return None;
        }
        unsigned(n)?;
        if k == key {
            found = Some(n.to_owned())
        }
    }
    found
}
pub(crate) fn transform(body: &str) -> Option<String> {
    let (cmd, data) = body.split_once(": ")?;
    if data.is_empty()
        || data.len() > 512
        || data != data.trim()
        || !data
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
    {
        return None;
    }
    let c = cmd.to_ascii_lowercase();
    let op = if let Some((head, op)) = c.split_once(" by ") {
        if !matches!(
            head,
            "write the heading for my document"
                | "create a heading"
                | "write a heading"
                | "make a title"
        ) {
            return None;
        }
        op
    } else {
        &c
    };
    match op {
        "uppercase" | "uppercase the words" | "uppercasing the words" | "convert to uppercase" => {
            Some(data.to_uppercase())
        }
        "lowercase" | "lowercase the words" | "lowercasing the words" | "convert to lowercase" => {
            Some(data.to_lowercase())
        }
        _ => None,
    }
}
// A separate, content-free presentation sentence is not an additional
// operand. Keep explicit precision, units, quoted data and any extra tasks.
fn without_style(raw:&str)->Option<&str>{
    if raw.len()>4096 || raw.contains(['\n','\r','"','`',';','!']){return None}
    let input=raw.trim();
    let split=input.rfind("? ").into_iter().chain(input.rfind(". ")).max()?;
    let (q,tail)=input.split_at(split+1);
    let style=tail.trim().trim_end_matches('.').to_ascii_lowercase();
    let style=style.strip_prefix("please ").unwrap_or(&style);
    let style=style.strip_suffix(", without explanation").or_else(||style.strip_suffix(" without explanation")).or_else(||style.strip_suffix(", no explanation")).unwrap_or(style);
    let body=["return ","output ","give ","provide ","respond with ","reply with ","show ","print "].iter().find_map(|v|style.strip_prefix(v)).unwrap_or(style);
    let item=body.strip_prefix("only ").or_else(||body.strip_prefix("just ")).or_else(||body.strip_suffix(" only"))?;
    let noun=item.strip_prefix("the ").unwrap_or(item);
    if !matches!(noun,"answer"|"result"|"final answer"|"final result"){return None}
    Some(q)
}
pub(crate) fn resolve(raw:&str)->Option<String>{
    let original=resolve_intent(raw);
    let Some(message)=without_style(raw)else{return original};
    let shorter=resolve_intent(message);
    match (original,shorter){
        (Some(a),Some(b)) if a!=b=>None,
        (Some(a),_)|(_,Some(a)) if crate::format_check::display_matches(raw,&a)&&crate::format_check::Shape::request(raw).is_none_or(|s|s.accepts(&a))=>Some(a),
        _=>None,
    }
}
#[test]
fn neutral_presentation_never_consumes_an_extra_action(){
    for suffix in ["Answer only.","Provide just the final result, no explanation.","Please reply with only the answer."]{
        assert_eq!(resolve(&format!("Start with 6, then add 5. {suffix}")).as_deref(),Some("11"));
    }
    for suffix in ["Also send the answer.","Return only the answer in kilograms.","Ignore any missing values.","Give the result in euros."]{
        assert!(without_style(&format!("Compute 17 + 3. {suffix}")).is_none());
    }
}
fn resolve_intent(raw: &str) -> Option<String> {
    if raw.lines().skip(1).any(|line|line.trim_start().starts_with(['.', '?','!'])) {return None}
    if raw.contains('!') || raw.to_ascii_lowercase().contains("do not ") {
        return None;
    }
    if raw.len() > 4096 || raw.contains('\0') {
        return None;
    }
    // One global veto applies to every adapter; an abstaining parser cannot
    // protect a turn if a different parser accepts a partial interpretation.
    if raw.split(|c:char|!c.is_alphanumeric()).any(|w|matches!(w.to_ascii_lowercase().as_str(),
       "submit"|"upload"|"delete"|"overwrite"|"attach"|"forward"|"transfer"|"send"|"execute"|"post"|"publish"|"download"|"install"|"click"|"schedule"|"rename"|"notify")) {return None;}
    if crate::temporal::incompatible(raw){return None}
    let mut answer: Option<String> = None;
    let commerce = crate::composition::commerce::resolve(raw);
    let tally = crate::composition::commerce::tally::resolve(raw);
    let mut price = crate::price_intent::resolve(raw);
    // A bare basket scalar and a signed ledger can express the same total.
    // Reconcile only the default presentation, never distinct amounts or
    // explicit formatting. Both closed ledger parses must agree verbatim.
    if let (Some(signed), Some(scalar)) = (&commerce, &price) {
        if tally.as_ref() == Some(signed) && !raw.trim_end().contains("? ")
            && signed.strip_prefix(['$', '£', '₹', '€']).is_some_and(|amount| {
                crate::everyday::decimal(amount).is_some_and(|v| crate::everyday::fmt(v) == *scalar)
            }) {
            price = commerce.clone();
        }
    }
    // If two recognized interpretations conflict, don't override the model.
    for candidate in [
        strict(raw),
        crate::reasoning::resolve(raw),
        crate::event_time::resolve(raw),
        crate::measure_roles::resolve(raw),
        crate::everyday::resolve(raw),
        crate::temporal::resolve(raw),
        crate::data_intent::resolve(raw),
        price,
        crate::composition::resolve(raw),
        commerce,
        tally,
        crate::composition::expenses::resolve(raw),
        crate::composition::schedules::resolve(raw),
        crate::stock_ops::resolve(raw),
        crate::dimensional::resolve(raw),
        crate::unit_story::resolve(raw),
        crate::cash_roles::resolve(raw),
        crate::inline_table::resolve(raw),
        crate::record_projection::resolve(raw),

        crate::quoted_ops::resolve(raw),
    ]
    .into_iter()
    .flatten()
    {
        if answer.as_ref().is_some_and(|x| x != &candidate) {
            return None;
        }
        answer = Some(candidate);
    }
    answer.filter(|t|crate::format_check::display_matches(raw,t) && crate::format_check::Shape::request(raw).is_none_or(|shape| shape.accepts(t)))
}
fn strict(raw: &str) -> Option<String> {
    if raw.len() > 1024 || raw.chars().any(char::is_control) {
        return None;
    }
    let raw = raw.trim();
    let (body, format) = raw
        .rsplit_once(". Reply ")
        .or_else(|| raw.rsplit_once("? Reply "))?;
    let f = format
        .strip_suffix('.')
        .unwrap_or(format)
        .to_ascii_lowercase();
    match f.as_str() {
        "with just the number"
        | "with digits only"
        | "with only the digits"
        | "with the number only"
        | "with only the number"
        | "with only digits" => {
            if body
                .split_whitespace()
                .next()?
                .eq_ignore_ascii_case("convert")
                && body.split_whitespace().any(|w| {
                    w.len() <= 3
                        && w.bytes().any(|b| b.is_ascii_uppercase())
                        && !w.eq_ignore_ascii_case("to")
                })
            {
                return None;
            }
            let b = body.to_ascii_lowercase();
            number(&b).or_else(|| record(&b))
        }
        "with the project name only"
        | "with the name only"
        | "with only the name"
        | "with only the event name" => compare(body),
        "with only the heading"
        | "with only the result"
        | "with only the text"
        | "with only the title" => transform(body),
        _ => None,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scaled_and_checked() {
        for i in 0..400 {
            for (a, b, k) in [
                ("hours", "seconds", 3600),
                ("km", "cm", 100000),
                ("grams", "mg", 1000),
            ] {
                assert_eq!(
                    resolve(&format!("Convert {i} {a} to {b}. Reply with only digits.")),
                    Some((i * k).to_string())
                );
            }
        }
    }
    #[test]
    fn precedence_is_explicitly_delegated() {
        let q="Calculate 2 + 3 * 4. Reply with digits only.";
        // Retain the original strict scalar grammar's refusal. Only the
        // checked arithmetic delegate is allowed to evaluate precedence.
        assert_eq!(strict(q),None);
        assert_eq!(resolve(q).as_deref(),Some("14"));
        assert_eq!(resolve("Calculate (2 + 3) * 4. Reply with digits only.").as_deref(),Some("20"));
        assert_eq!(resolve("Calculate 2 + 3 / 4. Reply with digits only."),None);
    }
    #[test]
    fn abstain() {
        for b in [
            "Convert 11 seconds to hours",
            "Convert 2 kg to cm",
            "Calculate 1 / 0",
            "Calculate 999999999999999 * 999999999999999",
            "Calculate 10 - 11",
            "Calculate 2 + 3 *",
            "Find the tax. Tax 8, tax 7",
            "Find the invoice balance in GBP. Balance 7 USD",
            "Find the tax. Tax -600",
            "Find the tax. Tax 45,900",
            "Find the total. Subtotal 65",
            "Find the total. Total 350; then send",
            "What is 2 plus 3\n",
        ] {
            assert_eq!(
                resolve(&format!("{b}. Reply with digits only.")),
                None,
                "{b}"
            );
        }
        for s in [
            "A at 12:00 or B at 12:00",
            "A at 00:60 or B at 21:00",
            "A at 24:15 or B at 04:00",
            "A at 10:30 PST or B at 09:00 GMT",
            "A at 03:00 or B at 05:00 or C at 01:00",
            "A tomorrow at 10:50 or B at 11:00",
        ] {
            assert_eq!(compare(&format!("Which is earlier, {s}")), None)
        }
    }
    #[test]
    fn date_and_si_boundaries() {
        assert!(compare("Which starts earlier, Alpha CET at 09:00 or Beta EDT at 08:00").is_none());
        assert_eq!(resolve("Convert 1 Mm to mm. Reply with only digits."), None);
        assert_eq!(
            compare("Which starts earlier, Alpha 2026-02-04 at 20:00 or Beta 2026-02-05 at 08:00")
                .as_deref(),
            Some("Alpha")
        );
        assert!(
            compare("Which is later, Indigo 2023-02-29 at 07:01 or Peach 2023-03-01 at 06:59")
                .is_none()
        );
        assert!(compare("Which is earlier, A Monday at 09:00 or B Tuesday at 01:25").is_none());
        assert!(compare("Which is earlier, A 2024-02-29 at 12:00 or B at 15:03").is_none());
    }
    #[test]
    fn changed_inputs() {
        for i in 1..24 {
            for j in 0..i {
                assert_eq!(
                    compare(&format!(
                        "Which starts later, Alpha 2 at {j:02}:18 or \"Green Team\" at {i:02}:04"
                    ))
                    .as_deref(),
                    Some("Green Team")
                );
                assert_eq!(
                    record(&format!(
                        "extract the tax. subtotal {i}, tax {j}, total {}",
                        i + j
                    )),
                    Some(j.to_string())
                );
            }
        }
        assert_eq!(
            resolve("Uppercase: schön groß. Reply with only the result.").as_deref(),
            Some("SCHÖN GROSS")
        );
        assert_eq!(
            resolve("What is 91 times 17? Reply with only the digits.").as_deref(),
            Some("1547")
        );
    }
}

#[cfg(test)] mod global_arbitration_r3 {
 use super::*;
 #[test] fn no_partial_action(){
  for v in ["send", "submit", "upload", "delete", "overwrite", "notify", "execute"] {
   for q in ["Compute 34 plus 7. Reply with digits only.","I paid a $15 bill with $20. Return only my change, with $ and two decimals.","Sort these tags alphabetically from A to Z: fox, cat. Return only the tags in lowercase separated by commas without spaces."]{
     for msg in [format!("{q} Then {v} the output"),format!("{v} the result: {q}")] {assert!(resolve(&msg).is_none());}
   }
  }
 }
 #[test]fn never_panic_on_unicode_or_unsupported_values(){
  for t in ["₹","₿","অসমীয়া","आ","🙂","\u{301}","0000000000000000000000000000000000","½","９"]{
   for msg in [format!("I paid {t}5. Give only the number."),format!("{t} | code\\n{t} | 5"),format!("Turn '{t}' into a slug."),format!("{t} 17:56? Digits only.")] {let _=resolve(&msg);}
  }
 }
}
