"""Offline smoke tests: python3 tests/training_smartvm_synthetic.py.

Exercise the source functions without Cargo, Windows, weights, vault or worker.
This extracts named source ranges and drops serde attributes. ModelConfig is
reduced to its three binding fields; a std-only tempdir replaces tempfile.
A source reorganization can break extraction. This is NOT a desktop build.
"""
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory

SRC = Path(__file__).resolve().parents[1] / 'src'


def read(module):
    return (SRC / (module + '.rs')).read_text(encoding='utf-8')


def part(text, start, end):
    first = text.index(start)
    return text[first:text.index(end, first)] + '\n'


STUBS = '''#![allow(dead_code,unused_imports)]
#[derive(Default,Clone)]
struct ModelConfig {
    lora_adapter_path: Option<String>,
    lora_adapter_sha256: Option<String>,
    lora_base_sha256: Option<String>,
}
mod tempfile {
    use std::{path::{Path,PathBuf}, sync::atomic::{AtomicUsize,Ordering}};
    static N: AtomicUsize = AtomicUsize::new(0);
    pub struct D(PathBuf);
    impl D { pub fn path(&self) -> &Path { &self.0 } }
    impl Drop for D { fn drop(&mut self) { std::fs::remove_dir_all(&self.0).unwrap(); } }
    pub fn tempdir() -> std::io::Result<D> {
        let p = std::env::current_dir()?.join(format!("test-{}",N.fetch_add(1,Ordering::SeqCst)));
        std::fs::create_dir(&p)?;
        Ok(D(p))
    }
}
'''


def suite(job, evaluation, vm):
    types = part(evaluation, '#[derive(Debug, Clone, Serialize, PartialEq)]\npub struct ItemResult',
                 '#[derive(Debug, Clone, Serialize)]\npub struct EvalOutcome')
    return ''.join([
        STUBS,
        'mod local_install {', part(read('local_install'), 'use std::fs;', 'pub fn roots('), '}\n',
        part(job, 'pub const JOB_STATUS_QUEUED', 'const SCAN_LIMIT'),
        part(job, 'fn status_transition_allowed', 'impl TrainingJobRecord'),
        part(job, 'fn completion_in_flight_slot', '/// Whether a trainer child'),
        part(job, 'fn mark_completion_in_flight', '// Windows denies'),
        part(job, 'struct PendingAdapter', '/// Run the leaf'),
        part(job, 'fn disqualify', 'fn finish_failed'),
        part(job, '    #[test]\n    fn negative_evidence', '    #[test]\n    fn removed_dataset_blocks'),
        # Real Vault and serde_json provenance tests run with the desktop crate.
        part(job, '#[cfg(not(windows))]\npub(crate) fn trainer_lease', '// A surviving worker'),
        part(job, '    #[cfg(not(windows))]\n    #[test]\n    fn unsupported_lease', '    #[cfg(windows)]'),
        part(job, '    #[test]\n    fn transitions_forward', '    #[test]\n    fn vault_roundtrip'),
        re.sub(r'#\[serde[^\n]+', '', types.replace(', Serialize', '')),
        part(evaluation, 'pub fn suite_suite_outcomes', '/// The full pre-registered eval'),
        part(evaluation, '    #[test]\n    fn scratch_configs', '    #[test]\n    fn judges_are'),
        part(evaluation, '    fn leg(suite', '    #[test]\n    fn refusal_marker_list'),
        part(vm, 'fn bounded_text', 'impl Tool for SmartVmWasiTool'),
        '''#[test] fn smartvm_bounded_utf8() {
            assert!(bounded_text(&[255]).is_err());
            let mut s = "abc€".to_owned();
            truncate_utf8(&mut s,4);
            assert_eq!(s,"abc");
        }''',
    ])


def check_wiring(job, evaluation, vm):
    # Structural checks only: these do not run the Windows paths.
    assert vm.index('trainer_lease(&self.package_root)') < vm.index('run_isolated_cancellable(')
    assert vm.index('self.validate_arguments(arguments)?') < vm.index('self.module_bytes(module_path)?')
    assert 'trainer_lease(vault_root)?' in part(job, 'fn reserve_orphan', 'fn resume_orphaned_jobs')
    assert 'trainer_lease(vault_root)?' in part(job, 'pub fn start_training_job', 'fn stage_dataset_files')
    assert 'lease.try_clone()' in part(job, 'fn spawn_training_child', 'pub struct JobPollOutcome')
    assert '.stdin(std::process::Stdio::from(stdin))' in part(job, 'async fn convert_adapter_to_gguf', 'fn read_loss_tail')
    assert '.bearer_auth(api_key)' in evaluation and 'Some(base_sha256)' in evaluation
    assert (job.index('if !verdict_pass') < job.index('PendingAdapter::copy')
            < job.index('model_compat::save_adapter_entry_to_vault')
            < job.index('model_compat::remove_adapter_entry_from_vault'))
    print('8 static wiring checks passed')


def main():
    sources = read('training_job'), read('training_eval'), read('smartvm_tool')
    with TemporaryDirectory() as directory:
        root = Path(directory)
        source = root / 'test.rs'
        source.write_text(suite(*sources), encoding='utf-8')
        binary = root / 'synthetic.exe'
        subprocess.run(['rustc', '--edition', '2021', '--test', source, '-o', binary], check=True)
        subprocess.run([binary], cwd=root, check=True)
        for _ in range(30):
            subprocess.run([binary, 'concurrent_orphan'], cwd=root, stdout=subprocess.DEVNULL, check=True)
        print('30 additional races passed')
    check_wiring(*sources)


if __name__ == '__main__':
    main()
