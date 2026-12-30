//! Phase-4 Private Learning Engine (2026-11-08): the trainer runtime leaf.
//!
//! The trainer is an ISOLATED Python runtime staged in
//! `RUNTIMES\<OS>\TRAIN` — the established per-leaf pattern (EMBED, AUDIO,
//! VOICE, WHATSAPP). This module is the app's ONLY window into that leaf:
//! resolving it, verifying it, and launching its worker process under the
//! same discipline every other runtime lane lives under.
//!
//! Trust model (decision record `PHASE4-DECISION-RECORD-2026-11-08.md`):
//! the runtime leaf carries a digest manifest signed with the project's own
//! Ed25519 trainer key over the EXACT manifest body bytes (no JSON
//! reserialization, matching the RingVerifier discipline). The 32-byte
//! public key below is app-pinned configuration — changing it is an app
//! update, never a file the renderer can influence. Verification runs over
//! every listed entry (streamed SHA-256) at job start; `training_status`
//! verifies the manifest+signature plus the two hot files so the UI can
//! state honestly whether the runtime is present and verified.

use ring::signature::UnparsedPublicKey;
use ring::signature::ED25519;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The runtime leaf name under `RUNTIMES\<OS>`, following EMBED/AUDIO/VOICE.
pub(crate) const TRAINER_LEAF_NAME: &str = "TRAIN";
/// Signed digest manifest at the leaf's root.
pub(crate) const TRAINER_MANIFEST_NAME: &str = "trainer-manifest.json";
/// Ed25519 signature sidecar over the EXACT manifest body bytes (base64).
pub(crate) const TRAINER_MANIFEST_SIG_NAME: &str = "trainer-manifest.sig";

/// The project's Ed25519 TRAINER key — app-pinned trust configuration
/// (generated 2026-11-08 via scripts/catalog/generate_ed25519_keypair.mjs
/// into distribution/keys/trainer; raw 32-byte public key from its SPKI
/// DER). Rotation requires an app update, never a package file.
const TRAINER_PUBLIC_KEY_HEX: &str =
    "6119e398caa4fe0603a380dc7de290599612d644af86951d1bdbe80ac6f30d51";

/// The staged manifest carries one digest entry per runtime file (31k+ entries
/// for a full leaf ≈ 7 MB), so the bound is generous but still rejects a
/// planted multi-GB file. Verified by signature + per-entry hashes either way.
const MAX_MANIFEST_BYTES: usize = 32 * 1024 * 1024;
const MAX_SIG_BYTES: usize = 4096;

/// Signed, strict-decoded manifest of every staged runtime file.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TrainerRuntimeManifest {
    pub schema_version: u32,
    /// One entry per staged file, all paths RELATIVE to the leaf root in
    /// forward-slash form compared case-insensitively on Windows.
    pub entries: Vec<TrainerRuntimeEntry>,
    /// Identity/quality facts recorded at staging time, display-only.
    pub python_version: Option<String>,
    pub torch_build: Option<String>,
    pub created_at: String,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TrainerRuntimeEntry {
    /// Relative, forward-slash path from the leaf root.
    pub path: String,
    /// Lower-case hex SHA-256 of the staged bytes.
    pub sha256: String,
    /// `python` | `library` | `worker` | `tool` | `base` | `config`.
    pub kind: String,
    pub size_bytes: u64,
}

/// What a verified runtime resolves to.
#[derive(Debug, Clone, Serialize)]
pub struct TrainerRuntimeResolved {
    pub leaf_root: String,
    pub python_exe: String,
    pub worker_py: String,
    pub entries: usize,
    pub manifest_sha256: String,
    pub python_version: Option<String>,
    pub torch_build: Option<String>,
}

/// Strict-decode the manifest body; `deny_unknown_fields` keeps the
/// envelope from carrying anything the verifier never agreed to.
pub(crate) fn decode_manifest(body: &[u8]) -> Result<TrainerRuntimeManifest, String> {
    if body.len() > MAX_MANIFEST_BYTES {
        return Err("trainer runtime manifest exceeds its byte bound".to_owned());
    }
    serde_json::from_slice(body).map_err(|e| format!("trainer runtime manifest malformed: {e}"))
}

