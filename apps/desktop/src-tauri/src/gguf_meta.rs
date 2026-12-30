#![allow(dead_code)]
//! GGUF artifact metadata + host-adaptive context budgets.
//!
//! Universal-adaptive context (2026-10-02): the tool's usable context must
//! follow the *loaded model artifact's* trained context and the *measured
//! host*, not fixed numbers. Before this module, `ModelInfo.context_length`
//! was hardcoded (8192/4096) and the config ladder (4096/16384/32768) was
//! never checked against the model — a request above the trained context
//! would have been silently accepted by the UI and failed (or wrapped) in
//! llama-server.
//!
//! This module reads the GGUF header (v2/v3) directly — no llama.cpp
//! dependency, no guessing from filenames. Every field is optional and
//! honest: if the artifact does not declare it, the derivation says so
//! instead of pretending a value.

use std::io::Read;
use std::path::Path;

/// Metadata the budget derivation needs, read from the artifact itself.
///
/// Unverified/unread artifacts yield `Err` — callers fall back to
/// conservative declared defaults and MUST mark the value as unverified.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GgufMeta {
    pub architecture: Option<String>,
    pub context_length: Option<u32>,
    pub block_count: Option<u32>,
    pub embedding_length: Option<u32>,
    pub head_count: Option<u32>,
    pub head_count_kv: Option<u32>,
    pub key_length: Option<u32>,
    pub value_length: Option<u32>,
    /// Some architectures declare different attention geometry per layer.
    /// Keep those values rather than rejecting the artifact or flattening it.
    pub head_count_by_layer: Option<Vec<u32>>,
    pub head_count_kv_by_layer: Option<Vec<u32>>,
    pub key_length_by_layer: Option<Vec<u32>>,
    pub value_length_by_layer: Option<Vec<u32>>,
    /// Mixture-of-Experts expert count declared by the model. A nonzero
    /// value turns on the CPU-expert placement lane (`--cpu-moe`): a MoE
    /// model activates only a fraction of its parameters per token, so
    /// keeping expert weights on system RAM (attention + KV on the GPU)
    /// decodes a 30B-class model at small-model speed on CPU-only hosts.
    pub expert_count: Option<u32>,
    /// GGUF pooling mode used by encoder / embedding / ranking artifacts.
    /// `None` means the file did not declare it; `Some(0)` means the runtime's
    /// explicit no-pooling mode. Nonzero modes must not be mislabeled as chat.
    pub pooling_type: Option<u32>,
    /// The artifact's own chat template, when `tokenizer.chat_template` is
    /// present (up to ~20 KiB templates are kept; tensors are still never
    /// touched). Drives honest capability labeling: a template with no
    /// tool protocol means the model CANNOT use tools regardless of what
    /// the harness offers it.
    pub chat_template: Option<String>,
    /// `general.file_type` (the GGUF quantization identifier) as the raw
    /// declared value — Private Learning Engine N7 (2026-11-08). Raw by
    /// policy: compatibility is keyed off the BASE DIGEST, never derived
    /// from a quant label; the label exists only for honest display and
    /// adapters-against-quant admission checks.
    pub file_type: Option<u32>,
    /// `tokenizer.ggml.model` — the tokenizer family the base model was
    /// TRAINED with. N7 fact: learned-tokenizer mismatches are refused at
    /// adapter admission (a dataset tokenized with another tokenizer is not
    /// this base's data).
    pub tokenizer_ggml_model: Option<String>,
    /// `tokenizer.ggml.tokens_count` — the vocabulary size, read rather
    /// than estimated so the dataset builder's token counts are honest. When
    /// the scalar is absent, this is derived from the declared length of the
    /// GGUF `tokenizer.ggml.tokens` array without retaining its strings.
    pub tokens_count: Option<u32>,
}

impl GgufMeta {
    /// Whether the artifact's own chat template carries a tool protocol
    /// (renders the tool list / tool-call roles). Honest capability gate: a
    /// template without tool handling means the model CANNOT make tool calls
    /// in the --jinja serving lane no matter what the harness offers it —
    /// measured 2026-10-22: gemma-3-27b's 1,532-byte template has zero tool
    /// support and answered "open browser gmail" with prose code, while both
    /// gemma-4 templates (17-18 KiB) carry full tool blocks. None = no
    /// template found (unverified).
    pub fn tool_capable(&self) -> Option<bool> {
        self.chat_template
            .as_ref()
            .map(|t| t.contains("tools") || t.contains("tool_call") || t.contains("function"))
    }

    /// llama.cpp defines 1..=3 as pooled embeddings and 4 as ranking.
    /// Unknown values remain unclassified so a future enum extension does
    /// not turn into a false chat/embedding claim.
    pub fn is_embedding_or_ranking(&self) -> bool {
        self.pooling_type
            .is_some_and(|kind| (1..=4).contains(&kind))
    }

    /// A standalone CLIP GGUF is a multimodal encoder/projector artifact, not
    /// a conversational model. llama.cpp's model loader explicitly rejects
    /// CLIP as a main model and requires it through `--mmproj`.
    pub fn is_projector(&self) -> bool {
        self.architecture
            .as_deref()
            .is_some_and(|architecture| architecture.eq_ignore_ascii_case("clip"))
    }

    /// Effective KV head count (falls back to the full head count, as
    /// llama.cpp does for models without GQA).
    pub fn kv_heads(&self) -> Option<u32> {
        self.head_count_kv.or(self.head_count).filter(|&n| n > 0)
    }

