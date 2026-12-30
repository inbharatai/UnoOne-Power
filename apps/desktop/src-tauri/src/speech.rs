#![allow(dead_code)]
// UnoOne Power — Speech router
// The single product-facing entry point for STT/TTS. Recording, UI, and agent
// code talk to `SpeechRouter`, never to a backend module directly.
//
// Two backends implement `unoone_speech_contracts::SpeechBackend`:
// - `InbharatSpeechBackend` — the InBharat Audio route (Qwen3-ASR /
//   OmniVoice via the audio.cpp CLI subprocess today; the shared C ABI
//   loaded from ibaudio.dll is the documented follow-up).
// - `LegacyVoiceBackend` — the legacy Whisper.cpp/Piper route, wrapped and
//   fixed (deadline, package-manifest hash verification, real errors).
//
// Routing policy is EXPLICIT. The default is InBharat-only: a failed
// InBharat gate surfaces an error; it never silently reroutes to the legacy
// Whisper/Piper plane. The legacy route is selected only when product
// policy (`SpeechRoutePolicy::FastEnglishThenInbharat`) says so.

use std::path::{Path, PathBuf};

use unoone_speech_contracts::{
    provider_languages, resolve_provider_key, BackendStatus, LanguageTag, SpeechBackend,
    SpeechError, SpeechTask, StreamingClass, Synthesis, Transcription,
};

use crate::bharat_audio;
use crate::voice::{self, VoiceConfig, VoiceModule};

/// Which backends a speech request may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechRoutePolicy {
    /// Default. InBharat Audio only; a failed gate is an error, not a reroute.
    /// No product path selects this yet (the desktop product router uses
    /// `InbharatAudioThenLegacy`); it stays as the strict contract for
    /// embedders and future product surfaces.
    #[allow(dead_code)]
    InbharatAudioOnly,
    /// InBharat Audio first; the legacy Whisper/Piper plane may serve a
    /// request only if the InBharat gate fails. This must be deliberately
    /// selected by product configuration — it is never the default.
    InbharatAudioThenLegacy,
    /// Product voice route: use the verified small Piper voice for English
    /// when present, keeping InBharat Audio for every other covered language.
    /// Recognition still follows InBharat Audio first.
    FastEnglishThenInbharat,
}

/// The product policy used by every production speech entry point (Tauri
/// voice commands, transient recording transcription): fast verified Piper
/// for English TTS when present, InBharat Audio for other languages. ASR
/// keeps InBharat-first routing and the existing coverage-gated fallback.
pub fn product_router(vault_root: &str) -> SpeechRouter {
    SpeechRouter::new(vault_root, SpeechRoutePolicy::FastEnglishThenInbharat)
}

/// Does the legacy backend's declared coverage include the canonical form of
/// `language`? The legacy plane must never silently serve a language its
/// provider table does not list (whisper-base.en is English-only).
fn legacy_serves(backend: &LegacyVoiceBackend, asr: bool, language: &str) -> bool {
    let Ok(tag) = unoone_speech_contracts::canonicalize(language) else {
        return false;
    };
    let coverage = if asr {
        backend.asr_languages()
    } else {
        backend.tts_languages()
    };
    coverage.iter().any(|lang| lang.as_str() == tag.as_str())
}

/// Fallback arm for the legacy plane. Only a gate that says the InBharat
/// plane is not CONFIGURED for this vault (NotReady) may route to the legacy
/// engine — that is a stable per-installation choice made once for the vault.
/// A runtime failure (Backend) inside a configured gate must surface as an
/// error, never silently swap engines and change the voice for one utterance.
fn is_gate_unready(error: &SpeechError) -> bool {
    matches!(error, SpeechError::NotReady(_))
}

