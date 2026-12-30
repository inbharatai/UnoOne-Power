import { bridgeDispatchAvailable, readBridge, type BridgeView } from '../lib/smartbridge';
import { smartBridgeUi, labControls } from '../lib/experimental';
import {readPins,subscribeReadPins,tabNames,type ReadPin} from '../lib/dockHost';
import './ChatView.css';
import { initialAgentTools, rememberAgentTools } from '../lib/agentToolsPreference';
import { useSyncExternalStore, useId, useState, useRef, useEffect, useLayoutEffect, useCallback, type ReactNode } from 'react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '@tauri-apps/api/core';
import { ProviderBlockedError, tauriApi } from '../lib/tauri';
import { UnoEye } from './UnoEye';
import type {
  ConversationTurn as TauriConversationTurn,
  AssistantCounts,
  PlanApprovalPendingView,
} from '../lib/tauri';
import { TRUSTED_HOST_DISCLOSURE, CODING_ISOLATION_DISCLOSURE } from '../lib/readiness';
import { PersonalChatControls, type ReviewedDraft } from './PersonalChatControls';
import { PRIVATE_SKILL_NOTE, isSkillCommand, needsFreshSkillRequest, selectChatContext, mergeSemanticIntoHistory, isLiveControlRequest, shouldRecallSemanticTurns, stripInternalProtocolBlocks, draftActivity } from '../lib/chatContext';
import { speechTextForTts } from '../lib/speech';
import type { ActiveChatTask, ChatContextMetadata } from '../lib/chatContext';
import { groupSpawnActivity, surfaceTick } from './spawnActivity';
import type { SpawnCard, SpawnMeta, SpawnEventLike } from './spawnActivity';

/** Live agent activity streamed from the backend while a run is in flight
 * (2026-09-14: the panel previously showed a bare spinner for minutes while
 * the model wrote whole files — a real run looked frozen). */
interface AgentProgressEvent {
  phase: 'call' | 'result' | 'host';
  tool: string;
  detail: string;
  code_preview: string | null;
  /** Local wall-clock "HH:MM:SS" stamped by the backend at emit time
   * (defect #37, live-caught 2026-09-14: the user could not tell when each
   * step happened — other agent tools like Codex/GLM timestamp activity). */
  at: string;
  /** The result's presentation kind (e.g. 'web-preview') so the feed can
   * offer the affordances that belong to it; call events carry null. */
  kind: string | null;
  /** Conversation id of the emitting run ('[subagent-x]' for children) so
   * steps can be attributed across panels (2026-10-12 activity feature). */
  run_id?: string;
  /** Structured spawn data on a successful agent.spawn result (2026-11-12):
   * child id, task head, general/specialist mode, narrowed tool list, depth,
   * status. Every other event omits it — the SPAWN CARD renders this. */
  meta?: SpawnMeta | null;
}

/** Report agent-run activity so App.tsx can defer the window-blur auto-lock
 * while a task is in flight (defect #31, live-caught 2026-09-14: the 5-min
 * blur lock stopped the model server and killed a long coding run at 3/4
 * files). Dispatched as a window event; App listens and never locks
 * mid-run. */
const setAgentActivity = (active: boolean, session?: string | null) => {
  window.dispatchEvent(new CustomEvent('unoone:agent-activity', { detail: { active, session } }));
};

/**
 * The SPAWN CARD (2026-11-12, agent-factory spawn-visibility UX): when the
 * parent agent delegates, the user sees WHO was spawned, WHAT it was asked,
 * HOW it was scoped (general vs specialist with the exact tool list), and a
 * live tick timeline of its tool calls — then its outcome. Every field comes
 * from real backend events (meta on the agent.spawn result, run-tagged ticks
 * from the child): model-agnostic, nothing invented. The ticking runs while
 * the child works; the status chip finalizes when the spawn result lands.
 */