    /// Only use the conventional embedding/head_count estimate for integral shapes.
    pub fn key_dim(&self) -> Option<u32> {
        match (self.key_length, self.embedding_length, self.head_count) {
            (Some(key_length), _, _) => Some(key_length),
            (None, Some(embedding), Some(heads)) if heads > 0 && embedding % heads == 0 => {
                Some(embedding / heads)
            }
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// GGUF container parsing (metadata section only; tensor blobs are never read)
// ---------------------------------------------------------------------------

struct Cursor<R: Read> {
    reader: R,
    /// Bytes remaining in the file. Every length read (string lengths,
    /// array element counts) is bounded against this so a corrupt header
    /// cannot make the parser walk into the multi-GB tensor section — while
    /// legitimately huge metadata arrays (tokenizer token lists run to
    /// hundreds of thousands of entries) still parse.
    remaining: u64,
}

impl<R: Read> Cursor<R> {
    fn read_exact(&mut self, n: usize, what: &str) -> Result<Vec<u8>, String> {
        if n as u64 > self.remaining {
            return Err(format!("GGUF {what} overruns the file"));
        }
        let mut buf = vec![0u8; n];
        self.reader
            .read_exact(&mut buf)
            .map_err(|e| format!("GGUF {what} truncated: {e}"))?;
        self.remaining -= n as u64;
        Ok(buf)
    }
    fn u8(&mut self, what: &str) -> Result<u8, String> {
        Ok(self.read_exact(1, what)?[0])
    }
    fn u16(&mut self, what: &str) -> Result<u16, String> {
        Ok(u16::from_le_bytes(
            self.read_exact(2, what)?.try_into().expect("2 bytes"),
        ))
    }
    fn u32(&mut self, what: &str) -> Result<u32, String> {
        Ok(u32::from_le_bytes(
            self.read_exact(4, what)?.try_into().expect("4 bytes"),
        ))
    }
    fn i32(&mut self, what: &str) -> Result<i32, String> {
        Ok(i32::from_le_bytes(
            self.read_exact(4, what)?.try_into().expect("4 bytes"),
        ))
    }
    fn f32(&mut self, what: &str) -> Result<f32, String> {
        Ok(f32::from_le_bytes(
            self.read_exact(4, what)?.try_into().expect("4 bytes"),
        ))
    }
    fn u64(&mut self, what: &str) -> Result<u64, String> {
        // A tokenizer can have hundreds of thousands of length prefixes.
        if self.remaining < 8 { return Err(format!("GGUF {what} overruns the file")); }
        let mut bytes = [0u8; 8];
        self.reader.read_exact(&mut bytes).map_err(|e| format!("GGUF {what} truncated: {e}"))?;
        self.remaining -= 8;
        Ok(u64::from_le_bytes(bytes))
    }
    fn f64(&mut self, what: &str) -> Result<f64, String> {
        Ok(f64::from_le_bytes(
            self.read_exact(8, what)?.try_into().expect("8 bytes"),
        ))
    }
    fn string(&mut self, what: &str) -> Result<String, String> {
        let len = usize::try_from(self.u64(&format!("{what} length"))?)
            .map_err(|_| "GGUF string length overflow")?;
        // Keys are short; value strings (chat templates) can be long — the
        // file-size bound above is the real guard, this only stops nonsense.
        if len > 64 * 1024 * 1024 {
            return Err(format!("GGUF {what} string length {len} is implausible"));
        }
        let bytes = self.read_exact(len, what)?;
        String::from_utf8(bytes).map_err(|e| format!("GGUF {what} is not UTF-8: {e}"))
    }
    fn skip(&mut self, mut n: u64, what: &str) -> Result<(), String> {
        if n > self.remaining {
            return Err(format!("GGUF {what} overruns the file"));
        }
        let mut scratch = [0u8; 8192];
        while n > 0 {
            let take = n.min(scratch.len() as u64) as usize;
            self.reader
                .read_exact(&mut scratch[..take])
                .map_err(|e| format!("GGUF {what} truncated: {e}"))?;
            self.remaining -= take as u64;
            n -= take as u64;
        }
        Ok(())
    }
    fn skip_string(&mut self, what: &str, small: &mut [u8; 256]) -> Result<(), String> {
        let len = self.u64("array string length")?;
        if len > 64 * 1024 * 1024 {
            return Err(format!("GGUF {what} string length {len} is implausible"));
        }
        if len > small.len() as u64 { return self.skip(len, what); }
        if len > self.remaining { return Err(format!("GGUF {what} overruns the file")); }
        self.reader.read_exact(&mut small[..len as usize])
            .map_err(|e| format!("GGUF {what} truncated: {e}"))?;
        self.remaining -= len;
        Ok(())
    }
}

/// GGUF metadata value types (spec order).
const TYPE_U8: u32 = 0;
const TYPE_I8: u32 = 1;
const TYPE_U16: u32 = 2;
const TYPE_I16: u32 = 3;
const TYPE_U32: u32 = 4;
const TYPE_I32: u32 = 5;
const TYPE_F32: u32 = 6;
const TYPE_BOOL: u32 = 7;
const TYPE_STRING: u32 = 8;
const TYPE_ARRAY: u32 = 9;
const TYPE_U64: u32 = 10;
const TYPE_I64: u32 = 11;
const TYPE_F64: u32 = 12;

fn read_value<R: Read>(cursor: &mut Cursor<R>, vtype: u32) -> Result<Option<MetaValue>, String> {
    let what = "metadata value";
    Ok(match vtype {
        TYPE_U8 => Some(MetaValue::U64(cursor.u8(what)? as u64)),
        TYPE_I8 => Some(MetaValue::U64(cursor.u8(what)? as i8 as i64 as u64)),
        TYPE_U16 => Some(MetaValue::U64(cursor.u16(what)? as u64)),
        TYPE_I16 => Some(MetaValue::U64(cursor.u16(what)? as i16 as i64 as u64)),
        TYPE_U32 => Some(MetaValue::U64(cursor.u32(what)? as u64)),
        TYPE_I32 => Some(MetaValue::U64(cursor.i32(what)? as i64 as u64)),
        TYPE_F32 => Some(MetaValue::Float(f64::from(cursor.f32(what)?))),
        TYPE_BOOL => {
            cursor.u8(what)?;
            Some(MetaValue::Other)
        }
        TYPE_STRING => Some(MetaValue::String(cursor.string(what)?)),
        TYPE_U64 => Some(MetaValue::U64(cursor.u64(what)?)),
        TYPE_I64 => Some(MetaValue::U64(cursor.u64(what)?)),
        TYPE_F64 => Some(MetaValue::Float(cursor.f64(what)?)),
        TYPE_ARRAY => {
            // Element type + count, then count elements. Tokenizer token
            // lists legitimately run to hundreds of thousands of entries;
            // the cursor's file-size bound is the corruption guard.
            let elem_type = cursor.u32("array element type")?;
            let count = cursor.u64("array element count")?;
            skip_array(cursor, elem_type, count, 0)?;
            Some(MetaValue::ArrayCount(elem_type, count))
        }
        other => return Err(format!("GGUF metadata value type {other} is unknown")),
    })
}

enum MetaValue {
    U64(u64),
    Float(f64),
    String(String),
    ArrayCount(u32, u64),
    ShapeArray(Vec<u32>),
    Other,
}

fn read_shape_array<R: Read>(cursor: &mut Cursor<R>, key: &str) -> Result<MetaValue, String> {
    let kind = cursor.u32("shape array type")?;
    let count = cursor.u64("shape array count")?;
    if count == 0
        || count > 65_536
        || !matches!(
            kind,
            TYPE_U8 | TYPE_I8 | TYPE_U16 | TYPE_I16 | TYPE_U32 | TYPE_I32 | TYPE_U64 | TYPE_I64
        )
    {
        return Err(format!("GGUF {key} requires a bounded integer layer array"));
    }
    let mut values = Vec::with_capacity(count as usize);
    for _ in 0..count {
        values.push(scalar(
            read_value(cursor, kind)?.ok_or("Missing layer value")?,
            key,
        )?);
    }
    Ok(MetaValue::ShapeArray(values))
}

fn is_layer_shape(key: &str) -> bool {
    key.split_once('.').is_some_and(|(_, field)| {
        matches!(
            field,
            "attention.head_count"
                | "attention.head_count_kv"
                | "attention.key_length"
                | "attention.value_length"
        )
    })
}

// Bulk-skip fixed-width tokenizer arrays. Bound both recursion and byte arithmetic.
fn skip_array<R: Read>(
    cursor: &mut Cursor<R>,
    kind: u32,
    count: u64,
    depth: u8,
) -> Result<(), String> {
    if depth > 8 {
        return Err("GGUF metadata array nesting too deep".into());
    }
    let width = match kind {
        TYPE_U8 | TYPE_I8 | TYPE_BOOL => 1,
        TYPE_U16 | TYPE_I16 => 2,
        TYPE_U32 | TYPE_I32 | TYPE_F32 => 4,
        TYPE_U64 | TYPE_I64 | TYPE_F64 => 8,
        TYPE_STRING => {
            let mut small = [0u8; 256];
            for _ in 0..count {
                cursor.skip_string("array string", &mut small)?;
            }
            return Ok(());
        }
        TYPE_ARRAY => {
            for _ in 0..count {
                let inner = cursor.u32("nested array element type")?;
                let len = cursor.u64("nested array element count")?;
                skip_array(cursor, inner, len, depth + 1)?;
            }
            return Ok(());
        }
        other => return Err(format!("GGUF array element type {other} is unknown")),
    };
    cursor.skip(
        count.checked_mul(width).ok_or("GGUF array size overflow")?,
        "array",
    )
}

fn scalar(value: MetaValue, key: &str) -> Result<u32, String> {
    match value {
        MetaValue::U64(n) => u32::try_from(n).map_err(|_| format!("GGUF {key} out of range")),
        // Legacy headers may encode the display-only file type as an integral float.
        MetaValue::Float(n)
            if key == "general.file_type"
                && (0.0..=u32::MAX as f64).contains(&n)
                && n.fract() == 0.0 =>
        {
            Ok(n as u32)
        }
        _ => Err(format!("GGUF {key} requires an integer")),
    }
}

/// Read the GGUF header metadata. Only the metadata section is parsed; tensor
/// data (the multi-GB tail) is never touched.
pub fn read_metadata<P: AsRef<Path>>(path: P) -> Result<GgufMeta, String> {
    let path = path.as_ref();
    let file_size = std::fs::metadata(path)
        .map_err(|e| format!("cannot stat GGUF artifact {}: {e}", path.display()))?
        .len();
    let file = std::fs::File::open(path)
        .map_err(|e| format!("cannot open GGUF artifact {}: {e}", path.display()))?;
    let mut cursor = Cursor {
        reader: std::io::BufReader::new(file),
        remaining: file_size,
    };

    const MAGIC: u32 = 0x4655_4747; // "GGUF" little-endian
    if cursor.u32("magic")? != MAGIC {
        return Err("not a GGUF file (bad magic)".to_string());
    }
    let version = cursor.u32("version")?;
    if !(2..=3).contains(&version) {
        return Err(format!("unsupported GGUF version {version}"));
    }
    let _tensor_count = cursor.u64("tensor count")?;
    let kv_count = cursor.u64("metadata KV count")?;
    if kv_count > 65536 {
        return Err(format!("GGUF metadata KV count {kv_count} is implausible"));
    }

    let mut meta = GgufMeta::default();
    // The spec does not order keys. Delay architecture-specific resolution until
    // general.architecture is known, never matching just the last path segment.
    let mut shapes = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut key_bytes = 0u64;
    for _ in 0..kv_count {
        let key = cursor.string("metadata key")?;
        key_bytes += key.len() as u64;
        if key_bytes > 8 * 1024 * 1024 || key.len() > 65535 || !seen.insert(key.clone()) {
            return Err("GGUF duplicate or oversized metadata key".into());
        }
        let vtype = cursor.u32("metadata value type")?;
        let value = if vtype == TYPE_ARRAY && is_layer_shape(&key) {
            Some(read_shape_array(&mut cursor, &key)?)
        } else {
            read_value(&mut cursor, vtype)?
        };
        let Some(value) = value else {
            continue;
        };
        match (key.as_str(), value) {
            ("general.architecture", MetaValue::String(s)) if !s.trim().is_empty() => {
                meta.architecture = Some(s)
            }
            ("general.architecture", _) => return Err("Invalid GGUF architecture".into()),
            ("general.file_type", value) => meta.file_type = Some(scalar(value, &key)?),
            // This launcher measures and hashes ONE path. Never credit one shard
            // as the complete resident model or as its full base digest.
            ("split.count", value) => {
                if scalar(value, &key)? != 1 {
                    return Err("Split GGUF requires whole-set verification and budgeting".into());
                }
            }
            ("split.no", value) => {
                if scalar(value, &key)? != 0 {
                    return Err("GGUF continuation shard cannot be loaded alone".into());
                }
            }
            ("tokenizer.chat_template", MetaValue::String(s)) => meta.chat_template = Some(s),
            ("tokenizer.ggml.model", MetaValue::String(s)) => meta.tokenizer_ggml_model = Some(s),
            ("tokenizer.ggml.tokens" | "tokenizer.ggml.tokens_count", value) => {
                let count = match (key.as_str(), value) {
                    ("tokenizer.ggml.tokens", MetaValue::ArrayCount(TYPE_STRING, n)) => {
                        u32::try_from(n).map_err(|_| "GGUF token array too large")?
                    }
                    ("tokenizer.ggml.tokens_count", v) => scalar(v, &key)?,
                    _ => return Err("Invalid GGUF tokenizer token array".into()),
                };
                if meta.tokens_count.is_some_and(|previous| previous != count) {
                    return Err("GGUF tokenizer token count metadata disagrees".into());
                }
                meta.tokens_count = Some(count);
            }
            // Do not retain unrelated strings while awaiting the architecture.
            (_, MetaValue::String(_)) => shapes.push((key, MetaValue::Other)),
            (_, value) => shapes.push((key, value)),
        }
    }
    // Array lengths depend on block_count, which can appear after an array.
    let mut layer_shapes = Vec::new();
    for (key, value) in shapes {
        let Some((arch, field)) = key.split_once('.') else {
            continue;
        };
        if Some(arch) != meta.architecture.as_deref() {
            continue;
        }
        if let MetaValue::ShapeArray(values) = value {
            layer_shapes.push((field.to_owned(), values));
            continue;
        }
        let slot = match field {
            "context_length" => &mut meta.context_length,
            "block_count" => &mut meta.block_count,
            "embedding_length" => &mut meta.embedding_length,
            "attention.head_count" => &mut meta.head_count,
            "attention.head_count_kv" => &mut meta.head_count_kv,
            "attention.key_length" => &mut meta.key_length,
            "attention.value_length" => &mut meta.value_length,
            "expert_count" => &mut meta.expert_count,
            "classifier.pooling_type" => &mut meta.pooling_type,
            _ => continue,
        };
        let n = scalar(value, &key)?;
        if n == 0 && field != "expert_count" && field != "classifier.pooling_type" {
            return Err(format!("GGUF {key} is zero"));
        }
        *slot = Some(n);
    }
    for (field, values) in layer_shapes {
        if meta.block_count.map(|n| n as usize) != Some(values.len()) {
            return Err(format!(
                "GGUF {field} layer array must contain one value per block"
            ));
        }
        // Hybrid architectures can declare zero attention heads on recurrent
        // layers. Retain their metadata without treating those layers as free:
        // derive_context_budget rejects an unknown recurrent-state estimate.
        let uniform = values.iter().all(|n| *n == values[0]).then_some(values[0]);
        let (scalar, layers) = match field.as_str() {
            "attention.head_count" => (&mut meta.head_count, &mut meta.head_count_by_layer),
            "attention.head_count_kv" => {
                (&mut meta.head_count_kv, &mut meta.head_count_kv_by_layer)
            }
            "attention.key_length" => (&mut meta.key_length, &mut meta.key_length_by_layer),
            "attention.value_length" => (&mut meta.value_length, &mut meta.value_length_by_layer),
            _ => return Err("Unsupported layer shape".into()),
        };
        *scalar = uniform;
        *layers = Some(values);
    }
    Ok(meta)
}

// ---------------------------------------------------------------------------
// Honest artifact labels (fallback-discovery universality cure 2026-11-13)
// ---------------------------------------------------------------------------

/// Honest quantization display label for `general.file_type` — llama_ftype, not a tensor type.
/// The
/// fileType scalar, read from the artifact itself. A value outside the
/// standard GGML table renders AS THE RAW DECLARED VALUE (never a family or
/// quant the artifact did not say), and an unread artifact says `unverified`.
/// The fallback model-discovery lane used to stamp every found artifact as
/// "gemma-4-12b / Q4_K_M" regardless of what it actually was — dishonest
/// metadata for any non-Gemma GGUF; this is the artifact-truth replacement.
pub fn quant_label(file_type: Option<u32>) -> String {
    match file_type {
        Some(0) => "F32".to_string(),
        Some(1) => "F16".to_string(),
        Some(2) => "Q4_0".to_string(),
        Some(3) => "Q4_1".to_string(),
        Some(7) => "Q8_0".to_string(),
        Some(8) => "Q5_0".to_string(),
        Some(9) => "Q5_1".to_string(),
        Some(10) => "Q2_K".to_string(),
        Some(11) => "Q3_K_S".to_string(),
        Some(12) => "Q3_K_M".to_string(),
        Some(13) => "Q3_K_L".to_string(),
        Some(14) => "Q4_K_S".to_string(),
        Some(15) => "Q4_K_M".to_string(),
        Some(16) => "Q5_K_S".to_string(),
        Some(17) => "Q5_K_M".to_string(),
        Some(18) => "Q6_K".to_string(),
        Some(19) => "IQ2_XXS".to_string(),
        Some(20) => "IQ2_XS".to_string(),
        Some(21) => "Q2_K_S".to_string(),
        Some(22) => "IQ3_XS".to_string(),
        Some(23) => "IQ3_XXS".to_string(),
        Some(24) => "IQ1_S".to_string(),
        Some(25) => "IQ4_NL".to_string(),
        Some(26) => "IQ3_S".to_string(),
        Some(27) => "IQ3_M".to_string(),
        Some(28) => "IQ2_S".to_string(),
        Some(29) => "IQ2_M".to_string(),
        Some(30) => "IQ4_XS".to_string(),
        Some(31) => "IQ1_M".to_string(),
        Some(32) => "BF16".to_string(),
        // A declared value this table does not know: render the declared
        // scalar itself. Never invent.
        Some(n) => format!("file_type {n}"),
        // The artifact could not be read (or declares nothing): says so.
        None => "unverified".to_string(),
    }
}

/// Honest model-family label for the fallback discovery lane: the artifact's
/// OWN declared `general.architecture`, lowercased — or `unverified` when the
/// header is unreadable. Never a hardcoded family name.
pub fn architecture_label(architecture: Option<&str>) -> String {
    architecture
        .map(|a| a.to_lowercase())
        .unwrap_or_else(|| "unverified".to_string())
}

// ---------------------------------------------------------------------------
// Host-adaptive budget derivation
// ---------------------------------------------------------------------------

/// The full derivation the UI and the server launcher share. Every clamp is
/// reported with the reason, so the Model panel can state plainly why the
/// session runs at the granted context.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ContextBudget {
    /// Trained context declared by the artifact (None = unverified).
    pub native_context: Option<u32>,
    /// The context actually granted for this session.
    pub granted_context: u32,
    /// Plain-English reason for every clamp, newest last.
    pub reasons: Vec<String>,
    /// Estimated KV-cache bytes for the granted context.
    pub kv_estimate_bytes: Option<u64>,
}

impl ContextBudget {
    pub fn limiting_reason(&self) -> String {
        self.reasons
            .last()
            .cloned()
            .unwrap_or_else(|| "no clamps applied — the request stands".to_string())
    }
}

/// Derive the session ceiling from the artifact's trained context and a
/// conservative physical-RAM tier. The model-specific live admission still
/// accounts for weights, KV format, GPU credit, available RAM, and commit
/// headroom before a server starts. If metadata is unreadable, keep a 32K
/// ceiling rather than inferring a large native context.
pub fn derive_context_budget(
    meta: Option<&GgufMeta>,
    requested_context: u32,
    host_ram_gib: Option<u64>,
    cache_type_k: Option<&str>,
    cache_type_v: Option<&str>,
) -> ContextBudget {
    let mut granted = requested_context;
    let mut reasons = Vec::new();

    match meta.and_then(|m| m.context_length) {
        Some(native) if granted > native => {
            reasons.push(format!(
                "clamped {granted} → {native}: the artifact's trained context is {native} tokens"
            ));
            granted = native;
        }
        Some(_) => {}
        None => {
            reasons.push(
                "artifact context is unverified — native context will not be inferred".to_string(),
            );
            const UNVERIFIED_CONTEXT_CEILING: u32 = 32_768;
            if granted > UNVERIFIED_CONTEXT_CEILING {
                reasons.push(format!(
                    "clamped {granted} → {UNVERIFIED_CONTEXT_CEILING}: unverified artifacts use the conservative 32K ceiling"
                ));
                granted = UNVERIFIED_CONTEXT_CEILING;
            }
        }
    }

    // Context ceilings scale with host RAM, but they are not the admission
    // decision. The shared model-specific gate checks actual weights, KV bytes
    // for this GGUF/cache, available RAM, GPU credit, and commit headroom.
    // This lets larger hosts consider 64K/128K without granting them to a
    // model that cannot fit. Marketing GB commonly appears as fewer GiB, so
    // each threshold leaves headroom at its tier boundary.
    let tier = match host_ram_gib {
        Some(ram) if ram >= 64 => 131_072_u32,
        Some(ram) if ram >= 32 => 65_536,
        Some(ram) if ram >= 16 => 32_768,
        Some(ram) if ram >= 12 => 16_384,
        Some(_) => 4_096,
        None => 4_096,
    };
    if granted > tier {
        reasons.push(format!(
            "clamped {granted} → {tier}: host RAM tier (detected {} GiB)",
            host_ram_gib.unwrap_or(0)
        ));
        granted = tier;
    }

    // KV estimate, when the artifact declares enough shape metadata.
    let kv_estimate = meta.and_then(|m| {
        let layers = m.block_count? as usize;
        if granted == 0 || layers == 0 || layers > 65_536 {
            return None;
        }
        let at = |values: &Option<Vec<u32>>, scalar: Option<u32>, i: usize| {
            match values {
                Some(values) if values.len() == layers => values.get(i).copied(),
                Some(_) => None,
                None => scalar,
            }
            .filter(|n| *n > 0)
        };
        let mut per_token = 0u64;
        for i in 0..layers {
            let heads = at(&m.head_count_by_layer, m.head_count, i);
            let kv_heads = if m.head_count_kv_by_layer.is_some() || m.head_count_kv.is_some() {
                at(&m.head_count_kv_by_layer, m.head_count_kv, i)?
            } else {
                heads?
            };
            let key_dim = if m.key_length_by_layer.is_some() || m.key_length.is_some() {
                at(&m.key_length_by_layer, m.key_length, i)?
            } else {
                let (embedding, heads) = (m.embedding_length?, heads?);
                if embedding == 0 || embedding % heads != 0 {
                    return None;
                }
                embedding / heads
            };
            let value_dim = if m.value_length_by_layer.is_some() || m.value_length.is_some() {
                at(&m.value_length_by_layer, m.value_length, i)?
            } else {
                key_dim
            };
            let k_bytes = kv_vector_bytes(key_dim, cache_type_k.unwrap_or("f16"))?;
            let v_bytes = kv_vector_bytes(value_dim, cache_type_v.unwrap_or("f16"))?;
            per_token = per_token
                .checked_add(u64::from(kv_heads).checked_mul(k_bytes.checked_add(v_bytes)?)?)?;
        }
        // Full-context storage is a conservative bound for sliding-window
        // and shared-KV runtimes; no unmeasured savings are credited here.
        per_token.checked_mul(granted as u64)
    });

    ContextBudget {
        native_context: meta.and_then(|m| m.context_length),
        granted_context: granted,
        reasons,
        kv_estimate_bytes: kv_estimate,
    }
}

/// Storage for one head's cache vector. Quantized GGML blocks are padded to a
/// complete 32-element block, so averaging bytes per element can undercount
/// head dimensions that are not divisible by 32.
fn kv_vector_bytes(head_dim: u32, cache_type: &str) -> Option<u64> {
    let dim = u64::from(head_dim);
    match cache_type {
        "q8_0" => dim.div_ceil(32).checked_mul(34),
        "q4_0" => dim.div_ceil(32).checked_mul(18),
        "f16" | "bf16" => dim.checked_mul(2),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal well-formed GGUF header builder for tests.
    struct HeaderBuilder {
        buf: Vec<u8>,
        kv_count: u64,
    }
    impl HeaderBuilder {
        fn new() -> Self {
            let mut buf = Vec::new();
            buf.extend_from_slice(b"GGUF");
            buf.extend_from_slice(&3u32.to_le_bytes()); // version
            buf.extend_from_slice(&0u64.to_le_bytes()); // tensor count
            buf.extend_from_slice(&0u64.to_le_bytes()); // KV count (patched)
            HeaderBuilder { buf, kv_count: 0 }
        }
        fn string(&mut self, s: &str) {
            self.buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
            self.buf.extend_from_slice(s.as_bytes());
        }
        fn kv_str(&mut self, key: &str, value: &str) {
            self.string(key);
            self.buf.extend_from_slice(&TYPE_STRING.to_le_bytes());
            self.string(value);
            self.kv_count += 1;
        }
        fn kv_u32(&mut self, key: &str, value: u32) {
            self.string(key);
            self.buf.extend_from_slice(&TYPE_U32.to_le_bytes());
            self.buf.extend_from_slice(&value.to_le_bytes());
            self.kv_count += 1;
        }
        fn kv_array_u32(&mut self, key: &str, values: &[u32]) {
            self.string(key);
            self.buf.extend_from_slice(&TYPE_ARRAY.to_le_bytes());
            self.buf.extend_from_slice(&TYPE_U32.to_le_bytes());
            self.buf
                .extend_from_slice(&(values.len() as u64).to_le_bytes());
            for v in values {
                self.buf.extend_from_slice(&v.to_le_bytes());
            }
            self.kv_count += 1;
        }
        fn kv_array_strings(&mut self, key: &str, values: &[&str]) {
            self.string(key);
            self.buf.extend_from_slice(&TYPE_ARRAY.to_le_bytes());
            self.buf.extend_from_slice(&TYPE_STRING.to_le_bytes());
            self.buf
                .extend_from_slice(&(values.len() as u64).to_le_bytes());
            for value in values {
                self.string(value);
            }
            self.kv_count += 1;
        }
        fn finish(self, path: &std::path::Path) {
            let mut buf = self.buf;
            let count_offset = 4 + 4 + 8;
            buf[count_offset..count_offset + 8].copy_from_slice(&self.kv_count.to_le_bytes());
            std::fs::write(path, &buf).expect("write test gguf");
        }
    }

    fn gemma_header(path: &std::path::Path, context_length: u32) {
        let mut b = HeaderBuilder::new();
        b.kv_str("general.architecture", "gemma4");
        b.kv_u32("gemma4.context_length", context_length);
        b.kv_u32("gemma4.block_count", 48);
        b.kv_u32("gemma4.embedding_length", 2560);
        b.kv_u32("gemma4.attention.head_count", 8);
        b.kv_array_u32("gemma4.attention.feed_forward.hidden_dims", &[1, 2, 3]);
        b.kv_u32("general.name", 7); // wrong-typed value on purpose
        b.finish(path);
        // note: "general.name" typed as U32 is accepted — unknown keys are
        // skipped, which is what keeps the parser forward-compatible.
    }

    #[test]
    fn shape_resolution_is_order_independent_and_exact() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("ordered.gguf");
        let mut b = HeaderBuilder::new();
        b.kv_u32("qwen2.context_length", 2048);
        b.kv_u32("qwen2.attention.head_count", 8);
        b.kv_u32("qwen2.attention.head_count_kv", 2);
        b.kv_u32("qwen2.embedding_length", 512);
        b.kv_u32("qwen2.block_count", 12);
        b.kv_str("general.architecture", "qwen2");
        b.kv_u32("general.context_length", 65536);
        b.kv_u32("qwen2.vision.block_count", 1);
        b.kv_u32("qwen2.rope.head_count_kv", 1);
        b.kv_u32("other.expert_count", 8);
        b.finish(&p);
        let m = read_metadata(&p).unwrap();
        assert_eq!(m.expert_count, None);
        let budget = derive_context_budget(Some(&m), 8192, Some(64), None, None);
        assert_eq!(budget.granted_context, 2048);
        assert_eq!(budget.kv_estimate_bytes, Some(2048 * 12 * 2 * 64 * 4));
    }

    #[test]
    fn per_layer_attention_arrays_preserve_metadata_and_cache_cost() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("mixed-attention.gguf");
        let mut b = HeaderBuilder::new();
        // Order and architecture name are deliberately independent of Gemma.
        b.kv_array_u32("future.attention.head_count_kv", &[2, 4, 2]);
        b.kv_array_u32("future.attention.key_length", &[32, 64, 32]);
        b.kv_u32("future.attention.value_length", 32);
        b.kv_u32("future.attention.head_count", 8);
        b.kv_u32("future.block_count", 3);
        b.kv_u32("future.context_length", 4096);
        b.kv_str("general.architecture", "future");
        b.kv_str("tokenizer.chat_template", "{{ messages }} {{ tools }}");
        b.finish(&p);
        let m = read_metadata(&p).unwrap();
        assert_eq!(m.head_count_kv, None); // No invented single training shape.
        assert_eq!(m.head_count_kv_by_layer, Some(vec![2, 4, 2]));
        assert_eq!(m.tool_capable(), Some(true));
        let budget = derive_context_budget(Some(&m), 1024, Some(32), Some("q8_0"), Some("f16"));
        assert_eq!(
            budget.kv_estimate_bytes,
            Some((2 * (34 + 64) + 4 * (68 + 64) + 2 * (34 + 64)) * 1024)
        );
    }

    #[test]
    fn signed_layer_counts_and_invalid_arrays_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("layer-counts.gguf");
        for (values, valid) in [
            (&[2i32, 4][..], true),
            (&[2, -1][..], false),
            (&[2, 0][..], true),
            (&[2][..], false),
        ] {
            let mut b = HeaderBuilder::new();
            b.kv_str("general.architecture", "x");
            b.kv_u32("x.block_count", 2);
            b.string("x.attention.head_count_kv");
            b.buf.extend(TYPE_ARRAY.to_le_bytes());
            b.buf.extend(TYPE_I32.to_le_bytes());
            b.buf.extend((values.len() as u64).to_le_bytes());
            for value in values {
                b.buf.extend(value.to_le_bytes());
            }
            b.kv_count += 1;
            b.finish(&p);
            assert_eq!(read_metadata(&p).is_ok(), valid, "{values:?}");
        }
    }

