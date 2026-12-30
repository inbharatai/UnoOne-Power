import React, { useEffect, useRef, useState } from 'react';

// UnoEye — the "O inside O" identity. The outer circle is the eyeball
// (the O), the inner circle is the pupil (the o). The pupil tracks, moves,
// dilates when the agent is working, and blinks when idle. The eye IS the
// agent — it sees what you're doing, it's watching the task, it's alive.
// This replaces the emoji-bot with a real brand identity.

export type EyeMood = 'idle' | 'working' | 'alert' | 'loading';

interface UnoEyeProps {
  /** The overall diameter in px (default 48). */
  size?: number;
  /** The mood: idle = blink, working = dilate + scan, alert = wide open */
  mood?: EyeMood;
  /** Accent color (default the UnoOne purple). */
  accent?: string;
  /** Sclera color (default white with alpha). */
  sclera?: string;
  /** Whether the pupil tracks the mouse (default true — "watching you"). */
  trackMouse?: boolean;
  /** CSS class on the outer div. */
  className?: string;
}

let _mousePos: { x: number; y: number } = { x: 0, y: 0 };
let _mouseListener: (() => void) | null = null;

function ensureMouseTracker() {
  if (_mouseListener) return;
  _mouseListener = () => {};
  if (typeof document !== 'undefined') {
    document.addEventListener('mousemove', (e: MouseEvent) => {
      _mousePos = { x: e.clientX, y: e.clientY };
    });
    _mouseListener = () => document.removeEventListener('mousemove', _mouseListener!);
  }
}

export function UnoEye({ size = 48, mood = 'idle', accent = '#8B5CF6', sclera = 'rgba(255,255,255,.92)', trackMouse = true, className }: UnoEyeProps) {
  const containerRef = useRef<HTMLDivElement>(null);
  const [pupilOffset, setPupilOffset] = useState({ x: 0, y: 0 });
  const [dilate, setDilate] = useState(1);
  const [blink, setBlink] = useState(false);

  const eyeRect = useRef({ cx: 0, cy: 0 });
  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    eyeRect.current = { cx: rect.left + rect.width / 2, cy: rect.top + rect.height / 2 };
  });
  useEffect(() => {
    if (mood !== 'working' && mood !== 'alert') return;
    const el = containerRef.current;
    if (!el || !trackMouse) return;
    const update = () => {
      const el2 = el;
      if (!el2 ||!el2.isConnected) return;
      const r = el2.getBoundingClientRect();
      const cx = r.left + r.width / 2, cy = r.top + r.height / 2;
      let dx = _mousePos.x - cx, dy = _mousePos.y - cy;
      const dist = Math.sqrt(dx * dx + dy * dy);
      if (dist > 1) { dx /= dist; dy /= dist; }
      const maxR = size * 0.08;
      setPupilOffset({ x: dx * maxR, y: dy * maxR });
    };
    update();
    const timer = window.setInterval(update, 120);
    return () => window.clearInterval(timer);
  }, [mood, trackMouse, size]);

  // the blink: the eyelid closes briefly every 2.5-4s when idle
  useEffect(() => {
    if (mood !== 'idle') return;
    let timer: number;
    const schedule = () => {
      const delay = 2200 + Math.random() * 1800;
      timer = window.setTimeout(() => {
        setBlink(true);
        window.setTimeout(() => { setBlink(false); schedule(); }, 180);
      }, delay);
    };
    schedule();
    return () => window.clearTimeout(timer);
  }, [mood]);

  // the dilation: working = wide open, alert = wide, idle = normal
  useEffect(() => {
    const el = containerRef.current;
    if (el) { ensureMouseTracker(); }
    const target = mood === 'working' ? 1.25 : mood === 'alert' ? 1.35 : 1;
    setDilate(target);
  }, [mood]);

    // THE IDENTITY LAW (owner, 2026-11-24): the original UnoOne O is a
    // VERTICALLY OVAL eyeball — not circular. Geometry locked to the owner's
    // reference: eyeball rx:ry = 1:1.22; the pupil is an OVAL (ry = rx * 1.3)
    // resting left-of-center; the highlight dot sits upper-left inside the
    // pupil; no outline ring. Do not alter geometry, proportions, pupil,
    // colors or visual identity.
    const sclera_rx = size * 0.36;
    const sclera_ry = size * 0.44;
    const pupil_r_x = sclera_rx * 0.42 * dilate;
    const pupil_r_y = pupil_r_x * 1.30;
    const cx = size / 2;
    const cy = size / 2;

  return (
    <div ref={containerRef} className={className}
         style={{ width: size, height: size, display: 'flex', alignItems: 'center', justifyContent: 'center' }}>
      <svg width={size} height={size} viewBox={`0 0 ${size} ${size}`}
           style={{ overflow: 'visible' }}
           role="img" aria-label="UnoOne eye">
        {/* the eyeball (the outer O) — vertically oval, no ring */}
        <ellipse cx={cx} cy={cy} rx={sclera_rx} ry={sclera_ry}
                 fill={blink ? 'var(--uno-line, rgba(255,255,255,.15))' : sclera}
                 style={{ transition: 'fill .18s' }} />
        {/* the pupil (the inner o) — an OVAL, tracks the mouse, dilates with mood */}
        {!blink && (
          <ellipse cx={cx - sclera_rx * 0.18 + pupilOffset.x} cy={cy + pupilOffset.y}
                   rx={pupil_r_x} ry={pupil_r_y} fill={accent}
                   style={{
                     transition: 'rx .4s cubic-bezier(.4,0,.2,1), ry .4s cubic-bezier(.4,0,.2,1), cx .12s, cy .12s',
                     filter: mood === 'working' ? `drop-shadow(0 0 ${size * 0.1}px ${accent})` : 'none',
                   }} />
        )}
        {/* the highlight — the small white dot inside the pupil, upper-left (as in the reference) */}
        {!blink && (
          <circle cx={cx - sclera_rx * 0.18 + pupilOffset.x - pupil_r_x * 0.20}
                  cy={cy + pupilOffset.y - pupil_r_y * 0.30}
                  r={pupil_r_x * 0.20}
                  fill="rgba(255,255,255,.9)"
                  style={{ transition: 'r .4s' }} />
        )}
      </svg>
    </div>
  );
}

// The UnoOne wordmark: "Un" + the animated eye as the "O" + "ne"
export function UnoWordmark({ size = 18, mood = 'idle', fontColor = 'inherit', eyeAccent }: {
  size?: number; mood?: EyeMood; fontColor?: string; eyeAccent?: string;
}) {
  return (
    <span style={{ display: 'inline-flex', alignItems: 'center', gap: 2, fontFamily: 'inherit' }}>
      <span style={{ fontSize: size, fontWeight: 700, color: fontColor, letterSpacing: 1 }}>Un</span>
      <UnoEye size={size * 1.1} mood={mood} accent={eyeAccent} trackMouse={false} />
      <span style={{ fontSize: size, fontWeight: 700, color: fontColor, letterSpacing: 1 }}>ne</span>
    </span>
  );
}
