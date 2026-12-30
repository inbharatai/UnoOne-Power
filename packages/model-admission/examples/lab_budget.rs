//! Disposable local accounting only. Reads one LabInput JSON from stdin.
use std::{
    io::{self, Read},
    time::{SystemTime, UNIX_EPOCH},
};
use unoone_model_admission::{
    decode,
    smartcore::{experimental_pack_budget, Isa, LabInput},
    MAX_WIRE_BYTES,
};

fn hardware() -> Option<Isa> {
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::is_x86_feature_detected as has;
        if has!("avx2") && has!("f16c") && has!("fma") && has!("avx") {
            if has!("avx512f") && has!("avx512vl") && has!("avx512vnni") {
                return Some(Isa::Vnni);
            }
            return Some(Isa::Avx2);
        }
    }
    None
}
fn main() -> Result<(), String> {
    let mut bytes = Vec::new();
    io::stdin()
        .take(MAX_WIRE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let input: LabInput = decode(&bytes).map_err(|e| format!("{e:?}"))?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis()
        .try_into()
        .map_err(|_| "clock overflow")?;
    let budget =
        experimental_pack_budget(&input, hardware(), now).map_err(|e| format!("off: {e:?}"))?;
    println!("{}", serde_json::json!({"lab_only":true,"budget":budget}));
    Ok(())
}
