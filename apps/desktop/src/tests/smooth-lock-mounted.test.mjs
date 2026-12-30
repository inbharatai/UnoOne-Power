// Mounted smooth-lock tests (2026-11-05, owner ask: smooth open / automatic
// lock / easy local reset):
//  * Settings: enabling "Unlock with Windows" seals only after a password
//    confirm; toggling OFF erases the seal (disable_windows_unlock),
//  * Settings: recovery enroll shows the phrase EXACTLY once with a
//    confirm-back, and the status re-reads after the confirm,
//  * UnlockScreen: a session seal silently auto-unlocks on the FIRST launch
//    of the process — one `consume_launch_auto_unlock` call, then success —
//  * UnlockScreen: after a manual Lock (gate already consumed) it is a
//    one-click button, never silence,
//  * UnlockScreen: a stale seal fails silently into the normal screen and
//    the recovery button still shows.
// No native IPC, Rust, a model, a real vault, WebView2 or Windows: all
// commands are explicit test doubles.
import assert from 'node:assert/strict';
import test from 'node:test';
import { createRequire } from 'node:module';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
const frontend = fileURLToPath(new URL('../', import.meta.url));
const require = createRequire(join(frontend, 'package.json'));
const toolRoot = process.env.SMOOTH_LOCK_TEST_TOOL_ROOT ?? process.env.LOCAL_VAULT_TEST_TOOL_ROOT;
if (!toolRoot) throw new Error('Set SMOOTH_LOCK_TEST_TOOL_ROOT (or LOCAL_VAULT_TEST_TOOL_ROOT) to the stage1 ui-tools root (jsdom@26.1.0).');
const tools = createRequire(join(resolve(toolRoot), 'package.json'));
const { JSDOM } = tools('jsdom');
assert.equal(tools('jsdom/package.json').version, '26.1.0');
const React = require('react');
const { act } = React;
const { mockIPC, clearMocks } = require('@tauri-apps/api/mocks');
const { emit } = require('@tauri-apps/api/event');

const bundleDir = mkdtempSync(join(tmpdir(), 'unoone-smooth-lock-'));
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
const { SettingsView } = await bundle('SettingsView', 'components/SettingsView.tsx');
const { UnlockScreen } = await bundle('UnlockScreen', 'components/UnlockScreen.tsx');

const VAULT_ROOT = '/private/local-install';
const localLocked = () => ({
  detected: true,
  storage_kind: 'local',
  vault_root: VAULT_ROOT,
  install_root: VAULT_ROOT,
  vault_id: 'locked-id',
  local_vault_state: 'locked',
  assets_ready: false,
  validation_failures: [],
});

