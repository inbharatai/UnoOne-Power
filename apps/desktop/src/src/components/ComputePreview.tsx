import { useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';

type Preview={ preview_only:true; execution_authorized:false;
  dataset:{candidates:number;corrections?:number;procedures?:number;reason?:string;quarantined?:number;exact_duplicates?:number;failed_gates?:string[]};
  smartvm:{worker_matches_manifest:boolean;capacity?:{fits:boolean}};
  lora:{registered:number};qlora:{backend:string;min_free_vram_gib:number;runtime:{hot_verified:boolean}} };
export function ComputePreview(){
  const [view,setView]=useState<Preview|null>(null);
  const [note,setNote]=useState('');const ticket=useRef(0);
  async function check(){
    const id=++ticket.current;setView(null);setNote('Checking local material…');
    try {
      const v=await invoke<Preview>('learning_compute_preview');
      if(!v?.preview_only||v.execution_authorized!==false||!v.dataset||!v.smartvm||!v.lora||!v.qlora?.runtime)throw Error();
      if(id===ticket.current){setView(v);setNote('Local inspection complete. No job started.');}
    } catch {if(id===ticket.current)setNote('Unable to check this Vault. Unlock and retry.');}
  }
  async function stopTraining(revoke:boolean){
    if(!window.confirm(revoke?'Revoke saved training consent? This does not stop a running job.':'Request cancellation of the active local training job?'))return;
    const id=++ticket.current;
    try{await invoke(revoke?'learning_training_consent_revoke':'learning_training_cancel');if(id===ticket.current)setNote(revoke?'Training consent revoked. Running jobs require separate cancellation.':'Cancellation requested. Recheck the job before retrying.');}
    catch{if(id===ticket.current)setNote('Could not confirm the change. Check whether the Vault is unlocked and a job exists.');}
  }
  return <details onToggle={e=>{if(!e.currentTarget.open){++ticket.current;setView(null);setNote('');}}}>
    <summary>Local learning and compute readiness</summary>
    <p>Count approved personal corrections and verified procedures. Inspect adapter and isolation prerequisites without exporting, training or executing anything.</p>
    <button className="btn btn-secondary" onClick={()=>void check()}>Check local readiness</button>
    <button className="btn btn-secondary" onClick={()=>void stopTraining(true)}>Revoke training consent</button>
    <button className="btn btn-secondary" onClick={()=>void stopTraining(false)}>Stop an active training job</button>
    <span role="status">{note}</span>
    {view && <dl>
      <dt>SILT · material only</dt><dd>{view.dataset.reason || `${view.dataset.candidates} candidates · ${view.dataset.procedures} procedures · ${view.dataset.corrections} corrections · ${view.dataset.quarantined} quarantined · ${view.dataset.exact_duplicates} exact duplicates.`} {view.dataset.failed_gates?.join(', ')}</dd>
      <dt>LoRA adapters</dt><dd>{view.lora.registered} registered. Registration is not approval to load.</dd>
      <dt>QLoRA · {view.qlora.backend}</dt><dd>{view.qlora.runtime.hot_verified?'Basic runtime files verified.':'Trainer not verified.'} Minimum free VRAM: {view.qlora.min_free_vram_gib} GiB. No training authorization.</dd>
      <dt>SmartVM · local isolation</dt><dd>{view.smartvm.worker_matches_manifest?'Worker matches its manifest.':'No matching worker verified.'} {view.smartvm.capacity?.fits?'Capacity check passed.':'Capacity not confirmed.'} No execution granted.</dd>
    </dl>}
  </details>;
}
