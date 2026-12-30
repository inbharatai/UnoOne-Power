// Mounted App lock-policy tests (user bug report 2026-10-12):
//  * choosing Never (auto_lock_minutes 0) is real state — it persists and
//    disables the unattended lock (previously 0 was falsy-checked away and
//    the hardcoded 5-minute default kept locking),
//  * the auto-lock fires the SOFT lock path (lock_vault_soft) — vault, agent
//    work, recording and host commands close, and the loaded model server
//    is NOT torn down (previously every 5-minute blur killed llama-server
//    and the next chat paid a full reload),
//  * the manual lock path still tears the model down.
// They do not invoke native IPC, Rust, a model, a real vault, WebView2 or
// Windows: all commands here are explicit test doubles; window timers are
// captured so the blur policy runs without real wall-clock minutes.
import assert from 'node:assert/strict';
import test from 'node:test';
import { createRequire } from 'node:module';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
const frontend = fileURLToPath(new URL('../../', import.meta.url));
const require = createRequire(join(frontend, 'package.json'));
const toolRoot = process.env.LOCAL_VAULT_TEST_TOOL_ROOT;
if (!toolRoot) throw new Error('Set LOCAL_VAULT_TEST_TOOL_ROOT to the stage1 ui-tools root (jsdom@26.1.0).');
const tools = createRequire(join(resolve(toolRoot), 'package.json'));
const { JSDOM } = tools('jsdom');
assert.equal(tools('jsdom/package.json').version, '26.1.0');
const React = require('react');
const { act } = React;
const { mockIPC, clearMocks } = require('@tauri-apps/api/mocks');
const { emit } = require('@tauri-apps/api/event');

