import React, { useEffect, useState } from 'react';
import { listen } from '@tauri-apps/api/event';

/** Frameless content for the click-through agent-pointer WebviewWindow. */
export function AgentPointerOverlay() {
  const [trail, setTrail] = useState({ dx: 0, dy: 0, visible: false });
  useEffect(() => {
    let timer: number | null = null;
    let unlisten: (() => void) | undefined;
    void listen<{ dx: number; dy: number }>('unoone:agent-pointer-trail', event => {
      setTrail({ dx: event.payload.dx, dy: event.payload.dy, visible: true });
      if (timer !== null) window.clearTimeout(timer);
      timer = window.setTimeout(() => setTrail(current => ({ ...current, visible: false })), 420);
    }).then(fn => { unlisten = fn; });
    return () => {
      if (timer !== null) window.clearTimeout(timer);
      unlisten?.();
    };
  }, []);
  const magnitude = Math.max(1, Math.hypot(trail.dx, trail.dy));
  const trailX = (trail.dx / magnitude) * 30;
  const trailY = (trail.dy / magnitude) * 30;
  return (
    <div
      aria-label="UnoOne agent cursor"
      style={{
        width: '100vw',
        height: '100vh',
        overflow: 'hidden',
        background: 'transparent',
        pointerEvents: 'none',
        position: 'relative',
      }}
    >
      <div
        style={{
          position: 'absolute',
          inset: 0,
          borderRadius: '50%',
          background: 'radial-gradient(circle, rgba(49,139,255,.48) 0%, rgba(49,139,255,.22) 38%, rgba(49,139,255,0) 72%)',
          filter: 'blur(2px)',
          animation: 'unoone-agent-pointer-pulse 900ms ease-out infinite',
        }}
      />
      {trail.visible && [0.35, 0.62, 0.88].map((distance, index) => (
        <div
          key={index}
          aria-hidden="true"
          style={{
            position: 'absolute',
            left: 38 - trailX * distance - 4,
            top: 38 - trailY * distance - 4,
            width: 8 - index,
            height: 8 - index,
            borderRadius: '50%',
            background: `rgba(96, 176, 255, ${0.58 - index * 0.14})`,
            boxShadow: '0 0 10px rgba(62,151,255,.8)',
            animation: 'unoone-agent-pointer-trail 420ms ease-out forwards',
          }}
        />
      ))}
      <svg
        width="34"
        height="42"
        viewBox="0 0 34 42"
        style={{ position: 'absolute', left: 22, top: 17, filter: 'drop-shadow(0 1px 2px rgba(0,0,0,.9))' }}
        aria-hidden="true"
      >
        <path d="M4 3 L29 22 L18 23 L24 36 L18 39 L12 26 L5 32 Z" fill="white" stroke="#111827" strokeWidth="2.5" strokeLinejoin="round" />
      </svg>
      <style>{`@keyframes unoone-agent-pointer-pulse { 0% { transform: scale(.72); opacity: .72; } 65% { transform: scale(1.04); opacity: .42; } 100% { transform: scale(1.16); opacity: 0; } @keyframes unoone-agent-pointer-trail { 0% { opacity: .85; transform: scale(1); } 100% { opacity: 0; transform: scale(.45); } }`}</style>
    </div>
  );
}
