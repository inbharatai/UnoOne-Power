// Collapse is not teardown. A cancelled placement must never trigger fallback
// to another window (which destroys the previous browsing context).
export function placementOutcome(ok: boolean, current: boolean) {
  return !current ? 'cancelled' : ok ? 'placed' : 'detach';
}

type Visibility = { visible: boolean; blocked: boolean };
export function dockInterrupted(previous: Visibility, next: Visibility) {
  return (!previous.blocked && next.blocked) || (previous.visible && !next.visible);
}

type Observation = { success: boolean; verified: boolean; current_url?: string | null; data?: unknown };

export function webAddress(value?: string | null) {
  if (typeof value !== 'string' || !/^https?:\/\/[^/?#\\\s]/i.test(value) || /[\\\p{Cc}]/u.test(value)) return null;
  try {
    const url = new URL(value);
    const authority = value.slice(value.indexOf('://') + 3).split(/[/?#]/, 1)[0];
    return authority.includes('@') || url.username || url.password || url.href.length > 8192 ? null : url.href;
  } catch { return null; }
}

// The address field and status must agree about what counts as an observation.
export function observedAddress(result: Observation) {
  return result.success === true && result.verified === true ? webAddress(result.current_url) : null;
}

export function navigationNotice(result: Observation, requested: string, type: 'Navigate' | 'Back' | 'Forward' | 'Reload' = 'Navigate') {
  const current = observedAddress(result);
  if (type !== 'Navigate') {
    return current ? `${type} verified by the browser.` : `${type} not verified. Check the page.`;
  }
  // Native navigation distinguishes a review-required redirect from failure.
  // Never promote its unverified destination to a confirmed address.
  const data = result.data;
  if (result.success === true && result.verified === false && data && typeof data === 'object'
      && 'redirected' in data && data.redirected === true) {
    return 'Redirect reported. Check URL before trusting this page.';
  }
  if (current && current === webAddress(requested)) return 'Requested address observed.';
  return 'Could not verify the requested address. Inspect the page.';
}

// Session status can contain a cached URL. For an explicit page check require
// the page-info payload and the host's result URL to agree, never just one.
export function checkedAddress(result: Observation) {
  const data = result.data;
  if (!data || typeof data !== 'object' || !('url' in data) || typeof data.url !== 'string') return null;
  const current = observedAddress(result);
  return current && current === webAddress(data.url) ? current : null;
}

export function dockShortcut(event: Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'metaKey' | 'altKey' | 'shiftKey' | 'defaultPrevented' | 'isComposing'>,
  inside: boolean, dragging: boolean, editing: boolean) {
  if (event.defaultPrevented || event.isComposing || event.altKey || event.shiftKey) return;
  if (event.ctrlKey || event.metaKey) return event.key.toLowerCase() === 'l' ? 'address' : undefined;
  if (event.key !== 'Escape') return;
  if (dragging) return 'cancel-resize';
  if (!inside) return;
  return editing ? 'discard' : 'dismiss';
}

// A bounded list of observed pages, not a substitute for the native Back stack.
// Omit search parameters and fragments (which can carry private state). Never
// replay a modified URL automatically; selecting a row only fills the editor.
export function historyAddress(value: string) {
  const address = webAddress(value);
  if (!address) return null;
  const page = new URL(address);
  const path = page.origin + page.pathname;
  return path.length <= 2048 ? path : null;
}

export function visitPage(previous: string[], address: string) {
  const page = historyAddress(address);
  if (!page || previous[0] === page) return previous;
  return [page, ...previous.filter(entry => entry !== page).slice(0, 49)];
}