const bundleDir = mkdtempSync(join(tmpdir(), 'unoone-lock-policy-'));
process.on('exit', () => rmSync(bundleDir, { recursive: true, force: true }));
async function bundle(name, entry) {
  const out = join(bundleDir, `${name}.cjs`);
  await require('esbuild').build({ define: { __SMARTBRIDGE_UI__: 'true' },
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
const App = (await bundle("App", "App.tsx")).default;
const { SettingsView } = await bundle('SettingsView', 'components/SettingsView.tsx');

const localLocked = () => ({
  detected: true,
  storage_kind: 'local',
  vault_root: '/private/local-install',
  install_root: '/private/local-install',
  vault_id: 'locked-id',
  local_vault_state: 'locked',
  assets_ready: false,
  validation_failures: [],
});
const backendSettings = minutes => ({
  security_level: 'STANDARD',
  auto_lock_minutes: minutes,
  model_name: 'model-gemma-4-e2b-it-q4_k_m',
  temperature: 0.7,
  max_tokens: 4096,
  context_size: 4096,
  gpu_layers: 0,
});
const desktopSelection = () => ({
  model: { name: 'model-gemma-4-e2b-it-q4_k_m', path: '/mock/e2b.gguf', mmproj_path: null, available: true, file_size_gb: 2.9, context_length: 4096, context_verified: true, quantization: 'manifest-verified', model_type: 'q4_k_m' },
  config: { model_path: '/mock/e2b.gguf', context_size: 4096, cache_type_k: null, cache_type_v: null, flash_attention: null, gpu_layers: 99, temperature: 0.7, top_k: 40, top_p: 0.95, repeat_penalty: 1.1, max_tokens: 4096, threads: 0 },
  reason: 'test double',
});

// Timers shim: the blur policy defers through window.setTimeout — capture it.
function installTimerShim(dom) {
  const timers = [];
  dom.window.setTimeout = (fn, ms) => { timers.push({ fn, ms }); return timers.length; };
  dom.window.clearTimeout = () => {};
  return timers;
}

async function mountSettings(t, { autoLockMinutes }) {
  // Smooth-lock round (2026-11-05): Settings queries the Windows seals and
  // recovery status on mount; defaults show both features OFF here.
  const dom = new JSDOM('<div id="root"></div>', { url: 'https://lock-policy.test.invalid/' });
  const keys = ['window', 'document', 'navigator', 'Event', 'CustomEvent', 'CSSStyleDeclaration', 'HTMLElement', 'HTMLInputElement', 'HTMLSelectElement', 'IS_REACT_ACT_ENVIRONMENT'];
  const old = new Map(keys.map(k => [k, Object.getOwnPropertyDescriptor(globalThis, k)]));
  for (const k of keys) Object.defineProperty(globalThis, k, { configurable: true, writable: true, value: k === 'IS_REACT_ACT_ENVIRONMENT' ? true : dom.window[k] });
  dom.window.HTMLElement.prototype.scrollIntoView = function () {};
  const calls = [], events = [], unexpected = [];
  mockIPC((command, args) => {
    calls.push({ command, args: args === undefined ? undefined : structuredClone(args) });
    if (command === 'plugin:event|listen') return calls.length;
    if (command === 'plugin:event|unlisten') return;
    switch (command) {
      case 'get_security_level': return 'STANDARD';
      // 2026-11-06 universality: Settings now asks the serving backend for
      // its model identity (model-agnostic About line) on every load.
      case 'check_model_health': return { status: 'ok', model_id: 'lock-test-model' };
      case 'get_settings': return backendSettings(autoLockMinutes);
      case 'set_settings': return null;
      case 'get_version': return 'v0.1.0';
      case 'get_agent_workspace_info': return { user_granted: null, root: '/mock/ws', enabled: true, workspace_root: '/mock/ws', folders: [] };
      case 'get_execution_status': return { enabled: false, owned_processes: 0 };
      case 'windows_unlock_status': return { session_seal: false, recovery_seal: false };
      case 'recovery_status': return { recovery_enabled: false, windows_reset_available: false };
      default: unexpected.push(command); throw new Error(`Unexpected ${command}`);
    }
  });
  const root = require('react-dom/client').createRoot(dom.window.document.getElementById('root'));
  const flush = async () => { for (let i = 0; i < 3; i++) await act(async () => { await new Promise(r => setImmediate(r)); }); };
  t.after(async () => {
    await act(async () => root.unmount());
    clearMocks();
    dom.window.close();
    for (const [k, v] of old) { if (v) Object.defineProperty(globalThis, k, v); else delete globalThis[k]; }
    assert.deepEqual(unexpected, []);
  });
  await act(async () => root.render(React.createElement(SettingsView, {
    vaultRoot: '/private/local-install',
    onAutoLockChanged: minutes => events.push({ minutes }),
  })));
  await flush();
  const container = dom.window.document.getElementById('root');
  return {
    calls, events, text: () => container.textContent,
    setLockSelect: async minutes => {
      const select = [...container.querySelectorAll('select')].find(s => [...s.options].some(o => o.textContent.includes('Never')));
      assert.ok(select, 'Auto-Lock select exists');
      await act(async () => {
        Object.getOwnPropertyDescriptor(dom.window.HTMLSelectElement.prototype, 'value').set.call(select, String(minutes));
        select.dispatchEvent(new dom.window.Event('change', { bubbles: true }));
      });
      await flush();
    },
  };
}

async function mountApp(t, { autoLockMinutes, fresh = false, windowsAuto = false, failCoreSkillInstallOnce = false, commandOverrides = {}, beforeUnlock = () => {} }) {
  const dom = new JSDOM('<!doctype html><html><body><div id="mount"></div></body></html>', { url: 'https://lock-policy.test.invalid/' });
  // JSDOM exposes MutationObserver on its window, but has no layout engine.
  // These tests exercise lock timers, not dock geometry. Chromium covers layout.
  dom.window.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
  const keys = ['MutationObserver', 'ResizeObserver', 'window', 'document', 'navigator', 'Event', 'CustomEvent', 'KeyboardEvent', 'MouseEvent', 'HTMLElement', 'HTMLTextAreaElement', 'HTMLInputElement', 'IS_REACT_ACT_ENVIRONMENT'];
  const old = new Map(keys.map(k => [k, Object.getOwnPropertyDescriptor(globalThis, k)]));
  for (const k of keys) Object.defineProperty(globalThis, k, { configurable: true, writable: true, value: k === 'IS_REACT_ACT_ENVIRONMENT' ? true : dom.window[k] });
  const timers = installTimerShim(dom);
  dom.window.HTMLElement.prototype.scrollIntoView = function () {};
  const calls = [], unexpected = [];
  mockIPC((command, args) => {
    calls.push({ command, args: args === undefined ? undefined : structuredClone(args) });
    if (command === 'plugin:event|listen') return calls.length;
    if (command === 'plugin:event|unlisten') return;
    if (Object.prototype.hasOwnProperty.call(overrides, command)) return overrides[command](args);
    switch (command) {
      case 'get_settings': return backendSettings(autoLockMinutes);
      case 'get_startup_status': return { phase: 'PAI_CONNECTED', vault_root: '/private/local-install' };
      case 'select_desktop_model': return desktopSelection();
      case 'detect_acceleration': return 'Cuda';
      case 'model_cache_status': return { staged: false, cached_path: null, staged_sha256: null, cached_sha256: null };
      case 'start_model_server': return null;
      case 'check_model_health': return { status: 'ok', model_id: 'lock-test-model' };
      case 'recall_chat_memory': return { turns: [] };
      case 'chat_save_token': return 'session-a';
      case 'save_chat_turn': return 'mock-record';
      case 'get_version': return 'v0.1.0';
      case 'get_security_level': return 'STANDARD';
      case 'get_execution_status': return { enabled: false, owned_processes: 0 };
      case 'set_startup_limited': return null;
      case 'personal_agent_view': return { revision: 2, replica_id: 'test-replica', agent: { agent_id: 'test-agent', person_id: 'test-person', display_name: 'UnoOne', conversation_refs: [] }, persona: { revision: 1, deleted: false, preferences: [], provenance: { source: 'USER' } }, tasks: [], pending_mutations: 0, conflicts: [] };
      // Smooth-lock round (2026-11-05): the unlock screen queries the seals
      // on detect. Both OFF — these tests lock through the ordinary screen.
      case 'windows_unlock_status': return { session_seal: false, recovery_seal: false };
      default:
        unexpected.push(command);
        throw new Error(`Unexpected mock IPC command: ${command}`);
    }
  }, { shouldMockEvents: true });
  const overrides = { detect_vault: null, unlock_vault: null };
  const root = require('react-dom/client').createRoot(dom.window.document.getElementById('mount'));
  const flush = async () => { for (let i = 0; i < 3; i++) await act(async () => { await new Promise(r => setImmediate(r)); }); };
  t.after(async () => {
    await act(async () => root.unmount());
    clearMocks();
    dom.window.close();
    for (const [k, v] of old) { if (v) Object.defineProperty(globalThis, k, v); else delete globalThis[k]; }
  });
  const vaults = [];
  let created = false;
  let failCoreSkills = failCoreSkillInstallOnce;
  overrides.detect_vault = () => fresh && !created ? { ...localLocked(), local_vault_state: 'new', vault_id: '' } : localLocked();
  if (fresh) overrides.setup_vault = () => {
    created = true;
    return { success: true, vault_id: 'lock-policy-id', recovery_key: 'mock secret words' };
  };
  overrides.unlock_vault = args => {
    vaults.push(args);
    return { success: true, vault_id: 'lock-policy-id', error: '' };
  };
  overrides.learning_skill_builtin_install = () => {
    if (failCoreSkills) { failCoreSkills = false; throw new Error('synthetic install failure'); }
    return { added: 24, enabled: 24, already_enabled: 0, total: 24 };
  };
  if (windowsAuto) {
    overrides.windows_unlock_status = () => ({ session_seal: true, recovery_seal: false });
    overrides.consume_launch_auto_unlock = () => 'synthetic-launch-ticket';
    overrides.unlock_vault_windows_auto = () => ({ success: true, vault_id: 'lock-policy-id' });
  }
  Object.assign(overrides, commandOverrides);
  await act(async () => root.render(React.createElement(App)));
  await flush();
  const container = dom.window.document.getElementById('mount');
  beforeUnlock({ calls, container });
  if (!windowsAuto) {
    // Unlock through the real password flow.
    const input = container.querySelector('#vault-password');
    assert.ok(input, 'unlock password field exists');
    await act(async () => {
      Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype, 'value').set.call(input, 'lock-test-password');
      input.dispatchEvent(new dom.window.Event('input', { bubbles: true }));
      if (fresh) {
        const confirm = container.querySelector('#vault-confirm');
        Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype, 'value').set.call(confirm, 'lock-test-password');
        confirm.dispatchEvent(new dom.window.Event('input', { bubbles: true }));
      }
    });
    await flush();
    await act(async () => container.dispatchEvent(new dom.window.Event('focus', { bubbles: false })));
    const form = container.querySelector('form');
    await act(async () => form.dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true })));
    await flush();
  }
  const click = async element => { await act(async () => element.click()); await flush(); };
  if (fresh) {
    assert.match(container.textContent, /mock secret words/);
    assert.equal(container.querySelector('.first-steps'), null);
    await click(container.querySelector('.unlock-card .btn-primary'));
  }
  assert.match(container.textContent, /(Chat|model)/i, 'unlock reached the main screen');
  return {
    timers, calls, container, click, flush, unexpected, text: () => container.textContent,
    blur: async () => { await act(async () => dom.window.dispatchEvent(new dom.window.Event('blur'))); await flush(); },
    focus: async () => { await act(async () => dom.window.dispatchEvent(new dom.window.Event('focus'))); await flush(); },
  };
}