async function mountComponent(t, component, props, mockMap, strict = false) {
  const dom = new JSDOM('<div id="root"></div>', { url: 'https://smooth-lock.test.invalid/' });
  const keys = ['window', 'document', 'navigator', 'Event', 'CustomEvent', 'HTMLElement', 'HTMLInputElement', 'HTMLSelectElement', 'IS_REACT_ACT_ENVIRONMENT'];
  const old = new Map(keys.map(k => [k, Object.getOwnPropertyDescriptor(globalThis, k)]));
  for (const k of keys) Object.defineProperty(globalThis, k, { configurable: true, writable: true, value: k === 'IS_REACT_ACT_ENVIRONMENT' ? true : dom.window[k] });
  dom.window.HTMLElement.prototype.scrollIntoView = function () {};
  const calls = [], unexpected = [];
  mockIPC((command, args) => {
    calls.push({ command, args: args === undefined ? undefined : structuredClone(args) });
    if (command === 'plugin:event|listen') return calls.length;
    if (command === 'plugin:event|unlisten') return;
    if (Object.prototype.hasOwnProperty.call(mockMap, command)) return mockMap[command](args);
    unexpected.push(command);
    throw new Error(`Unexpected ${command}`);
  }, { shouldMockEvents: true });
  const root = require('react-dom/client').createRoot(dom.window.document.getElementById('root'));
  const flush = async () => { for (let i = 0; i < 3; i++) await act(async () => { await new Promise(r => setImmediate(r)); }); };
  t.after(async () => {
    await act(async () => root.unmount());
    clearMocks();
    dom.window.close();
    for (const [k, v] of old) { if (v) Object.defineProperty(globalThis, k, v); else delete globalThis[k]; }
    assert.deepEqual(unexpected, []);
  });
  const render = async nextProps => {
    const element = React.createElement(component, nextProps);
    await act(async () => root.render(strict ? React.createElement(React.StrictMode, null, element) : element));
    await flush();
  };
  await render(props);
  await flush();
  const container = dom.window.document.getElementById('root');
  const clickButton = async (label) => {
    const button = [...container.querySelectorAll('button')].find(b => b.textContent.includes(label));
    assert.ok(button, `button "${label}" exists`);
    await act(async () => button.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, cancelable: true })));
    await flush();
    return button;
  };
  const typeInto = async (id, value) => {
    const input = container.querySelector(`#${id}`);
    assert.ok(input, `#${id} exists`);
    await act(async () => {
      Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype, 'value').set.call(input, value);
      input.dispatchEvent(new dom.window.Event('input', { bubbles: true }));
    });
    await flush();
    return input;
  };
  // Set the checkbox to the requested checked state. React's checkbox
  // onChange fires on CLICK (not a synthetic change event), so click the
  // box — jsdom's click toggles .checked just like a real browser.
  const setCheckbox = async (checked) => {
    const box = [...container.querySelectorAll('input[type="checkbox"]')].at(-1);
    assert.ok(box, 'toggle checkbox exists');
    if (box.checked !== checked) {
      await act(async () => box.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, cancelable: true })));
      await flush();
    }
  };
  return {
    calls, text: () => container.textContent, container, flush,
    clickButton, typeInto, setCheckbox, render,
    hide: async () => { await act(async () => root.render(null)); await flush(); },
    emit: async event => { await act(async () => emit(event)); await flush(); },
    submit: async () => {
      await act(async () => container.querySelector('form').dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true })));
      await flush();
    },
    securityToggle: () => [...container.querySelectorAll('input[type="checkbox"]')].at(-1),
  };
}

async function mountSettings(t, mockMap) {
  // Base Settings doubles (same shape as lock-policy-mounted) so the mount
  // effect's ordinary loads never become "unexpected".
  const base = {
    get_security_level: () => 'STANDARD',
    // 2026-11-06 universality: Settings now asks the serving backend for its
    // model identity (model-agnostic About line) on every load.
    check_model_health: () => ({ status: 'ok', model_id: 'smooth-lock-test-model' }),
    get_settings: () => ({ security_level: 'STANDARD', auto_lock_minutes: 5, model_name: 'model-gemma-4-e2b-it-q4_k_m', temperature: 0.7, max_tokens: 4096, context_size: 4096, gpu_layers: 0 }),
    set_settings: () => null,
    get_version: () => 'v0.1.0',
    get_agent_workspace_info: () => ({ user_granted: null, root: '/mock/ws', enabled: true, workspace_root: '/mock/ws', folders: [] }),
    get_execution_status: () => ({ enabled: false, owned_processes: 0 }),
  };
  return mountComponent(t, SettingsView, {
    vaultRoot: VAULT_ROOT,
    onAutoLockChanged: () => {},
  }, { ...base, ...mockMap });
}

async function mountUnlock(t, mockMap, strict = false) {
  const unlocked = [];
  const ui = await mountComponent(t, UnlockScreen, {
    onUnlock: (vaultId, root, kind) => unlocked.push({ vaultId, root, kind }),
  }, mockMap, strict);
  return { ui, unlocked };
}

test('Settings: enabling Unlock with Windows requires a password confirm and then flips to on', async t => {
  const state = { asked: null, sealed: false };
  const ui = await mountSettings(t, {
    windows_unlock_status: () => ({ session_seal: state.sealed, recovery_seal: false }),
    recovery_status: () => ({ recovery_enabled: false, windows_reset_available: false }),
    enable_windows_unlock: args => {
      if (args.password === 'right-password') { state.asked = args.password; state.sealed = true; return { success: true, phrase: [], windows_reset_sealed: true, error: '' }; }
      return { success: false, phrase: [], windows_reset_sealed: false, error: 'Wrong password: the vault header did not verify it.' };
    },
  });
  await ui.clickButton('Enable one-click open'); // disabled with an empty password
  assert.equal(ui.calls.filter(c => c.command === 'enable_windows_unlock').length, 0, 'disabled button sends nothing');
  await ui.typeInto('windows-unlock-password', 'wrong');
  await ui.clickButton('Enable one-click open');
  assert.doesNotMatch(ui.text(), /opens without the password/, 'a wrong password never enables the toggle');
  assert.match(ui.text(), /could not be enabled/, 'the failure is told honestly');
  await ui.typeInto('windows-unlock-password', 'right-password');
  await ui.clickButton('Enable one-click open');
  assert.equal(state.asked, 'right-password');
  const winCalls = ui.calls.filter(c => c.command === 'enable_windows_unlock');
  assert.equal(winCalls.length, 2);
  assert.equal(winCalls[1].args.password, 'right-password', 'password goes only through the verify-then-seal command');
  assert.match(ui.text(), /opens without the password/, 'the honest behavior caption is shown');
});

