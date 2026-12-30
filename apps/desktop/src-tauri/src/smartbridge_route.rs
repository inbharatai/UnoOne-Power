#![allow(dead_code)]
//! Pure inference policy. Does not grant tools, acquire credentials, or admit models.
use crate::smartbridge_store::{Mode, Permission};

// Quoted examples are content, not routing or output-budget instructions.
fn without_quoted_content(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut output = String::with_capacity(text.len());
    let mut closing = None;
    for (index, ch) in chars.iter().copied().enumerate() {
        let previous = index.checked_sub(1).and_then(|i| chars.get(i)).copied();
        let next = chars.get(index + 1).copied();
        let apostrophe = ch == '\''
            && previous.is_some_and(char::is_alphanumeric)
            && next.is_some_and(char::is_alphanumeric);
        if apostrophe {
            output.push(ch);
            continue;
        }
        if let Some(end) = closing {
            if ch == end {
                closing = None;
            }
            output.push(if ch == '\n' { '\n' } else { ' ' });
            continue;
        }
        let end = match ch {
            '\"' | '`' | '\'' => Some(ch),
            '“' => Some('”'),
            '‘' => Some('’'),
            _ => None,
        };
        if let Some(end) = end {
            closing = Some(end);
            output.push(' ');
        } else {
            output.push(ch);
        }
    }
    output
}

fn request_tokens(text: &str) -> Vec<&str> {
    let mut words: Vec<_> = text
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    const PREFIXES: &[&[&str]] = &[
        &["could", "you", "please"],
        &["would", "you", "please"],
        &["can", "you", "please"],
        &["i", "need", "you", "to"],
        &["i", "want", "you", "to"],
        &["please", "help", "me", "to"],
        &["please", "help", "me"],
        &["could", "you"],
        &["would", "you"],
        &["can", "you"],
        &["help", "me", "to"],
        &["help", "me"],
        &["please"],
    ];
    loop {
        if words.starts_with(&["new", "task", "not", "a", "retry"]) {
            words.drain(..5);
        } else if words.starts_with(&["new", "task"]) {
            words.drain(..2);
        } else if let Some(prefix) = PREFIXES.iter().find(|prefix| words.starts_with(prefix)) {
            words.drain(..prefix.len());
        } else {
            break;
        }
    }
    words
}