test('Auto-Lock Never (0) persists to set_settings and broadcasts the live policy change', async t => {
  const ui = await mountSettings(t, { autoLockMinutes: 5 });
  await ui.setLockSelect(0);
  const saved = ui.calls.filter(c => c.command === 'set_settings');
  assert.equal(saved.length, 1, 'Never is written immediately, not lost in component state');
  assert.equal(saved[0].args.settings.auto_lock_minutes, 0);
  assert.equal(saved[0].args.settings.model_name, backendSettings(5).model_name, 'save composes on the fetched backend settings, not UI defaults');
  assert.equal(saved[0].args.settings.max_tokens, 4096);
  assert.deepEqual(ui.events, [{ minutes: 0 }], 'App applies the new policy without a remount');
});

test('App honors Never: blur schedules no unattended lock and no lock command runs', async t => {
  const ui = await mountApp(t, { autoLockMinutes: 0 });
  const locks = () => ui.calls.filter(c => c.command === 'lock_vault' || c.command === 'lock_vault_soft');
  assert.equal(locks().length, 0);
  await ui.blur();
  // The living brand eye (sidebar UnoEye) schedules sub-5s decorative blink
  // timers; a lock timer is always ≥ 60s (the policy's minimum step). Assert
  // on the lock range, not "zero timers at all".
  assert.deepEqual(ui.timers.filter(x => x.ms > 10000), [], 'Never schedules no unattended lock timer');
  assert.equal(locks().length, 0, 'Never never locks the vault');
  await ui.focus();
  assert.equal(locks().length, 0);
});

test('App unattended lock with a chosen timer uses ONLY the soft path (model server survives)', async t => {
  const ui = await mountApp(t, { autoLockMinutes: 1 });
  await ui.blur();
  const policyTimers = ui.timers.filter(x => x.ms === 60000 && typeof x.fn === 'function');
  assert.equal(policyTimers.length, 1, 'one unattended lock timer with the chosen duration');
  await act(async () => policyTimers[0].fn());
  await ui.blur(); // re-arm check is not needed; assert state after the fire
  const soft = ui.calls.filter(c => c.command === 'lock_vault_soft');
  const hard = ui.calls.filter(c => c.command === 'lock_vault');
  assert.equal(soft.length, 1, 'unattended lock goes through lock_vault_soft');
  assert.equal(hard.length, 0, 'unattended lock never tears the model down via lock_vault');
  assert.equal(ui.calls.filter(c => c.command === 'stop_model_server').length, 0, 'no direct model kill on unattended lock');
  assert.doesNotMatch(ui.text(), /Chat/i, 'UI is back on the unlock screen after the unattended lock');
});
test('first unlock reaches a reusable guide; Chat is read-only without saved access', async t => {
  const ui = await mountApp(t, { autoLockMinutes: 5, fresh: true });
  const find = selector => ui.container.querySelector(selector);
  assert.equal(find('button[aria-label="Get started"]').getAttribute('aria-current'), 'page');
  assert.doesNotMatch(ui.text(), /mock secret words/);
  assert.match(find('.first-steps').textContent, /Beta/);
  assert.deepEqual([...ui.container.querySelectorAll('.first-step')].map(b => b.getAttribute('aria-label')),
    ['Model', 'Vault', 'Knowledge', 'Data Controls', 'Settings']);
  await ui.click(find('.first-steps .main-header button'));
  assert.equal(find('.first-steps'), null);
  assert.equal(find('input[aria-label="Manual agent tools"]').checked, false);
  await ui.click(find('button[aria-label="Get started"]'));
  assert.ok(find('.first-steps'));
  assert.equal(ui.calls.filter(c => c.command === 'setup_vault').length, 1);
  assert.equal(ui.calls.filter(c => c.command === 'learning_skill_builtin_install').length, 1,
    'the first successful unlock initializes the managed core Skills set');
  assert.match(ui.container.textContent, /24 of 24 built-in Skills are ready/);
  assert.equal(ui.calls.some(c => ['harness_chat', 'provider_request', 'set_settings'].includes(c.command)), false);
  await ui.click(find('[data-testid="nav-chat"]'));
  assert.ok(find('button[aria-label="Send message"]'), 'Chat composer opens after all 24 Skills are ready');
});

