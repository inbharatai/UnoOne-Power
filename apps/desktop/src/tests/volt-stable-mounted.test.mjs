// Mounted production views; all native responses are synthetic. No native evidence.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

process.env.CHAT_VIEW_TEST_TOOL_ROOT ||= fileURLToPath(new URL('../../../../../test-tools/', import.meta.url));
// Set before importing either bundle: CommonJS otherwise defaults to lab mode.
globalThis.__LAB_CONTROLS__ = false;
const { mount, act } = await import('./knowledge-harness.mjs');
const { mountChat, reply, deferred } = await import('./chat-view-harness.mjs');
delete globalThis.__LAB_CONTROLS__;

async function learn(t, commands) {
  const ui = await mount(t, { tab: 'learn', commands: {
    learning_source_list: () => ({ sources: [{ source_id: 'units', label: 'Unit guide', root: '/mock/units',
      workspace: 'personal', training_eligible: false, include_in_retrieval: true }] }),
    ...commands,
  } });
  const sourceCard = ui.q('[data-testid="kn-learn-source-card"]');
  assert.match(sourceCard.textContent, /Unit guide/);
  assert.match(sourceCard.textContent, /readable/);
  assert.equal(ui.q('[data-testid^="kn-learn-source-train-"]').textContent.trim(), 'Allow for training prep');
  assert.equal(ui.q('#kn-tab-training').getAttribute('aria-selected'), 'false');
  assert.ok(!ui.q('#kn-panel-training'), 'training panel stays closed');
  assert.deepEqual(ui.commandsCalled().filter(c => !['knowledge_status','knowledge_list','learning_source_list'].includes(c)), []);
  return ui;
}

test('stable LocalReference: only explicit trimmed questions; ignore superseded success and cleared failure', async t => {
  const old = deferred(), cleared = deferred();
  const responses = [old.promise, '<img src=x> synthetic citation', cleared.promise];
  const ui = await learn(t, { local_reference: () => responses.shift() });
  const field = ui.byLabel('Local question');
  const status = () => ui.q('[aria-label="Check local knowledge"] [role=status]').textContent;
  const ask = async text => {
    await ui.type(field, text);
    await ui.click(ui.button('Check locally'));
  };
  await ui.type(field, '   ');
  assert.ok(ui.button('Check locally').disabled);
  await ask('  first  ');
  assert.ok(ui.button('Checking…').disabled);
  await ask('replacement');
  assert.equal(status(), '<img src=x> synthetic citation');
  assert.ok(!ui.q('[aria-label="Check local knowledge"] img'));
  await act(async () => old.resolve('obsolete'));
  assert.equal(status(), '<img src=x> synthetic citation');
  await ask('third');
  assert.equal(status(), '');
  await ui.click(ui.button('Clear'));
  await act(async () => cleared.reject(Error('obsolete error')));
  assert.equal(field.value, '');
  assert.equal(status(), '');
  assert.deepEqual(ui.ipc('local_reference'), ['first','replacement','third'].map(query => ({query})));
});

test('stable LocalReference: current failure redacts raw IPC details', async t => {
  const ui = await learn(t, { local_reference: () => { throw Error('mock-private-path'); } });
  await ui.type(ui.byLabel('Local question'), 'Which units?');
  await ui.click(ui.button('Check locally'));
  assert.match(ui.text(), /No verified result/);
  assert.doesNotMatch(ui.text(), /mock-private-path/);
  assert.equal(ui.button('Check locally').disabled, false);
});

const preview = {
  preview_only: true, execution_authorized: false,
  dataset: { candidates: 5, procedures: 3, corrections: 2, quarantined: 1, exact_duplicates: 0, failed_gates: ['split missing'] },
  smartvm: { worker_matches_manifest: true, capacity: { fits: false } },
  lora: { registered: 2 }, qlora: { backend: 'mock', min_free_vram_gib: 8, runtime: { hot_verified: false } },
};
async function compute(t, commands) {
  const ui = await learn(t, commands);
  const summary = ui.qa('summary').find(s => s.textContent === 'Local learning and compute readiness');
  await ui.click(summary);
  assert.ok(summary.parentElement.open);
  assert.deepEqual(ui.ipc('learning_compute_preview'), []);
  return { ui, summary, panel: summary.parentElement, click: label => ui.click(ui.button(label)) };
}

