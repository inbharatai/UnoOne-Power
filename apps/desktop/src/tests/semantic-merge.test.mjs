// Semantic-memory merge tests: the encrypted turn-embedding recall is
// REFERENCE — it rides BEFORE the primary block (oldest-first, demarcated by
// an end-marker), so the visible conversation and the current request are
// always the model's LAST read (2026-11-18 owner-live catch: a recall block
// riding after the visible history let a small model answer a different
// person from an archived turn). Within the backend's 24-entry assembly cap,
// pair adjacency preserved and duplicates dropped. Pure functions — no
// React, Tauri, model, or vault required.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { mergeSemanticIntoHistory, shouldRecallSemanticTurns, isLiveControlRequest } from '../src/lib/chatContext.ts';

const pairEntries = (userText, answer) => [
  { role: 'user', content: userText },
  { role: 'assistant', content: answer },
];

function semanticTurn(userText, answer, timestamp = '2026-08-01T00:00:00Z') {
  return {
    session_id: 'old-session',
    user_message: userText,
    assistant_message: answer,
    timestamp,
    score: 0.6,
  };
}

test('empty semantic list returns primary history unchanged', () => {
  const primary = pairEntries('recent question', 'recent answer');
  const result = mergeSemanticIntoHistory(primary, [], '');
  assert.equal(result.semanticPairs, 0);
  assert.deepEqual(result.history.map(e => e.role), ['user', 'assistant']);
});

test('semantic archive rides BEFORE the visible block, oldest-first, demarcated', () => {
  const primary = pairEntries('Continue the garden controller plan', 'The controller needs tested sensors.');
  const semantic = [
    semanticTurn('garden controller safety review', 'The controller needs a safe sensor limit.', '2026-11-12T00:00:00Z'),
    semanticTurn('garden controller design', 'Garden controllers need moisture sensors.', '2026-06-01T00:00:00Z'),
  ];
  const result = mergeSemanticIntoHistory(primary, semantic, 'Continue the previous garden controller plan');
  assert.equal(result.semanticPairs, 2);
  // Reference block first: oldest archive pair opens the whole history.
  assert.match(result.history[0].content, /\[Archived memory matched to this request/);
  assert.ok(result.history[0].content.includes('garden controller design'));
  assert.equal(result.history[1].content, 'Garden controllers need moisture sensors.');
  assert.equal(result.history[2].content, 'garden controller safety review');
  assert.equal(result.history[3].content, 'The controller needs a safe sensor limit.');
  // Demarcation closes the archive; the visible conversation rides LAST so
  // the newest pair is the model's final read before the request.
  assert.match(result.history[4].content, /\[End of archived memory block\]/);
  assert.equal(result.history[5].content, 'Continue the garden controller plan');
  assert.equal(result.history[6].content, 'The controller needs tested sensors.');
});

test('a semantic hit that is already in the primary selection is dropped', () => {
  const recentUser = 'what is my WhatsApp digest plan?';
  const primary = pairEntries(recentUser, 'The digest ships at 9am daily.');
  const semantic = [semanticTurn(recentUser, 'The digest ships at 9am daily.')];
  const result = mergeSemanticIntoHistory(primary, semantic, 'What was my WhatsApp digest plan from last time?');
  assert.equal(result.semanticPairs, 0);
  assert.deepEqual(result.history.map(e => e.role), ['user', 'assistant']);
});

test('the combined array never exceeds the 24-entry backend cap', () => {
  const primary = [];
  for (let index = 0; index < 20; index++) {
    primary.push(...pairEntries(`question ${index}`, `answer ${index}`));
  }
  assert.equal(primary.length, 40); // 20 frontend pairs = 40 entries
  const semantic = [
    semanticTurn('garden controller decision', 'moisture sensors'),
    semanticTurn('garden controller design', 'tested irrigation'),
    semanticTurn('garden controller safety', 'safe limits'),
    semanticTurn('garden controller schedule', 'watering schedule'),
    semanticTurn('model manager audit', 'E2B/E4B/E12B'),
  ];
  const result = mergeSemanticIntoHistory(primary, semantic, 'Continue the previous garden controller plan');
  assert.ok(result.history.length <= 24, `expected <= 24 entries, got ${result.history.length}`);
  // 7 surviving primary pairs (15-entry primary allowance minus the end
  // marker line), then the 8-entry (4 pair) semantic block + demarcation.
  assert.equal(result.history[0].content.startsWith('[Archived memory'), true);
  assert.ok(result.history.some(e => e.role === 'user' && e.content.includes('[End of archived memory block]')));
  assert.equal(
    result.history[result.history.length - 1].content,
    'answer 19',
    'the newest visible pair is the model\'s last read',
  );
  for (const candidate of ['garden controller decision', 'garden controller design', 'garden controller safety', 'garden controller schedule']) {
    assert.ok(result.history.some(e => e.role === 'user' && e.content.includes(candidate)), candidate);
  }
  assert.ok(!result.history.some(e => e.role === 'user' && e.content.includes('model manager audit')));
});

test('fresh self-contained prompts do not inherit semantically similar old tasks', () => {
  for (const text of [
    'Reply with exactly: 27B_READY',
    'What is the current weather?',
    'Write a new essay about Mahatma Gandhi',
    'Open Bubble Shooter',
  ]) {
    assert.equal(shouldRecallSemanticTurns(text, 'new-task'), false, text);
  }
  assert.equal(isLiveControlRequest('Open Bubble Shooter'), true);
  assert.equal(isLiveControlRequest('Open Notebook'), true);
});

test('explicit, specific cross-chat continuations may recall semantic history', () => {
  assert.equal(
    shouldRecallSemanticTurns('Continue the previous garden controller design', 'continuation-not-found'),
    true,
  );
  assert.equal(
    shouldRecallSemanticTurns('What do you remember about the earlier Gandhi essay?', 'new-task'),
    true,
  );
  assert.equal(shouldRecallSemanticTurns('Continue the previous plan', 'continuation-not-found'), false);
});

test('semantic results must match at least two subject terms in the explicit query', () => {
  const primary = pairEntries('What did we do last time about the Gandhi essay?', '');
  const irrelevant = semanticTurn('Reply with exactly: 27B_READY', 'The user worked on an S3 file task.', '2026-11-12T00:00:00Z');
  const relevant = semanticTurn('Write a Gandhi essay in three sections', 'A Gandhi essay draft.', '2026-06-01T00:00:00Z');
  const result = mergeSemanticIntoHistory(primary, [irrelevant, relevant], 'What did we do last time about the Gandhi essay?');
  assert.equal(result.semanticPairs, 1);
  assert.ok(result.history.some(e => e.role === 'user' && e.content.includes('Write a Gandhi essay')));
  assert.ok(!result.history.some(e => e.role === 'assistant' && e.content.includes('S3 file task')));
});