/// Verify an Ed25519 signature over the EXACT manifest body bytes with the
/// app-pinned trainer key. Signature is base64, decoded strictly.
pub(crate) fn verify_manifest_signature(body: &[u8], sig_b64: &str) -> Result<(), String> {
    if sig_b64.len() > MAX_SIG_BYTES {
        return Err("trainer manifest signature exceeds its byte bound".to_owned());
    }
    use base64::Engine;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(sig_b64.trim())
        .map_err(|_| "trainer manifest signature is not valid base64".to_owned())?;
    if raw.len() != 64 {
        return Err("trainer manifest signature has the wrong length".to_owned());
    }
    let key_raw = decode_trainer_public_key()?;
    UnparsedPublicKey::new(&ED25519, &key_raw)
        .verify(body, &raw)
        .map_err(|_| {
            "trainer manifest signature does not verify against the app-pinned key".to_owned()
        })
}

fn decode_trainer_public_key() -> Result<[u8; 32], String> {
    let raw = hex::decode(TRAINER_PUBLIC_KEY_HEX)
        .map_err(|_| "app-pinned trainer key is malformed".to_owned())?;
    let mut key = [0u8; 32];
    if raw.len() != 32 {
        return Err("app-pinned trainer key has the wrong length".to_owned());
    }
    key.copy_from_slice(&raw);
    Ok(key)
}

/// The runtime leaf's root for this vault, per-OS (EMBED pattern).
pub(crate) fn trainer_runtime_dir(vault_root: &str) -> PathBuf {
    let os_dir = if cfg!(target_os = "windows") {
        "WINDOWS"
    } else if cfg!(target_os = "macos") {
        "MACOS"
    } else {
        "LINUX"
    };
    PathBuf::from(vault_root)
        .join("RUNTIMES")
        .join(os_dir)
        .join(TRAINER_LEAF_NAME)
}

pub(crate) fn decode_sha256_hex(value: &str) -> Result<[u8; 32], String> {
    let raw = hex::decode(value.trim()).map_err(|_| format!("digest '{}' is not hex", value))?;
    if raw.len() != 32 {
        return Err(format!("digest '{}' is not a SHA-256 digest", value));
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&raw);
    Ok(out)
}

/// Streamed SHA-256 of a leaf file. Traversal/symlink discipline: the
/// resolved path must be a regular file under `root` (the manifest only
/// carries relative paths, and a `..`-carrying path can never resolve
/// under the leaf).
fn hash_leaf_file(vault_root: &str, relative: &str, expected_size: u64) -> Result<String, String> {
    if relative.is_empty()
        || relative.starts_with('/')
        || relative.contains('\\')
        || relative.contains(':')
        || relative
            .split('/')
            .any(|comp| comp.is_empty() || comp == ".")
        || relative.contains("..")
    {
        return Err(format!(
            "manifest entry path '{}' is not leaf-relative",
            relative
        ));
    }
    let root = trainer_runtime_dir(vault_root);
    let path = root.join(relative);
    if crate::provisioning::safe_regular_file(&path).is_err() {
        return Err(format!("runtime file '{}' is not a regular file", relative));
    }
    let file = fs::File::open(&path)
        .map_err(|e| format!("runtime file '{}' unreadable: {}", relative, e))?;
    if file.metadata().map_err(|e| e.to_string())?.len() != expected_size {
        return Err(format!(
            "runtime file '{relative}' differs from its signed size"
        ));
    }
    // Enforce the signed bound on the handle even if the file grows during a preview.
    let mut file = file.take(expected_size.saturating_add(1));
    let mut measured = 0u64;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 512 * 1024];
    loop {
        let n = file
            .read(&mut buffer)
            .map_err(|e| format!("runtime file '{}' unreadable: {}", relative, e))?;
        if n == 0 {
            break;
        }
        measured += n as u64;
        hasher.update(&buffer[..n]);
    }
    if measured != expected_size {
        return Err("Trainer file size changed during verification.".into());
    }
    Ok(hex::encode(hasher.finalize()))
}

