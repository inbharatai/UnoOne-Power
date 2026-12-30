/**
 * Execution Activity tracker (2026-10-12, user request): the user wants to see
 * what all the tool's agents are doing and which steps they are taking while
 * running in the BACKGROUND — not only inside the active chat bubble. The
 * backend stamps every `agent-progress` step with its run id and emits an
 * `agent-run` started/finished/stopped/failed lifecycle event; this module
 * folds those real events into per-run rows. Pure functions, no state of
 * their own — the UI owns the store.
 */
export interface AgentRunRow {
  runId: string;
  state: 'running' | 'finished' | 'stopped' | 'failed';
  startedAt: string;
  updatedAt: string;
  lastTool: string;
  lastDetail: string;
  /** Call+result events absorbed so far — the honest observed step count. */
  stepCount: number;
}

export type RunsById = Record<string, AgentRunRow>;

export interface AgentProgressPayload {
  phase: 'call' | 'result';
  tool: string;
  detail: string;
  at: string;
  run_id?: string;
  kind?: string | null;
}

export interface AgentRunPayload {
  run_id: string;
  status: 'started' | 'finished' | 'stopped' | 'failed';
  at: string;
}

/** Completed rows stay listed for a while so their result is readable; older
 * ones fall off first. Running rows are never pruned by events. */
const FINISHED_RETAINED = 5;

/** One progress step for one run. Events without a run id (older binaries)
 * cannot be attributed to any run — ignored rather than mixed in. */
export function applyAgentProgress(runs: RunsById, event: AgentProgressPayload): RunsById {
  const runId = event.run_id ?? '';
  if (!runId) return runs;
  const existing = runs[runId];
  // A progress beat for a run the tracker never saw (app opened mid-run)
  // surfaces as running from now, which is the honest observation.
  const row: AgentRunRow =
    existing && existing.state === 'running'
      ? existing
      : {
          runId,
          state: 'running',
          startedAt: event.at,
          updatedAt: event.at,
          lastTool: '',
          lastDetail: '',
          stepCount: 0,
        };
  return {
    ...runs,
    [runId]: {
      ...row,
      updatedAt: event.at,
      lastTool: event.tool,
      lastDetail: event.detail,
      stepCount: row.stepCount + 1,
    },
  };
}

/** Run lifecycle: 'started' opens a row; terminal statuses close it. */
export function applyAgentRun(runs: RunsById, event: AgentRunPayload): RunsById {
  const { run_id: runId, status, at } = event;
  if (!runId) return runs;
  let next: RunsById;
  if (status === 'started') {
    if (runs[runId]) return runs;
    next = {
      ...runs,
      [runId]: {
        runId,
        state: 'running',
        startedAt: at,
        updatedAt: at,
        lastTool: '',
        lastDetail: '',
        stepCount: 0,
      },
    };
  } else if (runs[runId]) {
    next = {
      ...runs,
      [runId]: { ...runs[runId], state: status, updatedAt: at },
    };
  } else {
    // The run ended before we saw anything (app opened mid-run): list the
    // outcome so the record is honest rather than absent.
    next = {
      ...runs,
      [runId]: {
        runId,
        state: status,
        startedAt: at,
        updatedAt: at,
        lastTool: '',
        lastDetail: '',
        stepCount: 0,
      },
    };
  }
  return prune(next);
}

function prune(runs: RunsById): RunsById {
  const ids = Object.keys(runs);
  const finishedIds = ids.filter(id => runs[id].state !== 'running');
  if (finishedIds.length <= FINISHED_RETAINED) return runs;
  const drop = finishedIds
    .sort((a, b) => runs[a].updatedAt.localeCompare(runs[b].updatedAt))
    .slice(0, finishedIds.length - FINISHED_RETAINED);
  const next: RunsById = { ...runs };
  for (const id of drop) delete next[id];
  return next;
}

/** Sidebar order: running first (most recent step first), then finished. */
export function visibleRuns(runs: RunsById): AgentRunRow[] {
  const rows = Object.values(runs);
  rows.sort((a, b) => {
    const stateOrder = (state: AgentRunRow['state']) => (state === 'running' ? 0 : 1);
    if (stateOrder(a.state) !== stateOrder(b.state)) return stateOrder(a.state) - stateOrder(b.state);
    return b.updatedAt.localeCompare(a.updatedAt);
  });
  return rows;
}