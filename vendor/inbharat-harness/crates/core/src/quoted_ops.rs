//! Closed text algebra. Only instruction tokens are folded; operands are borrowed
//! slices, never scanned for verbs. A heading is structural, outside text edits.
type Words<'a> = &'a [&'a str];

// Mask inline literals. A lone final line or colon field binds implicitly.
// Literal separators in a replacement are names in the instruction grammar.
fn lex(raw: &str) -> Option<(String, Vec<&str>)> {
    if raw.len() > 4096 {
        return None;
    }
    let mut lines = raw.trim_matches(['\n', '\r']).lines();
    let mut command = lines.next()?;
    let mut tail = lines.next();
    if lines.next().is_some() {
        return None;
    }
    if tail.is_none() {
        if let Some((head, data)) = command.split_once(": ") {
            if !head.contains(['"', '“', '‘', '«', '`', '\''])
                && !data.contains(['"', '“', '‘', '«', '`', '\''])
            {
                // A bare colon binds a single field, not a second instruction.
                if data.contains(['.', ';', ':', '?', '!']) {
                    return None;
                }
                tail = Some(data);
                command = head;
            }
        }
    }
    let mut literals = Vec::new();
    let mut syntax = String::new();
    let mut it = command.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let close = match c {
            '\'' if command[..i].ends_with(char::is_alphanumeric)
                && it.peek().is_some_and(|(_, c)| matches!(c, 's' | 'S')) =>
            {
                syntax.push(c);
                continue;
            }
            '“' => '”',
            '‘' => '’',
            '«' => '»',
            '"' | '`' | '\'' => c,
            '@' | '|' => return None,
            ':' => {
                syntax.push(' ');
                continue;
            }
            '.' | ',' | ';' | '!' | '?' => {
                syntax.push_str(if c == ',' { " , " } else { " | " });
                continue;
            }
            _ => {
                syntax.push(c.to_ascii_lowercase());
                continue;
            }
        };
        let start = i + c.len_utf8();
        let end = loop {
            let (j, k) = it.next()?;
            if k == close
                && !(matches!(k, '\'' | '’')
                    && it.peek().is_some_and(|(_, v)| v.is_alphanumeric())
                    && command[..j].ends_with(char::is_alphanumeric))
            {
                break j;
            }
        };
        literals.push(&command[start..end]);
        syntax.push_str(" @ ");
    }
    if let Some(data) = tail {
        literals.push(data);
    }
    if literals.is_empty()
        || literals.len() > 2
        || literals
            .iter()
            .any(|s| s.trim().is_empty() || s.chars().any(char::is_control))
    {
        return None;
    }
    Some((syntax, literals))
}