test('Settings: toggling OFF erases the seal immediately', async t => {
  const ui = await mountSettings(t, {
    windows_unlock_status: () => ({ session_seal: true, recovery_seal: false }),
    recovery_status: () => ({ recovery_enabled: true, windows_reset_available: true }),
    disable_windows_unlock: () => undefined,
  });
  assert.ok(ui.securityToggle().checked, 'toggle reflects the live seal');
  await ui.setCheckbox(false);
  const off = ui.calls.filter(c => c.command === 'disable_windows_unlock');
  assert.equal(off.length, 1, 'OFF goes straight to disable_windows_unlock');
  assert.equal(off[0].args.vaultRoot, VAULT_ROOT, 'Tauri camel-cases invoke keys: vaultRoot');
  assert.match(ui.text(), /needs your password again/, 'the honest caption after OFF');
});

test('Settings: recovery enroll shows the phrase once and the confirm-back re-reads status', async t => {
  let enrolled = false;
  const ui = await mountSettings(t, {
    windows_unlock_status: () => ({ session_seal: false, recovery_seal: false }),
    recovery_status: () => ({ recovery_enabled: enrolled, windows_reset_available: false }),
    enroll_recovery: args => {
      if (args.password !== 'right-password') return { success: false, phrase: [], windows_reset_sealed: false, error: 'password mismatch' };
      enrolled = true;
      return { success: true, phrase: ['canyon', 'ember', 'orbit', 'silk'], windows_reset_sealed: false, error: '' };
    },
  });
  const readsAtStart = ui.calls.filter(c => c.command === 'recovery_status').length;
  await ui.typeInto('recovery-enroll-password', 'right-password');
  await ui.clickButton('Enroll recovery phrase');
  assert.match(ui.text(), /canyon\s+ember\s+orbit\s+silk/, 'the returned phrase is shown');
  await ui.clickButton("I've Saved the Words Away");
  assert.doesNotMatch(ui.text(), /canyon/, 'the phrase is wiped from the screen after confirm-back');
  assert.match(ui.text(), /It is never shown again — keep the words safe/, 'the once-only rule is stated');
  assert.match(ui.text(), /Recovery phrase — enrolled/, 'the status re-read after the confirm-back');
  assert.ok(ui.calls.filter(c => c.command === 'recovery_status').length > readsAtStart, 'status is re-read after the confirm-back');
});

test('Settings: re-issue replacement covers the enrolled-but-lost-words case', async t => {
  let enrolled = false;
  const ui = await mountSettings(t, {
    windows_unlock_status: () => ({ session_seal: false, recovery_seal: false }),
    recovery_status: () => ({ recovery_enabled: true, windows_reset_available: false }),
    enroll_recovery: args => {
      if (args.password !== 'right-password') return { success: false, phrase: [], windows_reset_sealed: false, error: 'password mismatch' };
      enrolled = true;
      return { success: true, phrase: ['delta', 'harbor', 'meadow', 'violet'], windows_reset_sealed: false, error: '' };
    },
  });
  // Enrolled in the header, no enroll form by default, but the re-issue
  // control is exactly what this situation needs.
  assert.doesNotMatch(ui.text(), /Enroll recovery phrase/, 'no first-time enroll form when already enrolled');
  await ui.clickButton('Re-issue replacement phrase');
  await ui.typeInto('recovery-enroll-password', 'right-password');
  await ui.clickButton('Re-issue now');
  assert.match(ui.text(), /delta\s+harbor\s+meadow\s+violet/, 'the replacement phrase is shown once');
  await ui.clickButton("I've Saved the Words Away");
  assert.equal(enrolled, true);
  assert.match(ui.text(), /Recovery phrase — enrolled/, 'status re-reads enrolled');
  assert.doesNotMatch(ui.text(), /delta/, 'the replacement is wiped after confirm-back');
});

