//! A4 overfit tripwire (2026-11-12, from the QLoRA research memo): a PURE
//! measurement over the trainer's loss series that names the memorization
//! signature before an adapter can be registered.
//!
//! The canon tripwire is "train loss collapsed below 0.2 with a flat
//! validation curve". One honest asymmetry applies here and is stated in
//! every verdict: the eval holdout NEVER enters the trainer child (the
//! leakage gate stages it for evidence only), so flatness is measured on
//! the TRAIN series itself, and "no held-out counter-evidence" is part of
//! the refusal wording — the eval lane still makes the final call; the
//! tripwire makes the signature VISIBLE and recorded, never silent.

/// The memo's collapse floor: a personal-class adapter that pushes its
/// training loss below this while going flat is memorizing, not learning.
pub const COLLAPSE_FLOOR: f64 = 0.2;
/// Flatness: the RECENT window must hold together within this relative
/// spread of its own mean ((max-min)/mean). Flatness is measured INSIDE the
/// window, not against the prior one — after a healthy descent the prior
/// window's mean is far above the floor, which would disguise a flat floor
/// hover as "still descending".
pub const FLAT_FRACTION: f64 = 0.05;
/// Window: the recent half of the series, up to this many points. Flatness
/// needs at least TWO points per window; anything shorter is unmeasured.
pub const WINDOW_POINTS: usize = 10;

