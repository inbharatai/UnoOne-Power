// Fixed, unprivileged WebView2 targets. Only the trusted native host can
// place the HWND, issue a new selection generation, or dispatch navigation.
import { WebviewWindow } from '@tauri-apps/api/webviewWindow';
import { invoke } from '@tauri-apps/api/core';
const labels = ['browser-dock', 'browser-dock-reference', 'browser-dock-3', 'browser-dock-4'] as const;
export const tabNames = ['Primary','Reference','Workspace 3','Workspace 4'] as const;
export type Tab = 0 | 1 | 2 | 3;
export type DockPin = {tab: Tab; generation: number};
type Rect = {x:number;y:number;width:number;height:number};
function valid(p: DockPin, tab: number) {
  return p?.tab === tab && Number.isSafeInteger(p.generation) && p.generation >= 0 && p.generation % 2 === 0;
}
async function create(tab: Tab, rect: Rect) {
  const child = new WebviewWindow(labels[tab], {url:'about:blank',title:'UnoOne Browser', visible:false,focus:false,
    decorations:false, resizable:false, skipTaskbar:true, width:rect.width,height:rect.height});
  const ready = await new Promise<boolean>(resolve=>{
    let expired=false;
    const timer=setTimeout(()=>{expired=true;resolve(false);},5000);
    void child.once('tauri://created',()=>{clearTimeout(timer);if(expired)void child.close().catch(()=>{});resolve(!expired);}).catch(()=>resolve(false));
    void child.once('tauri://error',()=>{clearTimeout(timer);resolve(false);}).catch(()=>resolve(false));
  });
  if (!ready) throw Error('Window unavailable');
  return child;
}
export async function placeDock(rect: Rect, current:()=>boolean, pin?:DockPin,
  onPrepared?: (selection: DockPin) => void) {
  try {
    let enabled = false;
    for (let attempt = 0; attempt < 10; attempt++) {
      enabled = await invoke<boolean>('browser_dock',{action:'enabled'});
      if (enabled || !current()) break;
      await new Promise(resolve => setTimeout(resolve, 150));
    }
    if (!enabled || !current()) return false;
    const view = await WebviewWindow.getByLabel(labels[pin?.tab ?? 0]);
    if (!current()) return false;
    if (!view) {
      if (pin) return false; // never resurrect a pinned target
      await create(0,rect);
    }
    if (!current()) return false;
    // Preparation may commit a hidden session during an interruption. Keep its
    // selection pin, but never submit a late show or reuse an old visibility epoch.
    // A freshly created hidden dock can take a moment to answer; retry only the
    // unpinned cold-open path so a transient probe miss never forces a detached window.
    let prepared: {pin:DockPin; visibility:number} | undefined;
    for (let attempt = 0; attempt < 5; attempt++) {
      prepared = await invoke<{pin:DockPin; visibility:number}>('browser_dock',{action:'prepare',pin});
      const result = prepared?.pin;
      if (result && valid(result,pin?.tab ?? 0) && (!pin || result.generation === pin.generation)
          && Number.isSafeInteger(prepared.visibility) && prepared.visibility >= 0) break;
      if (pin) break;
      await new Promise(resolve => setTimeout(resolve, 150));
    }
    if (!prepared) return false;
    const result = prepared.pin;
    const visibility = prepared.visibility;
    if (!valid(result,pin?.tab ?? 0) || (pin && result.generation !== pin.generation)
        || !Number.isSafeInteger(visibility) || visibility < 0) return false;
    // Preparation owns the native binding even if the layout pass fails.
    // Retain the pin without granting reads. Reuse only this visibility epoch.
    onPrepared?.(result);
    if (!current()) return result;
    const request = {action:'place',rect,pin:result,visibility,ratio:window.devicePixelRatio};
    const shown = await invoke<boolean>('browser_dock',request);
    if (shown === true || !current()) return result;
    if (shown !== false) return false;
    // One more placement of the same child, never a second action or navigation.
    await new Promise(resolve => setTimeout(resolve, 80));
    if (!current()) return result;
    return await invoke<boolean>('browser_dock',request) === true || !current() ? result : false;
  } catch {return false;}
}
export async function changeTab(action:'add'|'switch'|'remove', pin:DockPin, rect:Rect, current:()=>boolean,
  destinationTab?:Tab) {
  if (destinationTab === undefined) {
    if (pin.tab>1 && action!=='remove') throw Error('Missing destination');
    destinationTab=action==='remove' || pin.tab===1 ? 0 : 1;
  }
  if (!labels[destinationTab] || destinationTab===pin.tab || (action==='add' && destinationTab===0) || (action==='remove' && destinationTab!==0)) throw Error('Invalid tab');
  let child: WebviewWindow | undefined;
  try {
    if (action === 'add') {
      if (await WebviewWindow.getByLabel(labels[destinationTab]) || !current()) throw Error('Tab already exists');
      child = await create(destinationTab,rect);
    }
    if (!current()) throw Error('Interrupted');
    const result = await invoke<DockPin>('browser_dock',{action, pin, destinationTab});
    if (!valid(result,destinationTab) || result.generation !== pin.generation+2) throw Error('Invalid selection');
    return result;
  } catch (error) {
    await child?.close().catch(()=>{});
    throw error;
  }
}

// Public snapshot is a UI hint only. The host checks the grant at every use.
export type ReadPin = Readonly<{tab:Tab;grant:number}>;
let pins: readonly ReadPin[]=[];
const listeners = new Set<()=>void>();
export function subscribeReadPins(listener:()=>void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}
export const readPins = () => pins;
function publish(next:readonly ReadPin[]) {
  pins=next;
  listeners.forEach(notify=>notify());
}
export function forgetReads(tab?:Tab) {
  const next=pins.filter(p=>tab!==undefined && p.tab!==tab);
  if (next.length!==pins.length) publish(next);
}
export async function refreshReads(pin:DockPin) {
  if (!pins.length) return;
  const before=pins;
  const live=await invoke<ReadPin[]>('browser_dock',{action:'reads',pin});
  // Polling can only remove grants, never issue or resurrect one.
  if (before!==pins || !Array.isArray(live)) return;
  const next=pins.filter(p=>live.some(q=>q.tab===p.tab && q.grant===p.grant));
  if (next.length!==pins.length) publish(next);
}
export async function revokeRead(readPin:ReadPin) {
  if (!await invoke<boolean>('browser_dock',{action:'revoke_read', readPin})) throw Error('Not revoked');
  if (pins.some(p=>p.tab===readPin.tab && p.grant===readPin.grant)) forgetReads(readPin.tab);
}
export async function grantRead(pin:DockPin,expectedUrl:string,current:()=>boolean) {
  const next=await invoke<ReadPin>('browser_dock',{action:'grant_read',pin,expectedUrl});
  if (next?.tab!==pin.tab || !Number.isSafeInteger(next.grant) || next.grant<=0) throw Error('Invalid grant');
  if (!current()) { await revokeRead(next); return false; }
  publish([...pins.filter(p=>p.tab!==pin.tab),next]);
  return true;
}
