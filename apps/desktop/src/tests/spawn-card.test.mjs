// Agent spawn activity grouping (2026-11-12, spawn-visibility UX).
// Node 24's built-in type stripping executes the production pure helper —
// no copied logic, no jsdom: grouping is a pure event-stream reduction.
import assert from 'node:assert/strict';
import test from 'node:test';
import { groupSpawnActivity, isSubagentRun, modeFromMeta } from '../src/components/spawnActivity.ts';

const childTick = (runId, phase, detail, at) => ({
  phase,
  tool: 'fs.write',
  detail,
  at,
  kind: null,
  code_preview: null,
  run_id: runId,
});
const spawnResult = (meta, detail) => ({
  phase: 'result',
  tool: 'agent.spawn',
  detail: detail || 'Done: Sub-agent … report',
  at: '14:10:00',
  kind: 'spawn',
  code_preview: null,
  meta,
});

test('child ticks group into one card per child, arrival order preserved', () => {
  const { cards, rest } = groupSpawnActivity([
    childTick('[subagent-ab12cd34]', 'call', '[subagent-ab12cd34] Reading notes/vault.md', '14:09:10'),
    childTick('[subagent-ab12cd34]', 'result', '[subagent-ab12cd34] Done: 2.1 KB', '14:09:12'),
    childTick('[subagent-ef567890]', 'call', '[subagent-ef567890] Writing app/index.html', '14:09:14'),
  ]);
  assert.equal(cards.length, 2, 'two distinct children -> two cards');
  assert.equal(cards[0].childId, 'subagent-ab12cd34');
  assert.equal(cards[0].ticks.length, 2);
  assert.equal(cards[0].status, 'running', 'no spawn result yet -> running');
  assert.equal(cards[1].childId, 'subagent-ef567890');
  assert.deepEqual(rest, [], 'subagent events never stay in the flat lane');
});

test('the spawn result meta is authoritative and never invents ticks', () => {
  const meta = {
    child_id: 'subagent-ab12cd34',
    task: 'Audit the vault export script.',
    mode: 'specialist',
    tools: 'fs.read, fs.list',
    depth: '1',
    status: 'completed',
    report_bytes: '412',
  };
  const { cards, rest } = groupSpawnActivity([
    childTick('[subagent-ab12cd34]', 'call', '[subagent-ab12cd34] fs.read ledger.json', '14:09:10'),
    spawnResult(meta),
  ]);
  assert.equal(rest.length, 1, 'the spawn result stays in the flat lane as plain text');
  const card = cards[0];
  assert.equal(card.task, meta.task);
  assert.equal(card.mode, 'specialist');
  assert.deepEqual(card.tools, ['fs.read', 'fs.list']);
  assert.equal(card.depth, 1);
  assert.equal(card.status, 'completed');
  assert.equal(card.ticks.length, 1, 'meta never adds ticks the child did not emit');
});

test('a failed spawn marks the card failed but keeps its real ticks', () => {
  const { cards } = groupSpawnActivity([
    childTick('[subagent-ab12cd34]', 'call', '[subagent-ab12cd34] doc.create report.pdf', '14:09:10'),
    spawnResult({ child_id: 'subagent-ab12cd34', mode: 'general', status: 'failed' }),
  ]);
  assert.equal(cards[0].status, 'failed');
  assert.equal(cards[0].ticks.length, 1);
});

test('a child never seen in meta renders honest unknowns, not inventions', () => {
  const { cards } = groupSpawnActivity([childTick('[subagent-ab12cd34]', 'call', 'working', '14:09:10')]);
  const card = cards[0];
  assert.equal(card.mode, 'unknown');
  assert.equal(card.status, 'running');
  assert.equal(card.task, undefined);
  assert.equal(card.tools, undefined);
  assert.equal(modeFromMeta(null), 'unknown');
  assert.equal(modeFromMeta(undefined), 'unknown');
});

test('parent tool calls and spills never enter a card; a tick-less spawn still shows', () => {
  const events = [
    { phase: 'call', tool: 'fs.write', detail: 'Writing app/index.html', at: '14:08:50', kind: null, run_id: 'conv-1' },
    { phase: 'result', tool: 'context.spill', detail: 'Legacy spill sweep', at: '14:08:51', kind: null, run_id: '' },
    spawnResult({ child_id: 'subagent-aa11bb22', mode: 'general', status: 'completed' }),
  ];
  const { cards, rest } = groupSpawnActivity(events);
  assert.equal(cards.length, 1, 'a spawn result with meta forms a card even without live ticks');
  assert.equal(cards[0].status, 'completed', 'status is authoritative from the backend');
  assert.equal(cards[0].ticks.length, 0, 'no ticks invented');
  assert.equal(rest.length, 3, 'parent call + spill + spawn-result-as-text stay in the flat lane');
});

test('malformed run ids are treated as parent events, never grouped', () => {
  assert.equal(isSubagentRun('[subagent-ab12]'), true);
  assert.equal(isSubagentRun('[subagent-ab12]'), true);
  assert.equal(isSubagentRun('subagent-ab12'), false, 'no brackets');
  assert.equal(isSubagentRun('[subagent-'), false, 'unterminated');
  assert.equal(isSubagentRun(undefined), false);
  assert.equal(isSubagentRun(''), false);
  const { cards, rest } = groupSpawnActivity([
    { phase: 'call', tool: 'fs.read', detail: 'x', at: '14:09:00', kind: null, run_id: '[subagent-' },
    { phase: 'call', tool: 'fs.read', detail: 'y', at: '14:09:01', kind: null, run_id: 'subagent-ab12' },
  ]);
  assert.deepEqual(cards, []);
  assert.equal(rest.length, 2);
});

// Verifier-enforced completion (2026-11-12): the card surfaces the harness's
// checked verdict as its own honesty field — never merged into the status.
test('the verified field rides the spawn meta into the card, values gated', () => {
  const base = { child_id: 'subagent-ab12cd34', mode: 'general', status: 'completed' };
  const { cards } = groupSpawnActivity([spawnResult({ ...base, verified: 'true' })]);
  assert.equal(cards[0].verified, 'true', 'harness-checked verdict reaches the card');
  const refute = groupSpawnActivity([spawnResult({ ...base, verified: 'false', child_tool_calls: '0' })]);
  assert.equal(refute.cards[0].verified, 'false');
  assert.equal(refute.cards[0].childToolCalls, '0', 'zero tool calls is work evidence the card keeps');
  const none = groupSpawnActivity([spawnResult({ ...base, verified: 'n/a' })]);
  assert.equal(none.cards[0].verified, 'n/a');
  const absent = groupSpawnActivity([spawnResult(base)]);
  assert.equal(absent.cards[0].verified, undefined, 'no meta field -> no invented verdict');
  const junk = groupSpawnActivity([spawnResult({ ...base, verified: 'yes-really' })]);
  assert.equal(junk.cards[0].verified, undefined, 'an unknown verdict string is dropped, not rendered');
});