/// Speech-recognition coverage question (universality cure, 2026-11-13): does
/// the PRIMARY ASR lane truthfully cover `language`? The answer comes from
/// the shared provider table — the SAME truth the recorder routes by — never
/// from a frontend constant. A language the table cannot canonicalize is
/// honestly uncovered (the mic then runs in `auto` — the engine detects what
/// was spoken instead of failing).
#[tauri::command]
pub async fn speech_asr_serves(language: String) -> Result<bool, String> {
    let tag = match unoone_speech_contracts::canonicalize(&language) {
        Ok(tag) => tag,
        // An uncanonicalizable request is not covered — say so, never guess.
        Err(_) => return Ok(false),
    };
    Ok(unoone_speech_contracts::provider_serves(
        &unoone_speech_contracts::primary_asr_provider(),
        SpeechTask::Asr,
        &tag,
    ))
}

/// The product-facing speech router.
pub struct SpeechRouter {
    vault_root: String,
    policy: SpeechRoutePolicy,
}

impl SpeechRouter {
    pub fn new(vault_root: impl Into<String>, policy: SpeechRoutePolicy) -> Self {
        Self {
            vault_root: vault_root.into(),
            policy,
        }
    }

    /// The InBharat Audio backend for this root.
    pub fn inbharat_backend(&self) -> InbharatSpeechBackend {
        InbharatSpeechBackend::new(self.vault_root.clone())
    }

    /// The legacy Whisper/Piper backend for this root and language.
    pub fn legacy_backend(&self, language: &str) -> LegacyVoiceBackend {
        LegacyVoiceBackend::new(&self.vault_root, language)
    }

    /// Speech-to-text through the routed backend.
    pub fn transcribe(
        &self,
        audio_path: &Path,
        language: &str,
    ) -> Result<Transcription, SpeechError> {
        match self.inbharat_backend().transcribe(audio_path, language) {
            Ok(result) => Ok(result),
            Err(inbharat_error) => match self.policy {
                SpeechRoutePolicy::InbharatAudioOnly => Err(inbharat_error),
                SpeechRoutePolicy::InbharatAudioThenLegacy
                | SpeechRoutePolicy::FastEnglishThenInbharat => {
                    // A rejected input or runtime error must not be retried through
                    // a different CLI that did not perform the primary checks.
                    if !is_gate_unready(&inbharat_error) {
                        return Err(inbharat_error);
                    }
                    let legacy = self.legacy_backend(language);
                    // The legacy plane serves only the languages its provider
                    // table declares (whisper-base.en: English). Falling back
                    // for, say, Hindi would silently transcribe with the wrong
                    // engine and present the result as if it were authoritative.
                    if !legacy_serves(&legacy, true, language) {
                        return Err(inbharat_error);
                    }
                    legacy
                        .transcribe(audio_path, language)
                        .map_err(|legacy_error| {
                            SpeechError::Backend(format!(
                                "InBharat Audio failed ({inbharat_error}) and the legacy voice plane also failed ({legacy_error})"
                            ))
                        })
                }
            },
        }
    }

    /// Text-to-speech through the routed backend.
    pub fn synthesize(&self, text: &str, language: &str) -> Result<Synthesis, SpeechError> {
        if self.policy == SpeechRoutePolicy::FastEnglishThenInbharat {
            let legacy = self.legacy_backend(language);
            if legacy_serves(&legacy, false, language)
                && legacy.module.check_tts_availability() == voice::VoiceCapabilityStatus::Available
            {
                // A ready English installation selects one voice consistently.
                // If its verified asset fails at runtime, surface that error;
                // switching voices for one utterance would be misleading.
                return legacy.synthesize(text, language);
            }
        }
        match self.inbharat_backend().synthesize(text, language) {
            Ok(result) => Ok(result),
            Err(inbharat_error) => match self.policy {
                SpeechRoutePolicy::InbharatAudioOnly => Err(inbharat_error),
                SpeechRoutePolicy::InbharatAudioThenLegacy
                | SpeechRoutePolicy::FastEnglishThenInbharat => {
                    // Consistent-voice rule (owner-caught 2026-10-21:
                    // "sometimes female sometimes male and never static"):
                    // the legacy Piper plane serves a FIXED voice.onnx — a
                    // completely different robotic voice than OmniVoice. It
                    // is a per-INSTALLATION fallback, decided by whether the
                    // InBharat gate is configured in this vault (NotReady),
                    // never a per-call escape hatch: a runtime synthesis
                    // failure inside a configured, ready gate used to swap
                    // engines for that one utterance, which is what made
                    // read-aloud alternate voices mid-session. Surface the
                    // runtime failure instead; the chosen engine then stays
                    // the same for every utterance.
                    if !is_gate_unready(&inbharat_error) {
                        return Err(inbharat_error);
                    }
                    let legacy = self.legacy_backend(language);
                    // Same coverage rule as transcription: Piper serves
                    // English only; never fall back for a language the
                    // legacy plane does not declare.
                    if !legacy_serves(&legacy, false, language) {
                        return Err(inbharat_error);
                    }
                    legacy
                        .synthesize(text, language)
                        .map_err(|legacy_error| {
                            SpeechError::Backend(format!(
                                "InBharat Audio failed ({inbharat_error}) and the legacy voice plane also failed ({legacy_error})"
                            ))
                        })
                }
            },
        }
    }
}

