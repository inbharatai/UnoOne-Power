import {useEffect,useState} from 'react';
import {listen} from '@tauri-apps/api/event';
import {invoke} from '@tauri-apps/api/core';

type Review={
  id:string;desktop_review?:boolean;previous_exchange?:boolean;provider:string;model:string;maximum:number|null;payload:string;image_destination?:string|null;local_observation?:string|null;
  reported_input_tokens?:number|null;reported_output_tokens?:number|null;
  provider_managed_output?:boolean;cost_unknown:boolean;input_bytes_limit:number|null;input_token_limit:number|null;output_token_limit:number|null;
};
const positive = (v: unknown, max: number): v is number =>
  typeof v === 'number' && Number.isSafeInteger(v) && v > 0 && v <= max;
export function validBridgeReview(r: Review): boolean {
  if (!r || !r.id || !r.provider || !r.model || typeof r.payload !== 'string' || !r.payload.trim()
      || !positive(r.input_bytes_limit,131072) || r.maximum!==null || r.cost_unknown!==true) return false;
  if (r.local_observation!=null && (typeof r.local_observation!=='string' || !r.local_observation.trim() || r.local_observation.length>2048 || r.provider_managed_output===true)) return false;
  if ([r.reported_input_tokens,r.reported_output_tokens].some(v=>v!=null && !positive(v,Number.MAX_SAFE_INTEGER))) return false;
  if (r.desktop_review === true) {
    if (r.image_destination!=null || r.previous_exchange || r.local_observation!=null ||
        !['openrouter','ollama_cloud','sarvam'].includes(r.provider) ||
        new TextEncoder().encode(r.payload).length>r.input_bytes_limit!) return false;
    try {
      const body=JSON.parse(r.payload);
      if (body?.model!==r.model || body.stream!==false || !Array.isArray(body.messages) ||
          body.messages[0]?.role!=='user' || !Array.isArray(body.tools) || !body.tools.length || 'attachments' in body) return false;
      return r.provider_managed_output===true
        ? r.output_token_limit===null && !('max_tokens' in body) && !('max_completion_tokens' in body)
        : positive(r.output_token_limit,0xffff_ffff) && (body.max_tokens??body.max_completion_tokens)===r.output_token_limit
          && (r.reported_output_tokens==null || r.output_token_limit<=r.reported_output_tokens);
    } catch {return false;}
  }
  if (r.image_destination != null) {
    if (r.provider !== 'openrouter' || r.provider_managed_output !== true || r.output_token_limit !== null ||
        r.local_observation != null || typeof r.image_destination !== 'string' || !r.image_destination.trim() ||
        r.input_bytes_limit !== 8192) return false;
    try {
      const body = JSON.parse(r.payload);
      return body?.model === r.model && typeof body.prompt === 'string' && !!body.prompt.trim()
        && new TextEncoder().encode(body.prompt).length <= 8192 && body.response_format === 'b64_json'
        && positive(body.n, 4) && Object.keys(body).every(k =>
          ['model','prompt','n','response_format','aspect_ratio','resolution'].includes(k));
    } catch {return false;}
  }
  if (r.provider_managed_output===true) {
    if (r.output_token_limit!==null || !['openrouter','ollama_cloud','sarvam'].includes(r.provider)) return false;
    try {
      const body=JSON.parse(r.payload);
      return body?.model===r.model && body.stream===false && !('max_tokens' in body) && !('max_completion_tokens' in body)
        && Array.isArray(body.messages) && body.messages.length===1 && body.messages[0]?.role==='user'
        && typeof body.messages[0]?.content==='string' && !!body.messages[0].content.trim()
        && !('tools' in body) && !('attachments' in body);
    } catch {return false;}
  }
  return positive(r.output_token_limit,0xffff_ffff) && (r.reported_output_tokens==null || r.output_token_limit<=r.reported_output_tokens);

}
// A prior pair is explicitly flagged and displayed. The backend owns
// both the one-time request and the exact bytes. The UI returns only a vote.
export function CloudReview(){
 const [item,setItem]=useState<Review|null>(null);
 const [error,setError]=useState(false);
 useEffect(()=>{
   let alive=true;
   const start=listen<Review>('unoone:cloud-review',({payload})=>{
     if(!alive)return;
     if (!validBridgeReview(payload)) {
        setItem(null);
       setError(true);
       return;
     }
     setError(false); setItem(payload);
   });
   const end=listen<string>('unoone:cloud-review-end',({payload})=>{
     if(alive)setItem(old=>old?.id===payload?null:old);
   });
   return ()=>{alive=false; for(const sub of [start,end])void sub.then(remove=>remove()).catch(()=>{});};
 },[]);
 if(!item)return error?<div role="alert">No cloud approval was confirmed. Check task status.</div>:null;
 async function vote(id:string,allow:boolean,reuse=false){
   setItem(null);
   try{
     const args = reuse ? {id,allow,reuse:true} : {id,allow};
     if(!await invoke<boolean>('decide_cloud_once',args))setError(true);
   }catch{setError(true);}
 }
 return <section role="alertdialog" aria-label="Cloud inference request" style={{padding:'16px',border:'1px solid var(--accent)',borderRadius:12,background:'var(--bg-secondary)'}}>
  <strong>Send this step to {item.provider==='ollama_cloud'?'Ollama Cloud (ollama.com)':item.provider} · {item.model}?</strong>
  <p>Your provider bills this API key directly. Check your account for charges. Usage is reported after the request.</p>
  {item.image_destination ? <p>Generate {JSON.parse(item.payload).n} image(s) and save new files in <strong>{item.image_destination}</strong>. Review the image prompt and any prior text below before approving.</p>
    : item.provider_managed_output ? <p>Output: provider default. No output token count requested by UnoOne.</p>
    : <p>Requested output: up to {item.output_token_limit!.toLocaleString()} tokens. This is the request, not the model maximum.</p>}
  {item.cost_unknown && <p>Approved input allowance: {item.input_bytes_limit!.toLocaleString()} bytes.</p>}
  <p>Provider-listed model limits · input: {item.reported_input_tokens?.toLocaleString() ?? 'not reported'} · output: {item.reported_output_tokens?.toLocaleString() ?? 'not reported'} (tokens). Not account quota.</p>
  {item.local_observation && <p><strong>Local action and disclosure:</strong> {item.local_observation}</p>}
  {item.previous_exchange===true && <p><strong>Includes the previous question and answer from this chat.</strong> Check the text below before sharing it with this provider.</p>}
  {item.desktop_review && <p><strong>Share this desktop result?</strong> The request may contain private screen text or window titles. Review it below. You can allow this step once, or explicitly reuse this exact reviewed result for this task. Declining stops this step and leaves earlier actions in place.</p>}
  <details open={item.desktop_review===true || !!item.local_observation || !!item.image_destination || item.previous_exchange===true}><summary>{item.local_observation ? 'Review the exact first provider request' : 'Review the exact request'}</summary><pre style={{whiteSpace:'pre-wrap',overflowWrap:'anywhere',maxHeight:'24vh',overflow:'auto'}}>{item.payload}</pre></details>
  <div style={{display:'flex',gap:10,marginTop:10,flexWrap:'wrap'}}>
   <button className="btn btn-secondary" onClick={()=>void vote(item.id,false)}>Don't send</button>
   <button className="btn btn-primary" onClick={()=>void vote(item.id,true)}>Allow once</button>
   {item.desktop_review && <button className="btn btn-secondary" onClick={()=>void vote(item.id,true,true)}>Reuse this exact result for this task</button>}
  </div>
 </section>;
}
