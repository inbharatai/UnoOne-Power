import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

// Same real React/esbuild + official mockIPC + pinned JSDOM pattern
// as knowledge-harness.mjs. Run sequentially (global DOM).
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
const dir = mkdtempSync(join(tmpdir(), 'unoone-readiness-'));
process.on('exit', () => rmSync(dir, { recursive: true, force: true }));
async function bundle(name) {
  const outfile = join(dir, `${name}.cjs`);
  await build({ define: { __SMARTBRIDGE_UI__: 'true' }, entryPoints: [join(frontend, `src/components/${name}.tsx`)], outfile, bundle: true, platform: 'node', format: 'cjs', jsx: 'automatic', plugins: [{ name: 'real-react', setup(builder) {
    builder.onResolve({ filter: /^react(?:\/.*)?$/ }, ({ path }) => ({ path: require.resolve(path), external: true }));
  } }] });
  return require(outfile)[name];
}
const ModelManager = await bundle('ModelManager');
const DocumentsView = await bundle('DocumentsView');
const model = (path, available = true) => ({ path, name: path, available, quantization: 'manifest-verified', context_length: 4096, context_verified: true, file_size_gb: 2 });
const config = { model_path: '/one.gguf', context_size: 4096, batch_size: 512, threads: 4, gpu_layers: -1, temperature: 0.5, top_p: 0.9, top_k: 40, repeat_penalty: 1.1, max_tokens: 1024 };
async function mount(t, commands = {}, Component = ModelManager) {
  const dom = new JSDOM('<div id="root"></div>', { url: 'https://readiness.test.invalid/' });
  const keys = ['window', 'document', 'navigator', 'Event', 'MouseEvent', 'HTMLElement', 'IS_REACT_ACT_ENVIRONMENT'];
  const old = new Map(keys.map(k => [k, Object.getOwnPropertyDescriptor(globalThis, k)]));
  for (const key of keys) Object.defineProperty(globalThis, key, { configurable: true, writable: true, value: key === 'IS_REACT_ACT_ENVIRONMENT' ? true : dom.window[key] });
  const calls = [], unexpected = [];
  const defaults = {
    smartbridge_settings: ({ request }) => { if (request.action !== 'view') unexpected.push(request.action); throw new Error('Unavailable'); },
    detect_vault: () => ({ detected: true, vault_root: '/existing/vault' }),
    list_models: () => [model('/one.gguf'), model('/two.gguf', false)],
    detect_acceleration: () => ['CPU'], get_model_status: () => 'LOADED',
    desktop_model_choices: () => ({total:0,available:0,free:0,runtime:false,choices:[]}),
    get_model_config: () => ({ ...config }), get_security_level: () => 'STANDARD',
    model_cache_status: () => ({ staged: false, cached_path: null, sha256: 'expected' }),
    get_context_budget: () => ({ native_context: 4096, granted_context: 4096, reasons: [], kv_estimate_bytes: null }),
    // Read-only identity of the last successful start (boot auto-start
    // included). Null here means "nothing started" — a plain read.
    get_start_report: () => null,
    // The Oct-22 serving-identity probe (adoptServingIdentityFromHealth)
    // reads the live health identity when the start report is absent; an
    // empty identity makes it exit early (pre-Oct-22 behavior). A pure read.
    check_model_health: () => ({model_id: '/one.gguf'}),
    // Oct-22 cache-aware load lane: before launching, the load flow
    // probes whether the auto-discovered mmproj path exists and clears it
    // when it does not — a pure read. An empty path answers false.
    check_file_exists: () => false,
    local_startup_preference: () => null,
    // 2026-11-11 gate-wait cure: the Model Manager reads the boot-gate phase
    // while the model has not started. Neutral payload = no gate running, so
    // the pane keeps the plain NOT_LOADED truth these tests assert on.
    get_startup_status: () => ({ phase: 'PAI_CONNECTED', vault_root: '', vault_id: '', validation_failures: [] }),
  };
  mockIPC((command, args) => {
    calls.push({ command, args });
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
  await act(async () => root.render(React.createElement(Component)));
  await flush();
  const container = dom.window.document.getElementById('root');
  return { container, calls, flush, text: () => container.textContent,
    button: text => [...container.querySelectorAll('button')].find(el => el.textContent === text),
    click: async el => { assert.ok(el); await act(async () => el.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }))); await flush(); },
  };
}

export { act, React, DocumentsView, ModelManager, model, config, mount };
