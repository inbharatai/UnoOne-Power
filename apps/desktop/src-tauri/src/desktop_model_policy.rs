#![allow(dead_code)]
//! Conservative desktop admission against the system's TOTAL RAM.
//! This is a physical-capacity prefilter, not authorization to load. Live
//! provisioning must additionally check available RAM and commit pressure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Tier {
    E2B,
    E4B,
    TwelveB,
    /// gemma-3-27b Q4_K_M (text-only lane; no tier-27B projector exists).
    TwentySevenB,
    /// gemma-4-26B-A4B MoE QAT q4_0 (14.44 GB file, 25.2B total params but
    /// only ~3.8B active per token; served with --cpu-moe so experts live in
    /// system RAM and the GPU holds attention + KV — isolated Phase-1 legs
    /// measured 25.5–26.1 tok/s decode on the RTX-5050 hybrid, ≈10× the
    /// dense 27B).
    TwentySixBMoe,
    /// A manifest-listed GGUF whose name matches NO policy tier. Universal
    /// admission (2026-10-22 owner directive: ready for any model that fits
    /// the user's hardware): the gate is the same weights×1.1 + projector +
    /// KV + 1 GiB arithmetic against the machine's TOTAL RAM, with the floor
    /// derived from the artifact's own measured bytes instead of a hard-coded
    /// hardware class. Unknown-name models never join the auto-boot ladder —
    /// they load only by deliberate user action, exactly like the 27B/26B.
    GenericGGUF,
}

pub(crate) fn tier(label: &str) -> Option<Tier> {
    let label = label.to_ascii_lowercase();
    // A tier can select an automatic boot candidate and pair a projector.
    // Never match a partial parameter count (32B, 14B, 0.4B) or active
    // expert count (A4B). Ambiguous labels use the manual measured path.
    let mut result = None;
    let mut decimal = false;
    let separator = |c: char| !c.is_ascii_alphanumeric();
    for part in label.split_inclusive(separator) {
        let token = part.trim_end_matches(separator);
        let fractional = decimal;
        decimal = part
            .strip_suffix('.')
            .is_some_and(|n| n.ends_with(|c: char| c.is_ascii_digit()));
        let tier = match token {
            "27b" => Tier::TwentySevenB,
            "26b" => Tier::TwentySixBMoe,
            "12b" => Tier::TwelveB,
            "e4b" | "4b" => Tier::E4B,
            "e2b" | "2b" => Tier::E2B,
            _ => continue,
        };
        if fractional || result.is_some_and(|other| other != tier) {
            return None;
        }
        result = Some(tier);
    }
    result
}

/// One measured fit calculation shared by every admission path.
#[derive(Clone, Debug)]
pub(crate) struct ModelFitReport {
    pub tier: Tier,
    pub total_gib: f64,
    pub weights_gib: f64,
    pub projector_gib: f64,
    pub kv_gib: f64,
    pub required_gib: f64,
    pub minimum_total_gib: f64,
    pub fits_total: bool,
}

