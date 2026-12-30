import { localTrainingUi } from '../lib/experimental';
import React, { useEffect, useRef, useState } from 'react';
import { invoke as tauriInvoke } from '@tauri-apps/api/core';
import { learningFolderSourceId, normalizeLearningFolderRoot, sameLearningFolderRoot, TRAINING_CONSENT_SENTENCE } from '../lib/learning';
import { ConnectFolderDrop } from './ConnectFolderDrop';

// LearnCenter — 2026-11-23, craft pass (owner: "no live graphical
// representation, no animation, no design"). Now:
//   • an animated flow pipeline (register ▸ distill/stage ▸ review ▸ task
//     retrieval, with a separate gated training branch),
//   • live KPI tiles with a count-up on mount,
//   • modern card surfaces (soft shadows, hover lift, dark-mode tokens,
//     respects prefers-reduced-motion),
//   • compact source cards with a one-tap training consent toggle.
// Palette rules from the dataviz discipline: two validated series hues only,
// status via icon+label, text in ink tokens, tabular numerals.

interface SourceRow { source_id: string; label: string; root: string; workspace: string; include_in_retrieval: boolean; training_eligible: boolean }

const compact = async <T,>(command: string, args: Record<string, unknown>): Promise<T> =>
  tauriInvoke<T>(command, Object.fromEntries(Object.entries(args).map(([k, v]) =>
    [k.replace(/_([a-z0-9])/g, (_, c: string) => c.toUpperCase()), v])) as never);

function useCountUp(target: number, ms = 650): number {
  const [v, setV] = useState(0);
  const raf = useRef(0);
  useEffect(() => {
    const t0 = performance.now();
    const from = 0;
    const tick = (t: number) => {
      const k = Math.min(1, (t - t0) / ms);
      const eased = 1 - Math.pow(1 - k, 3);
      setV(Math.round(from + (target - from) * eased));
      if (k < 1) raf.current = requestAnimationFrame(tick);
    };
    raf.current = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf.current);
  }, [target, ms]);
  return v;
}

const KPI_TILE = {
  border: '1px solid var(--uno-line, #88883320)',
  borderRadius: 14,
  padding: '10px 14px',
  background: 'linear-gradient(180deg, var(--uno-card-top, var(--uno-card, rgba(255,255,255,0.03))), transparent)',
  boxShadow: '0 1px 8px rgba(0,0,0,0.08), inset 0 1px 0 var(--uno-card-top, rgba(255,255,255,0.04))',
  minHeight: 64,
} as const;

function FlowDiagram({ trainingAllowed }: { trainingAllowed: boolean }) {
  // Connecting a folder registers its identity. Content enters the knowledge
  // catalog only through an explicit distill/stage flow, and chat retrieval is
  // limited to approved records on eligible task turns. Training is separate.
  const ink = 'currentColor';
  return (
    <svg data-testid="kn-learn-flow" viewBox="0 0 720 150" width="100%" role="img"
         aria-label="Folders are registered as sources, selected content is distilled or staged, active private evidence can ground factual task answers, and only verified patterns or approved procedures inform task workflows. Training needs separate source permission, run consent, and hardware admission.">
      <defs>
        <marker id="arw" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
          <path d="M0,1 L8,5 L0,9" fill="none" stroke={ink} strokeWidth="1.4" opacity="0.7" />
        </marker>
      </defs>
      <style>{`
        .kn-flow-dash { stroke-dasharray: 5 7; animation: kn-flow 1.15s linear infinite; }
        @keyframes kn-flow { to { stroke-dashoffset: -12; } }
        @media (prefers-reduced-motion: reduce) { .kn-flow-dash { animation: none; }
          .kn-learn-pulse { animation: none; } }
        .kn-learn-node { font: 600 12px/1.2 var(--kn-font, system-ui); }
      `}</style>
      {/* Explicit ingest and review path */}
      <g className="kn-learn-node" fill="currentColor">
        <text x="12" y="47">📁 Folders</text>
        <text x="146" y="47">Register source</text>
        <text x="286" y="47">Distill / stage</text>
        <text x="425" y="47">Review + approve</text>
        <text x="578" y="47">Task retrieval</text>
        <text x="458" y="118">🎓 Training dataset</text>
      </g>
      <path d="M100 43 H136 M250 43 H276 M383 43 H414 M553 43 H568" fill="none" stroke={ink}
            strokeWidth="1.6" opacity="0.6" markerEnd="url(#arw)" className="kn-flow-dash" />
      <path d="M333 54 C 345 82, 394 108, 448 108" fill="none" stroke={ink}
            strokeWidth={trainingAllowed ? 1.8 : 1.2}
            opacity={trainingAllowed ? 0.8 : 0.35}
            markerEnd="url(#arw)" className="kn-flow-dash" />
      {/* Source eligibility is not training-run consent. */}
      <g transform="translate(403,108)">
        <circle r="13" fill="none" stroke={ink}
                strokeDasharray={trainingAllowed ? '0' : '3 4'} opacity={trainingAllowed ? 0.9 : 0.5} />
        <text textAnchor="middle" y="4" fontSize="11" fill="currentColor"
              opacity={trainingAllowed ? 1 : 0.55}>🔒</text>
        <text x="-3" y="28" fontSize="9.5" fill="currentColor" opacity="0.7">
          {trainingAllowed ? 'source eligible; run consent still required' : 'separate source + run consent'}
        </text>
      </g>
    </svg>
  );
}

