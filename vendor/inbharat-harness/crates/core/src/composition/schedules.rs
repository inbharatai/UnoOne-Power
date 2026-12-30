//! Same-day schedule arithmetic. Every numeric token must have a role.
fn number(s: &str) -> Option<i32> {
    if s.len() > 4 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}
fn clock(s: &str, mer: &str) -> Option<i32> {
    let (h, m) = match s.split_once(':') {
        Some((h, m)) if m.len() == 2 => (h, number(m)?),
        None if !mer.is_empty() => (s, 0),
        _ => return None,
    };
    if h.len() > 2 || m >= 60 {
        return None;
    }
    let h = number(h)?;
    match mer {
        "" if h < 24 => Some(h * 60 + m),
        "am" | "pm" if (1..=12).contains(&h) => {
            Some((h % 12) * 60 + m + if mer == "pm" { 720 } else { 0 })
        }
        _ => None,
    }
}
fn ordinal(s: &str) -> Option<i32> {
    let names = [
        "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth",
        "tenth",
    ];
    if let Some(i) = names.iter().position(|&x| x == s) {
        return Some(i as i32 + 1);
    }
    let n = number(s.get(..s.len().checked_sub(2)?)?)?;
    let suffix = match (n % 100, n % 10) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    (n > 0 && s.ends_with(suffix)).then_some(n)
}
fn has(words: &[&str], options: &str) -> bool {
    options.split_ascii_whitespace().any(|x| words.contains(&x))
}