test('UnlockScreen: a session seal silently auto-unlocks on the first launch', async t => {
  let consumed = 0;
  const { ui, unlocked } = await mountUnlock(t, {
    detect_vault: () => localLocked(),
    windows_unlock_status: () => ({ session_seal: true, recovery_seal: true }),
    consume_launch_auto_unlock: () => { consumed += 1; return '0'; },
    unlock_vault_windows_auto: () => ({ success: true, vault_id: 'seal-id', error: '' }),
    unlock_vault_windows: () => ({ success: true, vault_id: 'seal-id', error: '' }),
  });
  assert.equal(consumed, 1, 'the launch gate is consumed exactly once');
  assert.deepEqual(ui.calls.filter(c => c.command === 'unlock_vault_windows_auto').map(c => c.args),
    [{ vaultRoot: VAULT_ROOT, launchTicket: '0' }]);
  assert.equal(ui.calls.filter(c => c.command === 'unlock_vault_windows').length, 0);
  assert.deepEqual(unlocked, [{ vaultId: 'seal-id', root: VAULT_ROOT, kind: 'local' }]);
  assert.doesNotMatch(ui.text(), /Unlock with Windows — one click/, 'no button — the launch itself opened the vault');
});

test('UnlockScreen: after the launch gate is spent, the seal is a one-click button', async t => {
  const { ui, unlocked } = await mountUnlock(t, {
    detect_vault: () => localLocked(),
    windows_unlock_status: () => ({ session_seal: true, recovery_seal: false }),
    consume_launch_auto_unlock: () => null, // a manual Lock spent the gate
    unlock_vault_windows_auto: () => ({ success: true, vault_id: 'manual-click-id', error: '' }),
    unlock_vault_windows: () => ({ success: true, vault_id: 'manual-click-id', error: '' }),
  });
  assert.deepEqual(unlocked, [], 'no silent unlock happens after a manual Lock');
  assert.match(ui.text(), /Unlock with Windows — one click/, 'the one-click control is offered');
  await ui.clickButton('Unlock with Windows');
  assert.deepEqual(unlocked, [{ vaultId: 'manual-click-id', root: VAULT_ROOT, kind: 'local' }]);
});

test('UnlockScreen: a stale seal fails silently into the normal screen with the recovery button', async t => {
  const { ui, unlocked } = await mountUnlock(t, {
    detect_vault: () => localLocked(),
    windows_unlock_status: () => ({ session_seal: false, recovery_seal: true }),
    consume_launch_auto_unlock: () => '0',
    unlock_vault_windows_recovery: () => ({ success: false, vault_id: '', error: 'wrong password' }),
  });
  assert.deepEqual(unlocked, [], 'nothing unlocked');
  assert.match(ui.text(), /Unlock with this Windows account/, 'the Rung-2 reset stays reachable');
  const passwordField = ui.container.querySelector('#vault-password');
  assert.ok(passwordField, 'the ordinary password unlock is still offered');
});

// Deferred IPC responses exercise cancellation without Windows or native IPC.
const deferred = () => {
  let resolve, reject;
  const promise = new Promise((r, j) => { resolve = r; reject = j; });
  return { promise, resolve, reject };
};
const sealed = () => ({ session_seal: true, recovery_seal: false });
const windowsSuccess = () => ({ success: true, vault_id: 'windows-id', error: '' });
const windowsCalls = ui => ui.calls.filter(c => ['unlock_vault_windows', 'unlock_vault_windows_auto'].includes(c.command));

async function resolveReply(ui, pending, value) {
  await act(async () => pending.resolve(value));
  await ui.flush();
}

test('UnlockScreen: fresh-launch Windows unlock survives StrictMode effect replay', async t => {
  let offered = false;
  const { ui, unlocked } = await mountUnlock(t, {
    detect_vault: localLocked,
    windows_unlock_status: sealed,
    consume_launch_auto_unlock: () => { const eligible = !offered; offered = true; return eligible ? '0' : null; },
    unlock_vault_windows_auto: windowsSuccess,
    unlock_vault_windows: windowsSuccess,
  }, true);
  assert.equal(windowsCalls(ui).length, 1);
  assert.equal(unlocked.length, 1);
});