fn number(w: &str) -> Option<i8> {
    Some(match w {
        "1" | "one" | "first" | "h1" | "#" => 1,
        "2" | "two" | "second" | "h2" | "##" => 2,
        "3" | "three" | "third" | "h3" | "###" => 3,
        "4" | "four" | "fourth" | "h4" | "####" => 4,
        "5" | "five" | "fifth" | "h5" | "#####" => 5,
        "6" | "six" | "sixth" | "h6" | "######" => 6,
        _ => return None,
    })
}
fn level(w: Words) -> Option<i8> {
    match w {
        [n] => number(
            n.strip_prefix("level-")
                .or_else(|| n.strip_suffix("-level"))
                .unwrap_or(n),
        ),
        ["level", n] | [n, "level"] => number(n),
        _ => None,
    }
}
fn heading(s: &str) -> Option<(i8, &str)> {
    let body = s.trim_start_matches('#');
    let depth = s.len() - body.len();
    let title = body.strip_prefix(' ')?;
    ((1..=6).contains(&depth) && !title.trim().is_empty()).then_some((depth as i8, title))
}
fn separator(w: &str) -> Option<char> {
    Some(match w {
        "space" | "spaces" => ' ',
        "hyphen" | "hyphens" | "dash" | "dashes" | "-" => '-',
        "underscore" | "underscores" | "_" => '_',
        "dot" | "dots" | "period" | "periods" => '.',
        "slash" | "slashes" | "/" => '/',
        _ => return None,
    })
}
fn subject(w: Words) -> bool {
    let w = w.strip_suffix(&["@"]).unwrap_or(w);
    let w = w.strip_suffix(&["below"]).unwrap_or(w);
    let w = w.strip_prefix(&["following"]).unwrap_or(w);
    let w = w.strip_prefix(&["quoted"]).unwrap_or(w);
    matches!(
        w,
        [] | ["it"
            | "this"
            | "that"
            | "text"
            | "phrase"
            | "word"
            | "words"
            | "string"
            | "sentence"
            | "title"
            | "line"
            | "heading"
            | "code"
            | "label"
            | "name"
            | "letters"
            | "characters"
            | "result"
            | "filename"
            | "identifier"]
            | ["markdown", "heading"]
            | ["first", "line"]
            | ["all", "letters"]
            | [_, "code"]
    )
}
#[derive(Clone, Copy, PartialEq)]
enum Case {
    Upper,
    Lower,
    Title,
    Initials,
}
fn case(w: Words) -> Option<Case> {
    Some(match w {
        ["uppercase" | "upper-case" | "caps"]
        | ["upper", "case"]
        | ["all", "caps" | "capitals"]
        | ["capital", "letters"] => Case::Upper,
        ["lowercase" | "lower-case"] | ["lower", "case"] | ["small", "letters"] => Case::Lower,
        ["titlecase" | "title-case"] | ["title", "case" | "style"] => Case::Title,
        _ => return None,
    })
}
fn title(s: &str, normalize: bool) -> String {
    let mut out = String::new();
    for part in s.split_inclusive(|c: char| {
        !c.is_alphanumeric() && !matches!(c, '\'' | '’' | '\u{300}'..='\u{36f}')
    }) {
        if let Some(i) = part.find(char::is_alphabetic) {
            out.push_str(&part[..i]);
            let mut chars = part[i..].chars();
            out.extend(chars.next().unwrap().to_uppercase());
            if normalize {
                out.push_str(&chars.as_str().to_lowercase())
            } else {
                out.push_str(chars.as_str())
            }
        } else {
            out.push_str(part)
        }
    }
    out
}
#[derive(Clone, Copy)]
enum Edit {
    Letters(Case),
    Reverse,
    Replace(char, Option<char>),
}
#[derive(Default)]
struct Program {
    edits: Vec<Edit>,
    depth: Option<i8>,
    parent: bool,
    child_bound: bool,
    exact: bool,
    output: bool,
}
impl Program {
    fn edit(&mut self, op: Edit) -> Option<()> {
        if self.exact || self.output || self.edits.len() >= 8 {
            return None;
        }
        for old in &self.edits {
            if matches!(
                (old, op),
                (Edit::Letters(_), Edit::Letters(_)) | (Edit::Reverse, Edit::Reverse)
            ) {
                return None;
            }
        }
        self.edits.push(op);
        Some(())
    }
    fn set_depth(&mut self, n: i8) -> Option<()> {
        if self.output || self.depth.is_some() || !(1..=6).contains(&n) {
            return None;
        }
        self.depth = Some(n);
        Some(())
    }
    fn destination(&mut self, w: Words, data: &[&str]) -> Option<()> {
        let w = w
            .strip_prefix(&["in"])
            .or_else(|| w.strip_prefix(&["as"]))
            .or_else(|| w.strip_prefix(&["into"]))
            .or_else(|| w.strip_prefix(&["to"]))
            .unwrap_or(w);
        if let Some(style) = case(w) {
            return self.edit(Edit::Letters(style));
        }
        if matches!(
            w,
            ["backward" | "backwards"] | ["in", "reverse"] | ["reverse"] | ["reverse", "order"]
        ) {
            return self.edit(Edit::Reverse);
        }
        let h = w
            .iter()
            .position(|&t| matches!(t, "heading" | "subheading" | "header"));
        let Some(i) = h else {
            if matches!(w,[x] if x.starts_with('h') || x.starts_with('#'))
                || (data[0].starts_with('#') && w.first() == Some(&"level"))
            {
                return self.set_depth(level(w)?);
            }
            return None;
        };
        let before = &w[..i];
        let before = before
            .strip_suffix(&["markdown"])
            .or_else(|| before.strip_prefix(&["markdown"]))
            .unwrap_or(before);
        let after = &w[i + 1..];
        if !before.is_empty() {
            return after
                .is_empty()
                .then_some(())
                .and_then(|_| self.set_depth(level(before)?));
        }
        match after {
            [n, "level" | "levels", d @ ("below" | "above" | "deeper" | "higher" | "lower"), rest @ ..] =>
            {
                let parent = data.len() == 2;
                if (parent && rest != ["@"]) || (!parent && !matches!(rest, [] | ["it" | "this"])) {
                    return None;
                }
                let sign = if matches!(*d, "above" | "higher") {
                    -1
                } else {
                    1
                };
                self.set_depth(heading(data[0])?.0 + sign * number(n)?)?;
                self.parent = parent;
                Some(())
            }
            _ => self.set_depth(level(after)?),
        }
    }
    fn result(&mut self, w: Words) -> Option<()> {
        let w = w
            .strip_prefix(&["with"])
            .or_else(|| w.strip_prefix(&["back"]))
            .unwrap_or(w);
        let w = w
            .strip_prefix(&["only"])
            .or_else(|| w.strip_prefix(&["just"]))
            .unwrap_or(w);
        let w = w
            .strip_suffix(&["only"])
            .or_else(|| w.strip_suffix(&["alone"]))
            .unwrap_or(w);
        let (label, detail) =
            w.split_at(w.iter().position(|&v| v == "starting").unwrap_or(w.len()));
        match detail {
            [] => (),
            ["starting", "with", "hash"] if self.depth == Some(1) => (),
            ["starting", "with", n]
                if n.starts_with('#') && number(n) == self.depth && self.depth.is_some() =>
            {
                ()
            }
            ["starting", "with", n, "hashes"]
                if number(n) == self.depth && self.depth.is_some() =>
            {
                ()
            }
            _ => return None,
        }
        let label = match label {
            ["new" | "converted" | "revised" | "edited" | "updated" | "transformed"
            | "formatted" | "final" | "rewritten", rest @ ..] => rest,
            ["reversed", rest @ ..] if self.edits.iter().any(|op| matches!(op, Edit::Reverse)) => {
                rest
            }
            [c, rest @ ..]
                if case(&[*c]).is_some_and(|k| {
                    self.edits
                        .iter()
                        .any(|op| matches!(op,Edit::Letters(x) if *x==k))
                }) =>
            {
                rest
            }
            _ => label,
        };
        if label.contains(&"code") && label.len() > 1 {
            return None;
        }
        if label.contains(&"@")
            || label.is_empty()
            || !(subject(label)
                || matches!(
                    label,
                    ["answer" | "output" | "slug"]
                        | ["heading" | "subheading", "line"]
                        | ["markdown", "heading", "line"]
                ))
        {
            return None;
        }
        self.output = true;
        Some(())
    }
    fn clause(&mut self, w: Words, data: &[&str]) -> Option<()> {
        if w.is_empty() {
            return Some(());
        }
        if self.output {
            return None;
        }
        if let Some(action) = w.strip_suffix(&["character", "by", "character"]) {
            if !action.is_empty() {
                self.clause(action, data)?;
                return matches!(self.edits.last(), Some(Edit::Reverse)).then_some(());
            }
        }
        let (verb, args) = w.split_first()?;
        match *verb {
            "return" | "output" | "give" | "show" | "reply" | "respond" | "print" | "provide"
            | "only" | "just"
                if !args.contains(&"@") && !args.contains(&"in") && !args.contains(&"as") =>
            {
                return self.result(args)
            }
            "for"
                if matches!(
                    args,
                    ["filename" | "file" | "slug" | "identifier"] | ["file", "name"]
                ) =>
            {
                return Some(())
            }
            "my" | "this" if matches!(args,[_,"starts"|"begins","with",s @ ..] if s.ends_with(&["@"]) && subject(s)) => {
                return Some(())
            }
            "character"
                if args == ["by", "character"]
                    && self.edits.iter().any(|e| matches!(e, Edit::Reverse)) =>
            {
                return Some(())
            }
            "use"
                if self.parent
                    && matches!(
                        args,
                        ["@", "as", "heading" | "subheading", "text", ..]
                            | ["@", "as", "title" | "text", ..]
                    ) =>
            {
                let rest = if matches!(args[2], "title" | "text") {
                    &args[3..]
                } else {
                    &args[4..]
                };
                if !matches!(
                    rest,
                    [] | ["exactly"] | ["exactly", "as", "written"] | ["unchanged"]
                ) {
                    return None;
                }
                self.child_bound = true;
                self.exact = !rest.is_empty();
                return (self.edits.is_empty() || !self.exact).then_some(());
            }
            "remove" | "delete" | "strip" | "replace" | "swap" | "change"
                if args.iter().any(|x| separator(x).is_some()) =>
            {
                let args = match args {
                    ["all" | "every" | "each", r @ ..] => r,
                    _ => args,
                };
                let (from, rest) = args.split_first()?;
                let from = separator(from)?;
                let valid_scope = |s: Words| {
                    s.is_empty()
                        || matches!(s,["in"|"from"|"of",t @ ..] if !t.is_empty() && subject(t))
                };
                let to = if matches!(*verb, "remove" | "delete" | "strip") {
                    if !valid_scope(rest) {
                        return None;
                    }
                    None
                } else {
                    let i = rest
                        .iter()
                        .position(|&s| matches!(s, "with" | "for" | "to" | "into"))?;
                    let (to, scope) = rest[i + 1..].split_first()?;
                    if !valid_scope(&rest[..i]) || !valid_scope(scope) {
                        return None;
                    }
                    Some(separator(to)?)
                };
                return self.edit(Edit::Replace(from, to));
            }
            "reverse"
                if (!args.contains(&"words") && subject(args))
                    || matches!(args,["characters"|"letters","in"|"of",s @ ..] if subject(s))
                    || matches!(args,["order","of","characters","in",s @ ..] if subject(s)) =>
            {
                return self.edit(Edit::Reverse)
            }
            "capitalize" | "capitalise"
                if matches!(
                    args,
                    ["each" | "every", "word"]
                        | ["first", "letter", "of", "every" | "each", "word"]
                ) || matches!(args,["each"|"every","word","in",s @ ..]|["first","letter","of","each"|"every","word","in",s @ ..] if subject(s)) =>
            {
                return self.edit(Edit::Letters(Case::Initials))
            }
            "promote" | "demote" => {
                let (src, n) = match args {
                    [s @ .., n, "level" | "levels"] => (s, number(n)?),
                    _ => (args, 1),
                };
                if !subject(src.strip_suffix(&["by"]).unwrap_or(src)) {
                    return None;
                }
                return self
                    .set_depth(heading(data[0])?.0 + if *verb == "promote" { -n } else { n });
            }
            _ => (),
        }
        for i in 1..=w.len().min(2) {
            if let Some(k) = case(&w[..i]) {
                if subject(&w[i..]) {
                    return self.edit(Edit::Letters(k));
                }
            }
        }
        if matches!(w, ["make" | "move" | "shift", ..]) {
            if let [src @ .., n, "level" | "levels", direction @ ("higher" | "lower" | "deeper" | "up" | "down")] =
                args
            {
                if !subject(src) {
                    return None;
                }
                let sign = if matches!(*direction, "higher" | "up") {
                    -1
                } else {
                    1
                };
                return self.set_depth(heading(data[0])?.0 + sign * number(n)?);
            }
        }
        let args = match w {
            ["i", "need" | "want", s @ ..] => s,
            ["make" | "change" | "turn" | "put" | "write" | "read" | "rewrite" | "convert"
            | "format" | "render" | "transform" | "create" | "return" | "show" | "give"
            | "output", s @ ..] => s,
            ["@", ..] => w,
            _ => return None,
        };
        for i in 0..args.len() {
            if subject(&args[..i]) && self.destination(&args[i..], data).is_some() {
                return Some(());
            }
        }
        None
    }
    fn apply(self, data: &[&str]) -> Option<String> {
        if self.parent != self.child_bound
            || self.parent != (data.len() == 2)
            || (self.edits.is_empty() && self.depth.is_none())
        {
            return None;
        }
        let source = *data.last()?;
        let mut text = match self.depth {
            Some(_) if source.starts_with('#') && !self.parent => heading(source)?.1,
            _ => source,
        }
        .to_owned();
        for op in self.edits {
            text = match op {
                Edit::Letters(Case::Upper) => text.to_uppercase(),
                Edit::Letters(Case::Lower) => text.to_lowercase(),
                Edit::Letters(style) => title(&text, style == Case::Title),
                Edit::Reverse => {
                    if text.contains(['\u{200d}', '\u{fe0f}'])
                        || text
                            .chars()
                            .any(|c| matches!(c,'\u{300}'..='\u{36f}'|'\u{1f3fb}'..='\u{1f3ff}'))
                    {
                        return None;
                    }
                    text.chars().rev().collect()
                }
                Edit::Replace(a, b) => text.replace(a, &b.into_iter().collect::<String>()),
            };
        }
        if text.trim().is_empty() {
            return None;
        }
        Some(match self.depth {
            Some(n) => format!("{} {text}", "#".repeat(n as usize)),
            None => text,
        })
    }
}

