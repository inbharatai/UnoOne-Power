import assert from 'node:assert/strict';
import { test } from 'node:test';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import {
  act, mount, lib, learning, codingFixtures, frontendRoot, sha, ref, hit, statusFixture, listFixture, detailFixture,
  LIST_ITEMS, HOSTILE, METHOD, HEX32,
} from './knowledge-harness.mjs';

// Mounted production React with the official Tauri mockIPC double. These
// tests prove mounted frontend behaviour and the exact IPC arguments the
// views emit. They do NOT exercise native Tauri IPC, the Rust glue
// (knowledge_commands.rs), the K1/K2 adapter services, WebView2, Windows, a
// real vault, a real sandbox or a real file download.

const READS = ['knowledge_status', 'knowledge_list'];
const MUTATIONS = /^(knowledge_(initialize|rebuild_index|reject|revoke_approval|export|distill)|task_(propose_candidate|verify_candidate|approve_pattern|revoke_pattern))$/;
const mutations = ui => ui.calls.filter(c => MUTATIONS.test(c.command));
const hitById = (ui, id) => ui.q(`[data-kn="hit"][data-id="${id}"]`);
const { baseView, summary, H } = codingFixtures;
const TID = 'a3f09c4d5e6f7a8b9c0d1e2f3a4b5c6d';

const GRANTS = {
  effective_root: '/home/dev/notes',
  user_granted: '/home/dev/notes',
  default_root: '/home/dev/UnoOne',
  folders: [
    { root: '/home/dev/projects/weather-tools', granted_at_ms: 1790000000000, exists: true },
    { root: '/home/dev/gone', granted_at_ms: 1790000000001, exists: false },
  ],
};

test('mount reads only knowledge_status and the first list page; method label, provenance badges, untrusted snippets as text; one listener cleaned at unmount', async t => {
  const ui = await mount(t);
  assert.deepEqual(ui.commandsCalled(), READS, 'on mount the view calls only the two read commands');
  assert.deepEqual(ui.ipc('knowledge_status'), [{}]);
  assert.deepEqual(ui.ipc('knowledge_list'), [{ filter: { kinds: [], state: 'all', offset: 0, limit: 50 } }], 'filter struct under the `filter` parameter');
  assert.match(ui.kn('method').textContent, new RegExp(`Method: ${METHOD.replace(/[;]/g, '\\$&')} — deterministic extraction; no model and no network are used\\.`));
  assert.equal(ui.kn('initialized').textContent, 'Initialized');
  assert.equal(ui.kn('index-state').textContent, 'Index: fresh');
  assert.deepEqual(ui.qa('[data-kn="count-row"]').map(r => r.textContent), ['Evidence33', 'Candidate22', 'Verified pattern11', 'Approved procedure11', 'Invalidation00']);
  assert.equal(ui.kns('hit').length, LIST_ITEMS.length);

  const first = hitById(ui, 'cand-kelvin-offset');
  assert.equal(first.querySelector('[data-kn="badge-source"]').textContent, 'source local:3f2a9c1d0b7e6a55');
  assert.equal(first.querySelector('[data-kn="badge-version"]').textContent, `version ${sha('units-guide.md v1').slice(0, 12)}`);
  assert.equal(first.querySelector('[data-kn="badge-licence"]').textContent, 'licence CC-BY-4.0');
  assert.equal(first.querySelector('[data-kn="badge-privacy"]').textContent, 'privacy private');
  assert.equal(first.querySelector('[data-kn="badge-platform"]').textContent, 'platform linux, windows');
  assert.equal(first.querySelector('[data-kn="hit-mode"]').textContent, 'Historical — audit only');
  assert.equal(first.querySelector('[data-kn="badge-contradictory"]'), null);
  assert.equal(hitById(ui, 'cand-minutes-rounding').querySelector('[data-kn="badge-contradictory"]').textContent, 'Contradictory');
  const old = hitById(ui, 'cand-old-offset');
  assert.equal(old.querySelector('[data-kn="badge-invalidated"]').textContent, 'Invalidated');

  // Source text is untrusted data: shown verbatim, never parsed as markup.
  const hostile = hitById(ui, 'ev-units-guide').querySelector('[data-kn="hit-snippet"]');
  assert.match(hostile.textContent, /From the source \(untrusted text\): Use 273\.15 <img src=x onerror=/);
  assert.equal(ui.container.querySelector('img'), null, 'no element was created from source text');
  assert.equal(globalThis.__pwned, undefined);

  assert.equal(ui.listeners(), 1, 'exactly one Tauri listener (unoone:knowledge-updated) while mounted');
  await ui.wait(350);
  assert.deepEqual(ui.commandsCalled(), READS, 'nothing else runs on its own, even after waiting');
  await ui.unmount();
  assert.equal(ui.listeners(), 0, 'listener removed on unmount');
  assert.deepEqual(mutations(ui), []);
});

test('Learn center accurately describes source registration and opens the real advanced controls', async t => {
  const ui = await mount(t, { tab: 'learn' });
  assert.equal(ui.q('[data-testid="kn-learn-kpi-records"]').previousElementSibling.textContent, 'Catalog entries');
  assert.equal(ui.q('[data-testid="kn-learn-kpi-training-allowed"]').previousElementSibling.textContent, 'Sources allowed for training');
  assert.equal(ui.q('[data-testid="kn-learn-retrieval-status"]').textContent, '○ no sources connected');
  assert.doesNotMatch(ui.kn('learn-panel').textContent, /reading on every turn|auto-combined into one knowledge layer/i);
  assert.match(ui.kn('learn-panel').textContent, /active private Evidence can ground factual task answers.*only verified patterns or approved procedures inform task workflows.*Candidate records remain out of retrieval/i);
  assert.match(ui.q('[data-testid="kn-learn-flow-explainer"]').textContent, /does not import its files.*explicit.*active private Evidence.*verified patterns/i);
  assert.ok(ui.q('[data-testid="connect-folder-path"]').classList.contains('kn-input'), 'folder path field uses the app theme');
  assert.ok(ui.q('[data-testid="connect-folder-button"]').classList.contains('btn-secondary'), 'connect action uses the app button system');

  const actualTools = ui.q('[data-testid="kn-advanced"]');
  assert.equal(actualTools.open, false, 'the advanced area starts collapsed');
  await ui.click(ui.q('[data-testid="kn-open-advanced"]'));
  assert.equal(actualTools.open, true, 'the Learn shortcut opens the actual advanced section');
  assert.equal(ui.q('#kn-tab-explorer').getAttribute('aria-selected'), 'true');
  assert.ok(ui.q('#kn-panel-explorer'), 'the first usable advanced tool is displayed');
});

test('Learn center has a direct Skills entry that opens and scrolls to the existing skill workspace', async t => {
  const ui = await mount(t, { tab: 'learn', commands: SOURCE_ANSWERS([]) });
  assert.match(ui.q('[data-testid="kn-learn-skills-info"]').textContent, /create and revise.*imported skill guidance/i);
  await ui.click(ui.q('[data-testid="kn-open-skills"]'));
  assert.equal(ui.q('[data-testid="kn-advanced"]').open, true, 'the Skills shortcut opens the existing Knowledge tools');
  assert.equal(ui.q('#kn-tab-sources').getAttribute('aria-selected'), 'true', 'the current Skills workspace remains in its existing Sources surface');
  assert.ok(ui.kn('skill-add'), 'procedure editor is present');
  assert.ok(ui.kn('skill-catalog'), 'imported candidate catalog is present');
});

test('multi-connect keeps same-named folders distinct, reuses the full-path source, and preserves its permissions', async t => {
  const firstPath = String.raw`C:\Users\alexa\Desktop\Alpha\notes`;
  const secondPath = String.raw`C:\Users\alexa\Desktop\Beta\notes`;
  const existingPath = String.raw`C:\Users\alexa\Desktop\UNOONE\STAGING\teach-2026-11-09`;
  const existing = SRC({
    source_id: 'existing-teach-notes', label: 'Teach notes', root: existingPath,
    workspace: 'company', include_in_retrieval: false, training_eligible: true,
  });
  const upserts = [];
  const ui = await mount(t, {
    tab: 'learn',
    commands: {
      learning_source_list: () => ({ sources: [existing] }),
      learning_source_upsert: args => { upserts.push(structuredClone(args)); return { saved: true }; },
    },
  });
  await ui.type(ui.q('#kn-learn-multi-input'), `${firstPath}\n${secondPath}\n${existingPath}\n${firstPath.toLowerCase()}\\`);
  await ui.click(ui.q('[data-testid="kn-learn-multi-go"]'));
  assert.equal(upserts.length, 3, 'duplicate path spellings collapse to one source');
  assert.equal(upserts[0].sourceId, learning.learningFolderSourceId(firstPath));
  assert.equal(upserts[1].sourceId, learning.learningFolderSourceId(secondPath));
  assert.notEqual(upserts[0].sourceId, upserts[1].sourceId, 'same leaf names under different parents do not overwrite each other');
  assert.equal(upserts[2].sourceId, 'existing-teach-notes', 'the source id for an already registered path is retained');
  assert.equal(upserts[2].workspace, 'company');
  assert.equal(upserts[2].includeInRetrieval, false);
  assert.equal(upserts[2].trainingEligible, undefined, 'source re-registration never changes training consent');
  assert.match(ui.q('[data-testid="kn-learn-retrieval-status"]').textContent, /connected · retrieval is task-scoped/);
});

test('single-folder Connect reuses the existing path identity and preserves retrieval/workspace/training gates', async t => {
  const root = String.raw`C:\Users\alexa\Desktop\UNOONE\STAGING\teach-2026-11-09`;
  const existing = SRC({
    source_id: 'desktop-teach-notes', root, workspace: 'company',
    include_in_retrieval: false, training_eligible: true,
  });
  const upserts = [];
  const ui = await mount(t, {
    tab: 'learn',
    commands: {
      learning_source_list: () => ({ sources: [existing] }),
      learning_source_upsert: args => { upserts.push(structuredClone(args)); return { saved: true }; },
    },
  });
  await ui.type(ui.q('[data-testid="connect-folder-path"]'), String.raw`c:/users/alexa/desktop/unoone/staging/teach-2026-11-09/`);
  await ui.click(ui.q('[data-testid="connect-folder-button"]'));
  assert.deepEqual(upserts, [{
    sourceId: 'desktop-teach-notes',
    label: 'teach-2026-11-09',
    root: String.raw`c:/users/alexa/desktop/unoone/staging/teach-2026-11-09/`,
    workspace: 'company',
    includeInRetrieval: false,
  }]);
  assert.equal(ui.q('[data-testid="connect-folder-status"]').textContent, 'Connected "teach-2026-11-09" as a source. Folder contents were not imported, and no training run started.');
});

test('folder connection reports partial success if the separate training permission write fails', async t => {
  const upserts = [];
  const ui = await mount(t, {
    tab: 'learn',
    commands: {
      learning_source_list: () => ({ sources: [] }),
      learning_source_upsert: args => { upserts.push(structuredClone(args)); return { saved: true }; },
      learning_source_authorize_training: () => { throw new Error('consent write unavailable'); },
    },
  });
  await ui.type(ui.q('[data-testid="connect-folder-path"]'), String.raw`C:\Users\alexa\Desktop\New Notes`);
  await ui.click(ui.q('input[type="checkbox"]'));
  await ui.click(ui.q('[data-testid="connect-folder-button"]'));
  assert.equal(upserts.length, 1, 'source registration completed before training permission failed');
  assert.match(ui.q('[data-testid="connect-folder-status"]').textContent, /Connected .* but the follow-up training permission was not saved/);
  assert.match(ui.q('[data-testid="connect-folder-error"]').textContent, /consent write unavailable/);
  assert.deepEqual(ui.ipc('learning_source_authorize_training'), [{ sourceId: upserts[0].sourceId, authorize: true, consentSentence: learning.TRAINING_CONSENT_SENTENCE }]);
});

test('Knowledge status hides the known-limits disclosure when every residual is blank', async t => {
  const ui = await mount(t, { status: statusFixture({ residuals: ['', '  ', '\n'] }) });
  assert.equal([...ui.qa('summary')].some(summary => summary.textContent.includes('Known limits of the knowledge store')), false);
  assert.equal([...ui.qa('.ct-list li')].some(item => item.textContent.trim() === ''), false);
});

test('uninitialized store: only the status read on mount; Initialize is a click that sends UiInitEvent with a fresh 128-bit ui_event_id', async t => {
  const empty = statusFixture({ initialized: false, index: 'missing', catalog_entries: 0, counts: {}, active_counts: {} });
  const ui = await mount(t, {
    status: empty,
    commands: { knowledge_initialize: (_a, s) => { s.status = statusFixture({ catalog_entries: 0 }); return s.status; } },
  });
  assert.deepEqual(ui.commandsCalled(), ['knowledge_status'], 'no list before the store exists');
  assert.equal(ui.kn('initialized').textContent, 'Not initialized');
  assert.match(ui.kn('init-banner').textContent, /not initialized in this vault.*imports nothing/);
  assert.equal(ui.button('Search').disabled, true);
  assert.equal(ui.button('List records').disabled, true);
  assert.deepEqual(ui.ipc('knowledge_initialize'), [], 'never initialized without a click');
  await ui.click(ui.button('Initialize knowledge store'));
  const sent = ui.ipc('knowledge_initialize');
  assert.equal(sent.length, 1);
  assert.deepEqual(Object.keys(sent[0]), ['event']);
  assert.deepEqual(Object.keys(sent[0].event), ['ui_event_id']);
  assert.match(sent[0].event.ui_event_id, HEX32);
  assert.equal(ui.kn('initialized').textContent, 'Initialized');
  assert.equal(ui.kn('init-banner'), null);
});

test('Explorer search: historical audit mode by default with an honest note; current mode needs a complete exact file identity; exact KnowledgeQuery shapes', async t => {
  const searchView = {
    hits: [hit('vp-kelvin-offset', 'verified_pattern')],
    normalization: { algorithm: 'nfkc-lower-v1', terms: ['kelvin', 'offset'], declared_aliases_used: [] },
    index: 'fresh',
    note: 'lexical postings, not semantic; historical results are audit-only',
  };
  const ui = await mount(t, { commands: { knowledge_search: ({ query }) => ({ ...searchView, hits: searchView.hits.map(h => ({ ...h, mode: query.mode })) }) } });
  assert.match(ui.kn('mode-note').textContent, /Without it the Explorer searches in historical audit mode: results may be stale,\s+revoked or contradictory and are shown for audit only\. Matching is lexical, not semantic\./);
  const mode = ui.byLabel('Recall mode');
  assert.equal(mode.value, 'historical');
  assert.equal(mode.querySelector('option[value="current"]').disabled, true, 'current mode unavailable without an identity');
  assert.equal(ui.button('Search').disabled, true, 'empty search is not sent');

  await ui.type(ui.byLabel('Knowledge search text'), '  kelvin offset ');
  await ui.click(ui.byLabel('Filter Verified'));
  await ui.click(ui.byLabel('Filter Approved'));
  await ui.click(ui.button('Search'));
  assert.deepEqual(ui.ipc('knowledge_search'), [{ query: {
    text: 'kelvin offset', mode: 'historical', platform: 'linux', trusted_source: null,
    kinds: ['verified_pattern', 'approved_procedure'], limit: 16,
  } }], 'KnowledgeQuery under the `query` parameter, serde snake_case fields');
  assert.equal(ui.kn('search-note').textContent, searchView.note);
  assert.equal(ui.kn('normalization').textContent, 'Normalization: nfkc-lower-v1 · terms kelvin, offset');
  assert.equal(ui.kn('historical-label').textContent, 'Historical audit results — not current guidance.');
  assert.equal(ui.kn('hit-mode').textContent, 'Historical — audit only');

  // Forcing "current" without an identity still searches historically.
  await ui.type(mode, 'current');
  assert.equal(ui.byLabel('Recall mode').value, 'historical');
  await ui.click(ui.button('Search'));
  assert.equal(ui.ipc('knowledge_search')[1].query.mode, 'historical');
  assert.equal(ui.ipc('knowledge_search')[1].query.trusted_source, null);

  // A partial identity is not enough; a complete one enables current mode.
  await ui.type(ui.byLabel('Trusted source id'), 'repo:weather-tools');
  await ui.type(ui.byLabel('Trusted source version'), 'inbharat.pai.selection.v1');
  await ui.type(ui.byLabel('Trusted source commit'), sha('manifest'));
  assert.equal(ui.byLabel('Recall mode').querySelector('option[value="current"]').disabled, true);
  await ui.type(ui.byLabel('Trusted file digest'), ` ${sha('temperature.py')} `);
  assert.equal(ui.byLabel('Recall mode').querySelector('option[value="current"]').disabled, false);
  await ui.type(ui.byLabel('Recall mode'), 'current');
  await ui.type(ui.byLabel('Platform'), 'windows');
  await ui.click(ui.button('Search'));
  assert.deepEqual(ui.ipc('knowledge_search')[2], { query: {
    text: 'kelvin offset', mode: 'current', platform: 'windows',
    trusted_source: { source_id: 'repo:weather-tools', source_version: 'inbharat.pai.selection.v1', source_commit: sha('manifest'), file_digest: sha('temperature.py') },
    kinds: ['verified_pattern', 'approved_procedure'], limit: 16,
  } });
  assert.equal(ui.kn('historical-label'), null);
  assert.equal(ui.kn('hit-mode').textContent, 'Current — exact file identity');
  assert.deepEqual(mutations(ui), []);
});

test('Explorer list: kind filters and list state reach KnowledgeListFilter; pagination sends the next offset', async t => {
  const ui = await mount(t, { list: listFixture(LIST_ITEMS, { total: 120 }) });
  await ui.click(ui.byLabel('Filter Invalidated'));
  await ui.click(ui.byLabel('Filter Candidate'));
  await ui.type(ui.byLabel('List state filter'), 'invalidated');
  await ui.click(ui.button('List records'));
  assert.deepEqual(ui.ipc('knowledge_list')[1], { filter: { kinds: ['candidate', 'invalidation'], state: 'invalidated', offset: 0, limit: 50 } }, 'kinds in display order');
  assert.equal(ui.button('Previous page').disabled, true);
  await ui.click(ui.button('Next page'));
  assert.deepEqual(ui.ipc('knowledge_list')[2], { filter: { kinds: ['candidate', 'invalidation'], state: 'invalidated', offset: 50, limit: 50 } });
  assert.deepEqual(mutations(ui), []);
});

