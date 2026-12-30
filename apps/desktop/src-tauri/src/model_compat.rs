//! Model-training compatibility registry (Private Learning Engine Phase 3,
//! primitive N7, 2026-11-08).
//!
//! Honesty rules (plan §3A / §4-K):
//! - the registry is keyed by the BASE DIGEST (sha256 of the actual GGUF
//!   artifact), never by a model name, size or filename — two files that
//!   share a basename are different bases, period;
//! - base facts are read LIVE from the artifact on every build; no cached
//!   fact is ever displayed, and a field the artifact does not declare stays
//!   `None`/"not declared" — unknown metadata is UNKNOWN, never guessed
//!   (plan §3A-U7);
//! - `compat_check` refuses any adapter whose recorded base digest does not
//!   byte-match the base it is pointed at; NO name-derived compatibility
//!   exists anywhere in this module (verified by a same-name test).
//!
//! The persistent half of the registry is the ADAPTER table (kind-tagged
//! encrypted-vault MEMORY records, the `learning_*` storage convention).
//! Phase 4 fills it; Phase 3 ships the shape, the digest-only check and the
//! honest empty state.

use crate::documents;
use unoone_vault_core::{Record, RecordType, Vault};

pub const LEARNING_ADAPTER_KIND: &str = "learning_adapter";
/// Bump on a shape change; the loader accepts older schemas that still parse.
pub const LEARNING_ADAPTER_SCHEMA: u32 = 1;
pub const ADAPTER_STATUS_REGISTERED: &str = "registered";
pub const ADAPTER_STATUS_RETIRED: &str = "retired";

/// Facts read live from one GGUF artifact (N7). Every optional field is the
/// artifact's declaration — `None` means the artifact does not declare it,
/// which callers must surface as "unverified", never as a default.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct BaseFacts {
    pub artifact_path: String,
    /// sha256 of the artifact's bytes — the ONLY compatibility key.
    pub base_sha256: String,
    pub architecture: Option<String>,
    /// Raw `general.file_type` scalar from the header.
    pub file_type: Option<u32>,
    /// Display label for `file_type` (the scalar and the label disagree is
    /// impossible here: the label is rendered FROM the scalar; an unmapped
    /// value shows the raw number instead of a guess).
    pub quant_label: String,
    /// `tokenizer.ggml.model` — the tokenizer family the base was trained with.
    pub tokenizer_ggml_model: Option<String>,
    /// `tokenizer.ggml.tokens_count` — the vocabulary size, read not estimated.
    pub tokens_count: Option<u32>,
    pub native_context: Option<u32>,
    pub expert_count: Option<u32>,
    pub read_at: String,
}

/// One registered adapter binding (Phase 4 writes these; the registry shape
/// and digest rule live here in N7).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AdapterEntry {
    pub kind: String,
    pub schema: u32,
    /// Stable id for this (adapter artifact, base artifact) PAIR:
    /// `lad-` + 16 hex FNV-1a over both digests — rebinding the same
    /// adapter artifact to a different base is a different registry row.
    pub adapter_id: String,
    pub adapter_sha256: String,
    /// The base the adapter was trained against — digest, never a name.
    pub base_sha256: String,
    pub status: String,
    /// Free display label; NEVER compared in any compatibility decision.
    pub label: Option<String>,
    pub workspace: String,
    pub registered_at: String,
    pub updated_at: String,
}

/// UTC ISO-8601 now (module-local; matches the other learning modules).
pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339()
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The quant label for `general.file_type`. Values marked "unmapped" are
/// shown as the raw scalar — the GGUF spec's later identifiers are not
/// reproduced from memory here; the label is display-only and compatibility
/// NEVER derives from it (plan §3A-U2/U7: unknown ⇒ unknown ⇒ honest).
pub fn quant_label(file_type: Option<u32>) -> String {
    let Some(value) = file_type else {
        return "not declared".to_string();
    };
    // One llama_ftype table for both discovery and adapter inspection.
    let label = crate::gguf_meta::quant_label(Some(value));
    if label.starts_with("file_type ") {
        format!("{label} (unmapped)")
    } else {
        label
    }
}

