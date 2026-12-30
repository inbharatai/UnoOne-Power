import assert from 'node:assert/strict';
import { test } from 'node:test';
import { mount } from '../assistant-harness.mjs';

// Mounted production Sidebar tests (threads + grouped navigation, 2026-10-16).
// No native IPC/Rust/model/vault — mockIPC doubles only. Sidebar issues no
// IPC of its own beyond the pre-existing vault/assistant reads, so
// commandsCalled() stays ['get_vault_status', 'assistant_list_items'] in
// every test here.

const thread = (id, title, updated_at) => ({
  id, title, preview: `${title} preview`,
  created_at: '2026-10-16T08:00:00Z',
  updated_at: updated_at ?? '2026-10-16T09:00:00Z',
});
const threadProps = extras => ({
  component: 'sidebar',
  props: {
    threads: [
      thread('11112222-3333-4444-5555-666677778888', 'Invoice dashboard plan'),
      thread('99998888-7777-4444-5555-666677778888', 'Garden irrigation controller', '2026-10-16T11:00:00Z'),
    ],
    activeSessionId: '99998888-7777-4444-5555-666677778888',
    onOpenThread: () => {}, onNewChat: () => {}, onDeleteThread: () => {},
    ...extras,
  },
});

test('sidebar: thread rows render in the vault order with the active one selected', async t => {
  let opened = null;
  const ui = await mount(t, threadProps({
    onOpenThread: id => { opened = id; },
  }));
  const rows = ui.qa('[data-testid="chat-thread-list"] > .nav-thread');
  assert.deepEqual(rows.map(r => r.getAttribute('data-testid')), [
    'chat-thread-11112222-3333-4444-5555-666677778888',
    'chat-thread-99998888-7777-4444-5555-666677778888',
  ]);
  assert.match(rows[0].textContent.trim(), /Invoice dashboard plan/);
  assert.ok(rows[1].classList.contains('selected'), 'activeSessionId thread is highlighted');
  assert.ok(!rows[0].classList.contains('selected'));
  // Opening a row hands the thread id to App; it is not a navigation click.
  await ui.click(rows[0]);
  assert.equal(opened, '11112222-3333-4444-5555-666677778888');
  assert.deepEqual(ui.commandsCalled(), ['get_vault_status', 'assistant_list_items']);
  assert.equal(ui.listeners(), 1, 'only the Assistant badge listener remains; run events stay in Chat');
});

test('sidebar: "New chat" fires the App gesture, not a navigation, when the handler exists', async t => {
  let newChatCount = 0;
  const navigated = [];
  const ui = await mount(t, threadProps({
    onNewChat: () => { newChatCount += 1; },
    onNavigate: view => navigated.push(view),
  }));
  await ui.click(ui.byTestId('chat-new'));
  assert.equal(newChatCount, 1);
  assert.deepEqual(navigated, [], 'New chat is a thread gesture, not a view switch');
  assert.deepEqual(ui.commandsCalled(), ['get_vault_status', 'assistant_list_items']);
});

test('sidebar: without handlers the rows degrade to the plain chat navigation (harness/fallback rule)', async t => {
  const navigated = [];
  const ui = await mount(t, { component: 'sidebar', props: { threads: [thread('11112222-3333-4444-5555-666677778888', 'Solo thread')], onNavigate: view => navigated.push(view) } });
  await ui.click(ui.byTestId('chat-new'));
  await ui.click(ui.qa('[data-testid="chat-thread-11112222-3333-4444-5555-666677778888"]')[0]);
  assert.deepEqual(navigated, ['chat', 'chat']);
});

test('sidebar: delete is two steps inside the row — confirm does the delete, cancel does not', async t => {
  const deleted = [];
  const deleteProps = () => ({
    component: 'sidebar',
    props: {
      threads: [thread('11112222-3333-4444-5555-666677778888', 'Invoice dashboard plan'), thread('99998888-7777-4444-5555-666677778888', 'Second thread')],
      activeSessionId: null,
      onDeleteThread: id => { deleted.push(id); },
    },
  });
  const ui = await mount(t, deleteProps());
  const rowId = 'chat-thread-99998888-7777-4444-5555-666677778888';
  const delButton = () => ui.byTestId(`chat-thread-delete-99998888-7777-4444-5555-666677778888`);
  // First click asks inside the row.
  await ui.click(delButton());
  assert.deepEqual(deleted, [], 'no delete before the confirmation click');
  assert.match(ui.byTestId(rowId).textContent, /Delete\?DeleteCancel/);
  await ui.click(ui.button('Cancel'));
  assert.ok(delButton(), 'cancel restores the row, thread intact');
  assert.deepEqual(deleted, []);
  // Second sequence: delete this time.
  await ui.click(delButton());
  await ui.click(ui.button('Delete'));
  assert.deepEqual(deleted, ['99998888-7777-4444-5555-666677778888']);
  assert.deepEqual(ui.commandsCalled(), ['get_vault_status', 'assistant_list_items'],
    'Sidebar records the choice only; the vault delete is App/IPC work the sidebar does not issue');
});