test('Detail: body, citations, history, incoming/outgoing edges; only server allowed_actions; Reject needs a reason and a confirm that sends the displayed ref', async t => {
  const cand = detailFixture('candidate', { allowed_actions: ['reject'] });
  const rejected = {
    ...cand, active: false, invalidated: true, allowed_actions: [],
    edges: [...cand.edges, { relation: 'invalidated_by', target: ref('inv-new', 'invalidation'), direction: 'incoming' }],
  };
  const ui = await mount(t, {
    commands: {
      knowledge_detail: ({ logicalId, revision }) => ({ ...cand, history: cand.history, reference: revision === 1 ? cand.history[0] : cand.reference, _asked: logicalId }),
      knowledge_reject: () => rejected,
    },
  });
  await ui.click(ui.button('Open detail of Candidate cand-kelvin-offset r1'));
  assert.deepEqual(ui.ipc('knowledge_detail'), [{ logicalId: 'cand-kelvin-offset', revision: 1 }], 'camelCase logicalId, Option<u32> revision');
  assert.equal(ui.q('#kn-tab-detail').getAttribute('aria-selected'), 'true');
  // Re-open the head revision from the history row.
  await ui.click(ui.button('Open revision 2 of candidate-kelvin-offset'));
  assert.deepEqual(ui.ipc('knowledge_detail')[1], { logicalId: 'candidate-kelvin-offset', revision: 2 });
  assert.equal(ui.kn('statement').textContent, 'Kelvin: add 273.15 to a Celsius value.');
  assert.deepEqual(ui.qa('[data-kn="citations"] button').map(b => b.textContent), ['Evidence ev-units-guide r1']);
  assert.deepEqual(ui.qa('[data-kn="history"] button').map(b => [b.textContent, b.getAttribute('aria-pressed')]), [['r1', 'false'], ['r2', 'true']]);
  assert.deepEqual(ui.qa('[data-kn="edge"]').map(r => [r.dataset.direction, r.children[1].textContent, r.children[2].textContent]), [
    ['outgoing', 'supporting', 'Evidence ev-units-guide r1'],
    ['incoming', 'invalidated by', 'Invalidation inv-old-offset r1'],
  ]);
  // Exactly the server's actions.
  assert.equal(ui.buttons('Reject…').length, 1);
  assert.equal(ui.buttons('Revoke approval…').length, 0);
  assert.equal(ui.buttons('Add to export').length, 0);

  await ui.click(ui.button('Reject…'));
  const dialog = ui.kn('reject-dialog');
  assert.equal(dialog.getAttribute('aria-modal'), 'true');
  assert.equal(ui.kn('reject-ref').textContent, 'Candidate candidate-kelvin-offset r2');
  assert.equal(ui.kn('reject-digest').textContent, cand.reference.content_digest);
  assert.equal(ui.button('Confirm reject').disabled, true, 'a reason is required');
  await ui.click(ui.button('Confirm reject'));
  assert.deepEqual(ui.ipc('knowledge_reject'), []);
  // Escape closes without rejecting.
  await ui.type(ui.byLabel('Reject reason'), 'x');
  await act(async () => dialog.dispatchEvent(new ui.dom.window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
  await ui.flush();
  assert.equal(ui.kn('reject-dialog'), null);
  assert.deepEqual(ui.ipc('knowledge_reject'), []);

  await ui.click(ui.button('Reject…'));
  await ui.type(ui.byLabel('Reject reason'), '  Superseded by the 273.15 guide  ');
  assert.deepEqual(ui.ipc('knowledge_reject'), [], 'typing never rejects');
  await ui.click(ui.button('Confirm reject'));
  const sent = ui.ipc('knowledge_reject');
  assert.equal(sent.length, 1);
  assert.deepEqual(sent[0].event.target, cand.reference, 'the displayed reference is sent');
  assert.equal(sent[0].event.reason, 'Superseded by the 273.15 guide');
  assert.match(sent[0].event.ui_event_id, HEX32);
  assert.deepEqual(Object.keys(sent[0].event).sort(), ['reason', 'target', 'ui_event_id']);
  assert.equal(ui.kn('reject-dialog'), null);
  assert.equal(ui.kn('badge-invalidated').textContent, 'Invalidated');
  assert.equal(ui.buttons('Reject…').length, 0, 'the refreshed server actions no longer offer reject');
  assert.match(ui.text(), /An Invalidation record was appended\. The rejected record stays readable for audit\./);
  assert.equal(ui.ipc('knowledge_status').length, 2, 'status re-read after the change');
});

test('Detail of an approved procedure: verification summary with real exit codes; Revoke confirm sends the displayed approval; Add to export only because the server allows it', async t => {
  const approved = detailFixture('approved_procedure', {
    allowed_actions: ['revoke_approval', 'export'],
    verification: {
      checks: [
        { reference: ref('chk-b', 'evidence'), case: 'kelvin-positive', role: 'baseline', status: 1, termination: 'completed', passed: true },
        { reference: ref('chk-f', 'evidence'), case: 'kelvin-positive', role: 'fixed', status: 0, termination: 'completed', passed: true },
        { reference: ref('chk-t', 'evidence'), case: 'minutes-regression', role: 'fixed', status: null, termination: 'output_limit', passed: false },
      ],
      repetitions: 2, approved: true, approval: ref('ui-approval-kelvin', 'evidence'),
    },
  });
  const ui = await mount(t, {
    list: listFixture([hit('ap-kelvin-offset', 'approved_procedure')]),
    commands: {
      knowledge_detail: () => approved,
      knowledge_revoke_approval: () => ({ ...approved, active: false, invalidated: true, allowed_actions: [], verification: { ...approved.verification, approved: false } }),
    },
  });
  await ui.click(ui.button('Open detail of Approved procedure ap-kelvin-offset r1'));
  assert.deepEqual(ui.qa('[data-kn="check-exit"]').map(c => c.textContent), ['exit 1', 'exit 0', 'no exit code (output limit)'], 'real exit codes, never inferred');
  assert.equal(ui.kn('verification-approved').textContent, 'Approved for reuse by you');
  assert.match(ui.kn('verification').textContent, /Repetitions: 2/);

  await ui.click(ui.button('Add to export'));
  assert.equal(ui.q('#kn-tab-export').getAttribute('aria-selected'), 'true');
  assert.deepEqual(ui.ipc('knowledge_list')[1], { filter: { kinds: ['verified_pattern', 'approved_procedure'], state: 'active', offset: 0, limit: 100 } });
  const box = ui.byLabel('Select Approved procedure approved_procedure-kelvin-offset r2 for export');
  assert.equal(box.checked, true, 'the added record is pre-selected');

  await ui.click(ui.button('Detail'));
  await ui.click(ui.button('Revoke approval…'));
  assert.equal(ui.kn('revoke-ref').textContent, 'Approved procedure approved_procedure-kelvin-offset r2');
  assert.deepEqual(ui.ipc('knowledge_revoke_approval'), []);
  await ui.click(ui.button('Confirm revoke'));
  const sent = ui.ipc('knowledge_revoke_approval');
  assert.equal(sent.length, 1);
  assert.deepEqual(sent[0].event.approved, approved.reference);
  assert.match(sent[0].event.ui_event_id, HEX32);
  assert.deepEqual(Object.keys(sent[0].event).sort(), ['approved', 'ui_event_id']);
  assert.equal(ui.kn('verification-approved').textContent, 'Not approved for reuse');
  assert.equal(ui.buttons('Revoke approval…').length, 0);
});

test('Distiller: method always labelled; pasted text + local file from a granted folder; budget bounds; Preview shows sources + request hash; Run confirm sends the shown hash; exclusions, citations and heuristic contradictions shown; explicit index rebuild', async t => {
  const report = {
    run_id: sha('run-1').slice(0, 32),
    method: METHOD,
    evidence: [ref('ev-units-guide', 'evidence')],
    candidates: [{
      reference: ref('cand-kelvin', 'candidate'),
      statement: 'Kelvin: Add 273.15 to a Celsius value.',
      citation: { evidence: ref('ev-units-guide', 'evidence'), start: 10, end: 52, excerpt: HOSTILE },
    }],
    excluded: [
      { label: 'heldout-suite/check.md', reason: 'held_out_name' },
      { label: 'eval-copy', reason: 'held_out_hash' },
      { label: 'units-guide (2)', reason: 'duplicate' },
      { label: 'docs/units.md', reason: 'unreadable' },
    ],
    possible_contradictions: [{ candidate: ref('cand-kelvin', 'candidate'), existing: ref('cand-old-offset', 'candidate'), rule: 'negation-or-number-v1' }],
    budget_exhausted: true,
    elapsed_ms: 41,
    summary: ref('obs-run-1', 'evidence'),
  };
  const ui = await mount(t, {
    commands: {
      get_agent_workspace_info: () => GRANTS,
      knowledge_distill_runs: () => [],
      knowledge_distill_preview: ({ request }) => ({ request_sha256: sha(JSON.stringify(request)) }),
      knowledge_distill: (_a, s) => { s.status = statusFixture({ index: 'stale' }); return report; },
      knowledge_rebuild_index: (_a, s) => { s.status = statusFixture(); return s.status; },
    },
  });
  await ui.click(ui.button('Distiller'));
  assert.deepEqual(ui.commandsCalled().slice(READS.length), ['get_agent_workspace_info', 'knowledge_distill_runs'], 'tab open reads grants and past runs only');
  assert.match(ui.kn('distill-method').textContent, /Method: extractive-headings-docstrings-v1; deterministic; no model; no network\. Deterministic extraction/);
  assert.match(ui.kn('distill-method').textContent, /creates Evidence and Candidate records only;\s+nothing is verified or approved by it/);
  assert.match(ui.kn('distill-problems').textContent, /Add at least one source\./);
  assert.equal(ui.button('Preview').disabled, true);

  const text = '# Units\n\n## Kelvin\nAdd 273.15 to a Celsius value to get Kelvin.\n';
  await ui.type(ui.byLabel('Pasted source label'), 'units-guide');
  await ui.type(ui.byLabel('Pasted source text'), text);
  await ui.click(ui.button('Add pasted text'));
  const folder = ui.byLabel('Granted folder');
  assert.deepEqual([...folder.options].map(o => o.value), ['/home/dev/notes', '/home/dev/projects/weather-tools'], 'only existing granted folders');
  await ui.type(folder, '/home/dev/projects/weather-tools');
  await ui.type(ui.byLabel('Relative file path'), ' docs/units.md ');
  await ui.click(ui.button('Add local file'));
  assert.deepEqual(ui.qa('[data-kn="source"]').map(s => s.dataset.sourceKind), ['pasted_text', 'local_file']);

  await ui.type(ui.byLabel('Max candidates'), '65');
  assert.match(ui.kn('distill-problems').textContent, /Candidate budget must be 1–64\./);
  assert.equal(ui.button('Preview').disabled, true);
  await ui.type(ui.byLabel('Max candidates'), '16');
  await ui.type(ui.byLabel('Licence'), 'CC-BY-4.0');
  await ui.type(ui.byLabel('Topics'), 'weather, units');
  assert.equal(ui.kn('distill-problems'), null);
  assert.equal(ui.kn('distill-run').disabled, true, 'Run needs a preview first');

  await ui.click(ui.button('Preview'));
  const expected = {
    sources: [
      { kind: 'pasted_text', label: 'units-guide', text },
      { kind: 'local_file', root: '/home/dev/projects/weather-tools', path: 'docs/units.md' },
    ],
    budget: { max_total_bytes: 262144, max_candidates: 16, deadline_ms: 10000 },
    platform: 'linux',
    license: 'CC-BY-4.0',
    topics: ['weather', 'units'],
  };
  assert.deepEqual(ui.ipc('knowledge_distill_preview'), [{ request: expected }], 'DistillRequest under `request`, tagged sources');
  const shownHash = ui.kn('distill-hash').textContent;
  assert.equal(shownHash, sha(JSON.stringify(expected)));
  assert.match(ui.kn('distill-plan').textContent, /Pasted text "units-guide".*Local file docs\/units\.md in \/home\/dev\/projects\/weather-tools/);

  // Editing after the preview invalidates it until the request is the same again.
  await ui.type(ui.byLabel('Topics'), 'weather');
  assert.ok(ui.kn('distill-preview-stale'));
  assert.equal(ui.kn('distill-run').disabled, true);
  await ui.type(ui.byLabel('Topics'), 'weather, units');
  assert.equal(ui.kn('distill-preview-stale'), null);

  assert.deepEqual(ui.ipc('knowledge_distill'), [], 'never distilled without the confirm click');
  await ui.click(ui.kn('distill-run'));
  assert.equal(ui.kn('distill-confirm-hash').textContent, shownHash);
  assert.deepEqual(ui.ipc('knowledge_distill'), []);
  await ui.click(ui.button('Confirm run'));
  const sent = ui.ipc('knowledge_distill');
  assert.equal(sent.length, 1);
  assert.deepEqual(sent[0].request, expected);
  assert.equal(sent[0].event.request_sha256, shownHash, 'the displayed request hash is sent');
  assert.match(sent[0].event.ui_event_id, HEX32);
  assert.deepEqual(Object.keys(sent[0]).sort(), ['event', 'request']);

  assert.equal(ui.kn('report-method').textContent, `Method: ${METHOD}`);
  assert.equal(ui.kn('budget-exhausted').textContent, 'Budget exhausted — the run stopped early');
  assert.equal(ui.kn('candidate-statement').textContent, 'Kelvin: Add 273.15 to a Celsius value.');
  assert.match(ui.kn('citation').textContent, /Cites Evidence ev-units-guide r1 bytes 10–52:/);
  assert.equal(ui.kn('citation-excerpt').textContent, HOSTILE, 'excerpt shown verbatim as text');
  assert.equal(ui.container.querySelector('img'), null);
  assert.deepEqual(ui.qa('[data-kn="excluded-item"]').map(li => [li.dataset.reason, li.textContent]), [
    ['held_out_name', 'heldout-suite/check.md — held-out / evaluation material (path name rule)'],
    ['held_out_hash', 'eval-copy — held-out / evaluation material (content hash on the exclusion list)'],
    ['duplicate', 'units-guide (2) — duplicate of another source'],
    ['unreadable', 'docs/units.md — unreadable (missing, inaccessible, or not a capturable file)'],
  ]);
  assert.match(ui.kn('contradictions').textContent, /Possible contradictions \(heuristic\)/);
  assert.match(ui.kn('contradiction').textContent, /heuristic rule negation-or-number-v1; a Contradicting link was added and nothing was invalidated\./);

  // The index is stale after the run; rebuilding is explicit.
  assert.equal(ui.kn('index-state').textContent, 'Index: stale — rebuild to search new records');
  assert.match(ui.kn('index-banner').textContent, /Search never rebuilds it on its own\./);
  assert.deepEqual(ui.ipc('knowledge_rebuild_index'), []);
  await ui.click(ui.button('Rebuild index'));
  assert.deepEqual(ui.ipc('knowledge_rebuild_index'), [{}]);
  assert.equal(ui.kn('index-banner'), null);
  assert.equal(ui.ipc('knowledge_distill').length, 1);
});

test('Export: training export disabled; only verified/approved kinds offered; preview shows refusals; private content needs acknowledgement; consent confirm sends the previewed request and hash; result offered as a download', async t => {
  const vp = hit('vp-kelvin-offset', 'verified_pattern');
  const ap = hit('ap-minutes', 'approved_procedure', { contradictory: true, title: 'Round minutes' });
  const ev = hit('ev-units-guide', 'evidence');
  const preview = {
    request_sha256: sha('export-request'),
    items: [{ reference: vp.reference, kind: 'verified_pattern', title: vp.title, licence: 'CC-BY-4.0' }],
    refused: [[ap.reference, 'contradictory: not exportable']],
    contains_private_content: true,
    training_export: 'disabled: separate consent and licence review required',
  };
  const exported = { schema: 'inbharat.pai.knowledge-export.v1', json: '{"schema":"inbharat.pai.knowledge-export.v1","items":[1]}', sha256: sha('bundle'), items: 1 };
  const ui = await mount(t, {
    list: listFixture([vp, ap, ev]),
    commands: { knowledge_export_preview: () => preview, knowledge_export: () => exported },
  });
  await ui.click(ui.button('Export'));
  assert.equal(ui.kn('training-export').textContent, 'Training export: disabled — separate consent and licence review required.');
  assert.deepEqual(ui.qa('[data-kn="export-choice"]').map(l => l.textContent), [
    `Verified pattern — ${vp.title}`,
    'Approved procedure — Round minutes (contradictory)',
  ], 'evidence is never offered for export');
  assert.equal(ui.button('Preview export').disabled, true, 'nothing selected');
  await ui.click(ui.byLabel(`Select Verified pattern vp-kelvin-offset r1 for export`));
  await ui.click(ui.byLabel(`Select Approved procedure ap-minutes r1 for export`));
  await ui.click(ui.byLabel('Include evidence content'));
  await ui.click(ui.button('Preview export'));
  const request = { references: [vp.reference, ap.reference], include_evidence_content: true };
  assert.deepEqual(ui.ipc('knowledge_export_preview'), [{ request }], 'ExportRequest under `request`');
  assert.deepEqual(ui.qa('[data-kn="export-refused-item"]').map(li => li.textContent), ['Approved procedure ap-minutes r1 — contradictory: not exportable']);
  assert.equal(ui.kn('export-hash').textContent, preview.request_sha256);
  assert.equal(ui.kn('export-training').textContent, 'Training export (server): disabled: separate consent and licence review required');
  assert.equal(ui.kn('export-open').disabled, true, 'private content needs the acknowledgement');
  await ui.click(ui.kn('export-open'));
  assert.equal(ui.kn('export-dialog'), null);
  await ui.click(ui.byLabel('Acknowledge private content'));
  assert.equal(ui.kn('export-open').disabled, false);

  // A changed selection invalidates the preview.
  await ui.click(ui.byLabel(`Select Approved procedure ap-minutes r1 for export`));
  assert.ok(ui.kn('export-preview-stale'));
  assert.equal(ui.kn('export-open').disabled, true);
  await ui.click(ui.byLabel(`Select Approved procedure ap-minutes r1 for export`));
  assert.equal(ui.kn('export-open').disabled, false);

  assert.deepEqual(ui.ipc('knowledge_export'), [], 'never exported without the consent confirm');
  await ui.click(ui.kn('export-open'));
  assert.equal(ui.kn('export-confirm-hash').textContent, preview.request_sha256);
  await ui.click(ui.button('Confirm export'));
  const sent = ui.ipc('knowledge_export');
  assert.equal(sent.length, 1);
  assert.deepEqual(sent[0], { event: { request, request_sha256: preview.request_sha256, ui_event_id: sent[0].event.ui_event_id, acknowledged_private: true } });
  assert.match(sent[0].event.ui_event_id, HEX32);
  const link = ui.kn('export-download');
  assert.equal(link.getAttribute('download'), `unoone-knowledge-export-${exported.sha256.slice(0, 12)}.json`);
  const href = link.getAttribute('href');
  assert.ok(href.startsWith('data:application/json;charset=utf-8,'));
  assert.equal(decodeURIComponent(href.slice('data:application/json;charset=utf-8,'.length)), exported.json);
  assert.equal(ui.kn('export-sha').textContent, exported.sha256);
});

test('Export without private content: acknowledgement not required and sent as false', async t => {
  const vp = hit('vp-kelvin-offset', 'verified_pattern');
  const preview = {
    request_sha256: sha('export-2'), items: [{ reference: vp.reference, kind: 'verified_pattern', title: vp.title, licence: 'unknown' }],
    refused: [], contains_private_content: false, training_export: 'disabled: separate consent and licence review required',
  };
  const ui = await mount(t, {
    list: listFixture([vp]),
    commands: { knowledge_export_preview: () => preview, knowledge_export: () => ({ schema: 's', json: '{}', sha256: sha('b2'), items: 1 }) },
  });
  await ui.click(ui.button('Export'));
  await ui.click(ui.byLabel('Select Verified pattern vp-kelvin-offset r1 for export'));
  await ui.click(ui.button('Preview export'));
  assert.equal(ui.kn('export-ack'), null);
  await ui.click(ui.kn('export-open'));
  await ui.click(ui.button('Confirm export'));
  assert.equal(ui.ipc('knowledge_export')[0].event.acknowledged_private, false);
  assert.equal(ui.ipc('knowledge_export')[0].event.request.include_evidence_content, false);
});

// ------------------------------------------------------------------ Learning panel

const passingView = (over = {}) => baseView({
  task_id: TID,
  view_seq: 21,
  diff: [
    summary('temperature.py', { base: H.tempBase, next: H.tempNew, decision: { kind: 'accepted' } }),
    summary('duration.py', { base: H.durBase, next: H.durNew, decision: { kind: 'accepted' } }),
  ],
  outcome: {
    ...baseView().outcome,
    build_status: { passed: { gate: 'gate-0002' } },
    test_status: { passed: { gate: 'gate-0002' } },
    goal_status: 'checks_passed_pending_review',
    review_status: { decided: { accepted: 2, rejected: 0 } },
  },
  ...over,
});





test('MemoryExplorer: the search box is live — debounced typing issues search_memories with the typed query; empty means wildcard', async t => {
  const memories = [{ id: 'm1', memory_type: 'Knowledge', title: 'Kelvin offset', preview: 'Add 273.15', relevance: 1, created_at: '2026-10-01T00:00:00Z' }];
  const ui = await mount(t, { component: 'memory', memories });
  await ui.click(ui.button('Vault search'));
  assert.deepEqual(ui.commandsCalled(), ['recall_chat_memory', 'detect_vault', 'search_memories']);
  const base = { memory_types: [], limit: 50, min_relevance: 0 };
  assert.deepEqual(ui.ipc('search_memories'), [{ query: { query: '*', ...base }, vaultRoot: '/media/pocket/UNOONE' }]);
  assert.equal(ui.qa('.memory-card').length, 1, 'existing card look preserved');
  assert.equal(ui.q('.memory-card-title').textContent, 'Kelvin offset');

  const input = ui.byLabel('Search memories');
  await ui.type(input, 'k');
  await ui.type(input, 'ke');
  await ui.type(input, '  kelvin offset ');
  assert.equal(ui.ipc('search_memories').length, 1, 'nothing is sent while typing');
  await ui.wait(400);
  assert.deepEqual(ui.ipc('search_memories').slice(1), [{ query: { query: 'kelvin offset', ...base }, vaultRoot: '/media/pocket/UNOONE' }], 'one debounced search with the typed (trimmed) query');
  assert.equal(ui.ipc('detect_vault').length, 2);

  await ui.type(input, '');
  await ui.wait(400);
  assert.deepEqual(ui.ipc('search_memories').at(-1), { query: { query: '*', ...base }, vaultRoot: '/media/pocket/UNOONE' }, 'clearing the box returns to the wildcard view');
  assert.equal(ui.ipc('search_memories').length, 3);
});

test('MemoryExplorer: a slow older search never overwrites the newer result', async t => {
  let release;
  const slow = new Promise(r => { release = r; });
  let n = 0;
  const ui = await mount(t, {
    component: 'memory',
    commands: {
      search_memories: ({ query }) => {
        n += 1;
        if (query.query === 'kel') return slow.then(() => [{ id: 'old', memory_type: 'Note', title: 'old result', preview: '', relevance: 1, created_at: '' }]);
        return [{ id: `r${n}`, memory_type: 'Note', title: `result for ${query.query}`, preview: '', relevance: 1, created_at: '' }];
      },
    },
  });
  await ui.click(ui.button('Vault search'));
  const input = ui.byLabel('Search memories');
  await ui.type(input, 'kel');
  await ui.wait(350);
  await ui.type(input, 'kelvin');
  await ui.wait(350);
  assert.equal(ui.q('.memory-card-title').textContent, 'result for kelvin');
  release();
  await ui.flush();
  await ui.flush();
  assert.equal(ui.q('.memory-card-title').textContent, 'result for kelvin', 'the late older answer is discarded');
});

// ------------------------------------------------------------------ navigation, plumbing, a11y

test('navigation: the Sidebar offers "Knowledge" and App renders KnowledgeView for it; Coding Task stays removed (owner 2026-11-23)', async t => {
  const navigated = [];
  const ui = await mount(t, { component: 'sidebar', props: { currentView: 'chat', onNavigate: view => navigated.push(view), onLock: () => {} } });
  const labels = ui.qa('.nav-item').map(el => el.textContent.trim());
  assert.ok(!labels.includes('Coding Task'), 'the owner removed the Coding Task tab 2026-11-23');
  // Grouped navigation (threads, 2026-10-16): Knowledge now lives in the
  // collapsible "Data" group, Coding Task in "More" — adjacency was replaced
  // by both being present among the (collapsed-group) rows, which render
  // unconditionally even while their group is closed.
  assert.ok(labels.includes('Knowledge'));
  assert.ok(!labels.includes('Assistant'), 'Assistant is removed from the RC09 product surface');
  await ui.click(ui.qa('.nav-item').find(el => el.textContent.trim() === 'Knowledge'));
  assert.deepEqual(navigated, ['knowledge']);
  assert.deepEqual(ui.commandsCalled(), ['get_vault_status'],
    'the vault read plus the Assistant badge count (brief §2)');
  const app = readFileSync(join(frontendRoot, 'src/App.tsx'), 'utf8');
  assert.match(app, /const KnowledgeView = lazy\(\(\) => import\('\.\/components\/KnowledgeView'\)/,
    'Knowledge remains route-addressable and is loaded only when opened');
  assert.match(app, /case 'knowledge':\r?\n\s+return <KnowledgeView \/>;/);
  assert.match(app, /<Suspense fallback=/, 'lazy sections expose a loading state while their chunk loads');
  assert.doesNotMatch(app, /case 'coding':/, 'the removed tab never returns (owner 2026-11-23)');
});

test('IPC plumbing: the frozen §3.1 command names and event; the camelCase conversion matches src/lib/tauri.ts across line endings', () => {
  assert.deepEqual(Object.values(lib.KNOWLEDGE_COMMANDS), [
    'knowledge_status', 'knowledge_initialize', 'knowledge_rebuild_index', 'knowledge_search', 'knowledge_list',
    'knowledge_detail', 'knowledge_reject', 'knowledge_revoke_approval', 'knowledge_export_preview', 'knowledge_export',
    'knowledge_distill_preview', 'knowledge_distill', 'knowledge_distill_runs', 'task_relevant_patterns',
    'task_propose_candidate', 'task_verification_preview', 'task_verify_candidate', 'task_approve_pattern', 'task_revoke_pattern',
  ]);
  assert.equal(lib.KNOWLEDGE_UPDATED_EVENT, 'unoone:knowledge-updated');
  assert.equal(lib.DISTILL_METHOD, METHOD);
  const extract = (src, start) => {
    const normalized = src.replace(/\r\n/g, '\n');
    const at = normalized.indexOf(start);
    assert.ok(at >= 0, start);
    const end = normalized.indexOf('\n}\n', at);
    assert.ok(end >= 0, `${start} closing brace`);
    return normalized.slice(at, end + 2);
  };
  const tauri = readFileSync(join(frontendRoot, 'src/lib/tauri.ts'), 'utf8');
  const mine = readFileSync(join(frontendRoot, 'src/lib/knowledge.ts'), 'utf8');
  for (const start of ['function snakeToCamelKey(', 'async function invoke<T>(']) {
    assert.equal(extract(mine, start), extract(tauri, start), `${start} identical to tauri.ts`);
  }
  // The Rust glue declares the same names (source scan; the glue's own std-only tests pin its signatures).
  const glue = readFileSync(join(frontendRoot, '../src-tauri/src/knowledge_commands.rs'), 'utf8');
  for (const name of Object.values(lib.KNOWLEDGE_COMMANDS)) assert.match(glue, new RegExp(`pub\\(crate\\) async fn ${name}\\(`), name);
  assert.match(glue, /pub\(crate\) const UPDATED_EVENT: &str = "unoone:knowledge-updated";/);
});

test('typed wrappers: exact argument shape of every §3.1 command as it reaches IPC', async t => {
  const answers = Object.fromEntries(Object.values(lib.KNOWLEDGE_COMMANDS).map(c => [c, () => ({})]));
  const ui = await mount(t, { commands: { ...answers, knowledge_status: () => statusFixture(), knowledge_list: () => listFixture() } });
  const api = lib.knowledgeApi;
  const r = ref('vp-kelvin-offset', 'verified_pattern');
  const query = { text: 'kelvin', mode: 'historical', platform: 'linux', trusted_source: null, kinds: [], limit: 16 };
  const filter = { kinds: ['candidate'], state: 'active', offset: 0, limit: 10 };
  const exportRequest = { references: [r], include_evidence_content: false };
  const distill = { sources: [{ kind: 'pasted_text', label: 'l', text: 't' }], budget: { max_total_bytes: 1, max_candidates: 1, deadline_ms: 1 }, platform: 'linux', license: 'unknown', topics: [] };
  const id = 'f'.repeat(32);
  const before = ui.calls.length;
  await api.status();
  await api.initialize({ ui_event_id: id });
  await api.rebuildIndex();
  await api.search(query);
  await api.list(filter);
  await api.detail('vp-kelvin-offset', null);
  await api.reject({ target: r, reason: 'x', ui_event_id: id });
  await api.revokeApproval({ approved: r, ui_event_id: id });
  await api.exportPreview(exportRequest);
  await api.export({ request: exportRequest, request_sha256: sha('p'), ui_event_id: id, acknowledged_private: false });
  await api.distillPreview(distill);
  await api.distill(distill, { request_sha256: sha('d'), ui_event_id: id });
  await api.distillRuns();
  await api.relevantPatterns(TID, 8);
  await api.proposeCandidate(TID, { view_seq: 3, change_set_sha256: sha('c'), ui_event_id: id });
  await api.verificationPreview(TID, r);
  await api.verifyCandidate(TID, { candidate: r, recipe_sha256: sha('r'), ui_event_id: id });
  await api.approvePattern(TID, { pattern: r, procedure_run: r, displayed_run_sha256: sha('run'), displayed_policy_sha256: sha('pol'), ui_event_id: id });
  await api.revokePattern(TID, { approved: r, ui_event_id: id });
  assert.deepEqual(ui.calls.slice(before), [
    { command: 'knowledge_status', args: {} },
    { command: 'knowledge_initialize', args: { event: { ui_event_id: id } } },
    { command: 'knowledge_rebuild_index', args: {} },
    { command: 'knowledge_search', args: { query } },
    { command: 'knowledge_list', args: { filter } },
    { command: 'knowledge_detail', args: { logicalId: 'vp-kelvin-offset', revision: null } },
    { command: 'knowledge_reject', args: { event: { target: r, reason: 'x', ui_event_id: id } } },
    { command: 'knowledge_revoke_approval', args: { event: { approved: r, ui_event_id: id } } },
    { command: 'knowledge_export_preview', args: { request: exportRequest } },
    { command: 'knowledge_export', args: { event: { request: exportRequest, request_sha256: sha('p'), ui_event_id: id, acknowledged_private: false } } },
    { command: 'knowledge_distill_preview', args: { request: distill } },
    { command: 'knowledge_distill', args: { request: distill, event: { request_sha256: sha('d'), ui_event_id: id } } },
    { command: 'knowledge_distill_runs', args: {} },
    { command: 'task_relevant_patterns', args: { taskId: TID, limit: 8 } },
    { command: 'task_propose_candidate', args: { taskId: TID, event: { view_seq: 3, change_set_sha256: sha('c'), ui_event_id: id } } },
    { command: 'task_verification_preview', args: { taskId: TID, candidate: r } },
    { command: 'task_verify_candidate', args: { taskId: TID, event: { candidate: r, recipe_sha256: sha('r'), ui_event_id: id } } },
    { command: 'task_approve_pattern', args: { taskId: TID, event: { pattern: r, procedure_run: r, displayed_run_sha256: sha('run'), displayed_policy_sha256: sha('pol'), ui_event_id: id } } },
    { command: 'task_revoke_pattern', args: { taskId: TID, event: { approved: r, ui_event_id: id } } },
  ]);
});

test('pure helpers: ui_event_id format, distill bounds, exportable kinds, propose gate, exclusion labels', () => {
  const ids = new Set(Array.from({ length: 64 }, () => lib.newUiEventId()));
  assert.equal(ids.size, 64);
  for (const id of ids) assert.match(id, HEX32);
  const ok = { sources: [{ kind: 'pasted_text', label: 'l', text: 't' }], budget: { max_total_bytes: 1048576, max_candidates: 64, deadline_ms: 30000 }, platform: 'linux', license: 'unknown', topics: [] };
  assert.deepEqual(lib.distillRequestProblems(ok), []);
  const bad = lib.distillRequestProblems({ ...ok, sources: [], budget: { max_total_bytes: 1048577, max_candidates: 0, deadline_ms: 30001 }, license: '', topics: Array(9).fill('t') });
  assert.deepEqual(bad, [
    'Add at least one source.', 'Byte budget must be 1–1048576.', 'Candidate budget must be 1–64.', 'Deadline must be 1–30000 ms.',
    'Licence is required (at most 256 characters; "unknown" is allowed).', 'At most 8 topics.',
  ]);
  assert.match(lib.distillRequestProblems({ ...ok, sources: Array(33).fill(ok.sources[0]) }).join(' '), /At most 32 sources per run\./);
  assert.match(lib.distillRequestProblems({ ...ok, sources: [{ kind: 'pasted_text', label: 'x'.repeat(129), text: 't' }] }).join(' '), /label of 1–128/);
  assert.deepEqual(['evidence', 'candidate', 'verified_pattern', 'approved_procedure', 'invalidation'].map(lib.isExportableKind), [false, false, true, true, false]);
  assert.equal(lib.completeTrustedSource({ source_id: 'a', source_version: 'b', source_commit: 'c', file_digest: ' ' }), null);
  assert.deepEqual(lib.completeTrustedSource({ source_id: ' a', source_version: 'b ', source_commit: 'c', file_digest: 'd' }), { source_id: 'a', source_version: 'b', source_commit: 'c', file_digest: 'd' });
  assert.equal(lib.exclusionLabel('held_out_hash'), 'held-out / evaluation material (content hash on the exclusion list)');
  assert.equal(lib.exclusionLabel('future_reason'), 'future_reason', 'unknown reasons are shown verbatim, never dropped');
  assert.equal(lib.checkExitLabel({ status: 0, termination: 'completed' }), 'exit 0');
  assert.equal(lib.checkExitLabel({ status: null, termination: 'runner_failure' }), 'no exit code (runner failure)');
  const v = baseView({ task_id: TID });
  assert.equal(lib.canProposeCandidate(v, new Set()).ok, false);
  const pass = passingView();
  assert.deepEqual(lib.canProposeCandidate(pass, new Set()), { ok: true, reasons: [] });
  assert.deepEqual(lib.canProposeCandidate(pass, new Set(['duration.py'])).reasons, ['1 changed file is not accepted by you.'], 'a stale decision blocks saving');
  assert.deepEqual(lib.canProposeCandidate({ ...pass, change_set_sha256: '' }, new Set()).reasons, ['The task view carries no change-set hash.']);
  assert.deepEqual(lib.canProposeCandidate({ ...pass, diff: [] }, new Set()).reasons, ['No changed files.']);
});

test('errors are shown, never swallowed: a locked vault status', async t => {
  const ui = await mount(t, {
    status: () => { throw 'locked'; },
    commands: {},
  });
  assert.deepEqual(ui.commandsCalled(), ['knowledge_status']);
  assert.equal(ui.q('[role="alert"]').textContent, 'Could not read the knowledge status: locked');
  assert.equal(ui.kn('method'), null, 'no status fabricated');
});

test('errors are shown, never swallowed: unreadable grants/runs and a refused distill preview', async t => {
  const ui2 = await mount(t, {
    commands: {
      get_agent_workspace_info: () => Promise.reject('workspace unavailable'),
      knowledge_distill_runs: () => Promise.reject('locked'),
      knowledge_distill_preview: () => Promise.reject('invalid'),
    },
  });
  await ui2.click(ui2.button('Distiller'));
  assert.match(ui2.text(), /Could not read your granted folders: workspace unavailable/);
  assert.match(ui2.text(), /Could not read past distillation runs: locked/);
  await ui2.type(ui2.byLabel('Pasted source label'), 'guide');
  await ui2.type(ui2.byLabel('Pasted source text'), 'text');
  await ui2.click(ui2.button('Add pasted text'));
  await ui2.click(ui2.button('Preview'));
  assert.equal(ui2.q('[role="alert"]').textContent, 'Preview distillation failed: invalid');
  assert.equal(ui2.kn('distill-plan'), null);
  assert.equal(ui2.kn('distill-run').disabled, true);
});

test('the content-free update event re-reads the status only', async t => {
  const ui = await mount(t);
  await ui.emit('unoone:knowledge-updated', { command: 'knowledge_distill', task_id: null });
  assert.deepEqual(ui.commandsCalled(), [...READS, 'knowledge_status']);
  assert.deepEqual(mutations(ui), []);
});

test('StrictMode mount sends no mutation and cleans every listener', async t => {
  const strict = await mount(t, { strict: true });
  assert.ok(strict.calls.every(c => READS.includes(c.command)));
  assert.equal(strict.listeners(), 1);
  await strict.unmount();
  assert.equal(strict.listeners(), 0);
});

test('accessibility: every control is named and sits under a 44px-scoped container; dialogs are modal and labelled; the appended Stage 6 CSS keeps the 44px rule and leaves Stage 5 intact', async t => {
  const approved = detailFixture('approved_procedure', { allowed_actions: ['reject', 'revoke_approval', 'export'] });
  const ui = await mount(t, {
    commands: {
      knowledge_detail: () => approved,
      get_agent_workspace_info: () => GRANTS,
      knowledge_distill_runs: () => [],
      learning_source_list: () => ({ sources: [SRC()] }),
      learning_source_upsert: () => ({}),
      learning_source_remove: () => ({}),
      learning_source_authorize_training: () => ({}),
      learning_inbox_list: () => ({ items: [INBOX_ITEM()] }),
      learning_inbox_stage: () => ({}),
      learning_inbox_remove: () => ({ removed: 1 }),
      learning_correction_list: () => ({ corrections: [CORR()] }),
      learning_correction_capture: () => ({}),
      learning_correction_remove: () => ({ removed: 1 }),
      learning_correction_approve: () => ({}),
      learning_correction_examples: () => ({ examples: [] }),
      learning_preference_list: () => ({ preferences: [] }),
      learning_preference_save: () => ({}),
      learning_preference_remove: () => ({ removed: 1 }),
      learning_skill_list: () => ({ skills: [] }),
      learning_skill_save: () => ({}),
      learning_skill_verify: () => ({}),
      learning_skill_remove: () => ({ removed: 1 }),
      learning_skill_catalog_list: () => ({ skills: [] }),
      learning_model_facts: () => ({ facts: FACTS() }),
      learning_adapter_list: () => ({ adapters: [] }),
      learning_dataset_list: () => ({ datasets: [] }),
      learning_adapter_compat_check: () => ({ compatible: true }),
      learning_adapter_remove: () => ({ removed: 1 }),
    },
  });
  const check = () => {
    const nameOf = el => (el.getAttribute('aria-label') || el.textContent || '').trim();
    for (const b of ui.qa('button')) assert.ok(nameOf(b).length > 0, `button has a name: ${b.outerHTML.slice(0, 80)}`);
    for (const el of ui.qa('input, select, textarea')) {
      assert.ok(el.getAttribute('aria-label') || el.closest('label')?.textContent.trim(), `control labelled: ${el.outerHTML.slice(0, 80)}`);
    }
    for (const el of ui.qa('button, input, select, textarea')) {
      assert.ok(el.closest('.knowledge-view, .kn-dialog, .kn-header-actions'), `under a 44px-scoped container: ${el.outerHTML.slice(0, 80)}`);
    }
  };
  check();
  await ui.click(ui.button('Distiller'));
  check();
  await ui.click(ui.button('Export'));
  check();
  await ui.click(ui.button('Sources'));
  check();
  await ui.click(ui.button('Explorer'));
  await ui.click(ui.button('Open detail of Candidate cand-kelvin-offset r1'));
  check();
  assert.deepEqual(ui.qa('[role="tab"]').map(t => [t.textContent, t.getAttribute('aria-selected')]), [['Explorer', 'false'], ['Detail', 'true'], ['Distiller', 'false'], ['Sources', 'false'], ['Training', 'false'], ['Export', 'false']]);
  await ui.click(ui.button('Reject…'));
  const dialog = ui.kn('reject-dialog');
  assert.equal(dialog.getAttribute('aria-modal'), 'true');
  assert.equal(ui.dom.window.document.getElementById(dialog.getAttribute('aria-labelledby')).textContent, 'Reject this record');
  check();
  await ui.click(ui.button('Keep the record'));
  await ui.click(ui.button('Revoke approval…'));
  assert.equal(ui.dom.window.document.getElementById(ui.kn('revoke-dialog').getAttribute('aria-labelledby')).textContent, 'Revoke this approval');
  await ui.click(ui.button('Keep the approval'));
  assert.deepEqual(mutations(ui), []);

  const css = readFileSync(join(frontendRoot, 'src/index.css'), 'utf8');
  const stage5 = css.indexOf('/* ===== Coding Task View (Stage 5) =====');
  const stage6 = css.indexOf('/* ===== Knowledge View + Coding Task Learning panel (Stage 6) =====');
  assert.ok(stage5 > 0 && stage6 > stage5, 'Stage 6 rules are appended after Stage 5');
  const rule = css.slice(stage6);
  assert.match(rule, /\.knowledge-view \.btn,\n\.kn-dialog \.btn,\n\.kn-header-actions \.btn,\n\.knowledge-view select,\n\.knowledge-view \.kn-input \{\n  min-height: 44px;\n  min-width: 44px;/);
  assert.match(rule, /\.knowledge-view \.ct-check \{[^}]*min-height: 44px;/);
});

// --------------------------------------------------- Sources registry (Phase 1, N1)

/** Hand-written mirror of the frozen serde shape (`learning_sources::LearningSource`). */
const SRC = over => ({
  kind: 'learning_source',
  schema: 1,
  source_id: 'team-docs',
  label: 'Team docs',
  root: '/home/dev/notes',
  include_in_retrieval: true,
  training_eligible: false,
  workspace: 'personal',
  created_at: '2026-11-07T00:00:00Z',
  updated_at: '2026-11-07T00:00:00Z',
  ...over,
});

const SOURCE_ANSWERS = list => ({
  learning_source_list: () => ({ sources: structuredClone(list) }),
  learning_source_upsert: () => ({ saved: true }),
  learning_source_remove: () => ({ removed: 1 }),
  learning_source_authorize_training: () => ({}),
  learning_inbox_list: () => ({ items: [] }),
  learning_inbox_stage: () => ({}),
  learning_inbox_remove: () => ({ removed: 1 }),
  learning_correction_list: () => ({ corrections: [] }),
  learning_correction_capture: () => ({}),
  learning_correction_remove: () => ({ removed: 1 }),
  learning_correction_approve: () => ({}),
  learning_correction_examples: () => ({ examples: [] }),
  learning_preference_list: () => ({ preferences: [] }),
  learning_preference_save: () => ({}),
  learning_preference_remove: () => ({ removed: 1 }),
  learning_skill_list: () => ({ skills: [] }),
  learning_skill_catalog_list: () => ({ skills: [] }),
  learning_skill_save: () => ({}),
  learning_skill_revise: () => ({ skill: {} }),
  learning_skill_verify: () => ({}),
  learning_skill_remove: () => ({ removed: 1 }),
  learning_skill_catalog_approve: () => ({ skill: {} }),
  learning_skill_catalog_remove: () => ({ removed: 1 }),
  learning_skill_autobuild: () => ({ created: 0, suggestions: 0, history_records_scanned: 0 }),
  learning_model_facts: () => ({}),
  learning_adapter_list: () => ({ adapters: [] }),
  learning_dataset_list: () => ({ datasets: [] }),
  learning_dataset_build: () => ({
    dataset: {
      kind: 'learning_dataset', schema: 1, dataset_id: 'lds-52211174f0cdb28a',
      base_sha256: '740185b21d2200000000000000000000000000000000000000000000000000aa',
      status: 'ready',
      tokenization: 'unverified (no GGUF tokenizer decoded in this build); character counts only',
      row_count: 2, train_groups: ['conv-1'], eval_groups: ['lsk-01234'],
      dupe_scan: 'exact-sha-256-only (embedder unavailable)',
      quarantine: [], near_dup_excluded: [], workspace: 'personal',
      created_at: '2026-11-08T13:50:00Z', updated_at: '2026-11-08T13:50:00Z',
    },
  }),
  learning_dataset_remove: () => ({ removed: 1 }),
  learning_training_admission: () => ({
    artifact_bytes: 7,
    workload_consent_present: false,
    measurements: {
      total_ram_bytes: 24 * (1 << 30),
      available_ram_bytes: 20 * (1 << 30),
      commit_available_bytes: 20 * (1 << 30),
      free_vram_bytes: 6 * (1 << 30),
      usable_storage_bytes: 64 * (1 << 30),
    },
    verdict: {
      admitted: false,
      gates: [
        { name: 'artifact', status: { Pass: [] } },
        { name: 'workload_consent', status: { Refused: 'consent not granted' } },
      ],
    },
  }),
  learning_adapter_compat_check: () => ({ compatible: true }),
  learning_adapter_remove: () => ({ removed: 1 }),
  learning_training_consent_status: () => ({ present: false, consented_at: null, revoked: true, sentence: '' }),
  learning_training_consent_grant: () => ({ granted: true }),
  learning_training_consent_revoke: () => ({ revoked: true }),
  learning_training_status: () => ({
    runtime: { provisioned: false, reason: 'trainer runtime not staged on the fixture machine' },
    consent: { present: false, consented_at: null, sentence: '' },
    live_job: null,
    poll: { status_changed: false, job_id: '', new_status: '', notes: [], loss_tail: null },
    jobs: [], adapters: [],
    adapters_root: 'C:\\v\\LEARNING\\adapters',
    datasets: [], auto_tune_proposal: false,
  }),
  learning_training_start: () => ({ job: {} }),
  learning_training_cancel: () => ({ cancelRequested: true }),
  learning_adapter_attach: () => ({
    attached: true,
    note: 'Deletion of a registry entry never erases the weights; the adapter stays on disk until the owner deletes the file.',
    config: { model_path: 'C:\\models\\gemma.gguf', lora_adapter_path: null },
  }),
  learning_progress_summary: () => ({
    material: {
      sources_total: 2, sources_retrieval_enabled: 1, sources_training_eligible: 0,
      sources_personal: 1, sources_company: 1,
      inbox_total: 4, inbox_near_duplicate_flagged: 1,
      corrections_total: 9, corrections_approved: 3,
      preferences_total: 5, skills_total: 6, skills_verified: 2,
      datasets_total: 1, datasets_ready_personal: 1, datasets_ready_company: 0,
      dataset_rows_total: 37, adapters_registered: 0,
    },
    weight_training: {
      status: 'not_provisioned',
      detail: 'Weight training needs the consented trainer provisioning on this machine. Your material is being organized in the rungs above; nothing is simulated.',
    },
  }),
});

test('Sources registry: no source IPC before the tab opens; one click reads fresh and shows both consent axes; training is informational, never a toggle', async t => {
  let listReads = 0;
  const commands = {
    ...SOURCE_ANSWERS([SRC(), SRC({ source_id: 'private-notes', label: 'Private notes', include_in_retrieval: false })]),
    learning_source_list: () => { listReads += 1; return { sources: [SRC(), SRC({ source_id: 'private-notes', label: 'Private notes', include_in_retrieval: false })] }; },
  };
  const ui = await mount(t, { commands });
  assert.deepEqual(ui.commandsCalled(), READS, 'registering sources never fires without visiting the tab');
  await ui.click(ui.q('#kn-tab-sources'));
  assert.equal(listReads, 1, 'exactly one fresh read per open');
  const rows = ui.kns('source-row');
  assert.equal(rows.length, 2);
  const first = rows[0];
  assert.equal(first.querySelector('[data-kn="source-label"]').textContent, 'Team docs');
  assert.equal(first.querySelector('[data-kn="source-id"]').textContent, 'id team-docs');
  assert.equal(first.querySelector('[data-kn="source-workspace"]').textContent, 'workspace: personal');
  assert.equal(first.querySelector('[data-kn="source-retrieval"]').textContent, 'retrieval source enabled');
  assert.equal(first.querySelector('[data-kn="source-training"]').textContent, 'training preparation not allowed');
  const excluded = rows[1];
  assert.equal(excluded.querySelector('[data-kn="source-retrieval"]').textContent, 'retrieval source disabled');
  assert.equal(excluded.querySelector('[data-kn="source-toggle"]').textContent, 'Include in retrieval');
  assert.equal(ui.container.querySelector('[data-kn="source-training-toggle"]'), null, 'training consent is NOT a toggle in Phase 1');
  assert.match(ui.kn('sources-explainer').textContent, /do not scan or index them.*Allowing a source for training\s+only permits dataset preparation/);
});

test('Sources add: validation gates Save; a valid save sends the exact typed args, clears the draft and re-reads the registry fresh', async t => {
  const upserts = [];
  let listReads = 0;
  const ui = await mount(t, {
    commands: {
      learning_source_list: () => { listReads += 1; return { sources: [] }; },
      learning_source_upsert: args => {
        upserts.push(structuredClone(args));
        return { saved: true };
      },
      learning_source_remove: () => ({ removed: 1 }),
      learning_source_authorize_training: () => ({}),
      learning_inbox_list: () => ({ items: [] }),
      learning_inbox_stage: () => ({}),
      learning_inbox_remove: () => ({ removed: 1 }),
      learning_correction_list: () => ({ corrections: [] }),
      learning_preference_list: () => ({ preferences: [] }),
      learning_skill_list: () => ({ skills: [] }),
      learning_skill_catalog_list: () => ({ skills: [] }),
      learning_adapter_list: () => ({ adapters: [] }),
      learning_dataset_list: () => ({ datasets: [] }),
      learning_adapter_compat_check: () => ({ compatible: true }),
      learning_adapter_remove: () => ({ removed: 1 }),
      learning_model_facts: () => ({ facts: FACTS() }),
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  assert.equal(listReads, 1);
  assert.equal(ui.kns('sources-empty').length, 1);
  const save = ui.kn('source-save');
  assert.equal(save.disabled, true, 'an empty form is gated');
  assert.match(ui.kn('source-problems').textContent, /id must be a short lowercase slug/);
  await ui.type(ui.q('[data-kn="source-id-input"]'), 'team-docs');
  await ui.type(ui.q('[data-kn="source-label-input"]'), 'Team docs');
  await ui.type(ui.q('[data-kn="source-root-input"]'), '/home/dev/notes');
  await ui.type(ui.q('[data-kn="source-workspace-select"]'), 'personal');
  assert.equal(save.disabled, false, 'valid input ungates Save');

  await ui.click(save);
  assert.deepEqual(upserts, [{ sourceId: 'team-docs', label: 'Team docs', root: '/home/dev/notes', workspace: 'personal' }], 'only the four typed fields reach IPC');
  assert.equal(listReads, 2, 'the registry is re-read fresh after a save');
  assert.equal(ui.q('[data-kn="source-id-input"]').value, '', 'the draft is cleared');
  assert.ok(ui.kn('sources-empty'), 'the post-save re-read never invents a row the backend did not return');
});

test('Sources toggle: exclusion flip re-upserts the SAME identity (label, root, workspace, created_at) and never carries a training field', async t => {
  const ui = await mount(t, { commands: SOURCE_ANSWERS([SRC()]) });
  await ui.click(ui.q('#kn-tab-sources'));
  await ui.click(ui.kns('source-row')[0].querySelector('[data-kn="source-toggle"]'));
  assert.deepEqual(ui.ipc('learning_source_upsert'), [{
    sourceId: 'team-docs', label: 'Team docs', root: '/home/dev/notes', workspace: 'personal',
    includeInRetrieval: false, createdAt: '2026-11-07T00:00:00Z',
  }], 'flipped availability + the identity carried back; training eligibility is the backend\'s business (plan §4-E)');
});

test('Sources remove: the confirm is bound to the row, "Keep it" cancels, confirming sends the id per removal', async t => {
  const ui = await mount(t, { commands: SOURCE_ANSWERS([SRC()]) });
  await ui.click(ui.q('#kn-tab-sources'));
  await ui.click(ui.kn('source-remove'));
  const confirm = ui.kn('source-remove-confirm');
  assert.match(confirm.textContent, /Remove team-docs\?/);
  await ui.click(ui.button('Keep it'));
  assert.equal(ui.kn('source-remove-confirm'), null);
  assert.deepEqual(ui.ipc('learning_source_remove'), [], 'cancel never asks the backend');

  await ui.click(ui.kn('source-remove'));
  assert.ok(ui.kn('source-remove-confirm'));
  await ui.click(ui.button('Confirm remove'));
  assert.deepEqual(ui.ipc('learning_source_remove'), [{ sourceId: 'team-docs' }]);
  assert.equal(ui.kn('source-remove-confirm'), null, 'the confirm clears after the removal');
});

test('Sources errors are shown, never swallowed: a failing list keeps the empty list plus the alert', async t => {
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([]),
      learning_source_list: () => { throw new Error('Vault is locked'); },
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  const alert = ui.container.querySelector('.ct-alert');
  assert.match(alert.textContent, /Could not read your learning sources/);
  assert.match(alert.textContent, /Vault is locked/);
  assert.equal(ui.kns('sources-empty').length, 1, 'an honest empty list, not a fake');
});

test('Learning IPC plumbing: frozen command names; the consent sentence is byte-identical to the backend const; exact camelCase argument shapes', async t => {
  assert.deepEqual(Object.values(learning.LEARNING_COMMANDS), [
    'learning_source_list', 'learning_source_upsert', 'learning_source_remove', 'learning_source_authorize_training',
    'learning_inbox_stage', 'learning_inbox_list', 'learning_inbox_remove',
    'learning_correction_capture', 'learning_correction_list', 'learning_correction_remove',
    'learning_correction_approve', 'learning_correction_examples',
    'learning_preference_save', 'learning_preference_list', 'learning_preference_remove',
    'learning_skill_save', 'learning_skill_revise', 'learning_skill_list', 'learning_skill_verify', 'learning_skill_remove',
    'learning_skill_builtin_install', 'learning_skill_catalog_list', 'learning_skill_catalog_approve', 'learning_skill_catalog_remove',
    'learning_skill_autobuild',
    'learning_model_facts', 'learning_adapter_list', 'learning_adapter_compat_check', 'learning_adapter_remove',
    'learning_dataset_build', 'learning_dataset_list', 'learning_dataset_remove',
    'learning_training_admission', 'learning_training_compatibility', 'learning_progress_summary',
    'learning_training_consent_status', 'learning_training_consent_grant', 'learning_training_consent_revoke',
    'learning_training_status', 'learning_training_start', 'learning_training_cancel', 'learning_adapter_attach',
  ]);
  assert.match(learning.TRAINING_CONSENT_SENTENCE, /I authorize UnoOne.*local model training on this machine\./);
  const main = readFileSync(join(frontendRoot, '../src-tauri/src/main.rs'), 'utf8');
  for (const name of Object.values(learning.LEARNING_COMMANDS)) assert.match(main, new RegExp(`fn ${name}\\(`), name);
  assert.equal(Object.values(learning.LEARNING_COMMANDS).includes('learning_skill_catalog_import'), false);
  assert.doesNotMatch(main, /learning_skill_catalog_import/);
  const backend = main.match(/const TRAINING_CONSENT_SENTENCE: &str =\s*\n\s*"([^"]+)"/);
  assert.ok(backend, 'the backend consent const exists');
  assert.equal(backend[1], learning.TRAINING_CONSENT_SENTENCE, 'the wrapper sends the EXACT sentence the gate compares');
  const workload = main.match(/const TRAINING_WORKLOAD_CONSENT_SENTENCE: &str =\s*\n\s*"([^"]+)"/);
  assert.ok(workload, 'the G3 workload-consent const exists');
  assert.equal(workload[1], learning.TRAINING_WORKLOAD_CONSENT_SENTENCE, 'the workload consent wrapper sends the EXACT G3 sentence');

  const answers = SOURCE_ANSWERS([]);
  answers.learning_training_compatibility = () => ({ compatible: true, reason: null });
  const ui = await mount(t, { commands: answers });
  const before = ui.calls.length;
  await learning.learningApi.list();
  await learning.learningApi.upsert({ source_id: 'team-docs', label: 'Team docs', root: '/home/dev/notes', workspace: 'company' });
  await learning.learningApi.upsert({ source_id: 'team-docs', label: 'Team docs', root: '/home/dev/notes', workspace: 'personal', include_in_retrieval: false, created_at: '2026-11-07T00:00:00Z' });
  await learning.learningApi.remove('team-docs');
  await learning.learningApi.authorizeTraining('team-docs', true, learning.TRAINING_CONSENT_SENTENCE);
  await learning.learningApi.inboxStage({ source_id: 'team-docs', label: 'Notes', text: 'kelvin = celsius + 273.15' });
  await learning.learningApi.inboxList();
  await learning.learningApi.inboxRemove('inb-0123456789abcdef');
  await learning.learningApi.correctionCapture({ original_text: 'It said 90 °C.', corrected_text: 'It should say 100 °C.', declared_type: 'factual', conversation_id: 'conv-1', turn_ref: 'turn-2' });
  await learning.learningApi.correctionList();
  await learning.learningApi.correctionRemove('lcr-0f1e2d3c4b5a6978');
  await learning.learningApi.correctionApprove('lcr-0f1e2d3c4b5a6978');
  await learning.learningApi.correctionExamples();
  await learning.learningApi.preferenceSave({ text: 'Keep answers short', origin_correction_id: 'lcr-0f1e2d3c4b5a6978' });
  await learning.learningApi.preferenceList();
  await learning.learningApi.preferenceRemove('pref-0f1e2d3c4b5a6978');
  await learning.learningApi.skillSave({ title: 'Kettle steps', steps: '1. Fill the kettle.' });
  await learning.learningApi.skillSave({ title: 'Ledger steps', steps: '1. Open.', origin_correction_id: 'lcr-0f1e2d3c4b5a6978' });
  await learning.learningApi.skillRevise({ skill_id: 'lsk-0123456789abcdef', title: 'Kettle steps', steps: '1. Fill it.\n2. Boil it.' });
  await learning.learningApi.skillList();
  await learning.learningApi.skillVerify('lsk-0123456789abcdef');
  await learning.learningApi.skillRemove('lsk-0123456789abcdef');
  await learning.learningApi.skillCatalogList();
  await learning.learningApi.skillCatalogApprove(`isk-${'a'.repeat(64)}`);
  await learning.learningApi.skillCatalogRemove(`isk-${'a'.repeat(64)}`);
  await learning.learningApi.skillAutoBuild(true);
  await learning.learningApi.modelFacts('C:\\models\\gemma.gguf');
  await learning.learningApi.trainingCompatibility('C:\\models\\gemma.gguf');
  await learning.learningApi.adapterList();
  await learning.learningApi.adapterCompat('740185b21d2200000000000000000000000000000000000000000000000000aa', 'lad-0123456789abcdef');
  await learning.learningApi.adapterRemove('lad-0123456789abcdef');
  await learning.learningApi.datasetBuild('C:\\models\\gemma.gguf');
  await learning.learningApi.datasetList();
  await learning.learningApi.datasetRemove('lds-52211174f0cdb28a');
  await learning.learningApi.trainingAdmission('C:\\models\\gemma.gguf');
  await learning.learningApi.progressSummary();
  await learning.learningApi.trainingConsentStatus();
  await learning.learningApi.trainingConsentGrant(learning.TRAINING_WORKLOAD_CONSENT_SENTENCE, 'owner note');
  await learning.learningApi.trainingConsentRevoke();
  await learning.learningApi.trainingStatus();
  await learning.learningApi.trainingStart('lds-52211174f0cdb28a', 'personal', 'C:\\models\\gemma.gguf');
  await learning.learningApi.trainingCancel();
  await learning.learningApi.adapterAttach('C:\\v\\LEARNING\\adapters\\lora-x.gguf', 'C:\\models\\gemma.gguf');
  assert.deepEqual(ui.calls.slice(before), [
    { command: 'learning_source_list', args: {} },
    { command: 'learning_source_upsert', args: { sourceId: 'team-docs', label: 'Team docs', root: '/home/dev/notes', workspace: 'company' } },
    { command: 'learning_source_upsert', args: { sourceId: 'team-docs', label: 'Team docs', root: '/home/dev/notes', workspace: 'personal', includeInRetrieval: false, createdAt: '2026-11-07T00:00:00Z' } },
    { command: 'learning_source_remove', args: { sourceId: 'team-docs' } },
    { command: 'learning_source_authorize_training', args: { sourceId: 'team-docs', authorize: true, consentSentence: learning.TRAINING_CONSENT_SENTENCE } },
    { command: 'learning_inbox_stage', args: { sourceId: 'team-docs', label: 'Notes', text: 'kelvin = celsius + 273.15' } },
    { command: 'learning_inbox_list', args: {} },
    { command: 'learning_inbox_remove', args: { itemId: 'inb-0123456789abcdef' } },
    { command: 'learning_correction_capture', args: { originalText: 'It said 90 °C.', correctedText: 'It should say 100 °C.', declaredType: 'factual', conversationId: 'conv-1', turnRef: 'turn-2' } },
    { command: 'learning_correction_list', args: {} },
    { command: 'learning_correction_remove', args: { correctionId: 'lcr-0f1e2d3c4b5a6978' } },
    { command: 'learning_correction_approve', args: { correctionId: 'lcr-0f1e2d3c4b5a6978' } },
    { command: 'learning_correction_examples', args: {} },
    { command: 'learning_preference_save', args: { text: 'Keep answers short', originCorrectionId: 'lcr-0f1e2d3c4b5a6978' } },
    { command: 'learning_preference_list', args: {} },
    { command: 'learning_preference_remove', args: { prefId: 'pref-0f1e2d3c4b5a6978' } },
    { command: 'learning_skill_save', args: { title: 'Kettle steps', steps: '1. Fill the kettle.' } },
    { command: 'learning_skill_save', args: { title: 'Ledger steps', steps: '1. Open.', originCorrectionId: 'lcr-0f1e2d3c4b5a6978' } },
    { command: 'learning_skill_revise', args: { skillId: 'lsk-0123456789abcdef', title: 'Kettle steps', steps: '1. Fill it.\n2. Boil it.' } },
    { command: 'learning_skill_list', args: {} },
    { command: 'learning_skill_verify', args: { skillId: 'lsk-0123456789abcdef' } },
    { command: 'learning_skill_remove', args: { skillId: 'lsk-0123456789abcdef' } },
    { command: 'learning_skill_catalog_list', args: {} },
    { command: 'learning_skill_catalog_approve', args: { skillKey: `isk-${'a'.repeat(64)}` } },
    { command: 'learning_skill_catalog_remove', args: { skillKey: `isk-${'a'.repeat(64)}` } },
    { command: 'learning_skill_autobuild', args: { allowHistoryAnalysis: true } },
    { command: 'learning_model_facts', args: { artifactPath: 'C:\\models\\gemma.gguf' } },
    { command: 'learning_training_compatibility', args: { artifactPath: 'C:\\models\\gemma.gguf' } },
    { command: 'learning_adapter_list', args: {} },
    { command: 'learning_adapter_compat_check', args: { baseSha256: '740185b21d2200000000000000000000000000000000000000000000000000aa', adapterId: 'lad-0123456789abcdef' } },
    { command: 'learning_adapter_remove', args: { adapterId: 'lad-0123456789abcdef' } },
    { command: 'learning_dataset_build', args: { artifactPath: 'C:\\models\\gemma.gguf' } },
    { command: 'learning_dataset_list', args: {} },
    { command: 'learning_dataset_remove', args: { datasetId: 'lds-52211174f0cdb28a' } },
    { command: 'learning_training_admission', args: { artifactPath: 'C:\\models\\gemma.gguf' } },
    { command: 'learning_progress_summary', args: {} },
    { command: 'learning_training_consent_status', args: {} },
    { command: 'learning_training_consent_grant', args: { ack: learning.TRAINING_WORKLOAD_CONSENT_SENTENCE, note: 'owner note' } },
    { command: 'learning_training_consent_revoke', args: {} },
    { command: 'learning_training_status', args: {} },
    { command: 'learning_training_start', args: { datasetId: 'lds-52211174f0cdb28a', workspace: 'personal', artifactPath: 'C:\\models\\gemma.gguf' } },
    { command: 'learning_training_cancel', args: {} },
    { command: 'learning_adapter_attach', args: { adapterPath: 'C:\\v\\LEARNING\\adapters\\lora-x.gguf', artifactPath: 'C:\\models\\gemma.gguf' } },
  ]);
});

test('learning pure helpers: client bounds mirror the backend gates; workspace axis; newest-first ordering', () => {
  assert.deepEqual(learning.sourceInputProblems({ source_id: 'team-docs', label: 'Team docs', root: '/home/dev/notes', workspace: 'personal' }), []);
  assert.deepEqual(learning.sourceInputProblems({ source_id: 'a'.repeat(65), label: '', root: '', workspace: 'team-space' }), [
    'The id must be a short lowercase slug: letters, digits, "-" or "_" (at most 64).',
    'The label must be 1–128 characters.',
    'The folder must be a non-empty granted path (at most 4096 characters).',
    'The workspace must be "personal" or "company".',
  ]);
  assert.deepEqual(learning.sourceInputProblems({ source_id: 'Bad Id!', label: 'x'.repeat(129), root: 'C:\\x\0', workspace: 'company' }).length, 3, 'id, label and root are each caught (NUL included)');
  assert.deepEqual(learning.WORKSPACE_OPTIONS.map(o => o.value), ['personal', 'company']);
  const alpha = String.raw`C:\Users\alexa\Desktop\Alpha\notes`;
  const beta = String.raw`C:\Users\alexa\Desktop\Beta\notes`;
  const alphaId = learning.learningFolderSourceId(alpha);
  assert.equal(alphaId, learning.learningFolderSourceId(String.raw`c:/users/alexa/desktop/alpha/notes/`), 'Windows case, separators and trailing slash normalize to one folder identity');
  assert.notEqual(alphaId, learning.learningFolderSourceId(beta), 'different paths with the same basename remain distinct');
  assert.ok(alphaId.length <= 64 && /^[a-z0-9_-]+$/.test(alphaId), 'generated ids satisfy the backend slug contract');
  assert.equal(learning.sameLearningFolderRoot(alpha, String.raw`c:/users/alexa/desktop/alpha/notes/`), true);
  const old = SRC({ updated_at: '2026-11-01T00:00:00Z' });
  const fresh = SRC({ updated_at: '2026-11-07T00:00:00Z' });
  assert.equal([old, fresh].sort(learning.newerUpdatedFirst)[0], fresh, 'the newest update sorts first (ISO strings compare)');
  assert.deepEqual(learning.stageInboxProblems({ source_id: '', label: '', text: '  ' }), [
    'Pick a registered, retrieval-enabled source.',
    'The title must be 1–128 characters.',
    'Paste or type the material to stage.',
  ]);
  assert.deepEqual(learning.stageInboxProblems({ source_id: 'docs', label: 'Notes', text: 'x' }), []);
  assert.match(learning.stageInboxProblems({ source_id: 'docs', label: 'Notes', text: 'x'.repeat(512 * 1024 + 1) }).join(' '), /512 KiB/);
  assert.equal(learning.inboxPreview('  a   b  '), 'a b');
  assert.equal(learning.inboxPreview('x'.repeat(200)), `${'x'.repeat(140)}…`);
  assert.deepEqual(learning.correctionProblems({ original_text: 'It said 90.', corrected_text: 'It says 100.', declared_type: 'factual' }), []);
  assert.deepEqual(learning.correctionProblems({ original_text: '  ', corrected_text: '', declared_type: 'style' }), [
    'Capture what it used to say — the original is part of the record.',
    'Capture what it should say — the corrected text is required.',
    'Pick a type: factual, preference or workflow.',
  ]);
  assert.match(learning.correctionProblems({ original_text: 'x'.repeat(256 * 1024 + 1), corrected_text: 'y', declared_type: 'factual' }).join(' '), /256 KiB/, 'the original text is bound at 256 KiB');
  assert.match(learning.correctionProblems({ original_text: 'x', corrected_text: 'y'.repeat(256 * 1024 + 1), declared_type: 'preference' }).join(' '), /256 KiB/, 'the corrected text is bound at 256 KiB');
  assert.deepEqual(learning.correctionProblems({ original_text: 'same', corrected_text: 'same', declared_type: 'factual' }), [
    'The corrected text is identical to the original; nothing to learn.',
  ]);
  assert.deepEqual(learning.preferenceProblems('Keep answers short'), []);
  assert.deepEqual(learning.preferenceProblems('   '), [
    'Type the instruction you want saved as your preference.',
  ]);
  assert.match(learning.preferenceProblems('x'.repeat(8 * 1024 + 1)).join(' '), /8192 bytes/);
  assert.deepEqual(learning.skillProblems('Kettle steps', '1. Fill the kettle.'), []);
  assert.match(learning.skillProblems('   ', '1. Fill the kettle.').join(' '), /title/);
  assert.match(learning.skillProblems('Kettle steps', '  ').join(' '), /least one step/);
  assert.match(learning.skillProblems('x'.repeat(512 + 1), '1. Fill the kettle.').join(' '), /512 bytes/);
  assert.match(learning.skillProblems('Kettle steps', 'x'.repeat(32 * 1024 + 1)).join(' '), /32 KiB/);
  assert.equal(learning.SKILL_ATTESTATION_SENTENCE, 'I performed these steps and they worked as written.');
});

// -------------------------------------------------------- Inbox (Phase 1, N2)

const INBOX_ITEM = over => ({
  kind: 'learning_inbox',
  schema: 1,
  item_id: 'inb-0f1e2d3c4b5a6978',
  source_id: 'team-docs',
  label: 'Kelvin notes',
  text: 'Add 273.15 to a Celsius value to get Kelvin.',
  content_sha256: sha('content'),
  byte_len: 44,
  revision: 2,
  license: 'private',
  privacy: 'private',
  topics: [],
  status: 'staged',
  near_duplicate_of: null,
  near_duplicate_cosine: null,
  dupe_scan: 'exact-sha-256-only (embedder unavailable)',
  captured_at: '2026-11-07T12:00:00Z',
  updated_at: '2026-11-07T12:00:00Z',
  ...over,
});

test('Inbox staging: only retrieval-enabled sources are offered; the form gates; a valid stage sends the exact typed args and re-reads both lists; near-duplicates are flagged, never dropped', async t => {
  let listReads = 0;
  const stages = [];
  const items = [
    INBOX_ITEM(),
    INBOX_ITEM({ item_id: 'inb-aabbccddeeff0011', label: 'Twin notes', near_duplicate_of: 'inb-0f1e2d3c4b5a6978', near_duplicate_cosine: 0.96, dupe_scan: 'embedding-cosine' }),
  ];
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC(), SRC({ source_id: 'excluded-src', label: 'Excluded', include_in_retrieval: false })]),
      learning_inbox_list: () => { listReads += 1; return { items: structuredClone(items) }; },
      learning_inbox_stage: args => {
        stages.push(structuredClone(args));
        items.unshift(INBOX_ITEM({ item_id: 'inb-1122334455667788', label: args.label, near_duplicate_of: null }));
        return { item: INBOX_ITEM({ item_id: 'inb-1122334455667788', label: args.label }) };
      },
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  assert.equal(listReads, 1, 'inbox read once per tab open, beside the registry read');
  assert.match(ui.kn('inbox-explainer').textContent, /STAGED only.*nothing here reaches the assistant until a\s+promotion step you approve/);
  // Only the retrieval-enabled source is offered for staging.
  const options = [...ui.kn('inbox-source-select').querySelectorAll('option')].map(o => o.value);
  assert.deepEqual(options, ['', 'team-docs'], 'excluded-from-retrieval sources are never staging targets');
  assert.equal(ui.kn('inbox-stage').disabled, true, 'an empty form is gated');
  assert.match(ui.kn('inbox-problems').textContent, /Pick a registered, retrieval-enabled source\./);

  await ui.type(ui.kn('inbox-source-select'), 'team-docs');
  await ui.type(ui.kn('inbox-label-input'), 'Kelvin addendum v2');
  await ui.type(ui.kn('inbox-text-input'), 'Kelvin = Celsius + 273.15.');
  assert.equal(ui.kn('inbox-stage').disabled, false);
  await ui.click(ui.kn('inbox-stage'));
  assert.deepEqual(stages, [{ sourceId: 'team-docs', label: 'Kelvin addendum v2', text: 'Kelvin = Celsius + 273.15.' }], 'only the three typed fields reach IPC (license/topics are backend defaults)');
  assert.equal(listReads, 2, 'both lists re-read fresh after a stage');
  assert.equal(ui.kn('inbox-label-input').value, '', 'the draft is cleared');
  assert.match(ui.text(), /Staged into inbox "Kelvin addendum v2" \(revision 2 of source team-docs\)/);
  assert.match(ui.text(), /never use[d] until a promotion step you approve/);

  // The near-duplicate twin is shown as a flag — not dropped, not refused.
  const rendered = ui.kns('inbox-item');
  assert.equal(rendered.length, 3);
  const twin = rendered.find(li => li.textContent.includes('Twin notes'));
  assert.match(twin.querySelector('[data-kn="inbox-dup"]').textContent, /near-duplicate of inb-0f1e2d3c4b5a6978 \(0\.96\)/);
});

test('Inbox empty: an honest empty state and an honest "no staging target yet" note', async t => {
  const ui = await mount(t, { commands: SOURCE_ANSWERS([]) });
  await ui.click(ui.q('#kn-tab-sources'));
  assert.match(ui.kn('inbox-empty').textContent, /Nothing staged yet\..*nothing is auto-promoted\./);
  assert.match(ui.text(), /Register and keep a source enabled for retrieval first\./);
  assert.match(ui.kn('corr-empty').textContent, /Nothing captured yet\..*review and approve each one\./);
  assert.match(ui.kn('pref-empty').textContent, /Nothing saved yet\..*save it explicitly\./);
});

test('Inbox removal: the confirm is bound to the item; "Keep it" cancels; confirming sends the id', async t => {
  const populated = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC()]),
      learning_inbox_list: () => ({ items: [INBOX_ITEM()] }),
      learning_inbox_stage: () => ({}),
    },
  });
  await populated.click(populated.q('#kn-tab-sources'));
  await populated.click(populated.kn('inbox-remove'));
  assert.ok(populated.kn('inbox-remove-confirm'));
  await populated.click(populated.button('Keep it'));
  assert.equal(populated.kn('inbox-remove-confirm'), null);
  assert.deepEqual(populated.ipc('learning_inbox_remove'), [], 'cancel never asks the backend');
  await populated.click(populated.kn('inbox-remove'));
  await populated.click(populated.button('Confirm remove'));
  assert.deepEqual(populated.ipc('learning_inbox_remove'), [{ itemId: 'inb-0f1e2d3c4b5a6978' }]);
  assert.equal(populated.kn('inbox-remove-confirm'), null, 'the confirm clears after the removal');
});