test('first-use Skills installation holds Chat while Vault and Data Controls stay reachable', async t => {
  let finishInstall;
  const installation = new Promise(resolve => { finishInstall = resolve; });
  const ui = await mountApp(t, {
    autoLockMinutes: 5, fresh: true,
    commandOverrides: {
      learning_skill_builtin_install: () => installation,
      get_vault_status: () => ({ used_space_gb: 1, total_space_gb: 10, encrypted: true }),
      get_vault_domain_counts: () => ({ memories: 0, chats: 0, recordings: 0, documents: 0, settings: 0, audit: 0 }),
      fabric_status: () => ({ enabled: false }),
      get_model_setup_assessment: () => { throw new Error('No model assessment in this mounted test'); },
      list_models: () => [],
      get_model_status: () => 'NOT_LOADED',
      get_model_config: () => desktopSelection().config,
      get_start_report: () => null,
    },
  });
  const find = selector => ui.container.querySelector(selector);
  await ui.click(find('[data-testid="nav-chat"]'));
  assert.match(find('[aria-label="Chat Skills setup"]').textContent, /Installing the 24 core Skills/);
  assert.equal(find('button[aria-label="Send message"]'), null, 'no composer exists while native installation is pending');
  assert.equal(ui.calls.some(c => c.command === 'harness_chat'), false);
  await ui.click(find('button[aria-label="Vault"]'));
  assert.match(ui.text(), /Vault/);
  await ui.click(find('button[aria-label="Data Controls"]'));
  assert.ok(find('[data-testid="data-controls-panel"]'), 'Data Controls remains open');
  await ui.click(find('button[aria-label="Model"]'));
  assert.match(ui.text(), /Model Manager/, 'Model screen remains open while Skills setup is pending');
  await ui.click(find('[data-testid="nav-chat"]'));
  assert.equal(find('button[aria-label="Send message"]'), null);
  await act(async () => finishInstall({ added: 24, enabled: 24, already_enabled: 0, total: 24 }));
  assert.ok(find('button[aria-label="Send message"]'), 'Chat opens only after native success');
});

test('first-use Skills failure blocks Chat and its retry restores Chat without blocking the Vault', async t => {
  const ui = await mountApp(t, { autoLockMinutes: 5, fresh: true, failCoreSkillInstallOnce: true });
  const find = selector => ui.container.querySelector(selector);
  assert.match(ui.container.textContent, /Automatic Skills setup did not finish/);
  assert.equal(ui.calls.filter(c => c.command === 'learning_skill_builtin_install').length, 1);
  await ui.click(find('[data-testid="nav-chat"]'));
  const gate = find('[aria-label="Chat Skills setup"]');
  assert.equal(gate.getAttribute('role'), 'alert');
  assert.equal(find('button[aria-label="Send message"]'), null, 'failed setup leaves no Chat composer');
  assert.equal(find('button[aria-label="Vault"]').disabled, false);
  assert.equal(find('button[aria-label="Data Controls"]').disabled, false);
  assert.equal(find('button[aria-label="Model"]').disabled, false);
  const retry = [...gate.querySelectorAll('button')].find(button => button.textContent.includes('Retry Skills setup'));
  assert.ok(retry, 'retry is available directly from the blocked Chat view');
  await ui.click(retry);
  assert.equal(ui.calls.filter(c => c.command === 'learning_skill_builtin_install').length, 2);
  assert.equal(find('[aria-label="Chat Skills setup"]'), null);
  assert.ok(find('button[aria-label="Send message"]'), 'successful retry opens Chat');
});

test('normal existing-Vault unlock blocks Chat through missing and failed Skills setup, then retries', async t => {
  let failFirstInstall;
  const pending = new Promise((_, reject) => { failFirstInstall = reject; });
  let installs = 0;
  const ui = await mountApp(t, {
    autoLockMinutes: 5,
    commandOverrides: {
      learning_skill_builtin_install: () => ++installs === 1
        ? pending : { added: 24, enabled: 24, already_enabled: 0, total: 24 },
    },
  });
  const find = selector => ui.container.querySelector(selector);
  assert.equal(find('[data-testid="nav-chat"]').getAttribute('aria-current'), 'page');
  assert.equal(find('.first-steps'), null, 'ordinary unlock keeps Chat as the landing view');
  assert.equal(installs, 1, 'ordinary password unlock runs the native installer');
  assert.match(find('[aria-label="Chat Skills setup"]').textContent, /Installing the 24 core Skills/);
  assert.equal(find('button[aria-label="Send message"]'), null);
  await act(async () => failFirstInstall(new Error('synthetic missing Skills')));
  const gate = find('[aria-label="Chat Skills setup"]');
  assert.equal(gate.getAttribute('role'), 'alert');
  assert.equal(find('button[aria-label="Send message"]'), null);
  await ui.click(gate.querySelector('button'));
  assert.equal(installs, 2);
  assert.ok(find('button[aria-label="Send message"]'), 'Chat opens only after the retry succeeds');
});