test('UnlockScreen: late launch eligibility after unmount never starts Windows unlock', async t => {
  const pending = deferred();
  const { ui, unlocked } = await mountUnlock(t, {
    detect_vault: localLocked, windows_unlock_status: sealed,
    consume_launch_auto_unlock: () => pending.promise,
    unlock_vault_windows_auto: windowsSuccess,
    unlock_vault_windows: windowsSuccess,
  });
  assert.equal(ui.calls.filter(c => c.command === 'consume_launch_auto_unlock').length, 1);
  await ui.hide();
  await resolveReply(ui, pending, '0');
  assert.equal(windowsCalls(ui).length, 0);
  assert.deepEqual(unlocked, []);
});

test('UnlockScreen: session lock cancels late eligibility but preserves explicit Windows unlock', async t => {
  const pending = deferred();
  const { ui, unlocked } = await mountUnlock(t, {
    detect_vault: localLocked, windows_unlock_status: sealed,
    consume_launch_auto_unlock: () => pending.promise,
    unlock_vault_windows_auto: windowsSuccess,
    unlock_vault_windows: windowsSuccess,
  });
  await ui.emit('unoone-session-locked');
  await resolveReply(ui, pending, '0');
  assert.equal(windowsCalls(ui).length, 0);
  assert.deepEqual(unlocked, []);
  await ui.clickButton('Unlock with Windows');
  assert.equal(windowsCalls(ui).length, 1);
  assert.equal(unlocked.length, 1);
});

test('UnlockScreen: session lock ignores an already-started automatic unlock response', async t => {
  const pending = deferred();
  const { ui, unlocked } = await mountUnlock(t, {
    detect_vault: localLocked, windows_unlock_status: sealed,
    consume_launch_auto_unlock: () => '0',
    unlock_vault_windows_auto: () => pending.promise,
    unlock_vault_windows: () => pending.promise,
  });
  assert.equal(windowsCalls(ui).length, 1);
  await ui.emit('unoone-session-locked');
  await resolveReply(ui, pending, windowsSuccess());
  assert.deepEqual(unlocked, [], 'a stale native reply cannot reopen the UI');
  assert.match(ui.text(), /Unlock with Windows/);
});

test('UnlockScreen: late status after session lock never requests launch eligibility', async t => {
  const pending = deferred();
  const { ui, unlocked } = await mountUnlock(t, {
    detect_vault: localLocked, windows_unlock_status: () => pending.promise,
    consume_launch_auto_unlock: () => '0',
    unlock_vault_windows_auto: windowsSuccess,
    unlock_vault_windows: windowsSuccess,
  });
  await ui.emit('unoone-session-locked');
  await resolveReply(ui, pending, sealed());
  assert.equal(ui.calls.filter(c => c.command === 'consume_launch_auto_unlock').length, 0);
  assert.equal(windowsCalls(ui).length, 0);
  assert.deepEqual(unlocked, []);
});

test('UnlockScreen: explicit Windows click cancels an outstanding automatic offer', async t => {
  const pending = deferred();
  const { ui, unlocked } = await mountUnlock(t, {
    detect_vault: localLocked, windows_unlock_status: sealed,
    consume_launch_auto_unlock: () => pending.promise,
    unlock_vault_windows_auto: windowsSuccess,
    unlock_vault_windows: windowsSuccess,
  });
  await ui.clickButton('Unlock with Windows');
  await resolveReply(ui, pending, '0');
  assert.equal(windowsCalls(ui).length, 1);
  assert.equal(unlocked.length, 1);
});

test('UnlockScreen: password submission cancels a pending automatic offer', async t => {
  const offer = deferred(), password = deferred();
  const { ui, unlocked } = await mountUnlock(t, {
    detect_vault: localLocked, windows_unlock_status: sealed,
    consume_launch_auto_unlock: () => offer.promise,
    unlock_vault: () => password.promise,
    unlock_vault_windows_auto: windowsSuccess,
    unlock_vault_windows: windowsSuccess,
  });
  await ui.typeInto('vault-password', 'test-password');
  await ui.submit();
  assert.equal(ui.calls.filter(c => c.command === 'unlock_vault').length, 1);
  await resolveReply(ui, offer, '0');
  assert.equal(windowsCalls(ui).length, 0);
  await resolveReply(ui, password, { success: true, vault_id: 'password-id', error: '' });
  assert.deepEqual(unlocked, [{ vaultId: 'password-id', root: VAULT_ROOT, kind: 'local' }]);
});

