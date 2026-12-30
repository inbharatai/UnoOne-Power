// Mounted Agent registry panel tests (Factory Phase-1/2, 2026-11-12):
//  * lazy rule — merely attaching the panel fires NO registry IPC; the
//    vault read happens only when the owner opens the section (Settings
//    stays light, same rule as the personal-agent block),
//  * the list renders provenance honestly ("saved by agent" vs "saved by
//    you") plus usage counters,
//  * Remove drives agent_registry_remove with the entry name after an
//    explicit Confirm (tombstone path lives in the backend),
//  * Save drives agent_registry_save with created_by "user" and surfaces
//    the backend refusal text verbatim (duplicate/unknown-id cases).
// No native IPC, Rust, model, vault or WebView2 is used — every command is
// an explicit test double.
import assert from 'node:assert/strict';
import test from 'node:test';
import { createRequire } from 'node:module';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const frontend = fileURLToPath(new URL('../', import.meta.url));
const require = createRequire(join(frontend, 'package.json'));
const toolRoot = process.env.LOCAL_VAULT_TEST_TOOL_ROOT;
if (!toolRoot) throw new Error('Set LOCAL_VAULT_TEST_TOOL_ROOT to the stage1 ui-tools root (jsdom@26.1.0).');
const tools = createRequire(join(resolve(toolRoot), 'package.json'));
const { JSDOM } = tools('jsdom');
assert.equal(tools('jsdom/package.json').version, '26.1.0');
const React = require('react');
const { act } = React;
const { mockIPC, clearMocks } = require('@tauri-apps/api/mocks');

const bundleDir = mkdtempSync(join(tmpdir(), 'unoone-agent-registry-'));
process.on('exit', () => rmSync(bundleDir, { recursive: true, force: true }));
async function bundle(name, entry) {
  const out = join(bundleDir, `${name}.cjs`);
  await require('esbuild').build({
    entryPoints: [join(frontend, 'src', entry)],
    outfile: out,
    bundle: true,
    platform: 'node',
    format: 'cjs',
    jsx: 'automatic',
    plugins: [{
      name: 'share-repo-react',
      setup(builder) {
        builder.onResolve({ filter: /^react(?:\/.*)?$/ }, ({ path }) => ({ path: require.resolve(path), external: true }));
      },
    }],
  });
  return require(out);
}
const { AgentRegistryPanel } = await bundle('AgentRegistryPanel', 'components/AgentRegistryPanel.tsx');

const savedAgents = () => ([
  {
    id: 'agr-69240b9744f1c864', name: 'file-ops-specialist', description: 'does one narrow job',
    instructions: 'Use fs.read + fs.write only.', tools: ['fs.read', 'fs.write'],
    verify: null, created_by: 'user', origin: null, saved_at: '2026-11-12T09:00:00Z',
    tombstone: false, spawn_attempts: 0, verify_passes: 0, verify_failures: 0,
  },
  {
    id: 'agr-a2d62ccaf0829c4c', name: 'model-built-reporter', description: 'reports on files it built',
    instructions: 'Report the file path.', tools: ['fs.read'],
    verify: { path: 'bench-out/r.md', contains: ['OK'] }, created_by: 'agent',
    origin: 'saved by the model via agent.registry_save', saved_at: '2026-11-12T10:00:00Z',
    tombstone: false, spawn_attempts: 1, verify_passes: 1, verify_failures: 0,
  },
]);

const fixtureVault = (agents, saveError) => {
  const state = { calls: [], unexpected: [] };
  state.mock = () => {
    mockIPC((command, args) => {
      state.calls.push({ command, args: args === undefined ? undefined : structuredClone(args) });
      if (command === 'plugin:event|listen') return 1;
      if (command === 'plugin:event|unlisten') return;
      switch (command) {
        case 'agent_registry_list': return agents;
        case 'agent_registry_save':
          if (saveError) throw new Error(saveError);
          return null;
        case 'agent_registry_remove': return true;
        default: state.unexpected.push(command); throw new Error(`Unexpected ${command}`);
      }
    });
  };
  return state;
};

