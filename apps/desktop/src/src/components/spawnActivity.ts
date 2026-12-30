/**
 * Agent spawn activity (2026-11-12, agent-factory spawn-visibility UX).
 *
 * The backend streams one `agent-progress` event per tool call/result; child
 * agents carry run_id "[subagent-xxxx]" and a successful agent.spawn result
 * carries a small structured `meta` map (child_id, task head, mode, the
 * narrowed tool list, depth, status). Everything here is PURE: grouping and
 * status derivation only, no DOM, no backend calls — so the card renders the
 * same on any model that produces the same events (model-agnostic by
 * construction).
 *
 * Honesty rules the card obeys:
 *  - A card only shows what actually arrived in events; nothing synthetic.
 *  - A child with ticks but no spawn meta yet renders mode 'general' with a
 *    running dot — never an invented name or task.
 *  - The spawn result's meta is AUTHORITATIVE: it upgrades the card's task,
 *    mode, tool list, depth and final status, but never invents ticks.
 */

export type SpawnMeta = {
  child_id?: string;
  task?: string;
  mode?: string;
  tools?: string;
  depth?: string;
  status?: string;
  max_steps?: string;
  report_bytes?: string;
  /** Verifier-enforced completion: "true" | "false" | "n/a". */
  verified?: string;
  /** The child's real tool-call count from the harness trail. */
  child_tool_calls?: string;
  [key: string]: string | undefined;
};

export type SpawnEventLike = {
  phase: string;
  tool: string;
  detail: string;
  at?: string;
  kind?: string | null;
  /** Head of code being written (fs.write) — passed through to the flat lane. */
  code_preview?: string | null;
  run_id?: string;
  meta?: SpawnMeta | null;
};

export type SpawnCard = {
  /** Child id without the bracket decoration (e.g. "subagent-ab12cd34"). */
  childId: string;
  task?: string;
  mode: 'general' | 'instructed' | 'specialist' | 'unknown';
  tools?: string[];
  depth?: number;
  status: 'running' | 'completed' | 'failed';
  /** Verifier honesty field from the spawn result: "true" = harness-checked,
   *  "false" = the disk refuted the child's claim, "n/a" = no verify block. */
  verified?: 'true' | 'false' | 'n/a';
  /** The child's real tool-call count from the harness trail (work evidence). */
  childToolCalls?: string;
  /** Ticks in arrival order, newest last. */
  ticks: Array<{ phase: string; detail: string; at?: string }>;
};

const SUBAGENT_PREFIX = '[subagent-';

export function isSubagentRun(runId: string | undefined | null): boolean {
  return typeof runId === 'string' && runId.startsWith(SUBAGENT_PREFIX) && runId.endsWith(']');
}

function childIdFromRunId(runId: string): string {
  return runId.slice(1, runId.length - 1);
}

export function modeFromMeta(meta: SpawnMeta | null | undefined): SpawnCard['mode'] {
  if (!meta || !meta.mode) return 'unknown';
  if (meta.mode === 'specialist' || meta.mode === 'instructed' || meta.mode === 'general') {
    return meta.mode;
  }
  return 'unknown';
}

/** Live Work is a view, not a verifier. Never render the raw Done: summary
 * as evidence: it may include arbitrary page text, even a false goal claim.
 * Keep each tick in order. A fresh input is pending regardless of prior ticks. */
export function surfaceTick<T extends SpawnEventLike>(event: T): T {
  if (!['browser.act', 'computer.act', 'surface07'].includes(event.tool)) return event;
  const status = event.meta?.surface05;
  const verdict = event.meta?.surface07;
  let detail = 'Result received · goal not verified';
  if (event.phase === 'call') detail = 'Pending · waiting for the tool';
  else if (event.kind === 'cancelled') detail = 'Stopped · check for effects before retrying';
  else if (status === 'assist') detail = 'Held · user assistance required';
  else if (status === 'failed' || verdict === 'held') detail = 'Held · effect not confirmed';
  else if (status === 'input') detail = 'Input sent · verification pending';
  else if (event.tool === 'surface07' && verdict === 'verified') detail = 'Host verified the surface goal';
  else if (verdict === 'progress') detail = 'Progress observed · goal not verified';
  else if (status === 'board' || status === 'geometry' || status === 'visual') {
    detail = 'Surface observed · goal not verified';
  }
  return { ...event, detail };
}

/**
 * Group a stream of live progress events into spawn cards plus the events
 * that stay in the flat tick lane (parent tool calls, spills, etc.).
 * Order-stable: cards appear in first-arrival order; ticks keep arrival order
 * within their card. The same event is never shown twice.
 */
export function groupSpawnActivity(events: SpawnEventLike[]): {
  cards: SpawnCard[];
  rest: SpawnEventLike[];
} {
  const cards: SpawnCard[] = [];
  const byChild = new Map<string, SpawnCard>();
  const rest: SpawnEventLike[] = [];

  for (const event of events) {
    const ev = surfaceTick(event);
    // Authoritative spawn result: attaches facts to the matching child card.
    if (ev.tool === 'agent.spawn' && ev.phase === 'result' && ev.meta?.child_id) {
      const childId = ev.meta.child_id;
      let card = byChild.get(childId);
      if (!card) {
        card = { childId, mode: 'unknown', status: 'running', ticks: [] };
        byChild.set(childId, card);
        cards.push(card);
      }
      card.task = ev.meta.task || card.task;
      card.mode = modeFromMeta(ev.meta);
      if (ev.meta.tools) {
        card.tools = ev.meta.tools
          .split(',')
          .map(t => t.trim())
          .filter(Boolean);
      }
      if (ev.meta.depth) {
        const d = Number.parseInt(ev.meta.depth, 10);
        if (Number.isFinite(d)) card.depth = d;
      }
      if (ev.meta.status === 'completed') card.status = 'completed';
      else if (ev.meta.status === 'failed') card.status = 'failed';
      if (ev.meta.verified === 'true' || ev.meta.verified === 'false' || ev.meta.verified === 'n/a') {
        card.verified = ev.meta.verified;
      }
      if (ev.meta.child_tool_calls) card.childToolCalls = ev.meta.child_tool_calls;
      // The spawn result itself also lives in the flat lane as plain text;
      // it is NOT duplicated into the card (the card header carries it).
      rest.push(ev);
      continue;
    }
    if (isSubagentRun(ev.run_id)) {
      const childId = childIdFromRunId(ev.run_id!);
      let card = byChild.get(childId);
      if (!card) {
        card = { childId, mode: 'unknown', status: 'running', ticks: [] };
        byChild.set(childId, card);
        cards.push(card);
      }
      card.ticks.push({ phase: ev.phase, detail: ev.detail, at: ev.at });
      continue;
    }
    rest.push(ev);
  }
  return { cards, rest };
}
