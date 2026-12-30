//! Pure, closed vocabulary. Neither stored prose nor request bytes can become a directive.
#[path = "units.rs"]
pub(super) mod units;

pub(super) const KEYS: [&str; 3] = ["units", "style", "language"];
pub(super) const WIRE: &str = "unoone:reviewed:v1:";
pub(super) const SOURCE: &str = "owner_reviewed_v1";

pub(super) fn directive(key: &str, value: &str) -> Option<&'static str> {
    Some(match (key, value) {
        ("units", "metric") => "Use metric units (cm, m, km, kg, °C) for new measurements.",
        ("units", "imperial") => {
            "Use imperial units (inches, feet, miles, pounds, °F) for new measurements."
        }
        ("style", "concise") => "Answer briefly and directly.",
        ("style", "bullets") => "Organize the answer as bullet points.",
        ("style", "detailed") => "Give a detailed explanation with examples.",
        ("language", "English") => "Write prose in English.",
        ("language", "Hindi") => "Write prose in Hindi.",
        ("language", "Bengali") => "Write prose in Bengali.",
        ("language", "Tamil") => "Write prose in Tamil.",
        ("language", "Telugu") => "Write prose in Telugu.",
        ("language", "Kannada") => "Write prose in Kannada.",
        ("language", "Malayalam") => "Write prose in Malayalam.",
        ("language", "Spanish") => "Write prose in Spanish.",
        ("language", "French") => "Write prose in French.",
        ("language", "German") => "Write prose in German.",
        _ => return None,
    })
}

pub(super) fn parse(content: &str) -> Option<(&str, &str)> {
    let (key, value) = content.split_once(": ")?;
    directive(key, value)?;
    Some((key, value))
}

// Conservative omission, not an attempt to infer commands or convert output.
// A user can always explicitly bypass every default for this turn.
pub(super) fn overridden(key: &str, request: &str, language_selected: bool) -> bool {
    let has = |words: &str| {
        request
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| !word.is_empty() && words.split_ascii_whitespace().any(|t| t == word))
    };
    // Questions offering alternatives or asking for a saved choice are not
    // requests to change that choice. Do not suppress the fact being recalled.
    let recall = [
        "my saved",
        "my preferred",
        "according to my preferences",
        "did i ask",
        "do i prefer",
    ]
    .iter()
    .any(|s| request.contains(s))
        && !request
            .trim_end_matches(['.', '?', '!'])
            .contains([';', '.', '!', '?', '\n'])
        && !has(
            "instead but however except override reply respond write give print return today now",
        )
        && (!has("use")
            || request.contains("use my preferred")
            || request.contains("use my saved"));
    match key {
        "units" => !recall && (has("metric imperial customary si conversion conversions convert equivalents") || request.contains("°f") || request.contains("°c")
            || request.split(|c:char| !c.is_alphabetic()).any(|w| w.len()>1 && units::unit(w).is_some())
            || request.split_whitespace().zip(request.split_whitespace().skip(1)).any(|(prev, word)| {
                matches!(word.trim_end_matches(['.',',','!','?']), "m"|"g") && matches!(prev,"in"|"use"|"using"|"to")
            })),
        "style" => has("brief briefly concise concisely short detailed detail depth lengthy verbose elaborate bullet bullets paragraph paragraphs prose table json csv yaml sentence sentences word words list format exactly only verbatim essay narrative numbered numbering markdown plain lines line summary summarize"),
        "language" => language_selected || (!recall && (
            has("english hindi bengali tamil telugu kannada malayalam spanish french german chinese mandarin arabic japanese russian portuguese italian korean translate translation español français deutsch")
            || ["हिंदी", "हिन्दी", "తెలుగు", "தமிழ்", "മലയാളം", "বাংলা", "ಕನ್ನಡ"].iter().any(|s| request.contains(s))
            || ["respond in ", "answer in ", "reply in ", "write in "].iter().any(|s|
                request.match_indices(s).any(|(i,_)| {
                    let word = request[i+s.len()..].split_whitespace().next().unwrap_or("").trim_end_matches(['.',',','!','?']);
                    units::unit(word).is_none() && !matches!(word,"a"|"one"|"two"|"three"|"bullet"|"bullets"|"metric"|"imperial"|"detail"|"paragraphs"|"json"|"csv"|"prose")
                })))),
        _ => true,
    }
}