/// Read ONE GGUF artifact's live facts: sha256 over the whole file (the
/// base-digest key) plus its header metadata. Honest errors on unreadable
/// or non-GGUF artifacts — the caller shows the message, never a default.
pub fn base_facts_from_artifact(path: &std::path::Path) -> Result<BaseFacts, String> {
    if path.is_dir() {
        return Err(format!(
            "{} is a folder, not a GGUF artifact",
            path.display()
        ));
    }
    let digest = crate::llama::ModelManager::sha256_file_runtime(path)?;
    let meta = crate::gguf_meta::read_metadata(path)?;
    Ok(BaseFacts {
        artifact_path: path.display().to_string(),
        base_sha256: digest.to_lowercase(),
        architecture: meta.architecture.clone(),
        file_type: meta.file_type,
        quant_label: quant_label(meta.file_type),
        tokenizer_ggml_model: meta.tokenizer_ggml_model.clone(),
        tokens_count: meta.tokens_count,
        native_context: meta.context_length,
        expert_count: meta.expert_count,
        read_at: now_iso(),
    })
}

/// Defect #10 (live-caught 2026-11-10, runs #6/#7): the pinned TRAIN leaf
/// trains ITS OWN base — the leaf's `base/config.json` `text_config` dims —
/// regardless of which artifact the dataset was bound to. An adapter
/// converted by the leaf therefore only ever attaches to an artifact whose
/// dims (embedding_length / block_count) match those dims. The two runs
/// proved the missing gate the hard way: a 2560-dim E4B artifact accepted
/// its run, trained, converted, and then the eval candidate leg died with
/// `tensor 'blk.0.attn_k.weight' has incorrect shape` 0.19 s after spawn —
/// the adapter was cut for the leaf's small 1536-dim base. Cure: read both
/// sides live at job start and refuse the mismatch — fail-closed in BOTH
/// unknown directions (unreadable leaf config, undeclared artifact metadata),
/// because an unprovable fit is not a fit.
///
/// The trainer leaf's training-base dims, read LIVE from
/// `<leaf_root>/base/config.json` (`text_config`). No cached value and no
/// default: an unreadable or incomplete config is an honest error.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct LeafBaseDims {
    pub architecture: String,
    pub hidden_size: u32,
    pub num_hidden_layers: u32,
    pub attention_heads: u32,
    pub key_value_heads: u32,
    pub global_head_dim: u32,
    pub vocab_size: u32,
}

pub fn read_leaf_base_dims(leaf_root: &std::path::Path) -> Result<LeafBaseDims, String> {
    let path = leaf_root.join("base").join("config.json");
    let err_open = |e: std::io::Error| {
        format!(
            "trainer-leaf base config unreadable at {}: {} — the training-base dims cannot be read, so compatibility cannot be proven",
            path.display(),
            e
        )
    };
    let bytes = std::fs::read(&path).map_err(err_open)?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| {
        format!(
            "trainer-leaf base config at {} is not valid JSON: {}",
            path.display(),
            e
        )
    })?;
    let text = v.get("text_config").ok_or_else(|| {
        format!(
            "trainer-leaf base config at {} declares no text_config — the training-base dims cannot be read, so compatibility cannot be proven",
            path.display()
        )
    })?;
    let read_dim = |name: &str| -> Result<u32, String> {
        match text.get(name).and_then(|x| x.as_u64()) {
            Some(v) if v > 0 => u32::try_from(v)
                .map_err(|_| format!("trainer-leaf base config: {} is out of range", name)),
            _ => Err(format!(
                "trainer-leaf base config at {} declares no usable {} — the training-base dims cannot be read, so compatibility cannot be proven",
                path.display(),
                name
            )),
        }
    };
    let architecture = v
        .get("model_type")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            format!(
                "trainer-leaf base config at {} declares no usable model_type — architecture compatibility cannot be proven",
                path.display()
            )
        })?;
    Ok(LeafBaseDims {
        architecture,
        hidden_size: read_dim("hidden_size")?,
        num_hidden_layers: read_dim("num_hidden_layers")?,
        attention_heads: read_dim("num_attention_heads")?,
        key_value_heads: read_dim("num_key_value_heads")?,
        global_head_dim: read_dim("global_head_dim")?,
        vocab_size: read_dim("vocab_size")?,
    })
}