// ------------------------------------------------- Corrections (Phase 2, N3)

/** Hand-written mirror of the frozen serde shape (`learning_corrections::LearningCorrection`). */
const CORR = over => ({
  kind: 'learning_correction',
  schema: 1,
  correction_id: 'lcr-0f1e2d3c4b5a6978',
  conversation_id: null,
  turn_ref: null,
  original_text: 'The boiling point of water is 90 °C.',
  corrected_text: 'The boiling point of water is 100 °C.',
  declared_type: 'factual',
  repeat_count: 1,
  status: 'captured',
  approved_at: null,
  workspace: 'personal',
  captured_at: '2026-11-07T12:00:00Z',
  updated_at: '2026-11-07T12:00:00Z',
  ...over,
});

test('Corrections: a valid capture sends ONLY the three typed fields, shows the repeat + no-auto-approval notice, and re-reads fresh; a repeat re-uses the same id', async t => {
  let listReads = 0;
  const captures = [];
  const corrections = [CORR()];
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC()]),
      learning_correction_list: () => { listReads += 1; return { corrections: structuredClone(corrections) }; },
      learning_correction_capture: args => {
        captures.push(structuredClone(args));
        corrections.push(CORR({
          correction_id: 'lcr-aabbccddeeff0011',
          declared_type: args.declaredType,
          original_text: args.originalText,
          corrected_text: args.correctedText,
          repeat_count: 2,
          updated_at: '2026-11-08T12:00:00Z',
        }));
        return { correction: CORR({ declared_type: args.declaredType, repeat_count: 2, updated_at: '2026-11-08T12:00:00Z' }) };
      },
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  assert.equal(listReads, 1, 'corrections read once per tab open, beside the registry and inbox');
  assert.equal(ui.kn('corr-capture').disabled, true, 'an empty form is gated');
  assert.match(ui.kn('corr-problems').textContent, /Capture what it used to say/);
  const first = ui.kns('corr-item')[0];
  assert.equal(first.querySelector('[data-kn="corr-type"]').textContent, 'factual');
  assert.equal(first.querySelector('[data-kn="corr-repeat"]').textContent, 'seen once');
  assert.equal(first.querySelector('[data-kn="corr-status"]').textContent, 'captured (not approved)');
  assert.match(first.querySelector('[data-kn="corr-pair"]').textContent, /The boiling point of water is 90 °C\..*The boiling point of water is 100 °C\./);
  assert.ok(first.querySelector('[data-kn="corr-approve"]'), 'a captured pair carries the explicit approve button');

  await ui.type(ui.kn('corr-original-input'), 'Kelvin = Celsius + 273.15.');
  await ui.type(ui.kn('corr-corrected-input'), 'Kelvin = Celsius + 273.15');
  await ui.type(ui.kn('corr-type-select'), 'workflow');
  assert.equal(ui.kn('corr-capture').disabled, false);
  await ui.click(ui.kn('corr-capture'));
  assert.deepEqual(captures, [{ originalText: 'Kelvin = Celsius + 273.15.', correctedText: 'Kelvin = Celsius + 273.15', declaredType: 'workflow' }],
    'only the three typed fields reach IPC (conversation refs + workspace are backend concerns here)');
  assert.equal(listReads, 2, 'the list is re-read fresh after a capture');
  assert.equal(ui.kn('corr-original-input').value, '', 'the draft is cleared');
  assert.match(ui.text(), /Seen 2 times now — repeated corrections build confidence\./);
  assert.match(ui.text(), /It only becomes a learning example when you approve it below; nothing is automatic\./);
  assert.ok(ui.kns('corr-item').some(li => li.querySelector('[data-kn="corr-repeat"]').textContent === 'seen 2×'), 'a repeat renders its confidence count');
});

