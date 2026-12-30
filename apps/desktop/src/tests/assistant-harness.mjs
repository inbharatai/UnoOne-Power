import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

// Mounted PRODUCTION AssistantView, AssistantPopup and Sidebar, built from
// src/ with the repo's own React 19 / ReactDOM / esbuild / @tauri-apps/api.
// Native IPC is replaced only by the official Tauri mockIPC test double;
// JSDOM comes from a separate, out-of-repo tool root (the Stage 1/5 harness
// pattern). No component logic is copied here.
export const frontendRoot = fileURLToPath(new URL('../', import.meta.url));
const repoRequire = createRequire(join(frontendRoot, 'package.json'));
const toolRoot = process.env.ASSISTANT_TEST_TOOL_ROOT || process.env.KNOWLEDGE_TEST_TOOL_ROOT
  || process.env.CODING_TASK_TEST_TOOL_ROOT || process.env.CHAT_VIEW_TEST_TOOL_ROOT;
if (!toolRoot) {
  throw new Error('Set ASSISTANT_TEST_TOOL_ROOT (or KNOWLEDGE_TEST_TOOL_ROOT / CODING_TASK_TEST_TOOL_ROOT / CHAT_VIEW_TEST_TOOL_ROOT) to a separate tool root containing jsdom@26.1.0; see tests/assistant-README.md.');
}
const toolRequire = createRequire(join(resolve(toolRoot), 'package.json'));
const { JSDOM } = toolRequire('jsdom');
assert.equal(toolRequire('jsdom/package.json').version, '26.1.0', 'test DOM version is pinned');
export const React = repoRequire('react');
assert.match(React.version, /^19\./, 'use the installed React 19');
export const { act } = React;
const { mockIPC, clearMocks } = repoRequire('@tauri-apps/api/mocks');
const { emit, listen } = repoRequire('@tauri-apps/api/event');
const { build } = repoRequire('esbuild');

