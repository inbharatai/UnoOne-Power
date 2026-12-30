//! Closed read-only grammar for one named Windows folder. No rewriting of
//! arbitrary paths, messages, quoted examples, exclusions or follow-up tasks.
use super::desktop_location::Folder;
use super::media_intent::{matches_word, missing_or_extra};
use crate::granted_fs::EntryKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Inventory {
    pub folder: Folder,
    pub entries: EntryKind,
}

fn destination(words: &[&str]) -> Option<Folder> {
    if words.is_empty() || words.len() > 4 {
        return None;
    }
    // A misplaced space can straddle the possessive and the folder name.
    // Match only this complete suffix, and only these named locations.
    let joined = words.concat();
    let name = joined
        .strip_prefix("my")
        .or_else(|| joined.strip_prefix("the"))
        .unwrap_or(&joined);
    [Folder::Desktop, Folder::Documents, Folder::Downloads]
        .into_iter()
        .find(|f| matches_word(name, &[&f.label().to_ascii_lowercase()]))
}

fn entry(word: &str) -> Option<EntryKind> {
    if matches_word(word, &["folders", "directories", "subfolders"]) {
        Some(EntryKind::Folders)
    } else if matches_word(word, &["files"]) {
        Some(EntryKind::Files)
    } else if matches!(word, "items" | "entries" | "contents") {
        Some(EntryKind::All)
    } else {
        None
    }
}

pub(super) fn parse(text: &str) -> Option<Inventory> {
    if text.len() > 192 || text.contains(['\r', '\n']) {
        return None;
    }
    let lower = text
        .trim()
        .trim_end_matches(['?', '.', '!'])
        .to_ascii_lowercase();
    let lower = lower
        .strip_suffix(". use a fresh folder inventory")
        .unwrap_or(&lower);
    let lower = lower.strip_suffix(" right now").unwrap_or(lower);
    let lower = lower.strip_suffix(" please").unwrap_or(lower);
    let words: Vec<_> = lower.split_whitespace().collect();
    if words.len() > 20
        || words
            .iter()
            .any(|w| !w.bytes().all(|c| c.is_ascii_alphabetic()) && *w != "what's")
    {
        return None;
    }
    let mut r = words.as_slice();
    for prefix in [
        &["please"][..],
        &["can", "you"],
        &["could", "you"],
        &["please"],
        &["tell", "me"],
        &["show", "me"],
        &["show"],
        &["list"],
        &["display"],
    ] {
        r = r.strip_prefix(prefix).unwrap_or(r);
    }
    let question = r.first().is_some_and(|w| {
        matches_word(w, &["what", "which", "what's"]) || missing_or_extra(w, &["what", "which"])
    });
    if question {
        r = &r[1..];
    }
    if question {
        let tail = r.strip_prefix(&["is"]).unwrap_or(r);
        if let ["in" | "on" | "inside", loc @ ..] = tail {
            return Some(Inventory {
                folder: destination(loc)?,
                entries: EntryKind::All,
            });
        }
    }
    for prefix in [
        &["are", "there"][..],
        &["are"],
        &["all"],
        &["the"],
        &["any"],
    ] {
        r = r.strip_prefix(prefix).unwrap_or(r);
    }
    // "my Desktop folders" cannot be a path, nested scope or another action.
    if let [owner @ ("my" | "the"), place, noun] = r {
        return Some(Inventory {
            folder: destination(&[owner, place])?,
            entries: entry(noun)?,
        });
    }
    let (kind, rest) = match r {
        ["files", "and", "folders", rest @ ..] | ["folders", "and", "files", rest @ ..] => {
            (EntryKind::All, rest)
        }
        [noun, rest @ ..] => (entry(noun)?, rest),
        _ => return None,
    };
    let rest = rest.strip_prefix(&["are"]).unwrap_or(rest);
    let rest = rest.strip_prefix(&["there"]).unwrap_or(rest);
    let ["in" | "on" | "inside" | "under" | "of", loc @ ..] = rest else {
        return None;
    };
    Some(Inventory {
        folder: destination(loc)?,
        entries: kind,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folder_inventory_accepts_bounded_spelling_and_spacing_errors() {
        for text in [
            "whyat all folders are in myd ekstop",
            "what all folders are in my desktop",
            "What folders are there on myd esktop?",
            "waht folders are on my DEKSTOP",
            "what are the folders on my desktop",
            "list all my desktop folders",
            "could you please list the directories inside my desktop?",
            "Show me folders in desktop",
        ] {
            assert_eq!(
                parse(text),
                Some(Inventory {
                    folder: Folder::Desktop,
                    entries: EntryKind::Folders
                }),
                "{text}"
            );
        }
        for (q, folder, entries) in [
            ("What's on my desktop?", Folder::Desktop, EntryKind::All),
            ("what is in my downloads", Folder::Downloads, EntryKind::All),
            (
                "list files in my docu ments",
                Folder::Documents,
                EntryKind::Files,
            ),
            (
                "Which directories are in Downloads?",
                Folder::Downloads,
                EntryKind::Folders,
            ),
            (
                "show files and folders on my desktop",
                Folder::Desktop,
                EntryKind::All,
            ),
        ] {
            assert_eq!(parse(q), Some(Inventory { folder, entries }), "{q}");
        }
    }
    #[test]
    fn inventory_does_not_guess_paths_or_permissions() {
        for text in [
            "Do not list folders on my desktop",
            "whyat all folders are in myd ekstop and email them",
            "list folders on my desktop except work",
            "list files on my desktop called note",
            "list folders in my desktop/Work",
            "list folders in my desktop\\Work",
            "list files on my desktop and delete them",
            "what is on my desktop and in documents",
            "list my desktop",
            "What is my desktop?",
            "how do I list folders on my desktop",
            "what folders are on your desktop",
            "translate: list folders on my desktop",
            "'list folders on my desktop'",
            "list files on my desktop with no tools",
            "what folders are in my notes",
            "list folders in my d esk top\nthen delete them",
            "what folders are in my desktop backup",
            "list files on desktop without cloud",
            "list folders on my desktop; run it",
        ] {
            assert!(parse(text).is_none(), "{text}");
        }
    }
}