test('sidebar: an empty thread list shows the honest empty text, not a fake list', async t => {
  const ui = await mount(t, { component: 'sidebar', props: { threads: [] } });
  const empty = ui.byTestId('chat-threads-empty');
  assert.ok(empty, 'empty marker present');
  assert.match(empty.textContent, /Your chats will appear here\./);
  assert.equal(ui.byTestId('chat-thread-list'), null);
  assert.deepEqual(ui.commandsCalled(), ['get_vault_status', 'assistant_list_items']);
});

test('sidebar: no thread props at all renders no list rows (harness mounts unchanged)', async t => {
  const ui = await mount(t, { component: 'sidebar' });
  assert.equal(ui.byTestId('chat-thread-list'), null);
  assert.equal(ui.byTestId('chat-threads-empty'), null);
  assert.ok(ui.byTestId('chat-new'), 'New chat affordance always exists');
  assert.equal(ui.listeners(), 1, 'no run-feed listeners are attached to the sidebar');
});

test('sidebar: a run-blocked thread disables its delete with an honest reason', async t => {
  const ui = await mount(t, threadProps({
    runBlockingThreads: ['11112222-3333-4444-5555-666677778888'],
  }));
  const blocked = ui.byTestId('chat-thread-delete-11112222-3333-4444-5555-666677778888');
  assert.equal(blocked.disabled, true);
  assert.match(blocked.title, /still being generated/);
  const free = ui.byTestId('chat-thread-delete-99998888-7777-4444-5555-666677778888');
  assert.equal(free.disabled, false);
});

test('sidebar: groups default collapsed, rows still findable, and the choice persists to storage', async t => {
  const ui = await mount(t, threadProps({}));
  for (const [key, pattern] of [
    ['data', /Memory|Vault|Model|Knowledge/],
    ['advanced', /Accessibility/],
    ['system', /Capabilities|Hardware|Settings/],
  ]) {
    const group = ui.byTestId(`nav-group-${key}`);
    assert.ok(group, `group ${key} present`);
    assert.equal(group.hasAttribute('open'), false, `${key} starts collapsed`);
    // Children render unconditionally while closed — they stay findable.
    assert.match(group.textContent, pattern);
  }
  // Text is present but hidden by CSS rules only (display, not removal).
  assert.ok(ui.text().includes('Settings'));
  // Toggle once: the jsdom toggle event lands asynchronously, so wait for it.
  await ui.click(ui.byTestId('nav-group-data').querySelector('summary'));
  await ui.wait(30);
  assert.match(ui.storage('unoone.navGroups'), /"data":true/);
  assert.ok(ui.byTestId('nav-group-data').hasAttribute('open'), 'clicking the summary opens the group');
  await ui.click(ui.byTestId('nav-group-data').querySelector('summary'));
  await ui.wait(30);
  assert.match(ui.storage('unoone.navGroups'), /"data":false/);
});