/// FULL verification: signature over the manifest body, then every entry
/// re-hashed off disk. Called at job start (the once-per-job cost).
pub(crate) fn verify_runtime_full(vault_root: &str) -> Result<TrainerRuntimeResolved, String> {
    let resolved_base = read_signed_manifest(vault_root)?;
    for entry in &resolved_base.1.entries {
        // The digest must BE a SHA-256 digest (a malformed entry never
        // sneaks through a string comparison).
        decode_sha256_hex(&entry.sha256)
            .map_err(|e| format!("manifest entry '{}': {}", entry.path, e))?;
        let actual = hash_leaf_file(vault_root, &entry.path, entry.size_bytes)?;
        if !actual.eq_ignore_ascii_case(entry.sha256.trim()) {
            return Err(format!(
                "trainer runtime file '{}' does not match its verified digest (staged bytes changed or corrupted)",
                entry.path
            ));
        }
    }
    finished_resolution(vault_root, resolved_base.0, resolved_base.1)
}

/// Verify only the signed trainer-base config before the expensive full
/// runtime scan. This is a fail-fast compatibility aid, never an admission
/// shortcut: a compatible result must still pass `verify_runtime_full`
/// before a job can start.
pub(crate) fn verify_base_config(vault_root: &str) -> Result<PathBuf, String> {
    let (_, manifest) = read_signed_manifest(vault_root)?;
    let entry = unique_base_config_entry(&manifest)?;
    decode_sha256_hex(&entry.sha256)
        .map_err(|e| format!("trainer base config manifest entry: {e}"))?;
    if entry.size_bytes == 0 || entry.size_bytes > 4 * 1024 * 1024 {
        return Err("Trainer base config outside bounded inspection limits.".into());
    }
    let actual = hash_leaf_file(vault_root, &entry.path, entry.size_bytes)?;
    if !actual.eq_ignore_ascii_case(entry.sha256.trim()) {
        return Err(
            "trainer base config does not match its signed runtime digest; training is refused"
                .into(),
        );
    }
    Ok(trainer_runtime_dir(vault_root))
}

fn unique_base_config_entry(
    manifest: &TrainerRuntimeManifest,
) -> Result<&TrainerRuntimeEntry, String> {
    let mut entries = manifest
        .entries
        .iter()
        .filter(|entry| entry.path.eq_ignore_ascii_case("base/config.json"));
    let entry = entries
        .next()
        .ok_or("trainer runtime manifest has no base/config.json entry")?;
    if entries.next().is_some() {
        return Err("trainer runtime manifest has duplicate base/config.json entries".into());
    }
    if entry.kind != "base" {
        return Err("trainer runtime base/config.json entry has an unexpected kind".into());
    }
    Ok(entry)
}

/// FAST verification for status reads: manifest + signature + the two hot
/// files (the interpreter and the worker). Honest wording on the UI states
/// exactly what was verified.
pub(crate) fn verify_runtime_hot(vault_root: &str) -> Result<TrainerRuntimeResolved, String> {
    let (manifest_sha, manifest) = read_signed_manifest(vault_root)?;
    let python_entry = manifest
        .entries
        .iter()
        .find(|e| e.kind == "python")
        .ok_or("trainer runtime manifest lists no python interpreter")?;
    let worker_entry = manifest
        .entries
        .iter()
        .find(|e| e.kind == "worker")
        .ok_or("trainer runtime manifest lists no trainer worker")?;
    for entry in [python_entry, worker_entry] {
        if entry.size_bytes == 0 || entry.size_bytes > 32 * 1024 * 1024 {
            return Err("Trainer interpreter or worker outside bounded inspection limits.".into());
        }
        decode_sha256_hex(&entry.sha256)
            .map_err(|e| format!("manifest entry '{}': {}", entry.path, e))?;
        let actual = hash_leaf_file(vault_root, &entry.path, entry.size_bytes)?;
        if !actual.eq_ignore_ascii_case(entry.sha256.trim()) {
            return Err(format!(
                "trainer runtime file '{}' does not match its verified digest",
                entry.path
            ));
        }
    }
    finished_resolution(vault_root, manifest_sha, manifest)
}

/// The status envelope's runtime block: the resolved runtime FLATTENED with
/// `provisioned: true`. The frontend contract (`lib/learning.ts`) distinguishes
/// a resolved runtime from an honest unprovisioned reply by that marker — a
/// bare `TrainerRuntimeResolved` serialization carries no `provisioned` field
/// and would render a fully verified runtime in the missing branch.
pub(crate) fn resolved_json(resolved: &TrainerRuntimeResolved) -> serde_json::Value {
    match serde_json::to_value(resolved) {
        Ok(serde_json::Value::Object(mut map)) => {
            map.insert("provisioned".to_owned(), serde_json::Value::Bool(true));
            serde_json::Value::Object(map)
        }
        // Any serialization surprise fails CLOSED: the UI keeps showing the
        // missing/runtime-not-staged branch with the reason, never a bare ok.
        _ => serde_json::json!({
            "provisioned": false,
            "reason": "trainer runtime status could not be serialized",
        }),
    }
}