// These forms consume a complete request, not another step in the edit pipeline.
// Never feed extracted text back into the instruction parser.
fn name_part(s: &str) -> bool {
    s.split(['-', '\'', '’'])
        .all(|p| !p.is_empty() && p.chars().all(char::is_alphabetic))
}

fn record_field(w: Words, data: &str) -> Option<String> {
    let w = w.strip_suffix(&["|"]).unwrap_or(w);
    let w = w.strip_prefix(&["please"]).unwrap_or(w);
    let w = w.strip_prefix(&["the"]).unwrap_or(w);
    let w = match w {
        ["from" | "read" | "given", "@", rest @ ..] | [_, "says" | "reads", "@", rest @ ..] => {
            match rest {
                ["|" | ",", r @ ..] => r,
                _ => rest,
            }
        }
        _ => w,
    };
    let ["return" | "copy" | "extract" | "give" | "show" | "output", request @ ..] = w else {
        return None;
    };
    let request = request.strip_prefix(&["only"]).unwrap_or(request);
    let request = request.strip_prefix(&["the"]).unwrap_or(request);
    let request = request.strip_suffix(&["from", "@"]).unwrap_or(request);
    let (request, keep) = match request {
        [r @ .., ",", "keeping" | "preserving", "the", sep]
        | [r @ .., ",", "keeping" | "preserving", sep] => (r, Some(separator(sep)?)),
        [r @ .., "as", "written"] => (r, None),
        _ => (request, None),
    };
    let (key, kind) = match request {
        [k @ .., "full", "name"] => (k, "name"),
        [k @ .., suffix @ ("name" | "code" | "id" | "date" | "value")] if !k.is_empty() => {
            (k, *suffix)
        }
        _ => (request, ""),
    };
    // A possessive is a relation to a field, never part of its spelling.
    let mut key = key.to_vec();
    let last = key.last_mut()?;
    *last = last
        .strip_suffix("'s")
        .or_else(|| last.strip_suffix("’s"))
        .unwrap_or(last);
    if key.len() > 4
        || !key
            .iter()
            .all(|s| name_part(s) && !matches!(*s, "and" | "or" | "then"))
        || !data.contains([';', '|'])
    {
        return None;
    }
    let bare = key.join(" ");
    let full = request.join(" ");
    let mut found = None;
    for field in data.split([';', '|']) {
        let field = field.trim();
        // Without a key/value marker only a single final token is a value.
        let (label, value) = match field.split_once([':', '=']) {
            Some(pair) => pair,
            None => {
                let (label, value) = field.rsplit_once(char::is_whitespace)?;
                // Multiword labels here would be indistinguishable from multiword values.
                if label.trim().contains(char::is_whitespace) {
                    return None;
                }
                (label, value)
            }
        };
        let value = value.trim();
        let label = label
            .split_whitespace()
            .map(str::to_ascii_lowercase)
            .collect::<Vec<_>>()
            .join(" ");
        if label.is_empty()
            || !label.split_whitespace().all(name_part)
            || value.is_empty()
            || value.contains([':', '='])
        {
            return None;
        }
        let date_alias = kind == "date"
            && matches!(
                (key.as_slice(), label.as_str()),
                (
                    ["expiry" | "expiration"],
                    "expires" | "expiration" | "expiry" | "expiration date" | "expiry date"
                ) | (["issue" | "issued"], "issued" | "issue" | "issue date")
            );
        if !date_alias && label != bare && label != full {
            continue;
        }
        if found.is_some() || keep.is_some_and(|c| !value.contains(c)) {
            return None;
        }
        let valid = match kind {
            "date" => {
                value.len() == 10
                    && value.bytes().enumerate().all(|(i, b)| {
                        if i == 4 || i == 7 {
                            b == b'-'
                        } else {
                            b.is_ascii_digit()
                        }
                    })
            }
            "name" => value.split_whitespace().all(name_part),
            "code" | "id" => {
                value.chars().any(char::is_alphanumeric)
                    && value
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
            }
            _ => true,
        };
        if !valid {
            return None;
        }
        found = Some(value.to_owned());
    }
    found
}

