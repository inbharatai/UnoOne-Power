//! An output-type check, never proof of facts. Do not infer tools from it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Shape {
    Money,
    Clock,
    Date,
    Digits,
    Number,
    Integer,
    Hundredths,
    Word,
    Percent,
}
impl Shape {
    pub(crate) fn request(raw: &str) -> Option<Self> {
        if raw.len() > 4096 {
            return None;
        }
        let first = raw
            .lines()
            .next()?
            .trim()
            .trim_end_matches('.')
            .to_ascii_lowercase();
        let request = first
            .rsplit_once("? ")
            .or_else(|| first.rsplit_once(". "))?
            .1;
        if request.len() > 124
            || !request.contains("only")
                && !request.contains("just")
                && !request.contains("nothing else")
        {
            return None;
        }
        if request.contains("dollar sign")
            && request.contains("two decimal")
            && !request.contains("without")
        {
            return Some(Self::Money);
        }
        if request.contains("hh:mm") {
            return Some(Self::Clock);
        }
        if request.contains("yyyy-mm-dd") {
            return Some(Self::Date);
        }
        if request.contains("followed by %") {
            return Some(Self::Percent);
        }
        if request.contains("digits") && !request.contains("decimal") {
            return Some(Self::Digits);
        }
        if request.contains("one word") {
            return Some(Self::Word);
        }
        if request.split_whitespace().any(|word| word.trim_end_matches(',') == "integer")
            || request.contains("whole number")
            || request.ends_with("the count")
            || request.contains("the count ")
        {
            return Some(Self::Integer);
        }
        if request.contains("number")
            && !request.contains("serial")
            && !request.contains("phone")
            && !request.contains("order")
            && !request.contains("number of")
        {
            if request.contains("two decimal places") || request.contains("2 decimal places") {
                return Some(Self::Hundredths);
            }
            return Some(Self::Number);
        }
        None
    }
    pub(crate) fn accepts(self, text: &str) -> bool {
        let t = text.trim();
        if t.is_empty() || t.len() > 90 {
            return false;
        }
        match self {
            Self::Money => t.strip_prefix('$').is_some_and(|v| {
                crate::everyday::decimal(v).is_some()
                    && v.split_once('.').is_some_and(|(_, d)| d.len() == 2)
            }),
            Self::Clock => t.len() == 5 && crate::everyday::minutes(t).is_some(),
            Self::Date => crate::quantity::shift(t, 0).is_some(),
            Self::Digits => t.bytes().all(|b| b.is_ascii_digit()),
            Self::Word => t.chars().all(char::is_alphanumeric),
            Self::Integer => !t.contains('.') && crate::everyday::decimal(t).is_some(),
            Self::Hundredths => crate::everyday::decimal(t).is_some()
                && t.split_once('.').is_some_and(|(_, d)| d.len() == 2),
            Self::Number => crate::everyday::decimal(t).is_some(),
            Self::Percent => t
                .strip_suffix('%')
                .is_some_and(|n| crate::everyday::decimal(n).is_some()),
        }
    }
    pub(crate) fn rule(self) -> &'static str {
        match self {
            Self::Money => "one dollar amount with $ and exactly two decimals",
            Self::Clock => "one valid 24-hour HH:MM",
            Self::Date => "one valid YYYY-MM-DD calendar date",
            Self::Digits => "digits only",
            Self::Word => "one alphanumeric word",
            Self::Integer => "one integer without units or explanation",
            Self::Hundredths => "one number with exactly two decimal places and no units",
            Self::Number => "one number without units or explanation",
            Self::Percent => "one percentage ending in %",
        }
    }
}
#[test]
fn shape_is_not_truth() {
    for (kind, good, bad) in [
        (Shape::Clock, "13:05", "13:90"),
        (Shape::Money, "$12.30", "12.30"),
        (Shape::Number, "-7.5", "7.5 kg"),
        (Shape::Integer, "-17", "17.1"),
        (Shape::Hundredths, "-7.50", "-7.5"),
        (Shape::Word, "tree", "two words"),
        (Shape::Date, "2024-02-29", "2025-02-29"),
    ] {
        assert!(kind.accepts(good));
        assert!(!kind.accepts(bad));
    }
}

#[test]
fn scalar_format_contracts() {
    for (format, shape) in [
        ("Return only the integer", Shape::Integer),
        ("Give just the count", Shape::Integer),
        ("Reply with only the number with two decimal places", Shape::Hundredths),
        ("Return only the number", Shape::Number),
    ] {
        assert_eq!(Shape::request(&format!("How much? {format}.")), Some(shape));
    }
    assert_eq!(Shape::request("Where? Give only the country."), None);
}

/// Negative or ambiguous format constraints cannot be silently discarded.
pub(crate) fn display_matches(raw:&str,result:&str)->bool{
 let lower=raw.lines().next().unwrap_or("").to_ascii_lowercase();
 let hint=lower.rsplit_once("? ").or_else(||lower.rsplit_once(". ")).map(|(_,s)|s).unwrap_or("");
 if hint.contains("without digits")||hint.contains("and print")||hint.contains("and send")||hint.contains("without numbers"){return false}
 if hint.contains("two digits")&&!(result.len()==2&&result.bytes().all(|c|c.is_ascii_digit())){return false}
 if hint.contains("with quotes")&&!(result.starts_with('"')&&result.ends_with('"')){return false}
 if hint.contains("with a dollar sign")&&!result.starts_with('$'){return false}
 if hint.contains("with a percent sign")&&!result.ends_with('%'){return false}
 if hint.contains("minutes only")&&result.contains("hour"){return false}
 if hint.contains("uppercase")&&result.to_uppercase()!=result{return false}
 if hint.contains("lowercase")&&result.to_lowercase()!=result{return false}
 true
}
