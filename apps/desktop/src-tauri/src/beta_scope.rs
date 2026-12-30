//! Stable builds exclude unqualified effects even if an old UI or saved setting requests them.
pub const LAB: bool = cfg!(test) || cfg!(feature = "qualification-lab");
// Standard local-training workflow only; this is availability, never consent
// or qualification of a runtime, dataset, model, adapter or recovery attempt.
// Keep aligned with experimental.ts::localTrainingUi.
pub const LOCAL_TRAINING: bool = true;
pub fn restricted(name: &str) -> bool {
    if matches!(
        name,
        "learning_training_start"
            | "learning_training_consent_grant"
            | "learning_source_authorize_training"
            | "learning_adapter_attach"
            | "learning_dataset_build"
    ) {
        return !LOCAL_TRAINING;
    }
    matches!(
        name,
        "provider_request"
            | "personal_prepare_provider_draft"
            | "whatsapp_status"
            | "web_conn_check"
            | "whatsapp_link"
            | "whatsapp_qr"
            | "web_conn_open"
            | "web_conn_confirm"
            | "web_conn_monitor"
            | "unopack_import"
    )
}
#[test]
fn stable_denies_new_experiments_but_preserves_revoke_stop_and_core() {
    for name in [
        "provider_request",
        "whatsapp_link",
        "whatsapp_status",
        "web_conn_check",
        "unopack_import",
    ] {
        assert!(restricted(name))
    }
    for name in [
        "peer_sync_cancel",
        "peer_sync_command",
        "unopack_export",
        "whatsapp_unlink",
        "learning_training_cancel",
        "learning_training_consent_revoke",
        "web_conn_disconnect",
        "harness_chat",
        "safe_account",
        "whatsapp_local_review",
        "web_conn_local_review",
        "review_local_routing",
        "learning_compute_preview",
        "local_reference",
        "browser_dock",
        "learning_skill_verify",
        "harness_stop_run",
        "revoke_local_model_download_policy",
    ] {
        assert!(!restricted(name))
    }
}

#[test]
fn standard_local_training_does_not_enable_other_lab_effects() {
    assert!(LOCAL_TRAINING);
    for name in [
        "learning_training_start",
        "learning_training_consent_grant",
        "learning_source_authorize_training",
        "learning_adapter_attach",
        "learning_dataset_build",
        "learning_training_cancel",
        "learning_training_consent_revoke",
    ] {
        assert!(!restricted(name), "{name}");
    }
    for name in [
        "provider_request",
        "personal_prepare_provider_draft",
        "whatsapp_link",
        "web_conn_open",
        "unopack_import",
    ] {
        assert!(restricted(name), "{name}");
    }
}