fn formatted(w: Words, data: &str) -> Option<String> {
    let w = w.strip_suffix(&["|"]).unwrap_or(w);
    let (op, output) = match w {
        [op @ .., "|", "return" | "output", "only", label] => (op, Some(*label)),
        [op @ .., "|", "return" | "output", "only", "reformatted", "name"] => (op, Some("name")),
        _ => (w, None),
    };
    match op {
        ["reformat" | "format" | "rewrite" | "convert", "name", "@", "as" | "to", "last", ",", "first"]
            if matches!(output, None | Some("name")) =>
        {
            let mut parts = data.split_whitespace();
            let (first, last) = (parts.next()?, parts.next()?);
            (parts.next().is_none() && name_part(first) && name_part(last))
                .then(|| format!("{last}, {first}"))
        }
        ["convert" | "format" | "turn" | "make", src @ .., "to" | "into" | "as", "lowercase", "slug", "with", sep, "instead", "of", "spaces"]
            if matches!(output, None | Some("slug")) && src.ends_with(&["@"]) && subject(src) =>
        {
            let sep = separator(sep)?;
            if !matches!(sep, '-' | '_')
                || !data
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == ' ' || c == sep)
            {
                return None;
            }
            Some(data.to_lowercase().replace(' ', &sep.to_string()))
        }
        _ => None,
    }
}

