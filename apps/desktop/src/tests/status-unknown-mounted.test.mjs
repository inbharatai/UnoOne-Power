import assert from 'node:assert/strict';
import test from 'node:test';
import { createRequire } from 'node:module';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const frontend = fileURLToPath(new URL('../', import.meta.url));
const repoRequire = createRequire(join(frontend, 'package.json'));
const toolRoot = process.env.KNOWLEDGE_TEST_TOOL_ROOT;
if (!toolRoot) throw new Error('Set KNOWLEDGE_TEST_TOOL_ROOT to the shared mounted-test root.');
const toolRequire = createRequire(join(resolve(toolRoot), 'package.json'));
const { JSDOM } = toolRequire('jsdom');
assert.equal(toolRequire('jsdom/package.json').version, '26.1.0');
const React = repoRequire('react');
const { act } = React;
const { build } = repoRequire('esbuild');
const dir = mkdtempSync(join(tmpdir(), 'unoone-status-'));
process.on('exit', () => rmSync(dir, { recursive: true, force: true }));

globalThis.__unoStatusListeners = {};
const invokeModule = `export async function invoke(command, args) { return globalThis.__unoStatusInvoke(command, args); }`;
const eventModule = `export async function listen(name, handler) {
  const listeners = globalThis.__unoStatusListeners;
  (listeners[name] ??= []).push(handler);
  return () => { const list = listeners[name] ?? []; const i = list.indexOf(handler); if (i >= 0) list.splice(i, 1); };
}`;

async function bundle(name) {
  const outfile = join(dir, `${name}.cjs`);
  await build({
    entryPoints: [join(frontend, `src/components/${name}.tsx`)],
    outfile, bundle: true, platform: 'node', format: 'cjs', jsx: 'automatic',
    plugins: [{
      name: 'status-test-shims',
      setup(builder) {
        builder.onResolve({ filter: /^react(?:\/.*)?$/ }, ({ path }) => ({ path: repoRequire.resolve(path), external: true }));
        builder.onResolve({ filter: /^@tauri-apps\/api\/(core|event)$/ }, ({ path }) => ({ path, namespace: 'status-test' }));
        builder.onLoad({ filter: /.*/, namespace: 'status-test' }, ({ path }) => ({
          contents: path.endsWith('/core') ? invokeModule : eventModule, loader: 'js',
        }));
      },
    }],
  });
  return repoRequire(outfile)[name];
}

const DataControlsView = await bundle('DataControlsView');

async function mount(t, Component, handler) {
  const dom = new JSDOM('<div id="root"></div>', { url: 'https://status.test.invalid/' });
  const keys = ['window', 'document', 'navigator', 'Event', 'MouseEvent', 'HTMLElement', 'IS_REACT_ACT_ENVIRONMENT'];
  const old = new Map(keys.map(key => [key, Object.getOwnPropertyDescriptor(globalThis, key)]));
  for (const key of keys) Object.defineProperty(globalThis, key, {
    configurable: true, writable: true,
    value: key === 'IS_REACT_ACT_ENVIRONMENT' ? true : dom.window[key],
  });
  globalThis.__unoStatusInvoke = handler;
  const root = repoRequire('react-dom/client').createRoot(dom.window.document.getElementById('root'));
  const flush = async () => { for (let i = 0; i < 4; i++) await act(async () => { await new Promise(resolve => setImmediate(resolve)); }); };
  t.after(async () => {
    await act(async () => root.unmount());
    dom.window.close();
    for (const [key, value] of old) {
      if (value) Object.defineProperty(globalThis, key, value);
      else delete globalThis[key];
    }
  });
  await act(async () => root.render(React.createElement(Component)));
  await flush();
  const container = dom.window.document.getElementById('root');
  return { container, flush, text: () => container.textContent };
}

test('Data Fabric status IPC failure stays unknown, disables toggle, and offers retry', async t => {
  const h = await mount(t, DataControlsView, async command => {
    if (command === 'fabric_status') throw new Error('IPC unavailable');
    throw new Error(`unexpected command ${command}`);
  });
  assert.match(h.text(), /Data Fabric status is unavailable/);
  assert.match(h.container.querySelector('[data-testid="dc-fabric-scope"]')?.textContent ?? '', /current UnoOne session.*resets when the app exits/);
  assert.doesNotMatch(h.text(), /Data Fabric is off/);
  const toggle = h.container.querySelector('[data-testid="dc-fabric-toggle"]');
  assert.ok(toggle?.disabled);
  assert.ok([...h.container.querySelectorAll('button')].some(button => button.textContent === 'Retry status'));
});

test('a confirmed disabled Data Fabric state still renders the real off state', async t => {
  const h = await mount(t, DataControlsView, async command => {
    if (command === 'fabric_status') return { enabled: false };
    throw new Error(`unexpected command ${command}`);
  });
  assert.match(h.text(), /Data Fabric is off/);
  assert.doesNotMatch(h.text(), /status is unavailable/);
  assert.equal(h.container.querySelector('[data-testid="dc-fabric-toggle"]')?.disabled, false);
});
