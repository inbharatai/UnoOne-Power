// One command, full mounted frontend battery. Each suite historically needs
// its own out-of-repo jsdom tool root via *_TEST_TOOL_ROOT — this runner
// carries that wiring so nobody has to know it. Suites with no dedicated
// root reuse the knowledge root (jsdom@26.1.0, asserted by every harness).
//
// Run from apps/desktop/src:  node tests/run-mounted.mjs
// Explicit roots win:         node tests/run-mounted.mjs --roots-dir=C:/path/to/roots
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const frontendRoot = fileURLToPath(new URL('../', import.meta.url));
const override = process.argv.find(a => a.startsWith('--roots-dir='));
const rootsBase = override ? override.split('=')[1] : 'C:/Users/alexa/work';

// Which env var each harness reads (see the matching tests/*-README.md).
// Suites not listed here need no jsdom tool root and run plain.
const rootFor = {
  KNOWLEDGE_TEST_TOOL_ROOT: join(rootsBase, '.knowledge-test-tools'),
  CODING_TASK_TEST_TOOL_ROOT: join(rootsBase, '.coding-test-tools'),
  CHAT_VIEW_TEST_TOOL_ROOT: join(rootsBase, '.chatview-test-tools'),
  READINESS_TEST_TOOL_ROOT: join(rootsBase, '.readiness-test-tools'),
  PERSONAL_TEST_TOOL_ROOT: join(rootsBase, '.personal-test-tools'),
  // local-vault / lock-policy / model-setup / smooth-lock harnesses have no
  // dedicated root; they want jsdom@26.1.0 out-of-repo — knowledge supplies.
  LOCAL_VAULT_TEST_TOOL_ROOT: join(rootsBase, '.knowledge-test-tools'),
};

const suites = [[
  'assistant-mounted', 'KNOWLEDGE_TEST_TOOL_ROOT',
], [
  'web-connections-mounted', 'KNOWLEDGE_TEST_TOOL_ROOT',
], [
  'knowledge-view', 'KNOWLEDGE_TEST_TOOL_ROOT',
], [
  'chat-view-mounted', 'CHAT_VIEW_TEST_TOOL_ROOT',
], [
  'personal-execution-mounted', 'CHAT_VIEW_TEST_TOOL_ROOT',
], [
  'local-vault-mounted', 'LOCAL_VAULT_TEST_TOOL_ROOT',
], [
  'lock-policy-mounted', 'LOCAL_VAULT_TEST_TOOL_ROOT',
], [
  'smooth-lock-mounted', 'LOCAL_VAULT_TEST_TOOL_ROOT',
], [
  'model-setup-mounted', 'LOCAL_VAULT_TEST_TOOL_ROOT',
], [
  'model-readiness-mounted', 'READINESS_TEST_TOOL_ROOT',
], [
  'peer-sync-mounted', 'PERSONAL_TEST_TOOL_ROOT',
], [
  'personal-agent-mounted', 'PERSONAL_TEST_TOOL_ROOT',
], [
  'provider-mounted', 'PERSONAL_TEST_TOOL_ROOT',
], [
  'status-unknown-mounted', 'KNOWLEDGE_TEST_TOOL_ROOT',
]].map(([name, varName]) => ({ name, varName, root: rootFor[varName] }));

// Plain suites (no DOM tool root): fast unit + pure-lane checks.
const plain = [
  'agent-runs', 'browser-workspace-window', 'chat-context', 'context-core', 'context-parity',
  'readiness', 'speech-normalize', 'spawn-card',
];

let failed = 0;
for (const { name, varName, root } of suites) {
  if (!existsSync(root)) {
    console.log(`MISSING ROOT  ${varName} -> ${root}`);
    failed++;
    continue;
  }
  const env = { ...process.env, [varName]: root };
  // Mounted suites run strictly one at a time (each owns its global DOM).
  const r = spawnSync('node', ['--test', '--test-concurrency=1', `tests/${name}.test.mjs`], {
    cwd: frontendRoot, env, encoding: 'utf8', timeout: 300000,
  });
  const out = (r.stdout || '') + (r.stderr || '');
  const pass = /ℹ pass (\d+)/.exec(out)?.[1] ?? '?';
  const fail = /ℹ fail (\d+)/.exec(out)?.[1];
  if (r.status === 0) console.log(`PASS  ${name}  (${pass} tests)`);
  else {
    failed++;
    console.log(`FAIL ${name}  exit=${r.status} fail=${fail ?? '?'}`);
    const tail = out.split('\n').filter(l => /✖|AssertionError|Error:|Unexpected/.test(l)).slice(-8).join('\n');
    console.log(tail.split(/\r?\n/).map(l => `    | ${l}`).join('\n'));
  }
}
for (const name of plain) {
  const r = spawnSync('node', ['--test', '--test-concurrency=1', `tests/${name}.test.mjs`], {
    cwd: frontendRoot, encoding: 'utf8', timeout: 300000,
  });
  const out = (r.stdout || '') + (r.stderr || '');
  const pass = /ℹ pass (\d+)/.exec(out)?.[1] ?? '?';
  if (r.status === 0) console.log(`PASS  ${name}  (${pass} tests)`);
  else {
    failed++;
    console.log(`FAIL ${name}  exit=${r.status}`);
    console.log(out.split('\n').slice(-15).join('\n'));
  }
}
console.log(failed === 0 ? 'ALL MOUNTED+UNIT SUITES GREEN' : `${failed} SUITE(S) FAILED`);
process.exit(failed === 0 ? 0 : 1);