export function LearnCenter({ onDirty, records, onOpenAdvanced, onOpenSkills, onOpenTraining }: { onDirty?: () => void; records?: number; onOpenAdvanced?: () => void; onOpenSkills?: () => void; onOpenTraining?: () => void }) {
  const [sources, setSources] = useState<SourceRow[]>([]);
  const [multi, setMulti] = useState('');
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState('');
  const [error, setError] = useState('');

  const reload = async () => {
    try {
      const r = await compact<{ sources: SourceRow[] }>('learning_source_list', {});
      setSources(r.sources ?? []);
    } catch { /* honest empty on a locked vault */ }
  };
  useEffect(() => { void reload(); }, []);

  const sourcesN = useCountUp(sources.length);
  const trainingAllowedN = useCountUp(sources.filter(s => s.training_eligible).length);
  const recordsN = useCountUp(records ?? 0);

  const connectMany = async () => {
    const paths = multi.split('\n').map(p => p.trim().replace(/^["']|["']$/g, '')).filter(Boolean);
    if (paths.length === 0) { setError('Paste one folder path per line, or drop folders above.'); return; }
    const uniquePaths = [...new Map(paths.map(path => [normalizeLearningFolderRoot(path), path])).values()];
    setBusy(true); setError(''); setStatus('');
    let ok = 0;
    try {
      const registered = await compact<{ sources: SourceRow[] }>('learning_source_list', {});
      for (const path of uniquePaths) {
        const prior = registered.sources.find(source => sameLearningFolderRoot(source.root, path));
        const sourceId = prior?.source_id ?? learningFolderSourceId(path);
        const label = (path.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || path).slice(0, 120);
        await compact('learning_source_upsert', {
          sourceId,
          label,
          root: path,
          workspace: prior?.workspace ?? 'personal',
          includeInRetrieval: prior?.include_in_retrieval ?? true,
        });
        ok += 1;
      }
      setStatus(`Registered ${ok} source${ok === 1 ? '' : 's'}. Folder contents were not imported; use Distiller or explicit staging to add selected material.`);
      setMulti(''); onDirty?.(); await reload();
    } catch (e) {
      if (ok > 0) {
        setStatus(`Registered ${ok} source${ok === 1 ? '' : 's'} before the next path failed. Folder contents were not imported.`);
        setMulti(uniquePaths.slice(ok).join('\n'));
        onDirty?.();
        await reload();
      }
      setError(String(e instanceof Error ? e.message : e).slice(0, 220));
    } finally {
      setBusy(false);
    }
  };

  const toggleTraining = async (s: SourceRow) => {
    setBusy(true);
    try {
      await compact('learning_source_authorize_training', { sourceId: s.source_id, authorize: !s.training_eligible, consentSentence: TRAINING_CONSENT_SENTENCE });
      setStatus(s.training_eligible ? `Training dataset preparation is no longer allowed for "${s.label}".` : `"${s.label}" is allowed for training dataset preparation. No dataset or training run was started.`);
      await reload();
    } catch (e) {
      setError(String(e instanceof Error ? e.message : e).slice(0, 220));
    } finally {
      setBusy(false);
    }
  };

  const remove = async (s: SourceRow) => {
    setBusy(true);
    try {
      await compact('learning_source_remove', { sourceId: s.source_id });
      await reload();
    } catch (e) {
      setError(String(e instanceof Error ? e.message : e).slice(0, 220));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section data-testid="kn-learn-center" style={{ maxWidth: 880 }}>
      <style>{`
        @keyframes kn-learn-pulse { 0%,100% { opacity: .55; } 50% { opacity: 1; } }
        .kn-learn-live { animation: kn-learn-pulse 2.2s ease-in-out infinite; }
        .kn-learn-kpi strong { font-size: 26px; font-variant-numeric: tabular-nums; letter-spacing: .5px; }
        .kn-learn-card { transition: transform 120ms ease, box-shadow 120ms ease; }
        .kn-learn-card:hover { transform: translateY(-2px);
          box-shadow: 0 4px 16px rgba(0,0,0,.14); }
        @media (prefers-reduced-motion: reduce) {
          .kn-learn-live { animation: none; }
          .kn-learn-card, .kn-learn-card:hover { transition: none; transform: none; }
        }
      `}</style>

      <div data-testid="kn-learn-skills-info" style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 14, flexWrap: 'wrap', border: '1px solid var(--uno-line, #88883320)', borderRadius: 12, padding: '10px 12px', marginTop: 8 }}>
        <div>
          <strong>Skills &amp; procedures</strong>
          <div style={{ fontSize: 12, opacity: 0.75, marginTop: 3 }}>Create and revise procedures, review imported skill guidance and check what can run.</div>
        </div>
        {onOpenSkills && <button className="btn btn-secondary btn-sm" data-testid="kn-open-skills" onClick={onOpenSkills}>Open Skills</button>}
      </div>
      {/* KPI tiles */}
      <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(150px, 1fr))', gap: 10, margin: '6px 0 10px' }}>
        <div className="kn-learn-kpi kn-learn-card" style={KPI_TILE}>
          <div style={{ fontSize: 11, opacity: 0.65 }}>Connected sources</div>
          <strong data-testid="kn-learn-kpi-sources">{sourcesN}</strong>
        </div>
        <div className="kn-learn-kpi kn-learn-card" style={KPI_TILE}>
          <div style={{ fontSize: 11, opacity: 0.65 }}>Catalog entries</div>
          <strong data-testid="kn-learn-kpi-records">{recordsN}</strong>
        </div>
        <div className="kn-learn-kpi kn-learn-card" style={KPI_TILE}>
          <div style={{ fontSize: 11, opacity: 0.65 }}>Sources allowed for training</div>
          <strong data-testid="kn-learn-kpi-training-allowed">{trainingAllowedN}</strong>
        </div>
        <div className="kn-learn-kpi kn-learn-card" style={{ ...KPI_TILE, display: 'flex', alignItems: 'center' }}>
          <span data-testid="kn-learn-retrieval-status" className={sources.length > 0 ? 'kn-learn-live' : ''} style={{ fontSize: 12 }}>
            {sources.length > 0 ? '● connected · retrieval is task-scoped' : '○ no sources connected'}
          </span>
        </div>
      </div>

      {/* the flow as a picture */}
      <div style={{ border: '1px solid var(--uno-line, #88883320)', borderRadius: 14, padding: '6px 10px', marginBottom: 12, background: KPI_TILE.background }}>
        <FlowDiagram trainingAllowed={sources.some(s => s.training_eligible)} />
        <p data-testid="kn-learn-flow-explainer" style={{ margin: '0 4px 4px', opacity: 0.72, fontSize: 12 }}>
          Connecting a folder does not import its files. Distillation or staging is explicit; active private Evidence can ground factual task answers, while verified patterns and procedures inform eligible task workflows.
        </p>
      </div>

      {/* multi-connect */}
      <div data-testid="kn-learn-multi" className="kn-learn-card"
           style={{ border: '1px solid var(--uno-line, #88883320)', borderRadius: 12, padding: '10px 12px', marginBottom: 12 }}>
        <div style={{ fontWeight: 600, marginBottom: 2 }}>Add folders — multiple at once</div>
        <div style={{ opacity: 0.7, fontSize: 12, marginBottom: 6 }}>One path per line. Connecting registers each source but does not read or index its files. Use Distiller or explicit staging to add selected content. Active private Evidence can ground factual answers with citations; verified patterns and approved procedures inform task workflows. Candidates remain review-only.</div>
        <textarea
          id="kn-learn-multi-input" aria-label="Folder paths, one per line"
          data-testid="kn-learn-multi-input"
          value={multi} onChange={e => setMulti(e.target.value)}
          rows={3} placeholder={'C:\\folder one\nC:\\folder two'}
          className="kn-textarea"
          style={{ width: '100%', boxSizing: 'border-box' }}
        />
        <div style={{ marginTop: 6, display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
          <button className="btn btn-secondary btn-sm" data-testid="kn-learn-multi-go" onClick={connectMany} disabled={busy}>{busy ? 'Connecting…' : 'Connect all'}</button>
          {status && <span style={{ color: 'var(--uno-ok, #2f8f4f)', fontSize: 13 }}>{status}</span>}
          {error && <span style={{ color: 'var(--uno-danger, #c25542)', fontSize: 13 }}>{error}</span>}
        </div>
      </div>

      {/* single drop slot */}
      <ConnectFolderDrop onConnected={reload} />

      {/* source cards */}
      <div style={{ display: 'flex', alignItems: 'baseline', gap: 6, margin: '10px 0 6px' }}>
        <strong>Your sources</strong>
        <span style={{ opacity: 0.6, fontSize: 12 }}>{sources.length} total · {sources.filter(s => s.training_eligible).length} allowed for training</span>
      </div>
      <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fill, minmax(250px, 1fr))', gap: 10 }}>
        {sources.map(s => (
          <div key={s.source_id} data-testid="kn-learn-source-card" className="kn-learn-card"
               style={{ border: '1px solid var(--uno-line, #88883320)', borderRadius: 12, padding: '10px 12px', fontSize: 13, background: KPI_TILE.background }}>
            <div style={{ display: 'flex', justifyContent: 'space-between', gap: 6 }}>
              <strong style={{ overflow: 'hidden', textOverflow: 'ellipsis' }}>{s.label}</strong>
              <button className="btn btn-ghost btn-sm" aria-label={`Remove ${s.label}`} data-testid={`kn-learn-source-remove-${s.source_id}`}
                      title="Remove" style={{ lineHeight: 1, padding: '0 8px' }}
                      onClick={() => void remove(s)}>✕</button>
            </div>
            <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap', margin: '7px 0', fontSize: 11.5 }}>
              <span style={{ border: '1px solid currentColor', borderRadius: 999, padding: '0 8px' }}>
                {s.training_eligible ? '🎓 training allowed' : 'readable'}
              </span>
              <span style={{ border: '1px solid currentColor', borderRadius: 999, padding: '0 8px' }}>
                {s.include_in_retrieval ? 'retrieval enabled' : 'retrieval excluded'}
              </span>
            </div>
            {localTrainingUi && <button className="btn btn-secondary btn-sm" data-testid={`kn-learn-source-train-${s.source_id}`} disabled={busy}
                    onClick={() => void toggleTraining(s)} style={{ fontSize: 12 }}>
              {s.training_eligible ? 'Remove training permission' : 'Allow for training prep'}
            </button>}
            <details style={{ fontSize: 11, opacity: 0.65, marginTop: 6 }}>
              <summary style={{ cursor: 'pointer' }}>ⓘ where</summary>
              <div>{s.root}</div>
            </details>
          </div>
        ))}
      </div>

      {localTrainingUi && onOpenTraining && (
        <div className="kn-card" data-testid="kn-learn-training">
          <h3>QLoRA / LoRA Training</h3>
          <p>Prepare datasets, review trainer readiness, and manage local adapters. Each run needs your consent, a verified trainer, and a compatible base model. Nothing starts automatically.</p>
          <button className="btn btn-secondary btn-sm" data-testid="kn-open-training" onClick={onOpenTraining}>Open Training</button>
        </div>
      )}
      {/* folded fine print */}
      <details style={{ marginTop: 12, fontSize: 12, opacity: 0.75 }}>
        <summary style={{ cursor: 'pointer' }}>ⓘ How consent works (fine print)</summary>
        <p>Connecting registers a source; it does not index its files. Active private Evidence can ground factual task answers with its citation; only verified patterns or approved procedures inform task workflows. Candidate records remain out of retrieval. Allowing a source for training only permits dataset preparation. Starting QLoRA also requires separate per-run consent, a compatible base model, a provisioned trainer, and hardware admission.</p>
        <p>Consent sentence: "{TRAINING_CONSENT_SENTENCE}"</p>
      </details>
      <div data-testid="kn-learn-advanced-info" style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 14, flexWrap: 'wrap', border: '1px solid var(--uno-line, #88883320)', borderRadius: 12, padding: '10px 12px', marginTop: 8 }}>
        <div>
          <strong>Advanced tools</strong>
          <div style={{ fontSize: 12, opacity: 0.75, marginTop: 3 }}>Explore records, distill selected material, manage sources, build datasets, review training runs, and export.</div>
        </div>
        {onOpenAdvanced && <button className="btn btn-secondary btn-sm" data-testid="kn-open-advanced" onClick={onOpenAdvanced}>Open tools</button>}
      </div>
    </section>
  );
}