test('Windows auto-unlock uses the same core Skills gate before Chat', async t => {
  let finishInstall;
  const pending = new Promise(resolve => { finishInstall = resolve; });
  const ui = await mountApp(t, {
    autoLockMinutes: 5, windowsAuto: true,
    commandOverrides: { learning_skill_builtin_install: () => pending },
  });
  const find = selector => ui.container.querySelector(selector);
  assert.equal(ui.calls.filter(c => c.command === 'unlock_vault_windows_auto').length, 1);
  assert.equal(ui.calls.filter(c => c.command === 'learning_skill_builtin_install').length, 1);
  assert.equal(find('button[aria-label="Send message"]'), null);
  assert.match(find('[aria-label="Chat Skills setup"]').textContent, /Installing the 24 core Skills/);
  await act(async () => finishInstall({ added: 0, enabled: 0, already_enabled: 24, total: 24 }));
  assert.ok(find('button[aria-label="Send message"]'));
});

test('an incomplete native Skills install cannot open first-use Chat', async t => {
  const ui = await mountApp(t, {
    autoLockMinutes: 5, fresh: true,
    commandOverrides: {
      learning_skill_builtin_install: () => ({ added: 23, enabled: 23, already_enabled: 0, total: 23 }),
    },
  });
  await ui.click(ui.container.querySelector('[data-testid="nav-chat"]'));
  assert.equal(ui.container.querySelector('button[aria-label="Send message"]'), null);
  assert.equal(ui.container.querySelector('[aria-label="Chat Skills setup"]').getAttribute('role'), 'alert');
});

test('locking during first-use Skills setup cannot turn a late install reply into Chat access', async t => {
  let finishFirstInstall;
  const pending = new Promise(resolve => { finishFirstInstall = resolve; });
  let finishSecondInstall;
  const second = new Promise(resolve => { finishSecondInstall = resolve; });
  let installs = 0;
  const ui = await mountApp(t, {
    autoLockMinutes: 5, fresh: true,
    commandOverrides: {
      learning_skill_builtin_install: () => ++installs === 1
        ? pending : second,
      lock_vault: () => null,
      peer_sync_cancel: () => null,
      get_vault_status: () => ({ used_space_gb: 1, total_space_gb: 10, encrypted: true }),
      get_vault_domain_counts: () => ({ memories: 0, chats: 0, recordings: 0, documents: 0, settings: 0, audit: 0 }),
    },
  });
  const find = selector => ui.container.querySelector(selector);
  await ui.click(find('button[aria-label="Vault"]'));
  await ui.click([...ui.container.querySelectorAll('button')].find(b => b.textContent.includes('Emergency Lock')));
  await act(async () => finishFirstInstall({ added: 24, enabled: 24, already_enabled: 0, total: 24 }));
  const win = ui.container.ownerDocument.defaultView;
  const password = find('#vault-password');
  await act(async () => {
    Object.getOwnPropertyDescriptor(win.HTMLInputElement.prototype, 'value').set.call(password, 'lock-test-password');
    password.dispatchEvent(new win.Event('input', { bubbles: true }));
  });
  await act(async () => find('form').dispatchEvent(new win.Event('submit', { bubbles: true, cancelable: true })));
  await ui.click(find('[data-testid="nav-chat"]'));
  assert.equal(installs, 2);
  assert.equal(find('button[aria-label="Send message"]'), null, 'late first reply cannot bypass the second install');
  await act(async () => finishSecondInstall({ added: 0, enabled: 0, already_enabled: 24, total: 24 }));
  assert.ok(find('button[aria-label="Send message"]'));
});

test('a ready Vault skips reinstall on another unlock in the same process', async t => {
  const ui = await mountApp(t, {
    autoLockMinutes: 5,
    commandOverrides: {
      lock_vault: () => null,
      peer_sync_cancel: () => null,
      get_vault_status: () => ({ used_space_gb: 1, total_space_gb: 10, encrypted: true }),
      get_vault_domain_counts: () => ({ memories: 0, chats: 0, recordings: 0, documents: 0, settings: 0, audit: 0 }),
    },
  });
  assert.equal(ui.container.querySelector('[data-testid="nav-chat"]').getAttribute('aria-current'), 'page');
  assert.equal(ui.container.querySelector('.first-steps'), null);
  assert.equal(ui.calls.filter(c => c.command === 'learning_skill_builtin_install').length, 1);
  await ui.click(ui.container.querySelector('button[aria-label="Vault"]'));
  await ui.click([...ui.container.querySelectorAll('button')].find(b => b.textContent.includes('Emergency Lock')));
  const win = ui.container.ownerDocument.defaultView;
  const password = ui.container.querySelector('#vault-password');
  await act(async () => {
    Object.getOwnPropertyDescriptor(win.HTMLInputElement.prototype, 'value').set.call(password, 'lock-test-password');
    password.dispatchEvent(new win.Event('input', { bubbles: true }));
  });
  await act(async () => ui.container.querySelector('form').dispatchEvent(new win.Event('submit', { bubbles: true, cancelable: true })));
  assert.equal(ui.calls.filter(c => c.command === 'learning_skill_builtin_install').length, 1);
  assert.ok(ui.container.querySelector('button[aria-label="Send message"]'));
});


