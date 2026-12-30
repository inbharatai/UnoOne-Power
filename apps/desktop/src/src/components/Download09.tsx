import {useLayoutEffect, useRef, useState} from 'react';
import {invoke} from '@tauri-apps/api/core';
import {downloadArgs, matchesReceipt, progressLabel, type Offer, type Progress, type Receipt, type Request} from '../lib/download09';
import type {DockPin} from '../lib/dockHost';

type Binding={pin:DockPin};
function send<T>(binding:Binding, request:Request) {
  return invoke<T>('browser_dock',downloadArgs(binding.pin,request));
}
export function Download09({bind}: {bind:()=>Binding|undefined}) {
  const [url,setUrl]=useState('');
  const [label,setLabel]=useState('');
  const [offer,setOffer]=useState<Offer>();
  const [progress,setProgress]=useState<Progress>();
  const [receipt,setReceipt]=useState<Receipt>();
  const [message,setMessage]=useState('');
  const [reviewing,setReviewing]=useState(false);
  const session=useRef<{binding:Binding;id?:string}|undefined>(undefined);
  useLayoutEffect(()=>()=>{
    const job=session.current;
    session.current=undefined;
    if(job?.id) void send(job.binding,{kind:'cancel',id:job.id}).catch(()=>{});
  },[]);
  const running=!!progress;
  useLayoutEffect(()=>{
    const job=session.current;
    if(!running || !job?.id)return;
    const id=job.id;
    let pending=false;
    const timer=window.setInterval(async()=>{
      if(pending)return;
      pending=true;
      try {
        const sample=await send<Progress>(job.binding,{kind:'progress',id});
        if(session.current===job)setProgress(sample);
      }catch{/* The Start reply, never a polling error, is authoritative. */}
      finally{pending=false;}
    },300);
    return ()=>window.clearInterval(timer);
  },[running]);
  async function review(){
    const binding=bind();
    if(!binding){setMessage('Enlarge the window or restore the tab first.');return;}
    if(session.current)return;
    const job:{binding:Binding;id?:string}={binding};session.current=job;
    setReviewing(true);setMessage('');setReceipt(undefined);
    try {
      const result=await send<Offer>(binding,{kind:'review',url,...(label ? {name:label}: {})});
      if(result?.url!==url || !result.id || !result.path)throw Error();
      if(session.current!==job){void send(binding,{kind:'cancel',id:result.id}).catch(()=>{});return;}
      job.id=result.id;setOffer(result);
    }catch(e){if(session.current===job){session.current=undefined;setMessage(typeof e==='string'?e:'Review unavailable.');}}
    finally{if(!session.current || session.current===job)setReviewing(false);}
  }
  async function start(){
    const job=session.current;
    const active=bind();
    if(!offer || !job || progress)return;
    if(!active || job.binding.pin.generation!==active.pin.generation || job.binding.pin.tab!==active.pin.tab){
      cancel();setMessage('Tab unavailable or changed. Restore it and review again.');return;
    }
    setProgress({received:0,total:null});setMessage('');
    try {
      const result=await send<Receipt>(job.binding,{kind:'start',id:offer.id});
      if(session.current!==job)return;
      if(!matchesReceipt(result,offer))throw Error();
      setReceipt(result);setMessage('Saved and verified · not opened');
    }catch(e){if(session.current===job){setOffer(undefined);setMessage(typeof e==='string'?e:'Save not confirmed. Check the destination.');}}
    finally{if(session.current===job){session.current=undefined;setProgress(undefined);}}
  }
  function cancel(){
    const job=session.current;
    if(job?.id) void send(job.binding,{kind:'cancel',id:job.id}).catch(()=>{});
    if(progress){setMessage('Cancellation requested. Waiting for final status…');return;}
    session.current=undefined;setOffer(undefined);setReceipt(undefined);setMessage('');
  }
  return <section className="dock-download" id="dock-download" aria-label="Public text download">
    <strong>Download public text</strong>
    {!offer ? <>
      <p>HTTPS TXT, CSV, TSV, MD or JSON · UTF-8 · 2 MiB max. Saved as .txt, never opened. No query, sign-in, cookies or redirects. Use a public link without secrets.</p>
      <input value={url} maxLength={2048} disabled={reviewing} spellCheck={false} autoComplete="off" aria-label="Public text URL" placeholder="https://example.org/file.txt" onChange={e=>{setUrl(e.target.value);setMessage('');}}/>
      <input value={label} maxLength={54} disabled={reviewing} spellCheck={false} autoComplete="off" aria-label="Optional file label" placeholder="Label (optional, e.g. travel_2027)" onChange={e=>setLabel(e.target.value)}/>
      <button type="button" disabled={reviewing || !url} onClick={()=>void review()}>Review download</button>
    </> : <>
      <p>From <bdi dir="ltr">{offer.url}</bdi></p><p>To <bdi dir="ltr">{offer.path}</bdi></p>
      {receipt ? <><p>{receipt.bytes.toLocaleString()} bytes · SHA-256 <code>{receipt.sha256}</code></p><button type="button" onClick={()=>{cancel();setUrl('');setLabel('');}}>New download</button></> : <>
        {progress ? <><progress aria-label="Download progress" max={progress.total || undefined} value={progress.total ? progress.received : undefined}/>{progressLabel(progress)}</> : <>
          <p>Contact this site and save unencrypted text to your granted workspace? Treat downloaded text as untrusted. Confirm within 60 seconds. Keep this panel open; closing it requests cancellation.</p>
          <button type="button" onClick={()=>void start()}>Download and save</button>
        </>}
        <button type="button" onClick={cancel}>Cancel</button>
      </>}
    </>}
    <div role="status">{message}</div>
  </section>;
}
