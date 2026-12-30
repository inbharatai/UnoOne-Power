import React from 'react';

// TrainingRunCard — 2026-11-23 (owner butter directive: "clean, graphical,
// eye-catching, never static"). One glanceable live card that replaces the
// text-only training status line. Visual discipline:
//   • Fixed step axis; the curve doubles as the progress bar (never rescales
//     mid-run, so motion reads as forward time).
//   • Raw train loss drawn faintly; the smoothed overlay carries identity.
//   • Palette validated (skill dataviz): light #4f8fd9/#d9894d (WARN on the
//     warm hue's surface contrast — relieved by direct labels + table),
//     dark #5a8fd6/#c4801f (ALL PASS).
//   • Status = icon + label (never color alone); numbers tabular.
//   • Hover crosshair + tooltip; a 2-step confirm protects cancellation.
//   • One axis. Text wears ink tokens, never series colors.

export interface RunEvent { step?: number; total?: number; loss?: number; ts?: string; event?: string; error?: string }

const STAGES: { key: string; label: string; icon: string }[] = [
  { key: 'queued', label: 'Queued', icon: '○' },
  { key: 'preparing', label: 'Staged', icon: '◈' },
  { key: 'training', label: 'Training', icon: '◉' },
  { key: 'converting', label: 'Converting', icon: '▣' },
  { key: 'evaluating', label: 'Judging', icon: '⚖' },
];

const stageIndex = (status: string) => {
  const i = STAGES.findIndex(s => status.includes(s.key));
  return i;
};

const emaSmooth = (points: { step: number; loss: number }[], alpha = 0.22) => {
  let acc = 0;
  return points.map((p, i) => {
    acc = i === 0 ? p.loss : acc + alpha * (p.loss - acc);
    return { step: p.step, loss: acc };
  });
};

// Fixed y-axis from the early band (Arc-style: never rescale mid-run; if the
// series leaves the window the frame pins and the tail is still labelled).
const yWindow = (points: { loss: number }[]) => {
  const head = points.slice(0, Math.max(12, Math.ceil(points.length / 4)));
  const lo = Math.min(...head.map(p => p.loss));
  const hi = Math.max(...head.map(p => p.loss));
  const pad = Math.max((hi - lo) * 0.1, 0.05);
  return { lo: lo - pad, hi: hi + pad };
};