fn read_signed_manifest(vault_root: &str) -> Result<(String, TrainerRuntimeManifest), String> {
    let root = trainer_runtime_dir(vault_root);
    let manifest_path = root.join(TRAINER_MANIFEST_NAME);
    let sig_path = root.join(TRAINER_MANIFEST_SIG_NAME);
    if crate::provisioning::safe_regular_file(&manifest_path).is_err() {
        return Err("trainer runtime is not provisioned on this machine".to_owned());
    }
    if crate::provisioning::safe_regular_file(&sig_path).is_err() {
        return Err("trainer runtime signature sidecar is missing".to_owned());
    }
    let body = bounded_read(&manifest_path, MAX_MANIFEST_BYTES)?;
    let sig_bytes = bounded_read(&sig_path, MAX_SIG_BYTES)?;
    let sig = String::from_utf8(sig_bytes)
        .map_err(|_| "trainer manifest signature is not UTF-8".to_owned())?;
    verify_manifest_signature(&body, &sig)?;
    let manifest = decode_manifest(&body)
        .map_err(|e| format!("trainer runtime manifest failed verification: {e}"))?;
    if manifest.schema_version != 1 {
        return Err(format!(
            "trainer runtime manifest schema {} is not 1 (unsupported)",
            manifest.schema_version
        ));
    }
    let digest: [u8; 32] = Sha256::digest(&body).into();
    Ok((hex::encode(digest), manifest))
}

