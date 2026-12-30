//! Local civil-minute arithmetic; no implicit current time or calendar.
const DAY: i32 = 1440;
fn any(w: &[&str], set: &str) -> bool {
    set.split_whitespace().any(|x| w.contains(&x))
}
fn pair(w: &[&str], a: &str, b: &str) -> bool {
    w.windows(2).any(|x| x == [a, b])
}
fn read<'a>(s: &'a str) -> Option<(Vec<&'a str>, Vec<(usize, i32, bool)>, Vec<(usize, i32)>)> {
    let v: Vec<_> = s
        .split_whitespace()
        .map(|x| x.trim_matches(&['.', ',', '?', ';', ':', '!', '(', ')'][..]))
        .filter(|x| !x.is_empty())
        .collect();
    let (mut w, mut clocks, mut spans) = (vec![], vec![], vec![]);
    let mut i = 0;
    while i < v.len() {
        let x = v[i];
        i += 1;
        if matches!(x, "noon" | "midnight") {
            clocks.push((w.len(), if x == "noon" { 720 } else { 0 }, false));
            w.push("@");
            continue;
        }
        if !x.starts_with(|c: char| c.is_ascii_digit()) {
            if !any(&[x],"has passed been gotten got arrived reached departed began leaves buses shuttles starting beginning platform station takes lasts i we you he she they my our your it its a an the this that there is are was were be will do does did should must can have need needs want to for by in on at of and then from until till between now currently today tomorrow yesterday next day same overnight across past after before earlier later ago since elapsed left remaining remains more time clock current local what when how many much long duration minutes minute mins hours hour please give tell me answer reply return output only just number digits as format hh:mm h:mm am/pm twelve twentyfour with if plus minus add subtract starts start started begins begin ends end ended finishes finish finished take took lasting taking leave leaving depart departs departure arrive arrives arrival reach reaches get gets back go going travel traveling travelling trip journey ride drive walk commute bus train trains ferry shuttle tram metro flight stop home work school office airport meeting class movie event appointment show lesson break wait waiting waits every first runs run comes come catch board another delayed delay late early scheduled due ready here out set off total including extra") {return None}
            w.push(x);
            continue;
        }
        let k = x.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(x.len());
        let (n, suf) = x.split_at(k);
        let unit = if suf.is_empty() {
            v.get(i).copied().unwrap_or("")
        } else {
            suf
        };
        let mer = matches!(unit, "am" | "pm");
        if n.contains(':') || mer {
            let (h, m) = n.split_once(':').unwrap_or((n, "00"));
            if !m.bytes().all(|x| x.is_ascii_digit()) || h.len() > 2 || m.len() != 2 {
                return None;
            }
            let mut h = h.parse::<i32>().ok()?;
            let m = m.parse::<i32>().ok()?;
            if h > 23 || m >= 60 {
                return None;
            }
            if mer {
                if !(1..=12).contains(&h) {
                    return None;
                }
                h = h % 12 + if unit == "pm" { 12 } else { 0 };
                i += usize::from(suf.is_empty())
            } else if !suf.is_empty() {
                return None;
            }
            clocks.push((w.len(), h * 60 + m, mer));
            w.push("@");
        } else {
            let a = n.parse::<i32>().ok()?;
            let scale = match unit {
                "h" | "hr" | "hrs" | "hour" | "hours" => 60,
                "m" | "min" | "mins" | "minute" | "minutes" => 1,
                _ => return None,
            };
            let d = a.checked_mul(scale)?;
            if d > DAY {
                return None;
            }
            i += usize::from(suf.is_empty());
            spans.push((w.len(), d));
            w.push("#");
        }
    }
    Some((w, clocks, spans))
}
fn duration(w: &[&str], d: i32) -> Option<String> {
    if d < 0 || any(w, "twelve twentyfour am/pm") {
        return None;
    }
    let h = any(w, "hour hours");
    let m = any(w, "minute minutes mins");
    if any(w, "hh:mm h:mm") {
        if h != m {
            return None;
        }
        return Some(if w.contains(&"hh:mm") {
            format!("{:02}:{:02}", d / 60, d % 60)
        } else {
            format!("{}:{:02}", d / 60, d % 60)
        });
    }
    if m && !h {
        return Some(d.to_string());
    }
    if h && !m {
        return (d % 60 == 0).then(|| (d / 60).to_string());
    }
    if any(w, "digits number") {
        return None;
    }
    let mut parts = vec![];
    for (n, u) in [(d / 60, "hour"), (d % 60, "minute")] {
        if n > 0 || h || d == 0 && u == "minute" {
            parts.push(format!("{n} {u}{}", if n == 1 { "" } else { "s" }))
        }
    }
    Some(parts.join(" "))
}
fn clock(w: &[&str], t: i32) -> Option<String> {
    if any(w, "minutes mins hours number digits") || w.contains(&"same") && !(0..DAY).contains(&t) {
        return None;
    }
    let t = t.rem_euclid(DAY);
    let (h, m) = (t / 60, t % 60);
    Some(if any(w, "am/pm twelve") {
        if w.contains(&"twentyfour") {
            return None;
        }
        format!(
            "{}:{m:02} {}",
            (h + 11) % 12 + 1,
            if h < 12 { "AM" } else { "PM" }
        )
    } else if w.contains(&"h:mm") {
        format!("{h}:{m:02}")
    } else {
        format!("{h:02}:{m:02}")
    })
}