async function mountPanel(t, agents, saveError) {
  const dom = new JSDOM('<div id="root"></div>', { url: 'https://agent-registry.test.invalid/' });
  const keys = ['window', 'document', 'navigator', 'Event', 'CustomEvent', 'CSSStyleDeclaration', 'HTMLElement', 'HTMLInputElement', 'IS_REACT_ACT_ENVIRONMENT'];
  const old = new Map(keys.map(k => [k, Object.getOwnPropertyDescriptor(globalThis, k)]));
  for (const k of keys) Object.defineProperty(globalThis, k, { configurable: true, writable: true, value: k === 'IS_REACT_ACT_ENVIRONMENT' ? true : dom.window[k] });
  const vault = fixtureVault(agents, saveError);
  vault.mock();
  const root = require('react-dom/client').createRoot(dom.window.document.getElementById('root'));
  const flush = async () => { for (let i = 0; i < 3; i++) await act(async () => { await new Promise(r => setImmediate(r)); }); };
  t.after(async () => {
    await act(async () => root.unmount());
    clearMocks();
    dom.window.close();
    for (const [k, d] of old) {
      if (d) Object.defineProperty(globalThis, k, { configurable: true, writable: true, value: d.value || dom.window[k] });
    }
  });
  await act(async () => root.render(React.createElement(AgentRegistryPanel, null)));
  await flush();
  const doc = dom.window.document;
  const click = el => act(async () => { el.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true })); await new Promise(r => setImmediate(r)); });
  // React listens on the details 'toggle' event; jsdom's summary click does
  // not fire it, so the tests flip the attribute and dispatch by hand.
  const openSection = async () => {
    const details = doc.querySelector('[data-testid="agent-registry-panel"] details');
    await act(async () => {
      details.open = true;
      details.dispatchEvent(new dom.window.Event('toggle'));
      await new Promise(r => setImmediate(r));
    });
  };
  const setInput = (el, text) => act(async () => {
    const proto = el.tagName === 'TEXTAREA' ? dom.window.HTMLTextAreaElement.prototype : dom.window.HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, 'value').set.call(el, text);
    el.dispatchEvent(new dom.window.Event('input', { bubbles: true }));
    await new Promise(r => setImmediate(r));
  });
  return { dom, doc, click, openSection, setInput, vault };
}

test('the panel is lazy: no registry IPC until the owner opens the section', { concurrency: false }, async t => {
  const { openSection, vault } = await mountPanel(t, savedAgents());
  assert.equal(vault.calls.filter(c => c.command.startsWith('agent_registry')).length, 0, 'attach fires no IPC');
  await openSection();
  const read = vault.calls.filter(c => c.command === 'agent_registry_list');
  assert.equal(read.length, 1, 'opening the section reads the registry once');
});

test('the list shows provenance plus counters; remove needs an explicit confirm', { concurrency: false }, async t => {
  const { doc, click, openSection, vault } = await mountPanel(t, savedAgents());
  await openSection();
  const body = doc.querySelector('[data-testid="agent-registry-panel"]').innerHTML;
  assert.ok(body.includes('file-ops-specialist'), 'user agent is listed');
  assert.ok(body.includes('saved by agent'), 'agent provenance is visible');
  assert.ok(body.includes('model-built-reporter'), 'authored agent is listed');
  assert.ok(body.includes('spawns 1 · verified pass 1'), 'usage counters are visible');
  assert.ok(body.includes('bench-out/r.md'), 'the verify contract is shown');
  const entry = doc.querySelector('[data-testid="registry-entry-model-built-reporter"]');
  const remove = Array.from(entry.querySelectorAll('button')).find(b => b.textContent === 'Remove');
  await click(remove);
  assert.equal(vault.calls.filter(c => c.command === 'agent_registry_remove').length, 0, 'remove waits for Confirm');
  const confirm = Array.from(doc.querySelector('[data-testid="registry-entry-model-built-reporter"]').querySelectorAll('button'))
    .find(b => b.textContent === 'Confirm remove');
  await click(confirm);
  const removals = vault.calls.filter(c => c.command === 'agent_registry_remove');
  assert.equal(removals.length, 1, 'confirm removes exactly once');
  assert.equal(removals[0].args.target, 'model-built-reporter', 'removal names the entry');
  const readAgain = vault.calls.filter(c => c.command === 'agent_registry_list');
  assert.equal(readAgain.length, 2, 'the list refreshes after removal');
});

test('save drives agent_registry_save with created_by user; backend refusals surface verbatim', { concurrency: false }, async t => {
  const refusal = 'an active agent named "dup" already exists; remove it first — the registry never overwrites a named agent';
  const { doc, click, openSection, setInput, vault } = await mountPanel(t, savedAgents(), refusal);
  await openSection();
  await click(Array.from(doc.querySelectorAll('button')).find(b => b.textContent === 'Save a new agent'));
  await setInput(doc.querySelector('[data-testid="registry-form-name"]'), 'dup');
  await setInput(doc.querySelector('[data-testid="registry-form-instructions"]'), 'Report it.');
  await click(Array.from(doc.querySelectorAll('button')).find(b => b.textContent === 'Save agent'));
  const saves = vault.calls.filter(c => c.command === 'agent_registry_save');
  assert.equal(saves.length, 1, 'the save went through the validated IPC');
  assert.equal(saves[0].args.createdBy, 'user', 'owner saves carry user provenance (camelCase wire format)');
  assert.equal(saves[0].args.name, 'dup');
  assert.ok(saves[0].args.instructions.includes('Report it.'));
  const body = doc.querySelector('[data-testid="agent-registry-panel"]').innerHTML;
  assert.ok(body.includes('the registry never overwrites a named agent'), 'the backend refusal text is shown verbatim');
});