// A colon list has its own delimiter rules. Only consume a trailing sentence
// when it is an explicit line-count assertion and the count agrees.
fn line_list(raw: &str) -> Option<String> {
    let (head, body) = raw.split_once(": ")?;
    let head = head.to_ascii_lowercase();
    let words = head.split_whitespace().collect::<Vec<_>>();
    let words = words.strip_prefix(&["please"]).unwrap_or(&words);
    let ["put" | "write" | "list", "these" | "the", noun, "on", "separate", "lines" | "lines,", rest @ ..] =
        words
    else {
        return None;
    };
    let rest = match rest {
        ["in", "the", "given" | "original", "order," | "order", rest @ ..] => rest,
        _ => rest,
    };
    if !name_part(noun) || !matches!(rest, [] | ["without", "commas", "or", "bullets"]) {
        return None;
    }
    let body = body.trim().strip_suffix('.').unwrap_or(body.trim());
    let (list, count) = match body.split_once(". ") {
        Some((list, tail)) => {
            let tail = tail.to_ascii_lowercase();
            let tail = tail.split_whitespace().collect::<Vec<_>>();
            let ["return" | "output", "only", "the", n, "lines"] = tail.as_slice() else {
                return None;
            };
            (
                list,
                Some(match *n {
                    "two" => 2,
                    "three" => 3,
                    "four" => 4,
                    "five" => 5,
                    "six" => 6,
                    _ => n.parse::<usize>().ok()?,
                }),
            )
        }
        None => (body, None),
    };
    let items = list.split(',').map(str::trim).collect::<Vec<_>>();
    if items.len() < 2
        || count.is_some_and(|n| n != items.len())
        || items.iter().any(|s| {
            s.is_empty()
                || s.split_whitespace()
                    .any(|word| matches!(word.to_ascii_lowercase().as_str(), "then" | "and" | "or"))
                || !s
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '\'' | '’'))
        })
    {
        return None;
    }
    Some(items.join("\n"))
}