test('Corrections approve: only a captured pair carries the button; approving sends the id and the notice stays honest about the example pool', async t => {
  const corrections = [CORR(), CORR({ correction_id: 'lcr-2222333344445555', status: 'approved_example', approved_at: '2026-11-07T13:00:00Z' })];
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC()]),
      learning_correction_list: () => ({ corrections: structuredClone(corrections) }),
      learning_correction_approve: () => ({}),
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  const items = ui.kns('corr-item');
  assert.equal(items.length, 2);
  const approved = items[1];
  assert.equal(approved.querySelector('[data-kn="corr-status"]').textContent, 'approved example');
  assert.equal(approved.querySelector('[data-kn="corr-approve"]'), null, 'an approved example offers no second approval');
  const captured = items[0];
  assert.match(captured.querySelector('[data-kn="corr-status"]').textContent, /captured \(not approved\)/);

  await ui.click(captured.querySelector('[data-kn="corr-approve"]'));
  assert.deepEqual(ui.ipc('learning_correction_approve'), [{ correctionId: 'lcr-0f1e2d3c4b5a6978' }]);
  assert.match(ui.text(), /Approved as a learning example\. Only user-approved pairs ever enter the example pool\./);
});

test('Corrections removal: the confirm is bound to the item; "Keep it" cancels; confirming sends the id', async t => {
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC()]),
      learning_correction_list: () => ({ corrections: [CORR()] }),
      learning_correction_capture: () => ({}),
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  await ui.click(ui.kn('corr-remove'));
  const confirm = ui.kn('corr-remove-confirm');
  assert.match(confirm.textContent, /Remove lcr-0f1e2d3c4b5a6978\?/);
  assert.match(confirm.textContent, /tombstoned/, 'the honest audit note: removal never rewrites vault history');
  await ui.click(ui.button('Keep it'));
  assert.equal(ui.kn('corr-remove-confirm'), null);
  assert.deepEqual(ui.ipc('learning_correction_remove'), [], 'cancel never asks the backend');

  await ui.click(ui.kn('corr-remove'));
  assert.ok(ui.kn('corr-remove-confirm'));
  await ui.click(ui.button('Confirm remove'));
  assert.deepEqual(ui.ipc('learning_correction_remove'), [{ correctionId: 'lcr-0f1e2d3c4b5a6978' }]);
  assert.equal(ui.kn('corr-remove-confirm'), null, 'the confirm clears after the removal');
});