fn begins_with_action(text: &str, actions: &[&str]) -> bool {
    request_tokens(text)
        .first()
        .is_some_and(|word| actions.contains(word))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Work {
    Brief,
    #[default]
    Standard,
    Extended,
    Tool,
    Vision,
}
impl Work {
    pub fn from_user(text: &str) -> Self {
        let lower = without_quoted_content(&text.trim().to_lowercase());
        if [
            "in one sentence",
            "short answer",
            "only the number",
            "one word",
            "yes or no",
        ]
        .iter()
        .any(|p| lower.contains(p))
        {
            Self::Brief
        } else if lower.len() > 4096
            || [
                "detailed",
                "comprehensive",
                "thorough",
                "in depth",
                "in detail",
                "step by step",
                "step-by-step",
                "deep dive",
                "à¦¬à¦¿à¦¶à§à¦²à§‡à¦·à¦£",
                "à¦¬à¦¿à¦¸à§à¦¤à§ƒà¦¤",
            ]
            .iter()
            .any(|p| lower.contains(p))
            || begins_with_action(
                &lower,
                &[
                    "compare",
                    "analyse",
                    "analyze",
                    "report",
                    "audit",
                    "implement",
                    "research",
                    "document",
                    "write",
                    "create",
                    "refactor",
                    "debug",
                    "compile",
                    "build",
                    "design",
                    "prepare",
                    "review",
                    "test",
                    "fix",
                    "generate",
                ],
            )
        {
            Self::Extended
        } else {
            Self::Standard
        }
    }
    pub fn ceiling(self) -> u32 {
        match self {
            Self::Brief => 512,
            Self::Standard => 4096,
            Self::Extended => 8192,
            Self::Tool | Self::Vision => 2048,
        }
    }
}
#[derive(Default, Clone, Copy)]
pub struct Facts {
    pub granted: Option<u32>,
    pub prompt_tokens: Option<u32>,
    pub free_ram: Option<u64>,
    pub free_commit: Option<u64>,
    pub verified_shortfall: bool,
}
#[derive(Debug, PartialEq, Eq, Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    Local,
    AskFirst,
    Approved,
    Blocked,
}
#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct Decision {
    pub route: Route,
    pub reason: &'static str,
    pub work: Work,
    pub output_ceiling: u32,
    pub granted: Option<u32>,
    pub measured_input: Option<u32>,
}
#[derive(Clone, Copy, Default)]
pub struct Grant {
    pub eligible: bool,
    pub exact_approval: bool,
    pub auto_scope: bool,
}
pub fn choose(work: Work, f: Facts, mode: Mode, permission: Permission, g: Grant) -> Decision {
    let remaining = f
        .granted
        .zip(f.prompt_tokens)
        .map(|(a, b)| a.saturating_sub(b));
    let want = work.ceiling();
    let short = remaining.is_some_and(|n| n < want.min(1024));
    // Desktop may know the granted context before it has tokenizer data.
    // It is a hard upper bound, not evidence of an exact prompt measurement.
    let local_cap = remaining.or(f.granted).unwrap_or(want).min(want);
    let reason = if f.verified_shortfall {
        "verified capability deficit"
    } else if short {
        "context reserve shortfall"
    } else {
        "local route adequate"
    };
    // Hybrid always attempts Local first. Only a verified capability deficit
    // or a measured context shortfall may pre-route to Cloud; low memory or a
    // difficult-sounding prompt is not a handoff reason.
    let needs_remote = mode == Mode::Cloud || mode == Mode::Hybrid && (f.verified_shortfall || short);
    let mut out = Decision {
        work,
        output_ceiling: local_cap,
        granted: f.granted,
        measured_input: f.prompt_tokens,
        route: Route::Local,
        reason,
    };
    if needs_remote && g.eligible && !matches!(work, Work::Tool | Work::Vision) {
        out.route = if g.exact_approval || permission == Permission::Auto && g.auto_scope {
            Route::Approved
        } else {
            Route::AskFirst
        };
        // Only the exact offer can set remote output. Gateway fills this before reporting.
        out.output_ceiling = 0;
        if mode == Mode::Cloud {
            out.reason = "explicit cloud route"
        }
    } else if mode == Mode::Cloud
        || local_cap < 64
        || f.verified_shortfall
        || (mode == Mode::Hybrid && short && !matches!(work, Work::Tool | Work::Vision))
    {
        out.route = Route::Blocked;
        out.reason = "no eligible provider for required capability or context";
    } else if needs_remote {
        out.reason = "cloud ineligible; managed local route only";
    }
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unmeasured_input_never_invents_a_deficit_or_exceeds_the_grant() {
        let grant = Grant {
            eligible: true,
            exact_approval: true,
            auto_scope: true,
        };
        for mode in [Mode::Local, Mode::Hybrid] {
            for cap in [0, 63, 64, 511, 1024, 2048, 8192, u32::MAX] {
                let facts = Facts {
                    granted: Some(cap),
                    ..Default::default()
                };
                let d = choose(Work::Extended, facts, mode, Permission::Auto, grant);
                assert_eq!(d.measured_input, None);
                assert_eq!(d.output_ceiling, cap.min(8192));
                assert_eq!(
                    d.route,
                    if cap < 64 {
                        Route::Blocked
                    } else {
                        Route::Local
                    }
                );
            }
        }
        let f = Facts {
            granted: Some(2048),
            prompt_tokens: Some(1024),
            ..Default::default()
        };
        assert_eq!(
            choose(Work::Extended, f, Mode::Hybrid, Permission::Auto, grant).route,
            Route::Local
        );
        let short = Facts {
            prompt_tokens: Some(1025),
            ..f
        };
        assert_eq!(
            choose(Work::Extended, short, Mode::Hybrid, Permission::Auto, grant).route,
            Route::Approved
        );
        assert_eq!(
            choose(Work::Extended, short, Mode::Local, Permission::Auto, grant).output_ceiling,
            1023
        );
    }
    #[test]
    fn stage_fit_is_not_an_opening_word_or_a_tool_grant() {
        let eligible = Grant {
            eligible: true,
            ..Default::default()
        };
        let adequate = Facts {
            granted: Some(16384),
            free_ram: Some(2566242959),
            ..Default::default()
        };
        for wording in [
            "Design a website",
            "For Monday, I need a landing page",
            "Can I get a one-page site?",
            "Synthetic Hybrid workflow test. Design a website.",
            "For the fair: prepare a bilingual landing page.",
        ] {
            let work = Work::from_user(wording);
            let route =
                |mode, facts, grant| choose(work, facts, mode, Permission::AskFirst, grant).route;
            assert_eq!(route(Mode::Local, adequate, eligible), Route::Local);
            assert_eq!(route(Mode::Hybrid, adequate, eligible), Route::Local);
            assert_eq!(route(Mode::Cloud, adequate, eligible), Route::AskFirst);
            for gap in [
                Facts {
                    verified_shortfall: true,
                    ..adequate
                },
                Facts {
                    prompt_tokens: Some(16200),
                    ..adequate
                },
            ] {
                assert_eq!(route(Mode::Hybrid, gap, eligible), Route::AskFirst);
                assert_eq!(route(Mode::Hybrid, gap, Grant::default()), Route::Blocked);
            }
        }
        for work in [Work::Tool, Work::Vision] {
            assert_eq!(
                choose(work, adequate, Mode::Cloud, Permission::AskFirst, eligible).route,
                Route::Blocked
            );
            assert_eq!(
                choose(work, adequate, Mode::Local, Permission::AskFirst, eligible).route,
                Route::Local
            );
        }
    }
    #[test]
    fn policies() {
        let f = Facts {
            granted: Some(4096),
            prompt_tokens: Some(3600),
            ..Default::default()
        };
        let auto = Grant {
            eligible: true,
            auto_scope: true,
            exact_approval: false,
        };
        for m in [Mode::Local, Mode::Cloud, Mode::Hybrid] {
            for p in [Permission::AskFirst, Permission::Auto] {
                for w in [
                    Work::Brief,
                    Work::Standard,
                    Work::Extended,
                    Work::Tool,
                    Work::Vision,
                ] {
                    for g in [Grant::default(), auto] {
                        let d = choose(w, f, m, p, g);
                        if m == Mode::Local {
                            assert_eq!(d.route, Route::Local);
                            assert_eq!(d.output_ceiling, 496)
                        }
                        if m == Mode::Cloud {
                            assert_ne!(d.route, Route::Local)
                        }
                        if !g.eligible || matches!(w, Work::Tool | Work::Vision) {
                            assert!(!matches!(d.route, Route::Approved | Route::AskFirst))
                        }
                        if p == Permission::AskFirst {
                            assert_ne!(d.route, Route::Approved)
                        }
                    }
                }
            }
        }
        assert_eq!(
            choose(Work::Extended, f, Mode::Hybrid, Permission::AskFirst, auto).route,
            Route::AskFirst
        );
        assert_eq!(
            choose(Work::Extended, f, Mode::Hybrid, Permission::Auto, auto).route,
            Route::Approved
        );
        assert_eq!(
            choose(
                Work::Extended,
                Facts::default(),
                Mode::Hybrid,
                Permission::Auto,
                auto
            )
            .route,
            Route::Local
        );
        assert_eq!(
            choose(
                Work::Standard,
                Facts {
                    prompt_tokens: Some(4097),
                    ..f
                },
                Mode::Local,
                Permission::Auto,
                auto
            )
            .route,
            Route::Blocked
        );
        assert_eq!(
            choose(
                Work::Extended,
                f,
                Mode::Hybrid,
                Permission::Auto,
                Grant {
                    auto_scope: false,
                    ..auto
                }
            )
            .route,
            Route::AskFirst
        );
    }
    #[test]
    fn no_new_plan_for_split_retry_or_tool_veto() {
        for raw in [
            "Re-try coding",
            "re–attempt research",
            "no\ntools: browse",
            "without   tools: research",
            "Please research current sources, without\n tools",
        ] {
            assert_eq!(Workflow::classify(raw), None, "{raw}");
        }
        for raw in [
            "What does HTTP mean?",
            "What does the word compare mean?",
            "What does research mean?",
        ] {
            assert_eq!(Workflow::classify(raw), None, "incidental keyword: {raw}");
        }
        assert_eq!(
            Workflow::classify("New task, not a retry: research current fusion energy results."),
            Some(Workflow::Research)
        );
        assert_eq!(
            Workflow::classify("Review the previous report"),
            Some(Workflow::Document)
        );
    }

    #[test]
    fn fresh_website_builds_are_eligible_for_hybrid_planning() {
        for raw in [
            "design a website with world class design and basic videos about ai",
            "hands off task to cloud and ask it design a website on study abroad",
            "Create a responsive landing page for a fictional school",
            "Redesign the website with accessible navigation",
        ] {
            assert_eq!(Workflow::classify(raw), Some(Workflow::Coding), "{raw}");
        }
        for raw in [
            "Design a website locally only",
            "Design a website without cloud",
            "What does design a website mean?",
            "Retry: design a website",
            "Design the attached file as a website [attached file: private.txt]",
        ] {
            assert_eq!(Workflow::classify(raw), None, "{raw}");
        }
    }

    #[test]
    fn work_budget_uses_instruction_intent_and_ignores_quoted_examples() {
        assert_eq!(
            Work::from_user("What does the word compare mean?"),
            Work::Standard
        );
        assert_eq!(
            Work::from_user("Explain the phrase 'short answer' in depth."),
            Work::Extended
        );
        assert_eq!(
            Work::from_user("Please compare these two models."),
            Work::Extended
        );
        assert_eq!(
            Work::from_user("Answer in one sentence: what is KV cache?"),
            Work::Brief
        );
    }

    #[test]
    fn memory_and_prompt() {
        let g = Grant {
            eligible: true,
            auto_scope: true,
            ..Default::default()
        };
        let f = Facts {
            free_commit: Some(50_000_000),
            ..Default::default()
        };
        // Low memory alone is not a verified capability/context limit:
        // Hybrid must attempt Local first.
        assert_eq!(
            choose(
                Work::from_user("a detailed report"),
                f,
                Mode::Hybrid,
                Permission::Auto,
                g
            )
            .route,
            Route::Local
        );
        assert_eq!(
            choose(
                Work::from_user("one word please"),
                f,
                Mode::Hybrid,
                Permission::Auto,
                g
            )
            .route,
            Route::Local
        );
        assert_eq!(
            choose(
                Work::from_user("a detailed report"),
                f,
                Mode::Local,
                Permission::Auto,
                g
            )
            .route,
            Route::Local
        );
    }
}

