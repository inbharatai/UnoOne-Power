//! The universal TrainJob backend registry (AutoLearn Track B-1).
//!
//! The worker leaf currently enables exactly one backend
//! (local QLoRA on CUDA: the signed TRAIN runtime defines its quantization
//! and rank/alpha; the live train/convert/evaluate path has been exercised,
//! while adapter registration remains evaluation-gated. The CPU fallback
//! inside the worker has NEVER completed a validated run). The registry is
//! the universal shape — MLX, distributed
//! and MoE-adapter entries are DESIGNED but stay disabled until each has a
//! validated run on real hardware. Enabling one without that is exactly the
//! dummy lane this codebase refuses to ship.
//!
//! Selection law (never silent): a start either names its backend id in the
//! job record or the start REFUSES. No automatic fallback swap — a job that
//! asked for CUDA never quietly becomes a CPU run.

/// One registry row. `enabled` is a validation verdict, not a config switch.
#[derive(Debug, Clone, PartialEq)]
pub struct TrainingBackendEntry {
    pub id: &'static str,
    /// Backend class: which worker implementation serves it.
    pub class: &'static str,
    pub requires_gpu: bool,
    /// Minimum free VRAM the backend needs to be selectable (GiB).
    pub min_vram_gib: f64,
    pub enabled: bool,
    /// For disabled rows: exactly why, and what validation would unlock it.
    pub status_note: &'static str,
}

/// The registry. New backends are ADDED here (disabled) and enabled only
/// after a validated run — the receipt the flip carries is the run id.
pub const BACKEND_REGISTRY: &[TrainingBackendEntry] = &[
    TrainingBackendEntry {
        id: "local-qlora-cuda",
        class: "local-qlora",
        requires_gpu: true,
        min_vram_gib: 4.0,
        enabled: true,
        status_note: "only enabled trainer backend: local CUDA QLoRA; quantization and rank/alpha come from the signed TRAIN runtime, and each adapter must pass evaluation before registration",
    },
    TrainingBackendEntry {
        id: "local-qlora-cpu",
        class: "local-qlora",
        requires_gpu: false,
        min_vram_gib: 0.0,
        enabled: false,
        status_note: "the worker's CPU fallback path exists but has never completed a validated run — enabling it here would be a dummy lane; unlock = one end-to-end CPU run through the eval gate",
    },
    TrainingBackendEntry {
        id: "mlx-local",
        class: "mlx-lora",
        requires_gpu: false,
        min_vram_gib: 0.0,
        enabled: false,
        status_note: "Apple-MLX lane is a designed universal shape, not a Windows capability — this build cannot run it; unlock = an Apple host validating the lane end to end",
    },
    TrainingBackendEntry {
        id: "distributed-qlora",
        class: "distributed-qlora",
        requires_gpu: true,
        min_vram_gib: 0.0,
        enabled: false,
        status_note: "multi-host trainer is a designed universal shape with no validated run — unlock = a two-host experiment through the eval gate",
    },
    TrainingBackendEntry {
        id: "moe-adapter",
        class: "moe-lora",
        requires_gpu: true,
        min_vram_gib: 0.0,
        enabled: false,
        status_note: "MoE-targeted adapter training is designed but unvalidated — unlock = one run against a MoE base through the eval gate",
    },
];

/// Returns a registry row by id.
#[must_use]
pub fn backend(id: &str) -> Option<&'static TrainingBackendEntry> {
    BACKEND_REGISTRY.iter().find(|b| b.id == id)
}

/// The default selection when the caller asks "auto": the only enabled
/// backend is chosen ONLY if this machine's measured VRAM clears its floor.
pub const DEFAULT_BACKEND_ID: &str = "local-qlora-cuda";
const AUTO: &str = "auto";

