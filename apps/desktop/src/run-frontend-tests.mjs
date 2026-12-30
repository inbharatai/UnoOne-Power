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
const discover = folder => readdirSync(join(frontend, folder))
  .filter(name => name.endsWith('.test.mjs'))
  .sort()
  .map(name => join(folder, name));
const tests = process.argv.length > 2 ? process.argv.slice(2) :
  [...discover('tests'), ...discover(join('tests', 'mounted'))];
if (!tests.length) throw new Error('No frontend test files found');
for (const bridge of [false, true]) {
  const group = tests.filter(file => file.replaceAll('\\', '/').includes('tests/mounted/') === bridge);
  if (!group.length) continue;
  console.log('Running', group.length, 'frontend test files. SmartBridge UI', bridge ? 'on' : 'off');
  const result = spawnSync(process.execPath, [
    '--test', '--test-concurrency=3', '--test-reporter=tap', ...group,
  ], {
    cwd: frontend,
    env: { ...process.env, ...roots, POWER_TEST_BRIDGE: bridge ? '1' : '0' },
    stdio: 'inherit',
  });
  if (result.error) console.error(result.error.message);
  if (result.signal) console.error('Frontend test run terminated by', result.signal);
  if (result.status !== 0) process.exitCode = result.status ?? 1;
}
