// Node 24's built-in type stripping executes the production pure helper, no copied logic.
import assert from 'node:assert/strict';
import test from 'node:test';
import { applyAgentProgress, applyAgentRun, visibleRuns } from '../src/lib/agentRuns.ts';

const progress = (runId, tool, detail, at) => ({
  phase: 'call',
  tool,
  detail,
  at,
  run_id: runId,
  kind: null,
});

const run = (runId, status, at) => ({ run_id: runId, status, at });

test('a running agent shows its tools and step count, both phases counted', () => {
  let runs = applyAgentRun({}, run('r1', 'started', '10:00:00'));
  runs = applyAgentProgress(runs, progress('r1', 'fs.read', 'Reading notes.txt', '10:00:03'));
  runs = applyAgentProgress({ ...runs }, { ...progress('r1', 'fs.read', 'Reading notes.txt', '10:00:05'), phase: 'result', detail: '1.2 KB' });
  runs = applyAgentProgress(runs, progress('r1', 'fs.write', 'Writing summary.md', '10:00:09'));
  const [row] = visibleRuns(runs);
  assert.equal(row.state, 'running');
  assert.equal(row.stepCount, 3); // call+result+call
  assert.equal(row.lastTool, 'fs.write');
  assert.equal(row.lastDetail, 'Writing summary.md');
});

test('a subagent run is tracked separately from the main run by its run id', () => {
  let runs = applyAgentRun({}, run('main', 'started', '10:00:00'));
  runs = applyAgentRun(runs, run('[subagent-x1]', 'started', '10:00:02'));
  runs = applyAgentProgress(runs, progress('main', 'agent.spawn', 'spawning researcher', '10:00:03'));
  runs = applyAgentProgress(runs, progress('[subagent-x1]', 'web.fetch', 'fetching docs', '10:00:04'));
  const rows = visibleRuns(runs);
  assert.equal(rows.length, 2);
  // Both are running; the one with the most recent step sorts first.
  assert.equal(rows[0].runId, '[subagent-x1]');
  assert.equal(rows[0].lastTool, 'web.fetch');
  assert.equal(rows[1].runId, 'main');
});

test('failed terminal status is recorded exactly as the backend reported it', () => {
  let runs = applyAgentRun({}, run('r1', 'started', '10:00:00'));
  runs = applyAgentProgress(runs, progress('r1', 'model.chat', 'generating', '10:00:02'));
  runs = applyAgentRun(runs, run('r1', 'failed', '10:03:12'));
  const [row] = visibleRuns(runs);
  assert.equal(row.state, 'failed');
});

test('progress beats that arrived without a run id are ignored, not attributed', () => {
  const runs = applyAgentProgress({}, { ...progress('ignored', 'fs.read', 'x', '10:00:01'), run_id: undefined });
  assert.deepEqual(visibleRuns(runs), []);
});

test('older finished rows fall off; a still-running row is never pruned', () => {
  let runs = {};
  for (let i = 1; i <= 7; i++) {
    runs = applyAgentRun(runs, run(`done-${i}`, 'finished', `10:0${i}:00`));
  }
  runs = applyAgentRun(runs, run('live', 'started', '11:00:00'));
  const rows = visibleRuns(runs);
  assert.equal(rows.length, 6); // 5 finished retained + the live one
  assert.ok(rows.some(r => r.runId === 'live'));
  assert.equal(runs['done-1'], undefined); // oldest finished dropped first
  assert.ok(runs['done-7']);
});

test('app opened mid-run: a progress beat still surfaces the active run', () => {
  const runs = applyAgentProgress({}, progress('late', 'fs.list', 'listing workspace', '10:00:07'));
  const [row] = visibleRuns(runs);
  assert.equal(row.state, 'running');
  assert.equal(row.stepCount, 1);
});

test('a run that finished before we saw a single step is still listed honestly', () => {
  let runs = applyAgentRun({}, run('ghost', 'finished', '10:00:42'));
  const [row] = visibleRuns(runs);
  assert.equal(row.state, 'finished');
  assert.equal(row.stepCount, 0);
});

test('a second started for a run we already track is not a fresh row', () => {
  let runs = applyAgentRun({}, run('r1', 'started', '10:00:00'));
  runs = applyAgentProgress(runs, progress('r1', 'fs.read', 'first', '10:00:01'));
  runs = applyAgentRun(runs, run('r1', 'started', '10:00:02')); // duplicate lifecycle
  const [row] = visibleRuns(runs);
  assert.equal(row.stepCount, 1); // kept its history
  assert.equal(row.startedAt, '10:00:00');
});