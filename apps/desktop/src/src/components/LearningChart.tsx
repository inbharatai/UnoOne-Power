import { useMemo, useState } from 'react';
import { type TrainingProgressEvent, usableLossPoints } from '../lib/learning';

/**
 * Learning-progress loss chart — the training lane's measured learning curve.
 *
 * Form (change-over-time → line, per the dataviz method): a SINGLE series, so
 * no legend — the title names it. 2px line, a soft flat area fill for
 * perception, a 2px-surface-ring dot + direct ink label on the last value,
 * recessive hairline grid, axis ticks in muted tabular-nums. Hover ships by
 * default: a crosshair + tooltip with the WHOLE plot as the hit target.
 * Colors live in index.css (`--kn-chart-*`), validated against the app's
 * dark surface (series blue #3987e5 — validator PASS).
 *
 * Honest states: fewer than 2 usable points renders an explicit empty note,
 * never an invented-looking flat line.
 */

const VB_W = 560;
const PAD = { top: 10, right: 18, bottom: 24, left: 46 };

function fmtLoss(v: number): string {
  return v >= 100 ? v.toFixed(0) : v >= 10 ? v.toFixed(1) : v.toFixed(2);
}

export function LearningChart(props: {
  events: TrainingProgressEvent[] | null | undefined;
  /** Small axis-less inline curve (runs list); full chart when false. */
  spark?: boolean;
  height?: number;
  hook?: string;
}) {
  const { events, spark = false, height = 168, hook } = props;
  const pts = useMemo(() => usableLossPoints(events), [events]);
  const [hover, setHover] = useState<number | null>(null);

  if (pts.length < 2) {
    if (spark) return null;
    return (
      <div className="kn-chart-empty" data-kn={hook} data-kn-role="loss-chart-empty">
        No loss curve yet — points appear as the trainer records steps.
      </div>
    );
  }

  const H = spark ? 30 : height;
  const plotW = VB_W - PAD.left - PAD.right;
  const plotH = H - PAD.top - PAD.bottom;
  const xMax = pts[pts.length - 1].step;
  const yMax = Math.max(...pts.map(p => p.loss)) * 1.08 || 1;
  const x = (s: number) => spark ? VB_W * (s / xMax) : PAD.left + plotW * (s / xMax);
  const y = (l: number) => spark ? H - 2 * (l / yMax) : H - PAD.bottom - plotH * (l / yMax);
  const lastPts = pts[pts.length - 1];
  const firstStep = pts[0].step;

  const linePath = pts.map((p, i) => `${i === 0 ? 'M' : 'L'}${x(p.step).toFixed(2)} ${y(p.loss).toFixed(2)}`).join(' ');
  // area: baseline-left → along the curve → close along the baseline
  const lastX = x(lastPts.step);
  const lastY = y(lastPts.loss);

  const onMove = spark ? undefined : (e: React.PointerEvent<HTMLDivElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    const vx = ((e.clientX - rect.left) / rect.width) * VB_W;
    let best = 0;
    let bestD = Infinity;
    for (let i = 0; i < pts.length; i++) {
      const d = Math.abs(x(pts[i].step) - vx);
      if (d < bestD) {
        bestD = d;
        best = i;
      }
    }
    setHover(best);
  };

  const area = spark
    ? null
    : `M${x(firstStep).toFixed(2)} ${(H - PAD.bottom).toFixed(2)} L${linePath.slice(1)} L${lastX.toFixed(2)} ${(H - PAD.bottom).toFixed(2)} Z`;

  const ariaLabel = spark
    ? `Loss sparkline: ${pts.length} points, final loss ${lastPts.loss}`
    : `Loss curve from step ${pts[0].step} to step ${lastPts.step}, final loss ${fmtLoss(lastPts.loss)} at step ${lastPts.step}`;

  return (
    <div
      className={`kn-chart${spark ? ' kn-chart-spark' : ''}`}
      data-kn={hook}
      data-kn-role="loss-chart"
      onPointerMove={onMove}
      onPointerLeave={spark ? undefined : () => setHover(null)}
    >
      {!spark && (
        <div className="kn-chart-title">
          Learning curve — loss as the run progresses (final {fmtLoss(lastPts.loss)}
          {lastPts.step > 0 ? ` at step ${lastPts.step}` : ''})
        </div>
      )}
      <div className="kn-chart-frame">
        <svg viewBox={`0 0 ${VB_W} ${H}`} role="img" aria-label={ariaLabel}>
          {!spark && (
            <>
              {/* recessive grid: mid + top hairlines, plus the baseline axis */}
              {[0.5, 1].map(t => (
                <line key={t} className="kn-chart-grid" x1={PAD.left} x2={VB_W - PAD.right}
                  y1={H - PAD.bottom - plotH * t} y2={H - PAD.bottom - plotH * t} />
              ))}
              <line className="kn-chart-axis" x1={PAD.left} x2={VB_W - PAD.right}
                y1={H - PAD.bottom} y2={H - PAD.bottom} />
              {[0.5, 1].map(t =>
                <text key={t} className="kn-chart-tick" x={PAD.left - 6}
                  y={H - PAD.bottom - plotH * t + 3} textAnchor="end">{fmtLoss(yMax * t)}</text>
              )}
              <text className="kn-chart-tick" x={PAD.left - 6} y={H - PAD.bottom + 3} textAnchor="end">0</text>
              <text className="kn-chart-tick" x={PAD.left} y={H - PAD.bottom + 15} textAnchor="start">step {pts[0].step}</text>
              <text className="kn-chart-tick" x={VB_W - PAD.right} y={H - PAD.bottom + 15} textAnchor="end">step {lastPts.step}</text>
            </>
          )}
          {area && <path className="kn-chart-fill" d={area} />}
          <path className="kn-chart-line" d={linePath} />
          {hover !== null && pts[hover] && (
            <>
              <line className="kn-chart-crosshair" x1={x(pts[hover].step)} x2={x(pts[hover].step)}
                y1={PAD.top} y2={H - PAD.bottom} />
              <circle className="kn-chart-dot" cx={x(pts[hover].step)} cy={y(pts[hover].loss)} r={3.5} />
            </>
          )}
          <circle className="kn-chart-dot" cx={lastX} cy={lastY} r={4} />
          {!spark && (
            <text className="kn-chart-vlabel" x={Math.min(lastX, VB_W - PAD.right - 4)} y={lastY - 9}
              textAnchor={lastX > VB_W - 120 ? 'end' : 'start'}>{fmtLoss(lastPts.loss)}</text>
          )}
        </svg>
        {hover !== null && pts[hover] && !spark && (
          <div
            className="kn-chart-tip"
            data-kn-role="loss-chart-tip"
            style={{
              left: `${(x(pts[hover].step) / VB_W) * 100}%`,
              top: `${(y(pts[hover].loss) / H) * 100}%`,
            }}
          >
            step {pts[hover].step} · loss {fmtLoss(pts[hover].loss)}
          </div>
        )}
      </div>
      {!spark && (
        <details className="kn-chart-data" data-kn-role="loss-chart-table">
          <summary>The same points as text</summary>
          <div className="kn-chart-table">
            <table>
              <thead><tr><th scope="col">Step</th><th scope="col">Loss</th></tr></thead>
              <tbody>
                {pts.map((p, i) => (
                  <tr key={i}><td>{p.step}</td><td>{fmtLoss(p.loss)}</td></tr>
                ))}
              </tbody>
            </table>
          </div>
        </details>
      )}
    </div>
  );
}
