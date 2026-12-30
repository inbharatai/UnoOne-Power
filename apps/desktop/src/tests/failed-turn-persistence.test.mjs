import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  mountChat,
} from './chat-view-harness.mjs';

// Failed-turn persistence (2026-11-23 live catch): turns that end in the
// throw path (pipeline errors, plan-gate rejections) must ALSO persist —
// the request plus the honest failure — or the thread the owner watched
// vanishes on the next chat switch and no session can recall why it failed.
// persistTurn=false branches (user stop, personal atomic saves) keep their
// own semantics and are covered by the existing threads battery.

test('a failed harness run persists the request plus the honest failure ending', async t => {
  const ui = await mountChat(t, {
    turns: [],
    chatProps: {
      threadRequest: { threadId: null, nonce: 1 },
      onSessionChange: () => {},
      onThreadsDirty: () => {},
    },
    commands: {
      // Simulates the fullAccess lane throwing mid-run (defect #32 family:
      // "Agent pipeline stopped: ..."). The mock propagate makes the invoke
      // reject, so the catch path behaves like production.
      harness_chat: () => {
        throw new Error('Agent pipeline stopped: provider_failed:pai.model.read: connection reset');
      },
    },
  });
  await ui.send('crash the run for the receipt');
  const saves = ui.ipc('save_chat_turn');
  assert.equal(saves.length, 1, 'exactly one persistence write for the failed turn');
  const [saved] = saves;
  assert.equal(saved.userMessage, 'crash the run for the receipt');
  assert.match(saved.assistantMessage, /⚠️ The run stopped with an error: Agent pipeline stopped/, 'the failure carries the honest pipeline reason (the throw-path frame wording may repeat)');
  assert.match(saved.assistantMessage, /recorded honestly/, 'the ending states its own honesty clause');
  await ui.unmount();
});
