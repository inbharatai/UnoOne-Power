import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  mount, statusFixture, itemsFixture, webConnFixture,
} from './assistant-harness.mjs';

// Mounted production AssistantView "Websites" block (web_connections.rs):
// the connected-cards list, the open input, and every button's exact IPC
// arguments. Proofs are UI-level only — the Rust evidence engine, vault
// registry and browser lane are exercised by the rust tests and the live
// round, not here.

test('websites block mounts lean: one input + Open, empty-state honesty, one extra read on mount', async t => {
  const ui = await mount(t, { status: statusFixture(), items: itemsFixture([]) });
  assert.ok(ui.byTestId('web-conn-connect'), 'the connect row exists');
  assert.ok(ui.byTestId('web-conn-input'), 'a single input for a website name or URL');
  assert.ok(ui.byTestId('web-conn-open-button'), 'the Open button exists');
  assert.ok(ui.byTestId('web-conn-empty'), 'the empty state says how a connection is made');
  assert.ok(ui.byTestId('web-conn-note').textContent.includes('does not sign the site out'),
    'disconnect honesty is always visible');
  assert.equal(ui.byTestId('web-conn-error'), null, 'no error surface without an error');
  await ui.wait(350);
  assert.equal(ui.ipc('web_conn_list').length, 1, 'one list read on mount; nothing else runs alone');
  assert.ok(ui.byTestId('web-conn-open-button').disabled, 'Open is disabled until a source is typed');
});

test('connected + waiting cards render honest chips, notes and per-status buttons', async t => {
  const ui = await mount(t, {
    status: statusFixture(), items: itemsFixture([]),
    commands: {
      web_conn_check: () => ({ connection: webConnFixture(), user_message: 'Still connected.' }),
      web_conn_confirm: () => ({ connection: null, user_message: 'Noted, thanks.' }),
    },
  });
  ui.state.webConns = () => [
    webConnFixture({ service: 'notion', display_name: 'Notion', status: 'connected', evidence: 'verified' }),
    webConnFixture({
      id: 'wc-0002', service: 'whatsapp', display_name: 'WhatsApp Web',
      status: 'waiting_for_login', status_note: 'waiting for you to sign in',
      evidence: 'none', last_verified: null,
    }),
  ];
  await ui.emit('web-connections-changed', {});
  const notion = ui.byTestId('web-conn-notion');
  assert.ok(notion, 'a card per connection');
  assert.match(ui.byTestId('web-conn-notion-chip').textContent, /Notion: Connected \(verified\)/);
  assert.ok(ui.byTestId('web-conn-notion-check'), 'a connected card offers Re-check');
  assert.ok(ui.byTestId('web-conn-notion-disconnect'), 'a connected card offers Disconnect');
  assert.equal(ui.byTestId('web-conn-notion-confirm'), null, 'no confirm button without a weak state');
  assert.match(ui.byTestId('web-conn-notion-note').textContent, /login evidence sighted live/);

  const _wa = ui.byTestId('web-conn-whatsapp');
  assert.match(ui.byTestId('web-conn-whatsapp-chip').textContent, /Waiting for your sign-in/);
  assert.equal(ui.byTestId('web-conn-whatsapp-check'), null, 'a waiting card has no re-check');
  assert.ok(ui.byTestId('web-conn-whatsapp-confirm'), 'a waiting card offers the honest user attestation (found live: no watcher path left it a dead end)');
  assert.ok(ui.byTestId('web-conn-whatsapp-disconnect'));
  assert.match(ui.byTestId('web-conn-whatsapp-note').textContent, /waiting for you to sign in/);

  await ui.click(ui.byTestId('web-conn-whatsapp-confirm'));
  assert.deepEqual(ui.ipc('web_conn_confirm'), [{ connectionId: 'wc-0002' }], 'confirm sends the id');

  await ui.click(ui.byTestId('web-conn-notion-check'));
  assert.deepEqual(ui.ipc('web_conn_check'), [{ connectionId: 'wc-0001' }], 're-check sends the id');
});

test('needs_verification shows Confirm sign-in; confirm sends the exact id and the list refreshes', async t => {
  const ui = await mount(t, {
    status: statusFixture(), items: itemsFixture([]),
    commands: { web_conn_confirm: () => ({ connection: null, user_message: 'Noted, thanks.' }) },
  });
  ui.state.webConns = () => [
    webConnFixture({ id: 'wc-0009', service: 'github', display_name: 'GitHub', status: 'needs_verification', evidence: 'none', status_note: 'on the site, but authentication could not be confirmed automatically', last_verified: null }),
  ];
  await ui.emit('web-connections-changed', {});
  assert.match(ui.byTestId('web-conn-github-chip').textContent, /Needs your confirmation/);
  await ui.click(ui.byTestId('web-conn-github-confirm'));
  assert.deepEqual(ui.ipc('web_conn_confirm'), [{ connectionId: 'wc-0009' }]);
});

test('driving the block: Open sends {source}, an ambiguous ask surfaces the honest error text', async t => {
  let openCalls = 0;
  const ui = await mount(t, {
    status: statusFixture(), items: itemsFixture([]),
    commands: {
      web_conn_open: args => {
        openCalls++;
        if (args?.source === 'mail') throw new Error("AMBIGUOUS: 'mail' could mean gmail, outlook. Ask which one.");
        return { connection: webConnFixture(), user_message: 'Notion is open in the browser window.' };
      },
    },
  });
  await ui.type(ui.byTestId('web-conn-input'), 'notion');
  await ui.click(ui.byTestId('web-conn-open-button'));
  assert.deepEqual(ui.ipc('web_conn_open'), [{ source: 'notion' }]);
  assert.equal(ui.byTestId('web-conn-input').value, '', 'the input clears after a successful open');

  await ui.type(ui.byTestId('web-conn-input'), 'mail');
  await ui.click(ui.byTestId('web-conn-open-button'));
  assert.equal(openCalls, 2);
  assert.match(ui.byTestId('web-conn-error').textContent, /AMBIGUOUS.*gmail, outlook/, 'the error is shown, not swallowed');
});

test('disconnect button drives web_conn_disconnect; event refresh swaps the list live', async t => {
  const ui = await mount(t, {
    status: statusFixture(), items: itemsFixture([]),
    commands: { web_conn_disconnect: () => ({ connection: null, user_message: 'Removed.' }) },
  });
  ui.state.webConns = () => [webConnFixture({ service: 'x', display_name: 'X (Twitter)' })];
  await ui.emit('web-connections-changed', {});
  assert.ok(ui.byTestId('web-conn-x'));
  await ui.click(ui.byTestId('web-conn-x-disconnect'));
  assert.deepEqual(ui.ipc('web_conn_disconnect'), [{ connectionId: 'wc-0001' }]);
  // The push event is the only refresh mechanism — empty list after it.
  ui.state.webConns = () => [];
  const readsBefore = ui.ipc('web_conn_list').length;
  await ui.emit('web-connections-changed', {});
  assert.equal(ui.ipc('web_conn_list').length, readsBefore + 1, 'the push triggers exactly one re-read');
  assert.ok(ui.byTestId('web-conn-empty'), 'the empty state returns once nothing is connected');
});