test('a different Vault root with the same ID needs its own Skills install', async t => {
  let currentRoot = '/private/local-install';
  let finishSecondInstall;
  const second = new Promise(resolve => { finishSecondInstall = resolve; });
  let installs = 0;
  const ui = await mountApp(t, {
    autoLockMinutes: 5,
    commandOverrides: {
      detect_vault: () => ({ ...localLocked(), vault_root: currentRoot, install_root: currentRoot }),
      learning_skill_builtin_install: () => ++installs === 1
        ? { added: 24, enabled: 24, already_enabled: 0, total: 24 } : second,
      lock_vault: () => null,
      peer_sync_cancel: () => null,
      get_vault_status: () => ({ used_space_gb: 1, total_space_gb: 10, encrypted: true }),
      get_vault_domain_counts: () => ({ memories: 0, chats: 0, recordings: 0, documents: 0, settings: 0, audit: 0 }),
    },
  });
  assert.equal(installs, 1);
  await ui.click(ui.container.querySelector('button[aria-label="Vault"]'));
  currentRoot = '/private/other-vault-copy';
  await ui.click([...ui.container.querySelectorAll('button')].find(b => b.textContent.includes('Emergency Lock')));
  const win = ui.container.ownerDocument.defaultView;
  const password = ui.container.querySelector('#vault-password');
  await act(async () => {
    Object.getOwnPropertyDescriptor(win.HTMLInputElement.prototype, 'value').set.call(password, 'lock-test-password');
    password.dispatchEvent(new win.Event('input', { bubbles: true }));
  });
  await act(async () => ui.container.querySelector('form').dispatchEvent(new win.Event('submit', { bubbles: true, cancelable: true })));
  assert.equal(installs, 2, 'the second root starts its own native install');
  assert.equal(ui.container.querySelector('button[aria-label="Send message"]'), null);
  await act(async () => finishSecondInstall({ added: 24, enabled: 24, already_enabled: 0, total: 24 }));
  assert.ok(ui.container.querySelector('button[aria-label="Send message"]'));
});

test('App: Vault Emergency Lock delegates once, returns to unlock, and keeps Windows explicit', async t => {
  let locked = false, offers = 0;
  const ui = await mountApp(t, {
    autoLockMinutes: 0,
    commandOverrides: {
      // Reproduce enrollment after password unlock: no launch offer was used.
      windows_unlock_status: () => ({ session_seal: locked, recovery_seal: false }),
      consume_launch_auto_unlock: () => { offers += 1; return null; },
      lock_vault: () => { locked = true; },
      peer_sync_cancel: () => null,
      get_vault_status: () => ({ used_space_gb: 1, total_space_gb: 10, encrypted: true }),
      get_vault_domain_counts: () => ({ memories: 0, chats: 0, recordings: 0, documents: 0, settings: 0, audit: 0 }),
    },
  });
  const before = ui.unexpected.length;
  const vaultNav = ui.container.querySelector('button[aria-label="Vault"]');
  assert.ok(vaultNav, 'Vault navigation exists');
  await ui.click(vaultNav);
  const lock = [...ui.container.querySelectorAll('button')].find(b => b.textContent.includes('Emergency Lock'));
  assert.ok(lock, 'real VaultView lock button exists');
  await ui.click(lock);
  assert.equal(ui.calls.filter(c => c.command === 'lock_vault').length, 1);
  assert.equal(ui.calls.filter(c => c.command === 'lock_vault_soft').length, 0);
  assert.ok(ui.container.querySelector('#vault-password'), 'App transitioned back to UnlockScreen');
  assert.match(ui.text(), /Unlock with Windows/);
  assert.equal(offers, 1);
  assert.equal(ui.calls.filter(c => ['unlock_vault_windows', 'unlock_vault_windows_auto'].includes(c.command)).length, 0);
  assert.deepEqual(ui.unexpected.slice(before), []);
});

test('App folder grant card waits for resolution, keeps response errors visible, and reports failed grants', async t => {
  let rejectResponse = true;
  const ui = await mountApp(t, {
    autoLockMinutes: 0,
    commandOverrides: {
      agent_pending_folder_grants: () => [],
      agent_respond_folder_grant: () => {
        if (rejectResponse) throw new Error('response channel unavailable');
        return null;
      },
    },
  });
  const grantCard = () => [...ui.container.querySelectorAll('strong')]
    .find(element => element.textContent === 'Agent folder access request')?.parentElement?.parentElement;
  const grant = async (id) => {
    await act(async () => emit('unoone:folder-grant-request', {
      request_id: id, path: 'C:\\Users\\Test\\Desktop\\essay.md',
      proposed_folder: 'C:\\Users\\Test\\Desktop', created_at_ms: 1,
    }));
  };
  const resolveGrant = async (id, outcome, reason) => {
    await act(async () => emit('unoone:folder-grant-resolved', {
      request_id: id, outcome, ...(reason ? { reason } : {}),
    }));
  };
  await grant(17);
  assert.ok(grantCard(), 'backend request event shows the card');
  await ui.click([...grantCard().querySelectorAll('button')].find(button => button.textContent === 'Grant'));
  assert.ok(grantCard(), 'a rejected Tauri response does not remove the card');
  assert.match(grantCard().querySelector('[role="alert"]')?.textContent ?? '', /response channel unavailable/);
  assert.equal(grantCard().querySelector('button').disabled, false, 'response error permits an explicit retry');

  rejectResponse = false;
  await ui.click([...grantCard().querySelectorAll('button')].find(button => button.textContent === 'Grant'));
  assert.ok(grantCard(), 'accepted response alone does not clear the card');
  assert.ok([...grantCard().querySelectorAll('button')].every(button => button.disabled), 'no duplicate decision while awaiting resolution');
  assert.equal(grantCard().querySelector('[role="alert"]'), null, 'old response error clears on retry');
  await resolveGrant(17, 'failed', 'folder changed during approval');
  assert.equal(grantCard(), undefined, 'failed resolution clears the card');
  assert.match(ui.container.querySelector('[role="alert"]')?.textContent ?? '', /folder changed during approval/);

  await grant(18);
  assert.ok(grantCard(), 'a later request can still be answered');
  await ui.click([...grantCard().querySelectorAll('button')].find(button => button.textContent === 'Deny'));
  await resolveGrant(18, 'declined');
  assert.equal(grantCard(), undefined);
  assert.match(ui.text(), /folder changed during approval/, 'failed grant reason survives another card');
  assert.equal(ui.unexpected.some(command => command.startsWith('agent_')), false);
});