/// The structural gate: the selected artifact must declare the same model
/// family, width, depth, attention geometry and vocabulary as the pinned
/// trainer base. This proves structural compatibility only, not identical
/// checkpoint lineage; the run remains bound to the selected artifact digest
/// and must pass the existing candidate-vs-base evaluation before registration.
/// Any missing or differing field refuses (unknown is never a pass).
pub fn verify_artifact_trains_leaf_base(
    meta: &crate::gguf_meta::GgufMeta,
    leaf: &LeafBaseDims,
    artifact_path: &str,
) -> Result<(), String> {
    let check_number = |name: &str, actual: Option<u32>, expected: u32| -> Result<(), String> {
        let actual = actual.ok_or_else(|| {
            format!(
                "training compatibility cannot be proven: artifact {} does not declare {}; the pinned trainer base requires {}, so training refuses",
                artifact_path, name, expected
            )
        })?;
        if actual != expected {
            return Err(format!(
                "training compatibility refused: artifact {} declares {}={}, but the pinned trainer base requires {}. This trainer is bound to its signed Gemma 4 E2B base; choose a structurally matching artifact or use a trainer validated for that model.",
                artifact_path, name, actual, expected
            ));
        }
        Ok(())
    };

    let architecture = meta.architecture.as_deref().ok_or_else(|| {
        format!(
            "training compatibility cannot be proven: artifact {} does not declare general.architecture; training refuses",
            artifact_path
        )
    })?;
    if architecture != leaf.architecture {
        return Err(format!(
            "training compatibility refused: artifact {} declares architecture={}, but the pinned trainer base requires architecture={}",
            artifact_path, architecture, leaf.architecture
        ));
    }
    check_number("embedding_length", meta.embedding_length, leaf.hidden_size)?;
    check_number("block_count", meta.block_count, leaf.num_hidden_layers)?;
    check_number(
        "attention.head_count",
        meta.head_count,
        leaf.attention_heads,
    )?;
    check_number(
        "attention.head_count_kv",
        meta.head_count_kv,
        leaf.key_value_heads,
    )?;
    check_number(
        "attention.key_length",
        meta.key_length,
        leaf.global_head_dim,
    )?;
    check_number(
        "tokenizer.ggml.tokens_count",
        meta.tokens_count,
        leaf.vocab_size,
    )?;
    Ok(())
}

pub fn valid_workspace(workspace: &str) -> bool {
    crate::learning_corrections::valid_workspace(workspace)
}

fn adapter_id(adapter_sha256: &str, base_sha256: &str) -> String {
    let mut h = 0u64;
    for b in adapter_sha256
        .bytes()
        .chain(std::iter::once(0x1f))
        .chain(base_sha256.bytes())
    {
        h = h.wrapping_mul(0x100000001b3).wrapping_add(u64::from(b));
    }
    format!("lad-{:016x}", h)
}

pub fn validate_adapter_entry(item: &AdapterEntry) -> Result<(), String> {
    if item.kind != LEARNING_ADAPTER_KIND || item.schema != LEARNING_ADAPTER_SCHEMA {
        return Err("kind/schema mismatch".to_string());
    }
    if !item.adapter_id.starts_with("lad-")
        || item.adapter_id.len() != 20
        || !item.adapter_id[4..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("adapter_id must be `lad-` + 16 hex characters".into());
    }
    if !is_sha256_hex(&item.adapter_sha256) {
        return Err("adapter_sha256 must be a 64-hex digest".into());
    }
    if !is_sha256_hex(&item.base_sha256) {
        return Err("base_sha256 must be a 64-hex digest".into());
    }
    if item.adapter_sha256 == item.base_sha256 {
        return Err("an adapter artifact must differ from its base artifact".into());
    }
    if item.status != ADAPTER_STATUS_REGISTERED && item.status != ADAPTER_STATUS_RETIRED {
        return Err(format!(
            "status must be '{}' or '{}'",
            ADAPTER_STATUS_REGISTERED, ADAPTER_STATUS_RETIRED
        ));
    }
    if let Some(label) = item.label.as_deref() {
        if label.len() > 128 {
            return Err("label must be at most 128 characters when given".into());
        }
    }
    if !valid_workspace(&item.workspace) {
        return Err(format!(
            "workspace must be '{}' or '{}'",
            crate::learning_corrections::WORKSPACE_PERSONAL,
            crate::learning_corrections::WORKSPACE_COMPANY
        ));
    }
    if item.registered_at.trim().is_empty() || item.updated_at.trim().is_empty() {
        return Err("registered_at and updated_at must be set".into());
    }
    Ok(())
}