test('UnlockScreen: an old effect reply stays cancelled after the screen becomes active again', async t => {
  const pending = deferred();
  let offers = 0;
  const { ui, unlocked } = await mountUnlock(t, {
    detect_vault: localLocked, windows_unlock_status: sealed,
    consume_launch_auto_unlock: () => ++offers === 1 ? pending.promise : null,
    unlock_vault_windows_auto: windowsSuccess,
    unlock_vault_windows: windowsSuccess,
  });
  const later = [];
  await ui.render({ onUnlock: (...args) => later.push(args) });
  assert.equal(offers, 2, 'the new effect has reactivated the shared active ref');
  await resolveReply(ui, pending, '0');
  assert.equal(windowsCalls(ui).length, 0);
  assert.deepEqual(unlocked, []);
  assert.deepEqual(later, []);
});


const explicitRoutes = [
  { name: 'Windows', command: 'unlock_vault_windows', status: sealed, button: 'Unlock with Windows' },
  { name: 'Windows recovery', command: 'unlock_vault_windows_recovery', status: () => ({ session_seal: false, recovery_seal: true }), button: 'Unlock with this Windows account' },
  { name: 'password', command: 'unlock_vault', status: () => ({ session_seal: false, recovery_seal: false }) },
  { name: 'recovery phrase', command: 'recover_local_vault', status: () => ({ session_seal: false, recovery_seal: false }), phrase: true },
];
async function startExplicit(ui, route) {
  if (route.button) return ui.clickButton(route.button);
  if (route.phrase && !ui.container.querySelector('#local-recovery')) await ui.clickButton('Use recovery phrase');
  await ui.typeInto(route.phrase ? 'local-recovery' : 'vault-password', route.phrase ? 'mock recovery words' : 'test-password');
  await ui.submit();
}
for (const route of explicitRoutes) {
  for (const cancel of ['session lock', 'effect restart', 'unmount']) {
    test(`UnlockScreen review: late ${route.name} success after ${cancel} cannot complete`, async t => {
      const pending = deferred();
      const { ui, unlocked } = await mountUnlock(t, {
        detect_vault: localLocked, windows_unlock_status: route.status,
        consume_launch_auto_unlock: () => null,
        [route.command]: () => pending.promise,
      });
      await startExplicit(ui, route);
      assert.equal(ui.calls.filter(c => c.command === route.command).length, 1);
      const later = [];
      if (cancel === 'session lock') await ui.emit('unoone-session-locked');
      else if (cancel === 'effect restart') await ui.render({ onUnlock: (...args) => later.push(args) });
      else await ui.hide();
      await resolveReply(ui, pending, windowsSuccess());
      assert.deepEqual(unlocked, []);
      assert.deepEqual(later, []);
    });
  }
  for (const newestFirst of [false, true]) {
    test(`UnlockScreen review: overlapping ${route.name} replies complete once (newest first=${newestFirst})`, async t => {
      const old = deferred(), next = deferred();
      let requests = 0;
      const { ui, unlocked } = await mountUnlock(t, {
        detect_vault: localLocked, windows_unlock_status: route.status,
        consume_launch_auto_unlock: () => null,
        [route.command]: () => ++requests === 1 ? old.promise : next.promise,
      });
      await startExplicit(ui, route);
      await ui.emit('unoone-session-locked');
      await startExplicit(ui, route);
      assert.equal(requests, 2);
      const oldReply = { success: true, vault_id: 'stale-id', error: '' };
      const nextReply = { success: true, vault_id: 'current-id', error: '' };
      if (newestFirst) {
        await resolveReply(ui, next, nextReply);
        await resolveReply(ui, old, oldReply);
      } else {
        await resolveReply(ui, old, oldReply);
        assert.deepEqual(unlocked, []);
        // A stale finally must not clear the newer operation's busy flag.
        if (route.button) {
          assert.ok([...ui.container.querySelectorAll('button')].some(b => b.disabled && /Unlock/.test(b.textContent)));
        } else {
          await ui.submit();
          assert.equal(requests, 2, 'no third IPC while the newer request is pending');
        }
        await resolveReply(ui, next, nextReply);
      }
      assert.deepEqual(unlocked, [{ vaultId: 'current-id', root: VAULT_ROOT, kind: 'local' }]);
      // Keep the component mounted after completion and attempt another method.
      if (!ui.container.querySelector('#vault-password')) await ui.clickButton('Use password instead');
      await ui.typeInto('vault-password', 'test-password');
      await ui.submit();
      assert.equal(ui.calls.filter(c => c.command === 'unlock_vault').length, route.command === 'unlock_vault' ? 2 : 0);
      assert.equal(unlocked.length, 1);
    });
  }
}