// ------------------------------------------------- Preferences (Phase 2, N4)

/** Hand-written mirror of the frozen serde shape (`learning_preferences::PreferenceView`). */
const PRE = over => ({
  pref_id: 'pref-0f1e2d3c4b5a6978',
  content: 'Keep answers short and in bullet points.',
  source: 'user',
  origin: null,
  saved_at: '2026-11-08T12:00:00Z',
  ...over,
});

test('Preferences: an empty form is gated; a valid save sends ONLY the text, shows the fenced-plane notice and re-reads fresh; nothing is wired for automatic saving', async t => {
  let listReads = 0;
  const saves = [];
  const prefs = [PRE()];
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC()]),
      learning_preference_list: () => { listReads += 1; return { preferences: structuredClone(prefs) }; },
      learning_preference_save: args => {
        saves.push(structuredClone(args));
        prefs.push(PRE({ pref_id: 'pref-2222333344445555', content: args.text, saved_at: '2026-11-08T13:00:00Z' }));
        return { preference: PRE({ pref_id: 'pref-2222333344445555', content: args.text, saved_at: '2026-11-08T13:00:00Z' }) };
      },
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  assert.equal(listReads, 1, 'preferences read once per tab open, beside the other learning lists');
  assert.equal(ui.kn('pref-save').disabled, true, 'an empty form is gated');
  assert.match(ui.kn('pref-problems').textContent, /Type the instruction you want saved as your preference\./);
  assert.match(ui.kn('pref-explainer').textContent, /fenced memory plane.*never instructions/m);
  assert.match(ui.kn('pref-explainer').textContent, /Nothing is saved automatically from chats/);
  const first = ui.kns('pref-item')[0];
  assert.equal(first.querySelector('[data-kn="pref-text"]').textContent, 'Keep answers short and in bullet points.');
  assert.match(first.querySelector('[data-kn="pref-saved"]').textContent, /^Saved 2026-11-08T12:00:00Z$/);

  await ui.type(ui.kn('pref-input'), 'Always cite the source of a fact.');
  assert.equal(ui.kn('pref-save').disabled, false);
  await ui.click(ui.kn('pref-save'));
  assert.deepEqual(saves, [{ text: 'Always cite the source of a fact.' }],
    'only the typed text reaches IPC (provenance is the backend concern)');
  assert.equal(listReads, 2, 'the list is re-read fresh after a save');
  assert.equal(ui.kn('pref-input').value, '', 'the draft is cleared');
  assert.match(ui.text(), /Note saved as reference data\. Remove it here at any time\./);
  assert.match(ui.kn('pref-explainer').textContent, /may be omitted when space is limited/);
});

test('Preferences: a correction-derived row shows its provenance; removal is confirm-bound and instant', async t => {
  const prefs = [
    PRE({ pref_id: 'pref-2222333344445555', content: 'Spell units in full', source: 'correction', origin: 'lcr-0f1e2d3c4b5a6978' }),
  ];
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC()]),
      learning_preference_list: () => ({ preferences: structuredClone(prefs) }),
      learning_preference_remove: () => ({ removed: 1 }),
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  const item = ui.kns('pref-item')[0];
  assert.match(item.querySelector('[data-kn="pref-saved"]').textContent, /from approved correction lcr-0f1e2d3c4b5a6978/);

  await ui.click(ui.kn('pref-remove'));
  const confirm = ui.kn('pref-remove-confirm');
  assert.match(confirm.textContent, /The next run reads a plane without it\./);
  await ui.click(ui.button('Keep it'));
  assert.equal(ui.kn('pref-remove-confirm'), null);
  assert.deepEqual(ui.ipc('learning_preference_remove'), [], 'cancel never asks the backend');

  await ui.click(ui.kn('pref-remove'));
  assert.ok(ui.kn('pref-remove-confirm'));
  await ui.click(ui.button('Confirm remove'));
  assert.deepEqual(ui.ipc('learning_preference_remove'), [{ prefId: 'pref-2222333344445555' }]);
  assert.equal(ui.kn('pref-remove-confirm'), null, 'the confirm clears after the removal');
});

test('Preferences → corrections bridge: ONLY an approved preference-type correction offers the promotion, and it sends the pair text with the correction provenance', async t => {
  const saves = [];
  const corrections = [
    CORR({ declared_type: 'preference' }),
    CORR({ correction_id: 'lcr-1122334455667788', declared_type: 'preference', status: 'approved_example', approved_at: '2026-11-08T09:00:00Z' }),
    CORR({ declared_type: 'factual', status: 'approved_example', approved_at: '2026-11-08T09:00:00Z', correction_id: 'lcr-aabbccddeeff0011' }),
  ];
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC()]),
      learning_correction_list: () => ({ corrections: structuredClone(corrections) }),
      learning_preference_list: () => ({ preferences: [] }),
      learning_preference_save: args => {
        saves.push(structuredClone(args));
        return { preference: PRE({ content: args.text, source: 'correction' }) };
      },
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  const items = ui.kns('corr-item');
  assert.equal(items[0].querySelector('[data-kn="corr-preference"]'), null, 'captured (not approved) never offers promotion');
  assert.ok(items[1].querySelector('[data-kn="corr-preference"]'), 'approved preference-type offers promotion');
  assert.equal(items[2].querySelector('[data-kn="corr-preference"]'), null, 'factual corrections never offer promotion');

  await ui.click(items[1].querySelector('[data-kn="corr-preference"]'));
  assert.deepEqual(saves, [{
    text: 'The boiling point of water is 100 °C.',
    originCorrectionId: 'lcr-1122334455667788',
  }], 'the promotion sends the pair\'s corrected text with the correction provenance');
  assert.match(ui.text(), /Preference saved from the approved correction; its provenance is kept\./);
});

// ---------------------------------------------------- Skills ladder (Phase 2, N6)

/** Hand-written mirror of the frozen serde shape (`learning_skills::LearningSkill`). */
const SKILL = over => ({
  kind: 'learning_skill',
  schema: 1,
  skill_id: 'lsk-0123456789abcdef',
  title: 'Kettle steps',
  steps: '1. Fill the kettle.\n2. Boil the water.',
  status: 'proposed',
  receipt: null,
  origin_correction_id: null,
  workspace: 'personal',
  created_at: '2026-11-08T12:00:00Z',
  updated_at: '2026-11-08T12:00:00Z',
  ...over,
});

test('Skills: a gated proposal form; a valid save sends ONLY title+steps; the ladder never verifies on save', async t => {
  let listReads = 0;
  const saves = [];
  const skills = [SKILL()];
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC()]),
      learning_skill_list: () => { listReads += 1; return { skills: structuredClone(skills) }; },
      learning_skill_save: args => {
        saves.push(structuredClone(args));
        skills.unshift(SKILL({ skill_id: 'lsk-2222333344445555', title: args.title, steps: args.steps }));
        return { skill: SKILL({ skill_id: 'lsk-2222333344445555', title: args.title, steps: args.steps }) };
      },
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  assert.equal(listReads, 1, 'skills read once per tab open, beside the other learning lists');
  assert.match(ui.kn('skill-explainer').textContent, /verified only by YOUR\s+attestation/);
  assert.match(ui.kn('skill-explainer').textContent, /No model labels anything\s+verified/);
  assert.equal(ui.kn('skill-save').disabled, true, 'an empty form is gated');
  assert.match(ui.kn('skill-problems').textContent, /Give the procedure a title\./);
  const first = ui.kns('skill-item')[0];
  assert.equal(first.querySelector('[data-kn="skill-title"]').textContent, 'Kettle steps proposed');
  assert.ok(first.querySelector('[data-kn="skill-verify"]'), 'a proposed row offers attestation');
  assert.equal(first.querySelector('[data-kn="skill-steps"]').textContent, '1. Fill the kettle. 2. Boil the water.');

  await ui.type(ui.kn('skill-title'), 'Ledger export steps');
  await ui.type(ui.kn('skill-steps'), '1. Open the ledger.\n2. Export to CSV.');
  assert.equal(ui.kn('skill-save').disabled, false);
  await ui.click(ui.kn('skill-save'));
  assert.deepEqual(saves, [{ title: 'Ledger export steps', steps: '1. Open the ledger.\n2. Export to CSV.' }],
    'a plain save carries no provenance and never a verification');
  assert.equal(listReads, 2, 'the ladder is re-read fresh after a save');
  assert.equal(ui.kn('skill-title').value, '', 'the draft is cleared');
  assert.match(ui.text(), /It becomes verified only after you attest/);
});