/// The ONLY compatibility decision in the registry: byte equality of the
/// recorded base digest against the base the adapter is pointed at. An
/// adapter that is retired, or trained against a different digest, is
/// refused with the honest reason — the same artifact content under a
/// different filename NEVER passes.
pub fn compat_check(base_sha256: &str, adapter: &AdapterEntry) -> Result<(), String> {
    if !is_sha256_hex(base_sha256) {
        return Err("the base digest must be a 64-hex sha256".into());
    }
    validate_adapter_entry(adapter)?;
    if adapter.status != ADAPTER_STATUS_REGISTERED {
        return Err(format!(
            "Adapter is '{}' and cannot be checked against the base while it is not registered.",
            adapter.status
        ));
    }
    if adapter.base_sha256.ne(base_sha256.to_lowercase().as_str()) {
        return Err(format!(
            "Base digest mismatch: adapter {} was registered against base {}… not base {}… — compatibility is decided by the base DIGEST, never by a name.",
            adapter.adapter_id,
            &adapter.base_sha256[..12],
            &base_sha256.to_lowercase()[..12]
        ));
    }
    Ok(())
}

/// Build a fresh REGISTERED adapter entry (pure; vault write is the caller).
///
/// Phase 4's gated writer, deliberately NOT reachable from any UI command:
/// an adapter entry means "this adapter artifact was really trained against
/// this base" (plan §4-K), so only the owner-gated training gate (G1–G3)
/// may write one — a click in the app could otherwise fabricate a training
/// record. Phase 4 LANDED: training_job calls the trio (receipt 2026-11-25
/// dead-code doc-cleanup).
pub fn adapter_entry_new(
    adapter_sha256: &str,
    base_sha256: &str,
    label: Option<String>,
    workspace: &str,
) -> Result<AdapterEntry, String> {
    if !is_sha256_hex(adapter_sha256) {
        return Err("adapter_sha256 must be a 64-hex digest".into());
    }
    if !is_sha256_hex(base_sha256) {
        return Err("base_sha256 must be a 64-hex digest".into());
    }
    let now = now_iso();
    let item = AdapterEntry {
        kind: LEARNING_ADAPTER_KIND.to_string(),
        schema: LEARNING_ADAPTER_SCHEMA,
        adapter_id: adapter_id(adapter_sha256, base_sha256),
        adapter_sha256: adapter_sha256.to_lowercase(),
        base_sha256: base_sha256.to_lowercase(),
        status: ADAPTER_STATUS_REGISTERED.to_string(),
        label: label
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty()),
        workspace: workspace.to_string(),
        registered_at: now.clone(),
        updated_at: now,
    };
    validate_adapter_entry(&item)?;
    Ok(item)
}

/// One bounded scan over Memory records carrying the learning_adapter kind,
/// EXCLUDING tombstones. Foreign kinds and foreign payloads are skipped,
/// never invented.
pub fn scan_adapter_entries(
    vault_root: &std::path::Path,
    vault: &Vault,
) -> Vec<(String, AdapterEntry)> {
    const SCAN_LIMIT: usize = 8192;
    let mut out = Vec::new();
    for entry in documents::scan_record_metadata(vault_root)
        .into_iter()
        .take(SCAN_LIMIT)
    {
        if entry.tombstone || entry.record_type != RecordType::Memory {
            continue;
        }
        let Ok((record, plaintext)) = vault.read_record(&entry.record_id) else {
            continue;
        };
        if record.tombstone {
            continue;
        }
        let Ok(item) = serde_json::from_slice::<AdapterEntry>(&plaintext) else {
            continue;
        };
        if item.kind != LEARNING_ADAPTER_KIND {
            continue;
        }
        out.push((entry.record_id, item));
    }
    out
}

/// List the registry entries, newest-`updated_at`-wins per id, newest first.
pub fn load_adapter_entries_from_vault(
    vault_root: &std::path::Path,
    vault: &Vault,
) -> Vec<AdapterEntry> {
    let mut best: std::collections::HashMap<String, AdapterEntry> =
        std::collections::HashMap::new();
    for (_, item) in scan_adapter_entries(vault_root, vault) {
        match best.get(&item.adapter_id) {
            Some(current) if current.updated_at >= item.updated_at => {}
            _ => {
                best.insert(item.adapter_id.clone(), item);
            }
        }
    }
    let mut out: Vec<AdapterEntry> = best.into_values().collect();
    out.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then(a.adapter_id.cmp(&b.adapter_id))
    });
    out
}

/// Tombstone every active record carrying `adapter_id`. Bytes stay on disk.
pub fn remove_adapter_entry_from_vault(
    vault: &mut Vault,
    vault_root: &std::path::Path,
    adapter_id: &str,
) -> Result<usize, String> {
    let mut removed = 0;
    for (record_id, item) in scan_adapter_entries(vault_root, vault) {
        if item.adapter_id == adapter_id {
            vault
                .delete_record(&record_id, "DESKTOP", "learning-adapter-removed")
                .map_err(|e| format!("Adapter entry remove failed: {}", e))?;
            removed += 1;
        }
    }
    Ok(removed)
}

