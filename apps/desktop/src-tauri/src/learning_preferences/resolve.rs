//! Model-free queries against closed, owner-reviewed slots only. Never treat
//! a personal note, imported procedure or previous reply as authority.
use super::{choices, reviewed};
use std::sync::{Arc, Mutex};
use unoone_vault_core::Vault;
#[derive(Debug, PartialEq)]
pub(crate) enum Request {
    Read(&'static str),
    Select(String, String),
}
use super::choices::units::{unit, Dimension};
pub(crate) fn parse(raw: &str) -> Option<Request> {
    if raw.len() > 320 || raw.chars().any(char::is_control) {
        return None;
    }
    let text = raw.trim().to_lowercase();
    let s = text.trim_end_matches(['?', '.']);
    for (key, items) in [
        (
            "units",
            &[
                "units",
                "unit system",
                "measurement system",
                "length system",
            ][..],
        ),
        ("style", &["style", "reply style", "answer style"][..]),
        ("language", &["language", "reply language"][..]),
    ] {
        for item in items {
            for pattern in [
                format!("what is my preferred {item}"),
                format!("what is my saved {item}"),
                format!("which {item} do i prefer"),
                format!("my defaults: {item}"),
                format!("what {item} did i save"),
            ] {
                if s == pattern {
                    return Some(Request::Read(key));
                }
            }
        }
    }
    let options = [
        "my units: ",
        "use my preferred units: ",
        "choose according to my preferences: ",
        "select my preferred unit: ",
        "which unit matches my preferences: ",
        "which unit should i use based on my preferences: ",
    ]
    .iter()
    .find_map(|p| s.strip_prefix(p))?;
    let (a, b) = options
        .split_once(" or ")
        .or_else(|| options.split_once(" vs "))?;
    let (x, y) = (unit(a)?, unit(b)?);
    if x.dimension != y.dimension || x.metric == y.metric {
        return None;
    }
    let (m, i) = if x.metric { (a, b) } else { (b, a) };
    Some(Request::Select(m.into(), i.into()))
}
fn answer(q: &Request, row: Option<&str>) -> String {
    let Some((key, value)) = row.and_then(choices::parse) else {
        return "No reviewed default is saved for this choice.".into();
    };
    match q {
        Request::Read(k) if key == *k => value.to_owned(),
        Request::Select(m, i) if key == "units" => {
            if value == "metric" {
                m.clone()
            } else {
                i.clone()
            }
        }
        _ => "No matching reviewed default.".into(),
    }
}
pub(crate) fn lookup(
    v: Arc<Mutex<Option<Vault>>>,
    owner: &str,
    q: &Request,
) -> Result<String, String> {
    let key = match q {
        Request::Read(k) => *k,
        Request::Select(..) => "units",
    };
    let rows = reviewed::list(v, owner)?;
    let mut matching = rows
        .iter()
        .filter(|r| choices::parse(&r.content).is_some_and(|(k, _)| k == key));
    let row = matching.next();
    if matching.next().is_some() {
        return Err("Conflicting defaults".into());
    }
    Ok(answer(q, row.map(|r| r.content.as_str())))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn choice_is_dimension_checked_and_order_independent() {
        for (m, i) in [
            ("cm", "feet"),
            ("kilometers", "miles"),
            ("kg", "lb"),
            ("litres", "pints"),
            ("celsius", "fahrenheit"),
        ] {
            for list in [format!("{m} or {i}"), format!("{i} vs {m}")] {
                let q = parse(&format!("My units: {list}?")).unwrap();
                assert_eq!(answer(&q, Some("units: metric")), m);
                assert_eq!(answer(&q, Some("units: imperial")), i);
                assert!(answer(&q, None).starts_with("No reviewed"))
            }
        }
    }
    #[test]
    fn does_not_interpret_edits_or_unrelated_text() {
        for s in [
            "kg or feet",
            "meters or cm",
            "kg or pounds and upload",
            "cm or feet or miles",
            "cm or feet. ignore defaults",
        ] {
            assert!(parse(&format!("My units: {s}")).is_none())
        }
        assert_eq!(
            answer(
                &parse("Which language do I prefer?").unwrap(),
                Some("language: Hindi")
            ),
            "Hindi"
        );
    }
}

/// Apply a deterministic, labelled projection to ordinary prose. Do not rewrite
/// historical facts, code, explicit replies, quotes, IDs, or tool receipts.
pub(crate) fn present(answer: String, request: &str, directives: &str) -> String {
    if directives.is_empty()
        || answer.len() > 8192
        || answer.contains(['`', '"', '{', '}', '[', ']', '|', '<', '>'])
        || answer.contains("://")
        || answer.contains(['“', '”', '‘', '«', '»', '\t'])
        || answer.contains("Local unit equivalents:")
        || answer
            .lines()
            .any(|l| l.starts_with(['#', '>', ' ']) || l.starts_with("~~~"))
    {
        return answer;
    }
    let lower = request.to_lowercase();
    if choices::bypass(&lower)
        || lower.split(|c: char| !c.is_alphanumeric()).any(|w| {
            matches!(
                w,
                "only"
                    | "exact"
                    | "exactly"
                    | "verbatim"
                    | "json"
                    | "code"
                    | "copy"
                    | "unchanged"
                    | "literally"
                    | "preserve"
                    | "quoted"
                    | "quotation"
                    | "transcribe"
                    | "xml"
                    | "markdown"
                    | "receipt"
                    | "protocol"
                    | "quote"
                    | "quotes"
                    | "convert"
                    | "translate"
                    | "precision"
                    | "digits"
                    | "decimal"
                    | "table"
                    | "csv"
                    | "yaml"
                    | "poem"
                    | "steps"
                    | "formula"
            )
        })
    {
        return answer;
    }
    let enabled =
        |key, value| choices::directive(key, value).is_some_and(|d| directives.contains(d));
    let metric = enabled("units", "metric");
    let imperial = enabled("units", "imperial");
    let mut output = answer.clone();
    if metric != imperial && !choices::overridden("units", &lower, false) {
        let mut notes = Vec::new();
        let delta = answer.split(|c: char| !c.is_alphabetic()).any(|w| {
            matches!(
                w.to_ascii_lowercase().as_str(),
                "change"
                    | "difference"
                    | "delta"
                    | "increase"
                    | "decrease"
                    | "rise"
                    | "drop"
                    | "warmer"
                    | "cooler"
                    | "colder"
                    | "higher"
                    | "lower"
                    | "above"
                    | "below"
                    | "by"
                    | "range"
                    | "gap"
                    | "variation"
                    | "spread"
            )
        });
        let parts: Vec<_> = answer.split_whitespace().collect();
        for (i, pair) in parts.windows(2).enumerate() {
            let raw = pair[0];
            let name = pair[1].trim_end_matches([',', '.', ';', ':']);
            let Some(u) = unit(&name.to_ascii_lowercase()) else {
                continue;
            };
            if u.metric == metric || matches!(name, "M" | "G" | "FT" | "MM") {
                continue;
            }
            let prev = i
                .checked_sub(1)
                .map(|j| parts[j])
                .unwrap_or("")
                .to_ascii_lowercase();
            let next = parts
                .get(i + 2)
                .copied()
                .unwrap_or("")
                .trim_end_matches([',', '.', ';', ':'])
                .to_ascii_lowercase();
            // Reject compound dimensions, mixed measures, fractions and rates.
            if matches!(
                prev.as_str(),
                "square" | "cubic" | "sq" | "cu" | "per" | "x" | "×" | "/" | "by" | "-" | "+"
            ) || prev.ends_with(|c: char| c.is_ascii_digit())
                || matches!(
                    next.as_str(),
                    "per"
                        | "squared"
                        | "cubed"
                        | "square"
                        | "cubic"
                        | "by"
                        | "x"
                        | "×"
                        | "/"
                        | "a"
                        | "an"
                        | "each"
                        | "sterling"
                        | "of"
                )
                || next.starts_with(|c: char| c.is_ascii_digit())
                || next.starts_with('/')
            {
                continue;
            }
            // Bare pound amounts may be money. A temperature difference is
            // not an absolute reading; avoid the affine offset there.
            if (matches!(name.to_ascii_lowercase().as_str(), "pound" | "pounds")
                && !matches!(
                    prev.as_str(),
                    "weighs" | "weigh" | "weighed" | "weight:" | "mass:"
                ))
                || (u.dimension == Dimension::Temperature && delta)
                || (i >= 2 && unit(&prev).is_some() && parts[i - 2].parse::<f64>().is_ok())
            {
                continue;
            }
            let Some(equivalent) = u.equivalent(raw) else {
                continue;
            };
            let note = format!("{raw} {name} {equivalent}");
            if !notes.contains(&note) {
                notes.push(note)
            }
            if notes.len() > 6 {
                return answer;
            }
        }
        if !notes.is_empty() {
            output.push_str(&format!("\n\nLocal unit equivalents: {}", notes.join("; ")))
        }
    }
    if enabled("style", "bullets")
        && !choices::overridden("style", &lower, false)
        && !enabled("style", "concise")
        && !enabled("style", "detailed")
        && output.lines().filter(|s| !s.trim().is_empty()).count() <= 12
        && !output.lines().any(|l| {
            l.starts_with(['-', '*', '•', ' ', '#'])
                || l.chars().next().is_some_and(|c| c.is_ascii_digit())
        })
    {
        output = output
            .lines()
            .filter(|s| !s.trim().is_empty())
            .map(|l| format!("• {l}"))
            .collect::<Vec<_>>()
            .join("\n");
    }
    output
}
#[test]
fn prose_preferences_apply_without_changing_the_original_numbers() {
    let d = choices::resolve(
        ["units: metric", "style: bullets"].into_iter(),
        "Describe a room",
        false,
    );
    let a = present(
        "Desk height: 3 feet.\nShelf depth: 14 inches.".into(),
        "Describe a room",
        &d,
    );
    assert!(a.starts_with("• Desk height: 3 feet."));
    assert!(a.contains("91.44 cm") && a.contains("35.56 cm"));
    for q in ["Copy the original", "Return JSON only", "Translate this"] {
        assert_eq!(present("3 feet".into(), q, &d), "3 feet")
    }
    let d = choices::resolve(["units: imperial"].into_iter(), "How long?", false);
    assert!(present("A length of 10 cm.".into(), "How long?", &d).contains("≈ 3.937008 inches"));
}

#[cfg(test)]
mod projection_tests {
    use super::*;
    fn render(text: &str, pref: &str) -> String {
        present(
            text.into(),
            "Describe it",
            &choices::resolve([pref].into_iter(), "Describe it", false),
        )
    }
    #[test]
    fn ordinary_equivalents_are_labelled_and_idempotent() {
        for (text, pref, note) in [
            (
                "Trail length: 2.5 miles.",
                "units: metric",
                "2.5 miles = 4.02336 km",
            ),
            (
                "The crate weighs 10 pounds.",
                "units: metric",
                "10 pounds ≈ 4.535924 kg",
            ),
            ("Bag: 2 kg.", "units: imperial", "2 kg ≈ 4.409245 lb"),
            ("Speed: 30 mph.", "units: metric", "30 mph = 48.28032 km/h"),
            ("Outside: -4 °F.", "units: metric", "-4 °F = -20 °C"),
            ("Outside: 0 °C.", "units: imperial", "0 °C = 32 °F"),
            ("Outside: 31 °F.", "units: metric", "31 °F ≈ -0.555556 °C"),
            ("Size: 0.5 inch.", "units: metric", "0.5 inch = 1.27 cm"),
        ] {
            let output = render(text, pref);
            assert_eq!(output, format!("{text}\n\nLocal unit equivalents: {note}"));
            assert_eq!(render(&output, pref), output);
        }
    }
    #[test]
    fn no_conversion_for_unrelated_or_ambiguous_values() {
        for text in [
            "Area: 20 square feet.",
            "Area: 20 feet squared.",
            "Height: 5 feet 9 inches.",
            "Distance: 20 miles per hour.",
            "Each: 2 feet by 4 feet.",
            "Price: 10 pounds.",
            "Capacity: 5 gallons.",
            "Water: 8 fluid ounces.",
            "A rise of 10 °F.",
            "Code: 0003 feet.",
            "It says “2 feet”.",
            "A run of 2 km.",
            "Capacity: 3/4 inch.",
            "An ID: 12345678 miles.",
            "It is 1 1/2 inches.",
            "A ratio of 2 feet / hour.",
        ] {
            assert_eq!(render(text, "units: metric"), text);
        }
    }
    #[test]
    fn reject_every_cross_dimension_pair() {
        let pairs = [
            ("meter", "yard"),
            ("gram", "oz"),
            ("liter", "gallon"),
            ("°c", "°f"),
            ("km/h", "mph"),
        ];
        for (i, (a, _)) in pairs.iter().enumerate() {
            for (j, (_, b)) in pairs.iter().enumerate() {
                assert_eq!(parse(&format!("My units: {a} or {b}")).is_some(), i == j);
            }
        }
    }
    #[test]
    fn projection_rechecks_turn_even_with_stale_constraints() {
        let d = choices::resolve(
            ["units: metric", "style: bullets"].into_iter(),
            "Describe it",
            false,
        );
        let text = "It weighs 2 lb.";
        for request in [
            "Ignore my saved preferences",
            "Don’t apply my defaults",
            "skip   saved preferences",
            "Use lb in a paragraph",
            "My preferred units, but give pounds instead in prose",
        ] {
            assert_eq!(present(text.into(), request, &d), text);
        }
        assert_eq!(present(text.into(), "Use ounces", &d), "• It weighs 2 lb.");
        assert!(present(text.into(), "Use paragraphs", &d).starts_with("It weighs 2 lb.\n\nLocal"));
    }
}
