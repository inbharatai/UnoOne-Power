import assert from 'node:assert/strict';
import test from 'node:test';
import { createRequire } from 'node:module';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const frontend = fileURLToPath(new URL('../', import.meta.url));
const require = createRequire(join(frontend, 'package.json'));
const { build } = require('esbuild');
const dir = mkdtempSync(join(tmpdir(), 'unoone-browser-window-'));
process.on('exit', () => rmSync(dir, { recursive: true, force: true }));
const outfile = join(dir, 'browserWorkspaceWindow.cjs');
await build({
  entryPoints: [join(frontend, 'src/lib/browserWorkspaceWindow.ts')],
  outfile,
  bundle: true,
  platform: 'node',
  format: 'cjs',
});
const { revealBrowserWorkspaceWindow } = require(outfile);

test('reveal restores and maximizes an existing minimized browser without stealing focus in background mode', async () => {
  const calls = [];
  const window = {
    show: async () => calls.push('show'),
    maximize: async () => calls.push('maximize'),
    setFocus: async () => calls.push('focus'),
  };
  await revealBrowserWorkspaceWindow(window, false);
  assert.deepEqual(calls, ['show', 'maximize']);
});

test('reveal maximizes and focuses the browser for a direct user request', async () => {
  const calls = [];
  const window = {
    show: async () => calls.push('show'),
    maximize: async () => calls.push('maximize'),
    setFocus: async () => calls.push('focus'),
  };
  await revealBrowserWorkspaceWindow(window, true);
  assert.deepEqual(calls, ['show', 'maximize', 'focus']);
});

test('a window-manager maximize failure does not prevent focus or fail the session', async () => {
  const calls = [];
  const window = {
    show: async () => calls.push('show'),
    maximize: async () => { calls.push('maximize'); throw new Error('unsupported'); },
    setFocus: async () => calls.push('focus'),
  };
  await assert.doesNotReject(revealBrowserWorkspaceWindow(window, true));
  assert.deepEqual(calls, ['show', 'maximize', 'focus']);
});