/// A hint for a host-qualified new agent turn, never evidence of tool access.
/// Do not classify the assembled prompt: local memory can contain these words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Workflow {
    Browser,
    Research,
    Coding,
    Document,
    Desktop,
}
impl Workflow {
    pub(crate) fn classify(raw: &str) -> Option<Self> {
        if raw.len() > 4096 || raw.contains('\0') || crate::smartbridge_store::prohibits_remote(raw)
        {
            return None;
        }
        let lower = raw.to_lowercase();
        let text = without_quoted_content(&lower);
        if [
            "[attached file:",
            "local only",
            "local-only",
            "offline",
            "no cloud",
            "without cloud",
            "do not send",
            "don't send",
            "no tools",
            "without tools",
        ]
        .iter()
        .any(|s| text.contains(s))
        {
            return None;
        }
        let words = request_tokens(&text);
        if words
            .windows(2)
            .any(|pair| matches!(pair, ["no", "tools"] | ["without", "tools"]))
        {
            return None;
        }
        let marker_is_negated = |index: usize| {
            index > 0 && words[index - 1] == "not"
                || index > 1 && words[index - 2] == "not" && words[index - 1] == "a"
        };
        let retry = words.iter().enumerate().any(|(index, word)| {
            matches!(
                *word,
                "resume" | "continue" | "retry" | "again" | "replay" | "reattempt"
            ) && !marker_is_negated(index)
        }) || words
            .windows(2)
            .any(|pair| matches!(pair, ["re", "try"] | ["re", "attempt"] | ["re", "play"]));
        if retry {
            return None;
        }
        let first = words.first().copied().unwrap_or("");
        let has = |items: &[&str]| words.iter().any(|w| items.contains(w));
        let research_action = matches!(first, "research" | "investigate" | "source" | "cite")
            || first == "search" && has(&["sources", "citations", "studies", "papers"]);
        let browser_action = matches!(first, "browse" | "navigate" | "visit")
            || matches!(first, "open" | "search" | "find" | "check" | "use")
                && has(&[
                    "browser", "web", "webpage", "website", "url", "http", "https", "weather",
                    "news", "online",
                ]);
        let website_build = (matches!(
            first,
            "design" | "create" | "build" | "redesign" | "revise" | "update"
        ) || words
            .windows(2)
            .any(|pair| matches!(pair, ["hand", "off"] | ["hands", "off"])))
            && has(&["website", "site", "webpage", "landing", "html"]);
        if research_action {
            Some(Self::Research)
        } else if browser_action {
            Some(Self::Browser)
        } else if website_build
            || matches!(
                first,
                "code" | "implement" | "refactor" | "debug" | "compile" | "build"
            )
            || matches!(first, "fix" | "test" | "run")
                && has(&["code", "coding", "repository", "rust", "python", "project"])
        {
            Some(Self::Coding)
        } else if matches!(
            first,
            "document" | "write" | "create" | "edit" | "revise" | "draft" | "generate" | "review"
        ) && has(&[
            "document",
            "docx",
            "pdf",
            "spreadsheet",
            "xlsx",
            "report",
            "presentation",
            "pptx",
            "essay",
            "file",
        ]) {
            Some(Self::Document)
        } else if matches!(
            first,
            "open" | "close" | "launch" | "click" | "type" | "use" | "control"
        ) && has(&[
            "desktop",
            "window",
            "application",
            "calculator",
            "notepad",
            "app",
        ]) {
            Some(Self::Desktop)
        } else {
            None
        }
    }
}

