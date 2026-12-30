//! Small closed grammar for civil times. No system clock, locale or timezone guesses.
use crate::everyday::minutes;

fn has(words: &[&str], choices: &str) -> bool {
    choices.split_whitespace().any(|w| words.contains(&w))
}

fn iso(words: &[&str]) -> Option<String> {
    let mut fields = Vec::new();
    for &word in words {
        if !has(
            &[word],
            "convert change reformat format write give return reply output answer show express put render turn please this the date following to as into in is what of only with just iso iso8601 yyyy-mm-dd standard form string using",
        ) && !(word == "8601" && words.contains(&"iso"))
        {
            fields.push(word);
        }
    }
    let month = |s: &str| {
        [
            "january",
            "february",
            "march",
            "april",
            "may",
            "june",
            "july",
            "august",
            "september",
            "october",
            "november",
            "december",
        ]
        .iter()
        .position(|name| s == *name || s == &name[..3] || (s == "sept" && *name == "september"))
        .map(|i| i + 1)
    };
    let [a, b, y] = fields.as_slice() else {
        return None;
    };
    let (m, d) = if let Some(m) = month(a) {
        (m, *b)
    } else {
        (month(b)?, *a)
    };
    if y.len() != 4 {
        return None;
    }
    let year = y.parse::<u32>().ok()?;
    let n = d.bytes().take_while(u8::is_ascii_digit).count();
    if year == 0 || n > 2 {
        return None;
    }
    let day = d[..n].parse::<u32>().ok()?;
    let suffix = match day {
        1 | 21 | 31 => "st",
        2 | 22 => "nd",
        3 | 23 => "rd",
        _ => "th",
    };
    if n != d.len() && &d[n..] != suffix {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let max = match m {
        2 => 28 + u32::from(leap),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (1..=max)
        .contains(&day)
        .then(|| format!("{year:04}-{m:02}-{day:02}"))
}

// Collapse each complete measurement to one token, preserving its syntactic position.
#[derive(Clone, Copy)]
struct Clock(i32);
#[derive(Clone, Copy)]
struct Span {
    at: usize,
    minutes: i32,
}
struct Measurements<'a> {
    sentence: Vec<&'a str>,
    times: Vec<Clock>,
    spans: Vec<Span>,
}

fn measurements<'a>(words: &[&'a str]) -> Option<Measurements<'a>> {
    let (mut sentence, mut times, mut spans) = (Vec::new(), Vec::new(), Vec::new());
    let mut i = 0;
    while i < words.len() {
        let w = words[i];
        i += 1;
        if w == "noon" || w == "midnight" {
            times.push(Clock(if w == "noon" { 720 } else { 0 }));
            sentence.push("@");
            continue;
        }
        if !w.starts_with(|c: char| c.is_ascii_digit()) {
            sentence.push(w);
            continue;
        }
        let end = w.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(w.len());
        let number = &w[..end];
        let attached = end < w.len();
        let unit = if attached {
            &w[end..]
        } else {
            words.get(i).copied().unwrap_or("")
        };
        if matches!(unit, "am" | "pm") || number.contains(':') {
            let mut t = if number.contains(':') {
                minutes(number)?
            } else {
                minutes(&format!("{number}:00"))?
            };
            if matches!(unit, "am" | "pm") {
                if !(60..780).contains(&t) {
                    return None;
                }
                t = t % 720 + if unit == "pm" { 720 } else { 0 };
                i += usize::from(!attached);
            } else if attached {
                return None;
            }
            if let ["in", "the", part @ ("morning" | "afternoon" | "evening"), ..] = &words[i..] {
                // Don't infer a second meridiem or turn a 24-hour time into a 12-hour one.
                if matches!(unit, "am" | "pm") || !(60..780).contains(&t) {
                    return None;
                }
                t = t % 720 + if *part == "morning" { 0 } else { 720 };
                i += 3;
            }
            times.push(Clock(t));
            sentence.push("@");
        } else {
            let amount = number.parse::<i32>().ok()?;
            if attached {
                if let Some(m) = unit.strip_prefix('h').and_then(|u| u.strip_suffix('m')) {
                    if !m.bytes().all(|c| c.is_ascii_digit()) {
                        return None;
                    }
                    let remainder = m.parse::<i32>().ok()?;
                    if amount > 24 || remainder >= 60 || amount * 60 + remainder > 1440 {
                        return None;
                    }
                    spans.push(Span {
                        at: sentence.len(),
                        minutes: amount * 60 + remainder,
                    });
                    sentence.push("D");
                    continue;
                }
            }
            let hours = match unit {
                "hours" | "hour" | "hrs" | "hr" | "h" => true,
                "minutes" | "minute" | "mins" | "min" | "m" => false,
                _ => return None,
            };
            i += usize::from(!attached);
            if amount > if hours { 24 } else { 1440 } {
                return None;
            }
            // Only an adjacent hour-minute pair is one compound measurement.
            if !hours && (sentence.ends_with(&["H"]) || sentence.ends_with(&["H", "and"])) {
                let span: &mut Span = spans.last_mut()?;
                span.minutes += amount;
                if amount >= 60 || span.minutes > 1440 {
                    return None;
                }
                sentence.truncate(span.at);
                sentence.push("D");
                continue;
            }
            spans.push(Span {
                at: sentence.len(),
                minutes: if hours { amount * 60 } else { amount },
            });
            sentence.push(if hours { "H" } else { "M" });
        }
    }
    Some(Measurements {
        sentence,
        times,
        spans,
    })
}