pub(crate) fn resolve(raw: &str) -> Option<String> {
    if raw.len() <= 4096 && !raw.chars().any(char::is_control) {
        if let Some(lines) = line_list(raw) {
            return Some(lines);
        }
    }
    let (syntax, data) = lex(raw)?;
    let mut words: Vec<_> = syntax.split_whitespace().collect();
    if words.len() > 128 {
        return None;
    }
    let single = data.len() == 1 && words.contains(&"@");
    // Articles can be actual field labels (e.g. A and B); retain them for extraction.
    if single {
        if let Some(text) = record_field(&words, data[0]) {
            return Some(text);
        }
    }
    words.retain(|w| !matches!(*w, "a" | "an" | "the" | "please"));
    if single {
        if let Some(text) = formatted(&words, data[0]) {
            return Some(text);
        }
    }
    let mut program = Program::default();
    for clause in words.split(|w| matches!(*w, "|" | "," | "and" | "then")) {
        program.clause(clause, &data)?;
    }
    program.apply(&data)
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Random(u64);
    impl Random {
        fn pick(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 as usize % n
        }
        fn source(&mut self) -> String {
            let alphabet: Vec<_> = " ЖßZ0κé三あ🦀ç_- ,;?!a@|".chars().collect();
            let mut s = String::from("δ");
            for _ in 0..self.pick(48) {
                s.push(alphabet[self.pick(alphabet.len())]);
            }
            s
        }
    }
    #[test]
    fn isolated_literals_and_order() {
        let mut r = Random(58319);
        for _ in 0..512 {
            let s = r.source();
            let (l, h) = [
                ('“', '”'),
                ('‘', '’'),
                ('"', '"'),
                ('\'', '\''),
                ('`', '`'),
                ('«', '»'),
            ][r.pick(6)];
            let q=format!("REPLACE spaces in {l}{s}{h} with hyphens, then remove hyphens and uppercase it. Return only the result.");
            assert_eq!(resolve(&q), Some(s.replace([' ', '-'], "").to_uppercase()));
            let q = format!("Reverse: {l}{s}{h} character by character and lowercase it");
            assert_eq!(
                resolve(&q),
                Some(s.chars().rev().collect::<String>().to_lowercase())
            );
            assert_eq!(
                resolve(&format!("Lowercase the text below.\n{s}")),
                Some(s.to_lowercase())
            );
        }
    }
    #[test]
    fn structural_levels() {
        let mut r = Random(75922);
        for _ in 0..256 {
            let n = r.pick(6) + 1;
            let m = r.pick(6) + 1;
            let a = "#".repeat(n);
            let b = "#".repeat(m);
            let s = r.source();
            let q =
                format!("Make '{a} {s}' a level {m} Markdown heading and uppercase the letters");
            assert_eq!(resolve(&q), Some(format!("{b} {}", s.to_uppercase())));
            let q = format!(
                "Create a heading {m} levels below ‘{a} {}’. Use ‘{s}’ as the title unchanged.",
                r.source()
            );
            assert_eq!(resolve(&q), (n + m <= 6).then(|| format!("{a}{b} {s}")));
        }
    }
    #[test]
    fn capitalization_modes() {
        let mut r = Random(96539);
        for _ in 0..256 {
            let mut s = String::new();
            let mut title = String::new();
            let mut initials = String::new();
            for _ in 0..r.pick(5) + 1 {
                let tail = ["ÄSTE", "äSte", "äste"][r.pick(3)];
                s += &format!("  g{tail}");
                title += "  Gäste";
                initials += &format!("  G{tail}");
            }
            assert_eq!(
                resolve(&format!("Convert “{s}” to title case")),
                Some(title)
            );
            assert_eq!(
                resolve(&format!("Capitalize every word in “{s}”")),
                Some(initials)
            );
        }
    }
    #[test]
    fn changed_records_and_formats() {
        for (query, expected) in [
            ("From 'Block 9 | Parcel Z-023 | Seat 8', return only the parcel code, keeping the hyphen.", "Z-023"),
            ("The sheet says ‘Guide: Zoë Díaz; Owner: Kim Li’. Copy only the guide's full name.", "Zoë Díaz"),
            ("Read 'Expires 2030-01-12; issued 2029-09-03'. Return only the issue date as written.", "2029-09-03"),
            ("Extract the zone from `Gate=A; Zone=N2`.", "N2"),
            ("Convert 'Café Room 4' to a lowercase slug with underscores instead of spaces. Return only the slug.", "café_room_4"),
            ("Put these teams on separate lines in the given order, without commas or bullets: Río, West End. Return only the two lines.", "Río\nWest End"),
            ("Reformat the name “Jo O’Dell” as Last, First. Return only the reformatted name.", "O’Dell, Jo"),
        ] { assert_eq!(resolve(query).as_deref(), Some(expected), "{query}"); }
    }

    #[test]
    fn ambiguous_or_action_requests() {
        for query in [
            "Read 'Zone 2; zone 3'. Return only the zone.",
            "From 'Batch X; Batch code: Y', return only the batch code.",
            "Read 'expires 2027-02-03; expiry: 2028-02-03'. Return only the expiry date as written.",
            "Read 'Owner: Jo; Clerk: Li'. Copy only the editor's full name.",
            "From 'Group A; Key X', return only the key code, keeping the hyphen.",
            "Read 'Zone: 3; Gate: A'. Return only the zone and email it.",
            "From 'Zone: 3; Gate: A', send the zone.",
            "Uppercase 'ready' and send it.",
            "Reformat the name 'Jo May Lin' as Last, First.",
            "Reformat the name 'May Lin' as Last; First.",
            "Convert 'Hello There' to a lowercase slug with hyphens instead of spaces. Return only the name.",
            "Put these teams on separate lines: Sky, Sun. Return only the three lines.",
            "Put these teams on separate lines: Sky, Sun. Then send it.",
        ] { assert_eq!(resolve(query),None,"{query}"); }
    }

    #[test]
    fn fail_closed() {
        for q in [
            "Uppercase a word",
            "Reverse 'a' or 'b'",
            "Lowercase “x” and translate it",
            "Uppercase “x” and lowercase it",
            "Reverse “a",
            "Reverse “u\u{301}”",
            "Reverse the words in ‘a b’",
            "Change '## t' to level 9",
            "Demote '###### t'",
            "Uppercase ‘x’. Return only lowercase text.",
            "Create a heading one level below '# a'\nb",
            "Lowercase: z. Add a prefix",
            "Uppercase the text\na\nb",
        ] {
            assert_eq!(resolve(q), None, "{q}");
        }
    }
}