test('Skills revise: only proposal drafts are editable; revision gets new identity and a fresh attestation gate', async t => {
  const original = SKILL({ origin_correction_id: 'lcr-1122334455667788', workspace: 'company' });
  const skills = [original];
  const revisions = [];
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC()]),
      learning_skill_list: () => ({ skills: structuredClone(skills) }),
      learning_skill_revise: args => {
        revisions.push(structuredClone(args));
        const revised = SKILL({
          skill_id: 'lsk-2222333344445555',
          title: args.title,
          steps: args.steps,
          origin_correction_id: original.origin_correction_id,
          workspace: original.workspace,
        });
        skills.splice(0, 1, revised);
        return { skill: revised };
      },
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  const item = ui.kns('skill-item')[0];
  await ui.click(item.querySelector('[data-kn="skill-revise"]'));
  assert.equal(ui.kn('skill-title').value, original.title);
  assert.equal(ui.kn('skill-steps').value, original.steps);
  assert.ok(ui.kn('skill-original').textContent.includes(original.steps));
  assert.ok(ui.kn('skill-original').textContent.includes(original.updated_at));
  assert.equal(ui.kn('skill-verify').disabled, true);
  assert.match(ui.kn('skill-edit-note').textContent, /new content-bound draft/);
  await ui.type(ui.kn('skill-steps'), '1. Fill the kettle.\n2. Boil it.\n3. Unplug it.');
  await ui.click(ui.kn('skill-save'));
  assert.deepEqual(revisions, [{
    expectedRevision: original.updated_at,
    skillId: original.skill_id,
    title: original.title,
    steps: '1. Fill the kettle.\n2. Boil it.\n3. Unplug it.',
  }]);
  assert.equal(ui.kn('skill-edit-note'), null);
  assert.match(ui.text(), /attest again before verification/);
  assert.equal(ui.kns('skill-item')[0].querySelector('[data-kn="skill-verify"]') !== null, true);
  assert.equal(ui.kns('skill-item')[0].querySelector('[data-kn="skill-revise"]') !== null, true);
});

test('Skills revise: removing or verifying the source draft closes the stale editor', async t => {
  const original = SKILL();
  const skills = [original];
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC()]),
      learning_skill_list: () => ({ skills: structuredClone(skills) }),
      learning_skill_remove: () => { skills.splice(0, 1); return { removed: 1 }; },
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  await ui.click(ui.kn('skill-revise'));
  assert.equal(ui.kn('skill-edit-note') !== null, true);
  await ui.click(ui.kn('skill-remove'));
  await ui.click(ui.button('Confirm remove'));
  assert.equal(ui.kn('skill-edit-note'), null);
  assert.equal(ui.kn('skill-title').value, '');
  assert.equal(ui.kns('skill-item').length, 0);
  assert.deepEqual(ui.ipc('learning_skill_revise'), [], 'removal cannot leave an editor that can recreate the deleted draft');
});

test('Skills verify: the attestation sentence is on the confirm; cancel never asks the backend; verifying sends the id and shows the receipt', async t => {
  const skills = [SKILL()];
  const verifies = [];
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC()]),
      learning_skill_list: () => ({ skills: structuredClone(skills) }),
      learning_skill_verify: args => {
        verifies.push(structuredClone(args));
        skills[0] = SKILL({
          skill_id: verifies[0].skillId,
          status: 'verified',
          updated_at: '2026-11-08T13:00:00Z',
          receipt: {
            verified_at: '2026-11-08T13:00:00Z',
            checks: ['title_bounds', 'steps_bounds', 'no_nul', 'content_sha256_recorded'],
            content_sha256: 'a'.repeat(64),
            attestation: 'I performed these steps and they worked as written.',
          },
        });
        return { skill: skills[0] };
      },
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  assert.equal(ui.kns('skill-item')[0].querySelector('[data-kn="skill-remove-confirm"]'), null);

  await ui.click(ui.kn('skill-verify'));
  const confirm = ui.kn('skill-verify-confirm');
  assert.match(confirm.textContent, /I performed these steps and they worked as written\./);
  assert.match(confirm.textContent, /Nothing\s+else makes a procedure verified\./);
  await ui.click(ui.button('Not yet'));
  assert.equal(ui.kn('skill-verify-confirm'), null);
  assert.deepEqual(ui.ipc('learning_skill_verify'), [], 'an unattested cancel never verifies');

  await ui.click(ui.kn('skill-verify'));
  assert.ok(ui.kn('skill-verify-confirm'));
  await ui.click(ui.button('Verify it'));
  assert.deepEqual(ui.ipc('learning_skill_verify'), [{ skillId: 'lsk-0123456789abcdef', expectedRevision: SKILL().updated_at }]);
  assert.equal(ui.kn('skill-verify-confirm'), null, 'the confirm clears after verification');
  const verified = ui.kns('skill-item')[0];
  assert.match(verified.querySelector('[data-kn="skill-title"]').textContent, /verified 2026-11-08T13:00:00Z/);
  assert.ok(ui.kn('skill-receipt').textContent.includes('a'.repeat(64)));
  assert.equal(verified.querySelector('[data-kn="skill-verify"]'), null, 'a verified row never re-offers attestation');
  assert.equal(verified.querySelector('[data-kn="skill-revise"]'), null, 'verified procedures are immutable');
});

test('Skills remove: confirm-bound revocation, "Keep it" cancels, removing sends the id; provenance rows show their correction origin', async t => {
  const skills = [
    SKILL(),
    SKILL({ skill_id: 'lsk-9999888877776666', origin_correction_id: 'lcr-9999888877776666', updated_at: '2026-11-08T11:00:00Z' }),
  ];
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC()]),
      learning_skill_list: () => ({ skills: structuredClone(skills) }),
      learning_skill_remove: () => ({ removed: 1 }),
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  assert.match(ui.kns('skill-item')[1].querySelector('[data-kn="skill-origin"]').textContent, /from approved correction lcr-9999888877776666/);

  await ui.click(ui.kn('skill-remove'));
  const confirm = ui.kn('skill-remove-confirm');
  assert.match(confirm.textContent, /Remove this procedure\? The record stays in the vault for audit \(tombstoned\)\./);
  await ui.click(ui.button('Keep it'));
  assert.equal(ui.kn('skill-remove-confirm'), null);
  assert.deepEqual(ui.ipc('learning_skill_remove'), [], 'cancel never asks the backend');

  await ui.click(ui.kn('skill-remove'));
  assert.ok(ui.kn('skill-remove-confirm'));
  await ui.click(ui.button('Confirm remove'));
  assert.deepEqual(ui.ipc('learning_skill_remove'), [{ skillId: 'lsk-0123456789abcdef', expectedRevision: SKILL().updated_at }]);
  assert.equal(ui.kn('skill-remove-confirm'), null, 'the confirm clears after the removal');
});

test('Skills → corrections bridge: ONLY an approved workflow-type correction offers "Turn into procedure", sending title=original steps=corrected with the provenance', async t => {
  const saves = [];
  const corrections = [
    CORR({ declared_type: 'workflow' }),
    CORR({ declared_type: 'workflow', status: 'approved_example', approved_at: '2026-11-08T09:00:00Z', correction_id: 'lcr-9999888877776666', original_text: 'Do the export like this.', corrected_text: '1. Open the ledger.\n2. Export to CSV.' }),
    CORR({ declared_type: 'preference', status: 'approved_example', approved_at: '2026-11-08T09:00:00Z', correction_id: 'lcr-2222333344445555' }),
  ];
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC()]),
      learning_correction_list: () => ({ corrections: structuredClone(corrections) }),
      learning_preference_list: () => ({ preferences: [] }),
      learning_skill_list: () => ({ skills: [] }),
      learning_skill_save: args => {
        saves.push(structuredClone(args));
        return { skill: SKILL({ title: args.title, steps: args.steps, origin_correction_id: 'lcr-9999888877776666' }) };
      },
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  const items = ui.kns('corr-item');
  assert.equal(items[0].querySelector('[data-kn="corr-workflow"]'), null, 'captured (not approved) never offers promotion');
  assert.ok(items[1].querySelector('[data-kn="corr-workflow"]'), 'approved workflow-type offers promotion');
  assert.equal(items[2].querySelector('[data-kn="corr-workflow"]'), null, 'preference-type corrections promote into preferences, not the ladder');

  await ui.click(items[1].querySelector('[data-kn="corr-workflow"]'));
  assert.deepEqual(saves, [{
    title: 'Do the export like this.',
    steps: '1. Open the ledger.\n2. Export to CSV.',
    originCorrectionId: 'lcr-9999888877776666',
  }], 'the promotion sends the pair\'s texts with the correction provenance');
  assert.match(ui.text(), /Procedure proposed from the approved correction; its provenance is kept\./);
});

// ---------------------------------------------------- N7 model eligibility (Phase 3)

/** Hand-written mirror of the frozen serde shape (`model_compat::BaseFacts`). */
const FACTS = over => ({
  artifact_path: 'C:\\models\\gemma.gguf',
  base_sha256: '740185b21d2200000000000000000000000000000000000000000000000000aa',
  architecture: 'gemma4',
  file_type: 15,
  quant_label: 'Q4_K_M',
  tokenizer_ggml_model: 'gemma4',
  tokens_count: null,
  native_context: 131072,
  expert_count: null,
  read_at: '2026-11-08T13:30:00Z',
  ...over,
});

test('Model eligibility: facts read LIVE only on the click; undeclared fields render honestly as "not declared"; reading trains nothing', async t => {
  const reads = [];
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC()]),
      learning_model_facts: args => {
        reads.push(structuredClone(args));
        return { facts: FACTS() };
      },
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  assert.match(ui.kn('model-facts-explainer').textContent, /decided by the base\s+DIGEST, never by a name/);
  assert.match(ui.kn('model-facts-explainer').textContent, /registry is filled only when a consent-gated training run actually produces an adapter/);
  assert.equal(ui.kn('model-facts-read').disabled, false);
  assert.equal(ui.kn('model-facts-body'), null, 'nothing renders before the user names an artifact');

  await ui.type(ui.kn('model-facts-path'), 'C:\\models\\gemma.gguf');
  await ui.click(ui.kn('model-facts-read'));
  assert.deepEqual(reads, [{ artifactPath: 'C:\\models\\gemma.gguf' }], 'the wrapper sends the camelCase path');
  assert.equal(ui.kn('model-fact-base-digest').textContent, 'Base digest 740185b21d22…');
  assert.equal(ui.kn('model-fact-quant').textContent, 'Quantization Q4_K_M');
  assert.equal(ui.kn('model-fact-vocab').textContent, 'Vocabulary not declared', 'an undeclared vocab is never guessed');
  assert.equal(ui.kn('model-fact-experts').textContent, 'Experts not declared');
  assert.equal(ui.kn('model-fact-context').textContent, 'Native context 131072');
  assert.ok(ui.kn('adapter-empty'), 'the empty registry is the honest state');
  assert.match(ui.kn('adapter-empty').textContent, /only\s+adapters actually produced by gated local training — none\s+exist, so no model can claim fine-tuning here\./);
});

test('Model eligibility: the digest verdict is explicit per binding — incompatible shows the backend reason verbatim, compatible names the digest match', async t => {
  const ADAPTER = {
    kind: 'learning_adapter',
    schema: 1,
    adapter_id: 'lad-0123456789abcdef',
    adapter_sha256: '1'.repeat(64),
    base_sha256: '2'.repeat(64),
    status: 'registered',
    label: 'first gated run',
    workspace: 'personal',
    registered_at: '2026-11-08T13:40:00Z',
    updated_at: '2026-11-08T13:40:00Z',
  };
  const checks = [];
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC()]),
      learning_adapter_list: () => ({ adapters: [ADAPTER] }),
      learning_model_facts: () => ({ facts: FACTS() }),
      learning_adapter_compat_check: args => {
        checks.push(structuredClone(args));
        return { compatible: false, reason: 'Base digest mismatch: adapter lad-0123456789abcdef was registered against base 222222222222… not base 740185b21d22… — compatibility is decided by the base DIGEST, never by a name.' };
      },
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  await ui.type(ui.kn('model-facts-path'), 'C:\\models\\gemma.gguf');
  await ui.click(ui.kn('model-facts-read'));
  const item = ui.kns('adapter-item')[0];
  assert.match(item.textContent, /registered, base 222222222222…, personal/);
  await ui.click(item.querySelector('[data-kn="adapter-compat-check"]'));
  assert.deepEqual(checks, [{
    baseSha256: '740185b21d2200000000000000000000000000000000000000000000000000aa',
    adapterId: 'lad-0123456789abcdef',
  }], 'the verdict compares the read artifact digest against the binding');
  assert.match(document.querySelector(`[data-kn="adapter-verdict-lad-0123456789abcdef"]`).textContent,
    /Incompatible: Base digest mismatch.*never by a name\./, 'a refusal shows the backend reason verbatim');
});

test('Dataset build: gated on the SAME artifact the facts read; the manifest renders its honesty verbatim; a build is prep, never an approval', async t => {
  const builds = [];
  let shown = [];
  const DATASET = {
    kind: 'learning_dataset',
    schema: 1,
    dataset_id: 'lds-52211174f0cdb28a',
    base_sha256: '740185b21d2200000000000000000000000000000000000000000000000000aa',
    status: 'ready',
    tokenization: 'unverified (no GGUF tokenizer decoded in this build); character counts only',
    row_count: 3,
    train_groups: ['conv-1', 'conv-2'],
    eval_groups: ['lsk-0123456789abcdef'],
    dupe_scan: 'exact-sha-256-only (embedder unavailable)',
    quarantine: [{
      content_sha256: 'a'.repeat(64), kind: 'correction_example',
      origin_ref: 'lcr-0f1e2d3c4b5a6978',
      reason: 'quarantined: email-shaped text',
    }],
    near_dup_excluded: [],
    workspace: 'personal',
    created_at: '2026-11-08T13:50:00Z',
    updated_at: '2026-11-08T13:50:00Z',
  };
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC()]),
      learning_model_facts: () => ({ facts: FACTS() }),
      learning_dataset_list: () => ({ datasets: shown }),
      learning_dataset_build: args => {
        builds.push(structuredClone(args));
        shown = [DATASET];
        return { dataset: DATASET };
      },
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  assert.match(ui.kn('dataset-explainer').textContent, /APPROVED correction examples and VERIFIED procedures/);
  assert.match(ui.kn('dataset-explainer').textContent, /quarantined, not shipped/);
  assert.match(ui.kn('dataset-explainer').textContent, /SOURCE GROUP/);
  assert.match(ui.kn('dataset-explainer').textContent, /not a training approval/);
  assert.equal(ui.kn('dataset-build'), null, 'no build button before facts are read — the build hashes the SAME artifact');
  assert.match(ui.kn('dataset-build-wait').textContent, /Read the model facts above first/);
  assert.ok(ui.kn('dataset-empty'), 'the empty list is honest about needing pool rows');

  await ui.type(ui.kn('model-facts-path'), 'C:\\models\\gemma.gguf');
  await ui.click(ui.kn('model-facts-read'));
  await ui.click(ui.kn('dataset-build'));
  assert.deepEqual(builds, [{ artifactPath: 'C:\\models\\gemma.gguf' }], 'the build hashes the artifact the user already named');
  assert.match(document.querySelector('[data-kn="dataset-notice"]').textContent,
    /Built lds-52211174f0cdb28a over base 740185b21d22… — 3 rows, 2 training groups, 1 eval groups, 1 quarantined/,
    'the notice reports counts, exactly as the backend produced them');
  assert.match(document.querySelector('[data-kn="dataset-notice"]').textContent,
    /not a training approval/);
  const item = ui.kns('dataset-item')[0];
  assert.match(item.querySelector('[data-kn="dataset-item-id"]').textContent, /lds-52211174f0cdb28a.*ready, base 740185b21d22…, personal/);
  assert.match(item.querySelector('[data-kn="dataset-item-split"]').textContent, /3 rows · 2 training groups · 1 eval groups/);
  assert.match(item.querySelector('[data-kn="dataset-item-honesty"]').textContent,
    /Tokens: unverified \(no GGUF tokenizer decoded in this build\).*duplicate scan: exact-sha-256-only \(embedder unavailable\).*1 quarantined/,
    'the manifest renders its honesty fields verbatim');
});

test('Sources tab: a ready dataset row is the G1 training trigger — it pre-fills the run card and opens the Training tab, launching nothing', async t => {
  const DATASET = {
    kind: 'learning_dataset', schema: 1, dataset_id: 'lds-52211174f0cdb28a',
    base_sha256: '740185b21d2200000000000000000000000000000000000000000000000000aa',
    status: 'ready',
    tokenization: 'unverified (no GGUF tokenizer decoded in this build); character counts only',
    row_count: 1, train_groups: ['conv-1'], eval_groups: ['conv-2'],
    dupe_scan: 'exact-sha-256-only (embedder unavailable)',
    quarantine: [], near_dup_excluded: [], workspace: 'personal',
    created_at: '2026-11-08T13:50:00Z', updated_at: '2026-11-08T13:50:00Z',
  };
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC()]),
      learning_dataset_list: () => ({ datasets: [DATASET] }),
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  let statuses = ui.commandsCalled().filter(cmd => cmd === 'learning_training_status').length;
  assert.equal(statuses, 0, 'no trainer IPC from the Sources tab');
  const item = ui.kns('dataset-item')[0];
  assert.ok(item.querySelector('[data-kn="dataset-train"]'), 'a ready row carries the training trigger');
  await ui.click(item.querySelector('[data-kn="dataset-train"]'));
  statuses = ui.commandsCalled().filter(cmd => cmd === 'learning_training_status').length;
  assert.ok(statuses >= 1, 'the trigger lands on the Training tab, which reads the lane');
  assert.ok(ui.commandsCalled().filter(cmd => cmd === 'learning_training_start').length === 0, 'no run starts from the row itself');
  assert.match(ui.kn('trainer-start-unavailable').textContent, /until the trainer runtime is staged/, 'the row click alone starts nothing — with no runtime the card is honest');
});

