import assert from 'node:assert/strict';
import { test, after } from 'node:test';
import { tmpdir } from 'node:os';
import { createRequire } from 'node:module';
import { readFileSync, writeFileSync, rmSync, mkdtempSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { join, resolve } from 'node:path';
import { execFileSync } from 'node:child_process';

const frontend = fileURLToPath(new URL('../', import.meta.url));
const root = resolve(frontend, '../../..');
const require = createRequire(join(frontend, 'package.json'));
const { build } = require('esbuild');

test('standard frontend exposes local training while qualification and SmartBridge switches stay off', async () => {
  const result = await build({
    entryPoints: [join(frontend, 'src/lib/experimental.ts')],
    bundle: true, write: false, format: 'esm', platform: 'browser',
    define: { __LAB_CONTROLS__: 'false', __SMARTBRIDGE_UI__: 'false' },
  });
  const policy = await import(`data:text/javascript;base64,${Buffer.from(result.outputFiles[0].text).toString('base64')}`);
  assert.equal(policy.localTrainingUi, true);
  assert.equal(policy.labControls, false);
  assert.equal(policy.smartBridgeUi, false);
});

// Compile only std-only policy from the real source, never the application.
// No worker, Python, model, vault or training process is launched by these tests.
const scratch = mkdtempSync(join(tmpdir(), 'power-policy-'));
after(() => rmSync(scratch, {recursive: true, force: true}));
const native = join(root, 'apps/desktop/src-tauri/src');
const job = readFileSync(join(native, 'training_job.rs'), 'utf8');
const rustPath = value => value.replaceAll('\\', '/');

function item(name) {
  const match = job.match(new RegExp(`^(?:fn|enum) ${name}\\b[\\s\\S]*?^}`, 'm'));
  assert.ok(match, `actual training_job.rs item ${name} exists`);
  return match[0];
}

function rustc(args) {
  return execFileSync('rustc', ['--edition=2021', ...args], {
    cwd: scratch, encoding: 'utf8', windowsHide: true, timeout: 60000,
  });
}

test('native standard policy permits only local training and retains workspace and recovery restrictions', () => {
  const file = join(scratch, 'standard_policy.rs');
  const exe = join(scratch, process.platform === 'win32' ? 'standard_policy.exe' : 'standard_policy');
  const constants = job.match(/^pub const JOB_STATUS_\w+: &str = "[^"]+";/gm);
  const autoResume = job.match(/^const AUTO_RESUME_QUALIFIED: bool = (?:true|false);/m);
  assert.ok(constants?.length >= 9);
  assert.ok(autoResume);
  writeFileSync(file, `
#[path = "${rustPath(join(native, 'beta_scope.rs'))}"] mod beta_scope;
mod learning_corrections { pub const WORKSPACE_PERSONAL: &str = "personal"; }
${constants.join('\n')}
${autoResume[0]}
${item('require_training_scope')}
#[derive(Debug, PartialEq)]
${item('OrphanAction')}
${item('orphan_action')}
${item('orphan_action_with_artifacts')}
${item('orphan_action_with_recovery')}
fn main() {
    // This executable is deliberately compiled without cfg(test) or lab features.
    assert!(!beta_scope::LAB);
    assert!(beta_scope::LOCAL_TRAINING);
    for name in ["learning_training_start", "learning_training_consent_grant",
        "learning_source_authorize_training", "learning_adapter_attach", "learning_dataset_build",
        "learning_training_cancel", "learning_training_consent_revoke"] {
        assert!(!beta_scope::restricted(name), "{name}");
    }
    for name in ["provider_request", "personal_prepare_provider_draft", "whatsapp_status",
        "web_conn_check", "whatsapp_link", "whatsapp_qr", "web_conn_open",
        "web_conn_confirm", "web_conn_monitor", "unopack_import"] {
        assert!(beta_scope::restricted(name), "{name}");
    }
    assert!(require_training_scope(beta_scope::LOCAL_TRAINING, "personal").is_ok());
    assert!(require_training_scope(false, "personal").is_err());
    for workspace in ["company", "", "unknown", "Personal"] {
        assert!(require_training_scope(beta_scope::LOCAL_TRAINING, workspace).is_err());
    }
    assert!(!AUTO_RESUME_QUALIFIED);
    for status in [JOB_STATUS_QUEUED, JOB_STATUS_PREPARING, JOB_STATUS_TRAINING] {
        assert_eq!(orphan_action(status), OrphanAction::FailTrainerLost);
        assert_eq!(orphan_action_with_artifacts(status, true), OrphanAction::ResumeCompletion);
        assert_eq!(orphan_action_with_recovery(status, false, true, AUTO_RESUME_QUALIFIED), OrphanAction::FailTrainerLost);
    }
    for status in [JOB_STATUS_CONVERTING, JOB_STATUS_EVALUATING] {
        assert_eq!(orphan_action(status), OrphanAction::ResumeCompletion);
    }
    for status in [JOB_STATUS_COMPLETED, JOB_STATUS_REJECTED, JOB_STATUS_FAILED, JOB_STATUS_CANCELLED, "unknown"] {
        assert_eq!(orphan_action(status), OrphanAction::Terminal);
    }
    println!("standard dispatch, personal scope and recovery policy passed; LAB=false");
}
`);
  rustc([file, '-o', exe]);
  const output = execFileSync(exe, [], { encoding: 'utf8', windowsHide: true, timeout: 10000 });
  assert.match(output, /policy passed; LAB=false/);
  console.log(output.trim());
});

test('native beta_scope focused unit tests pass', () => {
  const exe = join(scratch, process.platform === 'win32' ? 'beta_scope_tests.exe' : 'beta_scope_tests');
  rustc(['--test', join(native, 'beta_scope.rs'), '-o', exe]);
  const output = execFileSync(exe, [], { encoding: 'utf8', windowsHide: true, timeout: 10000 });
  assert.match(output, /2 passed; 0 failed/);
  console.log(output.trim());
});
