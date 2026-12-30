//! Calibration for an external controlled runtime. This module never loads or
//! admits models and never promotes an unverified server binary.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Path {
    Stock,
    Avx2,
    Vnni,
}
pub fn features() -> Vec<&'static str> {
    #[cfg(target_arch = "x86_64")]
    {
        return [
            ("avx2", std::is_x86_feature_detected!("avx2")),
            ("fma", std::is_x86_feature_detected!("fma")),
            ("f16c", std::is_x86_feature_detected!("f16c")),
            ("avx512f", std::is_x86_feature_detected!("avx512f")),
            ("avx512vl", std::is_x86_feature_detected!("avx512vl")),
            ("avx512vnni", std::is_x86_feature_detected!("avx512vnni")),
        ]
        .into_iter()
        .filter_map(|(name, ok)| ok.then_some(name))
        .collect();
    }
    #[cfg(not(target_arch = "x86_64"))]
    Vec::new()
}
pub fn ceiling(f: &[&str]) -> Path {
    let all = |names: &[&str]| names.iter().all(|n| f.contains(n));
    if !all(&["f16c", "avx2", "fma"]) {
        Path::Stock
    } else if all(&["avx512f", "avx512vl", "avx512vnni"]) {
        Path::Vnni
    } else {
        Path::Avx2
    }
}
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Key<'a> {
    pub host: &'a str,
    pub isa: Path,
    pub build_sha: [u8; 32],
    pub model_sha: [u8; 32],
    pub architecture: &'a str,
    pub contract: &'a str,
    pub rows: u32,
    pub cols: u32,
    pub k: u8,
    pub threads: u16,
    pub ram_pressure_bucket: u8,
    pub strides: [u64; 3],
}
pub struct Evidence<'a> {
    pub key: Key<'a>,
    pub path: Path,
    pub byte_match: bool,
    pub full_model_pass: bool,
    pub baseline_ns: u64,
    pub candidate_ns: u64,
    pub peak_extra_bytes: u64,
    pub quarantined: bool,
}
/// Called only with data produced by trusted qualification, never from IPC.
pub fn qualified(key: &Key<'_>, extra_budget: u64, records: &[Evidence<'_>]) -> Path {
    let stock = Path::Stock;
    if key.host.is_empty()
        || key.architecture.is_empty()
        || key.model_sha == [0; 32]
        || key.build_sha == [0; 32]
        || key.contract != "Q4_0/Q8_0:x8i4"
        || key.threads == 0
        || key.ram_pressure_bucket > 100
        || key.rows == 0
        || key.rows > 1048576
        || key.cols == 0
        || key.cols > 131072
        || key.cols % 32 != 0
        || !(1..=8).contains(&key.k)
        || key.strides[0] < key.cols as u64 / 32 * 18
        || key.strides[1] < key.cols as u64 / 32 * 34
        || key.strides[2] < key.rows as u64 * 4
    {
        return stock;
    }
    let valid = |r: &Evidence<'_>| {
        !r.quarantined
            && r.byte_match
            && r.full_model_pass
            && r.peak_extra_bytes <= extra_budget
            && r.candidate_ns > 0
            && r.candidate_ns < r.baseline_ns
    };
    records
        .iter()
        .filter(|r| {
            &r.key == key
                && r.path != stock
                && (r.path == key.isa || key.isa == Path::Vnni && r.path == Path::Avx2)
                && valid(r)
                && !records
                    .iter()
                    .any(|other| other.key == r.key && other.path == r.path && !valid(other))
        })
        .min_by_key(|r| r.candidate_ns)
        .map_or(stock, |r| r.path)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn isa() {
        assert_eq!(ceiling(&[]), Path::Stock);
        assert_eq!(ceiling(&["avx512vnni"]), Path::Stock);
        assert_eq!(ceiling(&["avx2", "f16c", "fma"]), Path::Avx2);
        println!("{:?}", features());
    }
    #[test]
    fn calibration() {
        let k = Key {
            host: "fixture",
            isa: Path::Vnni,
            build_sha: [2; 32],
            model_sha: [3; 32],
            architecture: "dense",
            contract: "Q4_0/Q8_0:x8i4",
            rows: 8,
            cols: 32,
            k: 1,
            threads: 1,
            ram_pressure_bucket: 20,
            strides: [18, 34, 32],
        };
        let good = || Evidence {
            key: k.clone(),
            path: Path::Vnni,
            byte_match: true,
            full_model_pass: true,
            baseline_ns: 21,
            candidate_ns: 18,
            peak_extra_bytes: 80,
            quarantined: false,
        };
        assert_eq!(qualified(&k, 80, &[good()]), Path::Vnni);
        assert_eq!(qualified(&k, 79, &[good()]), Path::Stock);
        assert_eq!(
            qualified(
                &k,
                80,
                &[
                    good(),
                    Evidence {
                        quarantined: true,
                        ..good()
                    }
                ]
            ),
            Path::Stock
        );
        assert_eq!(
            qualified(
                &k,
                80,
                &[Evidence {
                    candidate_ns: 22,
                    ..good()
                }]
            ),
            Path::Stock
        );
        assert_eq!(
            qualified(
                &k,
                80,
                &[Evidence {
                    full_model_pass: false,
                    ..good()
                }]
            ),
            Path::Stock
        );
        assert_eq!(
            qualified(
                &Key {
                    threads: 2,
                    ..k.clone()
                },
                80,
                &[good()]
            ),
            Path::Stock
        );
        assert_eq!(
            qualified(
                &Key {
                    contract: "Q4_K_M",
                    ..k.clone()
                },
                80,
                &[good()]
            ),
            Path::Stock
        );
    }
}