// Bind a date only to the adjacent clock, on either side. Unmarked clocks
// use today's civil date; an earlier end is not evidence of a rollover.
fn days(w: &[&str]) -> Option<i32> {
    let names = [
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
        "sunday",
    ];
    let mut dates = [None; 2];
    let mut clocks: usize = 0;
    for (i, &word) in w.iter().enumerate() {
        let (value, width) = match word {
            "@" => {
                clocks += 1;
                continue;
            }
            "today" => (0, 1),
            "tomorrow" => (1, 1),
            "next" | "following" if w.get(i + 1) == Some(&"day") => (1, 2),
            "next"
                if w.get(i + 1)
                    .is_some_and(|x| has(&[x], "train bus ferry flight coach service")) =>
            {
                continue
            }
            "next" | "following" => return None,
            "day" if i == 0 || !has(&[w[i - 1]], "next following same") => return None,
            _ => match names.iter().position(|x| *x == word) {
                Some(n) => (n as i32 + 2, 1),
                None => continue,
            },
        };
        let prefix = matches!(&w[i + width..], ["@", ..] | ["at", "@", ..]);
        let suffix = matches!(
            &w[..i],
            [.., "@"] | [.., "@", "on"] | [.., "@", "the"] | [.., "@", "on", "the"]
        );
        let index = match (prefix, suffix) {
            (true, false) => clocks,
            (false, true) => clocks.checked_sub(1)?,
            _ => return None,
        };
        if dates.get_mut(index)?.replace(value).is_some() {
            return None;
        }
    }
    let displacement = match (clocks, dates) {
        (2, [None, None]) if has(w, "overnight") => 1,
        (_, _) if has(w, "overnight") => return None,
        (2, [Some(a), Some(b)]) if a >= 2 && b >= 2 => (b - a).rem_euclid(7),
        (2, [a, b]) if a.unwrap_or(0) <= 1 && b.unwrap_or(0) <= 1 => {
            b.unwrap_or(0) - a.unwrap_or(0)
        }
        // A single date labels the anchor; it does not constrain the result.
        (_, [None | Some(0 | 1), None]) => 0,
        _ => return None,
    };
    if displacement > 1 || (displacement != 0 && has(w, "same")) {
        return None;
    }
    Some(1440 * displacement)
}

fn duration_display(w: &[&str], delta: i32) -> Option<String> {
    if delta < 0 || has(w, "am/pm twelvehour twentyfourhour") {
        return None;
    }
    let hours = has(w, "hour hours hrs");
    let mins = has(w, "minute minutes mins");
    if has(w, "hh:mm h:mm") {
        if has(w, "number digits") || (has(w, "hh:mm") && has(w, "h:mm")) || hours != mins {
            return None;
        }
        return Some(if has(w, "h:mm") {
            format!("{}:{:02}", delta / 60, delta % 60)
        } else {
            format!("{:02}:{:02}", delta / 60, delta % 60)
        });
    }
    let request = w.iter().position(|x| has(&[x], REQUEST)).map(|i| &w[i..]);
    match (hours, mins) {
        // Without a unit constraint, omit empty components rather than
        // silently choosing a numeric unit for a natural duration question.
        (false, false)
            if !has(w, "number digits")
                && request.is_some_and(|q| {
                    has(q, "duration elapsed") || q.starts_with(&["how", "long"])
                }) =>
        {
            let mut parts = Vec::new();
            for (n, unit) in [(delta / 60, "hour"), (delta % 60, "minute")] {
                if n > 0 || delta == 0 && unit == "minute" {
                    parts.push(format!("{n} {unit}{}", if n == 1 { "" } else { "s" }));
                }
            }
            Some(parts.join(" "))
        }
        (false, true) => Some(delta.to_string()),
        (true, false) if delta % 60 == 0 => Some((delta / 60).to_string()),
        (true, true) if !has(w, "number digits") => Some(format!(
            "{} hour{} {} minute{}",
            delta / 60,
            if delta / 60 == 1 { "" } else { "s" },
            delta % 60,
            if delta % 60 == 1 { "" } else { "s" }
        )),
        _ => None,
    }
}

fn pause(w: &[&str], d: Span) -> bool {
    const REST: &str = "break pause intermission breaks";
    let prefix = &w[..d.at];
    w.get(d.at + 1).is_some_and(|x| has(&[x], REST))
        || prefix.last().is_some_and(|x| has(&[x], REST))
        || (prefix.len() >= 2
            && has(&[prefix[prefix.len() - 2]], REST)
            && has(&[prefix[prefix.len() - 1]], "of for lasts lasted is"))
}

fn elapsed(w: &[&str], a: i32, b: i32, spans: &[Span]) -> Option<String> {
    // An interval supplies elapsed duration, not a current time, a countdown,
    // or the clock reading at either endpoint.
    let question = w
        .iter()
        .position(|x| has(&[x], REQUEST))
        .map_or(w, |i| &w[i..]);
    if has(
        question,
        "when before after remaining left now earlier later",
    ) || question.windows(2).any(|x| x == ["what", "time"])
        || (has(question, "until till") && !question.contains(&"@"))
        || (!question.contains(&"@")
            && has(question, "does did will start end finish arrival departure"))
        || (has(question, "what what's") && goal(w)?.is_some())
    {
        return None;
    }
    let first = w.iter().position(|&x| x == "@")?;
    let last = w.iter().rposition(|&x| x == "@")?;
    if !has(
        &w[first + 1..last],
        "until to till ends ended finishes finished arrives out",
    ) && !(has(&w[..first], "between") && has(&w[first + 1..last], "and"))
        && !has(w, "apart elapsed pass passes parked")
    {
        return None;
    }
    // A reservation describes an interval only if the range belongs to
    // the reservation, not e.g. two separately booked appointments.
    if has(w, "booked reserved occupied")
        && !matches!(
            &w[..first],
            [
                ..,
                "is" | "was",
                "booked" | "reserved" | "occupied",
                "from" | "between"
            ]
        )
    {
        return None;
    }
    if !question.contains(&"@") {
        if let ["how", "long", "is" | "was", rest @ ..] = question {
            let subject = bare_subject(rest);
            if !matches!(subject, ["it" | "that"]) && event_subject(w) != Some(subject) {
                return None;
            }
        }
        let q = question.get(1..)?;
        let q = q.strip_prefix(&["is"]).unwrap_or(q);
        let q = q.strip_prefix(&["only"]).unwrap_or(q);
        if let Some(j) = q.iter().position(|&x| x == "duration") {
            let subject = bare_subject(&q[..j]);
            if !matches!(subject, [] | ["its" | "total" | "elapsed" | "combined"])
                && event_subject(w) != Some(subject)
            {
                return None;
            }
        }
    }
    let mut delta = b - a + days(w)?;
    if has(w, "overnight") && b >= a {
        return None;
    }
    if has(w, "earlier later after before plus add")
        || (spans.is_empty() && has(w, "break breaks pause unpaid intermission"))
    {
        return None;
    }
    if !spans.is_empty() {
        if has(w, "including included")
            || !has(
                w,
                "minus subtract subtracting excluding unpaid deduct deducting worked working net",
            )
        {
            return None;
        }
        if has(w, "unpaid") && !has(w, "paid worked working net excluding minus deduct subtract") {
            return None;
        }
        if has(w, "elapsed") && !has(w, "excluding minus subtract deduct") {
            return None;
        }
        let mut previous = 0;
        for &d in spans {
            if !pause(w, d) || has(&w[previous..d.at], "paid") && !has(&w[previous..d.at], "unpaid")
            {
                return None;
            }
            delta -= d.minutes;
            previous = d.at + 1;
        }
    }
    duration_display(w, delta)
}

