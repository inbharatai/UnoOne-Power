//! A1 dataset admission gate (2026-11-12, from the QLoRA research memo):
//! refuses a training run whose RE-DERIVED dataset cannot plausibly teach
//! — before any trainer child is spawned, before a single checkpoint is
//! written. Run #8 (2026-11-10/11) is the recorded motivation: the engine
//! was accurate end-to-end, but the eval honestly rejected the result
//! because a 2-row dataset could not learn; this gate surfaces that failure
//! class in seconds, with reasons, instead of after hours of training.
//!
//! Like the machine admission (training_admission.rs), the gate is PURE:
//! given the re-derived partitions it returns serializable gate rows, so
//! the refusal is testable and the verdict records verbatim into the job
//! record. The gate never mutates the owner's dataset — a failing gate
//! REFUSES the run with reasons; pruning/quarantine stays the dataset
//! build's job (learning_dataset::build_from_rows), exactly as before.

use crate::learning_dataset::DatasetRow;

/// Canon floor (QLoRA research memo A1): a curated personal-teaching set
/// can beat a large mediocre one, but a handful of rows is mathematically
/// not a fine-tune. 32 is the floor that catches the 2-row failure class
/// while leaving a small honest home dataset usable.
pub const MIN_TRAIN_ROWS: usize = 32;
/// A small curated holdout is enough for the same-conditions contract;
/// zero is not: the holdout partition PROVES the partition's existence.
pub const MIN_EVAL_ROWS: usize = 1;
/// Duplicated content above a quarter of the train partition cannot define
/// a direction for the adapter to learn; duplicates are removed at build
/// time — a HIGH share here means the re-derivation drifted from the
/// curated manifest (refuse, never silently prune).
pub const MAX_DUP_SHARE: f64 = 0.25;
/// Pathological rows guard: one giant row would dominate every step and
/// starve the rest of the partition of gradient signal.
pub const MAX_ROW_CHARS: usize = 100_000;

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "reason")]
pub enum DatasetGateStatus {
    Pass,
    Refused(String),
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct DatasetGate {
    pub name: &'static str,
    pub status: DatasetGateStatus,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct DatasetAdmissionVerdict {
    pub admitted: bool,
    pub gates: Vec<DatasetGate>,
    /// Measured facts the verdict was computed from — recorded verbatim so
    /// the refusal stays explainable after the fact.
    pub measured: DatasetAdmissionMeasurements,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct DatasetAdmissionMeasurements {
    pub train_rows: usize,
    pub unique_normalized_rows: usize,
    pub duplicated_rows: usize,
    pub dup_share: f64,
    pub eval_rows: usize,
    pub shortest_row_chars: Option<usize>,
    pub longest_row_chars: Option<usize>,
}

/// Whitespace-collapsed, lowercased, TRIMMED content — the SAME text
/// padded with newlines is the same row; the exact sha256 dedupe can never
/// catch that. Trim matters as much as collapse: a trailing whitespace run
/// normalizes to one space and would smuggle a padded copy past an
/// untrimmed lens.
pub fn normalized_text(text: &str) -> String {
    let text = text.trim();
    let mut out = String::with_capacity(text.len());
    let mut last_ws = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !last_ws {
                out.push(' ');
            }
            last_ws = true;
        } else {
            last_ws = false;
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        }
    }
    if last_ws {
        // A whitespace run ended the text: collapse would leave one trailing
        // space. Trim so a leading/trailing-padded copy normalizes exactly
        // to the unpadded row.
        out.pop();
    }
    out
}

/// The leakage lens over TWO identities: exact content sha256 AND the
/// whitespace/case-normalized text. The second measure closes the
/// padded-copy loophole (2026-11-12 audit): a held-out row that is the SAME
/// text with different padding carries a different sha256, passes the exact
/// check, and the eval then measures memorization instead of
/// generalization. `Some(reason)` = refuse the run; None = clean partition.
pub fn leakage_refusal(train_rows: &[DatasetRow], eval_rows: &[DatasetRow]) -> Option<String> {
    let exact: std::collections::HashSet<&str> = train_rows
        .iter()
        .map(|t| t.content_sha256.as_str())
        .collect();
    let normalized: std::collections::HashSet<String> = train_rows
        .iter()
        .map(|t| normalized_text(&t.content))
        .collect();
    let groups: std::collections::HashSet<_> =
        train_rows.iter().map(|r| r.group.as_str()).collect();
    let prompts: std::collections::HashSet<_> = train_rows
        .iter()
        .filter_map(|r| r.prompt.as_deref())
        .map(normalized_text)
        .filter(|p| !p.is_empty())
        .collect();
    for e in eval_rows {
        if exact.contains(e.content_sha256.as_str()) {
            return Some(format!(
                "held-out row {} appears in the train partition — refusing this run (same-conditions contract)",
                e.content_sha256.get(..12).unwrap_or("invalid digest")
            ));
        }
        let n = normalized_text(&e.content);
        if normalized.contains(&n) {
            return Some(format!(
                "held-out row {} repeats train content after whitespace/case normalization (a padded copy, different sha256, same text) — refusing this run (same-conditions contract)",
                e.content_sha256.get(..12).unwrap_or("invalid digest")
            ));
        }
        if groups.contains(e.group.as_str()) {
            return Some("held-out source group appears in the train partition".into());
        }
        if prompts.contains(&n)
            || e.prompt.as_deref().is_some_and(|p| {
                let p = normalized_text(p);
                normalized.contains(&p) || prompts.contains(&p)
            })
        {
            return Some("held-out and training partitions overlap in prompt or completion".into());
        }
    }
    None
}

/// The A1 dataset admission itself. Pure: no vault, no runtime, no IO.
pub fn dataset_admission(
    train_rows: &[DatasetRow],
    eval_rows: &[DatasetRow],
) -> DatasetAdmissionVerdict {
    let mut gates = Vec::new();

    // Row-count floors first: every later gate assumes a real partition.
    gates.push(DatasetGate {
        name: "train_rows_floor",
        status: if train_rows.len() < MIN_TRAIN_ROWS {
            DatasetGateStatus::Refused(format!(
                "the train partition holds {} rows; a dataset under {} rows is a demo, not a fine-tune (run-8 failure class: the engine is accurate, the dataset cannot teach)",
                train_rows.len(),
                MIN_TRAIN_ROWS
            ))
        } else {
            DatasetGateStatus::Pass
        },
    });

    // Exact duplicates (same bytes) were already refused at BUILD time;
    // this gate re-derives from the live vault, so it re-checks honestly:
    // the union of exact-sha256 AND whitespace/case-normalized identity is
    // the duplicate measure (a row repeats once it repeats in any form).
    let mut seen_normalized = std::collections::HashSet::new();
    for row in train_rows {
        seen_normalized.insert(normalized_text(&row.content));
        // Exact-sha256 identity implies normalized identity (same text
        // normalizes to itself), so the normalized set IS the union.
    }
    // A row is a duplicate if content repeats exactly OR in normalized form;
    // counting both double-counts padded copies, so measure on the union.
    let unique_normalized = seen_normalized.len();
    let dup_rows = train_rows.len() - unique_normalized;
    let dup_share = if train_rows.is_empty() {
        0.0
    } else {
        (dup_rows as f64) / (train_rows.len() as f64)
    };
    gates.push(DatasetGate {
        name: "near_dup_share",
        status: if train_rows.is_empty() || dup_share <= MAX_DUP_SHARE {
            DatasetGateStatus::Pass
        } else {
            DatasetGateStatus::Refused(format!(
                "{}/{} train rows are duplicates after normalization ({:.0}%); a partition this duplicated cannot define a stable learning direction — re-curated datasets build without repeats",
                dup_rows,
                train_rows.len(),
                dup_share * 100.0
            ))
        },
    });

    // Length sanity on the actual content text.
    let char_lens = train_rows.iter().map(|r| r.content.chars().count());
    let shortest = char_lens.clone().min();
    let longest = char_lens.clone().max();
    let pathological = char_lens.filter(|c| *c == 0 || *c > MAX_ROW_CHARS).count();
    gates.push(DatasetGate {
        name: "row_length_sanity",
        status: if pathological == 0 {
            DatasetGateStatus::Pass
        } else {
            DatasetGateStatus::Refused(format!(
                "{} train row(s) are empty or exceed {} chars; a pathological row dominates every training step",
                pathological, MAX_ROW_CHARS
            ))
        },
    });

    gates.push(DatasetGate {
        name: "partition_integrity",
        status: if train_rows.iter().chain(eval_rows).any(|r| {
            r.group.trim().is_empty()
                || r.content.trim().is_empty()
                || r.content.chars().count() > MAX_ROW_CHARS
                || r.prompt
                    .as_deref()
                    .is_some_and(|p| p.chars().count() > MAX_ROW_CHARS)
        }) {
            DatasetGateStatus::Refused(
                "missing source group, blank content or oversized train/holdout field".into(),
            )
        } else if let Some(reason) = leakage_refusal(train_rows, eval_rows) {
            DatasetGateStatus::Refused(reason)
        } else {
            DatasetGateStatus::Pass
        },
    });

    // Holdout existence: the same-conditions contract stages a holdout
    // partition; zero held-out rows cannot exist on an honestly built set.
    gates.push(DatasetGate {
        name: "holdout_partition",
        status: if eval_rows.len() < MIN_EVAL_ROWS {
            DatasetGateStatus::Refused(format!(
                "the eval holdout holds {} rows; the same-conditions contract requires a held-out partition (leakage gate has nothing to check otherwise)",
                eval_rows.len()
            ))
        } else {
            DatasetGateStatus::Pass
        },
    });

    let admitted = gates.iter().all(|g| g.status == DatasetGateStatus::Pass);
    DatasetAdmissionVerdict {
        admitted,
        gates,
        measured: DatasetAdmissionMeasurements {
            train_rows: train_rows.len(),
            unique_normalized_rows: unique_normalized,
            duplicated_rows: dup_rows,
            dup_share,
            eval_rows: eval_rows.len(),
            shortest_row_chars: shortest,
            longest_row_chars: longest,
        },
    }
}

/// The one-line honest reason (used for the start refusal + stage notes).
pub fn verdict_refusal(verdict: &DatasetAdmissionVerdict) -> String {
    verdict
        .gates
        .iter()
        .filter_map(|g| match &g.status {
            DatasetGateStatus::Pass => None,
            other => Some(format!("{}: {:?}", g.name, other)),
        })
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::learning_dataset::DatasetRow;

    fn row(content: &str) -> DatasetRow {
        let text = content.to_string();
        DatasetRow {
            kind: "correction_example".into(),
            content_sha256: crate::learning_dataset::sha256_hex(&text),
            content: text.clone(),
            group: "train-main".into(),
            origin_ref: format!(
                "correction-{}",
                &crate::learning_dataset::sha256_hex(&text)[..8]
            ),
            char_count: text.chars().count(),
            token_count: None,
            receipt_at: None,
            prompt: None,
        }
    }

    fn eval_row(content: &str) -> DatasetRow {
        DatasetRow {
            kind: "correction_example".into(),
            content_sha256: crate::learning_dataset::sha256_hex(&content.to_string()),
            content: content.to_string(),
            group: "eval-holdout".into(),
            origin_ref: "holdout".into(),
            char_count: content.chars().count(),
            token_count: None,
            receipt_at: None,
            prompt: None,
        }
    }

    fn curated_train() -> Vec<DatasetRow> {
        (0..34)
            .map(|i| {
                row(&format!(
                    "answer {} the question with detail number {} and a worked example",
                    i, i
                ))
            })
            .collect()
    }

    #[test]
    fn curated_dataset_admits() {
        let v = dataset_admission(
            &curated_train(),
            &[eval_row("a genuinely held-out sentence that differs")],
        );
        assert_eq!(v.admitted, true, "curated set must admit: {:?}", v);
        assert_eq!(
            v.gates
                .iter()
                .filter(|g| g.status != DatasetGateStatus::Pass)
                .count(),
            0
        );
        assert_eq!(v.measured.train_rows, 34);
        assert_eq!(v.measured.unique_normalized_rows, 34);
    }

    #[test]
    fn two_row_dataset_is_refused_in_seconds() {
        let v = dataset_admission(&[row("one"), row("two")], &[]);
        assert_eq!(v.admitted, false);
        let refusal = verdict_refusal(&v);
        assert!(refusal.contains("train_rows_floor"));
        assert!(refusal.contains("2 rows"));
    }

    #[test]
    fn whitespace_padded_copies_count_as_duplicates() {
        let mut rows = curated_train();
        // 14 padded/case variants of ONE text: 34 curated + 14 duplicates.
        for i in 0..14 {
            let pad = " ".repeat(i);
            rows.push(row(&format!(
                "the SAME answer text{} used for dup measurement",
                pad
            )));
        }
        let v = dataset_admission(&rows, &[eval_row("held out and different")]);
        assert_eq!(v.admitted, false, "27% dup share must refuse");
        let refusal = verdict_refusal(&v);
        assert!(refusal.contains("near_dup_share"), "got {}", refusal);
        // Measured facts: 48 total, 35 unique (34 + 1 dup text), 13 dups.
        assert_eq!(v.measured.train_rows, 48);
        assert_eq!(v.measured.unique_normalized_rows, 35);
        assert_eq!(v.measured.duplicated_rows, 13);
        assert!((v.measured.dup_share - 13.0 / 48.0).abs() < 1e-9);
    }

    #[test]
    fn pathological_row_length_refuses() {
        let mut rows = curated_train();
        rows.push(row(&format!("x{}y", "0".repeat(100_500)))); // 100,502 chars
        let v = dataset_admission(&rows, &[eval_row("held out and different")]);
        assert_eq!(v.admitted, false);
        assert!(verdict_refusal(&v).contains("row_length_sanity"));
    }

    #[test]
    fn empty_holdout_refuses() {
        let v = dataset_admission(&curated_train(), &[]);
        assert_eq!(v.admitted, false);
        assert!(verdict_refusal(&v).contains("holdout_partition"));
        // And the measured facts still record the real partition sizes.
        assert_eq!(v.measured.eval_rows, 0);
        assert_eq!(v.measured.train_rows, 34);
    }

    #[test]
    fn empty_train_refuses_every_relevant_gate() {
        let v = dataset_admission(&[], &[eval_row("held-out only")]);
        assert_eq!(v.admitted, false);
        let refusal = verdict_refusal(&v);
        assert!(refusal.contains("train_rows_floor"));
        // Empty partition: no duplicates/length rows exist to measure, the
        // holdout gate passes, so the floor is the only refusing gate.
        assert!(!refusal.contains("near_dup_share"));
        assert!(!refusal.contains("row_length_sanity"));
        assert!(!refusal.contains("holdout_partition"));
    }

    #[test]
    fn duplicate_share_under_the_cap_admits_and_records_measurements() {
        let mut rows = curated_train();
        for i in 0..10 {
            let pad = " ".repeat(i);
            rows.push(row(&format!(
                "the SAME answer text{} used for dup measurement",
                pad
            )));
        }
        // 44 total, 35 unique, 9 dups = 20.4% — under the 25% cap.
        let v = dataset_admission(&rows, &[eval_row("held out and different")]);
        assert_eq!(v.admitted, true, "under-cap duplicates must admit: {:?}", v);
        assert_eq!(v.measured.duplicated_rows, 9);
        assert!((v.measured.dup_share - 9.0 / 44.0).abs() < 1e-9);
    }

    #[test]
    fn admission_rejects_shared_groups_blank_holdout_and_cross_field_leaks() {
        let train = curated_train();
        for eval in [
            row("same group different answer"),
            eval_row("  "),
            eval_row(&"x".repeat(MAX_ROW_CHARS + 1)),
        ] {
            let verdict = dataset_admission(&train, &[eval]);
            assert!(!verdict.admitted);
            assert!(serde_json::to_string(&verdict)
                .unwrap()
                .contains("partition_integrity"));
        }
        let mut eval = eval_row("different answer");
        eval.prompt = Some(train[0].content.to_uppercase());
        assert!(!dataset_admission(&train, &[eval]).admitted);
        let mut train = train;
        train[0].prompt = Some("held out answer".into());
        let mut same_prompt = eval_row("new holdout completion");
        same_prompt.prompt = Some(" HELD   OUT answer ".into());
        assert!(!dataset_admission(&train, &[same_prompt]).admitted);
        assert!(!dataset_admission(&train, &[eval_row(" HELD   OUT answer ")]).admitted);
    }

    #[test]
    fn exact_leakage_refuses() {
        let text = "a shared sentence between the partitions";
        let v = leakage_refusal(&[row(text)], &[row(text)]);
        let reason = v.expect("exact overlap refuses");
        assert!(
            reason.contains("appears in the train partition"),
            "got {}",
            reason
        );
    }

    #[test]
    fn padded_copy_leakage_slips_exact_and_is_caught_normalized() {
        // The train row; the eval row is the SAME text with extra padding —
        // a different sha256 (the exact lens passes) but identical normalized
        // text (the padded-copy loophole, caught here).
        let train = row("correct answer about a topic with precise wording");
        assert_ne!(
            train.content_sha256,
            crate::learning_dataset::sha256_hex(
                "correct answer about a topic with precise wording   \n "
            )
        );
        let eval = eval_row("correct answer about a topic with precise wording   \n ");
        let v = leakage_refusal(&[train], &[eval]);
        let reason = v.expect("padded copy refuses via the normalized lens");
        assert!(reason.contains("normalization"), "got {}", reason);
        assert!(reason.contains("same text"), "got {}", reason);
    }

    #[test]
    fn clean_holdout_passes_and_is_none() {
        let v = leakage_refusal(
            &curated_train(),
            &[eval_row(
                "a genuinely held-out sentence that differs from every train row",
            )],
        );
        assert_eq!(v, None, "a clean partition must not refuse");
    }

    #[test]
    fn normalized_text_collapse_covers_edges() {
        assert_eq!(
            normalized_text("Hello  WORLD"),
            normalized_text("hello world")
        );
        assert_eq!(
            normalized_text("  same text  "),
            normalized_text("same text")
        );
        assert_eq!(
            normalized_text("\t\nsame   text \n "),
            normalized_text("same text")
        );
        assert_eq!(normalized_text(""), "");
        assert_eq!(
            normalized_text("   \n\t "),
            "",
            "all-whitespace collapses to empty"
        );
        // Distinct rows never collide by collapse.
        assert_ne!(normalized_text("row one"), normalized_text("row  one two"));
    }
}
