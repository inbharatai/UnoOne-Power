//! Pure ordering of measurements which have already passed SmartDeploy. No
//! filename, parameter count, vendor preference or authority to start a child.
use std::collections::BTreeSet;
#[derive(Clone, Debug)]
pub(crate) struct Sample {
    pub key: String,
    pub ram: u64,
    pub vram: u64,
    pub context: u32,
    pub tools: bool,
    pub qualified: bool,
    pub ttft_ms: Option<u64>,
    pub tokens: u64,
    pub elapsed_ms: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pair {
    pub fast: String,
    pub deep: String,
}
fn weight(r: &Sample) -> u128 {
    u128::from(r.ram) + u128::from(r.vram)
}
fn latency(r: &Sample) -> u128 {
    // Conservative first-response estimate. Smoke includes launch overhead on
    // some backends; do not treat a short smoke as measured p95 TTFT.
    let t = u128::from(r.tokens);
    let ms = u128::from(r.elapsed_ms);
    let first = r.ttft_ms.map(u128::from).unwrap_or(ms);
    first + (32 * ms).div_ceil(t)
}
pub(crate) fn rank(rows: &[Sample]) -> Option<Pair> {
    let mut seen = BTreeSet::new();
    let mut available = Vec::new();
    for r in rows {
        if r.key.len() != 64
            || !r.key.as_bytes().iter().all(u8::is_ascii_hexdigit)
            || r.ram == 0
            || r.context < 1024
            || r.tokens == 0
            || r.elapsed_ms == 0
            || r.ttft_ms == Some(0)
        {
            continue;
        }
        if !seen.insert(r.key.to_ascii_lowercase()) {
            return None;
        }
        available.push(r);
    }
    if available.len() < 2 {
        return None;
    }
    // Prefer known native tool channels. Choose the smallest live footprint
    // within 25% of the best estimated response time in this capability class.
    let tool = available.iter().any(|x| x.tools);
    let fastest = available
        .iter()
        .filter(|x| x.tools == tool)
        .map(|r| latency(r))
        .min()?;
    // Choose a feasible pair, not an isolated winner. A low-footprint
    // qualified candidate may be the only valid deep role. Keep the same
    // speed band and capability gates for every alternate fast choice.
    let mut short: Vec<_> = available
        .iter()
        .copied()
        .filter(|r| r.tools == tool && 4 * latency(r) <= 5 * fastest)
        .collect();
    short.sort_by_key(|r| (weight(r), latency(r), !r.qualified, &r.key));
    for fast in short {
        let deep = available
            .iter()
            .copied()
            .filter(|r| r.key != fast.key && (!fast.tools || r.tools))
            .filter(|r| r.qualified || (!fast.qualified && r.context >= fast.context))
            .min_by_key(|r| {
                (
                    !r.qualified,
                    !r.tools,
                    std::cmp::Reverse(r.context),
                    latency(r),
                    weight(r),
                    &r.key,
                )
            });
        if let Some(deep) = deep {
            return Some(Pair {
                fast: fast.key.clone(),
                deep: deep.key.clone(),
            });
        }
    }
    None
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Need {
    pub complex: bool,
    pub context: u32,
}
/// Admission hint only. A model cannot cause a switch via retrieved text.
pub(crate) fn classify(typed: &str, prior_bytes: usize) -> Need {
    let chars = typed.chars().count();
    let text = typed.to_lowercase();
    let terms: Vec<_> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let advanced = terms.iter().any(|w| {
        matches!(
            *w,
            "research"
                | "compare"
                | "debug"
                | "debugging"
                | "implement"
                | "refactor"
                | "investigate"
                | "analyze"
                | "analyse"
                | "synthesize"
                | "evaluate"
                | "architecture"
                | "programming"
                | "algorithm"
                | "proof"
                | "codebase"
                | "spreadsheet"
                | "benchmark"
                | "तुलना"
                | "বিশ্লেষণ"
        )
    });
    let code = typed.contains("```")
        || terms.iter().any(|t| {
            matches!(
                *t,
                "code" | "script" | "program" | "sql" | "python" | "typescript" | "rust"
            )
        }) && terms.iter().any(|t| {
            matches!(
                *t,
                "create" | "write" | "build" | "fix" | "test" | "review" | "optimize" | "explain"
            )
        });
    let compound = terms
        .iter()
        .filter(|t| matches!(**t, "then" | "afterwards" | "next" | "finally"))
        .count()
        >= 2;
    let heavy = advanced
        || code
        || compound
        || chars >= 600
        || typed.lines().count() > 12
        || text.contains("विश्लेषण")
        || text.contains("গৱেষণা")
        || text.contains("তুলনা");
    // Conservative UTF-8 estimate; actual artifact/window/token guards remain
    // authoritative. Bound inherited history; don't allocate context for a whole archive.
    let history = if chars < 120 && !heavy {
        0
    } else {
        prior_bytes.min(4096)
    };
    let room = typed
        .len()
        .saturating_add(history)
        .saturating_add(if heavy { 2048 } else { 768 });
    let need = u32::try_from(room).unwrap_or(u32::MAX);
    Need {
        complex: heavy || need > 2048,
        context: need.max(1024),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn sample(c: char, ms: u64, context: u32, ram: u64) -> Sample {
        Sample {
            key: c.to_string().repeat(64),
            ram,
            vram: 0,
            context,
            tools: true,
            qualified: false,
            ttft_ms: Some(ms),
            tokens: 32,
            elapsed_ms: 100,
        }
    }
    #[test]
    fn order_is_measurement_based() {
        let a = sample('a', 55, 4096, 701);
        let mut b = sample('b', 200, 8192, 902);
        let c = sample('c', 120, 32768, 1500);
        b.qualified = true;
        for seq in [
            [a.clone(), b.clone(), c.clone()],
            [c.clone(), b.clone(), a.clone()],
        ] {
            let r = rank(&seq).unwrap();
            assert_eq!(r.fast, a.key);
            assert_eq!(r.deep, b.key);
        }
    }
    #[test]
    fn admission_controls() {
        let a = sample('a', 20, 2048, 1);
        assert!(rank(&[a.clone(), a.clone()]).is_none());
        let mut b = sample('b', 400, 8192, 22);
        b.tools = false;
        assert!(rank(&[a.clone(), b.clone()]).is_none());
        b.tools = true;
        b.elapsed_ms = 0;
        assert!(rank(&[a, b]).is_none())
    }
    #[test]
    fn preserve_only_qualified_deep_role_in_speed_band() {
        let mut a = sample('a', 30, 8192, 1);
        a.qualified = true;
        let mut b = sample('b', 40, 4096, 2);
        for rows in [[a.clone(), b.clone()], [b.clone(), a.clone()]] {
            let pair = rank(&rows).unwrap();
            assert_eq!(pair.fast, b.key);
            assert_eq!(pair.deep, a.key);
        }
        b.ttft_ms = Some(200);
        assert!(rank(&[a, b]).is_none());
    }
    #[test]
    fn boot_context_must_cover_minimum_task() {
        let a = sample('a', 10, 1023, 1);
        let b = sample('b', 40, 4096, 2);
        assert!(rank(&[a, b]).is_none());
    }
    #[test]
    fn role_independent_of_engine() {
        for p in [
            "Write a Python script to sort files",
            "Research transit delays",
            "compare two plans",
            "দুটা পদ্ধতি তুলনা কৰা",
        ] {
            assert!(classify(p, 0).complex)
        }
        for p in [
            "What time is it?",
            "Open Notes",
            "Show my reminders",
            "hello",
        ] {
            assert!(!classify(p, 90000).complex)
        }
        assert!(classify(&"z".repeat(9000), 0).context > 9000);
    }
}