const bridgeView = mode => ({ mode, provider: 'openrouter', model: mode === 'local' ? '' : 'fixture-cloud',
  configured: mode !== 'local', authorized: mode !== 'local', dispatch_enabled: mode !== 'local' });
const bootCommands = mode => ({
  smartbridge_settings: ({ request }) => {
    assert.deepEqual(request, { action: 'view' });
    return bridgeView(mode);
  },
  resume_managed_pair: () => null,
  get_model_status: () => 'NOT_LOADED',
  resume_approved_local_model: () => false,
});
const bootCalls = calls => calls.filter(c =>
  ['resume_managed_pair', 'resume_approved_local_model', 'get_model_status',
    'select_desktop_model', 'start_model_server'].includes(c.command));

test('Cloud-only unlock skips automatic chat boot for both local and package Vaults', async t => {
  for (const storageKind of ['local', 'legacy_drive']) {
    await t.test(storageKind, async sub => {
      const ui = await mountApp(sub, {
        autoLockMinutes: 0,
        commandOverrides: {
          ...bootCommands('cloud'),
          detect_vault: () => ({ ...localLocked(), storage_kind: storageKind }),
        },
        beforeUnlock: ({ calls }) => {
          assert.deepEqual(bootCalls(calls), [], 'nothing starts before the encrypted mode is readable');
          assert.equal(calls.filter(c => c.command === 'smartbridge_settings').length, 0);
        },
      });
      assert.ok(ui.calls.some(c => c.command === 'smartbridge_settings'));
      assert.deepEqual(bootCalls(ui.calls), [], 'Cloud-only does not resume or start a local chat model');
    });
  }
});

test('Local and Hybrid still run automatic chat boot after unlock', async t => {
  for (const mode of ['local', 'hybrid']) {
    await t.test(mode, async sub => {
      const ui = await mountApp(sub, {
        autoLockMinutes: 0,
        commandOverrides: bootCommands(mode),
      });
      assert.deepEqual(bootCalls(ui.calls).map(c => c.command), [
        'resume_managed_pair', 'get_model_status', 'resume_approved_local_model',
        'select_desktop_model', 'start_model_server',
      ]);
    });
  }
});

test('confirmed Cloud to Local or Hybrid change starts one local chat model', async t => {
  for (const targetMode of ['local', 'hybrid']) {
    await t.test(targetMode, async sub => {
      let mode = 'cloud';
      let loaded = false;
      const ui = await mountApp(sub, {
        autoLockMinutes: 0,
        commandOverrides: {
          ...bootCommands('cloud'),
          smartbridge_settings: ({ request }) => {
            assert.deepEqual(request, { action: 'view' });
            return bridgeView(mode);
          },
          get_model_status: () => loaded ? 'LOADED' : 'NOT_LOADED',
          start_model_server: () => { loaded = true; return null; },
        },
      });
      assert.deepEqual(bootCalls(ui.calls), [], 'Cloud-only starts with no local boot');
      const signal = next => ui.container.ownerDocument.defaultView.dispatchEvent(
        new ui.container.ownerDocument.defaultView.CustomEvent('unoone:smartbridge-mode-changed', { detail: { mode: next } }));
      mode = targetMode;
      await act(async () => signal(targetMode));
      await ui.flush();
      assert.equal(ui.calls.filter(c => c.command === 'start_model_server').length, 1);
      assert.equal(ui.calls.filter(c => c.command === 'select_desktop_model').length, 1);
      await act(async () => signal(targetMode));
      await ui.flush();
      assert.equal(ui.calls.filter(c => c.command === 'start_model_server').length, 1, 'same mode does not start twice');
      if (targetMode === 'local') {
        const reads = ui.calls.filter(c => c.command === 'smartbridge_settings').length;
        mode = 'hybrid';
        await act(async () => signal(mode));
        await ui.flush();
        assert.equal(ui.calls.filter(c => c.command === 'smartbridge_settings').length, reads,
          'Local to Hybrid keeps the same local boot');
        assert.equal(ui.calls.filter(c => c.command === 'start_model_server').length, 1);
      }
    });
  }
});