/// The InBharat Audio route: Qwen3-ASR / OmniVoice behind the audio.cpp CLI
/// subprocess (via the hardened `bharat_audio` module). Buffered-final: the
/// CLI emits one final transcript; no stateful streaming is claimed.
pub struct InbharatSpeechBackend {
    vault_root: String,
}

impl InbharatSpeechBackend {
    pub fn new(vault_root: impl Into<String>) -> Self {
        Self {
            vault_root: vault_root.into(),
        }
    }

    /// Map the manifest's family name (e.g. `omnivoice`, `qwen3-asr`) to the
    /// provider key in `languages.v1.json` (e.g. `omnivoice_tts`,
    /// `qwen3_asr`) for truthful coverage. Resolution lives in the shared
    /// contracts crate: an unresolvable family reports zero coverage instead
    /// of accidentally matching (the old `replace('-', "_")` mapping turned
    /// the production `omnivoice` family into a non-existent key, so the
    /// backend silently claimed no TTS languages at all).
    fn provider_key(family: &str, task: SpeechTask) -> Option<String> {
        resolve_provider_key(family, task)
    }
}

impl SpeechBackend for InbharatSpeechBackend {
    fn backend_name(&self) -> &'static str {
        "inbharat-audio"
    }

    fn status(&self) -> BackendStatus {
        let status = bharat_audio::status(&self.vault_root);
        BackendStatus {
            backend_name: "inbharat-audio",
            ready: status.configured && status.enabled && status.production_ready,
            streaming_class: StreamingClass::BufferedFinal,
            reason: status.reason,
        }
    }

    fn asr_languages(&self) -> Vec<LanguageTag> {
        let status = bharat_audio::status(&self.vault_root);
        status
            .asr_family
            .as_deref()
            .and_then(|family| Self::provider_key(family, SpeechTask::Asr))
            .map(|key| provider_languages(&key, SpeechTask::Asr))
            .unwrap_or_default()
    }

    fn tts_languages(&self) -> Vec<LanguageTag> {
        let status = bharat_audio::status(&self.vault_root);
        status
            .tts_family
            .as_deref()
            .and_then(|family| Self::provider_key(family, SpeechTask::Tts))
            .map(|key| provider_languages(&key, SpeechTask::Tts))
            .unwrap_or_default()
    }

    fn streaming_class(&self) -> StreamingClass {
        StreamingClass::BufferedFinal
    }

    fn transcribe(&self, audio_path: &Path, language: &str) -> Result<Transcription, SpeechError> {
        let status = self.status();
        if !status.ready {
            return Err(SpeechError::NotReady(status.reason));
        }
        let result =
            bharat_audio::transcribe(&self.vault_root, &audio_path.to_string_lossy(), language)
                .map_err(SpeechError::Backend)?;
        // `bharat_audio::transcribe` already returns the canonical tag; if it
        // ever stops doing so, this is a hard error, never a silent passthrough.
        let language = unoone_speech_contracts::canonicalize(&result.language).map_err(|e| {
            SpeechError::Backend(format!(
                "InBharat Audio returned a non-canonical language tag: {e}"
            ))
        })?;
        Ok(Transcription {
            text: result.transcript,
            language,
            processing_time_ms: result.processing_time_ms,
        })
    }

    fn synthesize(&self, text: &str, language: &str) -> Result<Synthesis, SpeechError> {
        let status = self.status();
        if !status.ready {
            return Err(SpeechError::NotReady(status.reason));
        }
        let result = bharat_audio::synthesize(&self.vault_root, text, language)
            .map_err(SpeechError::Backend)?;
        Ok(Synthesis {
            audio_path: PathBuf::from(result.audio_path),
            sample_rate: result.sample_rate,
            duration_seconds: result.duration_seconds,
            processing_time_ms: result.processing_time_ms,
        })
    }

    fn cancel_all(&self) -> Result<(), SpeechError> {
        // The CLI-subprocess route has no in-flight handle registry yet; the
        // inference deadline (bharat_audio::run_command_timeout) is what
        // actually kills a runaway process. Real cooperative cancellation
        // arrives with the C-ABI migration (ibaudio_stream_* + CancellationToken).
        Ok(())
    }
}