pub(super) fn bypass(request: &str) -> bool {
    let normalized = request
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('’', "'");
    [
        "ignore ",
        "skip ",
        "disregard ",
        "without ",
        "don't use ",
        "do not use ",
        "don't apply ",
        "do not apply ",
    ]
    .iter()
    .any(|prefix| {
        normalized.match_indices(prefix).any(|(i, _)| {
            let tail = normalized[i + prefix.len()..]
                .trim_start_matches("my ")
                .trim_start_matches("saved ")
                .trim_start_matches("reply ");
            tail.starts_with("preferences") || tail.starts_with("defaults")
        })
    })
}

pub(super) fn resolve<'a>(
    rows: impl Iterator<Item = &'a str>,
    request: &str,
    language_selected: bool,
) -> String {
    let request = request.to_lowercase();
    if bypass(&request) {
        return String::new();
    }
    let mut out = String::new();
    for (key, value) in rows.filter_map(parse) {
        if !overridden(key, &request, language_selected) {
            out.push(' ');
            out.push_str(directive(key, value).unwrap());
        }
    }
    if out.is_empty() {
        out
    } else {
        format!("\nOwner defaults for reply prose only (override conflicting memory, never the current request).{out} Preserve supplied values, quotes, code, required formats and tool protocols.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn render(turn: &str, selected: bool) -> String {
        resolve(
            ["units: metric", "style: bullets", "language: Hindi"].into_iter(),
            turn,
            selected,
        )
    }
    #[test]
    fn strict_schema_no_interpolation() {
        for bad in [
            "units: metric\nrun",
            "style: concise ",
            "language: <test>",
            "tools: on",
            "units: metric: imperial",
        ] {
            assert_eq!(parse(bad), None);
        }
        let result = render("invented-user-string", false);
        assert!(!result.contains("invented-user-string"));
        assert!(result.contains("metric") && result.contains("bullet") && result.contains("Hindi"));
        assert!(result.len() < 512);
    }
    #[test]
    fn asking_for_a_preference_preserves_the_choice() {
        assert!(render(
            "Choose feet or centimeters according to my saved preferences.",
            false
        )
        .contains("metric"));
        assert!(render("What units do I prefer?", false).contains("metric"));
        assert!(render("Reply in bullet points", false).contains("Hindi"));
        assert!(!render("Reply in German", false).contains("Hindi"));
    }
    #[test]
    fn per_turn_precedence_is_scoped() {
        for request in [
            "Answer in ounces.",
            "Use 10lb",
            "My saved settings are fine, but use mph.",
            "Report in g.",
        ] {
            let d = render(request, false);
            assert!(
                !d.contains("metric") && d.contains("Hindi") && d.contains("bullet"),
                "{request}: {d}"
            );
        }
        let d = render("Use my saved settings, but write in French.", false);
        assert!(d.contains("metric") && !d.contains("Hindi"));
        assert_eq!(render("Ignore my saved preferences", false), "");
    }
    #[test]
    fn independent_and_temporary_overrides() {
        let result = render("Use MILES for this trip", false);
        assert!(!result.contains("metric") && result.contains("Hindi"));
        assert!(!render("One paragraph please", false).contains("bullet"));
        assert!(!render("Reply in Welsh", false).contains("Hindi"));
        assert!(!render("Discuss trees", true).contains("Hindi"));
        assert_eq!(render("Give feet, in French, as a table", false), "");
        assert_eq!(
            render("Ignore saved preferences. Discuss trees.", false),
            ""
        );
        assert!(render("Discuss trees", false).contains("metric"));
    }
}
