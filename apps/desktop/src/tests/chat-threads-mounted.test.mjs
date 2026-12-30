import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  mountChat, turn, deferred, reply,
} from './chat-view-harness.mjs';

// Mounted production ChatView tests for the threads feature (2026-10-16):
// the sidebar's per-thread list opens/creates chats through the same live
// ChatView instance. Same standing rules as chat-view-mounted.test.mjs —
// official mockIPC doubles, no native IPC/Rust/model/vault; thread behavior
// against the REAL backend is a separate live acceptance gate.

const THREAD_ID = '11112222-3333-4444-5555-666677778888';
const pair = (user, assistant) => [
  { role: 'user', content: user },
  { role: 'assistant', content: assistant },
];

test('opening a sidebar thread loads exactly that transcript, with exact recall args and no archive banner', async t => {
  const sessions = [];
  const ui = await mountChat(t, {
    chatProps: {
      threadRequest: { threadId: THREAD_ID, nonce: 1 },
      onSessionChange: id => sessions.push(id),
      onThreadsDirty: () => {},
    },
    commands: {
      chat_recall_thread: _args => ({ turns: [turn('What is my plan?', 'Your plan is recorded.', THREAD_ID)] }),
    },
  });
  // The bindings convert to the wire's camelCase keys (tauri.ts invoke);
  // the backend maps them back to its snake_case parameters.
  assert.deepEqual(ui.ipc('chat_recall_thread'), [{ threadId: THREAD_ID, limit: 200 }]);
  // The app-start global recall raced at mount (default archive turns are in
  // play) and must NOT surface here: the thread's transcript replaced it in
  // place and the banner never appeared.
  assert.deepEqual(ui.messages(), pair('What is my plan?', 'Your plan is recorded.'));
  assert.doesNotMatch(ui.text(), /Restored \d+ turns? from your vault for display/);
  assert.deepEqual(sessions, [THREAD_ID], 'the panel reports the open thread');
  await ui.unmount();
});

test('a New chat request yields an empty transcript, no thread recall, no banner (StrictMode safe)', async t => {
  const sessions = [];
  const ui = await mountChat(t, {
    strict: true,
    chatProps: {
      threadRequest: { threadId: null, nonce: 1 },
      onSessionChange: id => sessions.push(id),
      onThreadsDirty: () => {},
    },
  });
  assert.deepEqual(ui.ipc('chat_recall_thread'), [], 'New chat recalls nothing');
  // The same race as the thread-open test: the app-start recall must NOT
  // land in the fresh chat (generation guard), and StrictMode's double
  // effects must not apply the request twice.
  assert.deepEqual(ui.messages(), []);
  assert.doesNotMatch(ui.text(), /Restored \d+ turns? from your vault for display/);
  assert.deepEqual(sessions, [null]);
  await ui.unmount();
});

test('sending in an open thread keeps the whole turn on the thread session id', async t => {
  let dirty = 0;
  const ui = await mountChat(t, {
    turns: [],
    chatProps: {
      threadRequest: { threadId: THREAD_ID, nonce: 1 },
      onSessionChange: () => {},
      onThreadsDirty: () => { dirty += 1; },
    },
    commands: {
      chat_recall_thread: () => ({
        turns: [turn('What is my plan?', 'Your plan is recorded.', THREAD_ID)],
      }),
    },
  });
  await ui.send('continue my plan');
  const [args] = ui.ipc('harness_chat');
  assert.equal(args.conversationId, THREAD_ID, 'the run keeps the thread id as its conversation id');
  const [saved] = ui.ipc('save_chat_turn');
  // Wire keys are camelCase (tauri.ts invoke converts before tauriInvoke);
  // the backend maps them back to its snake_case parameters.
  assert.deepEqual(saved, { saveToken:'session-a',
    sessionId: THREAD_ID,
    userMessage: 'continue my plan',
    assistantMessage: 'Mounted mock answer.',
  });
  assert.ok(dirty >= 1, 'the thread list is marked dirty after the turn lands');
  assert.deepEqual(ui.messages(), [
    ...pair('What is my plan?', 'Your plan is recorded.'),
    { role: 'user', content: 'continue my plan' },
    { role: 'assistant', content: 'Mounted mock answer.' },
  ]);
  await ui.unmount();
});

test('a mid-run New chat hands the in-flight turn over and the reply routes back to its own thread buffer', async t => {
  const pending = deferred();
  const sessions = [];
  let dirty = 0;
  const ui = await mountChat(t, {
    turns: [],
    harness: () => pending.promise,
    chatProps: {
      onSessionChange: id => sessions.push(id),
      onThreadsDirty: () => { dirty += 1; },
    },
  });
  await ui.send('first question');
  const sendSession = ui.ipc('harness_chat')[0].conversationId;
  assert.ok(ui.textarea().disabled, 'generating thread composer');
  // App orders a New chat while the run is still in flight.
  await ui.rerender({ threadRequest: { threadId: null, nonce: 1 } });
  assert.deepEqual(sessions, [null], 'the panel reports the fresh chat');
  assert.deepEqual(ui.messages(), [], 'the fresh chat is empty; the pending bubble moved to the buffer');
  assert.doesNotMatch(ui.text(), /first question/, 'nothing of the in-flight turn shows in the new chat');
  // The OTHER thread's composer is usable while the background run runs.
  assert.equal(ui.textarea().disabled, false, 'per-session generating state does not leak across threads');
  // The run lands elsewhere.
  await ui.settle(pending, reply('background answer'));
  assert.deepEqual(ui.messages(), [], 'nothing bleeds into the new chat');
  assert.deepEqual(ui.ipc('save_chat_turn'), [{ saveToken:'session-a',
    sessionId: sendSession,
    userMessage: 'first question',
    assistantMessage: 'background answer',
  }], 'exactly one save, addressed to the originating thread session (camelCase wire keys)');
  assert.ok(dirty >= 1);
  await ui.unmount();
});

test('a thread opened mid-run (other thread generating) shows its history without banner or generation bleed', async t => {
  const pending = deferred();
  const ui = await mountChat(t, {
    turns: [],
    harness: () => pending.promise,
    chatProps: {},
  });
  await ui.send('run on the fresh chat');
  // Switch to a REAL thread while the run is in flight.
  await ui.rerender({ threadRequest: { threadId: THREAD_ID, nonce: 1 } });
  assert.deepEqual(ui.messages(), [], 'the thread has no turns yet');
  assert.ok(!ui.text().includes('run on the fresh chat'), 'the other run\'s bubble stays out');
  assert.equal(ui.textarea().disabled, false, 'typing is available in the open thread');
  assert.equal(ui.text().includes('stopRequested'), false);
  await ui.unmount();
});