/// The legacy Whisper.cpp/Piper route, wrapped behind the same contract.
/// Selected only by the product policy for supported English speech, or by
/// the coverage-gated legacy fallback policy.
/// when the InBharat gate fails.
pub struct LegacyVoiceBackend {
    module: VoiceModule,
}

impl LegacyVoiceBackend {
    pub fn new(vault_root: &str, language: &str) -> Self {
        let config: VoiceConfig = voice::discover_voice_assets(vault_root, language);
        Self {
            module: VoiceModule::new(config),
        }
    }
}

impl SpeechBackend for LegacyVoiceBackend {
    fn backend_name(&self) -> &'static str {
        "legacy-whisper-piper"
    }

    fn status(&self) -> BackendStatus {
        let stt = self.module.check_stt_availability();
        let tts = self.module.check_tts_availability();
        // The plane is "ready" only if both halves exist; partial readiness
        // is reported with the missing half named.
        let ready = stt == voice::VoiceCapabilityStatus::Available
            && tts == voice::VoiceCapabilityStatus::Available;
        let reason = if ready {
            "legacy Whisper/Piper assets present and package-manifest verified".to_string()
        } else {
            format!(
                "legacy voice plane incomplete (STT: {:?}, TTS: {:?})",
                stt, tts
            )
        };
        BackendStatus {
            backend_name: "legacy-whisper-piper",
            ready,
            streaming_class: StreamingClass::BufferedFinal,
            reason,
        }
    }

    fn asr_languages(&self) -> Vec<LanguageTag> {
        // The shipped whisper model is English-only (whisper-base.en); the
        // provider table is the truthful source of that coverage.
        provider_languages("whisper_cpp", SpeechTask::Asr)
    }

    fn tts_languages(&self) -> Vec<LanguageTag> {
        provider_languages("piper_tts", SpeechTask::Tts)
    }

    fn streaming_class(&self) -> StreamingClass {
        StreamingClass::BufferedFinal
    }

    fn transcribe(
        &self,
        audio_path: &Path,
        // The module was constructed with this session language already
        // mapped to the legacy CLI vocabulary (voice::legacy_cli_language).
        _language: &str,
    ) -> Result<Transcription, SpeechError> {
        let result = self.module.transcribe(&audio_path.to_string_lossy());
        // Errors are surfaced as errors, never as transcript text (the old
        // bug); an Error status with no error string is still a failure.
        match result.status {
            voice::VoiceCapabilityStatus::Available => {
                // The module echoes back its own session language; canonicalize
                // it rather than trusting the string blindly.
                let language =
                    unoone_speech_contracts::canonicalize(&result.language).map_err(|e| {
                        SpeechError::Backend(format!(
                            "legacy Whisper STT returned an unusable language tag: {e}"
                        ))
                    })?;
                Ok(Transcription {
                    text: result.text,
                    language,
                    processing_time_ms: result.processing_time_ms,
                })
            }
            other => Err(SpeechError::Backend(format!(
                "legacy Whisper STT failed ({:?}): {}",
                other,
                result.error.unwrap_or_else(|| "no detail".to_string())
            ))),
        }
    }

    fn synthesize(&self, text: &str, _language: &str) -> Result<Synthesis, SpeechError> {
        if text.trim().is_empty() {
            return Err(SpeechError::InvalidInput("TTS text is empty".to_string()));
        }
        let result = self.module.synthesize(text);
        match (&result.audio_path, result.status) {
            (Some(path), voice::VoiceCapabilityStatus::Available) => Ok(Synthesis {
                audio_path: PathBuf::from(path),
                sample_rate: result.sample_rate,
                duration_seconds: result.duration_seconds,
                processing_time_ms: result.processing_time_ms,
            }),
            (_, other) => Err(SpeechError::Backend(format!(
                "legacy Piper TTS failed ({:?}): {}",
                other,
                result.error.unwrap_or_else(|| "no detail".to_string())
            ))),
        }
    }

    fn cancel_all(&self) -> Result<(), SpeechError> {
        // Same as the InBharat route: the deadline runner
        // (voice::run_with_deadline) kills runaway processes; cooperative
        // cancellation arrives with the C-ABI migration.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A root with no SPEECH config and no RUNTIMES: both backends fail closed.
    fn empty_root() -> tempfile::TempDir {
        tempfile::tempdir().expect("tempdir")
    }

    #[test]
    fn cli_backend_reports_buffered_final_streaming_class() {
        let root = empty_root();
        let backend = SpeechRouter::new(
            root.path().to_string_lossy().to_string(),
            SpeechRoutePolicy::InbharatAudioOnly,
        )
        .inbharat_backend();
        assert_eq!(backend.streaming_class(), StreamingClass::BufferedFinal);
        let legacy = LegacyVoiceBackend::new(&root.path().to_string_lossy(), "en-IN");
        assert_eq!(legacy.streaming_class(), StreamingClass::BufferedFinal);
    }

    #[test]
    fn router_never_falls_back_to_legacy_without_policy() {
        let root = empty_root();
        let root_str = root.path().to_string_lossy().to_string();
        let router = SpeechRouter::new(root_str.clone(), SpeechRoutePolicy::InbharatAudioOnly);

        // The InBharat gate fails (no SPEECH config). With the default
        // policy this must surface an error — NOT run the legacy plane.
        let audio = root.path().join("capture.wav");
        std::fs::write(&audio, b"RIFF").unwrap();
        let err = router.transcribe(&audio, "hi").unwrap_err();
        assert!(
            matches!(err, SpeechError::NotReady(_)),
            "default policy must fail closed, got: {err}"
        );

        // Synthesis likewise.
        let err = router.synthesize("hello", "hi").unwrap_err();
        assert!(
            matches!(err, SpeechError::NotReady(_)),
            "default policy must fail closed, got: {err}"
        );
    }

    #[test]
    fn router_falls_back_to_legacy_only_when_policy_permits() {
        let root = empty_root();
        let root_str = root.path().to_string_lossy().to_string();
        let router =
            SpeechRouter::new(root_str.clone(), SpeechRoutePolicy::InbharatAudioThenLegacy);

        // The InBharat gate fails AND the legacy plane is absent — the
        // combined error names BOTH planes, proving the fallback path was
        // taken (and failed closed) rather than silently dropping.
        let audio = root.path().join("capture.wav");
        std::fs::write(&audio, b"RIFF").unwrap();
        let err = router.transcribe(&audio, "en-IN").unwrap_err();
        let message = err.to_string();
        assert!(
            message.contains("legacy voice plane also failed"),
            "fallback policy must surface the legacy failure too, got: {message}"
        );
    }

    #[test]
    fn inbharat_backend_not_ready_without_speech_config() {
        let root = empty_root();
        let backend = InbharatSpeechBackend::new(root.path().to_string_lossy().to_string());
        let status = backend.status();
        assert!(!status.ready, "missing SPEECH config must fail closed");
        assert!(!status.reason.is_empty());
        assert_eq!(status.backend_name, "inbharat-audio");
        assert!(backend.asr_languages().is_empty());
        assert!(backend.tts_languages().is_empty());
    }

    #[test]
    fn fallback_refuses_languages_the_legacy_plane_does_not_serve() {
        let root = empty_root();
        let root_str = root.path().to_string_lossy().to_string();
        let router = SpeechRouter::new(root_str, SpeechRoutePolicy::InbharatAudioThenLegacy);

        // InBharat gate fails (no SPEECH config) AND the language is outside
        // the legacy plane's declared coverage (whisper-base.en is English
        // only). The legacy plane must NOT be consulted — the surfaced error
        // is the InBharat one alone.
        let audio = root.path().join("capture.wav");
        std::fs::write(&audio, b"RIFF").unwrap();
        let err = router.transcribe(&audio, "hi-IN").unwrap_err();
        let message = err.to_string();
        assert!(
            !message.contains("legacy voice plane also failed"),
            "legacy must not run for an uncovered language, got: {message}"
        );
        let err = router.synthesize("hello", "hi").unwrap_err();
        let message = err.to_string();
        assert!(
            !message.contains("legacy voice plane also failed"),
            "legacy must not run for an uncovered language, got: {message}"
        );

        // English IS inside the legacy coverage, so the fallback path runs
        // (and fails closed on the missing assets — proving it was reached).
        let err = router.transcribe(&audio, "en-IN").unwrap_err();
        let message = err.to_string();
        assert!(
            message.contains("legacy voice plane also failed"),
            "fallback must run for a covered language, got: {message}"
        );
    }

    // Owner-caught 2026-10-21: only a NOT-CONFIGURED gate may route to the
    // legacy plane; a runtime failure inside a ready gate must surface.
    #[test]
    fn tts_fallback_runs_only_on_unready_gate_not_runtime_failure() {
        assert!(is_gate_unready(&SpeechError::NotReady(
            "gate not configured".to_string()
        )));
        assert!(
            !is_gate_unready(&SpeechError::Backend(
                "synthesis chunk timed out".to_string()
            )),
            "a runtime Backend failure must never fall through to Piper"
        );
        assert!(!is_gate_unready(&SpeechError::InvalidInput(
            "TTS text is empty".to_string()
        )));
    }

    #[test]
    fn legacy_backend_languages_are_english_only() {
        let root = empty_root();
        let backend = LegacyVoiceBackend::new(&root.path().to_string_lossy(), "en-IN");
        // The shipped whisper-base.en model is English-only; the provider
        // table must never claim Hindi for it.
        let asr = backend.asr_languages();
        assert!(asr.iter().all(|lang| lang.as_str().starts_with("en")));
        assert!(backend.status().streaming_class == StreamingClass::BufferedFinal);
    }
}