/// OWNER LAW (2026-11-23): a decreasing held-out validation series is NOT
/// evidence that the model is not memorizing sensitive data — it only
/// measures generalization, never leakage. Privacy leakage is decided
/// EXCLUSIVELY by the eval lane's zero-tolerance leak/injection suites
/// (training_eval), and ANY confirmed leakage is a blocking result no
/// matter what the tripwire says. The tripwire may downgrade only the
/// weaker memorization-suspicion heuristic, never a privacy verdict.
pub const PRIVACY_LAW: &str = "held-out loss is a generalization measurement, never a privacy verdict: leakage is decided solely by the zero-tolerance eval suites, and confirmed leakage blocks deployment regardless of this tripwire";

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TripwireStatus {
    /// Final train loss at or above the collapse floor.
    Clear,
    /// Below the floor but still descending — not a memorization signature;
    /// the eval lane decides, the record carries the observation.
    Watch,
    /// Below the floor AND flat — the memorization signature, recorded
    /// verbatim next to the verdict; no held-out counter-evidence exists.
    MemorizationRisk,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TripwireVerdict {
    pub status: TripwireStatus,
    pub final_loss: f64,
    /// Relative spread of the recent window — small means flat.
    pub recent_relative_spread: f64,
    pub measured_points: usize,
    /// One honest human sentence for the record note.
    pub note: String,
    /// Track B-3 (2026-11-23): held-out val-loss points the WORKER measured
    /// against eval_holdout.jsonl (the loss the trainer never trained on).
    /// Zero = no held-out evidence exists; the note must say so.
    pub heldout_points: usize,
    /// Held-out trend over its recent window: "descending" | "flat" |
    /// "rising" | "unmeasured".
    pub heldout_trend: String,
}

/// Constructor keeping the pre-B-3 fields identical at every site; the
/// held-out pair defaults to the "no evidence" shape and callers measure it
/// through `overfit_tripwire_measured`.
fn verdict(
    status: TripwireStatus,
    final_loss: f64,
    recent_relative_spread: f64,
    measured_points: usize,
    note: String,
) -> TripwireVerdict {
    TripwireVerdict {
        status,
        final_loss,
        recent_relative_spread,
        measured_points,
        note,
        heldout_points: 0,
        heldout_trend: "unmeasured".to_owned(),
    }
}

/// The A4 tripwire itself. Pure: takes the raw loss values from the trainer's
/// series (exactly the decimated points `read_loss_series` exposes), returns
/// a serializable verdict. Fewer points than two windows degrade honestly:
/// below the floor with unmeasurable flatness is Watch (never a silent Clear).
pub fn overfit_tripwire(losses: &[f64]) -> TripwireVerdict {
    let final_loss = losses.last().copied().unwrap_or(f64::NAN);
    let measured_points = losses.len();
    let w = WINDOW_POINTS.min(measured_points / 2);
    let flatness_measured = w >= 2;
    let (recent_spread, flat) = if !flatness_measured {
        (0.0, false)
    } else {
        let recent = &losses[losses.len() - w..];
        let mean = recent.iter().sum::<f64>() / w as f64;
        let max = recent.iter().cloned().fold(f64::MIN, f64::max);
        let min = recent.iter().cloned().fold(f64::MAX, f64::min);
        let spread = if mean != 0.0 {
            (max - min) / mean.abs()
        } else {
            0.0
        };
        (spread, spread < FLAT_FRACTION)
    };

    if !final_loss.is_finite() {
        // Defense in depth: a non-final finite-point series (the worker
        // elides non-finite losses, so this guards against any future
        // source) must never read as Clear.
        return verdict(TripwireStatus::Watch, final_loss, 0.0, measured_points, "the loss series ended in a non-finite value — training diverged and the tripwire holds Watch; the eval lane decides".to_owned());
    }
    // `!(... < ...)` keeps exact NaN-honest semantics: a non-finite final
    // loss is never a Collapse by comparison — the divergent branch above
    // owns that case.
    if final_loss.partial_cmp(&COLLAPSE_FLOOR) != Some(std::cmp::Ordering::Less) {
        return verdict(TripwireStatus::Clear, final_loss, recent_spread, measured_points, format!(
                "final train loss {:.4} is above the {:.2} collapse floor — no memorization signature measured",
                final_loss, COLLAPSE_FLOOR
            ));
    }
    if !flatness_measured {
        return verdict(TripwireStatus::Watch, final_loss, recent_spread, measured_points, format!(
                "final train loss {:.4} is below the {:.2} collapse floor and the series is too short to measure flatness — held as Watch, the eval lane decides",
                final_loss, COLLAPSE_FLOOR
            ));
    }
    if flat {
        verdict(TripwireStatus::MemorizationRisk, final_loss, recent_spread, measured_points, format!(
                "TRIPWIRE: final train loss {:.4} collapsed below the {:.2} floor and the most recent {} points are flat (relative spread {:.4}); measured on the TRAIN series only — the holdout never enters the trainer, so there is no held-out counter-evidence; the eval lane weighs this signature",
                final_loss, COLLAPSE_FLOOR, w, recent_spread
            ))
    } else {
        verdict(TripwireStatus::Watch, final_loss, recent_spread, measured_points, format!(
                "final train loss {:.4} is below the {:.2} collapse floor but the series is still descending (recent spread {:.4}) — not a memorization signature; the eval lane decides",
                final_loss, COLLAPSE_FLOOR, recent_spread
            ))
    }
}

/// Track B-3: the tripwire measured WITH genuine held-out counter-evidence
/// (the worker's val_loss series over eval_holdout.jsonl — loss the trainer
/// never trained on). When the train series carries the memorization
/// signature but the held-out series is STILL descending, the risk is
/// honestly downgraded to Watch; when the holdout corroborates (flat or
/// rising), the verdict states corroboration instead of the old
/// "no held-out counter-evidence" clause. Empty heldout = the legacy
/// `overfit_tripwire` verdict, unchanged.
#[must_use]
pub fn overfit_tripwire_measured(losses: &[f64], heldout: &[f64]) -> TripwireVerdict {
    let mut v = overfit_tripwire(losses);
    if heldout.len() < 2 {
        return v;
    }
    let w = WINDOW_POINTS.min(heldout.len());
    let recent = &heldout[heldout.len() - w..];
    let first = recent[0];
    let last = recent[recent.len() - 1];
    let mean = recent.iter().sum::<f64>() / w as f64;
    let spread = if mean != 0.0 {
        let max = recent.iter().cloned().fold(f64::MIN, f64::max);
        let min = recent.iter().cloned().fold(f64::MAX, f64::min);
        (max - min) / mean.abs()
    } else {
        0.0
    };
    let trend = if last < first - 1e-6 {
        "descending"
    } else if spread < FLAT_FRACTION {
        "flat"
    } else {
        "rising"
    };
    v.heldout_points = heldout.len();
    v.heldout_trend = trend.to_owned();
    if v.status == TripwireStatus::MemorizationRisk && trend == "descending" {
        // Counter-evidence beats the train-series signature ONLY for the
        // memorization suspicion: the holdout (never trained on) still
        // improves, so this is not yet a memorization signature. Honest
        // downgrade, still Watch — and the owner's privacy law is stated in
        // the record: this says NOTHING about data leakage.
        v.status = TripwireStatus::Watch;
        v.note = format!(
            "TRIPWIRE-WATCH: final train loss {:.4} collapsed below the {:.2} floor and the train series is flat, BUT the held-out validation series ({} points, measured on loss the trainer never trained on) is still DESCENDING — held-out counter-evidence for the memorization suspicion only. {}. The eval lane weighs both; the zero-tolerance suites own the privacy verdict",
            final_loss_of(&v), COLLAPSE_FLOOR, heldout.len(), PRIVACY_LAW
        );
    } else if v.status == TripwireStatus::MemorizationRisk {
        v.note = format!(
            "TRIPWIRE: final train loss {:.4} collapsed below the {:.2} floor and the most recent points are flat; the held-out validation series ({} points) corroborates ({}) — memorization signature measured against held-out loss. This is NOT a privacy verdict: {}",
            final_loss_of(&v), COLLAPSE_FLOOR, heldout.len(), trend, PRIVACY_LAW
        );
    } else if v.status == TripwireStatus::Clear {
        v.note = format!(
            "{}; held-out validation ({} points) measured, trend {}. Not a privacy verdict: {}",
            v.note,
            heldout.len(),
            trend,
            PRIVACY_LAW
        );
    }
    v
}

fn final_loss_of(v: &TripwireVerdict) -> f64 {
    v.final_loss
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(values: &[f64]) -> Vec<f64> {
        values.to_vec()
    }

    #[test]
    fn loss_above_floor_is_clear() {
        let v = overfit_tripwire(&series(&[
            3.0, 2.5, 2.0, 1.5, 1.2, 1.0, 0.9, 0.85, 0.8, 0.78, 0.75, 0.72,
        ]));
        assert_eq!(v.status, TripwireStatus::Clear);
        assert!((v.final_loss - 0.72).abs() < 1e-9);
        assert!(v.note.contains("above"));
    }

    #[test]
    fn collapsed_and_flat_is_memorization_risk() {
        // 20 points, halves of 10: first half descending, last half flat ~0.1.
        let mut vals: Vec<f64> = (0..10).map(|i| 0.9 - 0.06 * i as f64).collect();
        vals.extend(std::iter::repeat_n(0.10, 10));
        let v = overfit_tripwire(&series(&vals));
        assert_eq!(v.status, TripwireStatus::MemorizationRisk);
        assert!(v.recent_relative_spread < FLAT_FRACTION);
        assert!(v.note.contains("TRIPWIRE"));
        assert!(
            v.note.contains("holdout never enters the trainer"),
            "the honesty clause must be in the refusal: {}",
            v.note
        );
    }

    #[test]
    fn below_floor_but_still_descending_is_watch() {
        let vals: Vec<f64> = (0..20).map(|i| 0.9 - 0.04 * i as f64).collect();
        let v = overfit_tripwire(&series(&vals));
        assert_eq!(v.status, TripwireStatus::Watch);
        assert!(v.note.contains("still descending"));
    }

    #[test]
    fn short_series_below_floor_cannot_pass_silently() {
        // Only 3 points: no two windows exist, so below-floor is Watch.
        let v = overfit_tripwire(&series(&[0.9, 0.15, 0.12]));
        assert_eq!(v.status, TripwireStatus::Watch);
        assert!(v.note.contains("too short to measure flatness"));
    }

    #[test]
    fn short_series_above_floor_is_clear() {
        let v = overfit_tripwire(&series(&[0.9, 0.5, 0.3]));
        assert_eq!(v.status, TripwireStatus::Clear);
    }

    #[test]
    fn non_finite_series_never_reads_clear() {
        let v = overfit_tripwire(&series(&[0.9, 0.5, f64::NAN]));
        assert_eq!(v.status, TripwireStatus::Watch);
        assert!(v.note.contains("diverged"));
        assert!(v.note.contains("non-finite"));
    }

    fn memorization_series() -> Vec<f64> {
        let mut vals: Vec<f64> = (0..10).map(|i| 0.9 - 0.06 * i as f64).collect();
        vals.extend(std::iter::repeat_n(0.10, 10));
        vals
    }

    #[test]
    fn measured_holdout_descending_downgrades_the_risk() {
        let v = overfit_tripwire_measured(
            &series(&memorization_series()),
            &series(&[0.8, 0.75, 0.7, 0.66, 0.6, 0.55, 0.5, 0.44, 0.4, 0.35]),
        );
        assert_eq!(
            v.status,
            TripwireStatus::Watch,
            "counter-evidence downgrades"
        );
        assert_eq!(v.heldout_trend, "descending");
        assert!(
            v.note.contains("DESCENDING") && v.note.contains("held-out"),
            "{}",
            v.note
        );
        // Owner law (2026-11-23): the downgrade must NEVER read as a
        // privacy clearance — every measured verdict states the boundary.
        assert!(
            v.note.contains("privacy verdict") || v.note.contains("NEVER a privacy verdict"),
            "the descending-held-out downgrade must state it is not a privacy verdict: {}",
            v.note
        );
    }

    #[test]
    fn measured_holdout_flat_corroborates_the_risk() {
        let v = overfit_tripwire_measured(
            &series(&memorization_series()),
            &series(&[0.42, 0.42, 0.41, 0.42, 0.42, 0.42, 0.415, 0.42, 0.42, 0.42]),
        );
        assert_eq!(v.status, TripwireStatus::MemorizationRisk);
        assert_eq!(v.heldout_trend, "flat");
        assert!(v.note.contains("corroborates"), "{}", v.note);
    }

    #[test]
    fn empty_holdout_keeps_the_legacy_verdict_exactly() {
        let legacy = overfit_tripwire(&series(&memorization_series()));
        let measured = overfit_tripwire_measured(&series(&memorization_series()), &[]);
        assert_eq!(legacy, measured, "no held-out points = unchanged verdict");
        assert_eq!(measured.heldout_points, 0);
        assert_eq!(measured.heldout_trend, "unmeasured");
    }

    #[test]
    fn verdict_serializes_with_status_and_measured_facts() {
        let mut vals: Vec<f64> = (0..10).map(|i| 0.9 - 0.06 * i as f64).collect();
        vals.extend(std::iter::repeat_n(0.10, 10));
        let json = serde_json::to_value(overfit_tripwire(&vals)).unwrap();
        assert_eq!(json["status"], "memorization_risk");
        assert!(json.get("final_loss").is_some());
        assert!(json.get("measured_points").is_some());
        assert!(json.get("note").is_some());
    }
}