test('mode change cancels an older selection before another model start', async t => {
  let mode = 'cloud';
  let releaseSelection;
  const selection = new Promise(resolve => { releaseSelection = resolve; });
  let selections = 0;
  const ui = await mountApp(t, {
    autoLockMinutes: 0,
    commandOverrides: {
      ...bootCommands('cloud'),
      smartbridge_settings: () => bridgeView(mode),
      select_desktop_model: () => ++selections === 1 ? selection : desktopSelection(),
    },
  });
  const signal = next => ui.container.ownerDocument.defaultView.dispatchEvent(
    new ui.container.ownerDocument.defaultView.CustomEvent('unoone:smartbridge-mode-changed', { detail: { mode: next } }));
  mode = 'local';
  await act(async () => signal(mode));
  await ui.flush();
  assert.equal(selections, 1);
  mode = 'cloud';
  await act(async () => signal(mode));
  await act(async () => releaseSelection(desktopSelection()));
  await ui.flush();
  assert.equal(ui.calls.filter(c => c.command === 'start_model_server').length, 0);
  mode = 'hybrid';
  await act(async () => signal(mode));
  await ui.flush();
  assert.equal(selections, 2);
  assert.equal(ui.calls.filter(c => c.command === 'start_model_server').length, 1);
});

test('mode changes wait for an in-flight native start instead of starting a duplicate', async t => {
  let mode = 'cloud';
  let releaseStart;
  const pendingStart = new Promise(resolve => { releaseStart = resolve; });
  let loaded = false;
  const ui = await mountApp(t, {
    autoLockMinutes: 0,
    commandOverrides: {
      ...bootCommands('cloud'),
      smartbridge_settings: () => bridgeView(mode),
      get_model_status: () => loaded ? 'LOADED' : 'NOT_LOADED',
      start_model_server: () => pendingStart,
    },
  });
  const signal = next => ui.container.ownerDocument.defaultView.dispatchEvent(
    new ui.container.ownerDocument.defaultView.CustomEvent('unoone:smartbridge-mode-changed', { detail: { mode: next } }));
  mode = 'local';
  await act(async () => signal(mode));
  await ui.flush();
  assert.equal(ui.calls.filter(c => c.command === 'start_model_server').length, 1);
  mode = 'cloud';
  await act(async () => signal(mode));
  mode = 'hybrid';
  await act(async () => signal(mode));
  await ui.flush();
  assert.equal(ui.calls.filter(c => c.command === 'start_model_server').length, 1);
  loaded = true;
  await act(async () => releaseStart(null));
  await ui.flush();
  assert.equal(ui.calls.filter(c => c.command === 'start_model_server').length, 1);
});

test('manual model control keeps priority across a later Cloud to Local change', async t => {
  let mode = 'cloud';
  const ui = await mountApp(t, {
    autoLockMinutes: 0,
    commandOverrides: {
      ...bootCommands('cloud'),
      smartbridge_settings: () => bridgeView(mode),
    },
  });
  const surface = ui.container.ownerDocument.defaultView;
  await act(async () => surface.dispatchEvent(new surface.Event('unoone:model-manual-control')));
  mode = 'local';
  await act(async () => surface.dispatchEvent(new surface.CustomEvent('unoone:smartbridge-mode-changed', { detail: { mode } })));
  await ui.flush();
  assert.deepEqual(bootCalls(ui.calls), [], 'the manual path owns model loading for this Vault session');
});

test('Cloud to Local in the mounted SmartBridge panel starts the local model once', async t => {
  let mode = 'cloud';
  let revision = 1;
  const saved = () => ({ ...bridgeView(mode), provider: 'openrouter', model: mode === 'cloud' ? 'fixture-cloud' : '',
    configured: true, connected: ['openrouter'], permission: 'askfirst', limit_micro: 0,
    manual_unpriced_authorized: mode === 'cloud', revision, setup_snapshot: `fixture-${revision}` });
  const ui = await mountApp(t, {
    autoLockMinutes: 0,
    commandOverrides: {
      ...bootCommands('cloud'),
      smartbridge_settings: ({ request }) => {
        if (request.action === 'configure') { mode = 'local'; revision += 1; }
        return saved();
      },
      list_models: () => [desktopSelection().model],
      get_model_config: () => desktopSelection().config,
      get_security_level: () => 'STANDARD',
      get_start_report: () => null,
      get_context_budget: () => ({ native_context: 4096, granted_context: 4096, reasons: [] }),
      local_startup_preference: () => null,
      get_model_setup_assessment: () => { throw new Error('no local catalog in fixture'); },
    },
  });
  assert.deepEqual(bootCalls(ui.calls), []);
  await ui.click(ui.container.querySelector('button[aria-label="Model"]'));
  const localButton = [...ui.container.querySelectorAll('button')].find(button => button.textContent === 'Use local model only');
  assert.equal(localButton, undefined, 'saved Cloud mode has no Local save until the draft changes');
  const modeSelect = [...ui.container.querySelectorAll('select')].find(select => select.closest('label')?.textContent?.startsWith('Mode'));
  assert.ok(modeSelect);
  await act(async () => {
    Object.getOwnPropertyDescriptor(ui.container.ownerDocument.defaultView.HTMLSelectElement.prototype, 'value').set.call(modeSelect, 'local');
    modeSelect.dispatchEvent(new ui.container.ownerDocument.defaultView.Event('change', { bubbles: true }));
  });
  await ui.flush();
  assert.equal(ui.calls.filter(c => c.command === 'start_model_server').length, 0, 'draft edit alone does not boot');
  await ui.click([...ui.container.querySelectorAll('button')].find(button => button.textContent === 'Use local model only'));
  assert.equal(ui.calls.filter(c => c.command === 'start_model_server').length, 1);
  assert.equal(ui.calls.filter(c => c.command === 'select_desktop_model').length, 1);
});