/// The never-silent selection: `requested` is None (auto) or a registry id.
/// Any refusal names the id involved and the measured facts — nothing here
/// ever swaps to a weaker backend, and nothing here gates on free RAM (the
/// serving law at llama.rs:3968: free-RAM pressure is not an input; VRAM is
/// used only because the CUDA backend genuinely needs it on-device).
pub fn resolve_backend(
    requested: Option<&str>,
    measured_free_vram_gib: Option<f64>,
) -> Result<&'static TrainingBackendEntry, String> {
    let requested = requested
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(AUTO);
    if requested == AUTO {
        let entry = backend(DEFAULT_BACKEND_ID).expect("default backend is in the registry");
        if !entry.enabled {
            return Err(format!(
                "backend '{DEFAULT_BACKEND_ID}' is not enabled: {}",
                entry.status_note
            ));
        }
        if entry.requires_gpu {
            let Some(vram) = measured_free_vram_gib.filter(|v| v.is_finite()) else {
                return Err(format!(
                    "backend '{DEFAULT_BACKEND_ID}' needs a measured GPU, but the machine probe returned no VRAM — training refuses rather than guess"
                ));
            };
            if vram < entry.min_vram_gib {
                return Err(format!(
                    "backend '{DEFAULT_BACKEND_ID}' needs {:.1} GiB free VRAM; measured {vram:.2} GiB — training refuses rather than run below the validated floor",
                    entry.min_vram_gib
                ));
            }
        }
        return Ok(entry);
    }
    let Some(entry) = backend(requested) else {
        return Err(format!(
            "unknown backend '{requested}' — the registry offers: {}",
            BACKEND_REGISTRY
                .iter()
                .map(|b| b.id)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    };
    if !entry.enabled {
        return Err(format!(
            "backend '{requested}' exists but is not enabled: {}",
            entry.status_note
        ));
    }
    if entry.requires_gpu {
        let Some(vram) = measured_free_vram_gib.filter(|v| v.is_finite()) else {
            return Err(format!(
                "backend '{requested}' needs a measured GPU, but the machine probe returned no VRAM"
            ));
        };
        if vram < entry.min_vram_gib {
            return Err(format!(
                "backend '{requested}' needs {:.1} GiB free VRAM; measured {vram:.2} GiB",
                entry.min_vram_gib
            ));
        }
    }
    Ok(entry)
}

/// Records for older vault jobs that predate the registry: their record is
/// read back honestly as "pre-registry" instead of pretending to know what
/// backend served them (training_job::pre_registry_backend is the serde
/// default that consumes this marker).
#[must_use]
pub fn pre_registry_marker() -> &'static str {
    "pre-registry"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_rows_are_unique_and_disabled_rows_carry_reasons() {
        let mut ids: Vec<&str> = Vec::new();
        for entry in BACKEND_REGISTRY {
            assert!(
                ids.iter().all(|i| *i != entry.id),
                "duplicate registry id {}",
                entry.id
            );
            ids.push(entry.id);
            if !entry.enabled {
                assert!(
                    entry.status_note.len() > 40,
                    "a disabled row must explain what validation would unlock it"
                );
            }
        }
    }

    #[test]
    fn auto_selects_cuda_only_above_the_measured_floor() {
        let ok = resolve_backend(None, Some(6.0)).expect("6 GiB clears the 4 GiB floor");
        assert_eq!(ok.id, DEFAULT_BACKEND_ID);
        assert!(ok.enabled);
        let err = resolve_backend(None, Some(2.5)).expect_err("below floor = refusal");
        assert!(
            err.contains("4.0 GiB"),
            "the refusal carries the floor: {err}"
        );
        assert!(
            err.contains("2.50 GiB"),
            "the refusal carries the measurement: {err}"
        );
        let none = resolve_backend(None, None).expect_err("no probe = refusal, not guess");
        assert!(none.contains("measured GPU"), "{none}");
    }

    #[test]
    fn disabled_backends_are_named_refusals_never_swaps() {
        let err = resolve_backend(Some("mlx-local"), Some(24.0)).expect_err("disabled");
        assert!(
            err.contains("mlx-local") && err.contains("not enabled"),
            "{err}"
        );
        let unknown = resolve_backend(Some("no-such-backend"), Some(24.0)).expect_err("unknown");
        assert!(
            unknown.contains("no-such-backend") && unknown.contains("registry offers"),
            "{unknown}"
        );
        // A below-floor auto NEVER falls back to cpu — refusals stay refusals.
        assert!(resolve_backend(None, Some(1.0)).is_err());
    }

    #[test]
    fn invalid_measurements_never_select_cuda() {
        for request in [None, Some("auto"), Some(DEFAULT_BACKEND_ID)] {
            for vram in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
                assert!(resolve_backend(request, Some(vram)).is_err());
            }
            assert!(resolve_backend(request, Some(4.0)).is_ok());
        }
    }

    #[test]
    fn explicit_cuda_request_still_honors_the_floor() {
        let ok = resolve_backend(Some("local-qlora-cuda"), Some(5.0)).expect("above floor");
        assert_eq!(ok.id, "local-qlora-cuda");
        let err = resolve_backend(Some("local-qlora-cuda"), Some(0.5)).expect_err("below floor");
        assert!(err.contains("0.50 GiB"), "{err}");
        assert!(
            resolve_backend(Some("  "), Some(6.0)).is_ok(),
            "blank = auto"
        );
    }
}
