import type { DockPin } from './dockHost';

export type Offer = { id:string; path:string; url:string };
export type Receipt = { id:string; bytes:number; sha256:string };
export type Progress = { received:number; total:number|null };
export type Request = {kind:'review'; url:string; name?:string} | {kind:'start'|'progress'|'cancel'; id:string};
export function downloadArgs(pin:DockPin, download:Request) {
  return {action:'download', pin, download};
}
export function matchesReceipt(receipt:Receipt, offer:Offer) {
  return receipt?.id===offer.id && Number.isSafeInteger(receipt.bytes) && receipt.bytes>0 && receipt.bytes<=2097152 && /^[a-f0-9]{64}$/.test(receipt.sha256);
}
export function progressLabel(p:Progress) {
  return `${p.received.toLocaleString()}${p.total ? ' / '+p.total.toLocaleString() : ''} bytes`;
}