// Compose only linked segments. A deduction applies to its own measurement,
// not every later segment; a break inside a stated total isn't additive.
fn sum(w: &[&str], spans: &[Span], anchored: bool) -> Option<i32> {
    let mut total = 0;
    for (i, &d) in spans.iter().enumerate() {
        let gap = if i == 0 {
            &w[..d.at]
        } else {
            &w[spans[i - 1].at + 1..d.at]
        };
        let deduct = has(
            gap,
            "skip skipped remove subtract minus deduct exclude excluding",
        );
        if deduct && (i == 0 || anchored) || i > 0 && has(gap, "plus") && deduct {
            return None;
        }
        if i > 0
            && !deduct
            && !has(
                gap,
                "and then plus followed another other additional also lasts lasted takes took",
            )
        {
            return None;
        }
        if i > 0
            && !deduct
            && (has(gap, "total")
                || has(gap, "lasts lasted takes took")
                    && !has(gap, "then another followed additional other also plus")
                    && !pause(w, d)
                    && anchored)
        {
            return None;
        }
        if !deduct
            && pause(w, d)
            && (has(w, "included including excluding")
                || !has(gap, "then plus additional and followed"))
        {
            return None;
        }
        total += if deduct { -d.minutes } else { d.minutes };
        if total < 0 || anchored && total > 1440 {
            return None;
        }
    }
    if has(w, "break breaks pause intermission") && !spans.iter().any(|&d| pause(w, d)) {
        return None;
    }
    Some(total)
}
#[derive(Clone, Copy, PartialEq)]
enum Endpoint {
    Start,
    Finish,
}

const REQUEST: &str = "what what's when how calculate find determine give provide print report reply answer output return show tell state write";

// Extract the requested endpoint, not every verb in the facts. In particular,
// a formatting imperative may itself carry the only question.
fn goal(w: &[&str]) -> Option<Option<Endpoint>> {
    let mut result = None;
    for (i, word) in w.iter().enumerate() {
        if !has(&[word], REQUEST) {
            continue;
        }
        let tail = &w[i + 1..];
        let q = &tail[..tail
            .iter()
            .position(|x| {
                matches!(
                    *x,
                    "if" | "given" | "assuming" | "from" | "before" | "after" | "@"
                )
            })
            .unwrap_or(tail.len())];
        let back = has(
            q,
            "leave depart start begin open latest departure starting beginning",
        );
        let forward = has(
            q,
            "end finish close dock conclude arrive arrival reach get over done back ending finishing completion",
        );
        let target = q
            .windows(2)
            .any(|p| matches!(p, ["to", "arrive" | "reach"]));
        let next = match (back, forward) {
            (true, true) if !target => return None,
            (true, _) => Endpoint::Start,
            (_, true) => Endpoint::Finish,
            _ => continue,
        };
        if result.is_some_and(|r| r != next) {
            return None;
        }
        result = Some(next);
    }
    Some(result)
}