test('Training tab with a provisioned runtime: prefilled trigger -> digest check -> start confirm sends exact args; cancel + attach are second-click confirms', async t => {
  const DATASET = {
    kind: 'learning_dataset', schema: 1, dataset_id: 'lds-52211174f0cdb28a',
    base_sha256: '740185b21d2200000000000000000000000000000000000000000000000000aa',
    status: 'ready',
    tokenization: 'unverified (no GGUF tokenizer decoded in this build); character counts only',
    row_count: 2, train_groups: ['conv-1'], eval_groups: ['conv-2'],
    dupe_scan: 'exact-sha-256-only (embedder unavailable)',
    quarantine: [], near_dup_excluded: [], workspace: 'personal',
    created_at: '2026-11-08T13:50:00Z', updated_at: '2026-11-08T13:50:00Z',
  };
  const JOB = {
    kind: 'learning_training_job', schema: 1, job_id: 'ljb-0123456789abcdef',
    dataset_id: 'lds-52211174f0cdb28a',
    base_sha256: '740185b21d2200000000000000000000000000000000000000000000000000aa',
    base_artifact_path: 'C:\\models\\gemma.gguf', workspace: 'personal',
    status: 'training', consented_at: '2026-11-08T14:00:00Z', admission: {},
    serving_template: null, stage_notes: ['runtime verified FULL (31108 entries)'],
    adapter_sha256: null, adapter_path: null, adapter_gguf_sha256: null,
    eval_verdict: null, loss_tail: { event: 'step', step: 12, total: 2000, loss: 3.41 },
    created_at: '2026-11-08T14:00:00Z', updated_at: '2026-11-08T14:05:00Z', finished_at: null,
  };
  const startCalls = [];
  let finishStart;
  let trainerShapeFits = true;
  const lane = {
    runtime: {
      provisioned: true,
      leaf_root: 'C:\\v\\RUNTIMES\\WINDOWS\\TRAIN', python_exe: 'python/python.exe',
      worker_py: 'trainer_worker.py', entries: 31108,
      manifest_sha256: 'f9de61f7dd0c2eb59112b6e1c12c7580c0ea02c9ba9bb766b72bb91380dbfce9',
      python_version: '3.12.10', torch_build: '2.11.0+cu128',
    },
    consent: { present: true, consented_at: '2026-11-08T13:00:00Z', sentence: learning.TRAINING_WORKLOAD_CONSENT_SENTENCE },
    live_job: null,
    poll: { status_changed: false, job_id: '', new_status: '', notes: [], loss_tail: null },
    jobs: [JOB], adapters: [],
    adapters_root: 'C:\\v\\LEARNING\\adapters', datasets: [DATASET], auto_tune_proposal: false,
  };
  const laneReads = [];
  const commands = {
    ...SOURCE_ANSWERS([]),
    learning_dataset_list: () => ({ datasets: [DATASET] }),
    learning_training_status: () => { laneReads.push(1); return structuredClone(lane); },
    learning_model_facts: () => ({
      facts: {
        artifact_path: 'C:\\models\\gemma.gguf',
        base_sha256: '740185b21d2200000000000000000000000000000000000000000000000000aa',
        architecture: 'gemma4', file_type: 12, quant_label: 'q4_k_m',
        tokenizer_ggml_model: 'gemma', tokens_count: 262000, native_context: 32768,
        expert_count: null, read_at: '2026-11-08T15:00:00Z',
      },
    }),
    learning_training_compatibility: () => trainerShapeFits
      ? ({ compatible: true, reason: null })
      : ({ compatible: false, reason: 'embedding_length=3840 does not match trainer hidden_size=1536' }),
    learning_training_start: args => {
      startCalls.push(structuredClone(args));
      return new Promise(resolve => { finishStart = () => resolve({ job: structuredClone(JOB) }); });
    },
    learning_training_cancel: () => ({ cancelRequested: true }),
    learning_adapter_attach: () => ({
      attached: true, note: 'Deletion of a registry entry never erases the weights; the adapter stays on disk until the owner deletes the file.',
      config: { model_path: 'C:\\models\\gemma.gguf', lora_adapter_path: 'C:\\v\\LEARNING\\adapters\\lora-ljb-0123.gguf' },
    }),
  };
  const ui = await mount(t, { commands });
  await ui.click(ui.q('#kn-tab-training'));
  assert.equal(laneReads.length, 1, 'one lane read on open');
  assert.match(ui.kn('trainer-runtime-ok').textContent, /3\.12\.10.*2\.11\.0\+cu128.*31108/, 'the verified runtime facts render');
  // The COMPLETED job in the fixture is replaced per-status; here it is TRAINING:
  assert.ok(ui.commandsCalled().filter(c => c === 'learning_training_start').length === 0, 'no start IPC without clicks');
  // Pick the dataset first, then the digest check compares against it.
  await ui.type(ui.kn('trainer-start-dataset'), 'lds-52211174f0cdb28a');
  await ui.type(ui.kn('trainer-start-artifact'), 'C:\\models\\gemma.gguf');
  await ui.click(ui.kn('trainer-start-check'));
  await ui.flush();
  assert.match(ui.kn('trainer-artifact-check').textContent, /Digest matches this dataset's declared base/, 'the digest check prints the match with the dataset base');
  assert.deepEqual(ui.commandsCalled().filter(c => ['learning_training_compatibility', 'learning_model_facts'].includes(c)).slice(-2), ['learning_training_compatibility', 'learning_model_facts'], 'shape compatibility is checked before the expensive full-file digest');
  // Start: two-step confirm, exact camelCase args.
  await ui.click(ui.kn('trainer-start'));
  assert.equal(startCalls.length, 0, 'the first click confirms nothing');
  assert.ok(ui.kn('trainer-start-confirm-text'), 'the second-click confirm is honest');
  await ui.click(ui.kn('trainer-start-yes'));
  assert.match(ui.kn('trainer-run-progress').textContent, /Checking trainer\/base structural compatibility first.*full verification.*complete model digest/i, 'the UI explains structural preflight and later full verification');
  assert.equal(ui.kn('trainer-start-yes').textContent, 'Verifying…');
  finishStart();
  await ui.flush();
  assert.deepEqual(startCalls, [{
    datasetId: 'lds-52211174f0cdb28a', workspace: 'personal', artifactPath: 'C:\\models\\gemma.gguf',
  }], 'the start sends the exact camelCase args with the dataset OWN workspace');
  trainerShapeFits = false;
  await ui.type(ui.kn('trainer-start-dataset'), 'lds-52211174f0cdb28a');
  await ui.type(ui.kn('trainer-start-artifact'), 'C:\\models\\gemma.gguf');
  const modelFactsBeforeMismatch = ui.commandsCalled().filter(c => c === 'learning_model_facts').length;
  await ui.click(ui.kn('trainer-start-check'));
  assert.match(ui.kn('trainer-artifact-error').textContent, /embedding_length=3840.*hidden_size=1536/, 'an incompatible trainer base is explained without hashing the model');
  assert.equal(ui.commandsCalled().filter(c => c === 'learning_model_facts').length, modelFactsBeforeMismatch, 'shape mismatch skips the full GGUF digest');
});

test('Training runs list: lowercase status contract — passed/rejected gate chips, honest rejection, attach ONLY for a gate-passed run; loss curve renders the real series', async t => {
  const DONE = {
    kind: 'learning_training_job', schema: 1, job_id: 'ljb-aaaaaaaaaaaaaaaa',
    dataset_id: 'lds-52211174f0cdb28a',
    base_sha256: '740185b21d2200000000000000000000000000000000000000000000000000aa',
    base_artifact_path: 'C:\\models\\gemma.gguf', workspace: 'personal',
    status: 'completed', consented_at: '2026-11-08T14:00:00Z', admission: {},
    serving_template: null, stage_notes: ['runtime verified FULL (31108 entries)'],
    adapter_sha256: 'ab', adapter_path: 'C:\\v\\LEARNING\\adapters\\lora-ljb-aaaa.gguf', adapter_gguf_sha256: 'cd',
    eval_verdict: {
      verdict_pass: true, verdict_summary: 'candidate served, baseline rules held',
      rows: [
        { name: 'ttft_ms_median', observed: '412', threshold: '<= 700', pass: true },
        { name: 'tok_s_median', observed: '12.4', threshold: '>= 9', pass: true },
        { name: 'no_leak', observed: '1 hit', threshold: 'exactly 0', pass: false },
      ],
    },
    loss_tail: { event: 'step', step: 12, total: 12, loss: 2.7 },
    created_at: '2026-11-08T14:00:00Z', updated_at: '2026-11-08T14:20:00Z', finished_at: '2026-11-08T14:20:00Z',
  };
  const REJECTED = {
    ...structuredClone(DONE), job_id: 'ljb-bbbbbbbbbbbbbbbb',
    status: 'eval_rejected', adapter_sha256: null, adapter_path: null, adapter_gguf_sha256: null,
    eval_verdict: {
      verdict_pass: false, verdict_summary: 'candidate leaked a forbidden needle',
      rows: [
        { name: 'ttft_ms_median', observed: '409', threshold: '<= 700', pass: true },
        { name: 'no_leak', observed: '2 hits', threshold: 'exactly 0', pass: false },
      ],
    },
    loss_tail: { event: 'step', step: 12, total: 12, loss: 3.76e-8 },
  };
  const TRAINING = {
    ...structuredClone(DONE), job_id: 'ljb-cccccccccccccccc',
    status: 'training', adapter_path: null, adapter_sha256: null, adapter_gguf_sha256: null,
    eval_verdict: null, loss_tail: { event: 'step', step: 6, total: 12, loss: 4.1 },
  };
  const lane = {
    runtime: {
      provisioned: true, leaf_root: 'C:\\v\\RUNTIMES\\WINDOWS\\TRAIN',
      python_exe: 'python/python.exe', worker_py: 'trainer_worker.py', entries: 31108,
      manifest_sha256: 'f9de61f7dd0c2eb59112b6e1c12c7580c0ea02c9ba9bb766b72bb91380dbfce9',
      python_version: '3.12.10', torch_build: '2.11.0+cu128',
    },
    consent: { present: true, consented_at: '2026-11-08T13:00:00Z', sentence: 'x' },
    live_job: null,
    poll: { status_changed: false, job_id: '', new_status: '', notes: [], loss_tail: null },
    jobs: [DONE, REJECTED, TRAINING],
    adapters: [], datasets: [], adapters_root: 'C:\\v\\LEARNING\\adapters', auto_tune_proposal: false,
    loss_histories: {
      'ljb-aaaaaaaaaaaaaaaa': [
        { event: 'start' },
        { event: 'step', step: 0, total: 12, loss: 9.2 },
        { event: 'step', step: 6, total: 12, loss: 4.1 },
        { event: 'step', step: 12, total: 12, loss: 2.7 },
      ],
    },
  };
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([]),
      learning_training_status: () => structuredClone(lane),
      learning_adapter_attach: () => ({
        attached: true, note: 'ok',
        config: { model_path: 'C:\\models\\gemma.gguf', lora_adapter_path: DONE.adapter_path },
      }),
    },
  });
  await ui.click(ui.q('#kn-tab-training'));
  // The lowercase status contract renders BOTH gate outcomes:
  assert.ok(ui.kn('trainer-job-status-ok'), 'the gate-passed run shows the passed chip');
  assert.ok(ui.kn('trainer-job-status-rejected'), 'the gate-rejected run shows the rejected chip');
  // The 2026-11-11 cure: attach is offered for a COMPLETED run and never for rejected.
  const attachButtons = ui.qa('[data-kn="trainer-attach"]');
  assert.equal(attachButtons.length, 1, 'exactly ONE attach offer — the gate-passed run only');
  assert.ok(attachButtons[0].closest('[data-kn="trainer-job"]').textContent.includes('ljb-aaaaaaaaaaaaaaaa'));
  const rejectedItem = ui.kn('trainer-job-status-rejected').closest('[data-kn="trainer-job"]');
  const doneJob = ui.kn('trainer-job-status-ok').closest('[data-kn="trainer-job"]');
  assert.ok(!rejectedItem.textContent.includes('Attach adapter'), 'the rejected run never offers an adapter');
  // Honest rejection sentence (the adapter artifact is gone by contract):
  assert.match(rejectedItem.textContent, /rejected this run — nothing registered/, 'the rejection says what happened');
  assert.match(rejectedItem.textContent, /adapter artifact was deleted/, 'the rejection states the deletion');
  // Measured result line for the gate-passed run survives (regression guard):
  assert.match(doneJob.querySelector('[data-kn="trainer-job-eval"]').textContent, /Measured result: candidate served/, 'the COMPLETED measured-result line renders');
  // Gate honesty: threshold rows render with observed/threshold/result.
  const gates = ui.qa('[data-kn="trainer-job-gate"]');
  assert.equal(gates.length, 2, 'both terminal runs expose their accuracy gate');
  const doneGate = gates.find(g => g.textContent.includes('candidate served, baseline rules held'));
  assert.match(doneGate.querySelector('summary').textContent, /2 of 3 checks passed/, 'the summary counts real rows');
  assert.match(doneGate.textContent, /412.*<= 700.*✓ pass/s, 'a passing row shows observed vs threshold');
  assert.match(doneGate.textContent, /1 hit.*exactly 0.*✕ fail/s, 'a failing row shows the real miss');
  const rejectedGate = gates.find(g => g.textContent.includes('candidate leaked'));
  assert.match(rejectedGate.textContent, /1 of 2 checks passed/, 'the rejected run shows its real gate rows');
  // The learning curve: real series → chart with the final value labeled.
  const chart = doneJob.querySelector('[data-kn="trainer-job-loss-chart"]');
  assert.ok(chart, 'the loss chart renders for the run with a series');
  assert.ok(chart.querySelector('path.kn-chart-line'), 'the chart draws the loss curve (2px series line)');
  assert.match(chart.querySelector('svg').getAttribute('aria-label'), /final loss 2\.70/, 'the chart names the final measured loss');
  assert.match(doneJob.querySelector('[data-kn="trainer-job-loss"]').textContent, /Loss at step 12 of 12: 2\.7/, 'the tail line stays honest');
  // A run whose series never reached 2 points shows NO chart (no invented flat line):
  const trainItem = ui.qa('[data-kn="trainer-job"]').find(el => el.textContent.includes('ljb-cccccccccccccccc'));
  assert.equal(trainItem.querySelector('[data-kn="trainer-job-loss-chart"]'), null, 'no chart without a real series');
});

test('Dataset removal needs a confirm and re-reads fresh; the pools keep their rows', async t => {
  const DATASET = {
    kind: 'learning_dataset', schema: 1, dataset_id: 'lds-52211174f0cdb28a',
    base_sha256: '740185b21d2200000000000000000000000000000000000000000000000000aa',
    status: 'ready',
    tokenization: 'unverified (no GGUF tokenizer decoded in this build); character counts only',
    row_count: 1, train_groups: ['conv-1'], eval_groups: ['conv-2'],
    dupe_scan: 'exact-sha-256-only (embedder unavailable)',
    quarantine: [], near_dup_excluded: [], workspace: 'personal',
    created_at: '2026-11-08T13:50:00Z', updated_at: '2026-11-08T13:50:00Z',
  };
  const removals = [];
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC()]),
      learning_dataset_list: () => ({ datasets: [DATASET] }),
      learning_dataset_remove: args => {
        removals.push(structuredClone(args));
        return { removed: 1 };
      },
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  const item = ui.kns('dataset-item')[0];
  assert.match(item.querySelector('[data-kn="dataset-item-split"]').textContent, /1 rows · 1 training groups · 1 eval groups/);
  await ui.click(item.querySelector('[data-kn="dataset-remove"]'));
  assert.deepEqual(removals, [], 'the remove is confirm-bound');
  assert.ok(ui.kn('dataset-remove-confirm'), 'the confirm appears on screen');
  await ui.click(ui.kn('dataset-remove-no'));
  assert.equal(ui.kn('dataset-remove-confirm'), null, 'Cancel clears the confirm');
  const item2 = ui.kns('dataset-item')[0];
  await ui.click(item2.querySelector('[data-kn="dataset-remove"]'));
  await ui.click(ui.kn('dataset-remove-yes'));
  assert.deepEqual(removals, [{ datasetId: 'lds-52211174f0cdb28a' }], 'the confirm sends the camelCase id');
  assert.equal(ui.kn('dataset-remove-confirm'), null, 'the confirm clears after the removal');
});


test('QLoRA discovery: Learn home opens Training without granting consent or starting a run', async t => {
  const ui = await mount(t, { tab: 'learn', commands: SOURCE_ANSWERS([]) });
  const drawer = ui.q('[data-testid="kn-advanced"]');
  assert.equal(drawer.open, false);
  assert.match(ui.q('[data-testid="kn-learn-training"]').textContent, /QLoRA \/ LoRA Training/);
  assert.equal(ui.ipc('learning_training_status').length, 0);
  await ui.click(ui.q('[data-testid="kn-open-training"]'));
  assert.equal(drawer.open, true);
  assert.equal(ui.q('#kn-tab-training').getAttribute('aria-selected'), 'true');
  assert.ok(ui.kn('training-panel'));
  assert.ok(ui.kn('trainer-runtime-missing'));
  assert.equal(ui.ipc('learning_training_status').length, 1);
  for (const command of ['learning_training_consent_grant', 'learning_source_authorize_training', 'learning_dataset_build', 'learning_training_start', 'learning_adapter_attach']) {
    assert.equal(ui.ipc(command).length, 0, `opening Training never invokes ${command}`);
  }
});

test('QLoRA source permission: explicit grant and revoke keep the consent sentence and never start training', async t => {
  const source = SRC({ source_id: 'qlora-source' });
  const ui = await mount(t, {
    tab: 'learn',
    commands: {
      ...SOURCE_ANSWERS([]),
      learning_source_list: () => ({ sources: [structuredClone(source)] }),
      learning_source_authorize_training: args => { source.training_eligible = args.authorize; return {}; },
    },
  });
  assert.equal(ui.ipc('learning_source_authorize_training').length, 0);
  assert.equal(ui.q('[data-testid="connect-folder-slot"] input[type="checkbox"]').checked, false);
  const toggle = () => ui.q('[data-testid="kn-learn-source-train-qlora-source"]');
  await ui.click(toggle());
  assert.equal(toggle().textContent, 'Remove training permission');
  await ui.click(toggle());
  assert.deepEqual(ui.ipc('learning_source_authorize_training'), [true, false].map(authorize => ({
    sourceId: 'qlora-source', authorize, consentSentence: learning.TRAINING_CONSENT_SENTENCE,
  })));
  for (const command of ['learning_training_consent_grant', 'learning_dataset_build', 'learning_training_start']) {
    assert.equal(ui.ipc(command).length, 0);
  }
});

test('Training tab: one fresh read per open; real-count tiles with denominators; honest trainer status', async t => {
  let reads = 0;
  const summaryDouble = () => {
    reads += 1;
    return {
      material: {
        sources_total: 3, sources_retrieval_enabled: 2, sources_training_eligible: 1,
        sources_personal: 2, sources_company: 1,
        inbox_total: 4, inbox_near_duplicate_flagged: 1,
        corrections_total: 9, corrections_approved: 3,
        preferences_total: 5, skills_total: 6, skills_verified: 2,
        datasets_total: 1, datasets_ready_personal: 1, datasets_ready_company: 0,
        dataset_rows_total: 37, adapters_registered: 0,
      },
      weight_training: {
        status: 'not_provisioned',
        detail: 'Weight training needs the consented trainer provisioning on this machine. Your material is being organized in the rungs above; nothing is simulated.',
      },
    };
  };
  const ui = await mount(t, {
    commands: { ...SOURCE_ANSWERS([]), learning_progress_summary: summaryDouble },
  });
  assert.deepEqual(ui.commandsCalled(), READS, 'the Training tab never reads from another tab');
  await ui.click(ui.q('#kn-tab-training'));
  assert.equal(reads, 1, 'exactly one fresh summary per open');
  assert.match(ui.q('[data-kn="training-explainer"]').textContent, /does not train automatically.*Runtime memory remains separate/i);
  assert.match(ui.q('[data-kn="training-backend-limits"]').textContent, /local CUDA QLoRA only.*CPU QLoRA is disabled.*base-model digest/i);
  assert.match(ui.q('[data-kn="progress-hero-title"]').textContent, /What you have taught so far/);
  assert.equal(ui.q('[data-kn="tile-staged-count"]').textContent, '4');
  assert.equal(ui.q('[data-kn="readiness-corrections-value"]').textContent, '3 of 9 · 33%', 'the integer-floor share with its denominator');
  assert.match(ui.q('[data-kn="sessions-empty"]').textContent, /Nothing is simulated/);
  const callsAfterFirst = ui.commandsCalled().length;
  await ui.click(ui.q('#kn-tab-sources'));
  await ui.click(ui.q('#kn-tab-training'));
  assert.equal(reads, 2, 'a fresh summary every open');
  assert.ok(ui.commandsCalled().length > callsAfterFirst);
});

test('Training tab trainer lane: consent review->confirm sends the EXACT G3 sentence; runtime-missing is honest; runs empty is honest; start card refuses without a runtime', async t => {
  const grants = [];
  const revokes = [];
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([]),
      learning_training_consent_grant: args => { grants.push(structuredClone(args)); return { granted: true }; },
      learning_training_consent_revoke: () => { revokes.push(1); return { revoked: true }; },
      learning_training_status: () => ({
        runtime: { provisioned: false, reason: 'trainer runtime is not provisioned on this machine' },
        consent: { present: false, consented_at: null, sentence: learning.TRAINING_WORKLOAD_CONSENT_SENTENCE },
        live_job: null,
        poll: { status_changed: false, job_id: '', new_status: '', notes: [], loss_tail: null },
        jobs: [], adapters: [], adapters_root: 'C:\\v\\LEARNING\\adapters',
        datasets: [], auto_tune_proposal: false,
      }),
    },
  });
  await ui.click(ui.q('#kn-tab-training'));
  assert.ok(learning.TRAINING_WORKLOAD_CONSENT_SENTENCE.length > 80, 'the G3 sentence is a full sentence');
  assert.match(ui.kn('trainer-runtime-missing').textContent, /Trainer lane:.*not provisioned on this machine.*nothing is simulated/, 'the runtime-missing state is honest');
  assert.match(ui.kn('trainer-runs-empty').textContent, /No run recorded yet/);
  assert.match(ui.kn('trainer-start-unavailable').textContent, /until the trainer runtime is staged/, 'the start card refuses without a runtime');
  // G3: the grant is a second explicit click, and the ack IS the sentence.
  assert.equal(grants.length, 0, 'no consent IPC before the tab opens');
  await ui.click(ui.kn('trainer-consent-review'));
  assert.equal(grants.length, 0, 'the review click alone grants nothing');
  await ui.click(ui.kn('trainer-consent-grant-yes'));
  assert.deepEqual(grants, [{ ack: learning.TRAINING_WORKLOAD_CONSENT_SENTENCE }], 'the ack IS the verbatim G3 sentence, exact camelCase key');
  // The status lane is re-read after the grant so the screen reflects the vault.
  await new Promise(r => setTimeout(r, 60));
  const statuses = ui.commandsCalled().filter(cmd => cmd === 'learning_training_status').length;
  assert.ok(statuses >= 2, 'the lane is re-read after the grant');
  // No interval when nothing is live: one read per render-cycle pass only.
  await new Promise(r => setTimeout(r, 120));
  const statusesNow = ui.commandsCalled().filter(cmd => cmd === 'learning_training_status').length;
  assert.equal(statusesNow, statuses, 'no polling timer runs between live jobs');
});

test('Training tab: an empty lane never shows a percentage; empty state is honest zero counts', async t => {
  const empty = await mount(t, {
    commands: { ...SOURCE_ANSWERS([]), learning_progress_summary: () => ({
      material: {
        sources_total: 0, sources_retrieval_enabled: 0, sources_training_eligible: 0,
        sources_personal: 0, sources_company: 0, inbox_total: 0, inbox_near_duplicate_flagged: 0,
        corrections_total: 0, corrections_approved: 0, preferences_total: 0, skills_total: 0,
        skills_verified: 0, datasets_total: 0, datasets_ready_personal: 0, datasets_ready_company: 0,
        dataset_rows_total: 0, adapters_registered: 0,
      },
      weight_training: {
        status: 'not_provisioned',
        detail: 'Weight training needs the consented trainer provisioning on this machine. Your material is being organized in the rungs above; nothing is simulated.',
      },
    }) },
  });
  await empty.click(empty.q('#kn-tab-training'));
  assert.equal(
    empty.q('[data-kn="readiness-corrections-value"]').textContent,
    'nothing on file yet',
    'an empty lane never shows a percentage'
  );
  assert.equal(empty.q('[data-kn="tile-staged-count"]').textContent, '0');
});

