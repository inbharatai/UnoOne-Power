// All measurements are main-webview CSS pixels, not physical monitor pixels.
export const minDock = 320;
export function dockLayout(available: number, preferred: number) {
  const max = Math.floor(available) - 420;
  const compact = max < minDock;
  const width = compact ? Math.max(0, Math.floor(available))
    : Math.max(minDock, Math.min(max, Math.round(preferred)));
  return { compact, width, max };
}

export function resizeDock(key: string, width: number, max: number, step = 24) {
  switch (key) {
    case 'Home': return minDock;
    case 'End': return max;
    case 'ArrowLeft': return Math.min(max, width + step);
    case 'ArrowRight': return Math.max(minDock, width - step);
    default: return undefined;
  }
}

export function dockRect(box: Pick<DOMRect, 'left' | 'top' | 'right' | 'bottom'>,
  viewportWidth: number, viewportHeight: number) {
  const x = Math.max(0, Math.ceil(box.left));
  const y = Math.max(0, Math.ceil(box.top));
  const width = Math.floor(Math.min(box.right, viewportWidth)) - x;
  const height = Math.floor(Math.min(box.bottom, viewportHeight)) - y;
  return width >= 180 && height >= 100 ? { x, y, width, height } : null;
}

// Native calls can resolve out of order. Keep lifecycle boundaries ordered,
// and skip obsolete drag frames rather than queueing a backlog of placements.
export function dockQueue() {
  let tail = Promise.resolve();
  let generation = 0;
  return (run: () => Promise<boolean>, frame = false) => {
    const token = ++generation;
    const result = tail.then(() => frame && token !== generation ? false : run()).catch(() => false);
    tail = result.then(() => {});
    return result;
  };
}