/// True when the model's estimated footprint fits the system's TOTAL RAM
/// (weights with a 10% load margin + projector + KV estimate + a 1 GiB
/// runtime reserve). `total_gib` is the machine's maximum physical RAM —
/// current free-RAM pressure is deliberately not a veto.
pub(crate) fn evaluate(
    tier: Tier,
    total_gib: f64,
    weights_gib: f64,
    projector_gib: f64,
    kv_gib: f64,
) -> ModelFitReport {
    let minimum_total_gib = match tier {
        Tier::E2B => 4.0,
        Tier::E4B => 8.0,
        Tier::TwelveB => 16.0,
        // 27B on this hardware: 15.41 GiB weights ×1.1 ≈ 16.96 + KV + 1 GiB
        // reserve — at the 8192 grant (KV ≈ 2.2 GiB q8_0) that is ~20.2 GiB,
        // so 20 GiB is the honest TOTAL-RAM floor; 32K would not fit.
        Tier::TwentySevenB => 20.0,
        // 26B-A4B MoE QAT q4_0: 13.44 GiB weights ×1.1 ≈ 14.78 + projector
        // 1.11 + KV (≈2.2 GiB q8_0 at the 8192 grant) + 1 GiB reserve ≈
        // 19.1 GiB → 19 GiB honest floor at the same tested 8192 grant.
        // MoE active-weight decode needs the same resident weights; only the
        // per-token active count drops, not residency.
        Tier::TwentySixBMoe => 19.0,
        // Derived, not hard-coded: the machine must hold the weights (with the
        // same 10% load margin), the projector, and the runtime reserve even
        // at the smallest useful context. The arithmetic check below remains
        // the real gate for the requested context's KV. `max(2.0)` keeps a
        // degenerate 0-byte probe from ever passing on an empty machine.
        Tier::GenericGGUF => (weights_gib * 1.1 + projector_gib + 1.0).ceil().max(2.0),
    };
    let required_gib = weights_gib * 1.1 + projector_gib + kv_gib + 1.0;
    let valid = [total_gib, weights_gib, projector_gib, kv_gib]
        .iter()
        .all(|v| v.is_finite() && *v >= 0.0)
        && weights_gib > 0.0
        && kv_gib > 0.0;
    let fits_total = valid
        && total_gib.round() >= minimum_total_gib
        && required_gib <= total_gib;
    ModelFitReport {
        tier,
        total_gib,
        weights_gib,
        projector_gib,
        kv_gib,
        required_gib,
        minimum_total_gib,
        fits_total,
    }
}