const bundleDir = mkdtempSync(join(tmpdir(), 'unoone-assistant-'));
process.on('exit', () => rmSync(bundleDir, { recursive: true, force: true }));
const inputs = [];
async function bundle(entry, name) {
  const outfile = join(bundleDir, `${name}.cjs`);
  const built = await build({ define: { __SMARTBRIDGE_UI__: process.env.POWER_TEST_BRIDGE === '1' ? 'true' : 'false' },
    entryPoints: [join(frontendRoot, entry)],
    outfile,
    bundle: true,
    platform: 'node',
    format: 'cjs',
    jsx: 'automatic',
    sourcemap: 'inline',
    metafile: true,
    logLevel: 'silent',
    plugins: [{
      name: 'one-installed-react',
      setup(builder) {
        builder.onResolve({ filter: /^react(?:\/.*)?$/ }, ({ path }) => ({
          path: repoRequire.resolve(path), external: true,
        }));
      },
    }],
  });
  inputs.push(...Object.keys(built.metafile.inputs).filter(p => /^src\//.test(p)));
  return repoRequire(outfile);
}
const { AssistantView } = await bundle('src/components/AssistantView.tsx', 'AssistantView');
const { AssistantPopup } = await bundle('src/components/AssistantPopup.tsx', 'AssistantPopup');
const { Sidebar } = await bundle('src/components/Sidebar.tsx', 'Sidebar');
console.log('[mounted Assistant test environment]', JSON.stringify({
  node: process.version, react: React.version,
  reactDOM: repoRequire('react-dom/package.json').version,
  esbuild: repoRequire('esbuild/package.json').version,
  tauri: repoRequire('@tauri-apps/api/package.json').version,
  jsdom: toolRequire('jsdom/package.json').version,
  toolRoot: resolve(toolRoot),
  productionInputs: [...new Set(inputs)].sort(),
}));

// ------------------------------------------------------------------ fixtures
/** The exact Rust message for a locked vault (VAULT_LOCKED_MSG, brief §5). */
export const VAULT_LOCKED_MSG = 'assistant paused — the vault is locked, records are unreadable until unlock';

export const statusFixture = (over = {}) => ({
  enabled: true,
  paused: false,
  vault_unlocked: true,
  model_status: 'LOADED',
  chat_runs_active: 0,
  quiet_hours_active: false,
  connected_email: true,
  connected_calendar: false,
  last_sweep: '2026-10-15T09:30:00Z',
  last_note: 'sweep 7: derived 2 candidates; 1 duplicate skipped; connectors quiet',
  sweeps: 7,
  notes: [],
  ...over,
});

export const evidence = (over = {}) => ({
  source: 'E1',
  source_id: 'email-88',
  snippet: 'the dentist called — move the appointment to Thursday',
  at: '2026-10-14T16:20:00Z',
  ...over,
});

export const taskFixture = (over = {}) => ({
  kind: 'assistant_task',
  schema: 1,
  id: 'ast-0001',
  state: 'task',
  category: 'call',
  title: 'Call the dentist',
  detail: 'Reschedule the Thursday appointment',
  why: 'the clinic asked for a call back',
  requested_by: 'assistant',
  origin: 'derived',
  due: null,
  due_kind: null,
  snooze_until: null,
  person: null,
  evidence: [evidence()],
  alerted_at: null,
  created_at: '2026-10-14T16:20:00Z',
  updated_at: '2026-10-14T16:21:00Z',
  ...over,
});

export const itemsFixture = (tasks = [], over = {}) => ({
  tasks,
  counts: {
    open: tasks.filter(t => t.state === 'task').length,
    snoozed: tasks.filter(t => t.state === 'snoozed').length,
    total_active: tasks.filter(t => t.state === 'task' || t.state === 'snoozed').length,
    next_due: null,
  },
  ...over,
});

export const alertFixture = (over = {}) => ({
  id: 'ast-0002',
  category: 'deadline',
  title: 'Submit the patent reply',
  due: '2026-10-16T14:00:00Z',
  due_kind: 'synced',
  evidence_snippet: 'reply due Friday',
  ...over,
});

/** One browser-login website connection (web_connections.rs registry). */
export const webConnFixture = (over = {}) => ({
  id: 'wc-0001',
  service: 'notion',
  display_name: 'Notion',
  canonical_url: 'https://www.notion.so',
  account: null,
  method: 'browser',
  status: 'connected',
  status_note: 'login evidence sighted live: new page',
  evidence: 'verified',
  capabilities: [],
  monitoring_enabled: false,
  created_at: '2026-10-19T08:00:00Z',
  last_verified: '2026-10-19T08:05:00Z',
  last_used: null,
  ...over,
});

// ------------------------------------------------------------------ mount
const globalNames = [
  'window', 'document', 'navigator', 'localStorage', 'CustomEvent', 'Event',
  'MouseEvent', 'KeyboardEvent', 'HTMLElement', 'HTMLInputElement', 'HTMLSelectElement', 'HTMLTextAreaElement',
  'IS_REACT_ACT_ENVIRONMENT',
];

/**
 * Mount a production component with explicit IPC doubles. Every command the
 * component sends must be answered by `commands` or the component's read
 * defaults; anything else lands in `unexpected` and fails the test at teardown,
 * together with a check that every Tauri listener was removed. For the popup
 * component the window-management plugin commands (hide / set_focus /
 * set_always_on_top / start_dragging) are answered inside the harness and
 * recorded in `calls` under `plugin:window|<name>`.
 */
export async function mount(t, {
  component = 'assistant', commands = {}, status = statusFixture(), items = itemsFixture(), vaultStatus = undefined,
  waStatus = undefined,
  // P2 personalization (2026-11-13): the three store doubles.
  facts = [], style_snapshot = null, mirror_exports = {}, style_capture_result = null,
  // P3 plan cards (2026-11-13): parked candidates, prepared cards, the real
  // workspace snapshot, and (optional) run doubles. `plan_run` answers
  // harness_chat (throw/cancelled to simulate a stop or failure);
  // `plan_stop` answers harness_stop_run.
  plan_entries = [], plan_cards = [], plan_workspace = null,
  plan_run = undefined, plan_stop = undefined,
  // Sidebar-only: extra props passed straight to the component (threads,
  // handlers). The old three defaults stay so every existing mount is
  // unchanged; tests that omit `props` keep byte-identical behavior.
  props = undefined,
} = {}) {
  const dom = new JSDOM('<!doctype html><html><body><div id="mount"></div></body></html>', { url: 'https://assistant.test.invalid/' });
  const oldGlobals = new Map(globalNames.map(key => [key, Object.getOwnPropertyDescriptor(globalThis, key)]));
  for (const key of globalNames) {
    Object.defineProperty(globalThis, key, { value: key === 'IS_REACT_ACT_ENVIRONMENT' ? true : dom.window[key], configurable: true, writable: true });
  }
  const calls = [], unexpected = [];
  const state = {
    status, items, vaultStatus, waStatus, webConns: [],
    // P2 personalization stores (test-driven doubles).
    facts, style_snapshot, mirror_exports, style_capture_result,
    // P3 plan-card doubles (test-driven).
    plan_entries, plan_cards, plan_workspace, plan_run, plan_stop,
  };
  const reads = {
    assistant: {
      assistant_status: () => (typeof state.status === 'function' ? state.status() : structuredClone(state.status)),
      assistant_list_items: () => (typeof state.items === 'function' ? state.items() : structuredClone(state.items)),
      // P1 daily review card (read once on mount; `assistant-review-card`
      // pushes drive updates). Absent → { card: null }.
      assistant_get_review_card: () =>
        (typeof state.reviewCard === 'function' ? { card: state.reviewCard() } : { card: structuredClone(state.reviewCard ?? null) }),
      // P2 personalization stores (read once on mount). Each is a single
      // encrypted vault record — the doubles answer from test-driven state.
      personalization_facts_list: () =>
        (typeof state.facts === 'function' ? state.facts() : { record_id: null, facts: structuredClone(state.facts ?? []) }),
      personalization_style_get: () =>
        (typeof state.style === 'function' ? state.style() : { record_id: null, snapshot: state.style_snapshot ? structuredClone(state.style_snapshot) : null }),
      personalization_fact_upsert: (args) => {
        const prior = typeof state.facts === 'function' ? state.facts() : state.facts ?? [];
        const facts = structuredClone(prior);
        const now = new Date().toISOString();
        if (args?.factId) {
          const fact = facts.find(f => f.fact_id === args.factId);
          if (!fact) throw new Error('Fact ' + args.factId + ' is not in the store');
          fact.text = args.text;
          fact.updated_at = now;
        } else {
          facts.push({
            fact_id: 'fact-' + (facts.length + 1), text: args?.text ?? '',
            confirmed_by: 'owner', confirmed_at: now, updated_at: now,
          });
        }
        state.facts = facts;
        return { record_id: 'record-facts', facts };
      },
      personalization_fact_delete: (args) => {
        const before = structuredClone(typeof state.facts === 'function' ? state.facts() : state.facts ?? []);
        const facts = before.filter(f => f.fact_id !== args?.factId);
        if (facts.length === before.length)
          throw new Error('Fact ' + args?.factId + ' is not in the store');
        state.facts = facts;
        return { record_id: 'record-facts', facts };
      },
      personalization_style_capture: (args) => {
        const existing = typeof state.style === 'function' ? state.style().snapshot : (state.style_snapshot ?? null);
        if (existing && !args?.overwrite)
          return { captured: false, reason: 'a snapshot already exists — pass overwrite to replace it', record_id: 'record-style', snapshot: existing };
        const snapshot = state.style_capture_result ?? { kind: 'owner_style_snapshot', schema: 1, created_at: new Date().toISOString(), samples: [] };
        state.style_snapshot = snapshot;
        return { captured: true, samples: snapshot.samples.length, record_id: 'record-style', snapshot: structuredClone(snapshot) };
      },
      personalization_style_sample_edit: (args) => {
        if (!state.style_snapshot) throw new Error('No style snapshot exists yet — capture one first');
        const snapshot = structuredClone(state.style_snapshot);
        const sample = snapshot.samples.find(s => s.sample_id === args?.sampleId);
        if (!sample) throw new Error('Sample ' + args?.sampleId + ' is not in the snapshot');
        sample.text = args.text; sample.edited = true;
        state.style_snapshot = snapshot;
        return { record_id: 'record-style', snapshot };
      },
      personalization_style_sample_delete: (args) => {
        if (!state.style_snapshot) throw new Error('No style snapshot exists yet — capture one first');
        const snapshot = structuredClone(state.style_snapshot);
        const before = snapshot.samples.length;
        snapshot.samples = snapshot.samples.filter(s => s.sample_id !== args?.sampleId);
        if (snapshot.samples.length === before) throw new Error('Sample ' + args?.sampleId + ' is not in the snapshot');
        state.style_snapshot = snapshot;
        return { record_id: 'record-style', snapshot };
      },
      knowledge_mirror_export: (args) => state.mirror_exports?.[args?.targetDir]
        ?? { exported: 2, dir: args?.targetDir, manifest: 'UNOONE_KNOWLEDGE_MIRROR.manifest.json', stopped_reason: '' },
      knowledge_mirror_import: (args) => ({ imported: 2, duplicates: 0, refused: [], files: 2, source_id: 'mirror-back-test', dir: args?.dir }),
      // ------------------------------ P3 plan cards (2026-11-13) ----------
      plan_candidates: () => ({
        entries: structuredClone(state.plan_entries ?? []),
        plans: structuredClone(state.plan_cards ?? []),
        workspace: state.plan_workspace ? structuredClone(state.plan_workspace) : null,
      }),
      plan_prepare: (args) => {
        const res = typeof state.plan_prepare === 'function' ? state.plan_prepare(args) : null;
        if (res) return res;
        const entries = typeof state.plan_entries === 'function' ? state.plan_entries() : state.plan_entries ?? [];
        const entry = entries.find(e => e.id === args?.entryId);
        if (!entry) throw new Error('Parked entry ' + args?.entryId + ' is not active any more (it may already be resolved)');
        const now = new Date().toISOString();
        const card = {
          kind: 'assistant_plan_card', schema: 1,
          plan_id: 'plan-' + entry.id, entry_id: entry.id, conversation_id: entry.conversation_id,
          goal: entry.goal, declared_need: entry.needs ?? '',
          proposed_message: 'Continue the parked goal: "' + entry.goal + '". Resume from exactly where it stopped.' + (entry.needs ? ' The recorded gate (what needed the user) was: "' + entry.needs + '". Ask only if that gate genuinely still blocks you.' : '') + ' Do not start other work; do not repeat the blocked request without the user\'s input.',
          lanes: ['Local model lane (single serving model — never a second load)', 'Granted workspace root: C:/workspace'],
          receipts: [{ event: 'prepared', at: now, detail: 'Prepared from the parked outcome ledger — nothing has run' }],
          created_at: now, updated_at: now,
        };
        state.plan_cards = [...(typeof state.plan_cards === 'function' ? state.plan_cards() : state.plan_cards ?? []), card];
        return { plan: structuredClone(card) };
      },
      plan_list: () => ({ plans: structuredClone(state.plan_cards ?? []) }),
      plan_record: (args) => {
        if (typeof state.plan_record === 'function') return state.plan_record(args);
        const cards = (typeof state.plan_cards === 'function' ? state.plan_cards() : state.plan_cards ?? []).slice();
        const card = cards.find(c => c.plan_id === args?.planId);
        if (!card) throw new Error('Plan not found: ' + args?.planId);
        // The doubles keep the backend's honesty: illegal steps refuse.
        const legal = { prepared: ['approved', 'rejected'], approved: ['executed'], executed: ['completed', 'stopped', 'failed'] };
        const from = card.receipts.length ? card.receipts[card.receipts.length - 1].event : 'prepared';
        if (!(legal[from] ?? []).includes(args?.event))
          throw new Error('Plan is ' + from + '; moving to ' + args?.event + ' is not a legal step (prepared → approved → executed → outcome)');
        card.receipts = [...card.receipts, { event: args?.event, at: new Date().toISOString(), detail: args?.detail ?? '' }];
        card.updated_at = new Date().toISOString();
        state.plan_cards = cards;
        return { plan: structuredClone(card) };
      },
      // The approved plan run rides the production harness lane; the run double
      // defaults to a clean finish so the receipts can land honestly.
      harness_chat: (args) => (typeof state.plan_run === 'function' ? state.plan_run(args) : { reply: 'resume run finished' }),
      harness_stop_run: (args) => (typeof state.plan_stop === 'function' ? state.plan_stop(args) : true),
      // Notification-fallback toggle (best-effort from the panel): the harness
      // answers it with the current status; tests assert exact wire args on
      // commandsCalled() before trusting it.
      assistant_set_popup_enabled: (args, st) =>
        (typeof st.status === 'function' ? st.status() : structuredClone(st.status ?? {})),
      // WhatsApp read-only watcher status (wa-bridge-changed is pushed, the
      // status is read once on mount).
      whatsapp_status: () =>
        (typeof state.waStatus === 'function' ? state.waStatus() : structuredClone(state.waStatus ?? {
          state: 'offline', me: null, session_saved: false, node_available: true, error_note: null,
        })),
      // Website connections list (read once on mount; web-connections-changed
      // pushes drive re-reads).
      web_conn_list: () =>
        (typeof state.webConns === 'function'
          ? { connections: state.webConns() ?? [], persistence: {}, watching: [] }
          : {
            connections: structuredClone(state.webConns ?? []),
            persistence: {},
            watching: [],
          }),
    },
    sidebar: {
      get_vault_status: () => structuredClone(state.vaultStatus ?? {
        is_connected: true, is_unlocked: true, vault_id: 'v', profile_name: 'Test', used_space_gb: 0, total_space_gb: 1,
      }),
      assistant_list_items: () => (typeof state.items === 'function' ? state.items() : structuredClone(state.items)),
    },
    popup: {
      // Companion strip (P4, 2026-11-13): today's review badge reads the
      // same item list the panel and sidebar act on.
      assistant_list_items: () =>
        (typeof state.items === 'function' ? state.items() : structuredClone(state.items)),
    },
  }[component];
  mockIPC((command, args) => {
    calls.push({ command, args: args === undefined ? undefined : structuredClone(args) });
    if (Object.hasOwn(commands, command)) return commands[command](args, state);
    if (reads && Object.hasOwn(reads, command)) return reads[command](args, state);
    // Window-management plumbing for the popup (the harness answers it,
    // callers assert on what was asked of the window).
    if (component === 'popup' && command.startsWith('plugin:window|')) return null;
    unexpected.push(command);
    throw new Error(`Unexpected mock IPC command: ${command}`);
  }, { shouldMockEvents: true });
  if (component === 'popup') {
    // getCurrentWindow() reads the current window/webview label; the mock
    // internals may not carry it — supply the popup's own label.
    const internals = dom.window.__TAURI_INTERNALS__;
    internals.metadata = {
      ...(internals.metadata ?? {}),
      currentWindow: { label: 'assistant-popup' },
      currentWebview: { label: 'assistant-popup', windowLabel: 'assistant-popup' },
    };
  }
  const { createRoot } = repoRequire('react-dom/client');
  const container = dom.window.document.getElementById('mount');
  const root = createRoot(container);
  let mounted = true;
  async function flush() {
    await act(async () => { await new Promise(r => setImmediate(r)); });
    await act(async () => { await new Promise(r => setImmediate(r)); });
  }
  async function unmount() {
    if (!mounted) return;
    await act(async () => root.unmount());
    await flush();
    mounted = false;
  }
  t.after(async () => {
    await unmount();
    assert.deepEqual(unexpected, [], 'every IPC command has an explicit test double');
    assert.equal(dom.window.__TAURI_INTERNALS__.callbacks.size, 0, 'Tauri listeners are cleaned up at unmount');
    clearMocks();
    dom.window.close();
    for (const [key, descriptor] of oldGlobals) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else delete globalThis[key];
    }
  });
  const element = React.createElement({ assistant: AssistantView, sidebar: Sidebar, popup: AssistantPopup }[component], component === 'sidebar' ? {
    currentView: 'chat',
    onNavigate: () => {},
    onLock: () => {},
    ...(props ?? {}),
  } : undefined);
  await act(async () => {
    root.render(element);
  });
  await flush();
  await flush();
  const q = selector => container.querySelector(selector);
  const qa = selector => [...container.querySelectorAll(selector)];
  const byTestId = name => q(`[data-testid="${name}"]`);
  const buttons = text => qa('button').filter(b => b.textContent.trim() === text || b.getAttribute('aria-label') === text);
  const button = text => {
    const found = buttons(text);
    assert.equal(found.length, 1, `exactly one button "${text}" (found ${found.length})`);
    return found[0];
  };
  async function click(el) {
    assert.ok(el, 'click target exists');
    await act(async () => el.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true })));
    await flush();
  }
  /** Set a controlled input/textarea/select value the way a user would. */
  async function type(el, value) {
    assert.ok(el, 'input exists');
    const proto = el.tagName === 'TEXTAREA' ? dom.window.HTMLTextAreaElement.prototype
      : el.tagName === 'SELECT' ? dom.window.HTMLSelectElement.prototype : dom.window.HTMLInputElement.prototype;
    await act(async () => {
      Object.getOwnPropertyDescriptor(proto, 'value').set.call(el, value);
      el.dispatchEvent(new dom.window.Event(el.tagName === 'SELECT' ? 'change' : 'input', { bubbles: true }));
    });
    await flush();
  }
  const byLabel = label => {
    const found = qa('input, textarea, select, button').filter(el => el.getAttribute('aria-label') === label);
    assert.equal(found.length, 1, `exactly one control labelled "${label}" (found ${found.length})`);
    return found[0];
  };
  async function wait(ms) {
    await act(async () => { await new Promise(r => setTimeout(r, ms)); });
    await flush();
  }
  return {
    dom, container, calls, unexpected, state, flush, unmount, click, type, byLabel, wait, q, qa, byTestId, buttons, button, arialabel: byLabel,
    text: () => container.textContent,
    ipc: command => calls.filter(c => c.command === command).map(c => c.args),
    commandsCalled: () => calls.map(c => c.command),
    windowCmds: () => calls.filter(c => c.command.startsWith('plugin:window|')).map(c => c.command),
    storage: key => dom.window.localStorage.getItem(key),
    emit: async (event, payload) => { await act(async () => emit(event, payload)); await flush(); await flush(); },
    listen: (event, handler) => listen(event, handler),
    listeners: () => dom.window.__TAURI_INTERNALS__.callbacks.size,
  };
}