    #[test]
    fn hybrid_layer_metadata_survives_without_inventing_memory_admission() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hybrid.gguf");
        let mut b = HeaderBuilder::new();
        b.kv_str("general.architecture", "hybrid");
        b.kv_str("tokenizer.chat_template", "{{ messages }} {{ tools }}");
        b.kv_u32("hybrid.block_count", 2);
        b.kv_u32("hybrid.context_length", 8192);
        b.kv_u32("hybrid.attention.key_length", 64);
        b.kv_array_u32("hybrid.attention.head_count_kv", &[4, 0]);
        b.finish(&path);
        let meta = read_metadata(&path).unwrap();
        assert_eq!(meta.context_length, Some(8192));
        assert_eq!(meta.tool_capable(), Some(true));
        assert_eq!(meta.head_count_kv_by_layer, Some(vec![4, 0]));
        let budget = derive_context_budget(Some(&meta), 4096, Some(32), Some("q8_0"), Some("q8_0"));
        assert_eq!(budget.kv_estimate_bytes, None);
    }

    #[test]
    fn declared_pooling_metadata_identifies_embedding_and_ranking_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pooled.gguf");
        let mut b = HeaderBuilder::new();
        b.kv_str("general.architecture", "bert");
        b.kv_u32("bert.classifier.pooling_type", 1);
        b.finish(&path);
        let metadata = read_metadata(&path).unwrap();
        assert_eq!(metadata.pooling_type, Some(1));
        assert!(metadata.is_embedding_or_ranking());
        assert_eq!(metadata.tool_capable(), None);

        let mut b = HeaderBuilder::new();
        b.kv_str("general.architecture", "gemma4");
        b.kv_u32("gemma4.classifier.pooling_type", 0);
        b.kv_str("tokenizer.chat_template", "{{ messages }}");
        b.finish(&path);
        let metadata = read_metadata(&path).unwrap();
        assert_eq!(metadata.pooling_type, Some(0));
        assert!(!metadata.is_embedding_or_ranking());
        assert_eq!(metadata.tool_capable(), Some(false));
    }

    #[test]
    fn clip_architecture_identifies_standalone_projector_artifact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vision.gguf");
        let mut b = HeaderBuilder::new();
        b.kv_str("general.architecture", "clip");
        b.kv_str("clip.projector_type", "mlp");
        b.finish(&path);
        let metadata = read_metadata(&path).unwrap();
        assert!(metadata.is_projector());
        assert!(!metadata.is_embedding_or_ranking());
    }

    #[test]
    fn refuse_split_ambiguous_or_lossy_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("bad.gguf");
        for key in [
            "split.count",
            "split.no",
            "x.block_count",
            "x.attention.head_count",
            "x.attention.key_length",
            "x.attention.head_count_kv",
            "tokenizer.ggml.tokens",
        ] {
            let mut b = HeaderBuilder::new();
            b.kv_str("general.architecture", "x");
            match key {
                "x.block_count" => {
                    b.kv_u32(key, 32);
                    b.kv_u32(key, 1);
                }
                "x.attention.head_count" => b.kv_u32(key, 0),
                "x.attention.key_length" => {
                    b.string(key);
                    b.buf.extend(TYPE_U64.to_le_bytes());
                    b.buf.extend((u64::from(u32::MAX) + 2).to_le_bytes());
                    b.kv_count += 1;
                }
                "x.attention.head_count_kv" | "tokenizer.ggml.tokens" => {
                    b.kv_array_u32(key, &[1, 2])
                }
                _ => b.kv_u32(key, 2),
            }
            b.finish(&p);
            assert!(read_metadata(&p).is_err(), "{key}");
        }
    }

    #[test]
    fn impossible_geometry_and_unknown_precision_never_return_cheap_kv() {
        let mut m = GgufMeta {
            block_count: Some(2),
            head_count: Some(3),
            embedding_length: Some(128),
            ..Default::default()
        };
        assert_eq!(m.key_dim(), None);
        m.head_count = Some(4);
        for (ctx, cache) in [(0, "f16"), (1024, "unknown")] {
            assert_eq!(
                derive_context_budget(Some(&m), ctx, Some(8), Some(cache), None).kv_estimate_bytes,
                None
            );
        }
        assert_eq!(quant_label(Some(7)), "Q8_0");
        assert_eq!(quant_label(Some(32)), "BF16");
        assert_eq!(quant_label(Some(6)), "file_type 6");
    }

    #[test]
    fn reads_native_context_from_artifact() {
        let dir = tempfile::tempdir().expect("temp");
        let p = dir.path().join("model.gguf");
        gemma_header(&p, 32_768);
        let meta = read_metadata(&p).expect("parse");
        assert_eq!(meta.context_length, Some(32_768));
        assert_eq!(meta.block_count, Some(48));
        assert_eq!(meta.head_count, Some(8));
        // Array KV was parsed and skipped without error.
        assert_eq!(meta.architecture.as_deref(), Some("gemma4"));
        // N7 fields default honestly absent on an artifact that omits them.
        assert_eq!(meta.file_type, None);
        assert_eq!(meta.tokenizer_ggml_model, None);
        assert_eq!(meta.tokens_count, None);
    }

    #[test]
    fn reads_tokenizer_vocabulary_count_without_retaining_array_values() {
        let dir = tempfile::tempdir().expect("temp");
        let p = dir.path().join("tokens.gguf");
        let mut b = HeaderBuilder::new();
        b.kv_str("general.architecture", "gemma4");
        b.kv_array_strings("tokenizer.ggml.tokens", &["a", "b", "<eos>"]);
        b.finish(&p);
        let meta = read_metadata(&p).expect("parse token array count");
        assert_eq!(meta.tokens_count, Some(3));
    }

    /// N7 (2026-11-08): quant identifier, tokenizer family and vocab size
    /// are read from the header, never guessed — including the real-world
    /// shapes (file_type typed F32, vocab typed U64) the parser coalesces
    /// into U64.
    #[test]
    fn reads_n7_quant_tokenizer_and_vocab_facts() {
        let dir = tempfile::tempdir().expect("temp");
        let p = dir.path().join("n7.gguf");
        let mut b = HeaderBuilder::new();
        b.kv_str("general.architecture", "gemma4");
        b.kv_u32("gemma4.context_length", 131_072);
        b.string("general.file_type");
        b.buf.extend_from_slice(&TYPE_F32.to_le_bytes());
        b.buf.extend_from_slice(&7.0f32.to_le_bytes()); // Q8_0 in the spec
        b.kv_count += 1;
        b.kv_str("tokenizer.ggml.model", "gemma");
        b.kv_u32("tokenizer.ggml.tokens_count", 262_144);
        // A foreign-arch scalar must stay skipped (no accidental absorption).
        b.kv_u32("llama4.tokens_count", 999);
        b.finish(&p);
        let meta = read_metadata(&p).expect("parse");
        assert_eq!(meta.file_type, Some(7));
        assert_eq!(meta.tokenizer_ggml_model.as_deref(), Some("gemma"));
        assert_eq!(meta.tokens_count, Some(262_144));
    }

    #[test]
    fn chat_template_capability_is_the_honest_tool_gate() {
        let dir = tempfile::tempdir().expect("temp");
        // Tool-capable template (gemma-4 class: full tool blocks).
        let with = dir.path().join("tool.gguf");
        let mut b = HeaderBuilder::new();
        b.kv_str("general.architecture", "gemma4");
        b.kv_str("tokenizer.chat_template", "{{ tools }} {{ tool_call }}");
        b.finish(&with);
        let meta = read_metadata(&with).expect("parse");
        assert_eq!(meta.tool_capable(), Some(true));

        // No tool protocol (gemma-3-27b class — measured 2026-10-22: the
        // live 27B answered "open browser gmail" with prose code).
        let without = dir.path().join("notool.gguf");
        let mut b = HeaderBuilder::new();
        b.kv_str("general.architecture", "gemma3");
        b.kv_str("tokenizer.chat_template", "{{ bos_token }} user says hi");
        b.finish(&without);
        let meta = read_metadata(&without).expect("parse");
        assert_eq!(meta.tool_capable(), Some(false));

        // No template at all = unverified, never a guess.
        let bare = dir.path().join("bare.gguf");
        gemma_header(&bare, 8_192);
        let meta = read_metadata(&bare).expect("parse");
        assert_eq!(meta.tool_capable(), None);
    }

    #[test]
    fn rejects_non_gguf_and_truncated_files() {
        let dir = tempfile::tempdir().expect("temp");
        let bad = dir.path().join("bad.gguf");
        std::fs::write(&bad, b"PK\x03\x04zipdata").expect("write");
        assert!(read_metadata(&bad).is_err());
        std::fs::write(&bad, b"GGUF\x03\x00\x00\x00trunc").expect("write");
        assert!(read_metadata(&bad).is_err());
    }

    #[test]
    fn budget_clamps_to_artifact_native_context() {
        let dir = tempfile::tempdir().expect("temp");
        let p = dir.path().join("model.gguf");
        gemma_header(&p, 8_192);
        let meta = read_metadata(&p).expect("parse");
        let budget =
            derive_context_budget(Some(&meta), 131_072, Some(64), Some("q8_0"), Some("q8_0"));
        assert_eq!(budget.granted_context, 8_192);
        assert_eq!(budget.native_context, Some(8_192));
        assert!(budget.limiting_reason().contains("trained context"));
    }

    #[test]
    fn budget_clamps_to_host_tier_below_native() {
        let dir = tempfile::tempdir().expect("temp");
        let p = dir.path().join("model.gguf");
        gemma_header(&p, 131_072); // a genuinely 131K-trained artifact
        let meta = read_metadata(&p).expect("parse");
        // A 131K artifact on a 16 GiB host: the tier ceiling is now the 32k
        // class (2026-11-22 boundary fix — the ceiling is tier-only; the
        // per-model fits() gate remains the admission).
        let budget =
            derive_context_budget(Some(&meta), 131_072, Some(16), Some("q8_0"), Some("q8_0"));
        assert_eq!(budget.granted_context, 32_768);
        assert!(budget.limiting_reason().contains("host RAM tier"));
    }

    #[test]
    fn verified_artifact_uses_dynamic_ram_tiers_before_model_specific_admission() {
        let dir = tempfile::tempdir().expect("temp");
        let p = dir.path().join("model.gguf");
        gemma_header(&p, 131_072);
        let meta = read_metadata(&p).expect("parse");

        let mid = derive_context_budget(Some(&meta), 131_072, Some(32), Some("q8_0"), Some("q8_0"));
        assert_eq!(mid.granted_context, 65_536);
        assert!(mid.limiting_reason().contains("host RAM tier"));

        let high =
            derive_context_budget(Some(&meta), 131_072, Some(64), Some("q8_0"), Some("q8_0"));
        assert_eq!(high.granted_context, 131_072);
        assert!(high.kv_estimate_bytes.is_some());
    }

    #[test]
    fn budget_stays_honest_when_artifact_is_unreadable() {
        let budget = derive_context_budget(None, 1_000_000, Some(64), Some("q8_0"), Some("q8_0"));
        assert_eq!(budget.granted_context, 32_768);
        assert!(budget.reasons.iter().any(|r| r.contains("unverified")));
    }

    #[test]
    fn kv_estimate_matches_llama_cpp_shape() {
        let dir = tempfile::tempdir().expect("temp");
        let p = dir.path().join("model.gguf");
        gemma_header(&p, 8_192);
        let meta = read_metadata(&p).expect("parse");
        let budget = derive_context_budget(Some(&meta), 8_192, Some(64), Some("f16"), Some("f16"));
        // 2 (K+V) * 48 layers * 8 heads * 320 dim * 2 B = 491,520 B/token
        // → * 8192 tokens = 4,026,531,840 B (~3.75 GiB).
        assert_eq!(budget.kv_estimate_bytes, Some(2 * 48 * 8 * 320 * 2 * 8_192));
    }

    #[test]
    fn q8_0_shrinks_kv_estimate_relative_to_f16() {
        let dir = tempfile::tempdir().expect("temp");
        let p = dir.path().join("model.gguf");
        gemma_header(&p, 8_192);
        let meta = read_metadata(&p).expect("parse");
        let f16 = derive_context_budget(Some(&meta), 8_192, Some(64), Some("f16"), Some("f16"));
        let q8 = derive_context_budget(Some(&meta), 8_192, Some(64), Some("q8_0"), Some("q8_0"));
        assert!(q8.kv_estimate_bytes.unwrap() < f16.kv_estimate_bytes.unwrap());
    }

    #[test]
    fn mixed_kv_types_are_sized_independently_and_quant_blocks_are_padded() {
        let dir = tempfile::tempdir().expect("temp");
        let p = dir.path().join("model.gguf");
        gemma_header(&p, 8_192);
        let meta = read_metadata(&p).expect("parse");
        let mixed = derive_context_budget(Some(&meta), 8_192, Some(64), Some("q8_0"), Some("f16"));
        let expected = 48u64 * 8 * (10 * 34 + 320 * 2) * 8_192;
        assert_eq!(mixed.kv_estimate_bytes, Some(expected));

        assert_eq!(kv_vector_bytes(33, "q8_0"), Some(68));
        assert_eq!(kv_vector_bytes(33, "q4_0"), Some(36));
    }

    #[test]
    fn asymmetric_key_and_value_dimensions_are_sized_independently() {
        let meta = GgufMeta {
            context_length: Some(4_096),
            block_count: Some(2),
            head_count: Some(4),
            head_count_kv: Some(2),
            key_length: Some(33),
            value_length: Some(65),
            ..GgufMeta::default()
        };
        let budget = derive_context_budget(Some(&meta), 1_024, Some(8), Some("q8_0"), Some("f16"));
        // Two layers, two KV heads, padded Q8 K (68 B) + F16 V (130 B),
        // across 1,024 tokens.
        assert_eq!(budget.kv_estimate_bytes, Some(2 * 2 * (68 + 130) * 1_024));
    }

    /// Env-gated live check against a real artifact (CI runs it only when the
    /// variable is set; locally: `UNOONE_GGUF_TEST_PATH=D:\...\model.gguf`).
    /// Guards the parser against real-file shapes the synthetic header cannot
    /// reproduce — big tokenizer arrays, long template strings, version 2.
    #[test]
    fn parses_a_real_artifact_when_one_is_named() {
        let Ok(path) = std::env::var("UNOONE_GGUF_TEST_PATH") else {
            return; // not a failure: no artifact named for this run
        };
        let meta = read_metadata(&path).expect("the real artifact must parse");
        let native = meta
            .context_length
            .expect("real models declare context_length");
        // On a big host the RAM tier (32K) can sit below a genuinely larger
        // trained context (e.g. a 131K-class artifact) — that clamp is the
        // derivation working as designed, not a failure.
        let budget =
            derive_context_budget(Some(&meta), 1_000_000, Some(64), Some("q8_0"), Some("q8_0"));
        assert!(budget.granted_context <= native);
        let kv = budget
            .kv_estimate_bytes
            .expect("shape metadata must be complete");
        println!(
            "real artifact: native ctx {native}, granted {} at the 64 GiB tier, kv estimate {:.2} GiB at q8_0, layers={:?} kv_heads={:?} key_dim={:?}",
            budget.granted_context,
            kv as f64 / (1024.0 * 1024.0 * 1024.0),
            meta.block_count,
            meta.kv_heads(),
            meta.key_dim(),
        );
    }
}
