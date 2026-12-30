import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  mount, statusFixture, itemsFixture, taskFixture, evidence, alertFixture, VAULT_LOCKED_MSG,
} from '../assistant-harness.mjs';

// Mounted production React with the official Tauri mockIPC double. These tests
// prove mounted frontend behaviour and the exact IPC arguments the panel,
// sidebar badge and alert popup emit. They do NOT exercise native Tauri IPC,
// the Rust glue (assistant.rs), WebView2, real window management, a real vault
// or a real connector read.

const READS = ['assistant_get_review_card', 'assistant_list_items', 'assistant_status', 'personalization_facts_list', 'personalization_style_get', 'plan_candidates', 'web_conn_list', 'whatsapp_status'];
const MUTATING = ['assistant_derive_now', 'assistant_item_complete', 'assistant_item_add', 'assistant_add_item', 'assistant_item_reject', 'assistant_item_snooze', 'assistant_run_review_now', 'assistant_set_enabled', 'assistant_set_paused', 'assistant_set_review_hour', 'personalization_fact_upsert', 'personalization_fact_delete', 'personalization_style_capture', 'personalization_style_sample_edit', 'personalization_style_sample_delete', 'knowledge_mirror_export', 'knowledge_mirror_import'];
const mutations = ui => ui.calls.filter(c => MUTATING.includes(c.command)).map(c => c.command);

function standardItems() {
  return itemsFixture([
    taskFixture(), // call, derived from E1, suggested
    taskFixture({
      id: 'ast-0002', category: 'important', title: 'Renew the domain',
      requested_by: 'user', origin: 'user', why: null, detail: null, evidence: [],
      due: '2026-10-16T09:00:00Z', due_kind: 'local_reminder',
      snooze_until: '2026-10-15T14:00:00Z', state: 'snoozed',
    }),
    taskFixture({
      id: 'ast-0003', category: 'reply', title: 'Reply to Mira about the deck',
      requested_by: 'user', origin: 'user', why: null, detail: null,
      evidence: [evidence({ source: 'E2', snippet: 'can you send the deck by Friday?' })],
      person: { name: 'Mira', contact: 'm@example.com' },
    }),
    taskFixture({ id: 'ast-done', category: 'call', title: 'Book the dentist', state: 'done' }),
    taskFixture({ id: 'ast-gone', category: 'call', title: 'Cancel the dentist', state: 'cancelled' }),
  ]);
}

