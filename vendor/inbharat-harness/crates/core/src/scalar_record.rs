/// Parse a bounded, complete record. Only alphanumeric scalar values, no
/// escapes, quoting dialects, duplicate names, implicit missing cells or code.
pub fn scalar_record(data: &str) -> Option<std::collections::BTreeMap<String, &str>> {
    let mut fields = std::collections::BTreeMap::new();
    let data = data.trim();
    if data.len() > 2048 || data.is_empty() {
        return None;
    }
    let mut add = |key: &str, value| {
        let key = key.trim().to_lowercase();
        if key.is_empty()
            || key.len() > 32
            || !key.starts_with(char::is_alphabetic)
            || !key
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
            || fields.len() >= 24
            || fields.insert(key, value).is_some()
        {
            return None;
        }
        Some(())
    };
    fn quoted(s: &str) -> Option<&str> {
        s.strip_prefix('"')?.strip_suffix('"')
    }
    if data.starts_with('{') {
        for pair in data.strip_prefix('{')?.strip_suffix('}')?.split(',') {
            let (k, v) = pair.split_once(':')?;
            let v = v.trim();
            let word = if v.starts_with('"') {
                quoted(v)?
            } else {
                if !v.bytes().all(|b| b.is_ascii_digit()) || (v.starts_with('0') && v.len() > 1) {
                    return None;
                }
                v
            };
            let k = quoted(k.trim())?;
            if k.trim() != k {
                return None;
            }
            add(k, word)?;
        }
    } else if data.contains('\n') && data.lines().next()?.contains([',', '\t']) {
        let (keys, values) = data.split_once('\n')?;
        let sep = if keys.contains('\t') { '\t' } else { ',' };
        let mut values = values.split(sep);
        for key in keys.split(sep) {
            add(key, values.next()?.trim())?;
        }
        if values.next().is_some() {
            return None;
        }
    } else {
        let sep = data
            .chars()
            .find(|c| matches!(c, ';' | ',' | '|' | '\n'))
            .unwrap_or(';');
        for pair in data.split(sep) {
            let (key, word) = pair
                .trim()
                .split_once(['=', ':'])
                .or_else(|| pair.trim().split_once(' '))?;
            add(key, word.trim())?;
        }
    }
    fields
        .values()
        .all(|w| !w.is_empty() && w.len() <= 64 && w.chars().all(char::is_alphanumeric))
        .then_some(fields)
}

/// Separate the intent from the record at its first colon. A trailing
/// response constraint, if present, must match a whole allowed phrase.
pub fn scalar_parts(raw: &str) -> Option<(&str, &str)> {
    if raw.len() > 2048
        || raw
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
        || raw.replace("\r\n", "\n").contains('\r')
    {
        return None;
    }
    let (op, body) = raw.trim().split_once(':')?;
    let body = body.trim().strip_suffix('.').unwrap_or(body.trim());
    let data = if let Some((data, tail)) = body.split_once(". ") {
        match tail.to_ascii_lowercase().as_str() {
            "reply with one word only"
            | "reply with only one word"
            | "one word only"
            | "return one word"
            | "just the value"
            | "reply with the value only" => data,
            _ => return None,
        }
    } else {
        body
    };
    if op.trim().is_empty() {
        return None;
    }
    Some((op.trim(), data.trim()))
}

pub fn scalar_bound(raw: &str, word: &str) -> bool {
    scalar_parts(raw)
        .and_then(|(_, data)| scalar_record(data))
        .is_some_and(|r| r.values().any(|w| *w == word))
}