fn bounded_read(path: &Path, max: usize) -> Result<Vec<u8>, String> {
    let file = fs::File::open(path).map_err(|e| format!("{} unreadable: {}", path.display(), e))?;
    let mut bytes = Vec::new();
    file.take((max + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{} unreadable: {}", path.display(), e))?;
    if bytes.len() > max {
        return Err(format!("{} exceeds its byte bound", path.display()));
    }
    Ok(bytes)
}

fn finished_resolution(
    vault_root: &str,
    manifest_sha256: String,
    manifest: TrainerRuntimeManifest,
) -> Result<TrainerRuntimeResolved, String> {
    let python_entry = manifest
        .entries
        .iter()
        .find(|e| e.kind == "python")
        .ok_or("trainer runtime manifest lists no python interpreter")?;
    let worker_entry = manifest
        .entries
        .iter()
        .find(|e| e.kind == "worker")
        .ok_or("trainer runtime manifest lists no trainer worker")?;
    Ok(TrainerRuntimeResolved {
        leaf_root: trainer_runtime_dir(vault_root).display().to_string(),
        python_exe: python_entry.path.clone(),
        worker_py: worker_entry.path.clone(),
        entries: manifest.entries.len(),
        manifest_sha256,
        python_version: manifest.python_version.clone(),
        torch_build: manifest.torch_build.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    fn sig_over(body: &[u8]) -> String {
        // Test convenience: sign with the pinned public key's COUNTERPART is
        // impossible here, so negative tests only; positive-signature tests
        // live in the staged-runtime contract (scripts use the private key).
        let _ = body;
        String::from("nonsignature")
    }

    #[test]
    fn empty_staged_digests_refuse() {
        assert!(decode_sha256_hex("zz").is_err());
        assert!(decode_sha256_hex(&"00".repeat(31)).is_err());
        assert!(decode_sha256_hex(&"ab".repeat(32)).is_ok());
    }

    #[test]
    fn manifest_paths_must_be_leaf_relative_forward_slash() {
        // hash_leaf_file on a non-existent vault root fails for a VALID
        // relative path; the traversal/absolute forms must fail with the
        // path error, never a file error.
        let bogus = "C:\\tmp\\evil";
        let err = hash_leaf_file("definitely-missing-vault", bogus, 1).unwrap_err();
        assert!(err.contains("not leaf-relative"), "got: {err}");
        let err = hash_leaf_file("definitely-missing-vault", "a/../b.txt", 1).unwrap_err();
        assert!(err.contains("not leaf-relative"), "got: {err}");
        let err = hash_leaf_file("definitely-missing-vault", "/abs.txt", 1).unwrap_err();
        assert!(err.contains("not leaf-relative"), "got: {err}");
        let err = hash_leaf_file("definitely-missing-vault", "a//b.txt", 1).unwrap_err();
        assert!(err.contains("not leaf-relative"), "got: {err}");
    }

    #[test]
    fn signed_file_size_is_checked_on_the_open_handle() {
        let root = tempfile::tempdir().unwrap();
        let vault = root.path().to_str().unwrap();
        let leaf = trainer_runtime_dir(vault);
        fs::create_dir_all(&leaf).unwrap();
        fs::write(leaf.join("metadata"), b"abc").unwrap();
        assert!(hash_leaf_file(vault, "metadata", 2).is_err());
        assert!(hash_leaf_file(vault, "metadata", 4).is_err());
        assert_eq!(
            hash_leaf_file(vault, "metadata", 3).unwrap(),
            hex::encode(Sha256::digest(b"abc"))
        );
    }

    #[test]
    fn quick_base_config_lookup_requires_one_signed_manifest_entry() {
        let entry = TrainerRuntimeEntry {
            path: "base/config.json".into(),
            sha256: "ab".repeat(32),
            kind: "base".into(),
            size_bytes: 10,
        };
        let manifest = |entries| TrainerRuntimeManifest {
            schema_version: 1,
            entries,
            python_version: None,
            torch_build: None,
            created_at: "test".into(),
            note: "test".into(),
        };
        assert_eq!(
            unique_base_config_entry(&manifest(vec![entry.clone()])).expect("one base config"),
            &entry
        );
        assert!(unique_base_config_entry(&manifest(vec![]))
            .unwrap_err()
            .contains("no base/config.json"));
        assert!(
            unique_base_config_entry(&manifest(vec![entry.clone(), entry.clone()]))
                .unwrap_err()
                .contains("duplicate")
        );
        let mut wrong_kind = entry;
        wrong_kind.kind = "library".into();
        assert!(unique_base_config_entry(&manifest(vec![wrong_kind]))
            .unwrap_err()
            .contains("unexpected kind"));
    }

    #[test]
    fn resolved_json_carries_the_provisioned_marker() {
        // The frontend contract keys the OK branch on `provisioned: true`
        // (learning.ts); a bare struct serialization would omit it and a
        // verified runtime would render as missing. Fail-closed is asserted
        // too: any non-object value becomes an honest unprovisioned reply.
        let resolved = TrainerRuntimeResolved {
            leaf_root: "C:\\vault\\RUNTIMES\\WINDOWS\\TRAIN".to_owned(),
            python_exe: "python/python.exe".to_owned(),
            worker_py: "trainer_worker.py".to_owned(),
            entries: 31097,
            manifest_sha256: "ab".repeat(32),
            python_version: Some("3.12.10".to_owned()),
            torch_build: Some("2.8.0+cu128".to_owned()),
        };
        let v = resolved_json(&resolved);
        assert_eq!(v["provisioned"], serde_json::json!(true));
        assert_eq!(v["entries"], serde_json::json!(31097));
        assert_eq!(v["manifest_sha256"], serde_json::json!(("ab".repeat(32))));
        assert_eq!(
            v["leaf_root"],
            serde_json::json!("C:\\vault\\RUNTIMES\\WINDOWS\\TRAIN")
        );
    }

    #[test]
    fn signature_discipline() {
        // Wrong-length base64 and non-base64 are refused before any verify.
        assert!(verify_manifest_signature(b"x", "####").is_err());
        assert!(verify_manifest_signature(b"x", &sig_over(b"x")).is_err());
        // An honest base64 blob of the wrong byte length refuses.
        assert!(verify_manifest_signature(
            b"x",
            &base64::engine::general_purpose::STANDARD.encode([0u8; 63])
        )
        .is_err());
        // A well-formed 64-byte signature that is not the pinned key's
        // signature over these bytes REFUSES (no trust without the key).
        assert!(verify_manifest_signature(
            b"x",
            &base64::engine::general_purpose::STANDARD.encode([0u8; 64])
        )
        .is_err());
    }
}