/// Only the text adapters can participate in the paid pool. Planning is a
/// bounded text advisory, never permission to send a tool schema or execute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lane {
    Direct,
    Advisory,
    StepReasoning,
}

/// Optional build-time *restriction*, independent of the price catalog. No
/// row can add an endpoint, model, grant or price. When supplied, every pair
/// must be explicitly listed. Limits apply to actual UTF-8 user-message bytes
/// (including the advisory wrapper), not a guessed provider token count.
/// provider|model|direct/advisory/both/step|max_message_bytes|max_output_tokens
pub(crate) fn fits_profile(
    rows: Option<&str>,
    provider: crate::smartbridge_store::Provider,
    model: &str,
    lane: Lane,
    bytes: usize,
    output: u32,
) -> bool {
    fits_profile_for(rows, provider, model, lane, bytes, output, false)
}

fn fits_profile_for(
    rows: Option<&str>,
    provider: crate::smartbridge_store::Provider,
    model: &str,
    lane: Lane,
    bytes: usize,
    output: u32,
    byok_direct: bool,
) -> bool {
    use crate::smartbridge_transport::{CLOUD_INPUT, CLOUD_TOKENS};
    // Only the current direct BYOK lane may use a profile above the legacy
    // output envelope. The profile is still a restriction, not a capability grant.
    let wide_byok = byok_direct && lane == Lane::Direct;
    if provider.is_local()
        || !(1..=CLOUD_INPUT).contains(&bytes)
        || output == 0
        || (!wide_byok && output > CLOUD_TOKENS)
        || (lane != Lane::Direct && (bytes > 32768 || output > 4096))
    {
        return false;
    }
    // No table preserves only the old wire envelope, never expanded capability.
    let Some(rows) = rows else {
        return lane != Lane::StepReasoning && bytes <= 32768 && output <= 4096;
    };
    if rows.len() > 16384 {
        return false;
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut eligible = false;
    for row in rows
        .split([';', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let fields: Vec<_> = row.split('|').collect();
        let [p, m, kind, input, cap] = fields.as_slice() else {
            return false;
        };
        if !input.bytes().chain(cap.bytes()).all(|b| b.is_ascii_digit()) {
            return false;
        }
        let (Ok(input), Ok(cap)) = (input.parse::<usize>(), cap.parse::<u32>()) else {
            return false;
        };
        if !matches!(
            *p,
            "groq" | "openrouter" | "mistral" | "ollama_cloud" | "sarvam"
        ) || !crate::smartbridge_transport::model_id(m)
            || !matches!(*kind, "direct" | "advisory" | "both" | "step")
            || !(1..=CLOUD_INPUT).contains(&input)
            || cap == 0
            || (cap > CLOUD_TOKENS && !(wide_byok && matches!(*kind, "direct" | "both")))
            || !seen.insert((*p, *m))
            || seen.len() > 16
        {
            return false;
        }
        if *p == provider.id() && *m == model {
            eligible = bytes <= input
                && output <= cap
                && matches!(
                    (*kind, lane),
                    ("step", Lane::StepReasoning)
                        | ("both", Lane::Direct | Lane::Advisory)
                        | ("direct", Lane::Direct)
                        | ("advisory", Lane::Advisory)
                );
        }
    }
    eligible
}

// Zero is an internal encoding for an OMITTED output parameter on the
// provider-managed direct lane only. Never send max_tokens: 0. If a build
// profile narrows this pair, derive its explicit maximum, never a local one.
pub(crate) fn byok_default(
    rows: Option<&str>,
    p: crate::smartbridge_store::Provider,
    model: &str,
) -> Option<u32> {
    let Some(table) = rows else {
        return p.chat_cloud().then_some(0);
    };
    let cap = table.split([';', '\n']).map(str::trim).find_map(|row| {
        let mut f = row.split('|');
        if f.next()? != p.id() || f.next()? != model {
            return None;
        }
        f.nth(2)?.parse::<u32>().ok()
    })?;
    fits_byok(rows, p, model, 1, cap).then_some(cap)
}
pub(crate) fn fits_byok(
    rows: Option<&str>,
    p: crate::smartbridge_store::Provider,
    model: &str,
    bytes: usize,
    output: u32,
) -> bool {
    p.chat_cloud()
        && crate::smartbridge_transport::model_id(model)
        && (1..=crate::smartbridge_transport::CLOUD_INPUT).contains(&bytes)
        && if rows.is_some() {
            fits_profile_for(rows, p, model, Lane::Direct, bytes, output, true)
        } else {
            true
        }
}
// Historical priced/test policy only. Not used for live BYOK authorization.
// Missing profiles may not increase even the smaller legacy manual or brief limits.
pub(crate) fn fits_direct(
    rows: Option<&str>,
    provider: crate::smartbridge_store::Provider,
    model: &str,
    bytes: usize,
    output: u32,
    manual_input: Option<u32>,
    brief: bool,
) -> bool {
    if rows.is_none()
        && ((brief && output > 512)
            || manual_input.is_some_and(|n| n > 4096 || bytes > 16384 || output > 1024))
    {
        return false;
    }
    fits_profile(rows, provider, model, Lane::Direct, bytes, output)
}

#[cfg(test)]
mod capabilities {
    use super::*;
    use crate::smartbridge_store::Provider::*;

    #[test]
    fn quota_free_byok_profiles_are_restrictions_not_provider_claims() {
        assert_eq!(byok_default(None, Openrouter, "fixture"), Some(0));
        assert!(fits_byok(None, Openrouter, "fixture", 100000, 50000));
        assert!(!fits_byok(None, Ollama, "fixture", 42, 0));
        let row = Some("openrouter|fixture|direct|64000|1500");
        assert_eq!(byok_default(row, Openrouter, "fixture"), Some(1500));
        assert!(!fits_byok(row, Openrouter, "fixture", 12, 0));
        assert!(!fits_byok(row, Openrouter, "fixture", 64001, 20));
        assert!(!fits_byok(row, Openrouter, "fixture", 12, 1501));
        assert_eq!(byok_default(row, Sarvam, "fixture"), None);
    }
    #[test]
    fn byok_direct_profile_can_restrict_outputs_above_legacy_ceiling() {
        for (provider, id) in [
            (Openrouter, "openrouter"),
            (Sarvam, "sarvam"),
            (OllamaCloud, "ollama_cloud"),
        ] {
            for kind in ["direct", "both"] {
                let row = format!("{id}|fixture|{kind}|64000|50000");
                let rows = Some(row.as_str());
                assert_eq!(byok_default(rows, provider, "fixture"), Some(50_000));
                assert!(fits_byok(rows, provider, "fixture", 64_000, 32_769));
                assert!(fits_byok(rows, provider, "fixture", 64_000, 50_000));
                assert!(!fits_byok(rows, provider, "fixture", 1, 0));
                assert!(!fits_byok(rows, provider, "fixture", 64_001, 50_000));
                assert!(!fits_byok(rows, provider, "fixture", 1, 50_001));
                assert!(!fits_direct(
                    rows, provider, "fixture", 1, 32_769, None, false
                ));
                assert!(!fits_profile(
                    rows,
                    provider,
                    "fixture",
                    Lane::Advisory,
                    1,
                    192
                ));
            }
        }
    }

    #[test]
    fn byok_wide_profile_still_validates_the_whole_table() {
        let wide = "openrouter|fixture|direct|64000|50000";
        for invalid in [
            "bad",
            "openrouter|fixture|direct|1|1",
            "unknown|other|direct|1|1",
            "sarvam|other|advisory|1|32769",
            "sarvam|other|direct|1|4294967296",
        ] {
            let rows = format!("{wide};{invalid}");
            assert_eq!(byok_default(Some(&rows), Openrouter, "fixture"), None);
        }
        assert_eq!(byok_default(None, Openrouter, "fixture"), Some(0));
        assert!(fits_byok(None, Openrouter, "fixture", 1, 0));
        assert!(!fits_byok(Some(wide), Openrouter, "fixture", 1, 0));
        assert!(!fits_byok(Some(wide), Sarvam, "fixture", 1, 100));
        assert!(!fits_byok(Some(wide), Openrouter, "other", 1, 100));
    }

    #[test]
    fn configured_profiles_cover_cloud_provider_ids() {
        let providers = [
            (Openrouter, "openrouter"),
            (Mistral, "mistral"),
            (Sarvam, "sarvam"),
            (Groq, "groq"),
            (OllamaCloud, "ollama_cloud"),
        ];
        let rows = providers
            .iter()
            .map(|(_, id)| format!("{id}|same|both|16|512"))
            .collect::<Vec<_>>()
            .join(";\n");
        for (provider, id) in providers {
            assert_eq!(provider.id(), id);
            let fits =
                |m, lane, bytes, out| fits_profile(Some(&rows), provider, m, lane, bytes, out);
            assert!(fits("same", Lane::Direct, 16, 512), "{id}");
            assert!(fits("same", Lane::Advisory, 16, 512), "{id}");
            assert!(!fits("Same", Lane::Direct, 16, 512), "{id}");
            assert!(!fits("same", Lane::Direct, 17, 512), "{id}");
            assert!(!fits("same", Lane::Direct, 16, 513), "{id}");
            for (kind, allowed, denied) in [
                ("direct", Lane::Direct, Lane::Advisory),
                ("advisory", Lane::Advisory, Lane::Direct),
            ] {
                let row = format!("{id}|same|{kind}|16|512");
                assert!(fits_profile(Some(&row), provider, "same", allowed, 16, 512));
                assert!(!fits_profile(Some(&row), provider, "same", denied, 16, 512));
            }
        }
    }

    #[test]
    fn unsupported_provider_rows_invalidate_the_entire_caps_configuration() {
        let valid = "openrouter|same|both|16|512";
        for id in [
            "unknown",
            "OpenAI",
            "openrouter.ai",
            "ollama",
            "ollama-local",
            "lmstudio",
            "lmstudio-local",
        ] {
            let invalid = format!("{id}|same|both|16|512");
            for rows in [format!("{valid};{invalid}"), format!("{invalid};{valid}")] {
                assert!(
                    !fits_profile(Some(&rows), Openrouter, "same", Lane::Direct, 16, 512),
                    "unsupported row must deny even a matching cloud profile: {id}"
                );
            }
        }
        for provider in [Ollama, Lmstudio] {
            let row = format!("{}|same|both|16|512", provider.id());
            assert!(!fits_profile(
                Some(&row),
                provider,
                "same",
                Lane::Direct,
                16,
                512
            ));
        }
    }

    #[test]
    fn expanded_provider_profiles_preserve_strict_validation_and_row_limit() {
        let valid = "mistral|same|both|32768|4096";
        assert!(fits_profile(
            Some(valid),
            Mistral,
            "same",
            Lane::Direct,
            32768,
            4096
        ));
        for invalid in [
            "mistral|same|both|16",
            "mistral|same|both|16|512|extra",
            "mistral|bad model|both|16|512",
            "mistral|other|unsupported|16|512",
            "mistral|other|both|NaN|512",
            "mistral|other|both|16|NaN",
            "mistral|other|both|0|512",
            "mistral|other|both|131073|512",
            "mistral|other|both|16|0",
            "mistral|other|both|16|32769",
            "mistral|same|direct|16|512",
        ] {
            let rows = format!("{valid};{invalid}");
            assert!(
                !fits_profile(Some(&rows), Mistral, "same", Lane::Direct, 16, 512),
                "{invalid}"
            );
        }
        for (bytes, output) in [(0, 512), (16, 0), (16, 4097)] {
            assert!(!fits_profile(
                Some(valid),
                Mistral,
                "same",
                Lane::Direct,
                bytes,
                output
            ));
        }
        let rows = (0..16)
            .map(|i| format!("mistral|model-{i}|both|16|512"))
            .collect::<Vec<_>>()
            .join(";");
        assert!(fits_profile(
            Some(&rows),
            Mistral,
            "model-0",
            Lane::Direct,
            16,
            512
        ));
        let too_many = format!("{rows};mistral|model-16|both|16|512");
        assert!(!fits_profile(
            Some(&too_many),
            Mistral,
            "model-0",
            Lane::Direct,
            16,
            512
        ));
    }

    #[test]
    fn unverified_expansion_is_not_an_offer() {
        let fits = |rows, bytes, out, manual, brief| {
            fits_direct(rows, Openrouter, "wide", bytes, out, manual, brief)
        };
        assert!(fits(None, 32768, 4096, None, false));
        assert!(fits(None, 16384, 1024, Some(4096), false));
        assert!(fits(None, 64, 512, None, true));
        for (bytes, out, manual, brief) in [
            (32769, 1, None, false),
            (1, 4097, None, false),
            (1, 513, None, true),
            (16385, 1, Some(1), false),
            (1, 1025, Some(1), false),
            (1, 1, Some(4097), false),
        ] {
            assert!(!fits(None, bytes, out, manual, brief));
        }
        for row in [
            "",
            "sarvam|wide|direct|50000|12000",
            "openrouter|Wide|direct|50000|12000",
            "openrouter|wide|advisory|50000|12000",
            "openrouter|wide|direct|50000|+12000",
            "openrouter|wide|direct|50000|12000;bad",
        ] {
            assert!(!fits(Some(row), 50000, 12000, None, false));
        }
        assert!(fits(
            Some("openrouter|wide|direct|50000|12000"),
            50000,
            12000,
            Some(20000),
            true
        ));
    }
    #[test]
    fn direct_profile_does_not_expand_local_or_advisory() {
        let rows = Some("openrouter|wide|both|50000|12000");
        assert!(fits_profile(
            rows,
            Openrouter,
            "wide",
            Lane::Direct,
            50000,
            12000
        ));
        assert!(!fits_profile(
            rows,
            Openrouter,
            "wide",
            Lane::Direct,
            50001,
            12000
        ));
        assert!(!fits_profile(
            rows,
            Openrouter,
            "wide",
            Lane::Direct,
            50000,
            12001
        ));
        assert!(!fits_profile(
            rows,
            Openrouter,
            "wide",
            Lane::Advisory,
            16,
            12000
        ));
        assert!(!fits_profile(
            None,
            Lmstudio,
            "wide",
            Lane::Direct,
            16,
            12000
        ));
        assert_eq!(Work::Standard.ceiling(), 4096);
    }
    #[test]
    fn profiles_only_narrow_exact_pairs_and_lanes() {
        let rows = "openrouter|same|direct|4|512;sarvam|same|advisory|16|192";
        let fits = |p, m, lane, bytes, out| fits_profile(Some(rows), p, m, lane, bytes, out);
        assert!(fits(Openrouter, "same", Lane::Direct, "🧵".len(), 512));
        assert!(!fits(Openrouter, "same", Lane::Direct, 5, 512));
        assert!(!fits(Openrouter, "same", Lane::Direct, 4, 513));
        assert!(!fits(Openrouter, "same", Lane::Advisory, 4, 192));
        assert!(fits(Sarvam, "same", Lane::Advisory, 16, 192));
        assert!(!fits(Sarvam, "same", Lane::Direct, 4, 192));
        assert!(!fits(Sarvam, "Same", Lane::Advisory, 4, 192));
        assert!(!fits_profile(None, Ollama, "same", Lane::Direct, 4, 192));
        for invalid in [
            "",
            "openrouter|same|both|4|0",
            "openrouter|same|both|4|512;bad",
            "openrouter|same|both|4|512;openrouter|same|direct|4|512",
        ] {
            assert!(!fits_profile(
                Some(invalid),
                Openrouter,
                "same",
                Lane::Direct,
                4,
                192
            ));
        }
    }
}
