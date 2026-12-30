import { useEffect,useRef,useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type {DockPin} from '../lib/dockHost';
type Sites={revision:string;origins:string[]};
export function SavedSites({pin,address,choose}:{pin:DockPin;address:string;choose:(s:string)=>void}){
 const [sites,setSites]=useState<Sites>();const [note,setNote]=useState('');const [busy,setBusy]=useState(false);
 const ticket=useRef(0);
 function request(kind:'list'|'save'|'remove',origin?:string){
  const id=++ticket.current;setBusy(true);setNote('');
  void invoke<Sites>('browser_dock',{action:'sites',pin,sites:kind==='list'?{kind}:{kind,origin,revision:sites?.revision}}).then(row=>{
   if(id!==ticket.current)return;
   if(!Array.isArray(row?.origins)||typeof row?.revision!=='string')throw Error();
   setSites(row);if(kind!=='list')setNote(kind==='save'?'Saved in this vault.':'Removed from this vault.');
  }).catch(()=>{if(id===ticket.current){setSites(undefined);setNote('Site list unavailable or changed. Reopen History to check.');}}).finally(()=>{if(id===ticket.current)setBusy(false)});
 }
 useEffect(()=>{request('list');return ()=>{ticket.current++};},[pin.tab,pin.generation]);
 let current='';try{const url=new URL(address);if(url.protocol==='https:'&&!url.username&&!url.password)current=url.origin;}catch{/* No observed document. */}
 return <section aria-label="Saved sites"><strong>Saved sites</strong><p>Private to your vault. Only the site address is saved, never a path, query or sign-in. Selecting a site fills the address bar only.</p>
 {sites&&current&&!sites.origins.includes(current)&&<button type="button" disabled={busy} onClick={()=>request('save',current)}>Save {current}</button>}
 {sites?.origins.map(s=><div key={s}><button type="button" disabled={busy} onClick={()=>choose(s)}>{s}</button><button type="button" disabled={busy} aria-label={'Forget '+s} onClick={()=>request('remove',s)}>Forget</button></div>)}
 <p role="status">{note}</p></section>
}