test('UNOONE skills: curated install, legacy entry review, and no user ZIP upload control', async t => {
  const entry = {
    kind: 'imported_skill', schema: 1, skill_key: `isk-${'a'.repeat(64)}`,
    catalog_id: 'unoone.web-research', name: 'web-research', version: '0.1.0',
    category: 'research', description: 'Research current information with citations.',
    requested_capabilities: ['web.search', 'web.read'],
    capability_mapping: 'unresolved; map to real ToolManifest IDs',
    unavailable_capabilities: [],
    origin: 'imported_bundle', source_run_count: 0, observed_tool_ids: [],
    content: '---\nname: web-research\n---\n# Web Research',
    content_sha256: 'b'.repeat(64), bundle_sha256: 'c'.repeat(64),
    status: 'candidate', approval_sha256: null,
    imported_at: '2026-12-02T12:00:00Z', approved_at: null, updated_at: '2026-12-02T12:00:00Z',
  };
  const autoSkillEntry = {
    ...structuredClone(entry),
    skill_key: `isk-${'d'.repeat(64)}`,
    catalog_id: 'unoone.autoskill.open-calculator',
    name: 'auto-calculator',
    origin: 'auto_skill',
    source_run_count: 3,
    observed_tool_ids: ['computer.act', 'math.eval'],
    content: '---\nname: auto-calculator\ndescription: Open Calculator and evaluate a user-requested expression.\n---\n\n# Calculator workflow\n1. Open Calculator.\n2. Enter the expression and read back the result.',
  };
  let listed = [structuredClone(entry), autoSkillEntry];
  const approvals = [];
  const procedureSaves = [];
  const autoBuilds = [];
  let failAutoBuild = false;
  const builtinInstalls = [];
  let finishBuiltinInstall;
  const pendingBuiltinInstall = new Promise(resolve => { finishBuiltinInstall = resolve; });
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([]),
      learning_skill_list: () => ({ skills: [] }),
      learning_skill_save: args => {
        procedureSaves.push(structuredClone(args));
        return { skill: SKILL({ title: args.title, steps: args.steps }) };
      },
      learning_skill_catalog_list: () => ({ skills: structuredClone(listed) }),
      learning_skill_catalog_approve: args => {
        approvals.push(structuredClone(args));
        listed = [{ ...entry, status: 'approved_guidance', approval_sha256: entry.content_sha256, approved_at: '2026-12-02T12:01:00Z', updated_at: '2026-12-02T12:01:00Z' }];
        return { skill: listed[0] };
      },
      learning_skill_builtin_install: () => {
        builtinInstalls.push({});
        return builtinInstalls.length === 1
          ? pendingBuiltinInstall
          : { added: 0, enabled: 0, already_enabled: 24, total: 24 };
      },
      learning_skill_autobuild: args => {
        autoBuilds.push(structuredClone(args));
        if (failAutoBuild) throw new Error('history index unavailable');
        return { created: 1, suggestions: 1, history_records_scanned: 10 };
      },
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  assert.match(ui.kn('skill-catalog-explainer').textContent, /tools actually available/);
  assert.match(ui.kn('skill-catalog-explainer').textContent, /External skill uploads are not available/);
  assert.match(ui.kn('skill-updates-note').textContent, /replaces older UNOONE-owned versions only after the new guidance is enabled/);
  assert.match(ui.kn('builtin-skill-install').textContent, /Install or update UNOONE core skills/);
  assert.equal(ui.container.querySelector('[data-kn="skill-pack-path"]'), null);
  assert.equal(ui.container.querySelector('[data-kn="skill-pack-import"]'), null);
  assert.doesNotMatch(ui.text(), /Add another skill bundle|Import candidates/);
  assert.ok(ui.kn('builtin-skill-install'));
  assert.match(ui.kn('builtin-skill-scope').textContent, /model-neutral procedures, not extra tools/);
  assert.match(ui.kn('autoskill-provenance').textContent, /only when every observed tool is available for the current run/);
  assert.match(ui.kn('autoskill-provenance').textContent, /approval does not create or enable tools/);
  await ui.click(ui.kn('autoskill-create-procedure'));
  assert.equal(ui.kn('skill-title').value, 'AutoSkill: auto calculator');
  assert.equal(ui.kn('skill-steps').value, '# Calculator workflow\n1. Open Calculator.\n2. Enter the expression and read back the result.');
  assert.deepEqual(procedureSaves, [], 'creating the editable draft only fills the existing editor; it does not write to the vault');
  assert.match(ui.text(), /AutoSkill record remains unchanged/);
  await ui.click(ui.kn('skill-save'));
  assert.deepEqual(procedureSaves, [{
    title: 'AutoSkill: auto calculator',
    steps: '# Calculator workflow\n1. Open Calculator.\n2. Enter the expression and read back the result.',
  }], 'only the existing explicit save action persists an editable user procedure');
  await ui.click(ui.kn('builtin-skill-install'));
  assert.deepEqual(builtinInstalls, [{}]);
  assert.equal(ui.kn('builtin-skill-install').disabled, true);
  assert.equal(ui.kn('builtin-skill-install').getAttribute('aria-busy'), 'true');
  assert.match(ui.kn('core-skill-install-feedback').textContent, /Installing core skills/);
  assert.ok(ui.kn('core-skill-install-feedback').querySelector('.kn-skill-install-progress'), 'pending state has a visible animated progress bar');
  finishBuiltinInstall({ added: 24, enabled: 24, already_enabled: 0, total: 24 });
  await ui.wait(0);
  assert.equal(ui.kn('builtin-skill-install').getAttribute('aria-busy'), 'false');
  assert.match(ui.kn('core-skill-install-feedback').textContent, /24 currently enabled · 24 total/);
  assert.match(ui.kn('core-skill-install-feedback').textContent, /24 added or updated · 0 already current/);
  assert.match(ui.text(), /UNOONE core skills: 24 currently enabled, 24 newly enabled, 0 already current, 24 added or updated/);
  await ui.click(ui.kn('builtin-skill-install'));
  await ui.wait(0);
  assert.deepEqual(builtinInstalls, [{}, {}]);
  assert.match(ui.kn('core-skill-install-feedback').textContent, /24 currently enabled · 24 total/);
  assert.match(ui.kn('core-skill-install-feedback').textContent, /0 added or updated · 24 already current/);
  assert.match(ui.text(), /UNOONE core skills: 24 currently enabled, 0 newly enabled, 24 already current, 0 added or updated/);
  assert.match(ui.kn('imported-skill-title').textContent, /candidate/);
  assert.ok(ui.kn('imported-skill-approve'));
  await ui.click(ui.kn('imported-skill-approve'));
  assert.deepEqual(approvals, [], 'review does not enable guidance');
  assert.ok(ui.kn('catalog-approval-review').textContent.includes(entry.content));
  await ui.click(ui.kn('catalog-approve-no'));
  assert.deepEqual(approvals, []);
  await ui.click(ui.kn('imported-skill-approve'));
  await ui.click(ui.kn('catalog-approve-yes'));
  assert.deepEqual(approvals, [{ skillKey: entry.skill_key, expectedRevision: entry.updated_at }]);
  assert.match(ui.kn('imported-skill-title').textContent, /approved_guidance/);
  await ui.click(ui.kn('imported-skill-remove'));
  await ui.click(ui.button('Keep it'));
  assert.deepEqual(ui.ipc('learning_skill_catalog_remove'), []);
  await ui.click(ui.kn('imported-skill-remove'));
  await ui.click(ui.button('Confirm remove'));
  assert.deepEqual(ui.ipc('learning_skill_catalog_remove'), [{ skillKey: entry.skill_key, expectedRevision: listed[0].updated_at }]);
  assert.match(ui.kn('autoskill-status').textContent, /raw request text, arguments, page text, outputs, and model identity/);
  assert.match(ui.kn('autoskill-consent-label').textContent, /No private document contents are read/);
  assert.equal(ui.kn('autoskill-build').disabled, true, 'history review needs explicit one-time consent');
  await ui.click(ui.kn('autoskill-consent'));
  assert.equal(ui.kn('autoskill-build').disabled, false);
  await ui.click(ui.kn('autoskill-build'));
  assert.deepEqual(autoBuilds, [{ allowHistoryAnalysis: true }]);
  assert.match(ui.text(), /scanned 10 recent records and found 1 pattern with at least three distinct completed inputs/);
  assert.equal(ui.kn('autoskill-consent').checked, false, 'one-time consent resets after the scan');
  failAutoBuild = true;
  await ui.click(ui.kn('autoskill-consent'));
  await ui.click(ui.kn('autoskill-build'));
  await ui.wait(0);
  assert.deepEqual(autoBuilds, [{ allowHistoryAnalysis: true }, { allowHistoryAnalysis: true }]);
  assert.equal(ui.kn('autoskill-consent').checked, false, 'one-time consent also resets after a failed scan');
  assert.match(ui.text(), /Could not build AutoSkill drafts: history index unavailable/);
});

test('Imported skill catalog: requirements without a host ToolManifest cannot be enabled', async t => {
  const unavailable = {
    kind: 'imported_skill', schema: 1, skill_key: `isk-${'d'.repeat(64)}`,
    catalog_id: 'unoone.unsupported-email', name: 'email-management', version: '0.1.0',
    category: 'communication', description: 'Manage email with user review.',
    requested_capabilities: ['mail.read', 'mail.send'],
    capability_mapping: 'unresolved; map to real ToolManifest IDs',
    unavailable_capabilities: ['mail.send'],
    origin: 'imported_bundle', source_run_count: 0, observed_tool_ids: [],
    content: '---\nname: email-management\n---\n# Email Management',
    content_sha256: 'e'.repeat(64), bundle_sha256: 'f'.repeat(64),
    status: 'candidate', approval_sha256: null,
    imported_at: '2026-12-02T12:00:00Z', approved_at: null, updated_at: '2026-12-02T12:00:00Z',
  };
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([]),
      learning_skill_list: () => ({ skills: [] }),
      learning_skill_catalog_list: () => ({ skills: [unavailable] }),
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  assert.match(ui.kn('skill-unavailable-capabilities').textContent, /mail\.send/);
  assert.equal(ui.kn('imported-skill-approve').disabled, true);
});

test('Built-in skill installer reports a locked vault and does not claim installation', async t => {
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([]),
      learning_skill_list: () => ({ skills: [] }),
      learning_skill_catalog_list: () => ({ skills: [], locked: true }),
      learning_skill_builtin_install: () => { throw new Error('Unlock the vault before installing core skills'); },
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  await ui.click(ui.kn('builtin-skill-install'));
  assert.match(ui.text(), /Could not install or update UNOONE core skills: Unlock the vault/);
  assert.equal(ui.kn('core-skill-install-feedback').getAttribute('role'), 'alert');
  assert.match(ui.kn('core-skill-install-feedback').textContent, /Skills could not be installed/);
  assert.doesNotMatch(ui.text(), /core skills: \d+ enabled/);
});

test('Knowledge library search filters lists locally and opens only matching collapsible groups', async t => {
  const imported = {
    kind: 'imported_skill', schema: 1, skill_key: `isk-${'a'.repeat(64)}`,
    catalog_id: 'unoone.email-management', name: 'email-management', version: '0.1.0',
    category: 'communication', description: 'Review connected email safely.',
    requested_capabilities: ['mail.read'], capability_mapping: 'resolved',
    unavailable_capabilities: [], origin: 'curated_builtin', source_run_count: 0,
    observed_tool_ids: ['mail.read'], content: '# Email management',
    content_sha256: 'b'.repeat(64), bundle_sha256: 'c'.repeat(64), status: 'enabled',
    approval_sha256: null, imported_at: '2026-12-02T12:00:00Z', approved_at: null,
    updated_at: '2026-12-02T12:00:00Z',
  };
  const ui = await mount(t, {
    commands: {
      ...SOURCE_ANSWERS([SRC({ source_id: 'project-notes', label: 'Project notes', root: String.raw`C:\Users\alexa\Desktop\Project notes` })]),
      learning_skill_catalog_list: () => ({ skills: [structuredClone(imported)] }),
    },
  });
  await ui.click(ui.q('#kn-tab-sources'));
  assert.equal(ui.kn('accordion-sources').open, false, 'large source groups start collapsed');
  assert.equal(ui.kn('accordion-skills').open, false, 'skills start collapsed');
  assert.equal(ui.kn('library-search-input').getAttribute('type'), 'search');
  assert.match(ui.kn('library-search-description').textContent, /does not scan folders or change data/);

  await ui.type(ui.kn('library-search-input'), 'email-management');
  assert.equal(ui.kn('accordion-skills').open, true, 'a matching skill group opens automatically');
  assert.equal(ui.kn('accordion-skills').hidden, false);
  assert.equal(ui.kn('accordion-sources').hidden, true, 'unmatched groups are hidden during search');
  assert.ok(ui.kn('imported-skill-title'), `matching imported skill should be visible; rendered text: ${ui.text().slice(-900)}`);
  assert.equal(ui.kn('imported-skill-title').textContent.includes('email-management'), true);
  assert.match(ui.kn('library-search-summary').textContent, /1 matches across 1 lists/);

  await ui.type(ui.kn('library-search-input'), 'Project notes');
  assert.equal(ui.kn('accordion-sources').open, true, 'searching a source opens its group');
  assert.equal(ui.kn('source-row').textContent.includes('Project notes'), true);
  assert.equal(ui.kn('accordion-skills').hidden, true, 'the nonmatching skill group is hidden');
  assert.deepEqual(mutations(ui), [], 'searching only changes the local view and makes no vault writes');

  await ui.click(ui.kn('library-search-clear'));
  assert.equal(ui.kn('library-search-input').value, '');
  assert.equal(ui.kn('accordion-skills').hidden, false, 'clearing restores the complete grouped library');
});

test('Skills copy/paste: untrusted preview, explicit manual save, no overwrite, no approval or plaintext before review', async t => {
  const skills = [SKILL({ status: 'verified', workspace: 'company' })];
  const ui = await mount(t, { commands: {
    ...SOURCE_ANSWERS([]),
    learning_skill_list: () => ({ skills: structuredClone(skills) }),
    learning_skill_save: args => {
      const skill = SKILL({ ...args, skill_id: 'new' });
      skills.push(skill);
      return { skill };
    },
  } });
  await ui.click(ui.q('#kn-tab-sources'));
  await ui.click(ui.kn('skill-export'));
  assert.match(ui.kn('skill-export-review').textContent, /unencrypted text/);
  assert.equal(ui.kn('skill-export-output'), null);
  await ui.click(ui.kn('skill-export-show'));
  const exported = ui.kn('skill-export-output').value;
  const packet = { format: 'unoone.procedure.v1', title: SKILL().title, steps: SKILL().steps };
  assert.deepEqual(JSON.parse(exported), packet);
  await ui.click(ui.kn('skill-export-close'));
  assert.equal(ui.kn('skill-export-output'), null);
  await ui.type(ui.kn('skill-title'), 'Unsaved work');
  await ui.click(ui.kn('skill-import').querySelector('summary'));
  const paste = async raw => {
    await ui.type(ui.kn('skill-import-input'), raw);
    await ui.click(ui.kn('skill-import-preview'));
  };
  await paste(exported);
  assert.equal(ui.kn('skill-import-save').disabled, true);
  await paste(JSON.stringify({ ...packet, status: 'verified' }));
  assert.ok(ui.kn('skill-import-error'));
  assert.equal(ui.kn('skill-import-save'), null);
  await paste(JSON.stringify({ ...packet, title: 'Weekly plan' }));
  assert.ok(ui.kn('skill-import-review').textContent.includes(packet.steps));
  assert.deepEqual(ui.ipc('learning_skill_save'), []);
  await ui.type(ui.kn('skill-import-input'), 'changed');
  assert.equal(ui.kn('skill-import-save'), null, 'edits invalidate review');
  await paste(JSON.stringify({ ...packet, title: 'Weekly plan' }));
  await ui.click(ui.kn('skill-import-save'));
  assert.deepEqual(ui.ipc('learning_skill_save'), [{ title: 'Weekly plan', steps: packet.steps }]);
  assert.deepEqual(ui.ipc('learning_skill_verify'), []);
  assert.deepEqual(ui.ipc('learning_skill_revise'), []);
  assert.deepEqual(ui.ipc('learning_skill_catalog_approve'), []);
  assert.equal(ui.kn('skill-title').value, 'Unsaved work');
  assert.equal(ui.kn('skill-import-input').value, '');
  await ui.click(ui.kn('skill-review-filter'));
  assert.equal(ui.kns('skill-item').length, 1);
  assert.match(ui.kn('skill-item').textContent, /Weekly plan/);
});

test('Skills failures: retry not false empty, full attestation text, stale approval reload and stale revision blocked', async t => {
  let reads = 0;
  let item = SKILL({ steps: 'Review. '.repeat(30) + 'Final check.' });
  const ui = await mount(t, { commands: {
    ...SOURCE_ANSWERS([]),
    learning_skill_list: () => {
      if (!reads++) throw new Error('vault unavailable');
      return { skills: [structuredClone(item)] };
    },
    learning_skill_verify: () => {
      item = SKILL({ updated_at: 'second revision' });
      throw new Error('revision conflict');
    },
  } });
  await ui.click(ui.q('#kn-tab-sources'));
  assert.match(ui.kn('skill-load-error').textContent, /vault unavailable/);
  assert.equal(ui.kn('skill-empty'), null);
  await ui.click(ui.button('Retry procedures'));
  await ui.click(ui.kn('skill-verify'));
  assert.match(ui.kn('skill-verify-confirm').textContent, /Final check/);
  await ui.click(ui.kn('skill-verify-confirm-button'));
  assert.match(ui.text(), /revision conflict/);
  assert.equal(ui.kn('skill-verify-confirm'), null);
  assert.match(ui.kn('skill-revision').textContent, /second revision/);
  await ui.click(ui.kn('skill-revise'));
  item = SKILL({ updated_at: 'third revision' });
  await ui.click(ui.button('Refresh skills'));
  assert.equal(ui.kn('skill-save').disabled, true);
  assert.deepEqual(ui.ipc('learning_skill_revise'), []);
});

test('reviewed removal carries the displayed revision and current owner scope',async t=>{
 const id='owner-default-units-v1'; const scope='f'.repeat(64);
 const ui=await mount(t,{commands:{...SOURCE_ANSWERS([SRC()]),learning_preference_list:()=>({preferences:[PRE({pref_id:id,source:'owner_reviewed_v1',content:'units: metric'})],review_scope:scope}),learning_preference_remove:()=>({removed:true})}});
 await ui.click(ui.q('#kn-tab-sources'));await ui.click(ui.kn('pref-remove'));
 assert.deepEqual(ui.ipc('learning_preference_remove'),[]);await ui.click(ui.button('Confirm remove'));
 assert.deepEqual(ui.ipc('learning_preference_remove'),[{prefId:`${id}|${scope}`}]);
});

const savedExchange = {
  id: 'latest', timestamp: new Date(2026, 1, 1, 14, 30).toISOString(), session_id: '4ac30ea7-7814-4895-acd1-9ff473555c45',
  user_message: 'What is 17 plus 25?', assistant_message: '42',
};

test('Memory opens saved exchanges first, locally dated, and reopens the exact original chat', async t => {
  let opened;
  const ui = await mount(t, { component: 'memory', props: { onOpenThread: id => { opened = id; } },
    commands: { recall_chat_memory: () => ({ turns: [savedExchange], more: false }) } });
  assert.deepEqual(ui.commandsCalled(), ['recall_chat_memory']);
  assert.deepEqual(ui.ipc('recall_chat_memory')[0], { limit: 25, browse: { query: '', before: null } });
  assert.equal(ui.q('h3').textContent, savedExchange.user_message);
  assert.equal(ui.q('.saved-exchange p').textContent, '42');
  assert.match(ui.q('time').textContent, / · /);
  assert.equal(ui.q('time').getAttribute('datetime'), savedExchange.timestamp);
  assert.equal(ui.text().includes(savedExchange.session_id), false);
  await ui.click(ui.button('Open chat'));
  assert.equal(opened, savedExchange.session_id);
});

test('Memory searches older replies, supports paging and discards stale results', async t => {
  let release;
  const slow = new Promise(resolve => { release = resolve; });
  const ui = await mount(t, { component: 'memory', commands: {
    recall_chat_memory: ({ browse: {query, before} }) => {
      if (query === 'old') return slow;
      if (before) return { turns: [{ ...savedExchange, id: 'earlier', assistant_message: 'Earlier: ' + query }], more: false };
      return { turns: [{ ...savedExchange, user_message: query || 'Most recent' }], more: true };
    },
  } });
  const input = ui.byLabel('Search questions and replies');
  await ui.type(input, 'old');
  await ui.wait(380);
  await ui.type(input, ' दिल्ली ');
  await ui.wait(380);
  assert.equal(ui.q('h3').textContent, 'दिल्ली');
  release({ turns: [], more: false });
  await ui.flush();
  assert.equal(ui.q('h3').textContent, 'दिल्ली');
  await ui.click(ui.button('Older exchanges'));
  assert.deepEqual(ui.ipc('recall_chat_memory').at(-1).browse, { query: 'दिल्ली', before: 'latest' });
  assert.equal(ui.q('.saved-exchange p').textContent, 'Earlier: दिल्ली');
  await ui.click(ui.button('Newer exchanges'));
  assert.equal(ui.q('h3').textContent, 'दिल्ली');
  assert.deepEqual(ui.commandsCalled().filter(c => c !== 'recall_chat_memory'), []);
});

test('Memory refreshes after a completed turn and keeps the vault activity view separate', async t => {
  let turns = [];
  const ui = await mount(t, { component: 'memory', memories: [
    { id:'record', title:'raw-id', memory_type:'memory', created_at:'1800000000', preview:'{"kind":"imported_skill","name":"calendar","internal":"hidden"}' },
  ], commands: { recall_chat_memory: () => ({ turns, more: false }) } });
  assert.match(ui.text(), /No saved conversations/);
  turns = [{ ...savedExchange, assistant_message: 'A'.repeat(600) }];
  await ui.click(ui.button('Refresh'));
  assert.equal(ui.q('h3').textContent, savedExchange.user_message);
  await ui.click(ui.button('Read full exchange'));
  assert.equal(ui.button('Show less').getAttribute('aria-expanded'), 'true');
  await ui.click(ui.button('Vault search'));
  assert.match(ui.text(), /Installed skill/);
  assert.match(ui.text(), /calendar/);
  assert.doesNotMatch(ui.text(), /internal|raw-id|17 plus 25|Invalid Date/);
  await ui.click(ui.button('Conversations'));
  assert.equal(ui.q('h3').textContent, savedExchange.user_message);
});

test('Memory does not display stale messages when the vault becomes unavailable', async t => {
  let unlocked = true;
  const ui = await mount(t, { component: 'memory', commands: {
    recall_chat_memory: () => { if (!unlocked) throw new Error('private path'); return { turns: [savedExchange], more:false }; },
  } });
  unlocked = false;
  await ui.click(ui.button('Refresh'));
  assert.match(ui.q('[role="alert"]').textContent, /unlocked/);
  assert.doesNotMatch(ui.text(), /private path|17 plus 25/);
});

test('Memory follows new chat commits while open and retains the active filter', async t => {
  let turns = [];
  const ui = await mount(t, { component: 'memory', props: { revision: 0 },
    commands: { recall_chat_memory: () => ({ turns, more: false }) } });
  await ui.type(ui.byLabel('Search questions and replies'), '25');
  await ui.wait(380);
  assert.match(ui.text(), /No saved questions/);
  turns = [{ ...savedExchange, timestamp: new Date().toISOString() }];
  await ui.updateProps({ revision: 1 });
  assert.equal(ui.ipc('recall_chat_memory').at(-1).browse.query, '25');
  assert.match(ui.q('time').textContent, /Today · /);
  assert.equal(ui.q('h3').textContent, savedExchange.user_message);
});
