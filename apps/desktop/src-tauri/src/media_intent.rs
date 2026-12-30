//! Route the original text once, before provider selection. Matching never
//! rewrites the submitted prompt, a path, a model name or an authorization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Intent {
    Other,
    Discuss,
    Clarify,
    Destination,
    Image,
    Video,
}

fn words(input: &str) -> Vec<String> {
    input
        .split(|c: char| !c.is_alphanumeric() && !('\u{0900}'..='\u{0963}').contains(&c))
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Only one adjacent swap in an allowlisted word. A near match is never
/// sufficient on its own to authorize a remote action.
pub(super) fn matches_word(word: &str, choices: &[&str]) -> bool {
    choices.iter().any(|&expected| {
        if word == expected {
            return true;
        }
        let a = word.as_bytes();
        let b = expected.as_bytes();
        if a.len() != b.len() || a.len() < 4 || !word.is_ascii() {
            return false;
        }
        let Some(i) = a.iter().zip(b).position(|(x, y)| x != y) else {
            return false;
        };
        i + 1 < a.len() && a[i] == b[i + 1] && a[i + 1] == b[i] && a[i + 2..] == b[i + 2..]
    })
}

// One missing/extra ASCII letter is useful when there is also an explicit
// media noun. Do not apply this rule to paths, consent, or free-form subjects.
pub(super) fn missing_or_extra(word: &str, choices: &[&str]) -> bool {
    choices.iter().any(|term| {
        if !word.is_ascii() || word.len().abs_diff(term.len()) != 1 || word.len() < 3 {
            return false;
        }
        let (a, b) = if word.len() > term.len() {
            (word, *term)
        } else {
            (*term, word)
        };
        let i = a
            .bytes()
            .zip(b.bytes())
            .position(|(x, y)| x != y)
            .unwrap_or(b.len());
        a[i + 1..] == b[i..]
    })
}

pub(crate) fn desktop_requested(input: &str) -> bool {
    let terms = words(input);
    terms.iter().enumerate().any(|(i, t)| {
        matches_word(t, &["desktop", "डेस्कटॉप"])
            && terms[i.saturating_sub(6)..(i + 5).min(terms.len())]
                .iter()
                .any(|w| {
                    matches_word(
                        w,
                        &["save", "store", "put", "download", "export", "सेव", "रखो"],
                    )
                })
    })
}

pub(crate) fn classify(input: &str) -> Intent {
    use Intent::*;
    let terms = words(input);
    let w: Vec<_> = terms.iter().map(String::as_str).collect();
    let has = |list: &[&str]| w.iter().any(|t| list.contains(t));
    let phrase = |q: &str| {
        let seq: Vec<_> = q.split_whitespace().collect();
        w.windows(seq.len()).any(|chunk| chunk == seq)
    };
    let verb = |t: &str| {
        matches_word(
            t,
            &[
                "draw",
                "sketch",
                "paint",
                "illustrate",
                "generate",
                "create",
                "make",
                "render",
                "produce",
                "design",
                "banao",
                "bnao",
                "banaao",
                "बनाओ",
                "बनाइए",
                "खींचो",
            ],
        )
    };
    let picture = |t: &str| {
        matches!(t, "pic" | "pics") || matches_word(
            t,
            &[
                "image",
                "images",
                "picture",
                "pictures",
                "illustration",
                "artwork",
                "photo",
                "graphic",
                "portrait",
                "drawing",
                "sketch",
                "poster",
                "tasveer",
                "tasvir",
                "chitra",
                "चित्र",
                "फोटो",
                "तस्वीर",
                "इमेज",
            ],
        )
    };
    let movie = |t: &str| {
        matches_word(
            t,
            &["video", "movie", "clip", "animation", "reel", "वीडियो"],
        )
    };
    let explicit_media = w.iter().any(|t| picture(t) || movie(t));
    let Some(action) = w.iter().position(|t| {
        verb(t)
            || (explicit_media
                && missing_or_extra(t, &["draw", "generate", "create", "illustrate", "sketch"]))
    }) else {
        // A noun without a creation verb can also mean finding an existing
        // picture. Do not open the web or prepare a paid generation.
        if matches!(w.as_slice(), ["i", "need" | "want", "a" | "an", kind, "of", ..] if picture(kind))
            && !has(&["existing", "search", "find", "web", "download", "file", "folder",
                "saved", "attached", "my", "our", "report", "website", "slides", "presentation",
                "prompt", "example", "without", "never", "no", "not"])
            && !input.trim().starts_with(['"', '\'', '“', '‘', '`'])
        {
            return Clarify;
        }
        return Other;
    };
    let draw = matches_word(w[action], &["draw", "sketch", "paint", "illustrate"]);
    let image = w.iter().position(|t| {
        picture(t)
            || (verb(w[action])
                && missing_or_extra(
                    t,
                    &["image", "picture", "illustration", "portrait", "photo"],
                ))
    });
    let video = w.iter().position(|t| movie(t));
    if !draw && image.is_none() && video.is_none() {
        return Other;
    }
    if has(&[
        "presentation",
        "slides",
        "slide",
        "pptx",
        "powerpoint",
        "website",
        "webpage",
        "html",
        "pdf",
        "document",
        "docx",
        "report",
        "spreadsheet",
        "code",
        "script",
        "python",
        "css",
        "svg",
        "ascii",
    ]) || phrase("slide deck")
        || phrase("draw conclusions")
        || phrase("draw a conclusion")
        || phrase("draw attention")
        || phrase("draw up")
        || phrase("draw from")
        || phrase("draw a comparison")
        || phrase("sketch out")
        || phrase("image file list")
        || phrase("disk image")
        || phrase("docker image")
        || phrase("image generator")
        || phrase("draw the curtains")
        || phrase("draw a blank")
        || phrase("draw a parallel")
        || phrase("draw lots")
        || phrase("image classifier")
        || phrase("image editor")
    {
        return Other;
    }
    let lower = input.trim().to_lowercase();
    if phrase("image prompt")
        || phrase("picture prompt")
        || lower.starts_with(['"', '\'', '“', '‘', '\u{0060}'])
        || w[..action].iter().any(|t| {
            matches!(
                *t,
                "how"
                    | "why"
                    | "explain"
                    | "example"
                    | "quote"
                    | "translate"
                    | "tutorial"
                    | "prompt"
                    | "steps"
                    | "instructions"
                    | "teach"
                    | "whether"
                    | "if"
                    | "can’t"
                    | "never"
                    | "avoid"
                    | "without"
                    | "dont"
                    | "don"
                    | "not"
                    | "cannot"
                    | "stop"
                    | "no"
                    | "मत"
                    | "mat"
            )
        })
        || has(&["कैसे", "kaise"])
        || phrase("can i")
        || phrase("should i")
        || phrase("can you explain")
        || phrase("prompt for")
        || phrase("do not generate")
        || phrase("do not draw")
        || phrase("no tools")
        || phrase("without tools")
        || phrase("without any tools")
        || phrase("mat banao")
        || phrase("मत बनाओ")
    {
        return Discuss;
    }
    if has(&["save", "store", "export", "download", "put", "सेव", "रखो"])
        && (has(&[
            "not",
            "dont",
            "don",
            "never",
            "without",
            "avoid",
            "no",
            "मत",
            "mat",
            "downloads",
            "documents",
            "pictures",
            "onedrive",
        ]) || input.contains(['\\', '/'])
            || phrase("save as")
            || phrase("save it as")
            || (has(&["folder", "directory"]) && !desktop_requested(input)))
    {
        return Destination;
    }
    if action > 0
        && !matches!(w[action], "banao" | "bnao" | "banaao" | "बनाओ" | "बनाइए" | "खींचो")
        && !w[..action].iter().all(|t| {
            matches!(
                *t,
                "hi" | "hey"
                    | "uno"
                    | "please"
                    | "pls"
                    | "plz"
                    | "can"
                    | "could"
                    | "would"
                    | "will"
                    | "you"
                    | "u"
                    | "kindly"
                    | "i"
                    | "want"
                    | "need"
                    | "to"
                    | "just"
                    | "also"
                    | "now"
                    | "help"
                    | "me"
                    | "go"
                    | "ahead"
                    | "and"
                    | "local"
                    | "only"
                    | "offline"
                    | "locally"
            )
        })
    {
        return Other;
    }
    if has(&["this", "that", "it", "these", "those"])
        && w.len() <= 6
        && !has(&["above", "previous", "last"])
        && !phrase("of that")
        && !has(&["save", "store"])
    {
        return Clarify;
    }
    if !draw && image.is_some() && video.is_some() {
        return Clarify;
    }
    if video.is_some() && !draw {
        return Video;
    }
    if draw && action + 1 == w.len() {
        return Clarify;
    }
    if image.is_some()
        && w[action + 1..].iter().all(|t| {
            matches!(*t, "me" | "a" | "an" | "the" | "some" | "of" | "please") || picture(t)
        })
        && !matches!(w[action], "banao" | "bnao" | "banaao" | "बनाओ" | "बनाइए" | "खींचो")
    {
        return Clarify;
    }
    if draw
        && w[action] == "draw"
        && has(&[
            "line", "lines", "card", "cards", "money", "cash", "blood", "lottery", "numbers",
            "graph", "chart", "diagram",
        ])
        && image.is_none()
    {
        return Other;
    }
    if draw && w[action] == "paint" && phrase("open paint") {
        return Other;
    }
    if !draw && matches!(w[action], "render" | "produce") && image.is_none() {
        return Other;
    }
    Image
}

#[cfg(test)]
mod tests {
    use super::{classify, desktop_requested, Intent::*};
    #[test]
    fn owner_prompt_and_paraphrases() {
        let q = "drwa an image of a human playing gitar and save in dekstop";
        assert!(desktop_requested(q));
        assert!(desktop_requested("make a ppt on ai and put it on desktop"));
        assert!(!desktop_requested("paint an old desktop computer"));
        for msg in [
            q,
            "draw a guitarist",
            "can u draw me a cat",
            "make me a pic of a mountain",
            "ek singer ki tasveer bnao",
            "can you sketch a guitarist?",
            "please make a picture of a cat",
            "create a photo of an eclipse",
            "draw an image of a skateboard deck",
            "ek guitarist ki tasveer banao",
            "एक गिटार बजाते आदमी की तस्वीर बनाओ",
            "draw an image of the last answer",
        ] {
            assert_eq!(classify(msg), Image, "{msg}");
        }
        for msg in [
            "dra an image of a guitar",
            "create a pictur of a guitar",
            "draw a foal",
            "genrate a photo of rain",
            "please draw me an image of snow",
        ] {
            assert_eq!(classify(msg), Image, "{msg}");
        }
        for msg in ["draw it", "draw an image", "generate a picture please", "I need an image of a garden"] {
            assert_eq!(classify(msg), Clarify, "{msg}");
        }
        for msg in [
            "draw a cat but don't save it",
            "generate an image and save in Downloads",
            "draw a cat and save to C:\\temp",
            "draw a tree and save as garden.jpg",
        ] {
            assert_eq!(classify(msg), Destination, "{msg}");
        }
        assert_eq!(classify("create a video of a cat"), Video);
    }
    #[test]
    fn action_and_object_word_swaps() {
        let mut cases = 0;
        for (is_verb, words) in [
            (
                true,
                ["draw", "generate", "create", "make", "paint", "illustrate"],
            ),
            (
                false,
                [
                    "image",
                    "picture",
                    "illustration",
                    "artwork",
                    "photo",
                    "graphic",
                ],
            ),
        ] {
            for original in words {
                for i in 1..original.len() {
                    let mut bytes = original.as_bytes().to_vec();
                    if bytes[i - 1] == bytes[i] {
                        continue;
                    }
                    bytes.swap(i - 1, i);
                    let term = String::from_utf8(bytes).unwrap();
                    let q = if is_verb {
                        format!("{term} an image of a guitarist")
                    } else {
                        format!("generate a {term} of a guitarist")
                    };
                    assert_eq!(classify(&q), Image, "{q}");
                    cases += 1;
                }
            }
        }
        assert_eq!(cases, 66);
    }
    #[test]
    fn avoid_unintended_generation() {
        for q in [
            "do not generate an image",
            "don't make me a pic of a bird",
            "can u explain how to draw a cat?",
            "ek singer ki tasveer mat bnao",
            "I need an image of my last report",
            "generate a PCI report",
            "don't draw a tree",
            "how do I create an image?",
            "write a prompt to generate an image of me",
            "'draw a cat'",
            "how can I draw a dog",
            "translate draw a picture",
            "can you create a website with an image?",
            "open Paint",
            "draw conclusions from the evidence",
            "generate an image classifier",
            "create an image prompt for a guitar",
            "create a slide deck with pictures",
            "use an existing photo to generate a report",
            "फोटो मत बनाओ",
        ] {
            assert!(!matches!(classify(q), Image | Video), "{q}");
        }
    }
}
