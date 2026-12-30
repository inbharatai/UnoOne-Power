use unoone_model_admission::{decode, smartcore::*, Observation::*, MAX_PROBE_AGE_MS};
const NOW: u64 = 100_000;
fn input() -> LabInput {
    decode(include_bytes!("fixtures/smartcore-lab.json")).unwrap()
}
fn estimate(i: &LabInput) -> Result<LabBudget, Denied> {
    experimental_pack_budget(i, Some(Isa::Vnni), NOW)
}
#[test]
fn reserves_full_peak_and_caps_by_smallest_limit() {
    let mut i = input();
    // seven peak components, heap, OS, 2 MiB low threshold, comfort, extra workspace
    let reserve = (13 << 20) + 74 * 8 * 4096;
    let b = estimate(&i).unwrap();
    assert_eq!(b.reserved_bytes, reserve);
    assert_eq!(b.additional_pack_bytes, i.requested_bytes);
    i.requested_bytes = u64::MAX;
    assert_eq!(estimate(&i).unwrap().additional_pack_bytes, 512 << 20);
    i.native_budget_bytes = Detected(reserve + 31);
    assert_eq!(estimate(&i).unwrap().additional_pack_bytes, 31);
    i.available_ram_bytes = Detected(reserve + 3);
    assert_eq!(estimate(&i).unwrap().additional_pack_bytes, 3);
    i.memory.available_reserve_bytes = (2 << 20) + 3;
    assert_eq!(estimate(&i), Err(Denied::NoRoom));
    i.available_ram_bytes = Detected(1);
    assert_eq!(estimate(&i), Err(Denied::NoRoom));
}
#[test]
fn bad_probe_or_plan_cannot_supply_bytes() {
    let bad: [fn(&mut LabInput); 10] = [
        |i| i.available_ram_bytes = Unknown,
        |i| i.available_ram_bytes = Estimated(u64::MAX),
        |i| i.total_ram_bytes = Detected(1),
        |i| i.native_budget_bytes = Detected(0),
        |i| i.memory.provenance = Unknown,
        |i| i.memory.peak_vram_bytes = 1,
        |i| i.memory.kv_ram_bytes = 0,
        |i| i.workspace_bytes = 0,
        |i| i.memory.runtime_ram_bytes = 0,
        |i| i.low_memory_threshold_bytes = Unknown,
    ];
    for mutate in bad {
        let mut i = input();
        mutate(&mut i);
        assert_eq!(estimate(&i), Err(Denied::InvalidMemory));
    }
    let mut i = input();
    i.workspace_bytes = u64::MAX;
    assert_eq!(estimate(&i), Err(Denied::Overflow));
    let mut i = input();
    i.memory.weights_ram_bytes = u64::MAX;
    assert_eq!(estimate(&i), Err(Denied::Overflow));
}
#[test]
fn exact_proof_and_context_only() {
    let bad: [fn(&mut LabInput); 6] = [
        |i| i.proof.model_sha256 = "c".repeat(64),
        |i| i.observed.runtime_sha256 = "d".repeat(64),
        |i| i.proof.isa = Isa::Vnni,
        |i| i.memory.context_tokens += 1,
        |i| i.memory.kv_format.clear(),
        |i| {
            i.observed.model_sha256 = "0".repeat(64);
            i.proof = i.observed.clone();
        },
    ];
    for mutate in bad {
        let mut i = input();
        mutate(&mut i);
        assert_eq!(estimate(&i), Err(Denied::Identity));
    }
}
#[test]
fn opt_in_eligibility_hardware_and_freshness_required() {
    let mut i = input();
    assert_eq!(
        experimental_pack_budget(&i, None, NOW),
        Err(Denied::UnsupportedIsa)
    );
    i.observed.isa = Isa::Vnni;
    i.proof = i.observed.clone();
    assert_eq!(
        experimental_pack_budget(&i, Some(Isa::Avx2), NOW),
        Err(Denied::UnsupportedIsa)
    );
    i.captured_at_ms = NOW + 1;
    assert_eq!(estimate(&i), Err(Denied::StaleProbe));
    i.captured_at_ms = NOW - MAX_PROBE_AGE_MS - 1;
    assert_eq!(estimate(&i), Err(Denied::StaleProbe));
    i.captured_at_ms = NOW;
    i.eligible_now = false;
    assert_eq!(estimate(&i), Err(Denied::NotEligible));
    i.eligible_now = true;
    i.requested_bytes = 0;
    assert_eq!(estimate(&i), Err(Denied::NotEligible));
}
