// Stateless renderer adapter. The host owns (document, plan, index); never load a plan from page text.
(function inspect(q) {
 'use strict';
 const fail = reason => JSON.stringify({ok:false,reason});
 const doc = {url:location.href,entry:window.navigation?.currentEntry?.id,epoch:performance.timeOrigin};
 if (window!==top || document.visibilityState!=='visible'||document.readyState!=='complete'||!doc.entry||
     ['url','entry','epoch'].some(k=>doc[k]!==q.doc[k])) return fail('document');
 if(document.querySelector('iframe,frame,dialog[open],[aria-modal=true],input[type=password],input[autocomplete=one-time-code],.g-recaptcha,.h-captcha,.cf-turnstile'))return fail('assistance');
 const clean=s=>String(s||'').trim().replace(/\s+/g,' ').toLowerCase();
 // Support simple nested native labels and explicit ID references. Never
 // fall through a broken association to a coincidental placeholder.
 const caption=(root,control)=>{
  const parts=[];
  const walk=n=>{
   if(n===control)return;
   if(n.nodeType===3){
    // The input may be visible even when its descriptive siblings are not.
    // Derive the same rendered key for *every* candidate before uniqueness.
    let parent=n.parentElement;
    while(parent&&getComputedStyle(parent).display==='contents')parent=parent.parentElement;
    if(parent?.checkVisibility({opacityProperty:true,visibilityProperty:true,contentVisibilityAuto:true})){
     const range=document.createRange();range.selectNodeContents(n);
     if(!clean(n.textContent)||[...range.getClientRects()].some(r=>r.width>0&&r.height>0))parts.push(n.textContent);
    }
    return;
   }
   if(n.nodeType!==1)return;
   if(n.matches('input,select,textarea,button,script,style,[hidden],[aria-hidden=true]'))return;
   for(const child of n.childNodes)walk(child);
  };
  walk(root);return clean(parts.join(''));
 };
 const label=e=>{
  if(e.hasAttribute('aria-labelledby')){
   const ids=e.getAttribute('aria-labelledby').trim().split(/\s+/);
   if(ids.length>8||new Set(ids).size!==ids.length)return '';
   const parts=[];
   for(const id of ids){
    if(!id)return '';
    const refs=document.querySelectorAll('#'+CSS.escape(id));
    if(refs.length!==1||refs[0]===e)return '';
    const text=caption(refs[0],e);if(!text)return '';parts.push(text);
   }
   return parts.join(' ');
  }
  if(e.hasAttribute('aria-label'))return clean(e.getAttribute('aria-label'));
  if(e.labels?.length)return e.labels.length===1?caption(e.labels[0],e):'';
  return clean(e.innerText||e.placeholder);
 };
 const inventory=()=>[...document.querySelectorAll('button,a[href],input:not([type=hidden]),textarea,select,[draggable=true],[role=region]')];
 const shown=e=>e.isConnected&&!e.matches(':disabled,[readonly]')&&!e.closest('[hidden],[inert],[aria-hidden=true],[aria-disabled=true],[aria-readonly=true]')&&e.checkVisibility({opacityProperty:true,visibilityProperty:true})&&e.getClientRects().length>0;
 const kind=e=>e.matches('select:not([multiple])')?'select':e.matches('textarea')?'text':e.matches('input')?(e.hasAttribute('type')&&e.getAttribute('type').toLowerCase()!==e.type?'unknown':e.type):e.matches('a')?'link':e.matches('button')?e.type:'object';
 const get=(name,type)=>{if(!clean(name))return null;const m=inventory().filter(e=>kind(e)===type&&label(e)===clean(name));return m.length===1&&shown(m[0])?m[0]:null};
 const hit=e=>{const b=e.getBoundingClientRect(),x=b.left+b.width/2,y=b.top+b.height/2,t=document.elementFromPoint(x,y);return b.width>=2&&b.height>=2&&!!t&&e.contains(t)};
 const result=o=>JSON.stringify({ok:true,...o});
 // Non-profile operations are available only to a host with its own explicit effect grant.
 if(q.operation){
  const a=q.operation,e=get(a.label,a.kind);if(!e)return fail('ambiguous');
  if(a.verb==='scroll'){if(q.apply)e.scrollIntoView({block:'center',behavior:'instant'});return result({reached:hit(e)})}
  if(!hit(e))return fail('covered');
  if(a.verb==='focus'&&['text','email','tel'].includes(a.kind)){if(q.apply)e.focus();return result({reached:document.activeElement===e})}
  if(a.verb==='activate'&&['button','link'].includes(a.kind)){
   if(a.kind==='link'&&(e.href!==a.url||new URL(e.href).origin!==location.origin||e.target||e.hasAttribute('download')))return fail('destination');
   if(q.apply)e.click();return result({sent:!!q.apply}); // never proof of the requested effect
  }
  if(a.verb==='drag'&&e.draggable){const dst=get(a.to,'object');if(!dst||!hit(dst))return fail('drop');
   if(dst===e)return fail('drop');
   if(q.apply){
    const dataTransfer=new DataTransfer();
    let point;
    // Drag listeners can synchronously replace either endpoint or open a modal.
    for(const [t,k] of [[e,'dragstart'],[dst,'dragenter'],[dst,'dragover'],[dst,'drop'],[e,'dragend']]){
     if(k!=='dragend'&&(!JSON.parse(inspect({...q,apply:false})).ok||
        get(a.label,a.kind)!==e||get(a.to,'object')!==dst))return fail('drag-drift');
     // A drop may consume the destination. Do not require it for cleanup,
     // but never send dragend into a different document or stale source.
     if(k==='dragend'&&(!e.isConnected||get(a.label,a.kind)!==e||
        !JSON.parse(inspect({...q,apply:false,operation:{...a,verb:'scroll'}})).ok))return fail('drag-drift');
     if(k!=='dragend'){
      const rect=t.getBoundingClientRect();
      point={clientX:rect.left+rect.width/2,clientY:rect.top+rect.height/2};
     }
     const allowed=t.dispatchEvent(new DragEvent(k,{bubbles:true,cancelable:k!=='dragend',dataTransfer,...point}));
     if(k==='dragstart'&&!allowed||k==='dragover'&&allowed)return fail('drop-refused');
    }
   }
   return result({sent:!!q.apply})}
  return fail('operation');
 }
 const plan=q.plan;if(!Array.isArray(plan)||!plan.length||plan.length>16)return fail('plan');
 // Only the host supplies a frontier. A pending suffix is neither observed
 // nor verified. Never defer ambiguity, invalid data or a stale prefix.
 const incremental=Number.isInteger(q.frontier)&&q.frontier>=0&&q.frontier<=plan.length;
 if(incremental&&q.index!==undefined&&q.index!==q.frontier)return fail('order');
 const rows=[],controls=inventory();
 let trigger=false,observed=plan.length,owner;
 const phone=s=>/^\+?[0-9 ()-]+$/.test(s)&&/\d/.test(s)?s.replace(/[ ()-]/g,''):null;
 for(const [i,a] of plan.entries()){
  if(!clean(a.label)||!['text','email','tel','checkbox','radio','select','date','number','range'].includes(a.kind))return fail('target');
  const candidates=controls.filter(e=>kind(e)===a.kind&&label(e)===clean(a.label));
  const e=candidates[0];
  const defer=incremental&&trigger&&i>=q.frontier&&!!owner&&(!q.verifyOnly||i>q.frontier);
  if(controls.some(c=>kind(c)==='unknown'&&label(c)===clean(a.label)))return fail('target');
  if(candidates.length>1||e?.indeterminate)return fail('target');
  if(e){
   if(!i)owner=e.form;
   if(rows.some(r=>r.e===e)||owner!==e.form)return fail('mixed');
   if(a.kind==='radio'&&e.name&&rows.some(r=>r.e?.type==='radio'&&r.e.name===e.name))return fail('radio-conflict');
  }
  if(!e||!shown(e)){
   if(!defer||e?.matches('[readonly],[aria-readonly=true]')||
      !e&&controls.some(c=>label(c)===clean(a.label)))return fail('target');
   observed=Math.min(observed,i);rows.push({e,match:()=>false});continue;
  }
  let v=a.value;
  if(['range','number'].includes(a.kind)&&! /^-?\d+(?:\.\d+)?$/.test(v))return fail('validation');
  if(a.kind==='select'){
   const options=[...e.options].filter(o=>!o.matches(':disabled')&&!o.hidden&&!o.closest('optgroup[hidden]')&&(o.value===v||o.label.trim()===v));
   if(!options.length&&defer){observed=Math.min(observed,i);rows.push({e,match:()=>false});continue}
   if(options.length!==1)return fail('options');v=options[0].value;
   if([...e.options].filter(o=>o.value===v).length!==1)return fail('duplicate');
   const test=e.cloneNode(true);test.value=v;if(!test.validity.valid)return fail('validation');
  }
  const toggle=['checkbox','radio'].includes(a.kind);
  if(toggle&&(!['true','false'].includes(v)||a.kind==='radio'&&v!=='true'))return fail('toggle');
  if(a.kind==='checkbox'&&e.required&&v==='false')return fail('validation');
  if(!toggle&&a.kind!=='select'){
   const test=e.cloneNode(false);
   const accepts=s=>{
    if(e.maxLength>=0&&s.length>e.maxLength||s.length<e.minLength)return false;
    test.value=s;return test.value===s&&test.validity.valid;
   };
   if(!accepts(v)){
    // Only correct separators, before any input. Preserve + and leading zeroes.
    const compact=a.kind==='tel'&&phone(v);
    if(!compact||!accepts(compact))return fail('validation');v=compact;
   }
  }
  const equal=()=>e.value===v||a.kind==='tel'&&phone(v)!==null&&phone(e.value)===phone(v);
  const match=()=>e.isConnected&&(toggle?e.checked===(v==='true'):equal())&&
    (!e.willValidate||e.validity.valid)&&e.getAttribute('aria-invalid')!=='true';
  rows.push({e,match,toggle,v,name:e.name,type:e.type});
  if(toggle||a.kind==='select')trigger=true;
 }
 const matches=rows.map(r=>r.match());
 if(q.index!==undefined){
  const row=rows[q.index];if(q.index>=observed||!row||!matches.slice(0,q.index).every(Boolean))return fail('drift');
  const {e,toggle,v}=row;
  if(matches[q.index])return result({sent:false});
  if(q.verifyOnly)return fail('unresolved');
  // A failed validation is not permission to toggle away from the request.
  if(toggle&&e.checked===(v==='true'))return fail('validation');
  if(!hit(e)){
   const box=e.getBoundingClientRect();
   if(box.top>=innerHeight||box.bottom<=0||box.left>=innerWidth||box.right<=0)e.scrollIntoView({block:'center',behavior:'instant'});
   if(!hit(e)||get(plan[q.index].label,plan[q.index].kind)!==e)return fail('covered');
  }
  if(toggle)e.click();else {
   const proto=e instanceof HTMLSelectElement?HTMLSelectElement.prototype:e instanceof HTMLTextAreaElement?HTMLTextAreaElement.prototype:HTMLInputElement.prototype;
   Object.getOwnPropertyDescriptor(proto,'value').set.call(e,v);
   // Text editors often use InputEvent metadata to update their model.
   const text=['text','email','tel'].includes(plan[q.index].kind);
   e.dispatchEvent(text?new InputEvent('input',{bubbles:true,composed:true,inputType:'insertReplacementText',data:v}):new Event('input',{bubbles:true}));
   // Re-resolve the entire inventory after synchronous input handlers. Do
   // not emit a second event on a stale, relabelled or ambiguous field.
   const check=JSON.parse(inspect({...q,index:undefined}));
   if(!check.ok||!check.matches.slice(0,q.index+1).every(Boolean)||
      !hit(e)||rows.some(({e:original,name,type},i)=>i<observed&&(
       original.form!==owner||original.name!==name||original.type!==type||get(plan[i].label,plan[i].kind)!==original)))return fail('changed');
   e.dispatchEvent(new Event('change',{bubbles:true}));
  }
  return result({sent:true});
 }
 const form=rows[0].e.form;
 const valid=!q.whole||!!form&&[...form.elements].every(e=>!e.willValidate||e.validity.valid);
 return result({matches,valid:valid&&observed===plan.length,observed,visible:rows.map(r=>!!r.e&&hit(r.e))});
})