pub(crate) fn resolve(raw: &str) -> Option<String> {
    if raw.len() > 1200 || raw.matches('?').count() > 1 {
        return None;
    }
    let text = raw
        .to_ascii_lowercase()
        .replace("a.m.", "am")
        .replace("p.m.", "pm");
    let (facts, question) = ["what time", "when ", "at what time"]
        .iter()
        .filter_map(|p| text.split_once(p))
        .min_by_key(|(f, _)| f.len())?;
    if facts.trim().is_empty() || !facts.contains(['.', ';', '?']) || facts.contains('?') {
        return None;
    }
    let twelve = text.contains("12-hour") || text.contains("am/pm");
    let military = text.contains("24-hour") || text.contains("hh:mm");
    if twelve && military {
        return None;
    }
    let cleaned = text
        .replace("12-hour", " ")
        .replace("24-hour", " ")
        .replace("am/pm", " ")
        .replace("hh:mm", " ");
    if cleaned.contains(['-', '+', '/', '%', '='])
        || cleaned
            .as_bytes()
            .windows(2)
            .any(|x| matches!(x[0], b'.' | b',') && x[1].is_ascii_digit())
    {
        return None;
    }
    let split = |c: char| c.is_whitespace() || matches!(c, '.' | ',' | ';' | '?' | '!');
    let w: Vec<_> = cleaned.split(split).filter(|s| !s.is_empty()).collect();
    let q: Vec<_> = question.split(split).filter(|s| !s.is_empty()).collect();
    if has(&w,"not never or except unless about around approximately roughly between either earlier-than tomorrow yesterday overnight timezone utc gmt noon midnight seconds days half quarter twice double skips cancelled instead another extra") || has(&q,"how many long duration difference why date explain") {return None}
    let mut times = Vec::new();
    let mut repeat = false;
    let mut span = 0;
    let mut buffer = 0;
    let mut offset = 0;
    let mut rank = None;
    let mut i = 0;
    while i < w.len() {
        let s = w[i];
        let next = w.get(i + 1).copied().unwrap_or("");
        if let Some(n)=ordinal(s){
            if n!=1 || i>=facts.split(split).filter(|s|!s.is_empty()).count(){if rank.replace(n).is_some(){return None}}
        } else if s.contains(':') || s.as_bytes()[0].is_ascii_digit() || s=="one" {
            let attached=if s.ends_with("am"){"am"}else if s.ends_with("pm"){"pm"}else{""};
            let mer=if attached.is_empty() && matches!(next,"am"|"pm"){i+=1;next}else{attached};
            if s.contains(':') || !mer.is_empty(){
                times.push((clock(s.strip_suffix(attached)?,mer)?,!mer.is_empty(),i));
            }else{
                let n=if s=="one"{1}else{number(s)?};
                let d=n*match next{"hour"|"hours"|"hr"|"hrs"=>60,"minute"|"minutes"|"min"|"mins"=>1,_=>return None};
                if d==0 || d>=1440{return None}
                let before=&w[i.saturating_sub(2)..i];
                let after=w.get(i+2).copied().unwrap_or("");
                if before.last()==Some(&"every"){
                    if repeat || span!=0{return None} repeat=true;span=d;
                } else if matches!(after,"early"|"before"|"earlier"|"ahead"){
                    if buffer!=0{return None} buffer=-d;
                } else if matches!(after,"late"|"behind") || has(before,"delay delayed") || after=="delay"{
                    if buffer!=0{return None} buffer=d;
                } else {
                    if span!=0 && !matches!(before.last(),Some(&"hour"|&"hours"|&"hr"|&"hrs")) && !(before.last()==Some(&"and")&&has(before,"hour hours hr hrs")){return None}
                    if span!=0 && !matches!(next,"minute"|"minutes"|"min"|"mins"){return None}
                    span+=d;offset=i;
                }
                i+=1;
            }
        }else if s.bytes().any(|b|b.is_ascii_digit()) || has(&[s],"am pm hours hour minutes minute mins min hr hrs two three four five six seven eight nine ten"){return None}
        i += 1;
    }
    let &(start, explicit, pos) = times.first()?;
    let departure = has(&q, "leave depart start begin set");
    let finish = has(&q, "finish end reach arrive return done over complete back");
    if !repeat && span > 0 {
        // Starting an already timed event is not the departure for another event.
        if departure
            && (!has(&q, "leave depart set") || has(&q, "start begin") || has(&w, "lasts duration"))
        {
            return None;
        }
        if has(&q, "arrive arrives reach reaches")
            && has(&w, "walk walking drive driving ride riding")
            && has(&w, "train ferry flight bus shuttle")
        {
            return None;
        }
    }
    let t = if repeat {
        if buffer != 0 || w.iter().filter(|&&s| s == "every").count() != 1 {
            return None;
        }
        match (times.as_slice(), rank) {
            ([_], Some(n)) if !has(&q, "after next") => start + (n - 1) * span,
            ([_], None) if has(&q, "next again") => start + span,
            ([_, (threshold, e, p)], None | Some(1))
                if *e == explicit
                    && *threshold >= start
                    && (has(&q, "after") || (*threshold - start) % span != 0)
                    && has(&q, "next first")
                    && (has(&w[pos + 1..*p], "after arrive reach get") || has(&q, "after")) =>
            {
                start + ((*threshold - start) / span + 1) * span
            }
            _ => return None,
        }
    } else {
        if times.len() != 1
            || rank.is_some()
            || has(&w, "every each")
            || (departure && finish)
            || (buffer == 0 && span == 0)
        {
            return None;
        }
        if span > 0 && buffer < 0 && !departure && has(&w, "early ahead") {
            return None;
        }
        if span>0 && !has(&w,"take takes lasts duration for later after travel drive walk ride journey trip commute need needs long") {return None}
        if departure && span > 0 {
            if !has(&w,"by arrive reach starts begins appointment departure flight train meeting ends deadline") || has(&w,"later after"){return None}
            start + buffer - span
        } else {
            if span > 0
                && (has(&w, "by")
                    || (!finish && !has(&q, "later after be ready ends finishes arrives"))
                    || (offset < pos && !has(&w, "starts begins leaves at")))
            {
                return None;
            }
            if buffer != 0
                && !departure
                && !finish
                && !has(
                    &q,
                    "actual actually now delayed ready arrives leaves starts ends there due be",
                )
            {
                return None;
            }
            start + span + buffer
        }
    };
    if !(0..1440).contains(&t) {
        return None;
    }
    Some(if twelve || (explicit && !military) {
        format!(
            "{}:{:02} {}",
            (t / 60 + 11) % 12 + 1,
            t % 60,
            if t < 720 { "AM" } else { "PM" }
        )
    } else {
        format!("{:02}:{:02}", t / 60, t % 60)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn schedules() {
        for (p,a) in [

("Practice starts at 11:45 AM. It lasts 1 hour and 5 minutes. When does it end?","12:50 PM"),
("My appointment starts at 14:30. The drive takes 35 minutes. I must arrive 10 minutes early. When should I leave?","13:45"),
("The first shuttle leaves at 06:10. It runs every 25 minutes. When is the fourth shuttle?","07:25"),
("Trains run every 20 minutes from 7 AM. I arrive at 7:42 AM. When is the next train?","8:00 AM"),
("The bus is due at 12 AM. It is 15 minutes late. When will it arrive?","12:15 AM"),
] {
assert_eq!(resolve(p).as_deref(),Some(a),"{}",p)}
    }
    #[test]
    fn refuse() {
        for p in [
            "It starts at 13 PM. It lasts 20 minutes. When does it end?",
            "It starts at 23:55. It lasts 20 minutes. When does it end?",
            "I leave at 09:15 or 09:30. Travel takes 20 minutes. When do I arrive?",
            "It starts at 10:00. It lasts about 25 minutes. When does it end?",
            "Buses run every 10 minutes from 08:00. When is the next bus after 9 AM?",
        ] {
            assert_eq!(resolve(p), None, "{}", p)
        }
    }
}

#[test]
fn unrelated_durations_do_not_answer() {
    for q in ["The meeting starts at 09:00 and lasts 30 minutes. When does it start?","The train leaves at 09:00. The walk to the station takes 15 minutes. When does the train arrive?"]{assert_eq!(resolve(q),None)}
}
