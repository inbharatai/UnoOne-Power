import assert from 'node:assert/strict';
import { test } from 'node:test';
globalThis.__LAB_CONTROLS__ = false;
const { mount, taskFixture, itemsFixture, statusFixture } = await import('./assistant-harness.mjs');
delete globalThis.__LAB_CONTROLS__;
const required = ['gmail', 'calendar'].map(name => `https://www.googleapis.com/auth/${name}.readonly`);
const view = { configured: true, account: 'owner@example.invalid', binding: 'session-one', scopes: required, required };
const inbox = { view, used: required[0], rows: ['<img src=x> review invoice'] };
const agenda = { view, used: required[1], rows: ['2030-06-01 · Planning', '2030-06-03 · Launch'] };
async function open(t, replies) {
  const ui = await mount(t, {
    status: statusFixture({ paused: true, model_status: 'UNLOADED', connected_email: false }),
    items: itemsFixture([taskFixture({ title: 'Call Sam', due: '2030-06-02T13:00:00Z' }), taskFixture({ id: '2', state: 'done', title: 'Old task' })]),
    commands: { safe_account: () => { const next = replies.shift(); return typeof next === 'function' ? next() : next; } },
  });
  const click = name => ui.click(ui.byTestId(`brief-${name}`));
  const text = () => ui.byTestId('assistant-briefing')?.textContent ?? '';
  await click('toggle');
  assert.deepEqual(ui.ipc('safe_account'), []);
  assert.match(text(), /Not checked.*Call Sam/);
  assert.doesNotMatch(text(), /Old task/);
  await click('inspect');
  return { ui, click, text };
}

test('local-first briefing combines only explicitly approved snapshots, inert and session-only', async t => {
  const { ui, click, text } = await open(t, [{ view }, inbox, agenda]);
  await click('inbox');
  assert.match(text(), /Partial briefing.*<img src=x>/);
  assert.equal(ui.byTestId('assistant-briefing').querySelector('img'), null);
  await click('agenda');
  assert.match(text(), /Both online snapshots included.*Planning.*Call Sam.*Launch.*review invoice/);
  assert.deepEqual(ui.ipc('safe_account'), ['inspect','inbox','agenda'].map(action => ({request: action === 'inspect' ? {action} : {action,binding:view.binding}})));
  await click('toggle'); await click('toggle');
  assert.doesNotMatch(ui.container.textContent, /review invoice|Planning|owner@/);
  assert.doesNotMatch(JSON.stringify(ui.dom.window.localStorage), /review invoice|Planning|owner@/);
  for (const cmd of ['provider_request','harness_chat','assistant_add_item','assistant_derive_now']) assert.equal(ui.ipc(cmd).length, 0);
});

test('missing scope disables a source; a successful empty sample is not an unread source', async t => {
  const limited = { ...view, scopes: [required[0]] };
  const { ui, click, text } = await open(t, [{ view: limited }, { ...inbox, view: limited, rows: [] }]);
  assert.ok(ui.byTestId('brief-agenda').disabled);
  await click('inbox');
  assert.match(text(), /0 returned.*Required access unavailable.*Partial briefing/);
  assert.equal(ui.ipc('safe_account').length, 2);
});

test('decline, malformed and failed retry never masquerade as empty or erase other approved source', async t => {
  const { click, text } = await open(t, [{ view }, inbox, () => Promise.reject('Read declined'), agenda, () => Promise.reject('private failure'), {...agenda, rows:null}]);
  await click('inbox'); await click('agenda');
  assert.match(text(), /Declined.*Partial briefing.*review invoice/);
  await click('agenda'); await click('agenda');
  assert.doesNotMatch(text(), /Planning|private failure/);
  await click('agenda');
  assert.match(text(), /Read unavailable.*Partial briefing.*review invoice/);
});

for (const mismatch of [{ used: required[0] }, { view: { ...view, binding:'other' } }, { view: { ...view, account:'other@example.invalid' } }]) {
  test(`reject ${JSON.stringify(mismatch)} and invalidate prior snapshots`, async t => {
    const { click, text } = await open(t, [{ view }, inbox, { ...agenda, ...mismatch }]);
    await click('inbox'); await click('agenda');
    assert.match(text(), /mismatch.*Call Sam/);
    assert.doesNotMatch(text(), /review invoice|Planning|owner@/);
  });
}
for (const event of ['unoone-session-locked','assistant-status-changed']) {
  test(`late result cannot restore snapshots after ${event}`, async t => {
    let finish;
    const { ui, click, text } = await open(t, [{ view }, inbox, () => new Promise(resolve => { finish = resolve; })]);
    await click('inbox'); await click('agenda');
    assert.ok(ui.byTestId('brief-inbox').disabled);
    await ui.emit(event, statusFixture({ vault_unlocked:false }));
    assert.equal(text(), '');
    finish(agenda); await ui.flush();
    assert.doesNotMatch(ui.container.textContent, /review invoice|Planning|owner@/);
  });
}

test('offline inspection failure keeps local tasks and a changed grant clears prior online data', async t => {
  const { ui, click, text } = await open(t, [() => Promise.reject('private error'), {view}, inbox, () => Promise.reject('Account changed')]);
  assert.match(text(), /Access unavailable.*Call Sam/);
  assert.doesNotMatch(text(), /private error|0 returned/);
  assert.equal(ui.byTestId('brief-inbox'), null);
  await click('inspect'); await click('inbox'); await click('agenda');
  assert.match(text(), /Access unavailable.*Call Sam/);
  assert.doesNotMatch(text(), /review invoice|owner@/);
});
