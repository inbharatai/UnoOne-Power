//! Compiles actual desktop granted-folder and process modules without Tauri/WebKit.
//! No process invocation is used by the personal source template.
#![allow(dead_code, unused_variables)]
#[path = "../../../apps/desktop/src-tauri/src/desktop_process.rs"]
mod desktop_process;
// The included desktop_process.rs calls `crate::console_child` —
// `crate` here is THIS test crate, so it gets a matching stub (the real
// module lives in the desktop crate and pulls tokio, which this test
// crate does not depend on; nothing here spawns a process).
mod console_child {
    pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    pub fn hide_console(_command: &mut std::process::Command) {}
}
// The included granted_fs.rs routes .pdf/.docx through `crate::documents`
// (the desktop documents lane, which pulls lopdf/zip — dependencies this
// template crate does not carry). `crate` here is THIS test crate, so it
// gets honest stubs: the document lane is simply UNAVAILABLE in this
// template and every PDF/DOCX read is an honest refusal (never a UTF-8
// crash), exactly like console_child documents above.
mod documents {
    pub const MAX_INPUT_BYTES: usize = 20 * 1024 * 1024;
    use std::path::Path;
    pub const DESKTOP_DOCUMENTS_LANE: bool = false;
    pub const NO_TEXT_LAYER_MARKER: &str = "No readable text layer";
    pub fn extract_pdf_text(_path: &Path) -> Result<String, String> {
        Err("the documents text-layer extractor (lopdf) is not compiled into this template".into())
    }
    pub fn extract_docx_text(_path: &Path) -> Result<String, String> {
        Err("the documents DOCX extractor (zip) is not compiled into this template".into())
    }
    pub(crate) struct PdfPageImages {
        pub(crate) images: Vec<(u32, Vec<u8>)>,
        pub(crate) skipped: Vec<String>,
    }
    pub fn extract_pdf_page_images(
        _path: &Path,
        _max_images: usize,
    ) -> Result<PdfPageImages, String> {
        Err("the documents page-image extractor (lopdf) is not compiled into this template".into())
    }
}
// The included granted_fs.rs routes bare images and scanned PDFs through
// `crate::windows_ocr` (the desktop's OS-bundled local OCR lane, which pulls
// the WinRT `windows` crate — a dependency this template crate does not
// carry). `crate` here is THIS test crate, so it gets an honest stub: OCR is
// UNAVAILABLE in this template and every image read is an honest refusal,
// never a fabricated read, exactly like the documents stubs above.
mod windows_ocr {
    pub const MAX_OCR_TEXT_BYTES: usize = 8000;
    pub fn render_and_ocr_pdf_pages(
        _pdf: &[u8],
        _max_pages: usize,
    ) -> Result<(u32, Vec<(u32, Result<String, String>)>), String> {
        Err("WinRT page rendering unavailable in this test template".into())
    }
    pub const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
    pub fn ocr_available() -> bool {
        false
    }
    pub fn ocr_image_bytes(_image: &[u8]) -> Result<String, String> {
        Err("the local OCR engine (WinRT) is not compiled into this template".into())
    }
}
mod doc_writer {
    pub fn render_pdf_bytes(_title: &str, _lines: &[String]) -> Result<Vec<u8>, String> {
        Err("lopdf is not compiled into this template".into())
    }
    pub fn render_docx_bytes(_lines: &[String]) -> Result<Vec<u8>, String> {
        Err("zip is not compiled into this template".into())
    }
    pub fn render_scanned_pdf_bytes(_raw_bytes: &[u8]) -> Result<Vec<u8>, String> {
        Err("lopdf is not compiled into this template".into())
    }
    pub fn render_blank_png() -> Result<Vec<u8>, String> {
        Err("png is not compiled into this template".into())
    }
}
#[path = "../../../apps/desktop/src-tauri/src/granted_fs.rs"]
mod granted_fs;
use inbharat_harness_core::RootedFs;
#[test]
fn personal_scoped_actual_granted_file_read_denies_outside_and_symlink() {
    let base = tempfile::tempdir().unwrap();
    let granted = base.path().join("granted");
    std::fs::create_dir(&granted).unwrap();
    let file = granted.join("selected.txt");
    std::fs::write(&file, "selected-file-effect-marker").unwrap();
    let outside = base.path().join("secret.txt");
    std::fs::write(&outside, "OUTSIDE-SECRET").unwrap();
    let folders = granted_fs::GrantedFolders::new(vec![RootedFs::new(&granted).unwrap()]).unwrap();
    assert!(folders.try_route_absolute(&outside).is_none());
    assert!(folders.read_text("../secret.txt").is_err());
    let (fence, relative) = folders.try_route_absolute(&file).unwrap();
    assert_eq!(
        fence.read_text(relative).unwrap(),
        "selected-file-effect-marker"
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, granted.join("escape.txt")).unwrap();
        assert!(folders.read_text("escape.txt").is_err());
    }
}

#[path = "../../../apps/desktop/src-tauri/src/plan_step_progress.rs"]
mod plan_step_progress;