test('panel mount reads status+items+whatsapp; honest gate chips, connector honesty, grounded rows; done/cancelled rows never render; 8 mount reads; listeners cleaned at unmount', async t => {
  const ui = await mount(t, {
    status: statusFixture({ chat_runs_active: 1, notes: ['sweep skipped the turn: chat busy (defers to you)'] }),
    items: standardItems(),
  });
  assert.deepEqual([...ui.commandsCalled()].sort(), READS, 'on mount the view reads only status and items');
  assert.ok(ui.byTestId('assistant-panel'), 'the panel is present');

  const chips = ui.qa('[data-testid="assistant-status-chips"] .ct-chip').map(c => c.textContent);
  assert.deepEqual(chips.slice(0, 3), ['Enabled', 'Model: LOADED', 'Chat busy (assistant waits)'],
    'chips lead with the honest gate state: enabled, model loaded, chat busy — no locked/paused/quiet chips');
  assert.match(chips[3] || '', /^Swept .* · 7 total$/,
    'the heartbeat chip (I6) names how long ago the last sweep ran');
  assert.ok(chips.every(c => !/locked/i.test(c)), 'no lock chip while the vault is unlocked');
  assert.deepEqual(ui.qa('[data-testid="assistant-connector-chips"] .ct-chip').map(c => c.textContent),
    ['Email connected', 'Calendar not connected'], 'connector state is surfaced per account');
  assert.match(ui.byTestId('assistant-runtime-scope').textContent, /enabled and unpaused, background checks run while UnoOne stays open and the vault is unlocked/);
  assert.match(ui.byTestId('assistant-runtime-scope').textContent, /every five sweeps \(about 7\.5 minutes at idle\)/);
  assert.match(ui.byTestId('assistant-runtime-scope').textContent, /Windows notification permissions/);

  // counts per section header
  assert.match(ui.text(), /Today's important items\s*\(1\)/);
  assert.match(ui.text(), /Calls to make\s*\(1\)/);
  assert.match(ui.text(), /Replies & follow-ups\s*\(1\)/);
  assert.match(ui.text(), /Upcoming calendar events & deadlines\s*\(0\)/);
  assert.ok(ui.byTestId('assistant-empty-deadline'), 'empty sections say so');

  // done and cancelled items must have been archived out of the open lists
  assert.equal(ui.byTestId('assistant-item-ast-done'), null, 'a done item never comes back (never revived, brief §5)');
  assert.equal(ui.byTestId('assistant-item-ast-gone'), null, 'a dismissed item never comes back');
  assert.equal(ui.qa('.assistant-item').length, 3);

  const call = ui.byTestId('assistant-item-ast-0001');
  assert.equal(call.querySelector('[data-testid="assistant-chip-requested"]').textContent, 'suggested');
  assert.equal(call.querySelector('[data-testid="assistant-chip-evidence"]').textContent, 'E1', 'the row cites its tagged evidence');
  assert.match(call.querySelector('.assistant-quote').textContent, /the dentist called — move the appointment to Thursday/, 'the supporting words are shown');
  assert.equal(ui.byTestId('assistant-item-ast-0003').querySelector('.assistant-quote').textContent, '“can you send the deck by Friday?”');

  const snoozed = ui.byTestId('assistant-item-ast-0002');
  assert.match(snoozed.querySelector('[data-testid="assistant-chip-snoozed"]').textContent, /snoozed until/);
  assert.match(snoozed.querySelector('[data-testid="assistant-chip-due"]').textContent, /your reminder/, 'due kind is explained to a normal person');
  assert.equal(snoozed.querySelector('.assistant-quote'), null, 'a user-added item without evidence invents no quote');

  assert.ok(ui.qa('[data-testid="assistant-chip-requested"]').some(c => c.textContent === 'you asked'),
    'a user-requested item is labelled "you asked", not "suggested"');
  assert.match(ui.text(), /Last sweep.*sweep 7: derived 2 candidates/, 'the last sweep note is shown honestly');
  assert.ok(ui.byTestId('assistant-notes').textContent.includes('chat busy'));

  assert.equal(ui.listeners(), 6, 'exactly six Tauri listeners while mounted (status + items + whatsapp + websites + review feeds + the plan run step feed); P2 stores and plan cards are read-once, not pushed');
  await ui.wait(350);
  assert.deepEqual([...ui.commandsCalled()].sort(), READS, 'nothing else runs on its own, even after waiting');
  const before = mutations(ui);
  await ui.unmount();
  assert.equal(ui.listeners(), 0, 'all listeners removed on unmount');
  assert.deepEqual(before, mutations(ui), 'the mount and the wait sent no mutations');
});

test('vault locked: the privacy card shows the exact honesty message, everything is gated, no invented data leaks', async t => {
  const ui = await mount(t, {
    status: statusFixture({ vault_unlocked: false, paused: true, connected_email: false, connected_calendar: false, model_status: 'NOT_LOADED', last_note: null, sweeps: 0 }),
    items: null,
    commands: { assistant_list_items: () => { throw VAULT_LOCKED_MSG; } },
  });
  const card = ui.byTestId('assistant-vault-locked');
  assert.ok(card, 'the locked state is shown, not hidden');
  assert.equal(card.textContent, VAULT_LOCKED_MSG);
  assert.equal(ui.qa('.assistant-item').length, 0, 'no items ever render while locked');
  assert.ok(!ui.text().includes('Call the dentist'), 'no invented or leaked item titles');
  const chips = ui.qa('[data-testid="assistant-status-chips"] .ct-chip').map(c => c.textContent);
  assert.ok(chips.includes('Vault locked — paused'), 'the status card names the lock');
  assert.ok(chips.some(c => /Model: NOT_LOADED/.test(c)), 'model state stays literal');
  assert.deepEqual([ui.byTestId('assistant-chip-email').textContent, ui.byTestId('assistant-chip-calendar').textContent],
    ['Email not connected', 'Calendar not connected'], 'connectors show disconnected while locked');
  const pauseBtn = ui.byTestId('assistant-toggle-pause');
  assert.match(pauseBtn.textContent, /Resume assistant/, 'the pause gate is exposed as Resume');
  assert.deepEqual(ui.ipc('assistant_set_paused'), [], 'paused state was already there — resuming needs a click');
});

test('status event refreshes the honest gate state live (paused + quiet hours); items event triggers one re-read', async t => {
  const ui = await mount(t, { status: statusFixture(), items: itemsFixture([]) });
  assert.equal(ui.byTestId('assistant-chip-paused'), null);
  await ui.emit('assistant-status-changed', statusFixture({ paused: true, quiet_hours_active: true, chat_runs_active: 2 }));
  assert.equal(ui.byTestId('assistant-chip-paused').textContent, 'Paused');
  assert.equal(ui.byTestId('assistant-chip-quiet').textContent, 'Quiet hours');
  assert.ok(ui.byTestId('assistant-chip-busy'), 'chat busy gates the assistant');
  const readsBefore = ui.ipc('assistant_list_items').length;
  await ui.emit('assistant-items-changed', { open: 2, snoozed: 0, total_active: 2, next_due: null });
  assert.equal(ui.ipc('assistant_list_items').length, readsBefore + 1, 'the items feed triggers exactly one re-read');
  await ui.unmount();
  assert.equal(mutations(ui).length, 0);
});

test('row actions, pause/Resume and Check now send exact wire arguments (camelCase keys to the Rust side)', async t => {
  const items = () => itemsFixture([taskFixture(), taskFixture({ id: 'ast-0004', category: 'deadline', title: 'Submit patent reply', requested_by: 'user', evidence: [] })]);
  const stateItems = items();
  const ui = await mount(t, {
    items: stateItems,
    commands: {
      assistant_item_complete: () => structuredClone(items()),
      assistant_item_snooze: () => structuredClone(items()),
      assistant_item_reject: () => structuredClone(items()),
      assistant_set_paused: ({ paused }, _s) => statusFixture({ paused }),
      assistant_set_enabled: ({ enabled }, _s) => statusFixture({ enabled }),
      assistant_derive_now: (_a, s) => s.status,
      assistant_add_item: () => structuredClone(items()),
    },
  });
  await ui.click(ui.arialabel('Mark Call the dentist done'));
  assert.deepEqual(ui.ipc('assistant_item_complete'), [{ itemId: 'ast-0001' }]);

  await ui.click(ui.arialabel('Snooze Call the dentist 30 minutes'));
  assert.deepEqual(ui.ipc('assistant_item_snooze'), [{ itemId: 'ast-0001', minutes: 30 }]);

  await ui.click(ui.arialabel('Dismiss Submit patent reply'));
  assert.deepEqual(ui.ipc('assistant_item_reject'), [{ itemId: 'ast-0004' }]);

  await ui.click(ui.byTestId('assistant-toggle-pause'));
  assert.deepEqual(ui.ipc('assistant_set_paused'), [{ paused: true }]);
  assert.match(ui.byTestId('assistant-toggle-pause').textContent, /Resume assistant/, 'the panel applies the returned status immediately');

  await ui.click(ui.byTestId('assistant-toggle-enabled'));
  assert.deepEqual(ui.ipc('assistant_set_enabled'), [{ enabled: false }]);

  await ui.click(ui.byTestId('assistant-refresh-now'));
  assert.deepEqual(ui.ipc('assistant_derive_now').length, 1, 'Check now asks the backend to derive immediately');
  assert.ok(ui.commandsCalled().lastIndexOf('assistant_list_items') > ui.commandsCalled().lastIndexOf('assistant_derive_now'), 'derivation is followed by a fresh list read');

  // Add form: empty title can never send
  assert.equal(ui.byTestId('assistant-add-submit').disabled, true, 'an empty title is not sent');
  await ui.type(ui.byTestId('assistant-add-title'), 'Call the dentist back');
  await ui.type(ui.byTestId('assistant-add-category'), 'call');
  await ui.type(ui.byTestId('assistant-add-due'), '2026-10-16T09:00');
  await ui.click(ui.byTestId('assistant-add-submit'));
  const sent = ui.ipc('assistant_add_item');
  assert.deepEqual(sent, [{
    title: 'Call the dentist back', detail: null, why: null, category: 'call',
    due: new Date('2026-10-16T09:00').toISOString(),
  }]);
  assert.equal(ui.byTestId('assistant-add-title').value, '', 'the form resets after a send');
  assert.equal(mutations(ui).length, 7, 'all seven interactions were exactly one mutation each');
});

test('alert popup: shows the newest alert with its evidence, Done and Snooze send exact args, Open asks the main window forward, all listeners cleaned', async t => {
  const ui = await mount(t, {
    component: 'popup',
    commands: {
      assistant_item_complete: () => [],
      assistant_item_snooze: () => [],
    },
  });
  assert.ok(ui.text().includes('No active alert.'), 'no alert before the backend says so');

  const alert = alertFixture();
  await ui.emit('assistant-alert', alert);
  assert.equal(ui.byTestId('assistant-popup-title').textContent, 'Submit the patent reply');
  assert.match(ui.text(), /Deadline/, 'the head labels the category');
  assert.ok(ui.byTestId('assistant-popup-due'), 'the due time is shown');
  assert.ok(ui.text().includes('reply due Friday'), 'the evidence snippet is shown');
  assert.equal(ui.storage('unoone.assistantAlert.last'), null,
    'the popup subscriber displays the event without persisting sensitive message evidence');

  await ui.click(ui.button('Done'));
  assert.deepEqual(ui.ipc('assistant_item_complete'), [{ itemId: 'ast-0002' }]);
  assert.equal(ui.storage('unoone.assistantAlert.last'), null, 'acting on the alert clears the remembered one');
  assert.ok(ui.text().includes('No active alert.'), 'the popup never replays an acted-on alert');

  await ui.emit('assistant-alert', alertFixture({ id: 'ast-0009', title: 'Another thing' }));
  await ui.click(ui.button('Snooze'));
  assert.ok(ui.byTestId('assistant-popup-snooze-menu'), 'the snooze menu opens');
  await ui.click(ui.button('30 min'));
  assert.deepEqual(ui.ipc('assistant_item_snooze'), [{ itemId: 'ast-0009', minutes: 30 }]);
  assert.ok(ui.text().includes('No active alert.'));

  await ui.emit('assistant-alert', alertFixture({ id: 'ast-0010', title: 'One more' }));
  const seen = [];
  const unlisten = await ui.listen('unoone:show-assistant', e => seen.push(e.payload));
  try {
    await ui.click(ui.button('Open'));
    assert.deepEqual(seen, [{}], 'Open emits the cross-window request that the main App listens for (App focuses itself)');
  } finally {
    unlisten();
  }
  assert.ok(ui.windowCmds().some(c => c.endsWith('|hide')), 'the popup hides itself on close');
  await ui.unmount();
  assert.equal(ui.listeners(), 0, 'listeners removed on unmount');
});

test('assistant popup clears sensitive alert/digest state and hides when the vault locks', async t => {
  const ui = await mount(t, { component: 'popup' });
  await ui.emit('assistant-alert', alertFixture());
  assert.ok(ui.byTestId('assistant-popup-title'));
  await ui.emit('unoone:assistant-vault-state', { locked: true });
  assert.equal(ui.byTestId('assistant-popup-title'), null, 'the alert title is removed from the popup');
  assert.equal(ui.byTestId('assistant-digest-card'), null, 'digest content is removed too');
  assert.ok(ui.windowCmds().some(c => c.endsWith('|hide')), 'the sensitive popup hides on lock');
  await ui.emit('assistant-alert', alertFixture({ id: 'locked-event', title: 'Must stay hidden' }));
  assert.equal(ui.byTestId('assistant-popup-title'), null, 'a late alert event cannot repopulate a locked popup');
  await ui.emit('unoone:assistant-vault-state', { locked: false });
  await ui.emit('assistant-alert', alertFixture({ id: 'unlocked-event', title: 'Visible after unlock' }));
  assert.equal(ui.byTestId('assistant-popup-title').textContent, 'Visible after unlock');
  await ui.unmount();
  assert.equal(ui.listeners(), 0, 'all popup listeners are cleaned up');
});

test('sidebar badge: count from list on mount, then live from the items feed; gone when zero', async t => {
  const ui = await mount(t, {
    component: 'sidebar',
    items: itemsFixture([taskFixture(), taskFixture({ id: 'a2', state: 'snoozed' }), taskFixture({ id: 'a3' })]),
  });
  assert.ok(ui.text().includes('Assistant'), 'the single Assistant entry is in navigation');
  assert.equal(ui.byTestId('assistant-badge').textContent, '3', 'the badge shows active items (open + snoozed)');
  assert.equal(ui.ipc('assistant_list_items').length, 1, 'one list read on mount');

  await ui.emit('assistant-items-changed', { open: 4, snoozed: 1, total_active: 5, next_due: null });
  assert.equal(ui.byTestId('assistant-badge').textContent, '5');

  await ui.emit('assistant-items-changed', { open: 0, snoozed: 0, total_active: 0, next_due: null });
  assert.equal(ui.byTestId('assistant-badge'), null, 'no badge when nothing is waiting');
  assert.equal(ui.listeners(), 1, 'only the Assistant badge feed is retained by the sidebar');
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});
test('whatsapp card: link opens the QR dialog and renders the sidecar QR; linked closes it and flips the chip; unlink forgets', async t => {
  const ui = await mount(t, {
    status: statusFixture(),
    items: itemsFixture([]),
    commands: {
      whatsapp_link: () => ({ state: 'connecting', me: null, session_saved: false, node_available: true, error_note: null }),
      whatsapp_qr: () => ({ state: 'qr', qr_svg: '<svg data="wa-qr-svg"/>', error_note: null, me: null }),
      whatsapp_unlink: () => ({ state: 'offline', me: null, session_saved: false, node_available: true, error_note: null }),
    },
  });
  // Never linked: the chip is absent, the link gesture is shown, and the
  // card tells the truth about the watcher being read-only.
  assert.ok(ui.byTestId('wa-link'), 'the link gesture is present');
  assert.equal(ui.byTestId('wa-chip'), null, 'no status chip while offline and never linked');
  assert.ok(ui.text().includes('the assistant never sends WhatsApp messages'.slice(0, 30)), 'the read-only honesty note is on the card');

  await ui.click(ui.byTestId('wa-link'));
  assert.ok(ui.byTestId('wa-qr-dialog'), 'the QR dialog opens on link');
  assert.ok(ui.ipc('whatsapp_link').length === 1, 'exactly one link call (idempotent gesture)');
  // The poll renders the sidecar's SVG as a data-URI image — never a URL of
  // some third party, never sent anywhere.
  await ui.wait(1700);
  const img = ui.byTestId('wa-qr-img');
  assert.ok(img, 'the QR renders once the sidecar supplies the SVG');
  assert.match(img.getAttribute('src'), /^data:image\/svg\+xml;utf8/);
  assert.match(img.getAttribute('src'), /wa-qr-svg/);

  // Pairing completed (phone scan): the push closes the dialog and the chip
  // names the honest linked state.
  await ui.emit('wa-bridge-changed', { state: 'linked', me: '919999000000@s.whatsapp.net', session_saved: true, node_available: true, error_note: null });
  assert.equal(ui.byTestId('wa-qr-dialog'), null, 'the dialog closed itself on linked');
  assert.match(ui.byTestId('wa-chip').textContent, /WhatsApp active.*waiting for new messages/);
  await ui.emit('wa-bridge-changed', {
    state: 'linked', me: '919999000000@s.whatsapp.net', session_saved: true,
    node_available: true, error_note: null, last_inbound_at: '2026-12-03T10:11:12.000Z',
  });
  assert.match(ui.byTestId('wa-chip').textContent, /last inbound/);
  assert.ok(ui.byTestId('wa-unlink'), 'forget appears once linked');

  // Unlink forgets the session (no invented confirmation, honest reset).
  await ui.click(ui.byTestId('wa-unlink'));
  assert.equal(ui.byTestId('wa-chip'), null, 'chip gone again when unlinked (offline, no session)');
  assert.ok(ui.byTestId('wa-link'), 'the link gesture returns after forget');
  assert.equal(ui.ipc('whatsapp_unlink').length, 1);
  await ui.unmount();
});

test('paired WhatsApp session reports an offline watcher and does not hide its restart error', async t => {
  const ui = await mount(t, {
    status: statusFixture(),
    items: itemsFixture([]),
    waStatus: {
      state: 'offline',
      me: null,
      session_saved: true,
      node_available: true,
      error_note: 'bridge failed: auth restore rejected; automatic retry in 120 s',
    },
  });

  const chip = ui.byTestId('wa-chip');
  assert.ok(chip, 'a saved pairing remains visible while offline');
  assert.match(chip.textContent, /watcher offline/i);
  assert.match(chip.textContent, /auth restore rejected/);
  assert.match(chip.textContent, /retry in 120 s/);
  assert.doesNotMatch(chip.textContent, /idle — restores automatically/i);

  await ui.emit('wa-bridge-changed', {
    state: 'connecting', me: null, session_saved: true, node_available: true,
    error_note: 'restore credentials rejected; retry in 120 s',
  });
  assert.match(ui.byTestId('wa-chip').textContent, /connection issue/i);
  assert.match(ui.byTestId('wa-chip').textContent, /credentials rejected/);
  await ui.unmount();
});

test('connector digest: its own card (no Snooze/Done), survives the item reaper, Open lands on the panel, Hide clears it, a later alert takes the card back', async t => {
  const ui = await mount(t, {
    component: 'popup',
    commands: {
      assistant_item_complete: () => [],
      assistant_item_snooze: () => [],
    },
  });
  assert.ok(ui.text().includes('No active alert.'), 'nothing before the backend says so');

  const digest = {
    id: 'digest-sweep-9',
    mail_count: 3,
    mail_lines: ['Invoice due — billing@acme.com', 'Second — me@x.io', 'Third — y@x.io'],
    wa_count: 2,
    wa_lines: ['Bhoomi — hello there', 'Aman — check this link'],
    at: '2026-10-23T02:00:00Z',
  };
  await ui.emit('assistant-digest', digest);
  assert.ok(ui.byTestId('assistant-digest-card'), 'the digest is the card in the popup');
  assert.match(ui.text(), /New updates/, 'the digest heading is its own label');
  assert.equal(ui.byTestId('assistant-popup-title'), null, 'no item-title block in digest mode');
  assert.ok(ui.byTestId('assistant-digest-mail'), 'the mail group renders');
  assert.ok(ui.text().includes('Mail — 3 new'), 'the mail count is in the group heading');
  assert.ok(ui.byTestId('assistant-digest-wa'), 'the WhatsApp group renders');
  assert.ok(ui.text().includes('WhatsApp — 2 new'), 'the WhatsApp count is in the group heading');
  assert.equal(ui.storage('unoone.assistantDigest.last'), null,
    'the popup subscriber renders the digest without persisting message lines');

  // A digest is NOT an item alert: no Snooze, no Done, no item IPC.
  assert.equal(ui.buttons('Done').length, 0, 'digest mode has no Done');
  assert.equal(ui.buttons('Snooze').length, 0, 'digest mode has no Snooze');

  // The item-retirement reaper must NOT reap a digest (its id is no item id
  // — resolve-review honesty: digests retire on Hide or a newer card only).
  await ui.emit('assistant-items-changed', { open: 0, snoozed: 0, total_active: 0, next_due: null, added: [] });
  await ui.wait(50);
  assert.ok(ui.byTestId('assistant-digest-card'), 'the digest survives the items feed');

  // Open lands on the assistant panel exactly like an alert Open does.
  const seen = [];
  const unlisten = await ui.listen('unoone:show-assistant', e => seen.push(e.payload));
  try {
    await ui.click(ui.button('Open'));
    assert.deepEqual(seen, [{}], 'Open emits the cross-window request the main App listens for');
  } finally {
    unlisten();
  }

  // Hide dismisses the digest card and its storage.
  await ui.click(ui.button('Hide'));
  assert.ok(ui.text().includes('No active alert.'), 'mode falls back after Hide');
  assert.equal(ui.storage('unoone.assistantDigest.last'), null, 'a dismissed digest is cleared');

  // A later alert takes the card back from a re-arriving digest.
  await ui.emit('assistant-digest', { ...digest, id: 'digest-sweep-10' });
  assert.ok(ui.byTestId('assistant-digest-card'), 'digest mode again after a new digest');
  await ui.emit('assistant-alert', alertFixture({ id: 'ast-0011' }));
  assert.ok(ui.byTestId('assistant-popup-title'), 'the alert took the card back');
  assert.equal(ui.byTestId('assistant-digest-card'), null, 'digest hidden under the alert');

  await ui.unmount();
  assert.equal(ui.listeners(), 0, 'listeners removed on unmount');
});

// ---- P1 daily review (daily_review.rs): the panel's card + wire args ------

const reviewFixture = () => ({
  kind: 'assistant_daily_review',
  schema: 1,
  composed_at: '2026-11-13T07:00:00Z',
  review_date: '2026-11-13',
  items: [
    { section: 'email', title: 'Renewal deadline Friday', evidence: 'billing@example.com · Your plan renews…' },
    { section: 'parked', title: 'file the quarterly report', evidence: 'needs your approval: only the user can approve the send' },
  ],
  deferred: ['Calendar — no connection is set up on this machine yet, so no events were read.'],
});

test('daily review: the honest empty state before any card — nothing is invented to fill one', async t => {
  const ui = await mount(t, { status: statusFixture(), items: itemsFixture([]), reviewCard: null });
  assert.ok(ui.byTestId('assistant-review-empty'), 'the honest empty state reads: no card yet, nothing is invented');
  assert.equal(ui.calls.some(c => c.command === 'assistant_run_review_now'), false,
    'no review is composed on its own — only the owner clicks');
  await ui.unmount();
  assert.equal(ui.listeners(), 0, 'listeners removed on unmount');
});

test('daily review: a pushed card renders its real rows, section labels and deferrals; nothing invented', async t => {
  const ui = await mount(t, { status: statusFixture(), items: itemsFixture([]), reviewCard: null });
  await ui.emit('assistant-review-card', reviewFixture());
  const rows = ui.qa('[data-testid="assistant-review-items"] li');
  assert.equal(rows[0].textContent.includes('Renewal deadline Friday'), true, 'the real email subject rides the card');
  assert.ok(rows[0].textContent.includes('Email'), 'the section chip names the real lane');
  assert.ok(ui.byTestId('assistant-review-deferred').textContent.includes('Calendar — no connection is set up'),
    'the honest deferral is shown, never hidden');
  assert.ok(rows.some(li => li.textContent.includes('file the quarterly report')), 'a parked goal rides verbatim');
  await ui.unmount();
  assert.equal(ui.listeners(), 0, 'listeners removed on unmount');
});

test('daily review: Compose now sends one assistant_run_review_now and the view renders the answered card', async t => {
  const ui = await mount(t, {
    status: statusFixture(),
    items: itemsFixture([]),
    reviewCard: null,
    commands: {
      assistant_run_review_now: () => ({ card: reviewFixture() }),
      // set_review_hour returns the refreshed status (the panel holds it).
      assistant_set_review_hour: args => statusFixture({ review_hour: args.review_hour }),
    },
  });
  await ui.click(ui.byTestId('assistant-compose-review'));
  const calledRun = ui.calls.filter(c => c.command === 'assistant_run_review_now');
  assert.equal(calledRun.length, 1, 'Compose now sent exactly one run_review_now');
  assert.deepEqual(calledRun[0].args, {}, 'run_review_now takes no wire arguments');
  assert.ok(ui.byTestId('assistant-review-items'), 'the answered card is on the panel');

  // The review-hour control: an edit → the exact wire argument { review_hour: '06:31' }.
  const hour = ui.q('input[type="time"]');
  ui.calls.length = 0;
  await ui.type(hour, '06:31');
  // React maps onBlur to focusout (bubbling) in the jsdom harness.
  hour.dispatchEvent(new Event('focusout', { bubbles: true }));
  hour.dispatchEvent(new Event('blur'));
  await ui.wait(50);
  const hourCalls = ui.calls.filter(c => c.command === 'assistant_set_review_hour');
  assert.equal(hourCalls.length, 1, 'exactly one set_review_hour after the edit');
  // Tauri v2 camelizes invoke keys on the wire (what the Rust layer receives).
  assert.deepEqual(hourCalls[0].args, { reviewHour: '06:31' });
  await ui.unmount();
  assert.equal(ui.listeners(), 0, 'listeners removed on unmount');
});

// ---------------------------------------------------------------------------
// P2 Personalization core (2026-11-13): facts, style snapshot, mirror.
// ---------------------------------------------------------------------------

test('personalization facts: add sends one upsert, edit in place, delete removes; the store renders honestly', async t => {
  const ui = await mount(t, {
    status: statusFixture(),
    items: itemsFixture([]),
    facts: [{ fact_id: 'f1', text: 'works on UnoOne', confirmed_by: 'owner', confirmed_at: '2026-11-13T10:00:00Z', updated_at: '2026-11-13T10:00:00Z' }],
  });
  const rows = ui.qa('[data-testid="personalization-facts-list"] li');
  assert.equal(rows.length, 1, 'the existing fact renders');

  // Add: the exact wire argument is one text field (no factId).
  await ui.type(ui.byTestId('personalization-fact-new'), 'prefers short answers');
  await ui.click(ui.byTestId('personalization-fact-add'));
  const adds = ui.calls.filter(c => c.command === 'personalization_fact_upsert');
  assert.equal(adds.length, 1, 'exactly one upsert for the new fact');
  assert.deepEqual(adds[0].args, { text: 'prefers short answers' });
  assert.equal(ui.qa('[data-testid="personalization-facts-list"] li').length, 2, 'the answered store renders');

  // Edit in place: the exact wire argument carries factId + text.
  ui.calls.length = 0;
  const factInput = ui.q('[data-testid="personalization-facts-list"] [data-testid="personalization-fact-input"]');
  await ui.type(factInput, 'works on UnoOne daily');
  factInput.dispatchEvent(new Event('focusout', { bubbles: true }));
  factInput.dispatchEvent(new Event('blur'));
  await ui.wait(50);
  const edits = ui.calls.filter(c => c.command === 'personalization_fact_upsert');
  assert.equal(edits.length, 1, 'the blur edit sends one upsert');
  assert.deepEqual(edits[0].args, { factId: 'f1', text: 'works on UnoOne daily' });

  // Delete: the id rides on the wire.
  ui.calls.length = 0;
  await ui.click(ui.q('[data-testid="personalization-facts-list"] [data-testid="personalization-fact-delete"]'));
  const dels = ui.calls.filter(c => c.command === 'personalization_fact_delete');
  assert.deepEqual(dels.map(c => c.args), [{ factId: 'f1' }]);
  assert.equal(ui.qa('[data-testid="personalization-facts-list"] li').length, 1, 'the deleted fact is gone');
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});

test('personalization style: re-capture is honest, samples edit/delete send exact ids', async t => {
  const existing = { kind: 'owner_style_snapshot', schema: 1, created_at: '2026-11-13T09:00:00Z', samples: [
    { sample_id: 's1', text: 'please file this under infra, thanks', recorded_at: '2026-11-13T08:00:00Z', edited: false },
  ] };
  const ui = await mount(t, {
    status: statusFixture(),
    items: itemsFixture([]),
    style_snapshot: existing,
    style_capture_result: { kind: 'owner_style_snapshot', schema: 1, created_at: '2026-11-13T10:00:00Z', samples: [
      { sample_id: 's2', text: 'rerun the soak once the build lands', recorded_at: '2026-11-13T09:30:00Z', edited: false },
    ] },
  });
  // Existing snapshot renders with its sample count.
  assert.ok(ui.byTestId('personalization-style-status').textContent.includes('1 sample'));

  // Re-capture: the owner's confirmed replacement (overwrite:true), and the
  // answered snapshot replaces the panel's view.
  await ui.click(ui.byTestId('personalization-style-capture'));
  let calls = ui.calls.filter(c => c.command === 'personalization_style_capture');
  assert.deepEqual(calls.map(c => c.args), [{ overwrite: true }], 're-capture sends overwrite:true');
  assert.ok(ui.byTestId('personalization-style-note').textContent.includes('Captured'),
    'the capture result is shown honestly');
  assert.ok(ui.byTestId('personalization-style-status').textContent.includes('1 sample'),
    'the re-read snapshot renders');

  // Sample edit + delete send exact ids.
  ui.calls.length = 0;
  const editInput = ui.q('[data-testid="personalization-style-list"] [data-testid="personalization-style-edit"]');
  await ui.type(editInput, 'please file this under infra today');
  editInput.dispatchEvent(new Event('focusout', { bubbles: true }));
  editInput.dispatchEvent(new Event('blur'));
  await ui.wait(50);
  calls = ui.calls.filter(c => c.command === 'personalization_style_sample_edit');
  assert.deepEqual(calls.map(c => c.args), [{ sampleId: 's2', text: 'please file this under infra today' }]);

  ui.calls.length = 0;
  await ui.click(ui.q('[data-testid="personalization-style-list"] [data-testid="personalization-style-delete"]'));
  calls = ui.calls.filter(c => c.command === 'personalization_style_sample_delete');
  assert.deepEqual(calls.map(c => c.args), [{ sampleId: 's2' }]);
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});

test('personalization style: no snapshot yet — a first capture never sends overwrite', async t => {
  const ui = await mount(t, {
    status: statusFixture(),
    items: itemsFixture([]),
    style_snapshot: null,
    style_capture_result: { kind: 'owner_style_snapshot', schema: 1, created_at: '2026-11-13T10:00:00Z', samples: [
      { sample_id: 's2', text: 'rerun the soak once the build lands', recorded_at: '2026-11-13T09:30:00Z', edited: false },
    ] },
  });
  assert.ok(ui.byTestId('personalization-style-status').textContent.includes('No snapshot yet'),
    'the honest empty state is shown');
  await ui.click(ui.byTestId('personalization-style-capture'));
  const calls = ui.calls.filter(c => c.command === 'personalization_style_capture');
  assert.deepEqual(calls.map(c => c.args), [{ overwrite: false }], 'a first capture never sends overwrite');
  assert.ok(ui.byTestId('personalization-style-note').textContent.includes('Captured'),
    'the capture result is shown');
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});

test('personalization mirror: export and import send the exact folder argument and show the honest result', async t => {
  const ui = await mount(t, {
    status: statusFixture(),
    items: itemsFixture([]),
    mirror_exports: {
      'C:\\mirror': { exported: 3, dir: 'C:\\mirror', manifest: 'UNOONE_KNOWLEDGE_MIRROR.manifest.json', stopped_reason: '' },
    },
  });
  await ui.type(ui.byTestId('personalization-mirror-export-dir'), 'C:\\mirror');
  await ui.click(ui.byTestId('personalization-mirror-export'));
  const exports_ = ui.calls.filter(c => c.command === 'knowledge_mirror_export');
  assert.deepEqual(exports_.map(c => c.args), [{ targetDir: 'C:\\mirror' }], 'export sends targetDir');
  assert.ok(ui.byTestId('personalization-mirror-note').textContent.includes('Exported 3'),
    'the export result is shown with the real count');

  await ui.type(ui.byTestId('personalization-mirror-import-dir'), 'C:\\mirror');
  await ui.click(ui.byTestId('personalization-mirror-import'));
  const imports = ui.calls.filter(c => c.command === 'knowledge_mirror_import');
  assert.deepEqual(imports.map(c => c.args), [{ dir: 'C:\\mirror' }], 'import sends dir');
  assert.ok(ui.byTestId('personalization-mirror-note').textContent.includes('2 of 2'),
    'the import result is shown with the real counts');
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});

// ---------------------------------------------------------------------------
// P3 Plan cards (2026-11-13): parked goals prepared into approvable cards.
// Nothing executes without the approval click; the approved run rides the
// SAME gated harness lane and lands honest receipts. Wire args are camelCase
// (Tauri v2), exactly as every other doubled command asserts.
// ---------------------------------------------------------------------------

const parkedEntry = {
  id: 'out-1700000000001', status: 'Blocked',
  goal: 'fill the quarterly report form on si-applications',
  needs: 'the site login page needs the owner\'s credentials',
  evidence: 'form-fill run stopped after step 3',
  conversation_id: 'conv-blocked-1', full_access: true,
  created_at: '2026-11-13T08:00:00Z', resolved_at: null,
};

const planCard = (over = {}) => ({
  kind: 'assistant_plan_card', schema: 1, plan_id: 'plan-1', entry_id: 'out-1', conversation_id: 'conv-1',
  goal: 'fill the quarterly report form', declared_need: '',
  proposed_message: 'Continue the parked goal: "fill the quarterly report form". Resume from exactly where it stopped.',
  lanes: ['Granted workspace root: C:/workspace'],
  receipts: [{ event: 'prepared', at: '2026-11-13T08:00:00Z', detail: '' }],
  created_at: '2026-11-13T08:00:00Z', updated_at: '2026-11-13T08:00:00Z',
  ...over,
});

test('plans: a parked goal prepares into a card — exact wire args, nothing executes, the honest lanes and prepare receipt render', async t => {
  const ui = await mount(t, {
    status: statusFixture(),
    items: itemsFixture([]),
    plan_entries: [parkedEntry],
    plan_workspace: { effective_root: 'C:/workspace', user_granted: 'C:/workspace', default_root: 'C:/default', folders: ['C:/Reports'] },
  });
  // The parked candidate renders verbatim with its gate.
  const candidate = ui.byTestId('plan-candidate-' + parkedEntry.id);
  assert.ok(candidate, 'the parked entry is a prepare candidate');
  assert.ok(candidate.textContent.includes('fill the quarterly report form'), 'the goal is verbatim');
  assert.match(ui.text(), /Prepared cards carry the real access surface/, 'the real workspace surface is shown');
  assert.equal(ui.qa('[data-testid="plan-list"] > li').length, 0, 'no plan card exists before the owner prepares one');

  // Prepare: one exact wire call; the card lands with the prepared receipt.
  await ui.click(ui.byTestId('plan-prepare'));
  const calls = ui.calls.filter(c => c.command === 'plan_prepare');
  assert.deepEqual(calls.map(c => c.args), [{ entryId: parkedEntry.id }], 'the exact entry id is sent');
  const cards = ui.qa('[data-testid="plan-list"] > li');
  assert.equal(cards.length, 1, 'the prepared card renders');
  const cardEl = cards[0];
  assert.ok(cardEl.textContent.includes('nothing has run'), 'the prepare receipt is honest');
  assert.ok(cardEl.textContent.includes('Granted workspace root: C:/workspace'), 'the real grant rides on the card');
  assert.ok(cardEl.textContent.includes('Continue the parked goal'), 'the exact resume message is shown for review');
  assert.ok(ui.byTestId('plan-note').textContent.includes('Plan prepared'), 'the prepare result is shown honestly');

  // NOTHING executed: the only call was the prepare (+ the honest re-read).
  assert.ok(!ui.calls.some(c => c.command === 'harness_chat'), 'preparation never executed anything');
  const receipts = ui.qa('[data-testid="plan-receipt"]');
  assert.equal(receipts.length, 1, 'exactly one receipt');
  assert.match(receipts[0].textContent, /prepared/, 'the receipt is the prepared one');
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});

test('plans: the ONE approval click records approved+executed, runs the harness lane with allowWorkspaceGoal, records completed — the verified chip renders', async t => {
  let runArgs = null;
  const ui = await mount(t, {
    status: statusFixture(),
    items: itemsFixture([]),
    plan_cards: [planCard()],
    plan_run: (args) => { runArgs = args; return { reply: 'resume run finished' }; },
  });
  await ui.click(ui.byTestId('plan-approve'));

  // The exact approval sequence, in order, on the wire.
  const planCalls = ui.calls.filter(c => c.command === 'plan_record' || c.command === 'harness_chat');
  assert.deepEqual(
    planCalls.map(c => c.command + (c.command === 'plan_record' ? ':' + c.args.event : '')),
    ['plan_record:approved', 'plan_record:executed', 'harness_chat', 'plan_record:completed'],
    'approved → executed → the real run → completed',
  );
  const completed = ui.calls.find(c => c.command === 'plan_record' && c.args.event === 'completed');
  assert.match(completed.args.detail, /ledger/, 'the completed receipt names the ledger resolution');
  assert.ok(runArgs, 'the run actually happened');
  assert.equal(runArgs.message, 'Continue the parked goal: "fill the quarterly report form". Resume from exactly where it stopped.', 'the EXACT proposed message is sent');
  assert.equal(runArgs.allowWorkspaceGoal, true, 'the approved run carries the full-access lane');
  assert.equal(runArgs.conversationId, 'conv-1', 'the resume lands in the parked goal\'s own conversation');

  // The verified chip + honest note + every receipt renders.
  assert.ok(ui.byTestId('plan-verified'), 'the completed plan carries the verified chip');
  assert.ok(ui.byTestId('plan-note').textContent.includes('Plan completed'), 'the honest run outcome is shown');
  const receiptEvents = ui.qa('[data-testid="plan-receipt"]').map(r => r.textContent);
  assert.equal(receiptEvents.filter(r => /approved|executed|completed/.test(r)).length, 3, 'all three receipts render');
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});

test('plans: a run failure records the failed receipt with the real error text, exactly once', async t => {
  const ui = await mount(t, {
    status: statusFixture(),
    items: itemsFixture([]),
    plan_cards: [planCard({ plan_id: 'plan-2', entry_id: 'out-2', conversation_id: 'conv-2', goal: 'clean up the downloads folder', proposed_message: 'Continue the parked goal: "clean up the downloads folder".', lanes: ['Local model lane'] })],
    plan_run: () => { throw new Error('model server did not respond'); },
  });
  await ui.click(ui.byTestId('plan-approve'));
  await ui.wait(30);
  const failedNote = ui.byTestId('plan-note');
  assert.ok(failedNote.textContent.includes('Plan run failed'), 'the honest failure note is shown');
  assert.ok(failedNote.textContent.includes('model server did not respond'), 'the real error text rides');
  const fails = ui.calls.filter(c => c.command === 'plan_record' && c.args.event === 'failed');
  assert.equal(fails.length, 1, 'exactly one failed receipt');
  assert.ok(fails[0].args.detail.includes('model server did not respond'), 'the failure detail is the real error');
  assert.ok(!ui.calls.some(c => c.command === 'plan_record' && c.args.event === 'completed'), 'a failed run never claims completion');
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});

test('plans: reject before approval keeps the goal parked and never runs; a terminal card offers no approval clicks', async t => {
  const ui = await mount(t, {
    status: statusFixture(),
    items: itemsFixture([]),
    plan_cards: [planCard({ plan_id: 'plan-3', entry_id: 'out-3', conversation_id: 'conv-3', goal: 'sort the photo library', declared_need: 'needs the owner to confirm which folder', proposed_message: 'Continue the parked goal: "sort the photo library".', receipts: [{ event: 'prepared', at: '2026-11-13T08:00:00Z', detail: '' }, { event: 'rejected', at: '2026-11-13T08:01:00Z', detail: '' }] })],
  });
  assert.equal(ui.byTestId('plan-approve'), null, 'a rejected card renders');
  assert.equal(ui.byTestId('plan-reject'), null, 'a terminal card offers no approval buttons');
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});

test('plans: reject records the reject receipt and never runs the plan', async t => {
  const ui = await mount(t, {
    status: statusFixture(),
    items: itemsFixture([]),
    plan_cards: [planCard({ plan_id: 'plan-4', entry_id: 'out-4', conversation_id: 'conv-4', goal: 'sort the photo library', proposed_message: 'Continue the parked goal: "sort the photo library".' })],
  });
  await ui.click(ui.byTestId('plan-reject'));
  const rejects = ui.calls.filter(c => c.command === 'plan_record' && c.args.event === 'rejected');
  assert.equal(rejects.length, 1, 'the reject receipt was recorded');
  assert.ok(ui.byTestId('plan-note').textContent.includes('rejected'), 'the honest reject note is shown');
  assert.ok(!ui.calls.some(c => c.command === 'harness_chat'), 'a rejected plan never ran');
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});

test('plans: STOP pressed during a live approved run sends harness_stop_run with the parked conversation and records the stopped receipt', async t => {
  let stopArgs = null;
  let releaseRun = null;
  const ui = await mount(t, {
    status: statusFixture(),
    items: itemsFixture([]),
    plan_cards: [planCard({ plan_id: 'plan-5', entry_id: 'out-5', conversation_id: 'conv-5', goal: 'sort the photo library', proposed_message: 'Continue the parked goal: "sort the photo library".' })],
    plan_run: () => new Promise((_, rej) => { releaseRun = () => rej(new Error('cancelled by owner')); }),
    plan_stop: (args) => { stopArgs = args; return true; },
  });
  await ui.click(ui.byTestId('plan-approve'));
  assert.ok(ui.byTestId('plan-stop'), 'STOP is armed while the run is live (one click away)');
  await ui.click(ui.byTestId('plan-stop'));
  assert.ok(stopArgs, 'the stop actually hit the wire');
  assert.equal(stopArgs.conversationId, 'conv-5', 'the STOP rides the parked conversation');
  releaseRun();
  await ui.wait(50);
  const stops = ui.calls.filter(c => c.command === 'plan_record' && c.args.event === 'stopped');
  assert.equal(stops.length, 1, 'the stopped receipt records the STOP honestly');
  assert.ok(ui.byTestId('plan-note').textContent.includes('stopped by you'), 'the honest stop note is shown');
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});

// ---------------------------------------------------------------------------
// P4 sidecar form factor (2026-11-13): hand-off banner for screen-touching
// acts + one-key STOP. The banner lives exactly as long as the act does; Esc
// is the same STOP click and never waits for the run.
// ---------------------------------------------------------------------------

test('plans: a live computer_act raises the hand-off banner and Esc is the one-key STOP', async t => {
  let stopArgs = null;
  let releaseRun = null;
  const ui = await mount(t, {
    status: statusFixture(),
    items: itemsFixture([]),
    plan_cards: [planCard({ plan_id: 'plan-7', entry_id: 'out-7', conversation_id: 'conv-7', goal: 'fill the report form', proposed_message: 'Continue the parked goal: "fill the report form".' })],
    plan_run: () => new Promise((_, rej) => { releaseRun = () => rej(new Error('cancelled by owner')); }),
    plan_stop: (args) => { stopArgs = args; return true; },
  });
  assert.equal(ui.byTestId('hand-off-banner'), null, 'no banner before any screen work starts');
  await ui.click(ui.byTestId('plan-approve'));
  await ui.emit('agent-progress', { phase: 'call', tool: 'pai.computer_act', detail: 'clicking the form', at: '2026-11-13T09:00:00Z', run_id: 'conv-7' });
  const banner = ui.byTestId('hand-off-banner');
  assert.ok(banner, 'the banner is up while the act runs');
  assert.ok(ui.text().includes('granted workspace'), 'the banner names the granted-workspace boundary');
  assert.ok(banner.textContent.includes('Esc'), 'the banner names the one-key stop');

  // An unrelated tool must neither raise nor clear the banner (it belongs to
  // the act alone).
  await ui.emit('agent-progress', { phase: 'call', tool: 'pai.memory_search', detail: 'recalled memory', at: '2026-11-13T09:01:00Z', run_id: 'conv-7' });
  assert.ok(ui.byTestId('hand-off-banner'), 'an unrelated tool does not clear the banner');

  // Esc = the same STOP click, one key away.
  ui.dom.window.document.dispatchEvent(new ui.dom.window.KeyboardEvent('keydown', { key: 'Escape' }));
  await ui.wait(20);
  assert.ok(stopArgs, 'Esc actually hit the wire');
  assert.equal(stopArgs.conversationId, 'conv-7', 'the one-key STOP rides the parked conversation');
  releaseRun();
  await ui.wait(60);
  assert.equal(ui.byTestId('hand-off-banner'), null, 'the banner is gone once the run ends');
  const stops = ui.calls.filter(c => c.command === 'plan_record' && c.args.event === 'stopped');
  assert.equal(stops.length, 1, 'the run still records its own STOP receipt');
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});

test('plans: the act\'s own result clears the hand-off banner while the run continues', async t => {
  const ui = await mount(t, {
    status: statusFixture(),
    items: itemsFixture([]),
    plan_cards: [planCard({ plan_id: 'plan-8', entry_id: 'out-8', conversation_id: 'conv-8', goal: 'fill the report form', proposed_message: 'Continue the parked goal: "fill the report form".' })],
    plan_run: () => new Promise(() => { /* stays live past the act itself */ }),
  });
  await ui.click(ui.byTestId('plan-approve'));
  await ui.emit('agent-progress', { phase: 'call', tool: 'pai.computer_act', detail: 'typing the reply draft', at: '2026-11-13T09:00:00Z', run_id: 'conv-8' });
  assert.ok(ui.byTestId('hand-off-banner'), 'the banner is up while the act runs');
  await ui.emit('agent-progress', { phase: 'result', tool: 'pai.computer_act', detail: 'Done: typing finished', at: '2026-11-13T09:01:00Z', run_id: 'conv-8' });
  assert.equal(ui.byTestId('hand-off-banner'), null, 'the banner tracks exactly the live act, not the whole run');
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});

// ---------------------------------------------------------------------------
// P4 companion strip (2026-11-13): the popup keeps the alert/digest card and
// adds today's review badge + a quick ask on the SAME gated read-only lane.
// ---------------------------------------------------------------------------

const harnessQuickReply = {
  session_id: 's-1', route: 'L0', route_reason: 'plain ask', output: 'The patent fee deadline is this Friday.',
  steps: 1, tool_calls: 0, event_count: 0, elapsed_ms: 12, model_id: 'gemma-E2B', memory_namespace: 'n',
};

test('companion strip: today\'s review badge counts active items and re-reads on the items feed; absent when the vault is locked', async t => {
  const ui = await mount(t, {
    component: 'popup',
    items: itemsFixture([taskFixture(), taskFixture({ id: 'a2', state: 'snoozed' }), taskFixture({ id: 'a3' }), taskFixture({ id: 'a4', state: 'done' })]),
  });
  assert.equal(ui.byTestId('assistant-review-badge').textContent, '3 reviews',
    'three active reviews badge — done items are not revived into the count');
  await ui.emit('assistant-items-changed', { open: 1, snoozed: 0, total_active: 1, next_due: null });
  assert.equal(ui.ipc('assistant_list_items').length, 2, 'the badge refreshed on the items feed');
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});

test('companion strip: a locked vault shows no badge rather than a fake zero', async t => {
  const ui = await mount(t, {
    component: 'popup',
    commands: { assistant_list_items: () => { throw new Error(VAULT_LOCKED_MSG); } },
  });
  assert.equal(ui.byTestId('assistant-review-badge'), null, 'no badge when the truth is unknown');
  assert.ok(ui.text().includes('No active alert.'), 'the strip still renders');
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});

test('companion strip: quick ask sends the exact read-only lane wire args and renders the honest reply; Open hands the main assistant the floor', async t => {
  const ui = await mount(t, {
    component: 'popup',
    items: itemsFixture([]),
    commands: { harness_chat: () => ({ ...harnessQuickReply }) },
  });
  const openAsk = ui.byTestId('assistant-quick-ask-open');
  assert.ok(openAsk, 'the collapsed quick-ask control is the strip\'s default');
  assert.equal(ui.byTestId('assistant-quick-ask-input'), null, 'no input band before opened');
  await ui.click(openAsk);
  const input = ui.byTestId('assistant-quick-ask-input');
  assert.ok(input, 'the ask input opens');
  await ui.type(input, 'When is the patent fee deadline?');
  await ui.click(ui.byTestId('assistant-quick-ask-send'));

  const sent = ui.ipc('harness_chat');
  assert.equal(sent.length, 1, 'exactly one ask');
  const args = sent[0];
  assert.equal(args.message, 'When is the patent fee deadline?', 'the exact question rides');
  assert.deepEqual(args.conversationHistory, [], 'the fresh ask starts a fresh conversation');
  assert.equal(args.allowWorkspaceGoal, false, 'the quick ask never grants the execution lane');
  assert.match(args.conversationId, /^conv-quick-\d+$/, 'the ask runs in its own real conversation');
  assert.ok(args.personalMode === undefined || args.personalMode === false, 'the ask is the plain harness lane');

  const reply = ui.byTestId('assistant-quick-ask-reply');
  assert.ok(reply, 'the reply renders in place');
  assert.ok(reply.textContent.includes('patent fee deadline is this Friday'), 'the real answer text is shown');

  const seen = [];
  const unlisten = await ui.listen('unoone:show-assistant', e => seen.push(e.payload));
  try {
    await ui.click(ui.button('Open in assistant'));
    assert.deepEqual(seen, [{}], 'Open emits the cross-window request the main App focuses on');
  } finally {
    unlisten();
  }
  assert.ok(ui.windowCmds().some(c => c.endsWith('|hide')), 'the popup hides itself when handing off');
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});

test('companion strip: a failing ask shows the real error, never a fake answer; Ask again returns to the input', async t => {
  const ui = await mount(t, {
    component: 'popup',
    items: itemsFixture([]),
    commands: { harness_chat: () => { throw new Error('model server is not running'); } },
  });
  await ui.click(ui.byTestId('assistant-quick-ask-open'));
  await ui.type(ui.byTestId('assistant-quick-ask-input'), 'hello');
  await ui.click(ui.byTestId('assistant-quick-ask-send'));
  const err = ui.q('[data-testid="assistant-quick-ask"] .ap-error, [role="alert"]');
  assert.ok(err, 'the error alert renders');
  assert.ok(err.textContent.includes('model server is not running'), 'the real error text rides');
  assert.equal(ui.byTestId('assistant-quick-ask-reply'), null, 'no fake answer');
  await ui.click(ui.button('Close'));
  assert.ok(ui.byTestId('assistant-quick-ask-open'), 'Close returns to the collapsed control');
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});

// ---------------------------------------------------------------------------
// P4 draft hotkey chip (2026-11-13): Ctrl+Alt+D lands in the BACKEND; the
// popup reports the honest outcome — the draft in the clipboard, or exactly
// why not. It never reports a send.
// ---------------------------------------------------------------------------

test('draft chip: a ready draft reports the honest draft-only note and never a send', async t => {
  const ui = await mount(t, {
    component: 'popup',
    items: itemsFixture([]),
  });
  await ui.emit('unoone-draft-ready', {
    chars: 214, model_id: 'gemma-E2B', front_title: 'Mail — vendor reply',
    context_note: 'front window', note: 'Draft copied to your clipboard — review and paste it. Nothing was sent.',
  });
  const chip = ui.byTestId('assistant-draft-chip');
  assert.ok(chip, 'the chip renders');
  assert.equal(chip.getAttribute('role'), null, 'a ready draft is not an alert');
  assert.ok(chip.textContent.includes('Draft copied to your clipboard'), 'the honest draft-only sentence rides');
  assert.ok(chip.textContent.includes('Nothing was sent'), 'it always re-states draft-only');
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});

test('draft chip: a failed press shows the real error with the hotkey, never a fake ready note', async t => {
  const ui = await mount(t, {
    component: 'popup',
    items: itemsFixture([]),
  });
  await ui.emit('unoone-draft-ready', {
    error: 'Unlock UnoOne first — the draft lane reads your profile facts and writing style from the vault.',
    hotkey: 'Ctrl+Alt+D',
  });
  const chip = ui.byTestId('assistant-draft-chip');
  assert.ok(chip, 'the failure chip renders');
  assert.equal(chip.getAttribute('role'), 'alert', 'a failure is announced as an alert');
  assert.ok(chip.textContent.includes('Ctrl+Alt+D'), 'the hotkey names itself');
  assert.ok(chip.textContent.includes('Unlock UnoOne first'), 'the real reason rides');
  assert.equal(chip.textContent.includes('Draft copied'), false, 'never a fake ready note on failure');
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});

test('live lock gates private cards and late pause responses; unlock reloads without an items event', async t => {
  let finishPause;
  const ui = await mount(t, {
    items: standardItems(), reviewCard: reviewFixture(), plan_entries: [parkedEntry],
    facts: [{ fact_id: 'private', text: 'Private fact' }],
    commands: { assistant_set_paused: () => new Promise(resolve => { finishPause = resolve; }) },
  });
  await ui.click(ui.byTestId('assistant-toggle-pause'));
  ui.state.status = statusFixture({ vault_unlocked: false, last_note: 'private sweep detail' });
  await ui.emit('assistant-status-changed', ui.state.status);
  assert.equal(ui.byTestId('assistant-vault-locked').textContent, VAULT_LOCKED_MSG);
  assert.doesNotMatch(ui.text(), /Renewal deadline Friday|quarterly report|private sweep detail|Call the dentist/);
  assert.equal(ui.byTestId('personalization-facts-list'), null);
  finishPause(statusFixture({ paused: true }));
  await ui.flush();
  assert.ok(ui.byTestId('assistant-chip-locked'));
  assert.equal(ui.ipc('assistant_list_items').length, 1);
  ui.state.status = statusFixture();
  ui.state.items = itemsFixture([taskFixture({ title: 'Fresh after unlock' })]);
  await ui.emit('assistant-status-changed', ui.state.status);
  assert.equal(ui.byTestId('assistant-vault-locked'), null);
  assert.match(ui.text(), /Fresh after unlock/);
  assert.equal(ui.ipc('assistant_list_items').length, 2);
  assert.equal(ui.ipc('assistant_get_review_card').length, 2);
  await ui.unmount();
  assert.equal(ui.listeners(), 0);
});

test('lock discards drafts, late manual review and link responses across unlock', async t => {
  let finishReview, finishLink;
  const ui = await mount(t, { commands: {
    assistant_run_review_now: () => new Promise(resolve => { finishReview = resolve; }),
    whatsapp_link: () => new Promise(resolve => { finishLink = resolve; }),
  } });
  await ui.type(ui.byTestId('assistant-add-title'), 'Private draft');
  await ui.click(ui.byTestId('assistant-compose-review'));
  await ui.click(ui.byTestId('wa-link'));
  await ui.emit('assistant-status-changed', statusFixture({ vault_unlocked: false }));
  await ui.emit('assistant-status-changed', statusFixture());
  finishReview({ card: reviewFixture() });
  finishLink({ state: 'connecting' });
  await ui.flush();
  assert.equal(ui.byTestId('assistant-add-title').value, '');
  assert.equal(ui.byTestId('wa-qr-dialog'), null);
  assert.doesNotMatch(ui.text(), /Renewal deadline Friday/);
  assert.equal(ui.byTestId('assistant-compose-review').disabled, false);
});

test('a pushed review wins over a slow initial read; clearing the hour disables it once', async t => {
  let finish;
  const ui = await mount(t, { status: statusFixture({ review_hour: '10:15' }), commands: {
    assistant_get_review_card: () => new Promise(resolve => { finish = resolve; }),
    assistant_set_review_hour: args => statusFixture({ review_hour: args.reviewHour }),
  } });
  await ui.emit('assistant-review-card', reviewFixture());
  finish({ card: null });
  await ui.flush();
  assert.match(ui.text(), /Renewal deadline Friday/);
  const hour = ui.byTestId('assistant-review-hour');
  assert.equal(hour.value, '10:15');
  await ui.type(hour, '');
  hour.dispatchEvent(new Event('focusout', { bubbles: true }));
  await ui.flush();
  assert.equal(hour.value, '');
  hour.dispatchEvent(new Event('focusout', { bubbles: true }));
  await ui.flush();
  assert.deepEqual(ui.ipc('assistant_set_review_hour'), [{ reviewHour: null }]);
});

test('STOP survives lock and unlock while old and locked progress stays private', async t => {
  const ui = await mount(t, { plan_cards: [planCard()], plan_run: () => new Promise(() => {}), plan_stop: () => true });
  await ui.click(ui.byTestId('plan-approve'));
  const step = { phase: 'call', tool: 'pai.computer_act', detail: 'Private step', at: '12:30', run_id: 'conv-1' };
  await ui.emit('agent-progress', step);
  assert.match(ui.text(), /Private step/);
  await ui.emit('assistant-status-changed', statusFixture({ vault_unlocked: false }));
  await ui.emit('agent-progress', { ...step, detail: 'Hidden step' });
  await ui.click(ui.byTestId('plan-stop'));
  await ui.emit('assistant-status-changed', statusFixture());
  assert.doesNotMatch(ui.text(), /Private step|Hidden step/);
  assert.ok(ui.byTestId('plan-stop'));
  ui.dom.window.document.dispatchEvent(new ui.dom.window.KeyboardEvent('keydown', { key: 'Escape' }));
  await ui.flush();
  assert.deepEqual(ui.ipc('harness_stop_run'), [{ conversationId: 'conv-1' }, { conversationId: 'conv-1' }]);
});

test('STOP during approval prevents a delayed receipt from launching the harness', async t => {
  let approve;
  const ui = await mount(t, { plan_cards: [planCard()], plan_stop: () => true,
    commands: { plan_record: ({ event }) => event === 'approved'
      ? new Promise(resolve => { approve = resolve; }) : {} },
  });
  await ui.click(ui.byTestId('plan-approve'));
  await ui.click(ui.byTestId('plan-stop'));
  approve({});
  await ui.flush();
  assert.deepEqual(ui.ipc('plan_record').map(args => args.event), ['approved', 'stopped']);
  assert.deepEqual(ui.ipc('harness_chat'), []);
});

test('manual export is local, excludes suggestions, terminal rows, private metadata and ids', async t => {
  const ui = await mount(t, { status: statusFixture({ model_status: 'UNLOADED', enabled: false }), items: standardItems() });
  assert.equal(ui.byLabel('Reminder title').disabled, false);
  const button = ui.byTestId('assistant-export-manual');
  assert.match(button.textContent, /\(2\)/);
  const proto = ui.dom.window.HTMLAnchorElement.prototype;
  const original = proto.click;
  const create = URL.createObjectURL;
  let payload, filename;
  try {
    URL.createObjectURL = blob => { payload = blob; return 'blob:test'; };
    proto.click = function () { filename = this.download; };
    await ui.click(button);
    assert.equal(filename, 'unoone-reminders.json');
    const rows = JSON.parse(await payload.text());
    assert.deepEqual(rows.map(row => row.title), ['Renew the domain', 'Reply to Mira about the deck']);
    for (const row of rows) assert.deepEqual(Object.keys(row), ['title','category','state','due','snooze_until']);
    assert.deepEqual(mutations(ui), []);
    assert.equal(ui.ipc('provider_request').length, 0);
    await ui.emit('assistant-status-changed', statusFixture({ vault_unlocked: false }));
    assert.ok(!ui.byTestId('assistant-export-manual'));
  } finally {
    proto.click = original;
    URL.createObjectURL = create;
  }
});