fn bare_subject<'a>(words: &'a [&'a str]) -> &'a [&'a str] {
    match words {
        ["the" | "a" | "an" | "my" | "our" | "your", rest @ ..] => rest,
        _ => words,
    }
}

// Reuse the same bounded subject for facts and named answers. A label
// in the reference clause does not establish a second event owner.
const PREDICATE: &str = "starts begins opens leaves departs ends finishes closes arrives runs lasts takes is was at has lasted took bakes cooks needs requires";
fn event_subject<'a>(w: &'a [&'a str]) -> Option<&'a [&'a str]> {
    let end = w.iter().position(|x| has(&[x], PREDICATE))?;
    let subject = bare_subject(&w[..end]);
    (1..=3).contains(&subject.len()).then_some(subject)
}

// Match the event that owns the predicate, not a noun somewhere in the
// story (which may instead be the reference event of a relative offset).
fn bound_event(w: &[&str]) -> bool {
    let Some(i) = w.iter().position(|x| has(&[x], REQUEST)) else {
        return true;
    };
    let tail = &w[i + 1..];
    let split = tail.iter().position(|x| has(&[x], "if given assuming"));
    let facts = if let Some(j) = split {
        &tail[j + 1..]
    } else {
        &w[..i]
    };
    let q = &tail[..split.unwrap_or(tail.len())];
    let q = &q[..q.iter().position(|x| has(&[x], REQUEST)).unwrap_or(q.len())];
    let q = q.strip_suffix(&["only"]).unwrap_or(q);
    // A rendering clause is not part of the event subject or complement.
    let q = &q[..q
        .iter()
        .enumerate()
        .position(|(j, x)| {
            has(&[x], "use using in as")
                && q[j + 1..].iter().all(|y| {
                    has(
                        &[y],
                        "a the hh:mm h:mm twelvehour twentyfourhour am/pm clock time format only",
                    )
                })
                && has(&q[j + 1..], "hh:mm h:mm twelvehour twentyfourhour am/pm")
        })
        .unwrap_or(q.len())];
    let q = q.strip_suffix(&["only"]).unwrap_or(q);
    let q = q.strip_prefix(&["only"]).unwrap_or(q);
    // A named offset (e.g. a notice due before an appointment) answers
    // questions about the notice, not about its reference appointment.
    if facts
        .windows(2)
        .any(|p| matches!(p, ["H" | "M" | "D", "before" | "after"]))
        && has(facts, "@")
        && has(facts, "is was")
    {
        let name = match q {
            ["time", "is" | "was", name @ ..] | ["is" | "was", name @ ..] => name,
            _ => q,
        };
        let name = name.strip_suffix(&["time"]).unwrap_or(name);
        let name = name.strip_suffix(&["due"]).unwrap_or(name);
        let subject = bare_subject(name);
        return matches!(subject, [] | ["it" | "its"]) || event_subject(facts) == Some(subject);
    }
    if let [prefix @ .., "arrival" | "departure" | "completion", "time"] = q {
        let subject = bare_subject(prefix.strip_prefix(&["is"]).unwrap_or(prefix));
        return matches!(subject, [] | ["its" | "latest"]) || event_subject(facts) == Some(subject);
    }
    const ACTIONS: &str =
        "start begin open end finish close arrive leave depart conclude reach dock get";
    let (subject, action) = match q {
        ["time", "will", "it", "be", "in", "H" | "M" | "D"] => return has(facts, "now"),
        ["time", "does" | "will" | "did" | "should", rest @ ..]
        | ["does" | "will" | "did" | "should", rest @ ..] => {
            let Some(j) = rest.iter().position(|x| has(&[x], ACTIONS)) else {
                return false;
            };
            let complement = &rest[j + 1..];
            let place = has(&[rest[j]], "arrive reach dock get leave depart")
                && matches!(
                    complement,
                    ["home" | "there" | "back"]
                        | ["at" | "on" | "to", "the", "other" | "same", "side"]
                        | [
                            "at" | "to" | "from",
                            "the",
                            "station" | "office" | "airport" | "destination" | "gate"
                        ]
                );
            if !place
                && !matches!(
                    complement,
                    [] | ["there"]
                        | ["in", "hh:mm" | "h:mm"]
                        | ["in", "twelvehour" | "twentyfourhour", "format"]
                )
            {
                return false;
            }
            (&rest[..j], rest[j])
        }
        [.., action, "time"] if has(&[action], ACTIONS) => {
            let subject = q.strip_prefix(&["is"]).unwrap_or(q);
            (&subject[..subject.len() - 2], *action)
        }
        _ if has(q, ACTIONS) && !has(q, "before after") => return false,
        _ => return true,
    };
    let subject = bare_subject(subject);
    if matches!(subject, ["latest"] | ["latest", _])
        && matches!(action, "start" | "begin" | "leave" | "depart")
        && has(facts, "must need needs due by deadline has")
        && has(facts, "for takes lasts")
    {
        return true;
    }
    if matches!(subject, ["i" | "we" | "you"]) {
        return has(facts, "i we you") || has(facts, "walk drive ride commute travel");
    }
    let Some(k) = facts.iter().position(|x| has(&[x], "starts begins opens ends finishes closes leaves departs arrives runs lasts takes started ended began")) else {
        return matches!(subject, [] | ["it" | "its"]);
    };
    if !matches!(subject, [] | ["it" | "its"]) && subject != bare_subject(&facts[..k]) {
        return false;
    }
    if has(&facts[k..], "before after") {
        // Relative facts specify the particular action, not its opposite.
        return facts[k].strip_suffix('s') == Some(action);
    }
    match action {
        "close" => facts[k] == "opens",
        "open" => facts[k] == "closes",
        "arrive" | "reach" | "dock" => has(facts, "leaves departs travel travels trip journey"),
        "depart" | "leave" => has(facts, "arrives travel travels trip journey"),
        _ => true,
    }
}

fn offset(w: &[&str], Clock(t): Clock, spans: &[Span]) -> Option<String> {
    if has(
        w,
        "number digits minutes hours mins elapsed between yesterday until till many much",
    ) || w.windows(2).any(|p| p == ["how", "long"])
    {
        return None;
    }
    if !bound_event(w) {
        return None;
    }
    let requested = goal(w)?;
    let anchor = w.iter().position(|&x| x == "@")?;
    let facts = &w[..anchor];
    let start = has(w, "joined")
        || w.windows(2).any(|p| p == ["clocked", "in"])
        || has(&w[anchor + 1..], "started began departed")
        || has(
            facts,
            "starts begins opens departs leaves departing leaving departed left started began",
        )
        || facts.ends_with(&["leave", "at"])
        || facts.ends_with(&["start", "at"])
        || facts.ends_with(&["depart", "at"])
        || facts.ends_with(&["starting", "at"])
        || facts.ends_with(&["from"])
        || facts.ends_with(&["departure", "is"])
        || facts.ends_with(&["start", "time"])
        || facts.ends_with(&["start", "time", "is"]);
    let end = w.windows(2).any(|p| p == ["clocked", "out"])
        || has(&w[anchor + 1..], "ended finished arrived")
        || has(
            facts,
            "ends finishes closes arrives deadline due ended finished arrived",
        )
        || facts.ends_with(&["by"])
        || facts.ends_with(&["ready", "at"])
        || facts.ends_with(&["finish", "at"])
        || facts.ends_with(&["arrive", "at"])
        || facts.ends_with(&["arrival", "is"])
        || facts.ends_with(&["end", "time"])
        || facts.ends_with(&["end", "time", "is"])
        || facts.windows(2).any(|p| p == ["be", "at"])
        || (has(facts, "must need needs has") && has(facts, "be") && facts.ends_with(&["at"]));
    let travel = has(w,"drive ride walk trip travel journey commute flight train ferry bus coach route crossing transit");
    let duration = has(
        w,
        "last lasts lasted takes took take runs for duration long lasting taking",
    ) || travel;
    let mut directions = w.iter().enumerate().filter(|(i, x)| {
        if **x == "plus" && spans.len() > 1 && spans.iter().any(|d| d.at < *i) {
            return false;
        }
        if **x == "after"
            && w.get(i + 1).is_some_and(|v| {
                v.ends_with("ing") && !has(&[v], "starting beginning ending finishing")
            })
            && spans.len() > 1
            && spans.last().is_some_and(|d| d.at + 1 == *i)
        {
            return false;
        }
        has(
            &[x],
            "before earlier prior ago subtract minus after later plus add",
        )
    });
    let relation = directions.next();
    if directions.next().is_some() || (start && end) {
        return None;
    }
    let delta = if let Some((i, op)) = relation {
        let sign = if has(&[op], "before earlier prior ago subtract minus") {
            -1
        } else {
            1
        };
        let span = spans.iter().find(|d| match *op {
            "plus" | "minus" => i == anchor + 1 && d.at == i + 1,
            "add" | "subtract" => {
                d.at == i + 1 && w.get(i + 2) == Some(&if *op == "add" { "to" } else { "from" })
            }
            _ => d.at + 1 == i,
        })?;
        let shift = sign * span.minutes;
        // A list of linked offsets can also modify a bare clock directly.
        if spans.len() > 1
            && !start
            && !end
            && requested.is_none()
            && ((matches!(*op, "before" | "after")
                && i + 1 == anchor
                && span.at == spans.last()?.at)
                || (matches!(*op, "plus" | "minus") && i == anchor + 1))
        {
            if days(w)? != 0 {
                return None;
            }
            return display(w, t + sign * sum(w, spans, true)?);
        }
        match spans {
            [_] => {
                // No duration is given for a different reference endpoint.
                if (start && has(&w[i + 1..], "end finish completion"))
                    || (end && has(&w[i + 1..], "start beginning"))
                {
                    return None;
                }
                shift
            }
            [a, b]
                if start
                    && duration
                    && a.at == span.at
                    && matches!(*op, "later" | "earlier")
                    && requested == Some(Endpoint::Finish)
                    && has(&w[i + 1..b.at], "lasts runs takes for") =>
            {
                shift + b.minutes
            }
            [a, b]
                if start
                    && duration
                    && b.at == span.at
                    && has(&w[i + 1..], "end finish ends finishes completion")
                    && has(&w[..a.at], "lasts runs takes for duration") =>
            {
                a.minutes + shift
            }
            _ => return None,
        }
    } else {
        let d = spans.first()?;
        let total = sum(w, spans, true)?;
        match requested {
            Some(Endpoint::Finish) if start && duration => total,
            Some(Endpoint::Start)
                if duration
                    && (end
                        || (start
                            && travel
                            && has(w, "walk drive ride commute travel")
                            && !has(facts, "left leaving")
                            && !facts.ends_with(&["leave", "at"]))) =>
            {
                -total
            }
            None if spans.len() == 1 && has(w, "now") && w[..d.at].ends_with(&["in"]) => d.minutes,
            _ => return None,
        }
    };
    if days(w)? != 0 && ((0..1440).contains(&(t + delta)) || delta < 0 && !has(w, "overnight")) {
        return None;
    }
    display(w, t + delta)
}

fn display(w: &[&str], value: i32) -> Option<String> {
    if w.contains(&"same") && !(0..1440).contains(&value) {
        return None;
    }
    let t = value.rem_euclid(1440);
    if has(w, "twelvehour am/pm") {
        if w.contains(&"twentyfourhour") {
            return None;
        }
        Some(format!(
            "{}:{:02} {}",
            (t / 60 + 11) % 12 + 1,
            t % 60,
            if t < 720 { "AM" } else { "PM" }
        ))
    } else {
        if has(w, "h:mm") {
            Some(format!("{}:{:02}", t / 60, t % 60))
        } else {
            Some(format!("{:02}:{:02}", t / 60, t % 60))
        }
    }
}

// An opaque noun phrase can identify an event or destination, but cannot
// replace the predicate, a measurement, a modifier or the requested action.
fn event_label(w: &[&str], i: usize) -> bool {
    let Some(j) = w[..i]
        .iter()
        .rposition(|x| matches!(*x, "a" | "an" | "the" | "my" | "our" | "your"))
    else {
        return false;
    };
    let Some(k) = w[j + 1..].iter().position(|x| has(&[x], PREDICATE)) else {
        return false;
    };
    let stop = j + 1 + k;
    const RESERVED: &str = "no not never or and if nor unless without before after send email text call cancel schedule set \
        about approximately roughly usually sometimes always may might could late early delayed only utc gmt dst";
    (1..=3).contains(&k)
        && i < stop
        && w[j + 1..stop].iter().all(|x| {
            x.bytes().all(|b| b.is_ascii_alphabetic())
                && !has(&[x], RESERVED)
                && !has(&[x], REQUEST)
        })
}

// Another adapter accepts a clock story based on its first timestamp and
// final verb alone. Require verification for those shapes before dispatch;
// leave other tasks (tables, date selection, early-arrival plans) alone.
pub(crate) fn incompatible(raw: &str) -> bool {
    if !raw.contains(':') || !raw.contains(". ") {
        return false;
    }
    let lower = raw.to_ascii_lowercase();
    let Some((facts, ask)) = lower.split_once(". ") else {
        return false;
    };
    if !facts.split_whitespace().any(|t| minutes(t).is_some()) {
        return false;
    }
    let facts = facts.split_whitespace().collect::<Vec<_>>().join(" ");
    let interval = facts.contains(" from ") && ask.starts_with("how many minutes ");
    let endpoint = (ask.starts_with("when ") || ask.starts_with("what time "))
        && (facts.contains(" and lasts ")
            || facts.contains(" and takes ")
            || facts.contains(" and runs ")
            || facts.contains(" minutes before "));
    (interval || endpoint) && resolve(raw).is_none()
}

pub(crate) fn resolve(raw: &str) -> Option<String> {
    if raw.len() > 1024 || raw.matches('?').count() > 1 {
        return None;
    }
    let s = raw
        .to_ascii_lowercase()
        .replace("a.m.", "am")
        .replace("a.m", "am")
        .replace("p.m.", "pm")
        .replace("p.m", "pm")
        .replace("am or pm", "am/pm")
        .replace("am / pm", "am/pm")
        .replace("in the same time zone", " ")
        .replace("in the same timezone", " ")
        .replace("in 12-hour", "in twelvehour")
        .replace("in 24-hour", "in twentyfourhour")
        .replace("use 12-hour", "use twelvehour")
        .replace("use 24-hour", "use twentyfourhour")
        .replace("24h format", "twentyfourhour format")
        .replace("12h format", "twelvehour format")
        .replace("24-hour time", "twentyfourhour time")
        .replace("12-hour time", "twelvehour time")
        .replace("24-hour clock", "twentyfourhour clock")
        .replace("12-hour clock", "twelvehour clock")
        .replace("24-hour format", "twentyfourhour format")
        .replace("12-hour format", "twelvehour format")
        .replace("24 hour format", "twentyfourhour format")
        .replace("12 hour format", "twelvehour format")
        .replace("-minute", " minute")
        .replace("-hour", " hour")
        .replace("across midnight", "overnight")
        .replace("past midnight", "overnight")
        .replace("crossing midnight", "overnight")
        .replace("through midnight", "overnight")
        .replace("with no clock changes", " ")
        .replace("set out", "leave")
        .replace("hang up", "finish")
        .replace("night shift", "shift")
        .replace("24 hour clock", "twentyfourhour clock")
        .replace("12 hour clock", "twelvehour clock");
    if s.chars()
        .any(|c| !c.is_ascii_alphanumeric() && !" \n\t\r:.,;?()/-'".contains(c))
        || s.as_bytes()
            .windows(2)
            .any(|p| p[0] == b'.' && p[1].is_ascii_digit())
    {
        return None;
    }
    if s.split_whitespace()
        .any(|x| x.starts_with(|c: char| c.is_ascii_digit()) && x.matches(':').count() > 1)
    {
        return None;
    }
    let words: Vec<_> = s
        .split(|c: char| c.is_ascii_whitespace() || ".,;?()".contains(c))
        .map(|w| w.trim_end_matches(':'))
        .filter(|w| !w.is_empty())
        .collect();
    if has(&words, "iso iso8601 yyyy-mm-dd") {
        return iso(&words);
    }
    let Measurements {
        sentence: w,
        times,
        spans,
    } = measurements(&words)?;
    // Fail closed for extra tasks, unknown units, negation, time zones, etc.
    const VOCAB: &str = "@ H M D get there a an the my your our i we you it its be is it's was are does did do will \
        would should must can need needs have has to of on in at by from for with if and then now \
        this that today same day next following tomorrow overnight until till between across what \
        when how many much long time clock times exact exactly only just answer reply give return \
        output show as format using please calculate find tell me result number digits value total altogether combined sum \
        twentyfourhour twelvehour hh:mm am/pm hour hours minutes minute mins elapsed apart pass \
        passes elapse later earlier after before prior ago plus minus add subtract start starts \
        starting started begin begins began end ends finish finishes close closes open opens last lasts \
        runs take takes duration over done back leave leaves leaving left depart departs departed \
        departure arrive arrives arrival reach due deadline latest travel journey drive walk ride \
        commute trip flight train bus ferry car movie film show meeting class lesson session call \
        event appointment concert workshop break match game race shift exam timer alarm lunch \
        dinner work task course talk presentation webinar conference interview lecture run \
        booked reserved occupied boarding gate station airport home office school destination \
        what's determine provide print report state write given assuming departing beginning ending finishing completion \
        lasting taking normally morning evening parked coach route crossing transit sails flies travels drives walks rides \
        traveling travelling sailing running scheduled cycle service process program \
        monday tuesday wednesday thursday friday saturday sunday night h:mm hrs use go worked working net \
        paid unpaid timesheet clocked out ended finished arrived joined lasted took conclude dock side other cross \
        ready rest rests bakes baking cooks cooking cool cools cooling prepare preparation wait waits two one three four listen watch read skip skipped remove \
        breaks pause intermission subtracting excluding exclude deduct deducting including included followed additional another also";
    // Permit single descriptive nouns in bounded, non-temporal slots.
    let label = |i: usize| {
        let x = w[i];
        let left = &w[..i];
        let right = &w[i + 1..];
        const RESERVED:&str="not never nor unless without about approximately roughly usually sometimes always might could late early delayed only send email text cancel schedule set";
        if x.len() < 3 || !x.bytes().all(|b| b.is_ascii_alphabetic()) || has(&[x], RESERVED) {
            return false;
        }
        // Repeated opaque labels can appear in a requested time or
        // duration, but only if the entire label matches the owner.
        if let Some(subject) = event_subject(&w) {
            if w.windows(subject.len()).enumerate().any(|(start, words)| {
                words == subject
                    && (start..start + subject.len()).contains(&i)
                    && has(&w[..start], REQUEST)
                    && matches!(
                        &w[start + subject.len()..],
                        [] | ["time" | "due" | "duration", ..]
                    )
            }) {
                return true;
            }
        }
        // Counted items, named endpoint and object of a measured deduction.
        let counted = left.last().is_some_and(|s| has(&[s], "one two three four"))
            && right
                .first()
                .is_some_and(|s| has(&[s], "one the each lasting"));
        let endpoint = left
            .last()
            .is_some_and(|s| has(&[s], "latest the my our its"))
            && matches!(
                right,
                [
                    "start" | "end" | "departure" | "arrival" | "finish",
                    "time",
                    ..
                ]
            );
        let object = matches!(left, [.., "H" | "M" | "D", "of"])
            && has(left, "skip skipped remove deduct subtract exclude")
            && right
                .first()
                .is_some_and(|s| has(&[s], "in how what give return"));
        counted || endpoint || object
    };
    if has(&w, "morning evening afternoon night not never no") || w.iter().any(|x| x.ends_with("n't")) || has(
        &w,
        "utc gmt dst est edt cst cdt mst mdt pst pdt cet cest ist bst eet eest aest aedt jst hst eastern western pacific central mountain zone timezone january february march april may june july august september october november december jan feb mar apr jun jul aug sep sept oct nov dec",
    ) || (has(&w, "h:mm") && has(&w, "hh:mm"))
        || (has(&w, "am/pm twelvehour") && has(&w, "twentyfourhour"))
        || w.windows(2).any(|p|matches!(p,["two"|"three"|"four","M"|"H"|"D"]|["H"|"M"|"D","times"]))
        || matches!(w.first(), Some(&"call" | &"start" | &"run"))
        || (!has(&w, REQUEST) && !has(&w, "add subtract between elapsed hh:mm"))
        || w.windows(2).any(|p| {
            matches!(
                p,
                ["call", "me" | "us"] | ["please", "call" | "start" | "run"]
            )
        })
        || w.windows(2).any(|p| {
            matches!(
                p,
                [
                    "and" | "then",
                    "call"
                        | "show"
                        | "tell"
                        | "give"
                        | "return"
                        | "calculate"
                        | "find"
                        | "run"
                        | "start"
                        | "leave"
                ]
            )
        })
        || w.iter()
            .enumerate()
            .any(|(i, word)| !has(&[word], VOCAB) && !event_label(&w, i) && !label(i))
        || w.iter()
            .filter(|x| matches!(**x, "what" | "what's" | "when" | "how"))
            .count()
            > 1
    {
        return None;
    }
    if has(&w, "booked reserved occupied") && times.len() != 2 {
        return None;
    }
    match times.as_slice() {
        [Clock(a), Clock(b)] => elapsed(&w, *a, *b, &spans),
        [] if !spans.is_empty()
            && days(&w)? == 0
            && has(&w, "total altogether combined sum plus minus")
            && !has(&w, "after before earlier later between until") =>
        {
            duration_display(&w, sum(&w, &spans, false)?)
        }
        [t] => offset(&w, *t, &spans),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{incompatible, resolve};

    #[test]
    fn local_dates_and_meridiems() {
        for (q, answer) in [
            (
                "How many minutes from 09:00 tomorrow to 10:00 tomorrow?",
                "60",
            ),
            (
                "How many minutes from today at 23:45 to tomorrow at 00:14?",
                "29",
            ),
            (
                "The next train departs at 09:00 and arrives at 10:00. How many minutes elapsed?",
                "60",
            ),
            (
                "How many minutes from 8:00 in the morning to 9:00 in the evening?",
                "780",
            ),
            (
                "What time is 1 hour after 8:00 in the evening? Reply in 24-hour format.",
                "21:00",
            ),
            (
                "How many minutes from 12:30 in the morning to 12:35 in the afternoon?",
                "725",
            ),
            (
                "The gate closes 20 minutes before a 10:00 flight. When does the gate close?",
                "09:40",
            ),
            (
                "A meeting starts at 09:00 and lasts 1 hour. When does the meeting end?",
                "10:00",
            ),
        ] {
            assert_eq!(resolve(q).as_deref(), Some(answer), "{q}");
            assert!(!incompatible(q), "{q}");
        }
        for q in [
            "How many minutes from 09:00 tomorrow to 10:00 today?",
            "How many minutes from tomorrow at 08:00 to today at 23:55?",
            "How many minutes from 17:00 in the morning to 18:00?",
            "What time is 10 minutes after 7:15 PM in the morning?",
            "The train leaves at 08:00 and arrives at 09:00. How many minutes before departure?",
            "The train leaves at 08:00 and arrives at 09:00. When does it arrive? Reply in HH:MM.",
        ] {
            assert_eq!(resolve(q), None, "{q}");
        }
    }

    #[test]
    fn veto_unbound_story_fallbacks() {
        for q in [
            "The gate closes 20 minutes before a 10:00 flight. When does the flight start?",
            "The gate closes 20 minutes before a 10:00 flight. When does the gate open?",
            "A meeting starts at 09:00 and lasts 1 hour. When does lunch end?",
            "A meeting runs from 09:00 to 10:00. How many minutes are left?",
            "A meeting runs from 09:00 to 10:00. How many minutes does lunch last?",
            "A meeting starts at 09:00 and lasts 1 hour. When does it not end?",
            "A class begins at 11:31 and lasts 17 minutes. What time does the exam finish?",
            "A session starts at 13:00 and lasts 1 hour. When does it never finish?",
        ] {
            assert_eq!(resolve(q), None, "{q}");
            assert!(incompatible(q), "{q}");
        }
        assert!(!incompatible("A at 10:30 or B at 11:40. Which is earlier?"));
    }
    #[test]
    fn civil_events() {
        for (q, answer) in [
            (
                "A meeting starts at 09:45 and lasts 1 hour and 25 minutes. When does it finish? Reply in HH:MM.",
                "11:10",
            ),
            (
                "The class begins at 23:50 and runs for 30 minutes. What time does it end?",
                "00:20",
            ),
            (
                "A film starts at 8:05 PM and lasts 90 minutes. What time is 15 minutes before the end?",
                "21:20",
            ),
            ("What time is 20 minutes before 00:10?", "23:50"),
            (
                "It is 10:30 now. What time will it be in 45 minutes?",
                "11:15",
            ),
            (
                "What time is 45 minutes after 11:30 am? Reply in 12-hour format.",
                "12:15 PM",
            ),
            (
                "I leave at 08:46 and my commute takes 35 minutes. When will I arrive?",
                "09:21",
            ),
            (
                "My train leaves at 09:00. The walk takes 18 minutes. When should I leave?",
                "08:42",
            ),
            (
                "I need to arrive by 7:15 pm. The drive takes 40 minutes. What time should I leave?",
                "18:35",
            ),
            (
                "How many minutes from 09:50 to 11:03 on the same day? Number only.",
                "73",
            ),
            (
                "How many minutes between 23:54 and 00:11 the next day?",
                "17",
            ),
            (
                "How many minutes from 6:30 AM to 7:30 AM the next day?",
                "1500",
            ),
            ("Convert 29 February 2000 to ISO date format.", "2000-02-29"),
            ("Return July 4th, 2027 as YYYY-MM-DD only.", "2027-07-04"),
        ] {
            assert_eq!(resolve(q).as_deref(), Some(answer), "{q}");
        }
    }
    #[test]
    fn endpoint_requests() {
        for (q,a) in [
            ("A ceramic firing begins at 23:07 and runs for 1 hour 9 minutes. Provide the completion time only.","00:16"),
            ("The shuttle departs at 11:52 PM and travels for 26 minutes. Output arrival time in 12-hour format.","12:18 AM"),
            ("My inspection opens at 00:03. What's 8 minutes before it?", "23:55"),
            ("When will I arrive if I leave at 18:02 and drive for 58 minutes?", "19:00"),
            ("The session ends at noon and lasts 80 minutes. Give its start time.", "10:40"),
            ("How many minutes from 23:59 to 00:01 across midnight?", "2"),
            ("The lecture starts at 18:50. It starts 8 minutes earlier and lasts 33 minutes. Return the end time.","19:15"),
        ] {assert_eq!(resolve(q).as_deref(), Some(a), "{q}");}
    }

    #[test]
    fn travel_round_trip_modulo_day() {
        for h in 0..24 {
            for d in [0, 1, 59, 61, 1439, 1440] {
                let origin = format!("{h:02}:37");
                let arrival = resolve(&format!(
                    "I depart at {origin} and travel for {d} minutes. Give arrival time."
                ))
                .unwrap();
                let expected = (h * 60 + 37 + d) % 1440;
                assert_eq!(
                    arrival,
                    format!("{:02}:{:02}", expected / 60, expected % 60)
                );
                let reverse = format!(
                    "I must arrive by {arrival}. My trip takes {d} minutes. Give departure time."
                );
                assert_eq!(resolve(&reverse), Some(origin));
            }
        }
    }

    #[test]
    fn abstains() {
        for q in [
            "A workshop starts at 17:03 and lasts 50 minutes. Return start and finish times.",
            "A workshop starts at 17:03 and lasts 50 minutes. When does it end? Give departure time.",
            "A workshop starts at 17:03. What is 12 minutes before the end?",
            "My train leaves at noon and travels for 3 hours. Give departure time.",
            "A delayed shuttle departs at 05:08 and travels for 3 hours. Give arrival time.",
            "My inspection begins at noon and lasts 1 hour 75 minutes. Return its end time.",
            "My inspection begins at noon and lasts 24 hours 1 minute. Return its end time.",
            "A talk begins at noon and lasts 10 minutes or 18 minutes. Return the end time.",
            "My meeting begins at 11:00 and runs for 10 minutes. Reply with HH:MM only.",
            "How long after noon is 8 minutes?",
            "What time is 3 minutes before 00:01 the same day?",
            "Convert 19 May to ISO date format.",
            "Convert February 29, 1900 to ISO.",
            "Return 06/07/2027 as YYYY-MM-DD.",
            "Convert 31 April 2028 to ISO.",
            "How many minutes from 22:00 to 01:00?",
            "How many minutes from 22:00 to 01:00 on the same day?",
            "What time is -45 minutes after 08:00?",
            "What time is 1.5 hours after noon?",
            "What time is 15 minutes after 25:00?",
            "What time is 10 minutes after 13:10 pm?",
            "What time is 30 minutes after 1:45 AM during DST?",
            "What time is 15 minutes after 10:00 or 11:00?",
            "Set my alarm for 5 minutes before 08:30.",
            "Call me 10 minutes before noon.",
            "Schedule a meeting 15 minutes after noon.",
            "What time is 30 minutes after noon and call me?",
            "What time is 30 minutes after noon? Also send an email.",
            "What time is 30 minutes after noon? Reply in JSON.",
            "What time is 2 hours after noon? Number only.",
            "What time is 5 minutes before 10:00 and 3 hours after 11:00?",
        ] {
            assert_eq!(resolve(q), None, "{q}");
        }
    }
    #[test]
    fn compositional_endpoints_against_minute_steps() {
        // Walk a clock minute by minute rather than reusing the solver's
        // arithmetic, then check both endpoint directions independently.
        for hour in 0..24 {
            for (work, rest, travel) in [(2, 3, 1), (55, 10, 18), (123, 29, 45)] {
                let origin = format!("{hour:02}:57");
                let (mut h, mut m) = (hour, 57);
                for _ in 0..work + rest + travel {
                    m += 1;
                    if m == 60 {
                        m = 0;
                        h = if h == 23 { 0 } else { h + 1 };
                    }
                }
                let arrival = format!("{h:02}:{m:02}");
                let segments =
                    format!("{work} min then a {rest}-minute pause then {travel} minutes");
                let q = format!(
                    "The shift starts at {origin} and runs for {segments}. Give the end time."
                );
                assert_eq!(resolve(&q), Some(arrival.clone()), "{q}");
                let q = format!(
                    "The shift ends at {arrival} and runs for {segments}. Give the start time."
                );
                assert_eq!(resolve(&q), Some(origin), "{q}");
            }
        }
    }

    #[test]
    fn contiguous_weekdays_and_breaks() {
        let names = [
            "Sunday",
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
        ];
        for (i, day) in names.iter().enumerate() {
            for j in 1..=6 {
                let next = names[(i + j) % 7];
                let q=format!("How many working minutes from {day} at 10:20 p.m. to {next} at 1:15 a.m. excluding a 13-minute break?");
                assert_eq!(resolve(&q), (j == 1).then(|| "162".to_owned()), "{q}");
            }
        }
    }

    #[test]
    fn sum_and_clock_formats() {
        for (q,answer) in [
            ("What is the total in minutes for 1h08m plus 13 minutes minus 9 minutes?","72"),
            ("What time is 17 minutes and 9 minutes before 00:05? Use AM or PM.","11:39 PM"),
            ("What time is 15 minutes after 11:50 p.m.? Give 12-hour time.","12:05 AM"),
            ("Give elapsed time in H:MM from 23:20 to 02:09 overnight.","2:49"),
            ("Give elapsed time in HH:MM from 23:20 to 02:09 overnight.","02:49"),
            ("At 7 AM I started a session that lasted 1h03m. Give the finish time.","08:03"),
            ("I must be ready by 06:30. My walk takes 14 minutes then my ride takes 22 minutes. When should I leave?","05:54"),
        ] {assert_eq!(resolve(q).as_deref(),Some(answer),"{q}");}
    }

    #[test]
    fn reject_ambiguous_compositions() {
        for q in [
            "How many minutes from Tuesday 21:30 to Friday 02:00?",
            "How many minutes from Thursday 22:10 to 02:00?",
            "How many minutes from 19:10 to 01:00 on May 10?",
            "How many minutes from Monday 11:00 to Tuesday 13:00 on the same day?",
            "How many minutes from 08:00 CET to 11:00 UTC?",
            "What time is 12 minutes after 09:00? Give 12-hour and 24-hour format.",
            "A session starts at 12:00 and lasts 35 minutes including a 10-minute break. When does it end?",
            "How many working minutes from 11:00 to 11:12 excluding a 25 minute break?",
            "How many minutes from 11:00 to 12:00 with a 10-minute break?",
            "What is the total in minutes for 1h69m plus 23 minutes?",
            "The shift starts at noon and lasts 35 minutes. My walk takes 10 minutes. Give the end time.",
        ] {assert_eq!(resolve(q),None,"{q}");}
    }
    #[test]
    fn named_offsets_ranges_and_rendering() {
        for (q, answer) in [
            ("My alert is due 39 minutes before my 00:18 appointment. Return only the alert time in 24-hour HH:MM format.", "23:39"),
            ("The bell is due 14 minutes after the 11:55 AM class. What time is the bell due? Use 12-hour format.", "12:09 PM"),
            ("The rehearsal room was booked from 07:16 to 10:02 today. Give the duration in minutes as digits only.", "166"),
            ("The hall is reserved between 11:48 PM and 12:49 AM the next day. Return the hall duration.", "1 hour 1 minute"),
            ("How long from 12:02 to 15:02?", "3 hours"),
            ("How long between 14:32 and 14:36?", "4 minutes"),
            ("A coach leaves at 22:56 and takes 86 minutes. Give the coach arrival time only, in 24-hour HH:MM format.", "00:22"),
        ] {
            assert_eq!(resolve(q).as_deref(),Some(answer),"{q}");
        }
        for q in [
            "My alert is due 39 minutes before my 00:18 appointment. Return the appointment time.",
            "My alert is due 39 minutes before or after my 00:18 appointment. Return the alert time.",
            "The hall was booked from 14:50 to 11:32 today. Return the duration in minutes.",
            "The hall was booked from 08:40 to 11:32. Return the meeting duration in minutes.",
            "The hall was booked from 08:40 to 11:32. How long was lunch?",
            "The hall was occupied from 08:40 to 11:32. Return the duration as digits only.",
            "A coach leaves at 22:56 and takes 86 minutes. Give the train arrival time.",
            "A coach leaves at 22:56 and takes 86 minutes. Give the arrival time in 24-hour format with AM/PM.",
        ] {
            assert_eq!(resolve(q),None,"{q}");
        }
    }

    #[test]
    fn duration_permutations_and_skip() {
        // Reordering independent parts must leave the net duration unchanged.
        for a in [3, 37, 112] {
            for b in [11, 59, 89] {
                for deduction in [0, 7, 13] {
                    for (first, second) in [(a, b), (b, a)] {
                        let q=format!("How many minutes total for {first} minutes plus {second} minutes minus {deduction} minutes?");
                        assert_eq!(resolve(&q), Some((a + b - deduction).to_string()), "{q}");
                    }
                }
            }
        }
    }
}
