import { spawnSync } from 'node:child_process';
import { readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { join } from 'node:path';

const frontend = fileURLToPath(new URL('./', import.meta.url));
const roots = {
  ASSISTANT_TEST_TOOL_ROOT: frontend,
  CHAT_VIEW_TEST_TOOL_ROOT: frontend,
  CODING_TASK_TEST_TOOL_ROOT: frontend,
  KNOWLEDGE_TEST_TOOL_ROOT: frontend,
  LOCAL_VAULT_TEST_TOOL_ROOT: frontend,
  PERSONAL_TEST_TOOL_ROOT: frontend,
  READINESS_TEST_TOOL_ROOT: frontend,
  SMOOTH_LOCK_TEST_TOOL_ROOT: frontend,
};
const tests = process.argv.length > 2 ? process.argv.slice(2) : readdirSync(join(frontend, 'tests'))
  .filter(name => name.endsWith('.test.mjs'))
  .sort()
  .map(name => join('tests', name));
if (tests.length === 0) {
  console.error('No frontend .test.mjs files found.');
  process.exit(1);
}


console.log(`Running ${tests.length} frontend test files.`);
const result = spawnSync(process.execPath, [
  '--test', '--test-concurrency=3', '--test-reporter=tap', ...tests,
], {
  cwd: frontend,
  env: { ...process.env, ...roots, POWER_TEST_BRIDGE: tests.some(test => test.includes('known-drift')) ? '1' : '0' },
  stdio: 'inherit',
});
if (result.error) console.error(result.error.message);
if (result.signal) console.error(`Frontend test run terminated by ${result.signal}.`);
process.exitCode = result.status ?? 1;