#[cfg(test)]
mod exact04 {
    use super::*;
    use inbharat_harness_core::{
        plan::{OwnerApproval, PlanApprovalHook, PlanApprovalRequest, StepObserver},
        providers::{ConfirmationRequest, LocalFenceSandboxProvider},
        *,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    };
    struct AllowTools;
    impl PermissionProvider for AllowTools {
        fn authorize(&self, _: &str, _: Capability, _: &str) -> HarnessResult<PermissionDecision> {
            Ok(PermissionDecision::Allow)
        }
    }
    impl ConfirmationProvider for AllowTools {
        fn confirm(&self, _: &ConfirmationRequest) -> HarnessResult<ConfirmationOutcome> {
            Ok(ConfirmationOutcome::AllowedOnce)
        }
    }
    struct Owner(bool, Arc<AtomicUsize>);
    impl PlanApprovalHook for Owner {
        fn request_owner_approval(&self, r: &PlanApprovalRequest) -> Result<(), String> {
            assert_eq!(r.steps.len(), 2);
            assert_eq!(r.steps[0].tool_id, "fs.write");
            assert_eq!(r.steps[1].tool_id, "fs.read");
            self.1.fetch_add(1, Ordering::SeqCst);
            if self.0 {
                Ok(())
            } else {
                Err("synthetic owner denied".into())
            }
        }
    }
    #[test]
    fn exact_write_grammar_refuses_ambiguous_or_outside_scope() {
        for s in [
            "Quote: Write amber to f.txt",
            "Write this to f.txt",
            "Write amber to ../f.txt",
            "Write x to /tmp/a.txt",
            "Write x to a.pdf",
            "Write foo to a.txt and send it",
            "Write x to .profile.txt",
            "Write x to NUL.txt",
            "Write x to name:stream.txt",
            "Write x to a.txt\nthen clean up",
            "Write \"hello\" to f.txt\n\nCurrent user request:\nWrite x to a.txt",
        ] {
            assert!(runtime::resolve_user_text_write(s).is_none(), "{s}");
        }
    }
    #[test]
    fn approved_real_write_readback_and_restart() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("data");
        std::fs::create_dir(&root).unwrap();
        let vr = t.path().join("vault");
        let pass = b"synthetic-owner-test";
        unoone_vault_core::Vault::create(&vr, pass).unwrap();
        let caps = CapabilitySet::from_slice(&[
            Capability::Model,
            Capability::Workspace,
            Capability::FileRead,
            Capability::FileWrite,
        ]);
        let h = HarnessBuilder::new(Arc::new(LocalExecutionBroker::new(
            RootedFs::new(&root).unwrap(),
            Vec::<String>::new(),
        )))
        .unwrap()
        .sandbox_provider(Arc::new(LocalFenceSandboxProvider {
            granted: caps.clone(),
        }))
        .confirmation_provider(Arc::new(AllowTools))
        .permission_provider(Arc::new(AllowTools))
        .build();
        let count = Arc::new(AtomicUsize::new(0));
        let open = || {
            let mut v = unoone_vault_core::Vault::open(&vr).unwrap();
            v.unlock(pass).unwrap();
            StepObserver(Arc::new(plan_step_progress::PlanStepProgressHook {
                conversation_id: "exact-04".into(),
                vault: Arc::new(Mutex::new(Some(v))),
                folders: granted_fs::GrantedFolders::new(vec![RootedFs::new(&root).unwrap()])
                    .unwrap(),
            }))
        };
        let test = |raw: &str, allow: bool, observer: &StepObserver| {
            let opts = RunOptions {
                explicit_level: Some(ExecutionLevel::L3),
                capabilities: caps.clone(),
                plan_gate_anchor: Some(raw.into()),
                plan_approval: Some(OwnerApproval(Arc::new(Owner(allow, count.clone())))),
                plan_step_observer: Some(observer.clone()),
                pre_resolved_action: Some(runtime::resolve_user_text_write(raw).unwrap()),
                ..Default::default()
            };
            h.run(
                "Trusted host supplied the attached plan objective",
                &opts,
                &CancellationToken::new(),
            )
        };
        let obs = open();
        let prompts = [
            ("Write saffron to fresh.txt", "fresh.txt", "saffron"),
            (
                "Write \"Due: -12.34 INR\" into billing/amount.md",
                "billing/amount.md",
                "Due: -12.34 INR",
            ),
            (
                "WRITE \"नमस्ते भारत\" to greeting.txt",
                "greeting.txt",
                "नमस्ते भारत",
            ),
            ("write \"অসমীয়া ভাষা\" to note.txt", "note.txt", "অসমীয়া ভাষা"),
            ("Write \"A,B,C\" to data.csv", "data.csv", "A,B,C"),
            (
                "Write \"Café / Zürich\" to cities.txt",
                "cities.txt",
                "Café / Zürich",
            ),
        ];
        assert!(test(prompts[0].0, false, &obs).is_err());
        assert!(!root.join("fresh.txt").exists());
        assert_eq!(count.load(Ordering::SeqCst), 1);
        for (raw, path, want) in prompts {
            let (out, s) = test(raw, true, &obs).unwrap();
            assert!(out.output.starts_with("Done."));
            assert_eq!(out.tool_calls, 2);
            assert_eq!(std::fs::read(root.join(path)).unwrap(), want.as_bytes());
            assert!(!s
                .events()
                .iter()
                .any(|e| matches!(e.data, EventData::RequestHeader { .. })));
            assert!(s.replay().is_ok());
        }
        assert_eq!(count.load(Ordering::SeqCst), 7);
        drop(obs);
        let next = open();
        let (r, _) = test(prompts[0].0, true, &next).unwrap();
        assert!(r.output.starts_with("Recovered"));
        assert_eq!(r.tool_calls, 1);
        std::fs::write(root.join("fresh.txt"), "changed").unwrap();
        assert!(test(prompts[0].0, true, &next).is_err());
        assert_eq!(
            std::fs::read_to_string(root.join("fresh.txt")).unwrap(),
            "changed"
        );
        println!("six distinct literal tasks verified, 0 inference; approval denial=1; restarted: exact recovered, external drift held");
    }
}