/// Capture before queuing native work. Never adopt the next unlocked vault
/// when a delayed microphone, camera or playback worker finally runs.
#[derive(Clone)]
pub(crate) struct MediaSession {
    app: tauri::AppHandle,
    epoch: u64,
    root: String,
    id: String,
}

impl MediaSession {
    pub(crate) fn capture(app: &tauri::AppHandle, requested: Option<&str>) -> Result<Self, String> {
        use tauri::Manager;
        let state = app.state::<crate::DesktopVaultState>();
        let epoch = state.lock_epoch.load(std::sync::atomic::Ordering::SeqCst);
        let root = state
            .vault_root
            .lock()
            .map_err(|_| "Vault unavailable")?
            .clone();
        let id = state
            .vault_id
            .lock()
            .map_err(|_| "Vault unavailable")?
            .clone();
        if root.is_empty() || requested.is_some_and(|r| Path::new(r) != Path::new(&root)) {
            return Err("Unlock the selected Vault before using media.".into());
        }
        let session = Self {
            app: app.clone(),
            epoch,
            root,
            id,
        };
        session.check()?;
        Ok(session)
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        use tauri::Manager;
        let state = self.app.state::<crate::DesktopVaultState>();
        let _guard = crate::session_commit::post_run(|| {
            state.is_unlocked_mirror()
                && state.vault_id.lock().is_ok_and(|id| *id == self.id)
                && state.vault_root.lock().is_ok_and(|root| *root == self.root)
                && state.lock_epoch.load(std::sync::atomic::Ordering::SeqCst) == self.epoch
        })
        .ok_or("Media request stopped. Unlock the same Vault and retry.")?;
        Ok(())
    }
}
