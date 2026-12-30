//! Experimental CPU lab accounting only. No selection, dispatch or authorization.
//! The caller supplies independent expected proof and observed identity, a fresh
//! local probe, and current eligibility. Equality is NOT provenance verification.
use crate::{admission::plan_peak, trust::digest, MemoryPlan, Observation, MAX_PROBE_AGE_MS};
use serde::{Deserialize, Serialize};

pub const MAX_PACK_BYTES: u64 = 512 << 20;
// Single synchronous SC4 scope: K <= 8, width <= 131072. Reserve even if
// ggml already counted Q8 workspace. Separate caller allowance for TLS etc.
pub const KERNEL_WORKSPACE_BYTES: u64 = (40 + 34) * 8 * (131072 / 32);

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub enum Isa {
    Avx2,
    Vnni,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub model_sha256: String,
    /// Digest of the exact runtime bundle manifest including experimental plugin.
    pub runtime_sha256: String,
    pub context_tokens: u32,
    pub kv_format: String,
    pub isa: Isa,
}

/// Inert lab inputs only; never take eligibility or proof from renderer JSON.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LabInput {
    pub proof: Scope,
    pub observed: Scope,
    /// Explicit upstream fit AND single-agent, single-thread CPU kernel eligibility.
    pub eligible_now: bool,
    pub requested_bytes: u64,
    pub captured_at_ms: u64,
    pub available_ram_bytes: Observation<u64>,
    pub total_ram_bytes: Observation<u64>,
    pub native_budget_bytes: Observation<u64>,
    pub low_memory_threshold_bytes: Observation<u64>,
    pub memory: MemoryPlan,
    /// Additional upper bound including allocator, metadata, TLS, other scratch.
    pub workspace_bytes: u64,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct LabBudget {
    pub scope: Scope,
    pub captured_at_ms: u64,
    pub reserved_bytes: u64,
    pub additional_pack_bytes: u64,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Denied {
    NotEligible,
    Identity,
    UnsupportedIsa,
    StaleProbe,
    InvalidMemory,
    Overflow,
    NoRoom,
}

/// One disposable estimate for a fresh pre-load snapshot. On any error use
/// zero and stay off. Recompute before each scope; never sum or replay budgets.
pub fn experimental_pack_budget(
    input: &LabInput,
    hardware: Option<Isa>,
    now_ms: u64,
) -> Result<LabBudget, Denied> {
    use Denied::*;
    let m = &input.memory;
    let scope = &input.observed;
    if !input.eligible_now || input.requested_bytes == 0 {
        return Err(NotEligible);
    }
    if scope != &input.proof
        || [&scope.model_sha256, &scope.runtime_sha256]
            .iter()
            .any(|s| !digest(s) || s.bytes().all(|c| c == b'0'))
        || scope.context_tokens == 0
        || scope.context_tokens != m.context_tokens
        || scope.kv_format.trim().is_empty()
        || scope.kv_format != m.kv_format
    {
        return Err(Identity);
    }
    if hardware < Some(scope.isa) {
        return Err(UnsupportedIsa);
    }
    if input.captured_at_ms == 0
        || !matches!(now_ms.checked_sub(input.captured_at_ms), Some(age) if age <= MAX_PROBE_AGE_MS)
    {
        return Err(StaleProbe);
    }
    let measured = |x: &Observation<u64>| {
        x.measured()
            .copied()
            .filter(|v| *v > 0)
            .ok_or(InvalidMemory)
    };
    let available = measured(&input.available_ram_bytes)?;
    let total = measured(&input.total_ram_bytes)?;
    let native = measured(&input.native_budget_bytes)?;
    let low = measured(&input.low_memory_threshold_bytes)?;
    if available > total
        || low > total
        || m.peak_vram_bytes != 0
        || !matches!(m.provenance.measured(), Some(s) if !s.trim().is_empty())
        || [
            m.weights_ram_bytes,
            m.kv_ram_bytes,
            m.runtime_ram_bytes,
            m.os_reserve_bytes,
            m.available_reserve_bytes,
            m.comfortable_headroom_bytes,
            input.workspace_bytes,
        ]
        .contains(&0)
    {
        return Err(InvalidMemory);
    }
    // Deliberately conservative: charge all reserves to every ceiling, count
    // heap separately and never credit original weights as replaced/reclaimable.
    let reserved_bytes = [
        plan_peak(m, 1, false).ok_or(Overflow)?,
        m.heap_bytes,
        m.os_reserve_bytes,
        m.available_reserve_bytes.max(low),
        m.comfortable_headroom_bytes,
        KERNEL_WORKSPACE_BYTES,
        input.workspace_bytes,
    ]
    .into_iter()
    .try_fold(0u64, u64::checked_add)
    .ok_or(Overflow)?;
    let additional_pack_bytes = available
        .min(native)
        .saturating_sub(reserved_bytes)
        .min(input.requested_bytes)
        .min(MAX_PACK_BYTES);
    if additional_pack_bytes == 0 {
        return Err(NoRoom);
    }
    Ok(LabBudget {
        scope: scope.clone(),
        captured_at_ms: input.captured_at_ms,
        reserved_bytes,
        additional_pack_bytes,
    })
}
