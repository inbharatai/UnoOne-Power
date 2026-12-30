import { useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';

export function LocalReference(){
  const generation=useRef(0);
  const [text,setText]=useState('');const [result,setResult]=useState('');const [busy,setBusy]=useState(false);
  const reset=()=>{++generation.current;setResult('');setBusy(false);};
  const lookup=async()=>{
    const id=++generation.current;setBusy(true);setResult('');
    try{const output=await invoke<string>('local_reference',{query:text.trim()});if(id===generation.current)setResult(output);}
    catch{if(id===generation.current)setResult('No verified result. Check the source and unlock this Vault before trying again.');}
    finally{if(id===generation.current)setBusy(false);}
  };
  return <section aria-label="Check local knowledge" style={{padding:16,border:'1px solid var(--border)',borderRadius:12}}>
    <h3>Check local knowledge</h3><p>Look up a current source or a reviewed default without a model. Nothing goes to Chat or an account.</p>
    <form onSubmit={e=>{e.preventDefault();if(!busy&&text.trim())void lookup();}} style={{display:'flex',flexWrap:'wrap',gap:8}}>
      <input aria-label="Local question" type="text" maxLength={512} style={{flex:'1 1 220px'}} value={text} onChange={e=>{reset();setText(e.target.value);}} placeholder="Ask about a saved source, or My units: kg or pounds" />
      <button type="submit" disabled={busy||!text.trim()} className="btn btn-primary">{busy?'Checking…':'Check locally'}</button>
      <button type="button" className="btn btn-secondary" onClick={()=>{reset();setText('');}}>Clear</button>
    </form><div style={{whiteSpace:'pre-wrap',overflowWrap:'anywhere'}} role="status">{result}</div>
  </section>;
}
