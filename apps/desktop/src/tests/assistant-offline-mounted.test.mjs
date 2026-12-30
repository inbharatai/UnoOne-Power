import assert from 'node:assert/strict';
import { test } from 'node:test';

// Use the packaged controls branch with the existing mockIPC harness.
globalThis.__LAB_CONTROLS__ = false;
const { mount, statusFixture, itemsFixture } = await import('./assistant-harness.mjs');
delete globalThis.__LAB_CONTROLS__;

test('packaged panel: add while paused, no model/account, no accidental account action', async t => {
  const ui = await mount(t, {
    status: statusFixture({ paused: true, model_status: 'UNLOADED', connected_email: false }),
    items: itemsFixture([]), commands: { assistant_add_item: () => itemsFixture([]) },
  });
  assert.match(ui.byTestId('assistant-runtime-scope').textContent, /No background account checks/);
  assert.ok(ui.byTestId('assistant-refresh-now').disabled);
  assert.ok(!ui.byTestId('wa-link') && !ui.byTestId('web-conn-connect'));
  assert.ok(ui.byTestId('assistant-export-manual').disabled);
  await ui.type(ui.byLabel('Reminder title'), ' Book dentist ');
  await ui.type(ui.byLabel('Due (optional)'), '2032-05-10T09:30');
  await ui.click(ui.byTestId('assistant-add-submit'));
  assert.deepEqual(ui.ipc('assistant_add_item'), [{
    title: 'Book dentist', due: new Date('2032-05-10T09:30').toISOString(), category: 'important', detail: null, why: null,
  }]);
  for (const cmd of ['assistant_derive_now','assistant_set_enabled','assistant_set_paused','whatsapp_link','web_conn_open','provider_request','harness_chat']) {
    assert.equal(ui.ipc(cmd).length, 0);
  }
});