fn write_adapter_record(vault: &mut Vault, item: &AdapterEntry) -> Result<(), String> {
    let device_id = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop-unknown".to_string());
    let rec = Record::new(RecordType::Memory, "DESKTOP", &device_id);
    let content =
        serde_json::to_vec(item).map_err(|e| format!("Adapter entry encode failed: {}", e))?;
    vault
        .write_record(rec, &content)
        .map_err(|e| format!("Adapter entry write failed: {}", e))?;
    Ok(())
}

/// Save one adapter entry. Same (adapter, base) pair re-saved refreshes the
/// identity; the same adapter artifact against a DIFFERENT base is a
/// different row (its id changes) — nothing is silently rebound.
/// See the note on `adapter_entry_new` for why the writer trio stays
/// unwired until Phase 4's gated trainer lands.
pub fn save_adapter_entry_to_vault(
    vault: &mut Vault,
    vault_root: &std::path::Path,
    item: &AdapterEntry,
) -> Result<AdapterEntry, String> {
    validate_adapter_entry(item)?;
    let exists = scan_adapter_entries(vault_root, vault)
        .into_iter()
        .any(|(_, current)| current.adapter_id == item.adapter_id);
    if exists {
        let _ = remove_adapter_entry_from_vault(vault, vault_root, &item.adapter_id)?;
    }
    let fresh_item = item.clone();
    write_adapter_record(vault, &fresh_item)?;
    Ok(fresh_item)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_vault() -> (Vault, tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("temp vault dir");
        let vault_root = dir.path().join("UNOONE");
        Vault::create(&vault_root, b"model-compat-test-pw").expect("create test vault");
        let mut vault = Vault::open(&vault_root).expect("open test vault");
        vault
            .unlock(b"model-compat-test-pw")
            .expect("unlock test vault");
        (vault, dir, vault_root)
    }

    fn digest(seed: u8) -> String {
        format!("{:064x}", seed as u64)
    }

    fn fresh(adapter: u8, base: u8, label: Option<String>) -> AdapterEntry {
        adapter_entry_new(&digest(adapter), &digest(base), label, workspace_name())
            .expect("entry builds")
    }

    fn workspace_name() -> &'static str {
        crate::learning_corrections::WORKSPACE_PERSONAL
    }

    /// Minimal well-formed GGUF header (same builder shape as gguf_meta's
    /// tests; the struct is module-private there, so this is a local copy).
    const TEST_TYPE_F32: u32 = 6;
    const TEST_TYPE_STRING: u32 = 8;
    struct HeaderBuilder {
        buf: Vec<u8>,
        kv_count: u64,
    }
    impl HeaderBuilder {
        fn new() -> Self {
            let mut buf = Vec::new();
            buf.extend_from_slice(b"GGUF");
            buf.extend_from_slice(&3u32.to_le_bytes());
            buf.extend_from_slice(&0u64.to_le_bytes());
            buf.extend_from_slice(&0u64.to_le_bytes());
            HeaderBuilder { buf, kv_count: 0 }
        }
        fn string(&mut self, s: &str) {
            self.buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
            self.buf.extend_from_slice(s.as_bytes());
        }
        fn kv_str(&mut self, key: &str, value: &str) {
            self.string(key);
            self.buf.extend_from_slice(&TEST_TYPE_STRING.to_le_bytes());
            self.string(value);
            self.kv_count += 1;
        }
        fn kv_f32(&mut self, key: &str, value: f32) {
            self.string(key);
            self.buf.extend_from_slice(&TEST_TYPE_F32.to_le_bytes());
            self.buf.extend_from_slice(&value.to_le_bytes());
            self.kv_count += 1;
        }
        fn finish(self, path: &std::path::Path) {
            let mut buf = self.buf;
            let count_offset = 4 + 4 + 8;
            buf[count_offset..count_offset + 8].copy_from_slice(&self.kv_count.to_le_bytes());
            std::fs::write(path, &buf).expect("write test gguf");
        }
    }

    fn header_with_file_type(path: &std::path::Path, file_type: Option<f32>) {
        let mut b = HeaderBuilder::new();
        b.kv_str("general.architecture", "gemma4");
        if let Some(ft) = file_type {
            // Real-world shape: file_type is often typed F32; the parser
            // coalesces it into the U64 arm (Q8_0 == 7 in the spec).
            b.kv_f32("general.file_type", ft);
        }
        b.finish(path);
    }

    #[test]
    fn facts_com_from_a_real_artifact_file_and_quant_labels_render_honestly() {
        let dir = tempfile::tempdir().expect("temp");
        let p = dir.path().join("anything.gguf");
        header_with_file_type(&p, Some(7.0)); // Q8_0 in the spec
        let facts = base_facts_from_artifact(&p).expect("facts");
        assert_eq!(facts.base_sha256.len(), 64);
        assert_eq!(facts.architecture.as_deref(), Some("gemma4"));
        assert_eq!(facts.file_type, Some(7));
        assert_eq!(facts.quant_label, "Q8_0");
        // Undeclared metadata stays absent — never a default.
        assert_eq!(facts.tokenizer_ggml_model, None);
        assert_eq!(facts.tokens_count, None);
        // A folder is not an artifact; unreadable files fail honestly.
        let dir_name = dir.path().join("folder.gguf");
        std::fs::create_dir(&dir_name).expect("dir");
        assert!(base_facts_from_artifact(&dir_name).is_err());
        assert!(base_facts_from_artifact(&dir.path().join("missing.gguf")).is_err());
        // Unmapped values show the raw scalar, never an invented name.
        assert_eq!(quant_label(Some(96)), "file_type 96 (unmapped)");
        assert_eq!(quant_label(None), "not declared");
    }

    /// Defect #10 (runs #6/#7, live-caught 2026-11-10): the trainer-leaf
    /// structural gate — only a full declared architecture match passes;
    /// mismatches and unknown fields refuse.
    #[test]
    fn the_trainer_leaf_gate_refuses_shape_mismatches_and_unproven_fits() {
        let dir = tempfile::tempdir().expect("temp");
        let base_dir = dir.path().join("base");
        std::fs::create_dir_all(&base_dir).expect("base dir");
        std::fs::write(
            base_dir.join("config.json"),
            serde_json::json!({
                "model_type": "gemma4",
                "text_config": {
                    "hidden_size": 1536,
                    "num_hidden_layers": 35,
                    "num_attention_heads": 8,
                    "num_key_value_heads": 1,
                    "head_dim": 256,
                    "global_head_dim": 512,
                    "vocab_size": 262144
                }
            })
            .to_string(),
        )
        .expect("write config");
        let leaf = read_leaf_base_dims(dir.path()).expect("leaf dims read");
        assert_eq!(
            leaf,
            LeafBaseDims {
                architecture: "gemma4".into(),
                hidden_size: 1536,
                num_hidden_layers: 35,
                attention_heads: 8,
                key_value_heads: 1,
                global_head_dim: 512,
                vocab_size: 262144
            }
        );

        // Matching structural metadata (the small training model) pass.
        let mut ok = crate::gguf_meta::GgufMeta::default();
        ok.architecture = Some("gemma4".into());
        ok.embedding_length = Some(1536);
        ok.block_count = Some(35);
        ok.head_count = Some(8);
        ok.head_count_kv = Some(1);
        ok.key_length = Some(512);
        ok.tokens_count = Some(262144);
        verify_artifact_trains_leaf_base(&ok, &leaf, "small.gguf")
            .expect("matching structure passes");

        // Same width and depth are insufficient when the model family or
        // attention/vocabulary geometry differs.
        let mut wrong_arch = ok.clone();
        wrong_arch.architecture = Some("different_family".into());
        assert!(
            verify_artifact_trains_leaf_base(&wrong_arch, &leaf, "wrong-arch.gguf")
                .unwrap_err()
                .contains("architecture")
        );
        for (name, value) in [
            ("head_count", 12),
            ("head_count_kv", 2),
            ("key_length", 128),
            ("tokens_count", 200000),
        ] {
            let mut wrong_geometry = ok.clone();
            match name {
                "head_count" => wrong_geometry.head_count = Some(value),
                "head_count_kv" => wrong_geometry.head_count_kv = Some(value),
                "key_length" => wrong_geometry.key_length = Some(value),
                "tokens_count" => wrong_geometry.tokens_count = Some(value),
                _ => unreachable!(),
            }
            assert!(
                verify_artifact_trains_leaf_base(&wrong_geometry, &leaf, "wrong-shape.gguf")
                    .unwrap_err()
                    .contains(name)
            );
        }

        // The runs' real condition — a 2560-dim artifact — refuses with
        // both sides' measured numbers, never a softened message.
        let mut big = ok.clone();
        big.embedding_length = Some(2560);
        big.block_count = Some(34);
        let err = verify_artifact_trains_leaf_base(&big, &leaf, "big.gguf")
            .expect_err("mismatched dims refuse");
        assert!(err.contains("embedding_length=2560"), "{}", err);
        assert!(err.contains("requires 1536"), "{}", err);

        // Unknown artifact dims fail closed — unprovable is not a fit.
        let unknown = crate::gguf_meta::GgufMeta::default();
        let err = verify_artifact_trains_leaf_base(&unknown, &leaf, "u.gguf")
            .expect_err("undeclared architecture");
        assert!(err.contains("cannot be proven"), "{}", err);
        let mut no_blocks = ok.clone();
        no_blocks.block_count = None;
        let err = verify_artifact_trains_leaf_base(&no_blocks, &leaf, "u.gguf")
            .expect_err("undeclared block_count");
        assert!(err.contains("block_count"), "{}", err);
        for (name, clear) in [
            ("attention.head_count", 0),
            ("attention.head_count_kv", 1),
            ("attention.key_length", 2),
            ("tokenizer.ggml.tokens_count", 3),
        ] {
            let mut missing = ok.clone();
            match clear {
                0 => missing.head_count = None,
                1 => missing.head_count_kv = None,
                2 => missing.key_length = None,
                3 => missing.tokens_count = None,
                _ => unreachable!(),
            }
            let err = verify_artifact_trains_leaf_base(&missing, &leaf, "missing-field.gguf")
                .expect_err("missing architecture metadata refuses");
            assert!(err.contains(name), "{}", err);
        }

        // Unreadable leaf config fails closed and names the path's failure.
        let err = read_leaf_base_dims(&dir.path().join("absent")).expect_err("missing config");
        assert!(err.contains("unreadable"), "{}", err);
        let broken = dir.path().join("broken");
        std::fs::create_dir_all(broken.join("base")).expect("dir");
        std::fs::write(broken.join("base").join("config.json"), "{not json").expect("write");
        let err = read_leaf_base_dims(&broken).expect_err("not json");
        assert!(err.contains("not valid JSON"), "{}", err);
        let empty = dir.path().join("emptycfg");
        std::fs::create_dir_all(empty.join("base")).expect("dir");
        std::fs::write(empty.join("base").join("config.json"), "{}").expect("write");
        let err = read_leaf_base_dims(&empty).expect_err("no text_config");
        assert!(err.contains("text_config"), "{}", err);
    }

    #[test]
    fn compat_is_digest_only_and_same_name_same_size_never_match() {
        let adapter = fresh(11, 22, Some("probe".into()));
        assert_eq!(adapter.status, ADAPTER_STATUS_REGISTERED);
        // The exact digest pair it was registered against passes.
        compat_check(&digest(22), &adapter).expect("exact digest passes");
        // A DIFFERENT base with the same 12-char prefix shape and the same
        // NAME-shaped label never passes (no name matching anywhere).
        let other = digest(99);
        assert_ne!(other, digest(22));
        let err = compat_check(&other, &adapter).expect_err("different digest");
        assert!(err.contains("Base digest mismatch"), "{}", err);
        assert!(err.contains("never by a name"), "{}", err);
        // A retired adapter is refused before any comparison.
        let mut retired = adapter.clone();
        retired.status = ADAPTER_STATUS_RETIRED.to_string();
        let err = compat_check(&digest(22), &retired).expect_err("retired");
        assert!(err.contains("not registered"), "{}", err);
        // Malformed base digests refuse honestly.
        let err = compat_check("0123", &adapter).expect_err("bad base digest");
        assert!(err.contains("64-hex"), "{}", err);
    }

    #[test]
    fn registry_round_trip_rebinding_is_a_distinct_row_and_removal_tombstones() {
        let (mut vault, _dir, root) = test_vault();
        let entry = fresh(11, 22, None);
        let saved = save_adapter_entry_to_vault(&mut vault, &root, &entry).expect("save");
        assert_eq!(saved.adapter_id, entry.adapter_id);
        assert_eq!(
            saved.adapter_sha256, entry.adapter_sha256,
            "lowercase digest"
        );
        // The same pair re-saved refreshes the SAME row.
        save_adapter_entry_to_vault(&mut vault, &root, &entry).expect("re-save");
        assert_eq!(load_adapter_entries_from_vault(&root, &vault).len(), 1);
        // Same adapter artifact, DIFFERENT base → its own row, never a
        // silent rebind of the first.
        let rebound = adapter_entry_new(
            &digest(11),
            &digest(33),
            None,
            crate::learning_corrections::WORKSPACE_PERSONAL,
        )
        .expect("rebind builds");
        assert_ne!(rebound.adapter_id, entry.adapter_id);
        save_adapter_entry_to_vault(&mut vault, &root, &rebound).expect("rebind save");
        let loaded = load_adapter_entries_from_vault(&root, &vault);
        assert_eq!(loaded.len(), 2);
        // Removal tombstones; a re-register after removal is a fresh row.
        assert_eq!(
            remove_adapter_entry_from_vault(&mut vault, &root, &entry.adapter_id).expect("rm"),
            1
        );
        assert_eq!(load_adapter_entries_from_vault(&root, &vault).len(), 1);
        // Foreign Memory records are skipped, never invented.
        let mut foreign = fresh(55, 66, None);
        foreign.kind = "assistant_task".to_string();
        let rec = Record::new(RecordType::Memory, "DESKTOP", "test");
        vault
            .write_record(rec, &serde_json::to_vec(&foreign).unwrap())
            .expect("foreign write");
        assert_eq!(load_adapter_entries_from_vault(&root, &vault).len(), 1);
        // An absent id removes nothing, honestly.
        assert_eq!(
            remove_adapter_entry_from_vault(&mut vault, &root, "lad-never000000000")
                .expect("absent"),
            0
        );
    }

    #[test]
    fn validation_pins_digest_shapes_status_and_workspace() {
        let e = adapter_entry_new("nothex", &digest(1), None, workspace_name())
            .expect_err("bad adapter digest");
        assert!(e.contains("adapter_sha256"), "{}", e);
        let e = adapter_entry_new(&digest(1), "0", None, workspace_name())
            .expect_err("bad base digest");
        assert!(e.contains("base_sha256"), "{}", e);
        let e = adapter_entry_new(&digest(1), &digest(1), None, workspace_name())
            .expect_err("adapter equals base");
        assert!(e.contains("must differ"), "{}", e);
        let e = adapter_entry_new(
            &digest(1),
            &digest(2),
            None,
            crate::learning_corrections::WORKSPACE_COMPANY,
        )
        .expect("company workspace builds");
        assert_eq!(e.workspace, crate::learning_corrections::WORKSPACE_COMPANY);
        let e = adapter_entry_new(&digest(1), &digest(2), None, "firm-wide")
            .expect_err("bad workspace");
        assert!(e.contains("workspace"), "{}", e);
        let mut bad = fresh(5, 6, None);
        bad.status = "promoted_silently".to_string();
        assert!(validate_adapter_entry(&bad).is_err());
        let mut bad_id = fresh(5, 6, None);
        bad_id.adapter_id = "lsk-3333333333333333".to_string();
        assert!(
            validate_adapter_entry(&bad_id).is_err(),
            "foreign id shape refused"
        );
        let mut long_label = fresh(5, 6, None);
        long_label.label = Some("l".repeat(129));
        assert!(validate_adapter_entry(&long_label).is_err());
        // The pair-id derivation covers both digests (order matters too).
        let a = fresh(7, 8, None).adapter_id;
        let b = adapter_entry_new(
            &digest(8),
            &digest(7),
            None,
            crate::learning_corrections::WORKSPACE_PERSONAL,
        )
        .expect("swap builds")
        .adapter_id;
        assert_ne!(
            a, b,
            "(adapter, base) is ordered — swaps are different rows"
        );
    }

    /// Env-gated live probe (2026-11-08): point `UNOONE_GGUF_TEST_PATH` at
    /// an installed GGUF artifact to run this against a REAL file — records
    /// the real file_type / tokenizer / vocab values for the Stage-7a report
    /// and proves the base-facts read path end-to-end on a genuine header
    /// (big tokenizer arrays, real scalar shapes). Not a failure when unset.
    #[test]
    fn base_facts_probe_a_real_artifact_when_one_is_named() {
        let Ok(path) = std::env::var("UNOONE_GGUF_TEST_PATH") else {
            return;
        };
        let facts = base_facts_from_artifact(std::path::Path::new(&path))
            .expect("the real artifact must yield base facts");
        assert_eq!(facts.base_sha256.len(), 64);
        println!(
            "real artifact facts: arch={:?} file_type={:?} quant='{}' tokenizer={:?} vocab={:?} native_ctx={:?} experts={:?} path-sha begins '{}…'",
            facts.architecture,
            facts.file_type,
            facts.quant_label,
            facts.tokenizer_ggml_model,
            facts.tokens_count,
            facts.native_context,
            facts.expert_count,
            &facts.base_sha256[..12],
        );
    }
}