test('sidebar: Live Work stays inside Chat instead of a separate navigation destination', async t => {
  const ui = await mount(t, threadProps({}));
  // Live Work is shown on the active turn and the completed chat message.
  for (const label of ['Chat', 'Assistant', 'Data Controls', 'Memory', 'Vault', 'Model', 'Knowledge', 'Accessibility', 'Capabilities', 'Hardware', 'Settings']) {
    assert.ok(
      ui.qa('.nav-item').some(el => el.textContent.trim() === label),
      `nav item "${label}" still present`
    );
  }
  assert.ok(!ui.qa('.nav-item').some(el => el.textContent.trim() === 'Live Work'));
  assert.ok(ui.text().includes('Assistant'));
});
// Minimize the old chats (2026-10-16 owner request): one control collapses
// the entire past-chat strip; the choice persists per device via storage.
test('sidebar: minimize control collapses the whole past-chat strip and can restore it', async t => {
  const ui = await mount(t, threadProps({}));
  const toggle = ui.byTestId('chat-threads-minimize');
  assert.ok(toggle, 'minimize control present above the strip');
  assert.equal(toggle.getAttribute('aria-expanded'), 'true', 'strip starts expanded');
  assert.match(toggle.textContent, /Past chats \(2\)/);
  await ui.click(toggle);
  await ui.wait(30);
  assert.ok(!ui.byTestId('chat-thread-list'), 'collapsed: the strip rows are gone');
  assert.equal(toggle.getAttribute('aria-expanded'), 'false');
  assert.equal(toggle.getAttribute('aria-expanded') !== null, true, 'button keeps its expanded state');
  assert.equal(ui.storage('unoone.chatThreadsOpen'), 'min', 'collapsed choice persists');
  await ui.click(toggle);
  await ui.wait(30);
  const rows = ui.qa('[data-testid="chat-thread-list"] > .nav-thread');
  assert.equal(rows.length, 2, 're-expanding restores the threads');
  assert.equal(ui.storage('unoone.chatThreadsOpen'), 'open');
  assert.deepEqual(ui.commandsCalled(), ['get_vault_status', 'assistant_list_items']);
});

test('sidebar: no minimize control with an empty chat list', async t => {
  const empty = await mount(t, threadProps({ threads: [] }));
  assert.ok(!empty.byTestId('chat-threads-minimize'), 'nothing to minimize with zero chats');
  assert.ok(empty.byTestId('chat-threads-empty'), 'empty state honest text still shows');
});

test('sidebar: no minimize control on a bare mount with no threads prop at all', async t => {
  const bare = await mount(t, threadProps({ threads: undefined }));
  assert.equal(bare.byTestId('chat-threads-minimize'), null, 'bare mounts render no minimize control');
  assert.equal(bare.byTestId('chat-thread-list'), null);
});

test('sidebar: new chat still fires while the past-chat strip is minimized', async t => {
  let newChatCount = 0;
  const navigated = [];
  const ui = await mount(t, threadProps({
    onNewChat: () => { newChatCount += 1; },
    onNavigate: view => navigated.push(view),
  }));
  await ui.click(ui.byTestId('chat-threads-minimize'));
  await ui.wait(30);
  assert.ok(!ui.byTestId('chat-thread-list'));
  await ui.click(ui.byTestId('chat-new'));
  assert.equal(newChatCount, 1, 'New chat gesture still reaches App with the strip minimized');
  assert.deepEqual(navigated, [], 'and it is still not a view switch');
  assert.deepEqual(ui.commandsCalled(), ['get_vault_status', 'assistant_list_items']);
});

test('sidebar: agent run events do not create a separate execution-activity panel', async t => {
  const ui = await mount(t, threadProps());
  await ui.emit('agent-run', { run_id: 'run-abc', status: 'started', at: '2026-10-17T09:00:00Z' });
  await ui.emit('agent-progress', { phase: 'call', tool: 'fs.mkdir', detail: 'creating folder', at: '2026-10-17T09:00:01Z', run_id: 'run-abc' });
  await ui.emit('agent-run', { run_id: 'run-abc', status: 'finished', at: '2026-10-17T09:01:00Z' });
  assert.equal(ui.byTestId('execution-activity'), null);
  assert.equal(ui.byTestId('run-feed-minimize'), null);
  assert.deepEqual(ui.commandsCalled(), ['get_vault_status', 'assistant_list_items']);
});

test('sidebar: icon rail keeps native button names and a route to Model', async t => {
  const navigated = [];
  const ui = await mount(t, threadProps({ currentView: 'chat', onNavigate: id => navigated.push(id) }));
  assert.equal(ui.byTestId('nav-chat').getAttribute('aria-current'), 'page');
  const buttons = ui.qa('button.nav-item');
  assert.equal(buttons.length, ui.qa('.nav-item').length);
  assert.ok(buttons.every(b => b.getAttribute('aria-label')));
  await ui.click(buttons.find(b => b.getAttribute('aria-label') === 'Model'));
  assert.deepEqual(navigated, ['model']);
});
