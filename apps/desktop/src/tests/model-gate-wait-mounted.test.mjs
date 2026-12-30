import assert from 'node:assert/strict';
import test from 'node:test';
import { createRequire } from 'node:module';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

// Same real React/esbuild + official mockIPC + external pinned JSDOM pattern
// as model-readiness-mounted.test.mjs. Run sequentially (global DOM).
const frontend = fileURLToPath(new URL('../', import.meta.url));
const require = createRequire(join(frontend, 'package.json'));
const toolRoot = process.env.READINESS_TEST_TOOL_ROOT || process.env.KNOWLEDGE_TEST_TOOL_ROOT;
if (!toolRoot) throw new Error('Set READINESS_TEST_TOOL_ROOT to an external tool root containing jsdom@26.1.0 (see existing knowledge-README.md).');
const tools = createRequire(join(resolve(toolRoot), 'package.json'));
const { JSDOM } = tools('jsdom');
assert.equal(tools('jsdom/package.json').version, '26.1.0');
const React = require('react');
const { act } = React;
const { build } = require('esbuild');
const { mockIPC, clearMocks } = require('@tauri-apps/api/mocks');
const dir = mkdtempSync(join(tmpdir(), 'unoone-gate-wait-'));
process.on('exit', () => rmSync(dir, { recursive: true, force: true }));
async function bundle(name) {
  const outfile = join(dir, `${name}.cjs`);
  await build({ entryPoints: [join(frontend, `src/components/${name}.tsx`)], outfile, bundle: true, platform: 'node', format: 'cjs', jsx: 'automatic', plugins: [{ name: 'real-react', setup(builder) {
    builder.onResolve({ filter: /^react(?:\/.*)?$/ }, ({ path }) => ({ path: require.resolve(path), external: true }));
  } }] });
  return require(outfile)[name];
}
const ModelManager = await bundle('ModelManager');
const model = (path, available = true) => ({ path, name: path, available, quantization: 'manifest-verified', context_length: 4096, context_verified: true, file_size_gb: 2 });
const config = { model_path: '/one.gguf', context_size: 4096, batch_size: 512, threads: 4, gpu_layers: -1, temperature: 0.5, top_p: 0.9, top_k: 40, repeat_penalty: 1.1, max_tokens: 1024 };
async function mount(t, commands = {}, clockMs = 1150) {
  const dom = new JSDOM('<div id="root"></div>', { url: 'https://gate-wait.test.invalid/' });
  const keys = ['window', 'document', 'navigator', 'Event', 'MouseEvent', 'HTMLElement', 'IS_REACT_ACT_ENVIRONMENT'];
  const old = new Map(keys.map(k => [k, Object.getOwnPropertyDescriptor(globalThis, k)]));
  for (const key of keys) Object.defineProperty(globalThis, key, { configurable: true, writable: true, value: key === 'IS_REACT_ACT_ENVIRONMENT' ? true : dom.window[key] });
  const unexpected = [];
  const defaults = {
    smartbridge_settings: ({ request }) => { if (request.action !== 'view') unexpected.push(request.action); throw new Error('Unavailable'); },
    detect_vault: () => ({ detected: true, vault_root: '/existing/vault' }),
    list_models: () => [model('/one.gguf'), model('/two.gguf', false)],
    detect_acceleration: () => ['CPU'],
    // NOT_LOADED (not LOADED like the readiness test): the pane under test
    // is exactly the "why has my model not started yet" state.
    get_model_status: () => 'NOT_LOADED',
    get_model_config: () => ({ ...config }),
    get_security_level: () => 'STANDARD',
    model_cache_status: () => ({ staged: false, cached_path: null, sha256: 'expected' }),
    get_context_budget: () => ({ native_context: 4096, granted_context: 4096, reasons: [], kv_estimate_bytes: null }),
    get_start_report: () => null,
    check_model_health: () => ({}),
    check_file_exists: () => false,
    // Cure 2026-11-11 payload: the live boot-gate phase.
    get_startup_status: () => ({ phase: 'CHECKING_ASSETS', vault_root: '', vault_id: '', validation_failures: [] }),
    ...commands,
  };
  mockIPC((command, args) => {
    const run = commands[command] || defaults[command];
    if (!run) { unexpected.push(command); throw new Error(`Unexpected IPC ${command}`); }
    return run(args);
  });
  const root = require('react-dom/client').createRoot(dom.window.document.getElementById('root'));
  const flush = async () => { for (let i = 0; i < 3; i++) await act(async () => { await new Promise(resolve => setImmediate(resolve)); }); };
  t.after(async () => {
    await act(async () => root.unmount()); clearMocks(); dom.window.close();
    for (const [key, value] of old) { if (value) Object.defineProperty(globalThis, key, value); else delete globalThis[key]; }
    assert.deepEqual(unexpected, []);
  });
  await act(async () => root.render(React.createElement(ModelManager)));
  await flush();
  // Advance past one 1 s gate-follow tick so the effect has polled beyond
  // the mount loader (real timer — the interval is the production path).
  await act(async () => { await new Promise(resolve => setTimeout(resolve, clockMs)); await flush(); });
  const container = dom.window.document.getElementById('root');
  return { container, flush, text: () => container.textContent };
}

// Cure 2026-11-11 (owner: the Model Manager showed a bare NOT_LOADED for
// minutes while the boot asset gate was still verifying): the pane must
// render WHY the model has not started — the live startup phase — instead
// of an unexplained NOT_LOADED.
test('model pane states the asset gate while the model has not started', async t => {
  const view = await mount(t, {});
  const text = view.text();
  assert.match(text, /WAITING — Checking package assets…/);
});

test('model pane flips to LOADING as soon as the model lane starts', async t => {
  let modelCalls = 0;
  // First calls (mount loader + effect baseline) still read NOT_LOADED; a
  // later gate-follow tick then sees the lane start and must adopt it.
  const countingModelStatus = () => (modelCalls++ < 3 ? 'NOT_LOADED' : 'LOADING');
  const view = await mount(t, { get_model_status: countingModelStatus }, 3350);
  const text = view.text();
  assert.match(text, /LOADING/);
  assert.doesNotMatch(text, /WAITING — /);
});

test('model pane keeps the plain NOT_LOADED truth when no gate is running', async t => {
  const view = await mount(t, { get_startup_status: () => ({ phase: 'PAI_CONNECTED', vault_root: '', vault_id: '', validation_failures: [] }) });
  const text = view.text();
  assert.match(text, /NOT_LOADED/);
  assert.doesNotMatch(text, /WAITING — /);
});