pub(crate) fn fits(
    tier: Tier,
    total_gib: f64,
    weights_gib: f64,
    projector_gib: f64,
    kv_gib: f64,
) -> bool {
    evaluate(tier, total_gib, weights_gib, projector_gib, kv_gib).fits_total
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn evaluate_reports_the_same_arithmetic_every_admission_path_uses() {
        let report = evaluate(Tier::TwelveB, 24.0, 7.14, 0.16, 12.75);
        assert!(report.fits_total);
        assert!((report.required_gib - (7.14 * 1.1 + 0.16 + 12.75 + 1.0)).abs() < 1e-9);
        assert_eq!(report.minimum_total_gib, 16.0);
        let refused = evaluate(Tier::TwelveB, 16.0, 7.14, 0.16, 12.75);
        assert!(!refused.fits_total);
        assert!(refused.required_gib > refused.total_gib);
    }

    #[test]
    fn total_ram_is_the_budget_even_under_pressure() {
        // The flagship 12B lane (7.14 GiB weights + 12.75 GiB KV at the
        // granted 16K q8_0 context) fits a 24 GiB machine's TOTAL — the
        // configuration that ran live before the admission existed. There is
        // no free-RAM parameter to fail it anymore.
        assert!(fits(Tier::TwelveB, 24.0, 7.14, 0.16, 12.75));
        // A machine whose TOTAL cannot hold the estimate is still refused.
        assert!(!fits(Tier::TwelveB, 16.0, 7.14, 0.16, 12.75));
        assert!(!fits(Tier::TwelveB, 8.0, 3.0, 0.0, 0.5));
    }
    #[test]
    fn every_artifact_and_runtime_reserve_count() {
        assert!(fits(Tier::E4B, 8.0, 3.0, 0.0, 1.0));
        assert!(!fits(Tier::E4B, 6.0, 3.0, 1.0, 1.0));
        assert!(fits(Tier::E2B, 4.0, 1.5, 0.0, 0.5));
    }
    #[test]
    fn invalid_measurements_fail_closed() {
        assert!(!fits(Tier::E2B, f64::NAN, 1.0, 0.0, 0.5));
        assert!(!fits(Tier::E2B, 8.0, 0.0, 0.0, 0.5));
        assert_eq!(tier("unknown"), None);
        assert_eq!(tier("gemma-4-e4b-q4"), Some(Tier::E4B));
    }
    #[test]
    fn partial_or_conflicting_tiers_never_join_auto_boot() {
        for id in [
            "qwen-32b",
            "model-14b",
            "model-0.4b",
            "v1.2b",
            "model-112b",
            "30b-a4b",
            "e2b-12b",
            "2bit",
        ] {
            assert_eq!(tier(id), None, "{id}");
        }
        assert_eq!(tier("gemma-4-26B-A4B-it"), Some(Tier::TwentySixBMoe));
        assert!(!fits(Tier::E2B, 8.0, 1.0, 0.0, 0.0));
    }
    #[test]
    fn tier27b_uses_its_own_floor() {
        assert_eq!(
            tier("model-gemma-3-27b-it-q4_k_m"),
            Some(Tier::TwentySevenB)
        );
        assert_eq!(tier("gemma-3-27b-it-Q4_K_M"), Some(Tier::TwentySevenB));
        // 24 GiB total holds 27B at the 8192 grant (measured arithmetic);
        // 16 GiB machines never qualify; the 32K context does not fit.
        assert!(fits(Tier::TwentySevenB, 24.0, 15.41, 0.0, 2.2));
        assert!(!fits(Tier::TwentySevenB, 16.0, 15.41, 0.0, 2.2));
        assert!(!fits(Tier::TwentySevenB, 24.0, 15.41, 0.0, 8.75));
        assert_eq!(tier("gemma-4-e2b-it-q4_k_m"), Some(Tier::E2B));
    }
    #[test]
    fn tier26bmoe_is_matched_before_the_4b_substring_trap() {
        // "gemma-4-26b-a4b-it-qat_q4_0" contains "4b": the ladder must
        // classify the 26B MoE GGUF as its own tier, never as an E4B 8-GiB
        // model (2026-10-22, same trap class as the 27b/2b one).
        assert_eq!(tier("model-gemma-4-26b_q4_0-it"), Some(Tier::TwentySixBMoe));
        assert_eq!(tier("gemma-4-26B_q4_0-it"), Some(Tier::TwentySixBMoe));
        // The 27B must never route into the 26B tier either.
        assert_eq!(tier("gemma-3-27b-it-Q4_K_M"), Some(Tier::TwentySevenB));
        // 24 GiB total holds the 26B MoE at the 8192 grant (file-measured
        // weights + real mmproj + q8_0 KV); it does not fit 16 GiB totals
        // and the 32K KV does not fit either.
        assert!(fits(Tier::TwentySixBMoe, 24.0, 13.44, 1.11, 2.2));
        assert!(!fits(Tier::TwentySixBMoe, 16.0, 13.44, 1.11, 2.2));
        assert!(!fits(Tier::TwentySixBMoe, 24.0, 13.44, 1.11, 8.75));
        // E4B classification must stay available for actual E4B ids.
        assert_eq!(tier("gemma-4-e4b-it-q4_k_m"), Some(Tier::E4B));
    }
    #[test]
    fn generic_tier_admits_any_model_purely_on_measured_bytes() {
        // Universal lane (2026-10-22): an unknown-name GGUF is gated by its
        // OWN bytes, not by a name ladder. floor = ceil(weights×1.1 + projector +
        // 1.0) — for a 13.45 GiB MoE with a projector that is 17 GiB.
        assert_eq!(
            tier("myown-model-9point7b-Qx"),
            None,
            "the name ladder must stay non-matching; admit_model applies GenericGGUF"
        );
        // 8 GiB machine, 3 GiB unknown model, small KV → fits.
        assert!(fits(Tier::GenericGGUF, 8.0, 3.0, 0.0, 0.5));
        // The same model with a 16K-shaped KV (8 GiB) → arithmetic refuses.
        assert!(!fits(Tier::GenericGGUF, 8.0, 3.0, 0.0, 8.0));
        // A 13.45 GiB model on the flagship 24 GiB machine at the 8192 grant
        // fits; at the 16K grant (KV 8 GiB) the arithmetic refuses — exactly
        // what the live 26B refusal computed (24.9 vs 23.64 GiB).
        assert!(fits(Tier::GenericGGUF, 23.64, 13.45, 1.11, 4.29));
        assert!(!fits(Tier::GenericGGUF, 23.64, 13.45, 1.11, 8.0));
        // Tiny model on a 2 GiB machine: floor max(2.0) still holds weights.
        assert!(fits(Tier::GenericGGUF, 4.0, 0.6, 0.0, 0.2));
        // 1 GiB total cannot hold even 0.66 GiB weights + reserve.
        assert!(!fits(Tier::GenericGGUF, 1.0, 0.6, 0.0, 0.0));
    }
}
