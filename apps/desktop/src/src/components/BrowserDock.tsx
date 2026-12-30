import {SavedSites} from './SavedSites';
import { useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';
import { flushSync } from 'react-dom';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { dockLayout, dockQueue, dockRect, minDock, resizeDock } from '../lib/BrowserDock';
import { closeDetachedBrowser, hasDetachedBrowser, ensureBrowserWorkspaceWindow, openDetachedBrowser, registerBrowserDock } from '../lib/browserWorkspaceWindow';
import './BrowserDock.css';
import {Download09} from './Download09';
import { checkedAddress, dockShortcut, dockInterrupted, navigationNotice, observedAddress, placementOutcome, visitPage, webAddress } from '../lib/dockLifecycle';
import {changeTab, placeDock, type DockPin, type Tab, tabNames, grantRead, revokeRead, forgetReads, refreshReads, subscribeReadPins, readPins} from '../lib/dockHost';
import type {BrowserActionResult} from '../lib/tauri';

type Mode = 'closed' | 'collapsed' | 'split' | 'expanded';
type Props = { visible: boolean; chat: boolean; blocked: boolean; sidebarCollapsed: boolean };
const enqueue = dockQueue();
const placementNotice = 'The browser panel could not be shown. Restore the panel to continue.';
const native = (action: 'hide' | 'close') => invoke<boolean>('browser_dock', { action }).catch(() => false);
const modalSelector = 'dialog[open], [aria-modal="true"], [role="dialog"], [role="alertdialog"]';
function obscured() {
  return document.hidden || Array.from(document.querySelectorAll(modalSelector)).some(el => el.getClientRects().length);
}

export function BrowserDock({ visible, chat, blocked, sidebarCollapsed }: Props) {
  const root = useRef<HTMLElement>(null);
  const surface = useRef<HTMLDivElement>(null);
  const launchButton = useRef<HTMLButtonElement>(null);
  const returnFocus = useRef(false);
  const drag = useRef<{ id: number; x: number; width: number } | null>(null);
  const [available, setAvailable] = useState(0);
  const [preferred, setPreferred] = useState(520);
  const [mode, setMode] = useState<Mode>('closed');
  const addressInput = useRef<HTMLInputElement>(null);
  const lastObserved = useRef('');
  const pin = useRef<DockPin | undefined>(undefined);
  const [tab, setTab] = useState<Tab>(0);
  const [openTabs, setOpenTabs] = useState<Tab[]>([0]);
  const grants = useSyncExternalStore(subscribeReadPins, readPins);
  const grant = grants.find(g=>g.tab===tab);
  const [authorizing,setAuthorizing] = useState(false);
  const [switching, setSwitching] = useState(false);
  const saved = useRef<{address:string; observed:string; history:string[]; review:boolean; pending:boolean}[]>([]);
  const [history, setHistory] = useState<string[]>([]);
  const [moreOpen,setMoreOpen] = useState(false);
  const moreButton = useRef<HTMLButtonElement>(null);
  const [downloads,setDownloads]=useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);
  const observation = useRef(0);
  const edits = useRef(0);
  const [address, setAddress] = useState('');
  const [tooSmall, setTooSmall] = useState(false);
  const [notice,setNotice]=useState('');
  const [navigating,setNavigating]=useState(false);
  const [error, setError] = useState(false);
  const { compact, width, max } = dockLayout(available, preferred);
  const expanded = compact || mode === 'expanded';
  const showing = visible && !blocked && (mode === 'split' || mode === 'expanded');
  const state = useRef({ visible, blocked, showing, mode });
  const visibleRef = useRef(visible);
  visibleRef.current = visible;
  const mounted = useRef(false);
  const placed = useRef('');
  const revision = useRef(0);

  const unconfirmed = useRef<number | null>(null);
  const [reviewRedirect,setReviewRedirect] = useState(false);
  const session = useRef(0);
  function forget() {
    session.current++;
    setDownloads(false);
    unconfirmed.current = null; setReviewRedirect(false);
    observation.current++;
    pin.current = undefined; saved.current = [];
    setTab(0); setOpenTabs([0]); forgetReads(); setSwitching(false);
    lastObserved.current = '';
    setAddress(''); setHistory([]); setHistoryOpen(false);
  }

  function observe(current: string) {
    if (current !== lastObserved.current) {
      lastObserved.current = current;
      setHistory(previous => visitPage(previous, current));
    }
  }

  function hideNow(recover = true) {
    if (!placed.current && !pin.current) return;
    placed.current = '';
    // Dispatch immediately. Only the acknowledgement joins the queue so a
    // quick restore cannot overtake a hide still travelling to the host.
    const hidden = native('hide').then(ok => ok || native('hide'));
    void enqueue(() => hidden);
    if (recover) void hidden.then(ok => { if (!ok && mounted.current) void close(); });
  }

  function interrupt() {
    revision.current++;
    hideNow();
    for (const read of readPins()) void revokeRead(read).catch(()=>{});
    forgetReads();
    setDownloads(false);
    setHistoryOpen(false);
    setMoreOpen(false);
    setNavigating(false);
    setNotice('');
  }

  function collapse() {
    returnFocus.current = root.current?.contains(document.activeElement) ?? false;
    interrupt();
    setMode('collapsed');
  }

  function close() {
    returnFocus.current = root.current?.contains(document.activeElement) ?? false;
    const token = ++revision.current;
    setNavigating(false);
    hideNow(false);
    forget(); setMode('closed'); setNotice('');
    setMoreOpen(false);
    setError(false);
    return enqueue(async () => {
      const ok = await native('close');
      if (!ok) {
        await native('hide');
        if (mounted.current && token === revision.current) { setMode('collapsed'); setError(true); }
      }
      window.dispatchEvent(new Event('unoone:browser-workspace-changed'));
      return ok;
    });
  }

  async function detach(focus: boolean) {
    if (!mounted.current || state.current.blocked || obscured()) return false;
    const token = ++revision.current;
    placed.current = '';
    setNavigating(false); setNotice('');
    forget();
    flushSync(() => setMode('closed'));
    if (!await native('close')) {
      await native('hide');
      if (mounted.current && token === revision.current) { setMode('collapsed'); setError(true); }
      return false;
    }
    const current = () => mounted.current && token === revision.current && !state.current.blocked && !obscured();
    if (!current()) return false;
    const ok = await openDetachedBrowser(focus, current);
    if (!current()) return false;
    window.dispatchEvent(new Event('unoone:browser-workspace-changed'));
    if (mounted.current && token === revision.current) {
      setError(!ok);
    }
    return ok;
  }

  async function syncSurface(force = false, focus = false, retry = true): Promise<boolean> {
    if (!mounted.current) return false;
    const slot = surface.current;
    const { showing, blocked } = state.current;
    const display = slot && showing && !blocked && !obscured();
    const rect = display ? dockRect(slot.getBoundingClientRect(), window.innerWidth, window.innerHeight) : null;
    // A transient resize (or a wrapped message) must not destroy the page.
    if (display) setTooSmall(!rect);
    if (!rect) {
      forgetReads();
      if (placed.current) {
        placed.current = '';
        if (!await native('hide')) {
          const closed = await native('close');
          if (mounted.current) { setError(true); if (closed) { forget(); setMode('closed'); } }
        }
      }
      return false;
    }
    const key = JSON.stringify([rect, window.devicePixelRatio]);
    if (!force && key === placed.current) return true;
    const token = revision.current;
    placed.current = key;
    const previous = pin.current, binding = session.current;
    // The native child does not follow CSS layout. A scroll or animation can
    // move the slot without resizing it while native preparation is pending.
    const current = () => mounted.current && token === revision.current && state.current.showing && !obscured();
    const aligned = () => surface.current === slot && JSON.stringify([
      dockRect(slot!.getBoundingClientRect(), window.innerWidth, window.innerHeight), window.devicePixelRatio,
    ]) === key;
    let moved = false;
    const placedPin = await placeDock(rect, () => {
      if (!current() || moved) return false;
      moved = !aligned();
      return !moved;
    }, previous, prepared => {
      // Keep an interrupted selection for the same session, never after Close.
      if (!previous && mounted.current && binding === session.current && !pin.current) pin.current = prepared;
    });
    if (current() && (moved || !aligned())) {
      placed.current = 'pending';
      // Retry once in the same queue item so a successful open is reported
      // accurately. Continuous motion waits for the next layout signal.
      if (retry) return syncSurface(force, focus, false);
      placed.current = '';
      forgetReads();
      if (!await native('hide') && mounted.current) void close();
      return false;
    }
    const outcome = placementOutcome(!!placedPin, current());
    if (outcome === 'cancelled') {
      if (placed.current === key && obscured()) interrupt();
      else if (placed.current === key) placed.current = 'pending';
      return false;
    }
    if (outcome === 'detach') {
      // A layout failure is not a user request to destroy every tab. Hide
      // immediately, revoke reads and keep the binding for a manual restore.
      placed.current = '';
      forgetReads();
      const hidden = await native('hide');
      if (!current()) return false;
      if (!hidden) { void close(); return false; }
      setError(true);
      setNotice(placementNotice);
      return false;
    }
    setError(false);
    setNotice(previousNotice => previousNotice === placementNotice ? '' : previousNotice);
    if (force) window.dispatchEvent(new Event('unoone:browser-workspace-changed'));
    return true;
  }

  async function navigateDockTo(url: string) {
    const target = webAddress(url);
    const bound = pin.current;
    if (!target || !bound) return;
    try {
      const result = await invoke<BrowserActionResult>('browser_dock', {
        action: 'operate',
        pin: bound,
        operation: { type: 'Navigate', url: target },
      });
      const current = observedAddress(result);
      if (current) {
        observe(current);
        setAddress(current);
        setNotice(navigationNotice(result, target, 'Navigate'));
      }
    } catch {
      setNotice('Attached browser page could not be restored. Enter the address again.');
    }
  }

  function open(focus: boolean) {
    const token = revision.current;
    return enqueue(async () => {
      if (!mounted.current || token !== revision.current || state.current.blocked || obscured()) return false;
      // A hidden workspace is not consent to destroy all retained tabs.
      if (!visibleRef.current) {
        if (pin.current) return false;
        setNotice('Open Chat or Browser to use the side browser panel.');
        return false;
      }
      // A detached window owns the native browser session. Attach it to the
      // dock instead of focusing a separate window; preserve the current page.
      const standalone = await hasDetachedBrowser();
      if (!mounted.current || token !== revision.current || state.current.blocked || obscured()) return false;
      if (standalone === undefined) { setError(true); return false; }
      let preservedUrl: string | null = null;
      if (standalone) {
        preservedUrl = await closeDetachedBrowser();
        if (!mounted.current || token !== revision.current || state.current.blocked || obscured()) return false;
        const still = await hasDetachedBrowser();
        if (still) {
          setError(true);
          setNotice('Close the separate Browser Workspace window and try again.');
          return false;
        }
      }
      flushSync(() => {
        setError(false);
        setMode(old => old === 'expanded' ? old : 'split');
      });
      if (focus) addressInput.current?.focus();
      const ok = await syncSurface(true, focus);
      if (!ok) {
        if (mounted.current && token === revision.current && !obscured()) {
          setError(true);
          setNotice(placementNotice);
        }
        return false;
      }
      if (preservedUrl) await navigateDockTo(preservedUrl);
      return true;
    });
  }

  useLayoutEffect(() => {
    // A late response stays cancelled even if the dock is visible again.
    if (dockInterrupted(state.current, { visible, blocked })) interrupt();
    state.current = { visible, blocked, showing, mode };
    if (!showing) {
      drag.current = null;
      if (returnFocus.current) launchButton.current?.focus();
      returnFocus.current = false;
    }
    void enqueue(() => syncSurface(), true);
  }, [visible, blocked, showing, mode, sidebarCollapsed, width, available]);

  useLayoutEffect(() => {
    mounted.current = true;
    const main = root.current!.previousElementSibling!;
    const measure = () => {
      setAvailable(window.innerWidth - main.getBoundingClientRect().left);
      void enqueue(() => syncSurface(), true);
    };
    measure();
    const unregister = registerBrowserDock({ open, close });
    // The backend's typed Close bypasses this controller. Do not let the
    // next resize or visibility change recreate a deliberately closed dock.
    let active = true;
    const closed = listen('unoone:browser-dock-closed', () => {
      if (!active || state.current.mode === 'closed') return;
      revision.current++; placed.current = ''; forget();
      setNavigating(false); setNotice(''); setAddress(''); setError(false); setMode('closed');
      window.dispatchEvent(new Event('unoone:browser-workspace-changed'));
    }).catch(() => undefined);
    const observer = new ResizeObserver(measure);
    observer.observe(main);
    observer.observe(surface.current!);
    // Native children sit above HTML dialogs regardless of CSS stacking order.
    let covered = obscured();
    const checkCover = () => {
      const next = obscured();
      if (next !== covered) {
        covered = next;
        if (covered) interrupt();
        measure();
      }
    };
    const overlays = new MutationObserver(checkCover);
    overlays.observe(document.body, { subtree: true, childList: true, attributes: true,
      attributeFilter: ['open', 'hidden', 'aria-modal', 'role', 'style', 'class'] });
    document.addEventListener('visibilitychange', checkCover);
    const reposition = (event: Event) => {
      const target = event.target;
      if (state.current.showing && (target === document ||
          (target instanceof window.Element && target.contains(surface.current)))) measure();
    };
    document.addEventListener('scroll', reposition, true);
    document.addEventListener('transitionend', reposition, true);
    document.addEventListener('animationend', reposition, true);
    window.addEventListener('resize', measure);
    return () => {
      forgetReads();
      mounted.current = false;
      revision.current++;
      active = false; void closed.then(off => off?.());
      unregister();
      observer.disconnect();
      overlays.disconnect();
      document.removeEventListener('scroll', reposition, true);
      document.removeEventListener('transitionend', reposition, true);
      document.removeEventListener('animationend', reposition, true);
      window.removeEventListener('resize', measure);
      document.removeEventListener('visibilitychange', checkCover);
      if (state.current.mode !== 'closed') {
        hideNow(false);
        void enqueue(() => native('close'));
      }
    };
  }, []);

  useLayoutEffect(() => {
    if (!showing) return;
    const escape = (e: KeyboardEvent) => {
      if (blocked || obscured()) return;
      if (e.key === 'Escape' && moreOpen) {
        e.preventDefault();
        setMoreOpen(false);
        return;
      }
      const action = dockShortcut(e, !!root.current?.contains(document.activeElement), !!drag.current,
        document.activeElement === addressInput.current && addressInput.current?.value !== lastObserved.current);
      if (!action) return;
      e.preventDefault();
      if (downloads && action !== 'cancel-resize') {
        setDownloads(false);
        if (action !== 'address') { moreButton.current?.focus(); return; }
      }
      if (historyOpen && action !== 'cancel-resize') {
        setHistoryOpen(false);
        if (action !== 'address') { moreButton.current?.focus(); return; }
      }
      if (action === 'address') {
        addressInput.current?.focus();
        addressInput.current?.select();
      } else if (action === 'discard') {
        edits.current++;
        setAddress(lastObserved.current);
        setNotice(lastObserved.current ? 'Last observed address restored.' : 'Address cleared.');
      } else if (drag.current) {
        setPreferred(drag.current.width);
        drag.current = null;
      } else if (mode === 'expanded' && !compact) {
        setMode('split');
      } else {
        collapse();
      }
    };
    window.addEventListener('keydown', escape);
    return () => window.removeEventListener('keydown', escape);
  }, [showing, blocked, mode, compact, historyOpen, downloads, moreOpen]);

  // Observe link clicks, redirects and agent navigation without reading page
  // content. Never replace an unsent draft or let a late read cross teardown.
  useLayoutEffect(() => {
    if (!showing || switching || navigating || tooSmall) return;
    let stopped = false, busy = false;
    const refresh = async () => {
      if (busy || !pin.current || !placed.current || obscured()) return;
      const token = revision.current, sample = observation.current;
      busy = true;
      try {
        void refreshReads(pin.current).catch(()=>{});
        const value = await invoke<string | null>('browser_dock', { action: 'url', pin: pin.current });
        if (stopped || token !== revision.current || sample !== observation.current || !placed.current || obscured()) return;
        const current = webAddress(value);
        const dirty = addressInput.current?.value !== lastObserved.current && edits.current !== unconfirmed.current;
        if (!current) {
          if (lastObserved.current) {
            lastObserved.current = '';
            if (!dirty) setAddress('');
            setNotice('Current address unavailable. Check the page.');
          }
          return;
        }
        if (current === lastObserved.current) {
          setNotice(msg=>msg==='Automatic refresh unavailable. Use Check URL.'?'':msg);
          return;
        }
        observe(current);
        if (!dirty) setAddress(current);
        setNotice(dirty ? 'Page changed. Esc in the field restores its address.' : 'Page address updated.');
      } catch {
        if (!stopped && token === revision.current && sample === observation.current && !obscured()) {
          setNotice('Automatic refresh unavailable. Use Check URL.');
        }
      }
      finally { busy = false; }
    };
    const timer = window.setInterval(refresh, 1500);
    return () => { stopped = true; window.clearInterval(timer); };
  }, [showing, navigating, switching, tooSmall]);

  async function selectTab(action: 'add' | 'switch' | 'remove', destination:Tab) {
    if (switching || navigating || tooSmall || !pin.current || obscured()) return;
    const key = ++revision.current;
    observation.current++;
    setDownloads(false);setSwitching(true); setHistoryOpen(false); setNotice('');
    const current = () => mounted.current && key === revision.current && state.current.showing && !obscured();
    await enqueue(async () => {
      const rect = surface.current && dockRect(surface.current.getBoundingClientRect(), window.innerWidth, window.innerHeight);
      const old = pin.current;
      if (!rect || !old || !current()) return false;
      try {
        const next = await changeTab(action, old, rect, current, destination);
        // A collapse during native selection still commits the new pin. A
        // close forgets it and the ordered cleanup destroys all children.
        if (!mounted.current || pin.current !== old) return false;
        observation.current++;
        saved.current[old.tab] = {address, observed:lastObserved.current, history, review:reviewRedirect,
          pending:unconfirmed.current === edits.current};
        if (action === 'remove') { delete saved.current[old.tab]; forgetReads(old.tab); }
        const restore = saved.current[next.tab];
        unconfirmed.current = restore?.pending ? edits.current : null;
        setReviewRedirect(restore?.review ?? false);
        pin.current = next; placed.current = current() ? 'pending' : '';
        lastObserved.current = restore?.observed ?? '';
        flushSync(() => {
          setSwitching(false);
          setAddress(restore?.address ?? ''); setHistory(restore?.history ?? []);
          setTab(next.tab);
          if (action==='add') setOpenTabs(oldTabs=>[...oldTabs,next.tab]);
          if (action==='remove') setOpenTabs(oldTabs=>oldTabs.filter(i=>i!==old.tab));
          setNotice(next.tab ? 'Manual tab · shares sign-ins. Agent inputs require Primary.' : 'Primary tab · agent target.');
        });
        if (current()) { addressInput.current?.focus(); return syncSurface(true); }
      } catch {
        if (current()) {
          await syncSurface(true);
          setNotice('Tab change unavailable. Wait for browser work to finish and retry.');
        }
      }
      return false;
    });
    if (mounted.current) setSwitching(false);
  }

  async function revokeAll() {
    const key=revision.current;
    setAuthorizing(true);
    const results=await Promise.allSettled(grants.map(revokeRead));
    if (mounted.current) {
      setAuthorizing(false);
      if (key===revision.current) setNotice(results.every(r=>r.status==='fulfilled') ? 'All AI page reads revoked.' : 'Revocation not confirmed. Close the dock.');
    }
  }

  async function toggleRead() {
    const bound=pin.current, key=revision.current;
    if (!bound || bound.tab!==tab || authorizing || switching || obscured()) return;
    const current=()=>mounted.current && key===revision.current && pin.current===bound && !!placed.current && state.current.showing && !obscured();
    setAuthorizing(true);
    try {
      if (grant) {
        await revokeRead(grant);
        if (current()) setNotice('AI page read permission revoked.');
      } else if (webAddress(address)===lastObserved.current && !reviewRedirect && !navigating && placed.current) {
        if (await grantRead(bound,address,()=>current() && lastObserved.current===address && addressInput.current?.value===address)) {
          setNotice('AI can read this page until navigation, hide or revocation.');
        }
      }
    } catch { if(current()) setNotice(grant?'Revocation not confirmed. Close the dock.':'Cannot enable access. Check URL and retry.'); }
    finally { if(mounted.current) setAuthorizing(false); }
  }

  // A stop request invalidates this operation even if the host later reports
  // success. Only a new observation may clear the review requirement.
  const operation = useRef<{draft:number | null} | null>(null);
  const stopPending = useRef(false);
  const [stopping, setStopping] = useState(false);
  async function stopLoading() {
    const bound=pin.current, token=revision.current;
    if (!bound || !showing || switching || blocked || obscured() || stopPending.current) return;
    const pending=operation.current;
    if (!pending) return;
    operation.current=null;
    if (pending.draft!==null) unconfirmed.current=pending.draft;
    setReviewRedirect(true);
    stopPending.current=true; setStopping(true);
    const ok=await invoke<boolean>('browser_dock',{action:'stop',pin:bound}).catch(()=>false);
    stopPending.current=false;
    if (mounted.current) setStopping(false);
    if(mounted.current && token===revision.current && pin.current?.generation===bound.generation) {
      setNotice(ok?'Stop requested. Check the current page.':'Stop not confirmed. Check the current page.');
    }
  }

  async function navigate(type: 'Navigate' | 'Back' | 'Forward' | 'Reload' | 'GetPageInfo') {
    if (authorizing || stopPending.current || switching || tooSmall || navigating || blocked || !showing || obscured()) return;
    const key = revision.current;
    const valid = () => operation.current===request && mounted.current && key === revision.current && state.current.showing && !state.current.blocked && !obscured();
    const draft = edits.current;
    const url = address.trim();
    if (type === 'Navigate' && !webAddress(url)) {
      addressInput.current?.focus();
      setNotice('Use a complete http or https address without sign-in details.');
      return;
    }
    const request={draft:type==='Navigate'?draft:null};
    operation.current=request;
    observation.current++;
    setNavigating(true); setNotice('');
    try {
      if (!await enqueue(async () => valid() && syncSurface(true)) || !valid()) return;
      if (!pin.current) return;
      const result = await invoke<BrowserActionResult>('browser_dock', {action:'operate', pin:pin.current,
        operation:type === 'Navigate' ? {type,url} : {type}});
      if (!valid()) return;
      const current = type === 'GetPageInfo' ? checkedAddress(result) : observedAddress(result);
      if (!current || (type === 'Navigate' && current !== webAddress(url))) {
        if (type === 'Navigate') unconfirmed.current = draft;
        setReviewRedirect(true);
      } else if (current) { unconfirmed.current = null; setReviewRedirect(false); }
      if (current) {
        observe(current);
        if (edits.current === draft) setAddress(current);
        else {
          setNotice('Address observed. Esc in the field restores it.');
          return;
        }
      }
      setNotice(type === 'GetPageInfo'
        ? current ? 'Page address observed.' : 'Address not confirmed. Check the page.'
        : navigationNotice(result, url, type));
    } catch { if (valid()) { setReviewRedirect(true); setNotice('Browser unavailable. Try Detach.'); } }
    finally {
      if (operation.current===request) operation.current=null;
      if (mounted.current && key === revision.current) setNavigating(false);
    }
  }

  function launch() {
    void ensureBrowserWorkspaceWindow();
  }
  return (
    <aside ref={root} aria-label="Browser workspace" className={`browser-dock ${showing ? 'open' : mode}${showing && expanded ? ' full' : ''}`}
      hidden={!visible || blocked || (!chat && mode === 'closed' && !error)}
      style={{ width: showing ? (expanded ? available : width) : undefined }}>
      {!showing && <button ref={launchButton} type="button" className="dock-launch" onClick={launch} disabled={blocked}
        aria-label={mode === 'collapsed' ? 'Restore browser' : 'Open browser'} title="Open browser">
        <svg width="17" height="17" viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true">
          <circle cx="10" cy="10" r="8"/><ellipse cx="10" cy="10" rx="3.5" ry="8"/><path d="M2 10h16"/>
        </svg>
        {mode === 'collapsed' && <span>Browser</span>}
      </button>}
      {visible && mode === 'collapsed' && <button type="button" title="Close browser" aria-label="Close browser" onClick={close}>×</button>}
      {error && <div role="alert">Browser unavailable. {showing &&
        <button type="button" onClick={() => void enqueue(() => syncSurface(true))}>Restore panel</button>}</div>}
      {showing && !expanded && <div className="dock-resizer" role="separator" aria-label="Browser width"
        aria-orientation="vertical" aria-valuemin={minDock} aria-valuemax={max} aria-valuenow={width}
        aria-controls="browser-dock-surface" tabIndex={0}
        onPointerDown={e => {
          if (e.button !== 0 || !e.isPrimary) return;
          e.currentTarget.setPointerCapture(e.pointerId);
          drag.current = { id: e.pointerId, x: e.clientX, width };
        }}
        onPointerMove={e => {
          const start = drag.current;
          if (start?.id === e.pointerId) setPreferred(dockLayout(available, start.width + start.x - e.clientX).width);
        }}
        onLostPointerCapture={() => { drag.current = null; }}
        onKeyDown={e => {
          const next = resizeDock(e.key, width, max, e.shiftKey ? 64 : 24);
          if (next !== undefined) { e.preventDefault(); setPreferred(next); }
        }} />}
      {showing && <div className="dock-toolbar">
        <strong>Browser</strong>
        <button type="button" title="Collapse browser" aria-label="Collapse browser"
          onClick={collapse}>−</button>
        {!compact && <button type="button" title={expanded ? 'Restore split view' : 'Expand browser'}
          aria-label={expanded ? 'Restore split view' : 'Expand browser'} onClick={() => setMode(expanded ? 'split' : 'expanded')}>{expanded ? '❐' : '□'}</button>}
        <button ref={moreButton} type="button" aria-label="More browser controls" aria-expanded={moreOpen} aria-controls="dock-more-menu"
          title="More browser controls" onClick={()=>setMoreOpen(open=>!open)}>···</button>
        <button type="button" title="Close browser" aria-label="Close browser" onClick={close}>×</button>
      </div>}
      {showing && moreOpen && <div className="dock-more-menu" id="dock-more-menu">
            <button type="button" aria-expanded={historyOpen} aria-controls="dock-history"
              onClick={() => {setMoreOpen(false);setDownloads(false);setHistoryOpen(open => !open);}}>History</button>
            <button type="button" aria-expanded={downloads} aria-controls="dock-download" disabled={switching}
              title="Page downloads blocked in dock · closing this panel requests cancellation" onClick={()=>{setMoreOpen(false);setHistoryOpen(false);setDownloads(old=>!old);}}>Downloads</button>
            <button type="button" title="Read the page address into the field without navigating"
              disabled={authorizing || blocked || navigating || switching || tooSmall} onClick={() => {setMoreOpen(false);void navigate('GetPageInfo');}}>Check URL</button>
            <button type="button" title="Close all dock tabs and open a separate browser window (pages reset)"
              disabled={blocked} onClick={() => {
                setMoreOpen(false);
                const token = revision.current;
                void enqueue(async () => token === revision.current && state.current.showing && detach(true));
              }}>Open in window ↗</button>
          </div>}
      {showing && <div className="dock-tabs" role="group" aria-label="Browser tabs">
        {([0,1,2,3] as const).map(i=>{
          const exists=openTabs.includes(i);
          const label=i===0?'Primary · agent':i===1?(exists?'Reference · manual':'+ Reference tab'):(exists?'':'+ ')+tabNames[i];
          return <button key={i} type="button" disabled={switching || navigating || tooSmall || tab===i || authorizing}
            aria-pressed={tab===i} data-read={grants.some(g=>g.tab===i)}
            title={i?'Manual tab · shares sign-ins · agent inputs stay on Primary':'Primary agent target'}
            onClick={()=>void selectTab(exists?'switch':'add',i)}>{label}</button>;
        })}
        {tab!==0 && <button type="button" aria-label={`Close ${tabNames[tab].toLowerCase()} tab`} disabled={switching || navigating || tooSmall || authorizing}
          onClick={()=>void selectTab('remove',0)}>×</button>}
      </div>}
      {showing && <div className="dock-read">
        <button type="button" aria-pressed={!!grant} disabled={authorizing || switching || (!grant && (navigating || tooSmall || reviewRedirect || !address || address!==lastObserved.current))}
          onClick={()=>void toggleRead()}>{grant?'Revoke AI read':'Allow AI read'}</button>
        {grants.some(g=>g.tab!==tab) && <button type="button" disabled={authorizing} onClick={()=>void revokeAll()}>Revoke all ({grants.length})</button>}
        <span title="This page only. Hiding the dock ends AI read access. No edit rights are added.">{tabNames[tab]} · page read {grant?'on':'off'}</span>
      </div>}
      {showing && <form className="dock-address" aria-label="Browser navigation" onSubmit={e=>{e.preventDefault();void navigate('Navigate');}}>
        {(['Back','Forward','Reload'] as const).map((action,i)=>action==='Reload' && navigating ? <button key="stop" type="button" title="Stop loading" aria-label="Stop loading" disabled={stopping || blocked || switching} onClick={()=>void stopLoading()}>■</button> : <button key={action} type="button" title={action} aria-label={action}
          disabled={authorizing || blocked || navigating || switching || tooSmall} onClick={()=>void navigate(action)}>{['←','→','↻'][i]}</button>)}
        <input disabled={switching} ref={addressInput} aria-label="Website address" aria-describedby="dock-status" inputMode="url"
          aria-keyshortcuts="Control+L Meta+L" title="Address (Ctrl+L) · Esc restores the last observed address"
          placeholder="https://…" spellCheck={false} autoComplete="off" value={address}
          onFocus={e => e.currentTarget.select()} onChange={e => {
            edits.current++;
            setAddress(e.target.value);
            setNotice('');
          }} />
        <button type="submit" disabled={authorizing || navigating || switching || blocked || tooSmall || !address.trim()}>Go</button>
        {lastObserved.current && address!==lastObserved.current && !switching && !navigating &&
          <button type="button" className="dock-restore" title="Restore last observed address without navigating"
            onClick={()=>{edits.current++;setAddress(lastObserved.current);addressInput.current?.focus();setNotice('Last observed address restored.');}}>
            Restore <bdi dir="ltr">{new URL(lastObserved.current).origin}</bdi>
          </button>}
        <span id="dock-status" role="status" aria-live="polite">{tooSmall ? 'Page hidden. Enlarge window or Detach.'
          : switching ? 'Changing tab…' : navigating ? 'Checking the page…' : reviewRedirect ? 'Destination not verified. Review the current address and use Check URL.' : notice || 'Address refreshes automatically. Check URL to inspect now.'}</span>
      </form>}
      {showing && downloads && <Download09 bind={()=>pin.current && placed.current && !switching && !tooSmall && !obscured()
        ? {pin:pin.current} : undefined}/>}
      {showing && historyOpen && <section className="dock-history" id="dock-history" aria-label="Session history">
        {pin.current && <SavedSites pin={pin.current} address={lastObserved.current} choose={s=>{edits.current++;setAddress(s);setHistoryOpen(false);addressInput.current?.focus();setNotice('Review this site, then press Go.');}}/>}
        <div><strong>Recent pages</strong>
          <button type="button" disabled={!history.length || navigating} onClick={() => {
            observation.current++; setHistory([]); setNotice('Dock history cleared.'); moreButton.current?.focus();
          }}>Clear history</button>
        </div>
        <p>Dock only · last 50 paths without queries or fragments. Select to edit, then Go. Clearing does not erase browser data or the Back list.</p>
        {!history.length && <p>No recent pages.</p>}
        {history.map(page => <div key={page}>
          <button type="button" title={page} disabled={navigating} onClick={() => {
            edits.current++; setAddress(page); setHistoryOpen(false); addressInput.current?.focus();
            setNotice('Review this path before pressing Go.');
          }}><bdi dir="ltr">{page}</bdi></button>
          <button type="button" aria-label={`Remove ${page}`} disabled={navigating} onClick={() => {
            observation.current++; setHistory(old => old.filter(item => item !== page)); moreButton.current?.focus();
          }}>×</button>
        </div>)}
      </section>}
      <div ref={surface} id="browser-dock-surface" hidden={!showing} />
    </aside>
  );
}