test('UnlockScreen review: late explicit error and seal refresh cannot overwrite a newer operation', async t => {
  const oldStatus = deferred(), next = deferred();
  let statusReads = 0, attempts = 0;
  const { ui, unlocked } = await mountUnlock(t, {
    detect_vault: localLocked,
    windows_unlock_status: () => ++statusReads === 1 ? sealed() : oldStatus.promise,
    consume_launch_auto_unlock: () => null,
    unlock_vault_windows: () => ++attempts === 1 ? { success: false, error: 'old failure' } : next.promise,
  });
  await ui.clickButton('Unlock with Windows');
  assert.equal(statusReads, 2);
  await ui.emit('unoone-session-locked');
  await ui.clickButton('Unlock with Windows');
  await resolveReply(ui, oldStatus, { session_seal: false, recovery_seal: false });
  assert.deepEqual(unlocked, []);
  assert.match(ui.text(), /Unlocking with Windows/);
  await resolveReply(ui, next, windowsSuccess());
  assert.equal(unlocked.length, 1);
});

test('UnlockScreen review: cancelled creation never displays late recovery words', async t => {
  const pending = deferred();
  const { ui, unlocked } = await mountUnlock(t, {
    detect_vault: () => ({ ...localLocked(), local_vault_state: 'new' }),
    setup_vault: () => pending.promise,
  });
  await ui.typeInto('vault-password', 'test-password');
  await ui.typeInto('vault-confirm', 'test-password');
  await ui.submit();
  await ui.emit('unoone-session-locked');
  await resolveReply(ui, pending, { success: true, vault_id: 'created', recovery_key: 'late secret words' });
  assert.doesNotMatch(ui.text(), /late secret words/);
  assert.deepEqual(unlocked, []);
});

test('UnlockScreen review: cancelled resume never redetects or publishes a late notice', async t => {
  const pending = deferred();
  const { ui } = await mountUnlock(t, {
    detect_vault: () => ({ ...localLocked(), local_vault_state: 'interrupted' }),
    resume_local_vault: () => pending.promise,
  });
  await ui.typeInto('vault-password', 'test-password');
  await ui.submit();
  await ui.emit('unoone-session-locked');
  await resolveReply(ui, pending, undefined);
  assert.equal(ui.calls.filter(c => c.command === 'detect_vault').length, 1);
  assert.doesNotMatch(ui.text(), /Creation recovered/);
});

test('UnlockScreen review: native lock before renderer event rejects the original automatic ticket', async t => {
  // Native policy tests exercise the real authority; this verifies its IPC contract.
  const offer = deferred();
  let nativeEpoch = '7';
  const { ui, unlocked } = await mountUnlock(t, {
    detect_vault: localLocked, windows_unlock_status: sealed,
    consume_launch_auto_unlock: () => offer.promise,
    unlock_vault_windows_auto: args => {
      if (args.launchTicket !== nativeEpoch) throw new Error('automatic ticket retired by native lock');
      return windowsSuccess();
    },
    unlock_vault_windows: windowsSuccess,
  });
  nativeEpoch = '8'; // emergency_lock occurred; renderer event intentionally absent
  await resolveReply(ui, offer, '7');
  assert.deepEqual(unlocked, []);
  assert.deepEqual(ui.calls.filter(c => c.command === 'unlock_vault_windows_auto').map(c => c.args),
    [{ vaultRoot: VAULT_ROOT, launchTicket: '7' }]);
  assert.equal(ui.calls.filter(c => c.command === 'unlock_vault_windows').length, 0);
  await ui.clickButton('Unlock with Windows');
  assert.equal(ui.calls.filter(c => c.command === 'unlock_vault_windows').length, 1);
  assert.equal(unlocked.length, 1);
});