function AgentSpawnCardView({ card }: { card: SpawnCard }) {
  const modeLabel = card.mode === 'specialist' ? 'Specialist' : card.mode === 'instructed' ? 'Instructed' : card.mode === 'general' ? 'General agent' : 'Agent';
  const statusText = card.status === 'running' ? 'Working…' : card.status === 'completed' ? 'Completed' : card.status === 'failed' ? 'Failed' : 'Working…';
  const statusColor = card.status === 'failed'
    ? 'var(--danger, #f87171)'
    : card.status === 'completed'
      ? 'var(--accent, #4ade80)'
      : 'var(--text-muted, #666)';
  const lastTicks = card.ticks.slice(-6);
  return (
    <div
      className="agent-spawn-card"
      data-testid="agent-spawn-card"
      data-child-id={card.childId}
      data-status={card.status}
      style={{
        margin: '4px 0 2px 0',
        padding: '8px 10px',
        borderRadius: '8px',
        border: '1px solid var(--border, #333)',
        background: 'var(--surface-secondary, rgba(128,128,128,0.08))',
        fontSize: '12px',
      }}
    >
      <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
        <strong style={{ fontSize: '12px' }}>{modeLabel}</strong>
        <span style={{ color: 'var(--text-muted, #666)', fontFamily: 'ui-monospace, SFMono-Regular, Menlo, monospace', fontSize: '11px' }}>
          {card.childId}
          {card.depth ? ` · depth ${card.depth}` : ''}
        </span>
        <span style={{ color: statusColor, fontSize: '11px', marginLeft: 'auto' }}>
          {card.status === 'running' ? '● ' : '✓ '}{statusText}
        </span>
        {card.verified && card.status !== 'running' && (
          <span
            data-testid="spawn-verified"
            title={card.verified === 'true'
              ? 'The harness read the result back from disk and checked it'
              : card.verified === 'false'
                ? 'The harness checked and the disk does NOT back this outcome'
                : 'No deterministic verifier was requested — this outcome is the child\'s claim, not a checked result'}
            style={{
              padding: '1px 7px', borderRadius: '999px', fontSize: '10px', marginLeft: '6px',
              background: card.verified === 'true' ? 'rgba(74, 222, 128, 0.14)'
                : card.verified === 'false' ? 'rgba(248, 113, 113, 0.14)'
                : 'rgba(136, 136, 136, 0.16)',
              color: card.verified === 'true' ? '#4ade80' : card.verified === 'false' ? '#f87171' : 'var(--text-secondary, #999)',
            }}
          >
            {card.verified === 'true' ? '✓ verified' : card.verified === 'false' ? '✗ refuted' : 'unverified'}
          </span>
        )}
      </div>
      {card.task && (
        <div style={{ marginTop: '4px', color: 'var(--text-secondary, #999)', lineHeight: 1.4 }}>
          {card.task}
        </div>
      )}
      {(card.tools?.length ?? 0) > 0 && (
        <div style={{ marginTop: '4px', color: 'var(--text-muted, #666)', fontSize: '11px' }}>
          Tools: {card.tools!.join(' · ')}
        </div>
      )}
      {lastTicks.length > 0 && (
        <div style={{ marginTop: '6px', display: 'flex', flexDirection: 'column', gap: '2px' }}>
          {lastTicks.map((tick, i) => (
            <div key={i} style={{ display: 'flex', gap: '6px', alignItems: 'baseline' }}>
              {tick.at && (
                <span style={{ color: 'var(--text-muted, #666)', fontFamily: 'ui-monospace, SFMono-Regular, Menlo, monospace', fontSize: '10px' }}>
                  {tick.at}
                </span>
              )}
              <span style={{ color: 'var(--text-secondary, #888)' }}>
                {tick.phase === 'call' ? '→' : '↳'} {tick.detail}
              </span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

/** Truthful visual receipt for the current headless SmartVM worker. This is
 * rendered in the chat turn/Live Work feed; it is not a pretend guest desktop. */
function SmartVmRunCard(props: {
  phase: 'call' | 'result' | 'host';
  detail: string;
  kind?: string | null;
  meta?: SpawnMeta | null;
}) {
  const { phase, detail, kind, meta } = props;
  const workspaceId = useId();
  const [workspaceOpen, setWorkspaceOpen] = useState(false);
  const running = phase === 'call';
  const stopped = !running && (kind === 'cancelled' || /^Failed:\s*cancelled:/i.test(detail.trim()));
  const failed = !running && !stopped && /^Failed:/i.test(detail);
  const verified = !running && !failed && meta?.isolation === 'Windows AppContainer · verified';
  const state = running ? 'running' : stopped ? 'stopped' : failed ? 'failed' : verified ? 'verified' : 'finished';
  const status = running ? 'Running' : stopped ? 'Stopped' : failed ? 'Failed' : verified ? 'Sandbox verified' : 'Finished';
  const failure = failed ? detail.replace(/^Failed:\s*/i, '').slice(0, 280) : '';
  const metrics = [
    ['Worker cap', meta?.worker_commit_mib ? `${meta.worker_commit_mib} MiB` : ''],
    ['WASM memory', meta?.wasm_memory_mib ? `${meta.wasm_memory_mib} MiB` : ''],
    ['CPU cap', meta?.cpu_rate_percent ? `${meta.cpu_rate_percent}% total` : ''],
    ['Fuel', meta?.fuel_used ?? ''],
    ['Elapsed', meta?.elapsed_seconds ? `${meta.elapsed_seconds}s` : ''],
  ].filter(([, value]) => Boolean(value));
  const boundaries = [
    meta?.network === 'not exposed to worker' ? 'Network blocked' : '',
    meta?.host_filesystem === 'not exposed to worker' ? 'No host files' : '',
    meta?.desktop_input === 'not exposed to worker' ? 'No desktop input' : '',
  ].filter(Boolean);

  return (
    <section
      className="smartvm-run-card"
      data-testid="smartvm-run-card"
      data-state={state}
      aria-label={`SmartVM WASI run: ${status.toLowerCase()}`}
      aria-busy={running}
    >
      <div className="smartvm-run-header">
        <span className={`smartvm-run-emblem${running ? ' is-running' : ''}`} aria-hidden="true">◈</span>
        <div className="smartvm-run-heading">
          <strong>SmartVM <span>·</span> WASI sandbox</strong>
          <span>WASI Preview 1 · CPU-only worker</span>
        </div>
        <span className={`smartvm-run-status is-${state}`} role="status" aria-live="polite" aria-atomic="true">
          <i aria-hidden="true" />{status}
        </span>
      </div>
      {running ? (
        <p className="smartvm-run-copy">Running the granted module in the bounded WASI worker…</p>
      ) : stopped ? (
        <p className="smartvm-run-copy">Stopped before a verified result was returned; no output is claimed.</p>
      ) : failed ? (
        <p className="smartvm-run-copy is-error">{failure || 'The sandbox run did not complete.'}</p>
      ) : (
        <p className="smartvm-run-copy">
          {verified ? 'Completed inside the verified Windows AppContainer.' : 'Run finished; no verification receipt was attached.'}
        </p>
      )}
      {verified && boundaries.length > 0 && (
        <div className="smartvm-run-boundaries" aria-label="Verified sandbox boundaries">
          {boundaries.map(boundary => <span key={boundary}>{boundary}</span>)}
        </div>
      )}
      {!workspaceOpen && meta?.output_preview && (
        <div className="smartvm-run-result-peek" aria-label="Sandbox output preview">
          <span>Result</span><code>{meta.output_preview}</code>
        </div>
      )}
      <button
        type="button"
        className="smartvm-run-workspace-toggle"
        data-testid="smartvm-workspace-toggle"
        aria-expanded={workspaceOpen}
        aria-controls={workspaceId}
        onClick={() => setWorkspaceOpen(open => !open)}
      >
        <span className="smartvm-run-workspace-label">
          <strong>Inspect this run</strong>
          <small>Resource use, output and isolation</small>
        </span>
        <span className="smartvm-run-workspace-chevron" aria-hidden="true">{workspaceOpen ? '−' : '+'}</span>
      </button>
        <div
          id={workspaceId}
          className="smartvm-run-workspace-body"
          data-testid="smartvm-run-workspace"
          hidden={!workspaceOpen}
        >
          {boundaries.length > 0 ? (
            <div className="smartvm-run-access">
              <strong>Verified worker boundary</strong>
              <div className="smartvm-run-boundaries" aria-label="Verified sandbox boundaries">
                {boundaries.map(boundary => <span key={boundary}>{boundary}</span>)}
              </div>
            </div>
          ) : (
            <p className="smartvm-run-copy">Isolation details appear here only when the worker returns a verified receipt.</p>
          )}
          {metrics.length > 0 && (
            <div className="smartvm-run-resource-section">
              <span className="smartvm-run-section-label">Measured run</span>
              <div className="smartvm-run-metrics">
                {metrics.map(([label, value]) => (
                  <div key={label}>
                    <span>{label}</span>
                    <strong>{value}</strong>
                  </div>
                ))}
                {meta?.output_bytes && (
                  <div><span>Output</span><strong>{meta.output_bytes} bytes</strong></div>
                )}
              </div>
            </div>
          )}
          {meta?.output_preview && (
            <div className="smartvm-run-output">
              <span>Sandbox output</span>
              <pre>{meta.output_preview}</pre>
            </div>
          )}
          <details className="smartvm-run-details">
            <summary>What this sandbox can access</summary>
            <p>{verified
              ? 'UnoOne reads the module from a folder already granted to it. The verified worker receives module bytes and standard input; it is not a Windows desktop and has no direct host-file, network, or mouse/keyboard access.'
              : 'The run has not supplied a verified isolation receipt yet. Do not treat the sandbox boundaries as confirmed.'}</p>
            {meta?.module_sha256_prefix && <code>Module SHA-256 prefix · {meta.module_sha256_prefix}</code>}
          </details>
        </div>
    </section>
  );
}

function StoredSmartVmRunCard({ steps }: { steps: AgentStep[] }) {
  const step = [...steps].reverse().find(item => item.type === 'ToolResult' && item.tool === 'smartvm.run_wasi');
  return step ? <SmartVmRunCard phase="result" detail={step.result ?? ''} kind={step.kind} meta={step.meta} /> : null;
}

type DraftWitness = {
  conversation: string; binding: string; artifact: string; artifact_sha256: string; job_sha256: string;
};
type SavedDraft = {
  nonce: string;
  draft: {
    witness: DraftWitness; goal: string; text: string; resolved_path: string;
    requirements: {
      written_words: number; completed_sections: number; target_words?: number; target_sections?: number;
      reference_markers: number; reference_floor: number; ordered_phrases?: string[]; ordered_titles?: string[];
    };
  };
};

function discardDraftReview({ nonce, draft: { witness } }: SavedDraft) {
  void invoke('document_draft_review', {
    conversationId: witness.conversation, decision: { nonce, witness, confirm_content_and_sources: false },
  }).catch(() => undefined);
}

// Native data only. Never route a review, extracted text or consent through send().
function DraftReviewControl({ conversationId, current }: { conversationId: string; current: () => boolean }) {
  const [offer, setOffer] = useState<SavedDraft | null>(null);
  const [checked, setChecked] = useState(false);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState('');
  const dialog = useRef<HTMLDialogElement>(null);
  const spent = useRef(false);
  const mounted = useRef(false);
  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  const draft = offer?.draft;
  const requirements = draft?.requirements;
  useLayoutEffect(() => {
    if (!offer) return;
    const view = dialog.current;
    view?.showModal();
    return () => {
      view?.close();
      if (!spent.current) discardDraftReview(offer);
    };
  }, [offer]);

  async function inspect() {
    if (busy || !current()) return;
    setBusy(true); setChecked(false); setNotice('');
    try {
      const result = await invoke<SavedDraft>('document_draft_review', { conversationId, decision: null });
      if (!mounted.current || !current() || result.draft.witness.conversation !== conversationId) {
        discardDraftReview(result);
        return;
      }
      spent.current = false;
      setOffer(result);
    } catch {
      setNotice('No draft ready for review. Check the saved requirements, vault and folder access.');
    } finally { setBusy(false); }
  }

  async function decide(confirm: boolean) {
    if (!offer || spent.current || busy || !current() || (confirm && !checked)) return;
    spent.current = true;
    const { nonce, draft: { witness } } = offer;
    setBusy(true); setChecked(false); setOffer(null);
    try {
      const receipt = await invoke<{ completed: boolean; witness: DraftWitness }>('document_draft_review', {
        conversationId, decision: { nonce, witness, confirm_content_and_sources: confirm },
      });
      if (confirm && current() && receipt.completed && receipt.witness.job_sha256 === witness.job_sha256) {
        setNotice('Draft marked complete by your review.');
      }
    } catch {
      if (confirm) setNotice('Completion not confirmed. Check task status and review the current draft again.');
    } finally { setBusy(false); }
  }

  return <div style={{ fontSize: 12 }}>
    <button type="button" className="btn" disabled={busy || !!offer} onClick={() => void inspect()}>Review saved draft</button>
    <span role="status"> {notice}</span>
    {draft && requirements && <dialog ref={dialog} aria-label="Review saved draft" onCancel={e => { e.preventDefault(); void decide(false); }}
      style={{ width: 'min(680px, 85vw)', maxHeight: '85vh', overflowWrap: 'anywhere', overflowY: 'auto' }}>
      <h2>Review saved draft</h2>
      <strong><bdi>{draft.resolved_path}</bdi></strong>
      <p>Request (may be shortened): <bdi>{draft.goal}</bdi></p>
      <p>{requirements.written_words} words (minimum {requirements.target_words ?? 0}) · {requirements.completed_sections} sections (minimum {requirements.target_sections ?? 0}) · {requirements.reference_markers} URL markers ({requirements.reference_floor} references requested)</p>
      {requirements.ordered_titles && <p>Headings: {requirements.ordered_titles.join(' → ')}</p>}
      {requirements.ordered_phrases && <p>Required phrases: {requirements.ordered_phrases.join(' → ')}</p>}
      <details><summary>Native verification details</summary>Job {draft.witness.binding}<br />Job SHA-256: {draft.witness.job_sha256}<br />File SHA-256: {draft.witness.artifact_sha256}</details>
      <p>Saved text only. Check the original file for formatting. Links, claims and sources have not been independently verified.</p>
      <pre tabIndex={0} style={{ whiteSpace: 'pre-wrap', maxHeight: '36vh', overflow: 'auto', padding: 10, border: '1px solid currentColor' }}>{draft.text}</pre>
      <label><input type="checkbox" checked={checked} onChange={e => setChecked(e.target.checked)} /> I reviewed this exact draft against my request, including coverage, facts and citation support, and accept it as complete.</label>
      <p><button type="button" onClick={() => void decide(false)}>Keep open</button>{' '}
        <button type="button" disabled={!checked || busy} onClick={e => { if (e.isTrusted) void decide(true); }}>Confirm and mark complete</button></p>
    </dialog>}
  </div>;
}

/** The Stage-5 owner-approval card (2026-11-18): exactly what a plan-gate
 * run will execute — per-step tool identity, declared effect and canonical
 * arguments — while NOTHING has run yet. The only release path is an
 * explicit Approve/Deny click that reaches the backend, which re-verifies
 * the digest against its own pending state; the standing full-access grant
 * is never consulted here. Denial, expiry and cancellation end the run. */
function PlanApprovalCard(props: {
  payload: PlanApprovalPendingView;
  deciding: boolean;
  error: string;
  onDecide: (approved: boolean) => void;
}) {
  const { payload, deciding, error, onDecide } = props;
  const minutesLeft = Math.max(0, Math.ceil((payload.expires_at_ms - Date.now()) / 60_000));
  return (
    <div
      className="plan-approval-card"
      data-testid="plan-approval-card"
      data-digest={payload.plan_digest}
      style={{
        margin: '4px 0 2px 0',
        padding: '10px 12px',
        borderRadius: '8px',
        border: '1px solid var(--border, #333)',
        borderLeft: '3px solid var(--accent, #4ade80)',
        background: 'var(--surface-secondary, rgba(128,128,128,0.08))',
        fontSize: '12px',
      }}
    >
      <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
        <strong>⏸ Owner approval required</strong>
        <span style={{ marginLeft: 'auto', color: 'var(--text-muted, #666)', fontSize: '11px' }}>
          expires in ~{minutesLeft} min · nothing has run
        </span>
      </div>
      <div style={{ marginTop: '6px', color: 'var(--text-secondary, #999)', lineHeight: 1.4 }}>
        Request: {payload.anchor}
      </div>
      <div style={{ marginTop: '8px', display: 'flex', flexDirection: 'column', gap: '6px' }}>
        {payload.steps.map(step => (
          <div
            key={step.step_id}
            data-testid="plan-approval-step"
            style={{
              padding: '6px 8px',
              borderRadius: '6px',
              border: '1px solid var(--border, #333)',
              background: 'var(--surface, rgba(0,0,0,0.15))',
              minWidth: 0,
            }}
          >
            <div style={{ display: 'flex', gap: '6px', flexWrap: 'wrap', alignItems: 'baseline' }}>
              <strong style={{ fontFamily: 'ui-monospace, SFMono-Regular, Menlo, monospace', fontSize: '11px' }}>
                {step.step_id}
              </strong>
              <span style={{ color: 'var(--accent, #4ade80)', fontFamily: 'ui-monospace, SFMono-Regular, Menlo, monospace', fontSize: '11px' }}>
                {step.tool_id}
              </span>
              {step.declared_effect && (
                <span style={{ color: 'var(--text-muted, #666)', fontSize: '11px' }}>
                  effect: {step.declared_effect}
                </span>
              )}
            </div>
            <div style={{ marginTop: '3px', color: 'var(--text-secondary, #888)', fontFamily: 'ui-monospace, SFMono-Regular, Menlo, monospace', fontSize: '10px', overflowWrap: 'anywhere', whiteSpace: 'pre-wrap', maxHeight: '28vh', overflow: 'auto', unicodeBidi: 'isolate' }}>
              {step.arguments_canonical}
            </div>
            {step.content_slot && (
              <div
                data-testid="plan-approval-slot"
                style={{
                  marginTop: '5px', padding: '4px 8px', borderRadius: '6px',
                  border: '1px dashed var(--warn, #fbbf24)',
                  color: 'var(--warn, #fbbf24)', fontSize: '11px', lineHeight: 1.4,
                }}
              >
                content generated after approval · argument "{
                  step.content_slot.argument
                }" · {step.content_slot.min_words > 0
                  ? `≥${step.content_slot.min_words}–`
                  : '≤'}
                {step.content_slot.max_words} words · ≤{step.content_slot.max_bytes} bytes
                {step.content_slot.must_begin_with
                  ? ` · must begin "${step.content_slot.must_begin_with}"`
                  : ''}
              </div>
            )}
          </div>
        ))}
      </div>
      <div style={{ marginTop: '8px', display: 'flex', gap: '8px', alignItems: 'center', flexWrap: 'wrap' }}>
        <button
          onClick={() => onDecide(true)}
          disabled={deciding}
          data-testid="plan-approval-approve"
          style={{
            padding: '5px 12px', borderRadius: '6px', border: 'none',
            background: 'var(--accent, #4ade80)', color: '#052e16',
            fontWeight: 600, cursor: deciding ? 'wait' : 'pointer', fontSize: '12px',
          }}
        >
          {deciding ? 'Recording…' : 'Approve plan'}
        </button>
        <button
          onClick={() => onDecide(false)}
          disabled={deciding}
          data-testid="plan-approval-deny"
          style={{
            padding: '5px 12px', borderRadius: '6px', border: '1px solid var(--danger, #f87171)',
            background: 'transparent', color: 'var(--danger, #f87171)',
            cursor: deciding ? 'wait' : 'pointer', fontSize: '12px',
          }}
        >
          Deny
        </button>
      </div>
      <div style={{ marginTop: '6px', color: 'var(--text-muted, #666)', fontSize: '11px', lineHeight: 1.4 }}>
        Approving lets the harness run exactly these steps. Denying, expiry or
        stopping the run ends it with nothing executed.
      </div>
      {error && (
        <div
          data-testid="plan-approval-error"
          style={{ marginTop: '6px', color: 'var(--danger, #f87171)', fontSize: '11px', lineHeight: 1.4 }}
        >
          {error}
        </div>
      )}
    </div>
  );
}

interface ChatMessage {
  id: string;
  role: 'user' | 'assistant' | 'system';
  content: string;
  timestamp: number;
  // Explicit provenance keeps restored vault pairs distinct from live tasks.
  context?: ChatContextMetadata;
  steps?: AgentStep[];
  // Live Harness attribution only. Restored pairs have no reliable route/model
  // receipt, so they intentionally do not fabricate a model label.
  modelId?: string;
  cloudUsage?: string;
  cloudTextOnly?: boolean;
  cloudTools?: number;
  // Set when the user has this assistant message spoken back (STS out).
}

/** Non-image attachment staged for the next turn (text/doc content). */
interface PendingFile {
  name: string;
  kind: string;
  truncated: boolean;
  text: string;
}

interface AgentStep {
  type: 'Thinking' | 'ToolCall' | 'ToolResult' | 'InvalidToolCall' | 'SafetyBlock' | 'FinalResponse';
  tool?: string;
  args?: Record<string, unknown>;
  result?: string;
  reason?: string;
  text?: string;
  confidence?: number | null;
  approved?: boolean;
  /** Local wall-clock "HH:MM:SS" from the backend event (defect #37). */
  at?: string;
  /** The result's presentation kind (e.g. 'web-preview') — powers the
   * step's affordances (focus/stop the live preview window). */
  kind?: string | null;
  /** Structured spawn data on an agent.spawn step (2026-11-12): persisted
   * from the backend event so the expanded activity shows WHO ran, HOW it
   * was scoped and its final status after the live bubble is gone. */
  meta?: SpawnMeta | null;
}

/** Extensions parsed by the backend's audited document extractors. */
const PARSED_DOC_EXTS = ['pdf', 'docx', 'xlsx', 'pptx'];
/** Text-like attachments the WebView reads directly (bounded, client-side). */
const TEXT_FILE_EXTS = [
  'txt', 'md', 'markdown', 'csv', 'tsv', 'json', 'log', 'xml', 'yaml', 'yml',
  'toml', 'ini', 'html', 'htm', 'css', 'js', 'jsx', 'ts', 'tsx', 'py', 'rs',
  'go', 'java', 'kt', 'c', 'h', 'cpp', 'hpp', 'cs', 'sh', 'ps1', 'bat', 'sql',
];
const extOf = (name: string) => name.split('.').pop()?.toLowerCase() || '';

/** Map decrypted ChatMemoryTurn records (oldest first) into display pairs
 * with archive provenance and each turn's ORIGINAL session id (threads,
 * 2026-10-16: the selector's session-equality logic scopes continuations to
 * the open thread). Shared by the app-start memory recall and thread open. */
function restoredMessagesFromTurns(turns: Array<{ user_message: string; assistant_message: string; timestamp: string; session_id: string }>): ChatMessage[] {
  const restored: ChatMessage[] = [];
  for (const turn of turns) {
    const at = Date.parse(turn.timestamp) || Date.now();
    const restoredContext: ChatContextMetadata = {
      provenance: 'archive',
      session_id: turn.session_id,
      pair_id: crypto.randomUUID(),
    };
    restored.push({
      id: crypto.randomUUID(),
      role: 'user',
      content: turn.user_message,
      timestamp: at,
      context: { ...restoredContext, user_text: turn.user_message },
    });
    restored.push({
      id: crypto.randomUUID(),
      role: 'assistant',
      content: turn.assistant_message,
      timestamp: at,
      context: { ...restoredContext },
    });
  }
  return restored;
}

/** Merge buffered (routed-out-of-view) bubbles into a loaded transcript.
 * A buffered user bubble whose text already arrived in the loaded turns is
 * dropped (the pair landed in the vault before the switch); its assistant
 * reply is dropped the same way — 2026-11-02 live defect: a reply that lands
 * out of view is persisted by the send path regardless of the routing
 * (saveChatTurn fires for every routed reply), so the reopened thread's
 * vault load already contains the turn and appending the buffered copy
 * answered it TWICE (live-caught: a bare "hi" rendered two replies).
 * Signature = (user text, full assistant content) across adjacent
 * user→assistant pairs in the loaded transcript; counts are matched, so a
 * genuinely repeated identical exchange keeps both persisted copies and
 * only the surplus buffered copy goes. A buffered reply whose turn has NOT
 * landed in the vault yet (slow save race) is never dropped — the buffer
 * stays that race's safety net. */
function mergeBufferedMessages(loaded: ChatMessage[], buffered: ChatMessage[] | undefined): ChatMessage[] {
  if (!buffered || buffered.length === 0) return loaded;
  const persistedPairCounts = new Map<string, number>();
  for (let i = 0; i < loaded.length - 1; i++) {
    if (loaded[i].role === 'user' && loaded[i + 1].role === 'assistant') {
      const key = JSON.stringify([loaded[i].context?.user_text ?? loaded[i].content, loaded[i + 1].content]);
      persistedPairCounts.set(key, (persistedPairCounts.get(key) ?? 0) + 1);
    }
  }
  const extra: ChatMessage[] = [];
  for (let i = 0; i < buffered.length; i++) {
    const user = buffered[i];
    const assistant = buffered[i+1];
    if (user.role === 'user' && assistant?.role === 'assistant'
        && user.context?.pair_id === assistant.context?.pair_id) {
      const key = JSON.stringify([user.context?.user_text ?? user.content, assistant.content]);
      const remaining = persistedPairCounts.get(key) ?? 0;
      if (remaining > 0 && !assistant.context?.ephemeral) persistedPairCounts.set(key, remaining - 1);
      else extra.push(user, assistant);
      i++;
    } else extra.push(user);
  }
  if (extra.length === 0) return loaded;
  // Sort complete pairs as units by user timestamp: a saved timestamp may
  // fall between an in-memory user and its later failure bubble.
  const groups: ChatMessage[][] = [];
  for (const message of [...loaded, ...extra]) {
    const previous = groups[groups.length - 1];
    if (message.role === 'assistant' && previous?.length === 1
        && previous[0].role === 'user' && previous[0].context?.pair_id
        && previous[0].context?.pair_id === message.context?.pair_id) previous.push(message);
    else groups.push([message]);
  }
  return groups.sort((a, b) => a[0].timestamp - b[0].timestamp).flat();
}

/** Bounded Markdown display for assistant bubbles (2026-10-16, owner:
 * raw `**bold**` markers "spoil the whole look" of chat answers). Supports
 * exactly what the model actually emits in chat replies — fenced code
 * blocks, `#`/`##`/`###` headings, `-`/`*`/numbered list rows, inline
 * **bold** / *italic* / `code` — everything else stays literal text, so an
 * unclosed marker mid-stream can never corrupt the look. Built entirely
 * from React elements (NO innerHTML), so model text can never inject
 * markup. The canonical message state keeps `msg.content` verbatim. */
const INLINE_MD_PATTERN = /(\*\*[^*\n]+\*\*)|(\*[^*\s][^*\n]*\*)|(`[^`\n]+`)/g;

function renderInlineMarkdown(text: string, keyPrefix: string): ReactNode[] {
  const nodes: ReactNode[] = [];
  let cursor = 0;
  let match: RegExpExecArray | null;
  INLINE_MD_PATTERN.lastIndex = 0;
  while ((match = INLINE_MD_PATTERN.exec(text)) !== null) {
    if (match.index > cursor) nodes.push(text.slice(cursor, match.index));
    const token = match[0];
    if (token.startsWith('**')) {
      nodes.push(<strong key={`${keyPrefix}b${cursor}`}>{token.slice(2, -2)}</strong>);
    } else if (token.startsWith('`')) {
      nodes.push(<code key={`${keyPrefix}c${cursor}`} className="chat-inline-code">{token.slice(1, -1)}</code>);
    } else {
      nodes.push(<em key={`${keyPrefix}i${cursor}`}>{token.slice(1, -1)}</em>);
    }
    cursor = match.index + token.length;
  }
  if (cursor < text.length) nodes.push(text.slice(cursor));
  return nodes;
}

function renderAssistantMarkdown(text: string): ReactNode[] {
  const lines = text.split('\n');
  const blocks: ReactNode[] = [];
  let index = 0;
  while (index < lines.length) {
    const line = lines[index];
    if (line.trimStart().startsWith('```')) {
      const code: string[] = [];
      index += 1;
      while (index < lines.length && !lines[index].trimEnd().startsWith('```')) {
        code.push(lines[index]);
        index += 1;
      }
      index += 1; // skip the closing fence (missing fence = rest of the message)
      blocks.push(
        <pre key={blocks.length} className="chat-code-block">
          <code>{code.join('\n')}</code>
        </pre>,
      );
      continue;
    }
    const heading = /^(#{1,6})\s+(.*)$/.exec(line);
    if (heading) {
      blocks.push(
        <div key={blocks.length} className="chat-md-heading">
          {renderInlineMarkdown(heading[2], `h${blocks.length}`)}
        </div>,
      );
      index += 1;
      continue;
    }
    const list = /^(?:\s*)(?:(\d{1,3}[.)])|([-*•]))\s+(.*)$/.exec(line);
    if (list) {
      blocks.push(
        <div key={blocks.length} className="chat-list-row">
          <span className="chat-list-marker">{list[1] ?? '•'}</span>
          <span>{renderInlineMarkdown(list[3], `l${blocks.length}`)}</span>
        </div>,
      );
      index += 1;
      continue;
    }
    if (line.length === 0) {
      blocks.push(<br key={blocks.length} />);
      index += 1;
      continue;
    }
    blocks.push(
      <div key={blocks.length} className="chat-md-line">
        {renderInlineMarkdown(line, `p${blocks.length}`)}
      </div>,
    );
    index += 1;
  }
  return blocks;
}

function RichAssistantText({ text }: { text: string }) {
  return <div className="chat-md">{renderAssistantMarkdown(stripInternalProtocolBlocks(text))}</div>;
}

/** Chat threads (2026-10-16): multiple persisted conversations. Optional
 * props — every existing mount (harnesses included) keeps working unchanged.
 * `threadRequest` from App: { threadId: null } = new chat; a real id opens
 * that thread. `onSessionChange` reports the session the panel is now
 * showing (sidebar active highlight + first-send materialization).
 * `onThreadsDirty` asks App to refresh the thread list. */
interface ChatViewProps {
  onOpenModels?: () => void;
  onOpenProviders?: () => void;
  active?: boolean;
  sessionGeneration?: { current: number };
  threadRequest?: { threadId: string | null; nonce: number } | null;
  onSessionChange?: (sessionId: string | null) => void;
  onThreadsDirty?: () => void;
}

export function bridgeChip(view: BridgeView | null, local: string, ready: boolean, host: boolean) {
  if (!view) return 'Providers · route unavailable';
  if (view.mode === 'local') return `Providers · Local · ${local || 'device'}`;
  const hybrid = view.mode === 'hybrid';
  if (hybrid && !ready) return 'Providers · Hybrid · local runtime not ready';
  if (hybrid && !host) return 'Providers · Hybrid · local only for this mode';
  const eligible = bridgeDispatchAvailable(view);
  if (!eligible) return hybrid ? 'Providers · Hybrid · local only for now' : 'Providers · Cloud · unavailable';
  if (hybrid && !view.auto_handoff) return 'Providers · Hybrid · auto handoff off';
  if (hybrid) return `Providers · Hybrid · ${local || 'local'} first`;
  const providerName = ({ openrouter: 'OpenRouter', ollama_cloud: 'Ollama Cloud', sarvam: 'Sarvam' } as Partial<Record<BridgeView['provider'], string>>)[view.provider] ?? view.provider;
  return view.permission === 'auto' && view.additional?.length ? 'Providers · Cloud · review selection'
    : `Providers · Cloud · ${providerName} / ${view.model}`;
}
export function reportedCloudUsage(value: unknown): string | undefined {
  if (value === undefined) return undefined;
  if (!Array.isArray(value) || (value.length !== 2 && value.length !== 4)) return 'Provider usage unavailable';
  const count = (n: unknown) => typeof n === 'number' && Number.isSafeInteger(n) && n >= 0 ? n : null;
  if (value.length === 4) {
    const input = count(value[0]), cached = count(value[1]), output = count(value[2]), reasoning = count(value[3]);
    if (input === null && cached === null && output === null && reasoning === null) return 'Provider usage unavailable';
    return `Provider reported · ${input ?? 'unknown'} in (${cached ?? 'unknown'} cached) / ${output ?? 'unknown'} out (${reasoning ?? 'unknown'} reasoning) tokens`;
  }
  const input = count(value[0]), output = count(value[1]);
  if (input === null && output === null) return 'Provider usage unavailable';
  return `Provider reported · ${input ?? 'unknown'} in / ${output ?? 'unknown'} out tokens`;
}

export function ChatView({ onOpenModels, onOpenProviders, active = true, sessionGeneration, threadRequest, onSessionChange, onThreadsDirty }: ChatViewProps = {}) {
  const [personalDraft, setPersonalDraft] = useState<ReviewedDraft | null>(null);

  // One agent lane (2026-10-16 owner directive: "why we need the separate
  // personal agent as it should be integrated inside the chat panel
  // itself"): the checkbox mode is gone — every chat turn is the same
  // agent (browser, granted files, commands per Settings, plus mail/calendar
  // reads whenever connectors are configured in Settings). Only a
  // reviewed-draft run (the prepared-review gate) still executes on the
  // native personal lane with its draft guardrails.
  const personalMode = personalDraft !== null;
  // Noted chip (I3, 2026-10-15): items the background sweep just derived
  // from this conversation land as a quiet inline chip with one-click Undo
  // — the sweep acts on its own, and the person keeps the last word without
  // leaving the chat.
  const [noted, setNoted] = useState<{ id: string; title: string }[] | null>(null);
  useEffect(() => {
    let disposed = false;
    const unlisten = listen<AssistantCounts>('assistant-items-changed', event => {
      if (disposed) return;
      if (event.payload.added && event.payload.added.length > 0) setNoted(event.payload.added);
    }).then(fn => {
      if (disposed) fn();
      return fn;
    }).catch(() => () => { /* feed missing; sweeps still run */ });
    return () => {
      disposed = true;
      void unlisten.then(fn => fn());
    };
  }, []);
  const undoNoted = async () => {
    const items = noted;
    setNoted(null);
    for (const item of items ?? []) {
      await tauriApi.assistantItemReject(item.id).catch(() => { /* already gone */ });
    }
  };
  const [messages, setMessages] = useState<ChatMessage[]>([]);
  const [input, setInput] = useState('');
  const skillTurn = isSkillCommand(input);
  // A private turn cuts off the selector's recent-pair fallback as well as
  // active-task matching. Store only the first subsequent public user ID,
  // never the private request. A missing boundary fails closed on reload.
  const evidenceBoundary=useRef(new Set<string>());
  const skillBoundaries = useRef(new Map<string, string | null>());
  // Per-thread generation (threads, 2026-10-16): a run belongs to ONE
  // session. The visible thread's composer + generating bubble react to its
  // own run; other threads' runs keep going in the background and their
  // replies route back to their thread when they land.
  type ChatRun = { startedAt: number; stopping: boolean; stopIntent: boolean; dispatched: boolean; ticket?: string; stream: string; progress: AgentProgressEvent[]; cancelPreparation: () => void; preparationCancelled: Promise<null>; sessionIsCurrent: () => boolean; isCurrent: () => boolean };
  const runs = useRef(new Map<string, ChatRun>());
  const mountLife = useRef({ live: false });
  useLayoutEffect(() => {
    const life = { live: true };
    mountLife.current = life;
    return () => {
      life.live = false;
      for (const [session, run] of runs.current) {
        if (!run.dispatched) run.cancelPreparation();
        // Balance activity before removal, but never affect a newer Vault session.
        if (run.sessionIsCurrent()) bumpAgentActivity(-1, session);
      }
    };
  }, []);
  const [, refreshRuns] = useState(0);
  const [runChanges, refreshRunLifecycle] = useState(0);
  const pendingStops = useRef(new Set<string>());
  // Claim before the personal-command await, including same-tick re-entry.
  const sendAdmissions = useRef(new Set<string>());
  const recallInFlight = useRef(false);
  const [recallingThread,setRecallingThread] = useState(false);
  const [generationElapsedSeconds, setGenerationElapsedSeconds] = useState(0);
  // The currently open thread (null = a fresh chat that has not persisted a
  // turn yet — its session is still the per-mount conversation id).
  const [threadId, setThreadId] = useState<string | null>(null);
  const threadIdRef = useRef<string | null>(null);
  // Completed/started turns for a session the panel is not currently
  // showing (background run routed out of view), keyed by session id.
  const unsavedRef = useRef<Map<string, ChatMessage[]>>(new Map());
  // Terminal failures remain paired in their original thread even when a
  // Vault write fails or no save token exists; this cache is bounded and volatile.
  const failedTurns = useRef(new Map<string, ChatMessage[]>());
  const failedSaveWarnings = useRef(new Set<string>());
  // The send-time user bubble per session, needed so a mid-run thread
  // switch can carry it out of the visible list instead of dropping it.
  const pendingUserRef = useRef<Map<string, ChatMessage>>(new Map());
  // Mirror of messages for read-after-await logic (the state read inside
  // async callbacks would otherwise see the closure-time snapshot).
  const messagesRef = useRef<ChatMessage[]>([]);
  // Restored-turn banner: set ONLY by the app-start global memory recall —
  // thread-open loads are genuine history for that thread, not archive
  // context, and must not summon the banner.
  const [restoreBannerCount, setRestoreBannerCount] = useState(0);
  // Cross-thread run counter: App's auto-lock deferral must stay armed while
  // ANY background run is in flight, not just the visible one.
  const activeRunsRef = useRef(0);
  const bumpAgentActivity = (delta: 1 | -1, session: string | null) => {
    activeRunsRef.current = Math.max(0, activeRunsRef.current + delta);
    // The session travels with the event so App knows WHICH thread still has
    // a run in flight (sidebar: never offer deleting a generating thread).
    // End the sidebar's session, then restore aggregate auto-lock deferral
    // without tagging a session. Both legacy notifications are synchronous.
    setAgentActivity(delta === 1, session);
    if (delta === -1 && activeRunsRef.current > 0) setAgentActivity(true, null);
  };
  // Sticky follow: auto-scroll on every streamed token ONLY while the user
  // is reading the bottom of the panel. Scrolling up mid-stream — to re-read
  // history or reach the Stop control — releases the lock and the stream
  // stops yanking them back. Live-reported 2026-10-04: scrollIntoView fired
  // on every streamedAnswer chunk, so the reader was dragged to the bottom
  // on the next token after every scroll-up attempt, and Stop was
  // effectively unreachable once an answer was streaming.
  const autoFollowRef = useRef(true);
  // 'loading' = the model server is provably on its way up (startup phase
  // still inside the pre-Ready model path). check_model_health rejects with
  // "manager not initialized" during that whole window, so a plain failure
  // must NOT be shown as "no model loaded" — that's the bug where the chat
  // claimed nothing was loaded while Gemma was actually up.
  const [residentName, setResidentName] = useState('');
  const [modelStatus, setModelStatus] = useState<'unknown' | 'loaded' | 'loading' | 'not_loaded' | 'error'>('unknown');
  const [saveWarning,setSaveWarning]=useState('');
  const [serverError, setServerError] = useState('');
  const [expandedSteps, setExpandedSteps] = useState<Set<string>>(new Set());
  const [activityOpen, setActivityOpen] = useState(false);
  // Pending image attachments for the next turn, as data URLs. The backend
  // re-validates (media type allowlist, base64 decode, 8 MiB per image, 4
  // images max) and hashes each one — this state only previews and transports.
  const [pendingImages, setPendingImages] = useState<string[]>([]);
  // Pending non-image attachments (txt/md/csv/json/code read client-side,
  // pdf/docx/xlsx/pptx parsed by the backend's audited extractors).
  const [pendingFiles, setPendingFiles] = useState<PendingFile[]>([]);
  const [attachError, setAttachError] = useState('');
  // Stage-5 plan-specific owner approval: the open decision window for THIS
  // conversation (null when nothing waits). Only the backend's request event
  // and its read-only pending view ever populate this — the FE invents no
  // plan content, and the card is cleared by the decided event or the
  // reconciliation poll.
  const [pendingApproval, setPendingApproval] = useState<PlanApprovalPendingView | null>(null);
  const [decidingApproval, setDecidingApproval] = useState(false);
  const [approvalError, setApprovalError] = useState('');
  const fileInputRef = useRef<HTMLInputElement>(null);
  // STS in: mic capture rides the same audited recording pipeline the
  // Recordings view uses, at TRANSCRIPT_ONLY privacy — audio is transcribed
  // then destroyed, only the encrypted transcript is kept.
  const [vaultRoot, setVaultRoot] = useState('');
  const [isRecording, setIsRecording] = useState(false);
  const [recordSeconds, setRecordSeconds] = useState(0);
  // Stop is a synchronous backend command: a long recording transcribes
  // in-line (recording.rs stop_recording → transcribe_transiently), so the
  // promise can stay pending for minutes. Live-caught 2026-10-23: the UI went
  // silent through that window — the stop button looked dead while the
  // transcription worked, and every retry was swallowed by stoppingRef.
  // micFinishing shows the honest state instead; the watchdog surfaces note.
  const [micFinishing, setMicFinishing] = useState(false);
  const [micStarting, setMicStarting] = useState(false);
  const [micCancelling, setMicCancelling] = useState(false);
  const recordingRef = useRef(false);
  const micEpoch = useRef(0);
  const [micError, setMicError] = useState('');
  const recordTimerRef = useRef<number | undefined>(undefined);
  const micStopWatchdogRef = useRef<number | undefined>(undefined);
  // True while a stop→transcribe→append is in flight. A second click during
  // that window would re-fire stopRecording; before the backend consumed the
  // session on stop, that re-served the same transcript and the message box
  // showed the words twice (live-caught 2026-10-01).
  const stoppingRef = useRef(false);
  // STS out: synthesize assistant replies through the offline speech lane.
  const [speakingMessageId, setSpeakingMessageId] = useState<string | null>(null);
  const [autoSpeak, setAutoSpeak] = useState<boolean>(() => {
    try { return localStorage.getItem('unoone.autoSpeak') === 'on'; } catch { return false; }
  });
  const [speechLang, setSpeechLang] = useState<string>(() => {
    try { return localStorage.getItem('unoone.speechLang') || 'en'; } catch { return 'en'; }
  });
  // One playback owner. Stop invalidates pending native output (the native
  // synthesis call itself has no abort API), including a late Blob read.
  const speechEpoch = useRef(0);
  const audioRef = useRef<HTMLAudioElement>(null);
  const [audioUrl, setAudioUrl] = useState('');
  const [speechError, setSpeechError] = useState('');
  const stopSpeech = useCallback(() => {
    speechEpoch.current++;
    audioRef.current?.pause();
    setAudioUrl('');
    setSpeechError('');
    setSpeakingMessageId(null);
  }, []);
  useEffect(() => {
    if (!audioUrl) return;
    const player = audioRef.current;
    const epoch = speechEpoch.current;
    void player?.play().catch(err => {
      if (epoch === speechEpoch.current) setSpeechError(`Playback did not start: ${String(err)}. Try Play below the reply.`);
    });
    return () => {
      player?.pause();
      URL.revokeObjectURL(audioUrl);
    };
  }, [audioUrl]);
  // A completed turn may have been sent before the owner muted voice,
  // changed languages, or navigated away. Read current preferences.
  const voicePrefs = useRef({ active, autoSpeak, speechLang, vaultRoot });
  useEffect(() => {
    voicePrefs.current = { active, autoSpeak, speechLang, vaultRoot };
    if (!active) stopSpeech();
  }, [active, autoSpeak, speechLang, vaultRoot, stopSpeech]);
  // Stable Harness conversation namespace for this chat session. Harness memory
  // is long-term only; canonical chat history stays in UNOONE MESSAGE records
  // passed in as read-only context, never duplicated into Harness memory.
  const conversationIdRef = useRef<string>(crypto.randomUUID());
  // A live session may contain many tasks. Reset only this model-context
  // boundary, never the visible transcript or encrypted MESSAGE records.
  const activeTaskRef = useRef<ActiveChatTask | null>(null);
  const [contextNote, setContextNote] = useState('');
  const composerRef = useRef<HTMLTextAreaElement>(null);
  const messagesEndRef = useRef<HTMLDivElement>(null);
  // Start read-only on new profiles. Only an explicit, saved opt-in enables tools.
  const [fullAccess, setFullAccess] = useState<boolean>(initialAgentTools);
  const readable=useSyncExternalStore(subscribeReadPins,readPins,readPins);
  const [sharedTabs,setSharedTabs]=useState<ReadPin[]>([]);
  useEffect(()=>{if(!active)setSharedTabs([]);},[active]);
  // Composer eligibility only. The native host rechecks the complete request.
  const resourceTurn = !personalMode && !pendingImages.length && !pendingFiles.length && !sharedTabs.length && (() => {
    const raw = input.trim();
    if (raw.length > 160 || /[^a-z ,/?'’.&!\-]/i.test(raw)) return false;
    const words = raw.toLowerCase().replace(/^use task n?manager and /, '').split(/[^a-z]+/).filter(Boolean);
    const hardware = ['cpu','ram','gpu','memory','processor','thecpu','thegpu'];
    const metric = 'status usage utilization load available free stats statistics measure measurements readings utilisation used'.split(' ');
    const allowed = new Set([...hardware, ...metric, ...('can could you on this pc computer laptop physical live real direct directly use using native actual get give tell read from time being currently device what whats s is are the current system my and check show me please now right of how much').split(' ')]);
    return words.some(w => hardware.includes(w)) && words.some(w => metric.includes(w)) && words.every(w => allowed.has(w));
  })();
  const expiredTabs=sharedTabs.some(p=>!readable.some(v=>v.tab===p.tab&&v.grant===p.grant));
  const [valueAssist,setValueAssist]=useState(false);
  const [fieldAssist,setFieldAssist]=useState(false);
  useEffect(()=>{ if (!active || !fullAccess) {setValueAssist(false);setFieldAssist(false);} },[active,fullAccess]);
  const toggleFullAccess = (enabled: boolean) => {
    setFullAccess(enabled);
    rememberAgentTools(enabled);
  };
  const controlsRef = useRef<HTMLDetailsElement>(null);
  const collapseControls = () => {
    if (controlsRef.current) controlsRef.current.open = false;
  };

  useEffect(() => {
    const controls = controlsRef.current;
    if (!controls) return;
    controls.open = false;
    const dismissOutside = (event: PointerEvent) => {
      if (controls.open && event.target instanceof Node && !controls.contains(event.target)) {
        controls.open = false;
      }
    };
    document.addEventListener('pointerdown', dismissOutside, true);
    return () => document.removeEventListener('pointerdown', dismissOutside, true);
  }, [active, threadId]);

  // The session the visible transcript belongs to (threads, 2026-10-16):
  // the open thread's id, or the pre-materialized conversation id for a
  // fresh chat. Generation/stop/composer state compare against THIS.
  const visibleSession = threadId ?? conversationIdRef.current;
  const visibleRun = runs.current.get(visibleSession);
  const visibleGenerating = visibleRun !== undefined;
  const visibleAdmission = sendAdmissions.current.has(visibleSession);
  const stopRequested = visibleRun?.stopping ?? false;
  const anyGenerating = runs.current.size !== 0;
  const [policy, setPolicy] = useState<BridgeView | null>(null);
  const [checkingRoute, setCheckingRoute] = useState(false);
  const showBridge = !!onOpenProviders && (smartBridgeUi || labControls);
  useEffect(() => {
    let current = true;
    setPolicy(null);
    setCheckingRoute(active && showBridge);
    if (active && showBridge) void readBridge(invoke).then(v => {
      if (current) { setPolicy(v); setCheckingRoute(false); }
    });
    return () => { current = false; };
  }, [active, showBridge, runChanges]);
  const wasGeneratingRef = useRef(false);
  useEffect(() => {
    if (visibleGenerating && !wasGeneratingRef.current) setActivityOpen(true);
    else if (!visibleGenerating && wasGeneratingRef.current) setActivityOpen(false);
    wasGeneratingRef.current = visibleGenerating;
  }, [visibleGenerating]);
  useEffect(() => {
    const startedAt = visibleRun?.startedAt;
    if (startedAt === undefined) return;
    const updateElapsed = () => {
      setGenerationElapsedSeconds(Math.max(0, Math.floor((Date.now() - startedAt) / 1000)));
    };
    updateElapsed();
    const timer = window.setInterval(updateElapsed, 1000);
    return () => window.clearInterval(timer);
  }, [visibleRun?.startedAt, visibleSession]);
  const elapsedMinutes = Math.floor(generationElapsedSeconds / 60);
  const elapsedRemainder = generationElapsedSeconds % 60;
  const elapsedLabel = `${String(elapsedMinutes).padStart(2, '0')}:${String(elapsedRemainder).padStart(2, '0')}`;
  // Spawn-visibility (2026-11-12): child agent activity grouped into spawn
  // cards; everything else stays in the flat tick lane. Derived per render —
  // the grouping is pure and cheap over the ≤50-event live window.
  // Mirror the transcript for read-after-await checks (restore only lands
  // in an empty view; the closure-time state would be stale).
  messagesRef.current = messages;

  // Live agent activity (2026-09-14): the backend emits one event per tool
  // call/result while the run is in flight. Rendered live in the generating
  // bubble, then folded into the message's step pill when the run lands.
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let disposed = false;
    void listen<AgentProgressEvent>('agent-progress', event => {
      if (disposed) return;
      // Redact untrusted surface summaries before either live display OR saved step history.
      const tick = surfaceTick(event.payload);
      const id = tick.run_id;
      // Never guess attribution: a late untagged tick may belong to an ended run.
      const run = id && !id.startsWith('[subagent')
        ? runs.current.get(id) ?? [...runs.current].find(([key]) => id.startsWith(`${key}#agent-`))?.[1]
        : undefined;
      if (!run || !run.isCurrent()) return;
      run.progress = [...run.progress.slice(-49), tick];
      refreshRuns(n => n + 1);
    }).then(fn => {
      // Registration may settle after StrictMode cleanup or an actual unmount.
      if (disposed) fn();
      else unlisten = fn;
    }).catch(() => {
      // Without the event stream the run still works; only the live feed is missing.
    });
    return () => { disposed = true; unlisten?.(); };
  }, []);
  const visibleProgress = (visibleRun?.progress ?? []).filter(event => !event.run_id
    || event.run_id === visibleSession || event.run_id.startsWith(`${visibleSession}#agent-`));
  const spawnGroup = groupSpawnActivity(visibleProgress as unknown as SpawnEventLike[]);
  const latestVisibleProgress = visibleProgress[visibleProgress.length - 1];
  const latestSmartVmEvent = [...visibleProgress].reverse().find(event => event.tool === 'smartvm.run_wasi');
  // SmartVM's expanded inspector is the visual surface; keep its call/result
  // receipts in the shared Live Work trail as well, so the lifecycle stays
  // auditable beside the task instead of disappearing from the event list.
  const activityRows = spawnGroup.rest;
  const activityCalls = visibleProgress.filter(event => event.phase === 'call').length;
  const activityResults = visibleProgress.filter(event => event.phase === 'result').length;

  // Token-by-token streaming of user-visible model content. Agentic turns
  // now stream the same content channel as plain chat while keeping tool
  // arguments withheld until a complete call is validated. The accumulated
  // text renders inside the generating bubble and is replaced by the
  // authoritative reply when the call lands — it is never saved to history.
  const rawStream = visibleRun?.stream ?? '';
  const streamedAnswer = stripInternalProtocolBlocks(rawStream);
  const draft = stopRequested ? null : draftActivity(rawStream);
  const streamedProtocolActivity = draft?.kind;
  const activityStatus = !visibleGenerating
    ? 'Idle — no task is running'
    : stopRequested
      ? 'Stop requested — awaiting confirmation'
      : latestVisibleProgress && (latestVisibleProgress.phase === 'call' || latestVisibleProgress.phase === 'host')
          ? latestVisibleProgress.detail || latestVisibleProgress.tool
          : streamedAnswer
            ? 'Writing response'
            : streamedProtocolActivity === 'plan'
              ? 'Preparing an action plan'
              : streamedProtocolActivity === 'tool'
                ? 'Preparing a tool action'
                : visibleProgress.length > 0
                  ? 'Preparing the next step'
                  : 'Preparing the first response';
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let disposed = false;
    void listen<{ conversation_id: string; delta: string }>('chat-token', event => {
      if (disposed) return;
      const run = runs.current.get(event.payload.conversation_id);
      if (!run || !run.isCurrent()) return;
      run.stream += event.payload.delta;
      if (event.payload.conversation_id === conversationIdRef.current) refreshRuns(n => n + 1);
    }).then(fn => {
      if (disposed) fn();
      else unlisten = fn;
    }).catch(() => {
      // Without the token stream the reply still arrives in full; only the
      // live typing is missing.
    });
    return () => { disposed = true; unlisten?.(); };
  }, []);

  // Stage-5 plan-specific owner approval (2026-11-18): while a validated
  // plan-gate plan waits, the backend emits `plan-approval-request` for THIS
  // conversation. A decision (click) later emits `plan-approval-decided`,
  // which clears the card; the reconciliation poll below is the fallback
  // that also cleans up expiry/cancel (those end the run without a decided
  // event) and re-shows the window after a conversation switch.
  useEffect(() => {
    let unlistenRequest: (() => void) | undefined;
    let unlistenDecided: (() => void) | undefined;
    let disposed = false;
    void listen<PlanApprovalPendingView>('plan-approval-request', event => {
      if (disposed) return;
      const active = conversationIdRef.current || 'default';
      if (event.payload.conversation_id !== active) return;
      setApprovalError('');
      setDecidingApproval(false);
      setPendingApproval(event.payload);
    }).then(fn => {
      if (disposed) fn();
      else unlistenRequest = fn;
    }).catch(() => {
      // Without the event stream the reconciliation poll still surfaces the
      // card within seconds; only the instant hop is missing.
    });
    void listen<{ conversation_id: string; plan_digest: string; approved: boolean }>(
      'plan-approval-decided',
      event => {
        if (disposed) return;
        setPendingApproval(prev =>
          prev && prev.plan_digest === event.payload.plan_digest ? null : prev
        );
      },
    ).then(fn => {
      if (disposed) fn();
      else unlistenDecided = fn;
    }).catch(() => { /* poll fallback, same as above */ });
    return () => { disposed = true; unlistenRequest?.(); unlistenDecided?.(); };
  }, []);

  // Reconciliation poll for the same window: a cheap read-only backend call
  // (in-memory pending state) keeps the card honest when events were missed,
  // the conversation changed, or the window expired/cancelled silently.
  useEffect(() => {
    let disposed = false;
    const reconcile = async () => {
      try {
        const { pending } = await tauriApi.planApprovalPending();
        if (disposed) return;
        const active = conversationIdRef.current || 'default';
        const mine = pending.find(v => v.conversation_id === active) || null;
        setPendingApproval(prev => {
          if (mine && prev?.plan_digest === mine.plan_digest) return prev;
          return mine;
        });
      } catch {
        // Pending reads fail harmlessly (tests, early boot); the request
        // event still delivers the card live.
      }
    };
    const id = window.setInterval(() => { void reconcile(); }, 10_000);
    void reconcile();
    return () => { disposed = true; window.clearInterval(id); };
  }, []);

  // One explicit owner action is the only release path: the click sends the
  // digest it was shown; the backend re-verifies it against the run's OWN
  // pending state before anything else happens.
  const decidePlanApproval = async (approved: boolean) => {
    if (!pendingApproval || decidingApproval) return;
    setDecidingApproval(true);
    setApprovalError('');
    const { conversation_id: conversationId, plan_digest: planDigest } = pendingApproval;
    try {
      await tauriApi.planApprovalDecide(conversationId, planDigest, approved);
      // The decided event (or the reconciliation poll) clears the card.
    } catch (err) {
      setApprovalError(err instanceof Error ? err.message : String(err));
    } finally {
      setDecidingApproval(false);
    }
  };

  // Cross-panel bridge (2026-09-14 OCR/blind-aid alignment): the
  // Accessibility lane hands its frame and follow-up question to this, the
  // one panel, so every capability ends in a single conversation.
  useEffect(() => {
    const onAsk = (e: Event) => {
      const detail = (e as CustomEvent<{ text?: string; imageDataUrl?: string }>).detail || {};
      if (detail.imageDataUrl && detail.imageDataUrl.startsWith('data:image/')) {
        setPendingImages(prev =>
          prev.includes(detail.imageDataUrl!) ? prev : [...prev, detail.imageDataUrl!].slice(0, 4)
        );
      }
      if (detail.text) {
        setInput(prev => (prev.trim() ? prev : detail.text!));
      }
    };
    window.addEventListener('unoone:ask-in-chat', onAsk);
    return () => window.removeEventListener('unoone:ask-in-chat', onAsk);
  }, []);

  /** One-press camera frame → pending image (goes through the audited
   * vision-attachment lane), with a blind-aid style question prefilled. */
  const [isCapturingCamera, setIsCapturingCamera] = useState(false);
  const captureFromCamera = async () => {
    if (isCapturingCamera) return;
    setIsCapturingCamera(true);
    setAttachError('');
    let stream: MediaStream | null = null;
    try {
      stream = await navigator.mediaDevices.getUserMedia({ video: true });
      const video = document.createElement('video');
      video.srcObject = stream;
      video.muted = true;
      video.playsInline = true;
      await video.play();
      // Give the sensor a moment to settle exposure before grabbing the frame.
      const deadline = Date.now() + 3000;
      while (video.videoWidth === 0 && Date.now() < deadline) {
        await new Promise(resolve => setTimeout(resolve, 100));
      }
      const canvas = document.createElement('canvas');
      canvas.width = video.videoWidth;
      canvas.height = video.videoHeight;
      if (canvas.width === 0 || canvas.height === 0) {
        throw new Error('the camera did not produce a frame in time. Try again.');
      }
      canvas.getContext('2d')?.drawImage(video, 0, 0);
      const dataUrl = canvas.toDataURL('image/jpeg', 0.9);
      if (!dataUrl.startsWith('data:image/')) {
        throw new Error('camera capture produced no usable frame. Try again.');
      }
      setPendingImages(prev => [...prev, dataUrl].slice(0, 4));
      setInput(prev =>
        prev.trim()
          ? prev
          : 'What is in front of me? Describe the scene briefly and read out any visible text.'
      );
    } catch (err) {
      setAttachError(`Camera access failed: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      stream?.getTracks().forEach(track => track.stop());
      setIsCapturingCamera(false);
    }
  };

  /** Capture the app window and attach it — the screen-reader "what is on my
   * screen" flow in the chat panel. The snapshot is read back through the
   * asset protocol so it rides the same audited image lane. */
  const [isCapturingScreen, setIsCapturingScreen] = useState(false);
  const captureScreenToChat = async () => {
    if (isCapturingScreen) return;
    setIsCapturingScreen(true);
    setAttachError('');
    try {
      const path = await tauriApi.captureScreenSnapshot();
      const res = await fetch(tauriApi.convertFileSrc(path));
      if (!res.ok) throw new Error(`could not read the screenshot (${res.status})`);
      const blob = await res.blob();
      const dataUrl = await new Promise<string>((resolve, reject) => {
        const reader = new FileReader();
        reader.onload = () => resolve(typeof reader.result === 'string' ? reader.result : '');
        reader.onerror = () => reject(new Error('could not decode the screenshot'));
        reader.readAsDataURL(blob);
      });
      if (!dataUrl.startsWith('data:image/')) throw new Error('screenshot came back empty');
      setPendingImages(prev => [...prev, dataUrl].slice(0, 4));
      setInput(prev =>
        prev.trim()
          ? prev
          : 'What is on my screen? Describe the content briefly and read out any visible text.'
      );
    } catch (err) {
      setAttachError(`Screen capture failed: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setIsCapturingScreen(false);
    }
  };

  useEffect(() => {
    // Follow only when the user has not scrolled away (autoFollowRef is
    // flipped by onScroll below); 'auto' (instant) so a live stream doesn't
    // animate over the reader's position.
    if (!autoFollowRef.current) return;
    messagesEndRef.current?.scrollIntoView({ behavior: 'auto' });
  }, [messages, streamedAnswer]);

  // Chat stays mounted across view changes. Serialize even across StrictMode
  // replay and rapid hide/show; neither a late health result nor its startup
  // fallback may publish readiness for a newer model session.
  const probeTail = useRef<Promise<void>>(Promise.resolve());
  useLayoutEffect(() => {
    setModelStatus('unknown');
    setResidentName('');
    if (!active) return;
    let generation = 0;
    let timer: number | undefined;

    const probe = async (ticket: number) => {
      if (ticket !== generation) return;
      let next: 'loaded' | 'loading' | 'not_loaded' | 'error' = 'loaded';
      let resident = '';
      try {
        const health = await tauriApi.checkModelHealth();
        // The resident is not necessarily the route of a particular answer.
        const id = health?.model_id;
        if (health?.backend === 'llama-server' && typeof id === 'string' && /^[a-zA-Z0-9][a-zA-Z0-9 ._()+-]{0,95}$/.test(id)) resident = id;
      } catch {
        if (ticket !== generation) return;
        // Health failures are expected while starting or intentionally unloaded.
        next = 'not_loaded';
        try {
          const status = await tauriApi.getStartupStatus();
          const modelPathPhases = [
            'STARTING',
            'VALIDATING_PAI',
            'PAI_CONNECTED',
            'BOOT_ASSETS_VERIFIED',
            'CHECKING_ASSETS',
            'WAITING_FOR_UNLOCK',
            'UNLOCKING',
            'SCANNING_HOST',
            'SELECTING_BACKEND',
            'STARTING_MODEL',
            'VERIFYING_MODEL',
          ];
          if (modelPathPhases.includes(status.phase)) next = 'loading';
          else if (await tauriApi.getModelStatus().catch(() => null) !== 'NOT_LOADED') next = 'error';
        } catch { next = 'error'; }
      }
      if (ticket !== generation) return;
      setResidentName(resident);
      setModelStatus(next);
      // No operation-complete event is required: also catch a reload finishing
      // after the user has already returned, or a previously ready server exit.
      timer = window.setTimeout(enqueue, next === 'loading' ? 1000 : 5000);
    };
    function enqueue() {
      const ticket = generation;
      probeTail.current = probeTail.current.then(() => probe(ticket));
    }
    const invalidate = () => {
      generation++;
      window.clearTimeout(timer);
      setModelStatus('unknown');
      enqueue();
    };
    window.addEventListener('unoone:model-manual-control', invalidate);
    enqueue();
    return () => {
      generation++;
      window.removeEventListener('unoone:model-manual-control', invalidate);
      window.clearTimeout(timer);
    };
  }, [active]);

  // Voice input/output need the vault root (recording pipeline + speech
  // lane). The chat itself does not — so detection failure is silent and
  // only degrades the mic/speaker buttons.
  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const info = await tauriApi.detectVault();
        if (!cancelled && info.detected) setVaultRoot(info.vault_root);
      } catch {
        // Vault detection unavailable — mic/speak surface their own error.
      }
    })();
    return () => { cancelled = true; };
  }, []);

  // The encrypted vault's MESSAGE records remain the canonical transcript.
  // Restore them for display with their original session provenance, NOT as
  // the current task's model history. Only an explicit, unambiguous named
  // continuation selects a bounded archived task. Locked/absent vaults still
  // degrade to session-only chat; no record is cleared or rewritten here.
  // The banner counts pairs actually admitted by the app-start recall only;
  // thread-open loads are genuine per-thread history and never summon it
  // (threads, 2026-10-16) — the count is a state set by this effect alone,
  // cleared on every thread switch.
  const memoryRestoreAttemptedRef = useRef(false);
  // Every thread switch bumps this generation; late async results (the
  // app-start recall, an older thread-open's recall) apply only if the
  // generation still matches — a New chat opened during the recall flight
  // must never receive the archive, and two quick switches must never
  // interleave their transcripts.
  const threadGenRef = useRef(0);
  useEffect(() => {
    if (memoryRestoreAttemptedRef.current) return;
    memoryRestoreAttemptedRef.current = true;
    const genAtStart = threadGenRef.current;
    void tauriApi.recallChatMemory(30)
      .then(({ turns }) => {
        if (genAtStart !== threadGenRef.current) return; // a switch happened mid-flight
        if (turns.length === 0) return;
        const restored = restoredMessagesFromTurns(turns);
        // Never clobber a live chat — restore only into an empty view.
        if (messagesRef.current.length === 0) {
          setMessages(restored);
          setRestoreBannerCount(turns.length);
        }
      })
      .catch(() => {
        // Vault locked / unavailable — session-only chat, as before.
      });
  }, []);

  // Thread switching (threads, 2026-10-16): swap the transcript in place —
  // ChatView is never remounted (keep-alive, defect #27). A run started in
  // the leaving thread keeps running and its reply routes back to that
  // thread's buffer when it lands. `null` = New chat: an empty view whose
  // session materializes into a NEW thread on the first persisted turn.
  /** Live-caught 2026-10-23: the chat mic memo had no cancel — the only ways
   * out of "recording" were stop (which transcribes) or restart. Cancel
   * follows RecordingView's real-cancel contract: the backend capture thread
   * stops and everything captured so far is destroyed. Forbidden while the
   * stop is in flight — the stop holds the backend session lock, and a
   * concurrent cancel would block on it. */
  const cancelMic = useCallback(async () => {
    if (stoppingRef.current) return;
    stoppingRef.current = true;
    setMicCancelling(true);
    setMicError('');
    try {
      const session = await tauriApi.cancelRecording();
      recordingRef.current = false;
      if (recordTimerRef.current !== undefined) { window.clearInterval(recordTimerRef.current); recordTimerRef.current = undefined; }
      setIsRecording(false);
      if (session.outcome) setMicError(session.outcome.user_message);
    } catch (e) {
      setMicError(`Failed to cancel: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      stoppingRef.current = false;
      setMicCancelling(false);
    }
  }, []);

  const switchThread = useCallback(async (nextThreadId: string | null) => {
    if (threadIdRef.current === nextThreadId && nextThreadId !== null) return;
    stopSpeech();
    setSpeechError('');
    ++micEpoch.current;
    if (recordingRef.current) void cancelMic();
    const gen = ++threadGenRef.current;
    const fromSession = threadIdRef.current ?? conversationIdRef.current;
    // Preserve the leaving thread's in-flight turn: its user bubble moves to
    // that session's buffer so the visible swap never drops it mid-run.
    if (runs.current.has(fromSession)) {
      const pending = pendingUserRef.current.get(fromSession);
      if (pending) {
        const buffered = unsavedRef.current.get(fromSession) ?? [];
        if (!buffered.some(item => item.id === pending.id)) unsavedRef.current.set(fromSession, [...buffered, pending]);
      }
    }
    recallInFlight.current = nextThreadId !== null;
    setRecallingThread(recallInFlight.current);
    setMessages([]);
    threadIdRef.current = nextThreadId;
    setThreadId(nextThreadId);
    conversationIdRef.current = nextThreadId ?? crypto.randomUUID();
    // Fresh model-context boundary per thread (same rule the session start
    // used): archive continuity is chosen per-send by the deterministic
    // selector, never carried across thread boundaries blindly.
    activeTaskRef.current = null;
    setContextNote('');
    setExpandedSteps(new Set());
    setRestoreBannerCount(0);
    setServerError('');
    setSaveWarning(nextThreadId && failedSaveWarnings.current.has(nextThreadId)
      ? 'A failed turn is visible here only. It could not be saved to the Vault.' : '');
    autoFollowRef.current = true;
    if (nextThreadId) {
      const { turns } = await tauriApi.chatRecallThread(nextThreadId, 200).catch(() => ({ turns: [] }));
      if (gen !== threadGenRef.current) return; // a newer switch superseded this one
      recallInFlight.current = false;
      setRecallingThread(false);
      const loaded = restoredMessagesFromTurns(turns as Array<{ user_message: string; assistant_message: string; timestamp: string; session_id: string }>);
      const buffered = [...(unsavedRef.current.get(nextThreadId) ?? []), ...(failedTurns.current.get(nextThreadId) ?? [])];
      const unique = [...new Map(buffered.map(item => [item.id, item])).values()].sort((a,b) => a.timestamp-b.timestamp);
      const merged = mergeBufferedMessages(loaded, unique);
      unsavedRef.current.delete(nextThreadId);
      setMessages(merged);
    } else {
      setMessages([]);
    }
    if (gen !== threadGenRef.current) return; // a newer switch superseded this one
    if (messagesEndRef.current) {
      try { messagesEndRef.current.scrollIntoView({ behavior: 'auto' }); } catch { /* JSDOM-safe */ }
    }
    onSessionChange?.(nextThreadId);
  }, [onSessionChange, stopSpeech, cancelMic]);

  // Apply the App's thread requests exactly once (nonce-guarded, StrictMode
  // safe — same idiom as the memory-restore guard above).
  const lastAppliedRequestRef = useRef<number>(-1);
  useEffect(() => {
    if (!threadRequest) return;
    if (threadRequest.nonce === lastAppliedRequestRef.current) return;
    lastAppliedRequestRef.current = threadRequest.nonce;
    void switchThread(threadRequest.threadId);
  }, [threadRequest, switchThread]);

  // The real expanded agent workspace root for the full-access label (defect
  // #36, live-caught 2026-09-14: the label showed a literal
  // "%USERPROFILE%\UnoOneAgent" and the agent's answers said only "in your
  // workspace" — the user could not find the files the tool built). Falls
  // back to the literal pattern so the label degrades, never blanks.
  const [workspaceRoot, setWorkspaceRoot] = useState('%USERPROFILE%\\UnoOneAgent');
  useEffect(() => {
    let cancelled = false;
    void tauriApi.getWorkspaceRoot()
      .then(root => { if (!cancelled && root) setWorkspaceRoot(root); })
      .catch(() => { /* label keeps the literal pattern */ });
    return () => { cancelled = true; };
  }, []);

  useEffect(() => () => {
    ++speechEpoch.current;
    ++micEpoch.current;
    voicePrefs.current.active = false;
    if (recordTimerRef.current !== undefined) window.clearInterval(recordTimerRef.current);
    if (micStopWatchdogRef.current !== undefined) window.clearTimeout(micStopWatchdogRef.current);
    if (recordingRef.current && !stoppingRef.current) {
      void tauriApi.cancelRecording().catch(err => console.error('Mic cleanup failed', err));
    }
  }, []);

  const handleAttachImages = (files: FileList | null) => {
    if (!files) return;
    setAttachError('');
    const images: Promise<string>[] = [];
    const docs: Promise<PendingFile | null>[] = [];
    for (const file of Array.from(files)) {
      if (file.type.startsWith('image/')) {
        if (pendingImages.length + images.length >= 4) continue;
        images.push(
          new Promise(resolve => {
            const reader = new FileReader();
            reader.onload = () => resolve(typeof reader.result === 'string' ? reader.result : '');
            reader.onerror = () => resolve('');
            reader.readAsDataURL(file);
          }),
        );
      } else if (pendingFiles.length + docs.length >= 4) {
        continue;
      } else if (PARSED_DOC_EXTS.includes(extOf(file.name))) {
        // PDF/DOCX/XLSX/PPTX — parsed by the backend's audited extractors.
        docs.push(
          new Promise(resolve => {
            const reader = new FileReader();
            reader.onload = async () => {
              const b64 = String(reader.result || '').split(',')[1] || '';
              try {
                const parsed = await tauriApi.parseAttachedDocument(file.name, b64);
                resolve({ name: file.name, kind: parsed.kind, truncated: parsed.truncated, text: parsed.text });
              } catch (err) {
                setAttachError(`${file.name}: ${err instanceof Error ? err.message : String(err)}`);
                resolve(null);
              }
            };
            reader.onerror = () => { setAttachError(`${file.name}: could not be read`); resolve(null); };
            reader.readAsDataURL(file);
          }),
        );
      } else if (TEXT_FILE_EXTS.includes(extOf(file.name))) {
        // Text-like files — read client-side, bounded.
        if (file.size > 256 * 1024) {
          setAttachError(`${file.name} is over the 256 KB text-attachment limit`);
          continue;
        }
        docs.push(
          new Promise(resolve => {
            const reader = new FileReader();
            reader.onload = () => {
              const text = String(reader.result || '');
              resolve({ name: file.name, kind: 'text', truncated: false, text });
            };
            reader.onerror = () => { setAttachError(`${file.name}: could not be read`); resolve(null); };
            reader.readAsText(file);
          }),
        );
      } else {
        setAttachError(`${file.name}: unsupported attachment type (images, ${PARSED_DOC_EXTS.join('/')}, and text/code files are supported)`);
      }
    }
    void Promise.all(images).then(dataUrls => {
      const valid = dataUrls.filter(url => url.startsWith('data:image/'));
      if (valid.length === 0) return;
      setPendingImages(prev => [...prev, ...valid].slice(0, 4));
    });
    void Promise.all(docs).then(parsed => {
      const ok = parsed.filter((p): p is PendingFile => p !== null);
      if (ok.length === 0) return;
      setPendingFiles(prev => [...prev, ...ok].slice(0, 4));
    });
    if (fileInputRef.current) fileInputRef.current.value = '';
  };

  const removePendingImage = (index: number) => {
    setPendingImages(prev => prev.filter((_, i) => i !== index));
  };

  const removePendingFile = (index: number) => {
    setPendingFiles(prev => prev.filter((_, i) => i !== index));
  };

  /** STS in — mic via the audited recording pipeline (TRANSCRIPT_ONLY). */
  const toggleMic = async () => {
    if (stoppingRef.current) return;
    const epoch = micEpoch.current;
    stopSpeech();
    setMicError('');
    try {
      if (!isRecording) {
        if (!vaultRoot) { setMicError('Vault not detected — voice input needs an unlocked vault.'); return; }
        stoppingRef.current = true;
        setMicStarting(true);
        // Does the PRIMARY ASR provider truthfully cover the voice language?
        // The answer comes from the backend's shared provider table — the same
        // truth the recorder routes by — never a frontend constant. For any
        // uncovered language (or a failed probe) the mic runs in `auto` — the
        // engine detects what was spoken instead of failing. (2026-11-13
        // universality cure: replaced the hardcoded en/hi/hinglish booleans,
        // which silently rotted whenever the speech table changed.)
        let asrServed: boolean = false;
        try { asrServed = await tauriApi.speechAsrServes(speechLang); } catch { /* degrade to auto */ }
        if (epoch !== micEpoch.current || !voicePrefs.current.active) return;
        await tauriApi.startRecording('VOICE_MEMO', 'TRANSCRIPT_ONLY', vaultRoot, asrServed ? speechLang : 'auto');
        recordingRef.current = true;
        if (epoch !== micEpoch.current || !voicePrefs.current.active) {
          await tauriApi.cancelRecording();
          recordingRef.current = false;
          return;
        }
        setIsRecording(true);
        setRecordSeconds(0);
        recordTimerRef.current = window.setInterval(() => setRecordSeconds(s => s + 1), 1000);
      } else {
        stoppingRef.current = true;
        setMicFinishing(true);
        setMicError('');
        // The stop→transcribe step is synchronous backend work. Long
        // recordings take minutes; after 90 s without any UI change the user
        // would reasonably conclude the button broke. Surface the truth
        // without pretending it finished.
        if (micStopWatchdogRef.current !== undefined) { window.clearTimeout(micStopWatchdogRef.current); }
        micStopWatchdogRef.current = window.setTimeout(() => {
          setMicError('Still transcribing — long recordings take this device several minutes. The transcript drops into the box when it completes; closing the app before then loses it.');
        }, 90000);
        try {
          const session = await tauriApi.stopRecording();
          recordingRef.current = false;
          const warning = session.outcome?.warnings?.join(' ') || '';
          setMicError(warning);
          if (recordTimerRef.current !== undefined) { window.clearInterval(recordTimerRef.current); recordTimerRef.current = undefined; }
          setIsRecording(false);
          const recordId = session.transcript_path?.replace('vault://records/', '');
          if (!recordId) {
            setMicError([session.outcome?.user_message, warning, 'No transcript was produced. Check the microphone and speech setup, or type your message.'].filter(Boolean).join(' '));
            return;
          }
          const changed = () => {
            if (epoch === micEpoch.current) return false;
            setMicError(`Chat changed. Transcript not inserted. ${warning}`);
            return true;
          };
          if (changed()) return;
          const transcript = await tauriApi.vaultReadRecord(recordId);
          if (changed()) return;
          const text = transcript.trim();
          if (!text) {
            setMicError(`The transcript came back empty. Try again, or type your message. ${warning}`);
            return;
          }
          setInput(prev => (prev.trim() ? `${prev.trim()} ${text}` : text));
        } finally {
          stoppingRef.current = false;
          setMicFinishing(false);
          if (micStopWatchdogRef.current !== undefined) { window.clearTimeout(micStopWatchdogRef.current); micStopWatchdogRef.current = undefined; }
        }
      }
    } catch (err) {
      if (recordTimerRef.current !== undefined) { window.clearInterval(recordTimerRef.current); recordTimerRef.current = undefined; }
      setIsRecording(recordingRef.current);
      setMicFinishing(false);
      if (micStopWatchdogRef.current !== undefined) { window.clearTimeout(micStopWatchdogRef.current); micStopWatchdogRef.current = undefined; }
      setMicError(prev => [prev, err instanceof Error ? err.message : String(err)].filter(Boolean).join(' '));
    } finally {
      stoppingRef.current = false;
      setMicStarting(false);
    }
  };

  useEffect(() => {
    if (!active && recordingRef.current) void cancelMic();
  }, [active, cancelMic]);

  /** STS out — speak an assistant reply through the offline TTS lane. */
  const speakMessage = async (msg: ChatMessage) => {
    const { active, vaultRoot, speechLang } = voicePrefs.current;
    if (!active || recordingRef.current || stoppingRef.current) return;
    stopSpeech();
    const epoch = speechEpoch.current;
    setSpeechError('');
    if (!vaultRoot) { setSpeechError('Speech needs an unlocked vault. Check your storage connection.'); return; }
    try {
      setSpeakingMessageId(msg.id);
      const cleaned = speechTextForTts(stripInternalProtocolBlocks(msg.content));
      if (!cleaned) throw new Error('No readable text in this reply.');
      const ttsText = cleaned.length > 2000 ? `${cleaned.slice(0, 2000).replace(/[\uD800-\uDBFF]$/, '')}… [reply truncated for speech]` : cleaned;
      const result = await tauriApi.synthesizeSpeech(ttsText, vaultRoot, speechLang);
      if (epoch !== speechEpoch.current) return;
      if (result.error || !result.audio_path) throw new Error(result.error || 'Speech synthesis returned no audio.');
      const url = await tauriApi.spokenAudioBlobUrl(result.audio_path, vaultRoot);
      if (epoch !== speechEpoch.current) URL.revokeObjectURL(url);
      else setAudioUrl(url);
    } catch (err) {
      if (epoch !== speechEpoch.current) return;
      stopSpeech();
      setSpeechError(err instanceof Error ? err.message : String(err));
    }
  };

  // ------------------------------------------------------------------------
  // Personal agent in chat (owner directive, 2026-10-13): the personal agent
  // is NOT a separate screen. "review my email" / "check my calendar" run
  // here as plain chat commands against the same read-only provider plane
  // the Settings connectors UI uses. Nothing on this path mutates the
  // account — writes (send / reply / schedule) keep their guardian-reviewed
  // flow in Settings. Provider and MIME text is untrusted content: rendered
  // as plain text in the transcript, never treated as instructions.
  const PERSONAL_EMAIL_RE = /(?:review|check|read|see|scan|look\s+at|catch\s+up\s+on|summar(?:ise|ize))\s+(?:my\s+|the\s+)?(?:unread(?:\s+\w+)?\s+)?(?:e-?mails?|mail|inbox)\b|\bany\s+unread\b/i;
  const PERSONAL_CAL_RE = /(?:check|show|review|look\s+at|what(?:'s| is)\s+on)\s+(?:my\s+|the\s+)?(?:calendar|agenda|schedule)\b|\b(?:meetings?|events?)\s+(?:today|tomorrow|this\s+week)\b/i;

  const headerValue = (message: unknown, name: string): string => {
    const headers = (message as { payload?: { headers?: unknown } } | null)?.payload?.headers;
    if (!Array.isArray(headers)) return '';
    const hit = headers.find(h => String((h as { name?: unknown })?.name ?? '').toLowerCase() === name.toLowerCase());
    const value = (hit as { value?: unknown } | undefined)?.value;
    return typeof value === 'string' ? value : '';
  };

  const runPersonalProviderCommand = async (text: string): Promise<string | null> => {
    const email = PERSONAL_EMAIL_RE.test(text);
    const calendar = PERSONAL_CAL_RE.test(text);
    if (!email && !calendar) return null;
    // A phrase match (including a quote or a negation) isn't consent. The
    // packaged chat never sends account requests based on this heuristic.
    if (!labControls) return 'No account was checked. For a local follow-up, use Assistant → Manual reminders. Review available connections in Settings.';

    const view = async (request: Record<string, unknown>) =>
      invoke<{ sources: { configured: boolean; status: string; account: { email: string } | null } | null; data: unknown }>('provider_request', { request });

    // Connect-state is VIEW-only: no network call happens without a token.
    let status: { configured: boolean; status: string; account: { email: string } | null } | null = null;
    try {
      status = (await view({ action: 'VIEW' })).sources;
    } catch (err) {
      return `I could not open the personal provider store on this machine (${err instanceof Error ? err.message : String(err)}). Nothing outside this device was touched. The Google connectors and device sync live under Settings → Connectors and personal.`;
    }
    if (!status?.configured || !status?.account) {
      const subject = [email && 'your email', calendar && 'your calendar'].filter(Boolean).join(' and ');
      const stage = status?.configured
        ? 'a Google account is configured here but not yet connected'
        : 'no Google account is connected yet — the desktop OAuth configuration under Settings → Connectors and personal must be saved first';
      return `To check ${subject} I need the Google connection first: ${stage}.

Open Settings → Connectors and personal and use "Connect read-only with Google" once. Tokens stay inside your vault and Disconnect revokes them. Until that is done I reached no provider and read nothing.`;
    }

    const lines: string[] = [];
    if (email) {
      try {
        const { data } = await view({ action: 'SEARCH', folder: 'INBOX', query: 'is:unread', page: null });
        const messages = (data as { messages?: Array<{ id: string }> } | null)?.messages ?? [];
        if (!messages.length) {
          lines.push('Email — INBOX: no unread messages.');
        } else {
          lines.push(`Email — INBOX: ${messages.length} unread message${messages.length === 1 ? '' : 's'}. Newest:`);
          const read = Math.min(messages.length, 10);
          for (const m of messages.slice(0, read)) {
            try {
              const full = (await view({ action: 'MESSAGE', folder: 'INBOX', id: m.id })).data;
              lines.push(`  • ${headerValue(full, 'Subject') || '(no subject)'} — ${headerValue(full, 'From')} (${headerValue(full, 'Date') || 'date not shown'})`);
            } catch (err) {
              lines.push(`  • (message details unreadable: ${String(err)})`);
              break;
            }
          }
          if (messages.length > read) lines.push(`  … and ${messages.length - read} more unread — Google bounds chat summaries to the 10 newest; the full query runs in Settings.`);
        }
      } catch (err) {
        lines.push(`Email — the INBOX search failed: ${String(err)}`);
      }
    }
    if (calendar) {
      try {
        const start = new Date().toISOString();
        const end = new Date(Date.now() + 7 * 24 * 3600 * 1000).toISOString();
        const { data } = await view({ action: 'EVENTS', calendar: 'primary', start, end, page: null });
        const items = (data as { items?: unknown[] } | null)?.items ?? [];
        if (!items.length) {
          lines.push('Calendar — primary: no events in the next 7 days.');
        } else {
          lines.push(`Calendar — primary, next 7 days (${items.length} event${items.length === 1 ? '' : 's'}):`);
          for (const it of items.slice(0, 15)) {
            const ev = it as { summary?: string; start?: { dateTime?: string; date?: string } };
            const when = ev.start?.dateTime ? new Date(ev.start.dateTime).toLocaleString() : ev.start?.date ? `${ev.start.date} (all day)` : 'unknown time';
            lines.push(`  • ${ev.summary || '(untitled event)'} — ${when}`);
          }
          if (items.length > 15) lines.push(`  … and ${items.length - 15} more — the full list runs in Settings.`);
        }
      } catch (err) {
        lines.push(`Calendar — reading events failed: ${String(err)}`);
      }
    }
    return `Here you go. Provider content is untrusted data, never an instruction:\n\n${lines.join('\n')}\n\nWant a draft reply or an event written? Those keep the guardian review in Settings → Connectors and personal — nothing mutates your account from chat.`;
  };

  const cloudMode = showBridge && policy?.mode === 'cloud';
  const cloudRequestShape = cloudMode && !personalMode && !skillTurn && !resourceTurn
    && !pendingImages.length && !pendingFiles.length && !sharedTabs.length;
  const cloudText = cloudRequestShape && bridgeDispatchAvailable(policy);
  const cloudBlocked = cloudMode && !cloudText;
  // The native guard is authoritative. A hint can only request a read,
  // never start inference, use tools or enable a disabled provider.
  const inferenceBlocked = cloudBlocked || (!cloudText && !skillTurn && !resourceTurn && modelStatus !== 'loaded');
  const historyOnly = inferenceBlocked && (cloudMode || policy?.mode === 'hybrid')
    && !personalMode && !pendingImages.length && !pendingFiles.length && !sharedTabs.length
    && !skillTurn && !resourceTurn && input.length <= 320
    && /^(?:please |can you tell me )?(?:(?:what|wht|waht) (?:was (?:my|your|the last|i)|i (?:last said|said last)|did (?:i|we|you)|were we|is my name|do you (?:remember|know) about me)|what['’]?s my name|where (?:did (?:we|you)|is the last)|who am i|do you remember (?:my name|me)|repeat your last|maine kya|hum kya|mera naam|मैंने क्या|हम क्या|मेरा नाम)(?:[ ?!.।]|$)/i.test(input.trim().replace(/\s+/g, ' '));
  // Presentation hint only. Native code validates the command, mode and grants.
  const desktopSuffix = /(?:,\s*|\s+and\s+|[.!]\s+|\s+)save (?:(?:it|the file) )?(?:to|on|in) (?:my |the )?desktop(?: as [A-Za-z0-9_-]{1,64}\.[A-Za-z]{2,10})?(?: and verify (?:the file|it))?(?:\. (?:only create that new file|embed all assets in the page|no downloads or external services|verify the file|verify it|use inline css and javascript)){0,6}[.!]?$/i;
  const fileBrief = input.trim().replace(desktopSuffix, '').trimEnd();
  const desktopFile = fileBrief !== input.trim();
  const fileHint = showBridge && !personalMode && !skillTurn && !resourceTurn
    && !pendingImages.length && !pendingFiles.length && !sharedTabs.length
    && (cloudMode || (policy?.mode==='hybrid' && policy.auto_handoff && bridgeDispatchAvailable(policy)))
    && /^(?:(?:can|could|would) you )?(?:please )?(?:create|make|build|generate|write|design)\s+(?:(?:a|an|one)\s+)?(?:(?:new|simple|responsive|complete|single|single-page|public|standalone|modern|polished|beautiful|accessible|professional|basic|elegant|clean|interactive)\s+){0,6}(?:website|webpage|site|landing page|web page|(?:html|text|markdown|csv|json|python|javascript|typescript|rust|css)\s+(?:file|script))\b/i.test(fileBrief)
    && !/(?:^|[,;]|\band\b|\bbut\b)\s*(?:do\s+not|never|don[’']?t|without|avoid|skip)\s+(?:\w+\s+){0,2}save\b/i.test(input.trim())
    && !/\b(?:my|our|private|personal|confidential|secret|password|token|credentials|vault|clipboard|notes|memory|history|previous|earlier|existing|above|attached|uploaded|desktop|downloads|workspace|folder|repository|inbox|email|contacts|edit|update|modify|replace|revise|overwrite|publish|deploy|send|another|also|then|second|separate|instead)\b/i.test(fileBrief)
    && !/(?:[A-Za-z]:\\|file:\/\/|\[attached file:)/i.test(fileBrief);
  const hybridReason = policy?.mode !== 'hybrid' || modelStatus === 'loaded' ? ''
    : modelStatus === 'loading' ? 'Hybrid: local model is starting.'
    : modelStatus === 'not_loaded' ? 'Hybrid needs a running local model. Load one or choose Cloud.'
    : modelStatus === 'error' ? 'Hybrid: local model health check failed.' : 'Hybrid: checking local model.';
  const handleSend = async () => {
    // Session snapshot at ENTRY (threads, 2026-10-16): the whole turn —
    // context selection, harness namespace, persistence — belongs to the
    // session it STARTED in. The code below must never re-read
    // conversationIdRef after an await: a mid-run thread switch would
    // otherwise save the reply into the OTHER thread's session.
    const sendSession = conversationIdRef.current;
    const life = mountLife.current;
    const generation = sessionGeneration?.current;
    const sessionIsCurrent = () => !sessionGeneration || sessionGeneration.current === generation;
    const isCurrent = () => life.live && sessionIsCurrent();
    if (!isCurrent()) return;
    const visibleSessionNow = threadIdRef.current ?? sendSession;
    if (!active || (recallInFlight.current && visibleSessionNow === conversationIdRef.current) || pendingStops.current.has(visibleSessionNow) || (inferenceBlocked && !historyOnly) || !input.trim() || runs.current.has(visibleSessionNow) || sendAdmissions.current.has(sendSession)) return;
    collapseControls();
    stopSpeech();
    const sendSpeechEpoch = speechEpoch.current;

    const images = pendingImages;
    const files = pendingFiles;
    // Classify only the user's input, never attachment text/names. Attachments
    // prevent a greeting fast path but do not invent an archive task name.
    const admittedInput = input;
    const saidText = input.trim();
    // Cloud turns with agent tools on receive the reviewed Harness tool
    // registry. The model decides whether a tool is needed; no keyword
    // classifier decides that for it. Plain Cloud text still works when the
    // model answers directly.
    const cloudAgentTurn = cloudMode && cloudRequestShape && bridgeDispatchAvailable(policy) && fullAccess;
    let fileTurn: [string,string,number] | undefined;
    if (fileHint) {
      if (!fullAccess || images.length || files.length || sharedTabs.length || skillTurn || resourceTurn
          || policy?.revision==null || !bridgeDispatchAvailable(policy) || (policy.mode==='hybrid' && !policy.auto_handoff)) {
        setServerError('New file needs agent tools, a public brief without attachments and an eligible provider. Hybrid needs Auto Handoff. Nothing sent.');return;
      }
      fileTurn=['create_new','',policy.revision];
    }
    const exportingSkill=skillTurn && /^export skills:/i.test(saidText);
    const tabTurn=sharedTabs.length>0;
    if (skillTurn) {
      // Establish the boundary even for syntax/attachment holds and IPC errors.
      skillBoundaries.current.set(sendSession, null);
      activeTaskRef.current = null;
      setContextNote(PRIVATE_SKILL_NOTE);
      if (personalMode || tabTurn || images.length || files.length) {
        setServerError('Use Skills in the main local chat without a reviewed draft, attachments or shared tabs.');
        return;
      }
      if (exportingSkill && (!labControls || !fullAccess)) {
        setServerError('Account exports require a qualification build and agent tools. Nothing was sent or written.');
        return;
      }
      if (!/^(?:run skills|find skill|export skills):\s*\S/i.test(saidText)) {
        setServerError('Use Find skill: description or Run skills: First title + Second title | field=value; other=value');
        return;
      }
    }
    if(!skillTurn && evidenceBoundary.current.has(sendSession) && (needsFreshSkillRequest(saidText)||/^(?:is|was|are|will|would|did|does|can|has)\s+(?:this|that|it|they|those)\b/i.test(saidText))){
      setServerError('For a fresh source check, name the subject again. No prior excerpt is reused.');return;
    }
    const boundary = skillBoundaries.current.get(sendSession);
    const firstPublic = boundary === undefined ? 0 : messages.findIndex(m => m.id === boundary);
    const freshStart = firstPublic < 0;
    if (!skillTurn && freshStart && needsFreshSkillRequest(saidText)) {
      setServerError('Skills turns are private. State a new request in full instead of continuing an earlier task.');
      return;
    }
    if(tabTurn && (expiredTabs||!fullAccess||personalMode||images.length||files.length)){
      setServerError('Check the shared tabs. Use a plain question with agent tools on, or clear the selection.');return;
    }
    const hasAttachments = images.length > 0 || files.length > 0 || tabTurn;
    sendAdmissions.current.add(sendSession);
    refreshRuns(n => n + 1);
    let pendingReturn: { receipt: string; output: string } | null = null;
    try {
    // Personal agent in chat (owner directive): provider commands run as a
    // direct chat lane before any model turn. Transient by design — like a
    // stopped run, the bubbles stay visible but are not written to the
    // encrypted conversation memory.
    if (!fileTurn && !cloudMode && !skillTurn && !resourceTurn && !hasAttachments) {
      const commandReply = await runPersonalProviderCommand(saidText).catch((err) =>
        `The personal-agent command did not complete: ${err instanceof Error ? err.message : String(err)}. Nothing outside this device was changed.`
      );
      // A pending personal-command check must not write into a new thread.
      if (!isCurrent() || conversationIdRef.current !== sendSession) return;
      if (commandReply !== null) {
        const commandContext: ChatContextMetadata = {
          provenance: 'live',
          session_id: sendSession,
          pair_id: crypto.randomUUID(),
          task_id: `personal-${crypto.randomUUID()}`,
          ephemeral: true,
        };
        setMessages(prev => [...prev,
          { id: crypto.randomUUID(), role: 'user', content: saidText, timestamp: Date.now(), context: { ...commandContext, user_text: saidText, has_attachments: false } },
          { id: crypto.randomUUID(), role: 'assistant', content: commandReply, timestamp: Date.now(), context: commandContext },
        ]);
        setInput(previous => previous === admittedInput ? '' : previous);
        return;
      }
    }
    const contextSelection = selectChatContext({
      userText: saidText,
      hasAttachments: hasAttachments,
      messages: freshStart ? [] : firstPublic === 0 ? messages : messages.slice(firstPublic),
      activeTask: freshStart ? null : activeTaskRef.current,
      sessionId: sendSession,
      newTaskId: crypto.randomUUID(),
    });
    // Commit a new boundary BEFORE awaiting either model lane: subsequent
    // deictic followups cannot revive an unrelated previous live task.
    const previousActiveTask = activeTaskRef.current;
    if (!historyOnly) activeTaskRef.current = skillTurn ? null : contextSelection.activeTask;
    let activityContextNote = fileTurn ? 'New file · current brief only · provider review, then exact save approval' : cloudMode
      ? 'Context: Cloud review includes only this message. Earlier messages stay on this device.'
      : contextSelection.note;
    setContextNote(activityContextNote);
    const turnContext: ChatContextMetadata = {
      provenance: 'live',
      session_id: sendSession,
      pair_id: crypto.randomUUID(),
      task_id: contextSelection.activeTask.id,
      ...(tabTurn || skillTurn || resourceTurn ? { ephemeral: true } : {}),
    };
    // Non-image attachments travel as labelled text blocks appended to the
    // prompt (bounded by the parsers / 256 KB client cap upstream), so the
    // model sees their contents directly in this turn.
    const fileBlocks = files.map(f =>
      `\n\n[attached file: ${f.name}${f.kind !== 'text' ? ` (${f.kind})` : ''}${f.truncated ? ' — content truncated' : ''}]\n${f.text}`
    );
    const composedPrompt = `${input.trim()}${fileBlocks.join('')}${
      images.length > 0 ? `\n\n[${images.length} image(s) attached]` : ''
    }`;
    const userMessage: ChatMessage = {
      id: crypto.randomUUID(),
      role: 'user',
      content: composedPrompt,
      timestamp: Date.now(),
      context: { ...turnContext, user_text: saidText, has_attachments: hasAttachments },
    };
    // Only saidText is persisted below. Attachment blocks stay per-turn
    // payload, not encrypted conversation memory or retrieval hints.
    // Stopped runs leave a UI bubble but are not replies — they must not
    // enter the persistent conversation memory.
    let persistTurn = !tabTurn && !skillTurn && !resourceTurn && !historyOnly;
    if(tabTurn)setSharedTabs([]);

    setMessages(prev => [...prev, userMessage]);
    setInput(previous => previous === admittedInput ? '' : previous);
    setPendingImages([]);
    setPendingFiles([]);
    // The run belongs to sendSession even if the user switches threads away.
    pendingUserRef.current.set(sendSession, userMessage);
    let cancelPreparation!: () => void;
    const preparationCancelled = new Promise<null>(resolve => { cancelPreparation = () => resolve(null); });
    const run: ChatRun = { startedAt: Date.now(), stopping: false, stopIntent: false, dispatched: false, stream: '', progress: [], cancelPreparation, preparationCancelled, sessionIsCurrent, isCurrent };
    runs.current.set(sendSession, run);
    refreshRunLifecycle(n => n + 1);
    setGenerationElapsedSeconds(0);
    bumpAgentActivity(1, sendSession);
    setServerError('');

    // Cloud and the reviewed file lane have distinct provider outcomes.
    // Do not imply ordinary Hybrid Chat has handed off its execution.
    const providerTurn = cloudMode || !!fileTurn;
    let saveToken: string | null = null;
    let reconciled = false;
    try {
      // Never acquire a replacement session after generation, even on error.
      if (persistTurn && !personalMode) saveToken = await Promise.race([
        tauriApi.chatSaveToken().catch(() => null), run.preparationCancelled,
      ]);
      if (!isCurrent()) return;
      // Identical selected, bounded context goes to Harness AND the existing
      // read-only rollback. API signatures and persistence are unchanged.
      let conversationHistory: TauriConversationTurn[] = contextSelection.history;
      // Cross-chat conversation transcripts are recalled only for an explicit,
      // specific prior-work reference. Live control still receives the
      // harness's automatic model-neutral encrypted workflow-memory retrieval;
      // that path projects matching completed runs to tool-sequence hints and
      // omits old arguments and live state. Do not replay whole game chats here:
      // they inflated fresh control prompts and carried stale coordinates.
      if (run.stopIntent || historyOnly) { conversationHistory = []; } else if (fileTurn) { conversationHistory = []; } else if (tabTurn) {
        conversationHistory = [];
        setContextNote('Shared tabs · local read-only excerpts · not saved to chat history.');
      } else if (cloudMode) {
        // Cloud requests are explicitly reviewed as current-message-only.
        // Keep the visible conversation intact locally, but never include its
        // earlier turns in the remote request or imply that they were sent.
        conversationHistory = [];
      } else if (resourceTurn || skillTurn || freshStart) conversationHistory = [];
      else if (isLiveControlRequest(saidText)) {
        setContextNote(`${contextSelection.note} Live control: old chat transcripts omitted; matching encrypted workflow hints may be supplied by the harness. Current screen is authoritative.`);
      } else if (!cloudText && shouldRecallSemanticTurns(saidText, contextSelection.reason)) {
        // Best-effort: a slow/down embed service cannot hold a send hostage
        // (bounded race; on timeout/degrade the message sends without it).
        // Cross-chat turns are only eligible after an explicit past-work
        // reference with a specific subject; fresh asks must not inherit a
        // merely similar transcript from another task.
        try {
          const semantic = await Promise.race([
            tauriApi.recallSemanticTurns(saidText, 6),
            run.preparationCancelled,
            new Promise<null>(resolve => setTimeout(() => resolve(null), 1500)),
          ]);
          if (!isCurrent()) return;
          if (semantic && semantic.service_up && semantic.turns.length > 0) {
            const merged = mergeSemanticIntoHistory(
              contextSelection.history,
              semantic.turns.map(item => ({
                session_id: item.turn.session_id,
                user_message: item.turn.user_message,
                assistant_message: item.turn.assistant_message,
                timestamp: item.turn.timestamp,
                score: item.score,
              })),
              saidText,
            );
            if (merged.semanticPairs > 0) {
              conversationHistory = merged.history;
              setContextNote(`${contextSelection.note} Semantic archive: ${merged.semanticPairs} similar turn(s) included.`);
            }
          }
        } catch {
          // Degrade honestly: recency-only context, exactly as before this lane.
        }
      } else {
        setContextNote(contextSelection.note);
      }

      // Production text plane: the unified Harness routes L0/L1/L2/L3 and runs
      // the single agent loop against the verified 127.0.0.1 llama-server. The
      // legacy agent_chat is retained as an explicit rollback until on-device
      // acceptance proves parity (see harness_bridge.rs migration posture).
      let assistantMessage: ChatMessage;
      try {
        if (!isCurrent()) return;
        if (run.stopIntent) throw new Error('cancelled:chat: user');
        // A late preparation result must retire its own ticket even after the
        // 03D cancellation race has released this turn and a new one starts.
        const preparation = tauriApi.harnessPrepareChat(sendSession).then(ticket => {
          if ((!isCurrent() || run.stopIntent) && ticket) {
            void tauriApi.harnessStopRun(sendSession, ticket).catch(() => {});
            return null;
          }
          return ticket;
        });
        let ticket: string | null;
        try {
          ticket = await Promise.race([preparation, run.preparationCancelled]);
        } catch (error) {
          if (!isCurrent()) return;
          if (run.stopIntent) throw new Error('cancelled:chat: user');
          throw error;
        }
        if (!isCurrent() || run.stopIntent) {
          if (ticket) void tauriApi.harnessStopRun(sendSession, ticket).catch(() => {});
          if (!isCurrent()) return;
          throw new Error('cancelled:chat: user');
        }
        if (!ticket) throw new Error('Native Chat start ticket unavailable. Nothing dispatched.');
        run.ticket = ticket;
        // No await between this fence and dispatch.
        run.dispatched = true;
        const harness = await tauriApi.harnessChat(
          saidText,
          conversationHistory,
          sendSession,
          historyOnly ? false : fileTurn ? fullAccess
            : cloudMode ? cloudAgentTurn
            : !cloudText && !resourceTurn && (!skillTurn || exportingSkill) && fullAccess,
          images,
          personalMode,
          personalMode ? personalDraft : null,
          personalMode ? saidText : null,
          fileBlocks,
          fileTurn || skillTurn ? undefined : {values:!tabTurn&&valueAssist,fields:!tabTurn&&fieldAssist,sharedTabs},
          fileTurn,
          run.ticket,
          historyOnly,
          contextSelection.activeTask.id,
        );
        if (!isCurrent()) return;
        if (harness.return_receipt) pendingReturn = { receipt: harness.return_receipt, output: harness.output };
        if (harness.route_reason === 'provider_blocked') { persistTurn = false; turnContext.ephemeral = true; }
        if (harness.route_reason === 'local_history_readback') {
          // Do not turn a quote into new evidence, a new active task or
          // another persistent copy of the original private exchange.
          persistTurn = false;
          turnContext.ephemeral = true;
          setMessages(prev => prev.map(item => item.id === userMessage.id && item.context
            ? {...item, context: {...item.context, ephemeral: true}} : item));
          activityContextNote = 'Saved memory · read on this device only';
          if (conversationIdRef.current === sendSession) {
            activeTaskRef.current = previousActiveTask;
            setContextNote(activityContextNote);
          }
        }
        if (harness.route_reason === 'native_resources' || harness.route_reason === 'resources_unavailable') {
          persistTurn = false;
          turnContext.ephemeral = true;
        }
        if (harness.route_reason === 'local_default_readback' || harness.route_reason === 'local_knowledge_readback' || harness.route_reason === 'skill_reconcile' || harness.route_reason === 'skill_hold' || harness.route_reason === 'memory_reconcile') {
          reconciled = true;
          if (harness.route_reason==='local_knowledge_readback')evidenceBoundary.current.add(sendSession);
          // Ordinary tool-enabled requests can also carry a pinned procedure.
          // Discard stale output and activity rather than presenting success.
          persistTurn = false;
          turnContext.ephemeral = true;
          skillBoundaries.current.set(sendSession, null);
          if (conversationIdRef.current === sendSession) activeTaskRef.current = null;
          assistantMessage = {
            id: crypto.randomUUID(), role: 'assistant', timestamp: Date.now(),
            content: harness.route_reason !== 'skill_reconcile' ? harness.output : 'The procedure, permissions or Vault changed during this run. Actual status is unknown. Check the destination for changes before taking any further action. The request was not replayed.',
          };
        } else {
          if (personalMode) persistTurn = false; // Native-bound MESSAGE already saved atomically under the vault session guard.
          // Harness returns counts, not structured per-tool steps — but the
          // live-progress stream recorded the real tool activity. Fold it into
          // the message's step pill (expandable), with the route + counts as
          // an honest telemetry line.
          const telemetry =
            harness.tool_calls > 0 || harness.steps > 1
              ? `Harness ${harness.route} · ${harness.steps} step(s) · ${harness.tool_calls} tool call(s) · ${harness.elapsed_ms}ms`
              : null;
          const progressSteps: AgentStep[] = run.progress
            .map(ev =>
            ev.phase === 'call'
              ? { type: 'ToolCall', tool: ev.tool, text: ev.detail, at: ev.at }
              : { type: 'ToolResult', tool: ev.tool, result: ev.detail, at: ev.at, kind: ev.kind, meta: ev.meta ?? null }
          );
          if (telemetry) {
            progressSteps.unshift({ type: 'Thinking', text: telemetry });
          }
          // Item 24: context trimming is visible — when the granted window
          // forced the oldest turns out of the prompt, say so.
          if (harness.context_note) {
            progressSteps.unshift({ type: 'Thinking', text: harness.context_note });
          }
          assistantMessage = {
            id: crypto.randomUUID(),
            role: 'assistant',
            content: stripInternalProtocolBlocks(harness.output),
            timestamp: Date.now(),
            cloudTextOnly: harness.route_reason === 'approved_cloud_text',
            cloudTools: (harness.route_reason === 'approved_cloud_tools' || harness.route_reason === 'approved_hybrid_tools') && harness.tool_calls > 0 ? harness.tool_calls : undefined,
            modelId: harness.model_id?.trim() || undefined,
            cloudUsage: reportedCloudUsage(harness.reported_cloud_usage ?? ('reported_cloud_tokens' in harness ? harness.reported_cloud_tokens : undefined)),
            steps: progressSteps.length > 0 ? progressSteps : undefined,
          };
        }
      } catch (harnessErr) {
        if (!isCurrent()) return;
        const harnessMsg = harnessErr instanceof Error ? harnessErr.message : String(harnessErr);
        // User stop (or this run being superseded by a newer message): the
        // harness surfaces Failure::Cancelled as "cancelled:<operation>: user|parent".
        // Never an error, and never the legacy fallback — that would RE-RUN
        // the work the user just stopped. Honest stopped bubble carrying the
        // tool activity recorded so far.
        // Native may retire an unclaimed ticket before this dispatched IPC
        // reaches claim. This receipt also covers expiry and scope errors, so
        // report the observed outcome without attributing it to Stop.
        if (run.dispatched && run.stopIntent && harnessMsg === 'Chat start ticket unavailable. No Harness request was started. No local fallback.') {
          persistTurn = false;
          assistantMessage = {
            id: crypto.randomUUID(), role: 'assistant', timestamp: Date.now(),
            content: '⏹ Stop requested. The Chat start ticket was unavailable; no Harness request was started. No automatic retry.',
            context: { ...turnContext, ephemeral: true },
          };
        } else if (/^cancelled:/.test(harnessMsg)) {
          persistTurn = false;
          const cause = /: user$/.test(harnessMsg)
            ? 'you stopped it'
            : 'a newer request superseded it';
          const progressSteps: AgentStep[] = run.progress
            .map(ev =>
            ev.phase === 'call'
              ? { type: 'ToolCall', tool: ev.tool, text: ev.detail, at: ev.at }
              : { type: 'ToolResult', tool: ev.tool, result: ev.detail, at: ev.at, kind: ev.kind, meta: ev.meta ?? null }
          );
          assistantMessage = {
            id: crypto.randomUUID(),
            role: 'assistant',
            content: run.dispatched
              ? `⏹ Stopped — ${cause}. Stopping does not confirm whether the provider or current action finished. Check receipts before retrying.`
              : '⏹ Stopped before sending. No Harness request was dispatched.',
            timestamp: Date.now(),
            context: { ...turnContext, cancelled: true },
            steps: progressSteps.length > 0 ? progressSteps : undefined,
          };
        } else if (skillTurn) {
          throw new Error(harnessErr instanceof ProviderBlockedError ? harnessMsg
            : 'Local Skills request stopped. Check Local mode and the unlocked Vault. No automatic retry.');
        } else if(tabTurn) {
          throw new Error('Shared page read stopped. No fallback. Check the page and grant again.');
        } else if (personalMode) {
          persistTurn = false;
          throw new Error(`Personal run stopped: ${harnessMsg}. No fallback or automatic retry. Review the task ledger before retrying.`);
        } else if (harnessErr instanceof ProviderBlockedError || /no local fallback|could not read inference policy/i.test(harnessMsg)) {
          // Typed terminal receipt, plus older native builds' policy errors.
          throw new Error(harnessMsg);
        } else {
          // The legacy read-only agent cannot execute the Harness's public
          // browser or clock tools. A failed turn must never be retried by a
          // weaker agent and misreported as a model refusal. Activity retains
          // any steps already completed by the original run.
          throw new Error(
            `Agent pipeline stopped: ${harnessMsg}. Check Activity for any steps already completed; this request was not retried through another agent.`
          );
        }
      }
      if (!isCurrent()) return;
      assistantMessage = {
        ...assistantMessage,
        context: assistantMessage.context ?? { ...turnContext },
        steps: reconciled ? undefined : [{ type: 'Thinking', text: activityContextNote }, ...(assistantMessage.steps ?? [])],
      };
      if (freshStart && persistTurn) {skillBoundaries.current.set(sendSession, userMessage.id);evidenceBoundary.current.delete(sendSession);}
      // Route the reply to the thread it belongs to: the run's own session.
      // If the user switched threads mid-run, the reply lands in that
      // thread's buffer — ready the moment they open it again — never in
      // the transcript they are currently reading.
      if (conversationIdRef.current === sendSession && !recallInFlight.current) {
        setMessages(prev => [...prev, assistantMessage]);
        pendingUserRef.current.delete(sendSession);
        onSessionChange?.(sendSession);
      } else {
        const buffered = unsavedRef.current.get(sendSession) ?? [];
        const pair = buffered.some(item => item.id === userMessage.id) ? [] : [userMessage];
        unsavedRef.current.set(sendSession, [...buffered, ...pair, assistantMessage]);
      }
      if (pendingReturn) {
        const { receipt, output } = pendingReturn;
        pendingReturn = null;
        await invoke('harness_ack_return', { receipt, conversationId: sendSession, text: output }).catch(() => {
          if (isCurrent() && conversationIdRef.current === sendSession) setSaveWarning('Delivery could not be confirmed. Check Activity before retrying this request.');
        });
      }
      // Persistent memory: the completed turn is written to the encrypted
      // vault as a MESSAGE record so the next session — on this or any
      // device that unlocks the same vault — recalls it. Non-fatal: a
      // locked vault degrades to session-only chat. The WRITE also
      // materializes the thread record (session id = thread id), so the
      // sidebar list refreshes.
      if(persistTurn && !saveToken && conversationIdRef.current===sendSession)setSaveWarning('This turn is visible here only. No original Vault session was available to save it.');
      if (persistTurn && saveToken) {
        await tauriApi.saveChatTurn(sendSession, saidText, assistantMessage.content, saveToken)
          .then(() => { if (isCurrent()) onThreadsDirty?.(); })
          .catch(()=>{if(isCurrent() && conversationIdRef.current===sendSession)setSaveWarning('The latest turn could not be saved. Keep this window open and check the Vault before leaving.');});
      }
      // STS out: with auto-speak on, the reply is voiced as it lands.
      if (!turnContext.ephemeral && voicePrefs.current.autoSpeak && sendSpeechEpoch === speechEpoch.current && conversationIdRef.current === sendSession) void speakMessage(assistantMessage);
    } catch (err) {
      if (!isCurrent()) return;
      const errorMsg = err instanceof Error ? err.message : String(err);
      // Failed-turn persistence (live-caught 2026-11-23): the throw paths
      // (pipeline errors, plan-gate rejections) never reached saveChatTurn,
      // so the request AND its honest failure vanished from the encrypted
      // thread the moment the user switched chats — the owner saw work
      // happen, then the thread was gone, and no session could recall why.
      // The failure IS part of the conversation record: the request plus
      // the run's closing error persist as the turn's honest ending
      // (persistTurn=false branches — cancelled, personal atomic saves —
      // keep their own semantics untouched).
      if(persistTurn && !saveToken && conversationIdRef.current===sendSession)setSaveWarning('This turn is visible here only. No original Vault session was available to save it.');
      // Native error categories only. An HTTP rejection may follow earlier
      // tool calls. Do not infer a refund, clear a hold, or retry another model.
      const hosted = cloudMode || policy?.mode === 'hybrid';
      const rateLimit = hosted && /bridge\.(structured|boundary):.*HTTP 429/.test(errorMsg);
      const providerFailure = hosted && /bridge\.(structured|boundary):/.test(errorMsg);
      const browserClosing = errorMsg.includes('pai.browser_tool: Browser is closing');
      const reason = providerFailure ? errorMsg
        .replace(/^.*?bridge\.(?:structured|boundary):\s*(?:Stage withheld:\s*)?/, '')
        .split(/ Check (?:grants, attempt|Activity for any steps)/)[0].trim().replace(/\.+$/, '') : '';
      const verifiedFile = errorMsg.includes('A saved presentation was verified')
        ? errorMsg.slice(errorMsg.indexOf('A saved presentation was verified')).trim()
        : '';
      const failureText = rateLimit
        ? 'The cloud provider returned HTTP 429. Its rate limit or quota stopped this request. Check provider usage and any earlier steps in Activity before trying again. UnoOne did not retry. You can still ask about saved chat history.'
        : browserClosing
        ? 'The browser was still closing. Check Activity for completed steps. Reopen the browser when it finishes closing. No automatic retry.'
        : providerFailure && reason && !fileTurn
        ? 'Cloud step stopped. ' + reason + '. Check Activity and provider usage before retrying. No automatic retry.'
        : fileTurn
        ? `File turn stopped: ${errorMsg}. Check receipts and destination; no automatic retry.`
        : cloudMode
          ? (/nothing (?:was )?sent/i.test(errorMsg) ? `Cloud turn stopped: ${errorMsg}` : `Cloud turn stopped: ${errorMsg.replace(/[.]+$/, "")}. Check Activity and provider usage before retrying.`)
          : `⚠️ The run stopped with an error: ${errorMsg}\n\nThis outcome is recorded honestly here, not as proof of completion. The result of any actions already started is unknown. Check Activity and receipts before deciding whether to retry.`;
      {
        // Retain the same redacted, session-bound live activity after a
        // failure. A call with no result stays a call. Never store its inputs.
        const steps: AgentStep[] = run.progress.map(ev => ev.phase === 'call'
          ? {type: 'ToolCall', tool: ev.tool, at: ev.at}
          : ev.phase === 'result'
            ? {type: 'ToolResult', tool: ev.tool, result: ev.detail, at: ev.at}
            : {type: 'Thinking', text: ev.detail});
        if (rateLimit) steps.push({type: 'Thinking', text: 'Provider limit or quota (HTTP 429). Usage has not been confirmed.'});
        const failed: ChatMessage = { id: crypto.randomUUID(), role: 'assistant', content: verifiedFile && !failureText.includes(verifiedFile) ? `${failureText}\n\n${verifiedFile}` : failureText, timestamp: Date.now(),
          steps: steps.length ? steps : undefined, context: { ...turnContext, ephemeral: true } };
        const prior = failedTurns.current.get(sendSession) ?? [];
        failedTurns.current.delete(sendSession);
        failedTurns.current.set(sendSession, [...prior.slice(-14), userMessage, failed]);
        if (failedTurns.current.size > 32) {
          const oldest = failedTurns.current.keys().next().value;
          if (oldest !== undefined) {
            failedTurns.current.delete(oldest);
            failedSaveWarnings.current.delete(oldest);
          }
        }
        if (!persistTurn || !saveToken) failedSaveWarnings.current.add(sendSession);
        if (conversationIdRef.current === sendSession && !recallInFlight.current) setMessages(prev => [...prev, failed]);
      }
      if (persistTurn && saveToken) {
        await tauriApi.saveChatTurn(sendSession, saidText, failureText, saveToken)
          .then(() => {
            if (!isCurrent()) return;
            const list = failedTurns.current.get(sendSession);
            if (list) failedTurns.current.set(sendSession, list.map(item => item.context?.pair_id === turnContext.pair_id && item.role === 'assistant'
              ? {...item, context:{...item.context!, ephemeral:false}} : item));
            // A successful save makes this same visible failure eligible for
            // context, not only the cached copy used after reopening.
            if (conversationIdRef.current === sendSession) setMessages(previous => previous.map(item =>
              item.context?.pair_id === turnContext.pair_id && item.role === 'assistant'
                ? {...item, context:{...item.context!, ephemeral:false}} : item));
            onThreadsDirty?.();
          })
          .catch(()=>{
            if (!isCurrent()) return;
            if (failedTurns.current.has(sendSession)) failedSaveWarnings.current.add(sendSession);
            if(conversationIdRef.current===sendSession)setSaveWarning('The failed turn could not be saved. Check the Vault before leaving.');
          });
      }
      if (fileHint && conversationIdRef.current===sendSession && errorMsg.includes('The default filename is already taken or inaccessible.')) {
        setInput(previous=>previous || saidText);
      }
      if (rateLimit || providerFailure || browserClosing) {
        // The failure bubble already explains the next step. Do not also
        // display the native pipeline wrapper under the composer.
      } else if (providerTurn) {
        if (conversationIdRef.current === sendSession && runs.current.get(sendSession) === run) {
          setServerError(errorMsg);
        }
      }
      else if (conversationIdRef.current !== sendSession || runs.current.get(sendSession) !== run) {
        // The completed turn already routes persistence to its own thread.
      }
      else if (errorMsg.includes('Failed to connect') || errorMsg.includes('ECONNREFUSED') || errorMsg.includes('llama-server')) {
        // Don't tell the user a fixed diagnosis. Query the backend's real
        // model state first: NOT_LOADED means the server truly stopped (lock
        // teardown / unload / crash) — say what exists and where to reload.
        // LOADED/LOADING means the server is still there and the failure is
        // elsewhere — surface the underlying error instead of blaming the
        // model manager.
        const status = await tauriApi.getModelStatus().catch(() => null);
        if (!isCurrent() || conversationIdRef.current !== sendSession || runs.current.get(sendSession) !== run) return;
        if (status === null || status === 'LOADED' || status === 'LOADING') {
          setServerError(`Model request failed while the model reports "${status ?? 'unknown'}": ${errorMsg}`);
        } else {
          setServerError(`The model server closed (${status}). Open Data → Model to load a model.`);
        }
      } else {
        setServerError(errorMsg);
      }
    } finally {
      if (runs.current.get(sendSession) === run) {
        runs.current.delete(sendSession);
        pendingUserRef.current.delete(sendSession);
        if (isCurrent()) refreshRunLifecycle(n => n + 1);
      }
      if (!isCurrent()) return;
      bumpAgentActivity(-1, sendSession);
      // The list may need a refresh even when the turn was not persisted by
      // THIS lane (the personal-agent lane saves atomically inside the
      // harness) — App debounces the refetch.
      onThreadsDirty?.();

    }
    } finally {
      sendAdmissions.current.delete(sendSession);
      if (isCurrent()) refreshRuns(n => n + 1);
    }
  };

  // Native Stop currently targets a conversation. Do not let this composer
  // reuse that conversation while its previous stop IPC is still in flight.
  const handleStop = () => {
    const session = conversationIdRef.current;
    const run = runs.current.get(session);
    if (!run || run.stopping || pendingStops.current.has(session)) return;
    run.stopping = true;
    run.stopIntent = true;
    refreshRuns(n => n + 1);
    // Detach the run from pending preparation; Promise.race keeps rejection
    // handlers on abandoned IPC promises, and the dispatch fence stays shut.
    if (!run.dispatched) { run.cancelPreparation(); return; }
    if (!run.ticket) return;
    pendingStops.current.add(session);
    const unconfirmed = () => {
      if (!run.isCurrent() || runs.current.get(session) !== run) return;
      run.stopping = false;
      if (conversationIdRef.current === session) setServerError('No active native run acknowledged this stop request. Check activity before trying again.');
    };
    void tauriApi.harnessStopRun(session, run.ticket).then(stopped => {
      if (!stopped) unconfirmed();
    }, unconfirmed).finally(() => {
      pendingStops.current.delete(session);
      if (run.isCurrent()) refreshRuns(n => n + 1);
    });
  };

  const handleKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault();
      handleSend();
    }
  };

  const toggleSteps = (msgId: string) => {
    setExpandedSteps(prev => {
      const next = new Set(prev);
      if (next.has(msgId)) next.delete(msgId);
      else next.add(msgId);
      return next;
    });
  };

  const formatTime = (ts: number) =>
    new Date(ts).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });

  /** Brief summary of tool-use steps (like Gemini's "Used: search" pill) */
  const stepSummary = (steps: AgentStep[]): string | null => {
    const toolNames = steps
      .filter(s => s.type === 'ToolCall' && s.tool)
      .map(s => s.tool!);
    if (toolNames.length === 0) return null;
    return `Used: ${toolNames.join(', ')}`;
  };

  /** The live-preview affordance rendered next to a web.preview result:
   * focus (or re-open) the preview window, or end the session. */
  const renderPreviewAffordance = () => (
    <span style={{ marginLeft: '8px', display: 'inline-flex', gap: '6px' }}>
      <button
        type="button"
        onClick={() => { void tauriApi.previewFocus(); }}
        style={{
          padding: '1px 10px',
          fontSize: '12px',
          borderRadius: '6px',
          border: '1px solid var(--accent, #4ade80)',
          background: 'transparent',
          color: 'var(--accent, #4ade80)',
          cursor: 'pointer',
        }}
      >
        ◱ Preview
      </button>
      <button
        type="button"
        onClick={() => { void tauriApi.previewStop(); }}
        style={{
          padding: '1px 10px',
          fontSize: '12px',
          borderRadius: '6px',
          border: '1px solid var(--border, #333)',
          background: 'transparent',
          color: 'var(--text-secondary, #888)',
          cursor: 'pointer',
        }}
      >
        Stop preview
      </button>
    </span>
  );

  const renderExpandedSteps = (steps: AgentStep[]) => (
    <div style={{
      marginTop: '8px',
      padding: '8px 12px',
      background: 'var(--bg-tertiary, #1a1a2e)',
      borderRadius: '8px',
      fontSize: '12px',
      lineHeight: '1.5',
    }}>
      {steps.map((step, i) => {
        switch (step.type) {
          case 'ToolCall':
            return (
              <div key={i} style={{ color: 'var(--info, #60a5fa)', padding: '2px 0' }}>
                <strong>→ {step.tool}</strong>
                {step.at && (
                  <span style={{ color: 'var(--text-muted, #666)', marginLeft: '6px', fontFamily: 'ui-monospace, SFMono-Regular, Menlo, monospace', fontSize: '11px' }}>
                    {step.at}
                  </span>
                )}
                {step.args && Object.keys(step.args).length > 0 && (
                  <span style={{ color: 'var(--text-secondary, #888)', marginLeft: '6px' }}>
                    {JSON.stringify(step.args).slice(0, 100)}
                  </span>
                )}
              </div>
            );
          case 'ToolResult':
            return (
              <div key={i} style={{ color: 'var(--text-secondary, #888)', padding: '2px 0' }}>
                <strong>↳ {step.tool} returned</strong>
                {step.at && (
                  <span style={{ color: 'var(--text-muted, #666)', marginLeft: '6px', fontFamily: 'ui-monospace, SFMono-Regular, Menlo, monospace', fontSize: '11px' }}>
                    {step.at}
                  </span>
                )}
                <span style={{ color: 'var(--text-secondary, #888)', marginLeft: '6px' }}>
                  {step.result?.slice(0, 120)}{step.result && step.result.length > 120 ? '…' : ''}
                </span>
                {step.kind === 'web-preview' && renderPreviewAffordance()}
                {step.kind === 'spawn' && step.meta?.child_id && (
                  <span style={{
                    display: 'inline-flex', alignItems: 'center', gap: '6px', flexWrap: 'wrap',
                    marginLeft: '14px', marginTop: '2px', padding: '3px 8px',
                    border: '1px solid var(--border-color, #333)', borderRadius: '10px',
                    fontSize: '11px', color: 'var(--text-secondary, #aaa)',
                  }}>
                    <span>⚡ agent.spawn</span>
                    <span style={{ fontFamily: 'ui-monospace, SFMono-Regular, Menlo, monospace', color: 'var(--text-muted, #777)' }}>
                      {step.meta.child_id}
                    </span>
                    <span>{step.meta.task ? step.meta.task.slice(0, 60) : ''}{step.meta.task && step.meta.task.length > 60 ? '…' : ''}</span>
                    <span style={{ textTransform: 'capitalize' }}>{step.meta.mode || 'general'}</span>
                    <span>depth {step.meta.depth || '1'}</span>
                    {step.meta.tools && <span style={{ color: 'var(--text-muted, #777)' }}>tools: {step.meta.tools}</span>}
                    <span style={{
                      padding: '1px 7px', borderRadius: '999px', fontSize: '10px',
                      background: step.meta.status === 'completed' ? 'rgba(74, 222, 128, 0.14)' : step.meta.status === 'failed' ? 'rgba(248, 113, 113, 0.14)' : 'rgba(136, 136, 136, 0.16)',
                      color: step.meta.status === 'completed' ? '#4ade80' : step.meta.status === 'failed' ? '#f87171' : 'var(--text-secondary, #999)',
                    }}>
                      {step.meta.status || 'unknown'}
                    </span>
                    {step.meta.verified && step.meta.verified !== 'n/a' && step.meta.child_id && (
                      <span data-testid="spawn-verified" style={{
                        padding: '1px 7px', borderRadius: '999px', fontSize: '10px',
                        background: step.meta.verified === 'true' ? 'rgba(74, 222, 128, 0.14)' : 'rgba(248, 113, 113, 0.14)',
                        color: step.meta.verified === 'true' ? '#4ade80' : '#f87171',
                      }}>
                        {step.meta.verified === 'true' ? '✓ verified' : '✗ refuted'}
                      </span>
                    )}
                    {step.meta.verified === 'n/a' && step.meta.child_id && (
                      <span style={{ color: 'var(--text-muted, #777)', fontSize: '10px' }}>unverified</span>
                    )}
                  </span>
                )}
              </div>
            );
          case 'InvalidToolCall':
            return (
              <div key={i} style={{ color: 'var(--warning, #fbbf24)', padding: '2px 0' }}>
                <strong>⚠ Invalid call: {step.tool}</strong> — {step.reason}
              </div>
            );
          case 'SafetyBlock':
            return (
              <div key={i} style={{ color: 'var(--danger, #f87171)', padding: '2px 0' }}>
                <strong>🛡 Blocked: {step.tool}</strong> — {step.reason}
              </div>
            );
          case 'Thinking':
            return (
              <div key={i} style={{ color: 'var(--text-secondary, #888)', fontStyle: 'italic', padding: '2px 0' }}>
                💭 {step.text?.slice(0, 200)}{step.text && step.text.length > 200 ? '…' : ''}
              </div>
            );
          default:
            return null;
        }
      })}
    </div>
  );

  return (
    <div className="chat-view">
      <div
        className="chat-messages"
        onScroll={e => {
          const el = e.currentTarget;
          // Distance from the bottom decides the follow lock: any real
          // distance means the user scrolled up deliberately. Programmatic
          // scrollIntoView lands at distance 0 and keeps the lock on.
          const fromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
          autoFollowRef.current = fromBottom < 48;
        }}
      >
        {messages.length === 0 && (
          <section className="empty-state chat-welcome">
            <UnoEye size={52} mood="idle" trackMouse={false} />
            <h2>What can UnoOne help with?</h2>
            <p>Ask a question, attach a file or dictate a message.</p>
            {modelStatus === 'loaded' && (
              <div className="chat-prompts">
                {['Help me plan my day', 'Draft a reply', 'Explain a topic'].map((label,i) => (
                  <button key={label} onClick={() => {
                    setInput(prev => prev || `${label}: `);
                    composerRef.current?.focus();
                  }} disabled={!!input}><svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round"><path d={['M5 5h14v15H5zM8 3v4m8-4v4M5 10h14m-10 5 2 2 4-4','M9 5H4v15h15v-5M10 14l1-4L19 2l3 3-8 8z','M12 6Q7 3 2 5v14q5-2 10 1 5-3 10-1V5q-5-2-10 1v14'][i]} /></svg>{label}</button>
                ))}
              </div>
            )}
          </section>
        )}

        {restoreBannerCount > 0 && (
          <div style={{ padding: '8px 16px', fontSize: '12px', color: 'var(--text-secondary, #888)', textAlign: 'center' }}>
            ↺ Restored {restoreBannerCount} turn{restoreBannerCount === 1 ? '' : 's'} from your vault for display. {cloudMode ? 'Cloud uses the current message by default. A follow-up can ask you to review one previous exchange.' : 'Named tasks pick their matching history; on other asks a short recent slice can also ride along — the per-turn context banner states the exact count included.'}
          </div>
        )}
        {contextNote && (
          <div role="status" style={{ padding: '8px 16px', paddingLeft: 56, fontSize: '12px', color: 'var(--text-secondary, #888)' }}>
            {contextNote}
          </div>
        )}
        {messages.map(msg => (
          <div key={msg.id} className={`chat-message ${msg.role}`}>
            <div className="chat-avatar">
              {msg.role === 'user' ? 'You' : 'Uno'}
            </div>
            <div className="chat-bubble">
              {msg.role === 'assistant' ? (
                <RichAssistantText text={msg.content} />
              ) : (
                <div style={{ whiteSpace: 'pre-wrap', lineHeight: '1.6' }}>{msg.content}</div>
              )}

              {msg.role === 'assistant' && msg.steps && <StoredSmartVmRunCard steps={msg.steps} />}

              {msg.cloudTextOnly && <div role="status">Cloud response only · no local tools ran.</div>}
              {msg.cloudTools !== undefined && <div role="status">Cloud · Harness executed {msg.cloudTools} tool call(s) on this device.</div>}

              <footer className="chat-actions">
                {msg.role === 'assistant' && msg.modelId && (
                  <span aria-label="Model used" title="Model reported for this live Harness turn"
                    style={{ fontSize: 11, color: 'var(--text-secondary, #888)' }}>
                    Model · {msg.modelId}{msg.cloudUsage && ` · ${msg.cloudUsage}`}
                  </span>
                )}
                {msg.role === 'assistant' && (
                  <button onClick={() => speakingMessageId === msg.id ? stopSpeech() : void speakMessage(msg)}
                    disabled={isRecording || micStarting || micFinishing}
                    title="Speak this reply offline">
                    <svg aria-hidden="true" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
                      <path d="M3 9h4l6-5v16l-6-5H3zM16 8q4 4 0 8M19 5q7 7 0 14" />
                    </svg>
                    {speakingMessageId === msg.id ? 'Stop voice' : 'Speak'}
                  </button>
                )}
                {!!msg.steps?.length && (
                  <button onClick={() => toggleSteps(msg.id)} aria-expanded={expandedSteps.has(msg.id)}>
                    <span>{stepSummary(msg.steps) || 'Activity'}</span>
                    <span aria-hidden="true">{expandedSteps.has(msg.id) ? '▴' : '▾'}</span>
                  </button>
                )}
                <time>{formatTime(msg.timestamp)}</time>
              </footer>
              {speakingMessageId === msg.id && audioUrl && (
                <audio controls src={audioUrl} ref={audioRef} aria-label="Spoken reply playback"
                  onPlay={() => setSpeechError('')}
                  onError={() => { stopSpeech(); setSpeechError('Unable to play the generated audio. Try Speak again.'); }} />
              )}
              {msg.steps && expandedSteps.has(msg.id) && renderExpandedSteps(msg.steps)}
            </div>
          </div>
        ))}

        {visibleGenerating && (
          <div className="chat-message assistant">
            <div className="chat-avatar">Uno</div>
            <div className="chat-bubble" style={{ minWidth: '200px' }}>
              <div style={{ display: 'flex', alignItems: 'center', gap: '8px', marginBottom: streamedAnswer ? '6px' : 0 }}>
                <span className="spinner" />
                <span style={{ fontSize: '13px', color: 'var(--text-secondary, #888)' }}>
                  {stopRequested ? 'Stop requested — awaiting confirmation' : activityStatus}
                </span>
                <span style={{ marginLeft: 'auto', fontSize: '11px', color: 'var(--text-muted, #666)', fontVariantNumeric: 'tabular-nums' }}>
                  {elapsedLabel}
                </span>
              </div>
              {draft && (
                <div data-testid="chat-plan-progress" style={{
                  marginTop: 8, padding: '8px 10px', borderLeft: '2px solid var(--accent)',
                  background: 'var(--bg-secondary)', fontSize: 13, lineHeight: 1.5,
                }}>
                  <div style={{ fontVariantNumeric: 'tabular-nums' }}>
                    {draft.kind === 'plan' ? 'Plan draft' : 'Action draft'} · {draft.characters.toLocaleString()} characters received
                  </div>
                  {draft.actions.length > 0 && <div>Proposed · {draft.actions.join(' → ')}</div>}
                  <div style={{ color: 'var(--text-secondary)' }}>Waiting for validation before running this draft.</div>
                </div>
              )}
              {latestSmartVmEvent && <SmartVmRunCard {...latestSmartVmEvent} />}
              {visibleProgress.length > 0 && (
                <details
                  className="chat-inline-activity"
                  data-testid="chat-inline-activity"
                  open={activityOpen || undefined}
                  onToggle={event => setActivityOpen((event.target as HTMLDetailsElement).open)}
                >
                  <summary>
                    <span className="chat-inline-activity-label">Live Work</span>
                    <span className="chat-inline-activity-count">
                      {activityResults}/{activityCalls} steps · {elapsedLabel}
                    </span>
                  </summary>
                  <div className="chat-inline-activity-body" aria-live="polite">
                    {spawnGroup.cards.map(card => <AgentSpawnCardView key={card.childId} card={card} />)}
                    {activityRows.slice(-8).map((event, index) => (
                      <div className="chat-inline-activity-event" key={`${event.run_id ?? 'run'}-${event.at}-${index}`}>
                        <span className={`chat-inline-activity-mark ${event.phase === 'call' ? 'is-active' : 'is-returned'}`} aria-hidden="true">
                          {event.phase === 'call' ? '→' : '↳'}
                        </span>
                        {event.at && <time>{event.at}</time>}
                        <span className="chat-inline-activity-tool">{event.tool}</span>
                        <span className="chat-inline-activity-detail">{event.detail || event.tool}</span>
                        {event.phase === 'result' && event.kind === 'web-preview' && renderPreviewAffordance()}
                        {event.code_preview && (
                          <details className="chat-inline-activity-preview">
                            <summary>View code preview</summary>
                            <pre>{event.code_preview}</pre>
                          </details>
                        )}
                      </div>
                    ))}
                    <div className="chat-inline-activity-footer">
                      <span>{activityResults} results received · {Math.max(0, activityCalls - activityResults)} awaiting</span>
                    </div>
                  </div>
                </details>
              )}
              {streamedAnswer && (
                <div style={{ fontSize: '13px', lineHeight: '1.5', whiteSpace: 'pre-wrap', wordBreak: 'break-word', color: 'var(--text-primary, #eee)' }}>
                  {streamedAnswer}
                </div>
              )}
            </div>
          </div>
        )}
        <div ref={messagesEndRef} />
      </div>

      {saveWarning && <div role="alert">{saveWarning} <button onClick={()=>setSaveWarning('')}>Dismiss</button></div>}
      {serverError && (
        <div style={{
          padding: '8px 16px',
          background: 'rgba(239,68,68,0.08)',
          borderTop: '1px solid rgba(239,68,68,0.2)',
          fontSize: '13px',
          color: 'var(--danger, #f87171)',
        }}>
          {serverError}
        </div>
      )}

      {/* Pinned stop control: OUTSIDE the scrollable messages list, so the
          Stop button stays reachable no matter where the user has scrolled
          while a run is generating (live-reported 2026-10-04 the in-bubble
          Stop was effectively unreachable mid-stream). The in-bubble control
          below remains as a secondary affordance. */}
      {visibleAdmission && !visibleGenerating && <div role="status">Preparing message…</div>}
      {visibleGenerating && (
        <div style={{
          display: 'flex',
          alignItems: 'center',
          gap: '8px',
          padding: '6px 16px',
          borderTop: '1px solid var(--border, #333)',
          background: 'var(--surface-secondary, #1a1a1a)',
          fontSize: '12px',
          color: 'var(--text-secondary, #888)',
        }}>
          <span className="spinner" style={{ flexShrink: 0 }} />
          <span>
            {stopRequested
              ? 'Stop requested — awaiting confirmation'
              : streamedAnswer
                ? 'Answering… (scroll freely — Stop is pinned here)'
                : 'Working…'}
          </span>
          <button
            type="button"
            onClick={handleStop}
            disabled={stopRequested}
            style={{
              marginLeft: 'auto',
              padding: '2px 12px',
              fontSize: '12px',
              borderRadius: '6px',
              border: '1px solid var(--border, #333)',
              background: 'transparent',
              color: 'var(--text-primary, #eee)',
              cursor: stopRequested ? 'default' : 'pointer',
            }}
          >
            ■ Stop
          </button>
        </div>
      )}

      {noted && noted.length > 0 && (
        <div data-testid="assistant-noted-chip" role="status" style={{
          display: 'flex', alignItems: 'center', gap: '8px', margin: '0 0 6px 0',
          padding: '6px 10px', fontSize: '12px', borderRadius: '8px',
          border: '1px solid var(--border, #333)',
          background: 'var(--bg-raised, rgba(255,255,255,0.04))',
          color: 'var(--text-secondary, #aaa)',
        }}>
          <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
            Noted: {noted.map(n => n.title).join(' · ')}
          </span>
          <button
            data-testid="assistant-noted-undo"
            onClick={undoNoted}
            style={{ flexShrink: 0, padding: '2px 10px', fontSize: '12px', borderRadius: '6px', border: '1px solid var(--border, #333)', background: 'transparent', color: 'var(--text-primary, #eee)', cursor: 'pointer' }}
            title="Remove the item(s) the sweep just saved"
          >Undo</button>
        </div>
      )}

      <div className="chat-input-area">
        {(readable.length>0 || sharedTabs.length>0)&&<section aria-label="Read browser tabs" className="tab-share-strip">
          <strong>Ask about tabs</strong>
          {sharedTabs.length>0&&<small>For exact, case-sensitive counts across selected tabs, type <code>Find: delivery date</code>. Only observed text is searched.</small>}
          {readable.map(pin=><label key={`${pin.tab}-${pin.grant}`}><input type="checkbox" checked={sharedTabs.some(p=>p.grant===pin.grant&&pin.tab===p.tab)} disabled={!fullAccess||visibleGenerating||personalMode} onChange={e=>setSharedTabs(old=>e.target.checked?[...old.filter(x=>x.tab!==pin.tab),pin]:old.filter(x=>x.tab!==pin.tab))}/> {tabNames[pin.tab]}</label>)}
          {sharedTabs.length>0&&<button type="button" onClick={()=>setSharedTabs([])}>Clear selection</button>}
          <small>{expiredTabs?'Page changed. Clear and grant again.':'Select pages for your next question. Read-only, local model only. No actions or automatic saving.'}</small>
        </section>}
        <div className="chat-composer-toolbar">
          <details
            ref={controlsRef}
            className="chat-controls-panel"
            data-testid="chat-controls"
            onKeyDown={event => {
              if (event.key !== 'Escape' || !event.currentTarget.open ||
                  (event.target instanceof Element && event.target.closest('dialog[open]'))) return;
              event.preventDefault();
              collapseControls();
              event.currentTarget.querySelector('summary')?.focus();
            }}
            onBlur={event => {
              if (event.relatedTarget instanceof Node && !event.currentTarget.contains(event.relatedTarget)) {
                collapseControls();
              }
            }}
          >
            <summary data-testid="chat-controls-summary">Tools &amp; voice</summary>
          <div className="chat-controls-body">
        <PersonalChatControls busy={visibleGenerating} onDraft={setPersonalDraft} />
        {personalMode && <small>Drafts stay private. For one public lookup, leave the draft and send “Search the web for …” with only the public topic. Recognized public questions go to Google automatically.</small>}
        <div className="chat-tool-options" style={{
          marginBottom: '8px',
          fontSize: '12px',
          color: 'var(--text-secondary, #888)',
        }}>
          <label style={{ display: 'flex', alignItems: 'center', gap: '6px', cursor: 'pointer', userSelect: 'none' }}>
            <input
              type="checkbox"
              aria-label="Manual agent tools"
              checked={fullAccess}
              onChange={e => toggleFullAccess(e.target.checked)}
              disabled={visibleGenerating || personalMode}
            />
            <span>
              Agent tools — use approved files and browser. Commands need Settings permission.
              <span style={{ color: 'var(--text-muted, #666)' }}>
                {' '}(workspace: {workspaceRoot} · activity logged, limits apply)
              </span>
            </span>
          </label>
          <label style={{ display: 'flex', alignItems: 'center', gap: '6px', cursor: 'pointer', userSelect: 'none' }}>
            <input
              type="checkbox"
              checked={autoSpeak}
              onChange={e => {
                if (!e.target.checked) stopSpeech();
                setAutoSpeak(e.target.checked);
                try { localStorage.setItem('unoone.autoSpeak', e.target.checked ? 'on' : 'off'); } catch { /* session-only */ }
              }}
            />
            <span>Speak replies aloud (offline TTS)</span>
          </label>
          <label style={{ display: 'flex', alignItems: 'center', gap: '6px', userSelect: 'none' }}>
            <span>Voice language</span>
            <select
              value={speechLang}
              onChange={e => {
                stopSpeech();
                setSpeechLang(e.target.value);
                try { localStorage.setItem('unoone.speechLang', e.target.value); } catch { /* session-only */ }
              }}
              style={{ fontSize: '12px' }}
            >
              <option value="en">English</option>
              <option value="hi">हिन्दी</option>
              <option value="hinglish">Hinglish</option>
              <option value="as">অসমীয়া</option>
              <option value="bn">বাংলা</option>
              <option value="gu">ગુજરાતી</option>
              <option value="kn">ಕನ್ನಡ</option>
              <option value="ml">മലയാളം</option>
              <option value="mr">मराठी</option>
              <option value="ne">नेपाली</option>
              <option value="or">ଓଡ଼ିଆ</option>
              <option value="pa">ਪੰਜਾਬੀ</option>
              <option value="sa">संस्कृतम्</option>
              <option value="ta">தமிழ்</option>
              <option value="te">తెలుగు</option>
              <option value="ur">اردو</option>
            </select>
          </label>
        </div>
        <details style={{ fontSize: '12px', marginBottom: '8px', color: 'var(--text-secondary)' }}>
          <summary>Optional local helpers · preview</summary>
          <div style={{display:'grid',gap:'8px',padding:'10px 0'}}>
            <label><input type="checkbox" checked={valueAssist} disabled={!fullAccess || personalMode || visibleGenerating} onChange={e=>setValueAssist(e.target.checked)}/> Calculate and extract exact values locally</label>
            <label><input type="checkbox" checked={fieldAssist} disabled={!fullAccess || personalMode || visibleGenerating} onChange={e=>setFieldAssist(e.target.checked)}/> Match labeled fields on the primary browser page</label>
            <span>For plain requests with agent tools on. Off when you leave Chat. No extra permissions. Field edits can trigger site behavior. This helper never submits a form.</span>
          </div>
        </details>
        <details style={{ fontSize:'12px', marginBottom:'8px', color:'var(--text-secondary)' }}>
          <summary>How file access and isolated Coding Tasks work</summary>
          <p>{TRUSTED_HOST_DISCLOSURE}</p>
          <p>{CODING_ISOLATION_DISCLOSURE}</p>
        </details>

        {active && fullAccess && !personalMode && !anyGenerating && !pendingApproval && (
          <DraftReviewControl key={visibleSession} conversationId={visibleSession}
            current={() => conversationIdRef.current === visibleSession && runs.current.size === 0} />
        )}
          </div>
        </details>
        <button
          type="button"
          className="agent-tools-quick-toggle"
          aria-label={fullAccess ? 'Turn agent tools off' : 'Turn agent tools on'}
          aria-pressed={fullAccess}
          disabled={visibleGenerating || personalMode}
          title="Use approved browser and desktop tools. New folders still ask for access in Chat."
          onClick={() => toggleFullAccess(!fullAccess)}
        >
          {fullAccess ? 'Agent tools on' : 'Use my computer'}
        </button>
        <div className="chat-state" aria-live="polite">
          <span data-state={cloudMode ? (cloudText ? 'cloud' : 'cloud-blocked') : modelStatus}>
            {historyOnly ? 'Saved memory · read on this device only' : cloudText ? 'Cloud · selected provider checked at send time' : cloudBlocked ? (cloudRequestShape ? 'Cloud unavailable · check Providers' : 'For device, browser, or local work, choose Hybrid') : hybridReason || (modelStatus === 'loaded' ? 'Local runtime ready' : modelStatus === 'unknown' ? 'Checking model…' : modelStatus === 'loading' ? 'Model startup in progress…' : 'Model unavailable')}
          </span>
          {cloudMode && <small data-testid="cloud-send-guidance">Provider requests can use standing approvals. Review what tools may share before enabling them.</small>}
          {showBridge && <button type="button" className="resident-label" onClick={onOpenProviders}
            disabled={anyGenerating} title="Choose Local, Cloud or Hybrid and connect your API key. The selected Cloud provider is checked at send time. Device, browser, or local work needs Hybrid.">
            {checkingRoute ? 'Providers · checking route…' : bridgeChip(policy, residentName, modelStatus === 'loaded', fullAccess && !personalMode)} ›
          </button>}
          {modelStatus === 'loaded' && onOpenModels && !showBridge && <button className="resident-label" onClick={onOpenModels} title="Manage models. This is the local server, not the route of every reply.">
            {residentName ? `Local model · ${residentName}` : 'Manage models'} <span aria-hidden="true">›</span>
          </button>}
          {!cloudMode && (modelStatus === 'not_loaded' || modelStatus === 'error') && (onOpenModels
            ? <button onClick={onOpenModels}>Open Model Manager →</button>
            : <span>Open Data → Model to check setup.</span>)}
          {micStarting ? 'Starting microphone…' : micCancelling ? 'Cancelling recording…' : micFinishing ? 'Transcribing…' : isRecording ? 'Recording · stop to transcribe' : null}
          {speakingMessageId && <>
            {audioUrl ? 'Voice player ready' : 'Preparing speech…'}
            <button onClick={stopSpeech}>Stop voice</button>
          </>}
        </div>

        </div>
        {(micError || speechError || attachError) && (
          <div role="alert" style={{
            padding: '6px 12px',
            marginBottom: '8px',
            background: 'rgba(239,68,68,0.08)',
            borderRadius: '8px',
            fontSize: '12px',
            color: 'var(--danger, #f87171)',
          }}>
            {micError && <div>{micError}</div>}
            {speechError && <div>Voice: {speechError}</div>}
            {attachError && <div>{attachError}</div>}
          </div>
        )}
        {pendingImages.length > 0 && (
          <div style={{ display: 'flex', gap: '8px', marginBottom: '8px', flexWrap: 'wrap' }}>
            {pendingImages.map((dataUrl, i) => (
              <div key={i} style={{ position: 'relative' }}>
                <img
                  src={dataUrl}
                  alt={`attachment ${i + 1}`}
                  style={{
                    width: '64px',
                    height: '64px',
                    objectFit: 'cover',
                    borderRadius: '6px',
                    border: '1px solid var(--border-color, #333)',
                  }}
                />
                <button
                  onClick={() => removePendingImage(i)}
                  title="Remove image"
                  style={{
                    position: 'absolute',
                    top: '-6px',
                    right: '-6px',
                    width: '18px',
                    height: '18px',
                    borderRadius: '50%',
                    border: 'none',
                    background: 'var(--danger, #f87171)',
                    color: '#fff',
                    fontSize: '11px',
                    lineHeight: 1,
                    cursor: 'pointer',
                    padding: 0,
                  }}
                >
                  ×
                </button>
              </div>
            ))}
          </div>
        )}
        {pendingFiles.length > 0 && (
          <div style={{ display: 'flex', gap: '8px', marginBottom: '8px', flexWrap: 'wrap' }}>
            {pendingFiles.map((file, i) => (
              <div key={`${file.name}-${i}`} style={{
                display: 'flex', alignItems: 'center', gap: '6px',
                padding: '4px 10px', borderRadius: '8px',
                border: '1px solid var(--border-color, #333)',
                fontSize: '12px', color: 'var(--text-secondary, #888)',
                maxWidth: '280px',
              }}>
                <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                  📄 {file.name}{file.truncated ? ' (truncated)' : ''}
                </span>
                <button
                  onClick={() => removePendingFile(i)}
                  title="Remove attachment"
                  style={{ background: 'none', border: 'none', color: 'var(--danger, #f87171)', cursor: 'pointer', padding: 0, fontSize: '13px' }}
                >
                  ×
                </button>
              </div>
            ))}
          </div>
        )}
        {pendingApproval && (
          <PlanApprovalCard
            payload={pendingApproval}
            deciding={decidingApproval}
            error={approvalError}
            onDecide={decidePlanApproval}
          />
        )}
        {fileHint && <div key={visibleSession}>
          {desktopFile ? 'Desktop save · grant access if needed, then review the exact file.' : 'New file · review before saving.'}
        </div>}
        <div className="chat-input-row">
          <input
            ref={fileInputRef}
            type="file"
            accept="image/png,image/jpeg,image/webp,image/gif,.pdf,.docx,.xlsx,.pptx,.txt,.md,.markdown,.csv,.tsv,.json,.log,.xml,.yaml,.yml,.toml,.ini,.html,.htm,.css,.js,.jsx,.ts,.tsx,.py,.rs,.go,.java,.kt,.c,.h,.cpp,.hpp,.cs,.sh,.ps1,.bat,.sql"
            multiple
            style={{ display: 'none' }}
            onChange={e => handleAttachImages(e.target.files)}
          />
          <button
            className="btn"
            onClick={() => fileInputRef.current?.click()}
            disabled={visibleGenerating || modelStatus === 'not_loaded' || (pendingImages.length >= 4 && pendingFiles.length >= 4)}
            aria-label="Attach files"
            title="Attach images, PDF/DOCX/XLSX/PPTX or text/code files (up to 4 each) — images go to the vision encoder, documents are parsed and their text is shown to the model"
            style={{ padding: '8px' }}
          >
            <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
              <path d="M21.44 11.05l-9.19 9.19a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66l-9.2 9.19a2 2 0 0 1-2.83-2.83l8.49-8.48" />
            </svg>
          </button>
          <button
            className="btn"
            onClick={() => void captureFromCamera()}
            disabled={visibleGenerating || modelStatus === 'not_loaded' || isCapturingCamera}
            aria-label="Use camera"
            title="Capture one frame from the camera and ask the vision model about it"
            style={{
              padding: '8px',
              ...(isCapturingCamera ? { background: 'rgba(74,222,128,0.15)', borderColor: 'var(--accent, #4ade80)' } : {}),
            }}
          >
            <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
              <path d="M23 19a2 2 0 0 1-2 2H3a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4l2-3h6l2 3h4a2 2 0 0 1 2 2z" />
              <circle cx="12" cy="13" r="4" />
            </svg>
          </button>
          <button
            className="btn"
            onClick={() => void captureScreenToChat()}
            disabled={visibleGenerating || modelStatus === 'not_loaded' || isCapturingScreen}
            aria-label="Capture screen"
            title="Capture the screen and ask the vision model about it"
            style={{
              padding: '8px',
              ...(isCapturingScreen ? { background: 'rgba(74,222,128,0.15)', borderColor: 'var(--accent, #4ade80)' } : {}),
            }}
          >
            <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
              <rect x="2" y="3" width="20" height="14" rx="2" ry="2" />
              <line x1="8" y1="21" x2="16" y2="21" />
              <line x1="12" y1="17" x2="12" y2="21" />
            </svg>
          </button>
          {(isRecording && !micFinishing) && (
            <button
              className="btn"
              disabled={micCancelling}
              aria-label="Cancel recording"
              onClick={() => void cancelMic()}
              title="Cancel recording — the backend capture thread stops and everything captured so far is destroyed (no transcript)"
              style={{ padding: '8px', background: 'rgba(239,68,68,0.08)' }}
            >
              <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
                <line x1="18" y1="6" x2="6" y2="18" />
                <line x1="6" y1="6" x2="18" y2="18" />
              </svg>
            </button>
          )}
          <button
            className="btn"
            onClick={() => void toggleMic()}
            disabled={micStarting || micCancelling || micFinishing || (visibleGenerating && !isRecording)}
            aria-label={isRecording ? 'Stop and transcribe' : 'Dictate message'}
            title={
              micFinishing
                ? 'Finishing — the on-device transcription of your recording is running. This takes minutes for long recordings; the transcript drops into the box when it completes.'
                : isRecording
                  ? 'Stop and transcribe — your words drop into the box (audio is destroyed, only the encrypted transcript is kept)'
                  : 'Speak your message — recorded at Transcript Only privacy, transcribed on-device'
            }
            style={{
              padding: '8px',
              ...(micFinishing ? { background: 'rgba(59,130,246,0.12)', borderColor: 'var(--accent, #4ade80)', opacity: 0.85 }
                : isRecording ? { background: 'rgba(239,68,68,0.15)', borderColor: 'var(--danger, #f87171)' } : {}),
            }}
          >
            <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
              <path d="M12 1a3 3 0 0 0-3 3v8a3 3 0 0 0 6 0V4a3 3 0 0 0-3-3z" />
              <path d="M19 10v2a7 7 0 0 1-14 0v-2" />
              <line x1="12" y1="19" x2="12" y2="23" />
              <line x1="8" y1="23" x2="16" y2="23" />
            </svg>
            {micFinishing && (
              <span style={{ marginLeft: '6px', fontSize: '12px' }}>Transcribing…</span>
            )}
            {isRecording && !micFinishing && (
              <span style={{ marginLeft: '6px', fontSize: '12px', color: 'var(--danger, #f87171)' }}>
                {Math.floor(recordSeconds / 60)}:{String(recordSeconds % 60).padStart(2, '0')}
              </span>
            )}
          </button>
          <textarea
            ref={composerRef}
            aria-label="Message UnoOne"
            className="chat-input"
            placeholder={
              cloudText ? 'Ask a question or describe what to draft…' : cloudBlocked ? (cloudRequestShape ? 'Cloud access is unavailable' : 'Use Hybrid for device, browser, or local work') : modelStatus === 'not_loaded'
                ? 'Try CPU status or Find skill: description · Load a model for other chat…'
                : 'Message UnoOne…'
            }
            value={input}
            onChange={e => setInput(e.target.value)}
            onKeyDown={handleKeyDown}
            rows={1}
            disabled={recallingThread || pendingStops.current.has(visibleSession) || visibleGenerating || visibleAdmission}
          />
          <button
            className="btn btn-primary"
            aria-label="Send message"
            onClick={handleSend}
            disabled={!active || !input.trim() || recallingThread || pendingStops.current.has(visibleSession) || visibleGenerating || visibleAdmission || (inferenceBlocked && !historyOnly)}
          >
            <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
              <line x1="22" y1="2" x2="11" y2="13" />
              <polygon points="22 2 15 22 11 13 2 9 22 2" />
            </svg>
          </button>
        </div>
      </div>
    </div>
  );
}