test('stable ComputePreview: shows counts without authorization and drops unsafe or incomplete refreshes', async t => {
  const queue = [preview, {...preview, execution_authorized: true}, {...preview, preview_only: false}, {...preview, qlora: {}}];
  const { ui, click, panel } = await compute(t, { learning_compute_preview: () => queue.shift() });
  const start = ui.calls.length;
  await click('Check local readiness');
  for (const text of [/No job started/, /5 candidates/, /split missing/, /2 registered/, /No training authorization/, /Capacity not confirmed/, /No execution granted/]) assert.match(panel.textContent, text);
  for (let i = 0; i < 3; ++i) {
    await click('Check local readiness');
    assert.match(panel.textContent, /Unable to check/);
    assert.ok(!panel.querySelector('dl'));
  }
  assert.deepEqual(ui.commandsCalled().slice(start), Array(4).fill('learning_compute_preview'));
});

test('stable ComputePreview: closing discards pending preview; revoke and stop require distinct confirmations', async t => {
  const pending = deferred();
  const { ui, click, panel, summary } = await compute(t, {
    learning_compute_preview: () => pending.promise,
    learning_training_consent_revoke: () => null, learning_training_cancel: () => null,
  });
  await click('Check local readiness');
  await ui.click(summary);
  assert.equal(panel.open, false);
  await ui.wait(0); // details toggle is queued by JSDOM
  await act(async () => pending.resolve(preview));
  await ui.click(summary);
  assert.ok(!panel.querySelector('dl'));
  assert.equal(panel.querySelector('[role=status]').textContent, '');
  const start = ui.calls.length;
  const revoke = 'Revoke training consent', stop = 'Stop an active training job';
  window.confirm = () => false;
  await click(revoke); await click(stop);
  assert.deepEqual(ui.commandsCalled().slice(start), []);
  const prompts = [];
  window.confirm = text => { prompts.push(text); return true; };
  await click(revoke);
  assert.match(panel.textContent, /Running jobs require separate cancellation/);
  assert.deepEqual(ui.commandsCalled().slice(start), ['learning_training_consent_revoke']);
  await click(stop);
  assert.match(panel.textContent, /Cancellation requested/);
  assert.match(prompts[0], /does not stop/);
  assert.match(prompts[1], /cancellation/);
  assert.deepEqual(ui.commandsCalled().slice(start), ['learning_training_consent_revoke','learning_training_cancel']);
});

test('stable ChatView: knowledge readback and withdrawal hold prevent implicit follow-ups, archive and auto-speech', async t => {
  const named = 'Check my local source for glacier units';
  let withdrawn = false;
  const ui = await mountChat(t, { turns: [], fullAccess: false,
    commands: { detect_vault: () => ({detected: true, vault_root: '/mock'}), speech_asr_serves: () => true,
      synthesize_speech: () => { throw Error('synthetic audio unavailable'); } },
    harness: ({message}) => message === named ? {
      ...reply(withdrawn ? 'Source withdrawn; no current evidence.' : 'Private glacier citation 332.'),
      route_reason: 'local_knowledge_readback',
    } : reply('Public response'),
  });
  await ui.click(ui.container.querySelector('[data-testid="chat-controls-summary"]'));
  const voice = [...ui.container.querySelectorAll('label')].find(el => el.textContent.includes('Speak replies aloud'));
  await ui.click(voice.querySelector('input'));
  assert.equal(voice.querySelector('input').checked, true);
  assert.equal(ui.dom.window.localStorage.getItem('unoone.autoSpeak'), 'on');
  await ui.send(named);
  assert.match(ui.text(), /Private glacier citation 332/);
  withdrawn = true;
  for (const [i, followup] of ['Is that still current?', 'yes, continue'].entries()) {
    if (i === 1) {
      await ui.send(named);
      assert.match(ui.text(), /Source withdrawn/);
      assert.deepEqual(ui.ipc('harness_chat')[1].conversationHistory, []);
    }
    await ui.send(followup, {enter: true});
    assert.match(ui.text(), /name the subject again/);
    assert.equal(ui.ipc('harness_chat').length, i + 1);
    for (const command of ['save_chat_turn','synthesize_speech','agent_chat','provider_request','recall_semantic_turns']) assert.deepEqual(ui.ipc(command), [], command);
  }
  await ui.send('Describe the solar system');
  assert.deepEqual(ui.ipc('harness_chat')[2].conversationHistory, []);
  assert.equal(ui.ipc('save_chat_turn').length, 1);
  assert.equal(ui.ipc('synthesize_speech').length, 1);
});