pub(crate) fn resolve(raw: &str) -> Option<String> {
    if raw.contains("::") || raw.len() > 768 || raw.matches('?').count() > 1 {
        return None;
    }
    let s = raw
        .to_ascii_lowercase()
        .replace("a.m.", "am")
        .replace("p.m.", "pm")
        .replace("it's", "it is")
        .replace("what's", "what is")
        .replace("24-hour", "twentyfour")
        .replace("12-hour", "twelve")
        .replace("-minute ", " minute ")
        .replace("-hour ", " hour ");
    let (w, c, d) = read(&s)?;
    let w = &w[..];
    if any(w,"including includes included excluding originally scheduled") || w.iter().filter(|&&v|v=="tomorrow").count()>1{return None}
    let &(p, a, mer) = c.first()?;
    let mut requests = w
        .iter()
        .enumerate()
        .filter(|(_, x)| matches!(**x, "what" | "how" | "when"));
    let q = requests.next().map(|x| x.0).unwrap_or(w.len());
    if requests.next().is_some() || c.len() > 2 || d.len() > 6 || any(w, "hh:mm") && any(w, "h:mm")
    {
        return None;
    }
    let ask = &w[q..];
    let elapsed =
        ask.first() == Some(&"how") || w.contains(&"duration") || any(w, "minutes mins hours");
    let back = any(ask, "leave depart departure start begin");
    let forward = any(ask, "arrive finish end reach");
    if c.len() == 2 {
        let (r, b, mer2) = c[1];
        if any(w, "same") && any(w, "overnight tomorrow yesterday next") {
            return None;
        }
        if pair(w, "between", "@") && b < a && !any(w, "overnight tomorrow next") {
            return None;
        }
        if mer != mer2 && a < 780 && b < 780 && a >= 60 && b >= 60 {
            return None;
        }
        let rollover = any(&w[p + 1..], "tomorrow overnight")
            || pair(&w[p + 1..], "next", "day")
            || w[..p].contains(&"yesterday");
        if any(w, "every") {
            let [(j, step)] = d.as_slice() else {
                return None;
            };
            if *j == 0
                || w[*j - 1] != "every"
                || *step == 0
                || !any(ask, "next wait waiting catch board")
                || any(w, "early late delayed")
            {
                return None;
            }
            let first = |k: usize| {
                any(
                    &w[k.saturating_sub(3)..k],
                    "starting first starts beginning from",
                )
            };
            let (base, now) = if first(r) && !first(p) {
                (b, a)
            } else if first(p) || p < *j && *j < r && any(&w[..p], "leaves departs runs") {
                (a, b)
            } else {
                return None;
            };
            if now < base && !rollover && base - now > 720 {
                return None;
            }
            let delta = now + if rollover { DAY } else { 0 } - base;
            if delta >= 0 && delta % step == 0 {
                return None;
            }
            let wait = if delta < 0 {
                -delta
            } else {
                (-delta).rem_euclid(*step)
            };
            return if elapsed {
                duration(w, wait)
            } else {
                clock(w, now + wait)
            };
        }
        if !elapsed || !d.is_empty() || any(w, "yesterday") && any(w, "tomorrow") {
            return None;
        }
        if any(w, "before after earlier later late early delayed") {
            return None;
        }
        let reverse = (any(&w[..p], "leaves departs departure")
            && any(&w[p + 1..r], "now currently arrived reached"))
            || pair(w, "since", "@") && any(&w[..r], "now currently")
            || any(&w[..p], "ends finishes arrives")
                && any(&w[p + 1..r], "starts begins leaves departs")
            || any(&w[..p], "until till") && any(&w[p + 1..r], "now currently");
        let delta = if reverse { a - b } else { b - a };
        if reverse && rollover || delta <= 0 && w.contains(&"same") || delta == 0 && !rollover {
            return None;
        }
        return duration(w, delta + if rollover || delta < 0 { DAY } else { 0 });
    }
    if elapsed || d.is_empty() || any(w, "every between until till since") || back && forward {
        return None;
    }
    if d.len() > 1 && !any(w, "and then plus including extra wait waiting") && !pair(w, "#", "#") {
        return None;
    }
    if pair(w, "@", "before") || pair(w, "@", "after") || pair(w, "@", "minus") && d[0].0 < p {
        return None;
    }
    let total: i32 = d.iter().map(|x| x.1).sum();
    if total > DAY {
        return None;
    }
    let negative = any(w, "before earlier ago minus subtract early");
    let positive = any(w, "after later plus add delayed late");
    if negative && positive {
        return None;
    }
    let start = any(w, "starts started begins began leaves departs starting");
    if back && start && !any(w, "before earlier delayed late") && !any(ask, "leave depart") {
        return None;
    }
    let end = any(w, "ends ended finishes finished arrives by due");
    let sign = if negative {
        -1
    } else if positive {
        1
    } else if back
        && (end || any(w, "arrive reach appointment meeting flight starts begins"))
        && (!start || any(ask, "leave depart") && any(w, "starts begins"))
    {
        -1
    } else if forward && (start || any(w, "leave depart from now")) && !end
        || pair(w, "in", "#") && any(w, "now will")
    {
        1
    } else {
        return None;
    };
    if q == w.len() && !any(w, "add subtract plus minus") {
        return None;
    }
    clock(w, a + sign * total)
}
#[cfg(test)]
mod checks {
    use super::resolve;
    #[test]
    fn examples() {
        for (s,out) in [
 ("What time is 25 minutes before midnight?","23:35"),
 ("It is 10:05 now. What time was it 35 minutes ago?","09:30"),
 ("I must arrive by 08:15. The trip takes 40 minutes. When should I leave?","07:35"),
 ("I leave at 23:40 and travel for 50 minutes. When will I arrive?","00:30"),
 ("How many minutes from 23:55 to 00:10?","15"),
 ("It is now 10:20. How many minutes have passed since 09:45?","35"),
 ("Buses run every 15 minutes starting at 08:00. I arrive at 08:38. How long do I wait?","7 minutes"),
 ("Trains run every 20 minutes from 23:10. It is 23:58. When is the next train?","00:10")]{assert_eq!(resolve(s).as_deref(),Some(out),"{s}")}
    }
    #[test]
    fn abstains() {
        for s in [
            "What time is 10 minutes after 25:00?",
            "When is the next train?",
            "What time is 5 minutes before or after noon?",
            "Buses run every 10 minutes starting at 09:00. It is 09:20. When is the next bus?",
            "How many minutes from 15:35 to 10:00 same day?",
        ] {
            assert_eq!(resolve(s), None, "{s}")
        }
    }
}

#[test] fn timing_direction_controls(){for s in ["The trip starts at 08:00 and takes 60 minutes including a 10 minute break. When will it end?","How many minutes from 08:00 tomorrow to 09:00 tomorrow?","The train arrives at 10:00 and is 15 minutes late. What was the scheduled arrival time?"]{assert!(resolve(s).is_none())}assert_eq!(resolve("It is 10:00 now. How many minutes have passed since 09:30?").as_deref(),Some("30"));}