export function TrainingRunCard(props: {
  jobId: string;
  status: string;
  datasetId: string;
  baseSha: string;
  backendId?: string;
  stageNotes: string[];
  events: RunEvent[];
  live: boolean;
  onCancel?: () => void;
}) {
  const { jobId, status, datasetId, baseSha, backendId, stageNotes, events, live } = props;
  const points: { step: number; loss: number; ts?: string }[] = events
    .filter(e => typeof e.step === 'number' && typeof e.loss === 'number')
    .map(e => ({ step: e.step as number, loss: e.loss as number, ts: e.ts }));
  const total = events.find(e => typeof e.total === 'number')?.total ?? null;
  const last = points[points.length - 1] ?? null;
  const eta = (() => {
    if (points.length < 3 || points[0].ts == null || last?.ts == null) return null;
    const t0 = Date.parse(points[0].ts);
    const t1 = Date.parse(last.ts as string);
    if (!isFinite(t0) || !isFinite(t1)) return null;
    const rate = (last.step - points[0].step) / Math.max((t1 - t0) / 1000, 1);
    if (rate <= 0 || !total) return null;
    const remain = (total - (last.step ?? 0)) / rate;
    if (!isFinite(remain)) return null;
    return remainingLabel(remain);
  })();
  const preflightNote = [...stageNotes].reverse().find(n => n.includes('smarttrain preflight'));
  const heldoutNote = [...stageNotes].reverse().find(n => n.includes('held-out validation measured'));
  const done = ['completed', 'eval_rejected', 'failed', 'cancelled'].includes(status);
  const stage = done ? null : stageIndex(status);

  const W = 560, H = 132, PAD_L = 34, PAD_R = 10, PAD_T = 10, PAD_B = 18;
  const yw = yWindow(points);
  const xOf = (s: number) =>
    total && total > 1 ? PAD_L + (s / (total as number)) * (W - PAD_L - PAD_R) : PAD_L;
  const yOf = (v: number) =>
    H - PAD_B - ((v - yw.lo) / Math.max(yw.hi - yw.lo, 1e-6)) * (H - PAD_T - PAD_B);
  const path = (pts: { step: number; loss: number }[]) =>
    pts.map((p, i) => `${i === 0 ? 'M' : 'L'}${xOf(p.step).toFixed(1)},${yOf(p.loss).toFixed(1)}`).join(' ');
  const smooth = emaSmooth(points);
  const [hover, setHover] = React.useState<{ x: number; y: number; p: { step: number; loss: number } } | null>(null);

  return (
    <article
      data-testid={`training-card-${jobId}`}
      className="training-card"
      style={{
        border: '1px solid var(--uno-line, #88888840)', borderRadius: 12,
        padding: '12px 14px', background: 'var(--uno-card, transparent)',
        fontVariantNumeric: 'tabular-nums',
      }}
    >
      {/* headline: status first, icon + label, never color alone */}
      <header style={{ display: 'flex', gap: 8, alignItems: 'baseline', flexWrap: 'wrap' }}>
        {done && (status === 'completed' ? <strong>✓ Passed the gate</strong>
          : status === 'eval_rejected' ? <strong>✕ Rejected by the gate</strong>
          : status === 'cancelled' ? <strong>○ Cancelled</strong>
          : <strong>✕ Failed</strong>)}
        {!done && <strong>{live ? '●' : '◌'} {status.charAt(0).toUpperCase() + status.slice(1)}</strong>}
        <span style={{ opacity: 0.65, fontSize: 12 }}>
          dataset {datasetId} · base {baseSha.slice(0, 12)}…{backendId ? ` · ${backendId}` : ''}
        </span>
      </header>

      {/* stage timeline */}
      <ol style={{ display: 'flex', gap: 10, margin: '8px 0', padding: 0, listStyle: 'none', flexWrap: 'wrap' }}>
        {STAGES.map((stg, i) => (
          <li key={stg.key} aria-current={stage === i ? 'step' : undefined}
              style={{ fontSize: 12, opacity: stage !== null && i <= stage ? 1 : 0.45 }}>
            {stage !== null && i < stage ? '✓' : stg.icon} {stg.label}
          </li>
        ))}
      </ol>

      {/* the curve: raw faint + smoothed; hover crosshair; direct labels on the head/tail */}
      {points.length >= 2 && (
        <svg
          width="100%" viewBox={`0 0 ${W} ${H}`} role="img"
          aria-label={`Training loss, step ${points[0].step} to ${last && last.step}. Latest ${last && last.loss.toFixed(4)}.`}
          onMouseMove={ev => {
            const rect = (ev.target as SVGElement).ownerSVGElement?.getBoundingClientRect();
            if (!rect) return;
            const fx = ((ev.clientX - rect.left) / rect.width) * W;
            let best = points[0];
            for (const p of points) if (Math.abs(xOf(p.step) - fx) < Math.abs(xOf(best.step) - fx)) best = p;
            setHover({ x: xOf(best.step), y: yOf(best.loss), p: best });
          }}
          onMouseLeave={() => setHover(null)}
        >
          <line x1={PAD_L} y1={H - PAD_B} x2={W - PAD_R} y2={H - PAD_B} stroke="currentColor" opacity="0.25" />
          <line x1={PAD_L} y1={PAD_T} x2={PAD_L} y2={H - PAD_B} stroke="currentColor" opacity="0.25" />
          {last && <>
            <text x={W - PAD_R} y={PAD_T + 4} textAnchor="end"
                  style={{ fontSize: 11, fill: 'var(--uno-ink2, currentColor)' }}>
              {last.loss.toFixed(3)}
            </text>
          </>}
          <path d={path(points)} fill="none" strokeWidth="2" stroke="var(--uno-train-raw, currentColor)" opacity="0.22" />
          {smooth.length >= 2 && (
            <path d={path(smooth)} fill="none" strokeWidth="2"
                  stroke="var(--uno-train-ink, #4f8fd9)" strokeLinecap="round" />
          )}
          {hover && <>
            <line x1={hover.x} y1={PAD_T} x2={hover.x} y2={H - PAD_B} stroke="currentColor" opacity="0.3"
                  strokeDasharray="3 3" />
            <circle cx={hover.x} cy={hover.y} r="4" fill="var(--uno-train-ink, #4f8fd9)"
                    stroke="var(--uno-card, #ffffff)" strokeWidth="2" />
            <g transform={`translate(${Math.min(Math.max(hover.x + 8, PAD_L), W - 150)},${Math.max(hover.y - 30, PAD_T)})`}>
              <rect width="140" height="24" rx="4" fill="var(--uno-tooltip, #222c)" />
              <text x="6" y="16" style={{ fontSize: 11, fill: 'var(--uno-ink, #ffffffcc)' }}>
                step {hover.p.step} · loss {hover.p.loss.toFixed(3)}
              </text>
            </g>
          </>}
          <text x={4} y={PAD_T + 4} style={{ fontSize: 10, opacity: 0.6 }}>
            {yw.hi.toFixed(2)}
          </text>
          <text x={4} y={H - PAD_B} style={{ fontSize: 10, opacity: 0.6 }}>
            {yw.lo.toFixed(2)}
          </text>
        </svg>
      )}
      {points.length < 2 && (
        <p style={{ opacity: 0.6, fontSize: 12 }}>
          {points.length === 1 ? 'First step recorded — the curve appears at step two.' : live ? 'The measured loss curve appears as soon as the worker reports steps.' : 'No loss samples survived this run.'}
        </p>
      )}

      {/* progress + ETA */}
      {total && last && (
        <div>
          <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 12, opacity: 0.75 }}>
            <span>Step {last.step} / {total}</span>
            {eta && <span>~{eta} left at the measured rate</span>}
          </div>
          <div style={{ height: 4, borderRadius: 2, background: 'var(--uno-line, #88888830)', marginTop: 3, overflow: 'hidden' }} role="progressbar" aria-valuemin={0} aria-valuemax={total} aria-valuenow={last.step}>
            <div style={{ width: `${Math.min(100, (last.step / total) * 100)}%`, height: '100%', background: 'var(--uno-train-ink, #4f8fd9)', borderRadius: 2 }} />
          </div>
        </div>
      )}

      {/* SmartTrain measured preflight (never estimated) */}
      {preflightNote && (
        <p style={{ fontSize: 12, opacity: 0.8, margin: '8px 0 0' }}>
          🞄 {preflightNote.slice(0, 200)}
        </p>
      )}

      {/* held-out validation + the owner's privacy law, verbatim posture */}
      {heldoutNote && (
        <p style={{ fontSize: 12, opacity: 0.8, margin: '6px 0 0' }}>{heldoutNote.slice(0, 220)}</p>
      )}

      {/* recent stage notes (bounded) */}
      {stageNotes.length > 0 && (
        <p style={{ fontSize: 12, opacity: 0.6, margin: '6px 0 0' }}>
          {stageNotes.slice(-2).join(' · ').slice(0, 260)}
        </p>
      )}

      {live && props.onCancel && (
        <div style={{ marginTop: 8 }}>
          <CancelRunButton onCancel={props.onCancel} />
        </div>
      )}
    </article>
  );
}

function remainingLabel(sec: number): string {
  if (sec < 60) return `${Math.ceil(sec)}s`;
  if (sec < 3600) return `${Math.round(sec / 60)} min`;
  return `${(sec / 3600).toFixed(1)} h`;
}

function CancelRunButton({ onCancel }: { onCancel: () => void }) {
  const [confirm, setConfirm] = React.useState(false);
  return confirm ? (
    <span style={{ display: 'inline-flex', gap: 6 }}>
      <span style={{ fontSize: 13 }}>Stop the live run?</span>
      <button aria-pressed="true" data-testid="trainer-cancel-yes" onClick={onCancel}>Yes, cancel</button>
      <button data-testid="trainer-cancel-no" onClick={() => setConfirm(false)}>Keep running</button>
    </span>
  ) : (
    <button data-testid="trainer-cancel" onClick={() => setConfirm(true)}>Cancel run</button>
  );
}
