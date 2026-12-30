// Only for trusted, static HTML. This is a page-world observation, not an
// isolated execution world. Never pass the approval token or expected result
// text into the page. Readback has no mutation path or access to the plan.
(function (q) {
 'use strict';
 try {
  const upload=q.kind==='upload';
  if(upload && q.mode==='apply' && location.href!==q.source)return null;
  if(upload && (navigator.serviceWorker?.controller || document.querySelectorAll('input[type=file]').length!==1 ||
     document.querySelector('svg,math,template,link,style,[style],[contenteditable]')))return null;
  if(!upload && document.querySelector('input[type=file]'))return null;
  const entry=window.navigation?.currentEntry?.id, epoch=performance.timeOrigin;
  if(window!==top || document.visibilityState!=='visible' || document.readyState!=='complete' ||
     !entry || !(epoch>0) || location.protocol!=='https:' || document.characterSet!=='UTF-8' ||
     document.querySelector('base,iframe,frame,object,embed,script,dialog[open],[aria-modal=true],meta[http-equiv],input[type=password],input[autocomplete=one-time-code],.g-recaptcha,.h-captcha,.cf-turnstile')) return null;
  if(document.getElementsByTagName('*').length>1500) return null;
  for(const n of document.getElementsByTagName('*')) {
   if(n.localName.includes('-') || n.shadowRoot || n.hasAttribute('is') || n.getAttributeNames().some(a=>a.startsWith('on')))return null;
  }
  const matches=document.querySelectorAll('#'+CSS.escape(q.id));
  if(matches.length!==1)return null;
  const el=matches[0];
  const visible=e=>e.isConnected && !e.matches(':disabled') && !e.closest('[hidden],[inert],[aria-hidden=true],[aria-disabled=true]') &&
    e.checkVisibility({opacityProperty:true,visibilityProperty:true,contentVisibilityAuto:true}) && e.getClientRects().length>0;
  const b=el.getBoundingClientRect();
  if(!visible(el)||b.width<2||b.height<2||document.elementFromPoint(b.left+b.width/2,b.top+b.height/2)!==el||el.childElementCount)return null;
  const doc={url:location.href,entry,epoch};
  if(q.mode==='read') {
   if(!el.matches('h1,h2,h3,p,span,div,output,strong'))return null;
   const text=el.innerText;
   return text?.length<=160?JSON.stringify({doc,text}):null;
  }
  const label=el.innerText;
  if(!label?.trim()||label.length>96)return null;
  let destination;
  const fields=[];
  if(q.kind==='next') {
   if(!(el instanceof HTMLAnchorElement)||!el.hasAttribute('href')||el.target||el.hasAttribute('download')||el.hasAttribute('ping')||el.hasAttribute('attributionsrc'))return null;
   destination=el.href;
  } else if(q.kind==='submit'||upload) {
   if(!(el instanceof HTMLButtonElement)||el.type!=='submit'||el.name||el.matches('[form],[formaction],[formmethod],[formtarget],[formenctype],[formnovalidate],[command],[popovertarget]'))return null;
   const f=el.form;
   if(!f||f!==el.closest('form')||document.forms.length!==1||document.querySelector('[form],input[type=image]')||
      f.method!=='post'||!f.hasAttribute('action')||f.target||f.noValidate||f.hasAttribute('accept-charset')||f.enctype!==(upload?'multipart/form-data':'application/x-www-form-urlencoded'))return null;
   destination=f.action;
   for(const c of Object.getOwnPropertyDescriptor(HTMLFormElement.prototype,"elements").get.call(f)) {
    if(c===el)continue;
    if(!(c instanceof HTMLInputElement)||!(upload?c.type==='file':['text','email','tel','date','number'].includes(c.type))||!visible(c)||(!upload&&!c.validity.valid)||
       c.hasAttribute('dirname')||c.closest('datalist')||! /^[A-Za-z][A-Za-z0-9_-]{0,47}$/.test(c.name)||
       ['action','method','enctype','target','noValidate','matches','hasAttribute','elements','requestSubmit','submit'].some(k=>k===c.name||k===c.id) || fields.some(x=>x.name===c.name)||(!upload&&c.value.length>240) || fields.length>=12)return null;
    if(upload) {
     const r=c.getBoundingClientRect();
     if(c.files.length || c.matches('[multiple],[webkitdirectory],[directory],[capture]') ||
        c.accept!=='.txt'||r.width<2||r.height<2||document.elementFromPoint(r.left+r.width/2,r.top+r.height/2)!==c)return null;
    }
    fields.push({name:c.name,type:c.type,value:upload?'':c.value});
   }
   if(!fields.length||(upload?fields.length!==1:f.matches(':invalid')))return null;
  } else return null;
  if(new URL(destination).origin!==location.origin)return null;
  const raw=JSON.stringify({doc,label,destination,fields});
  if(q.mode==='preview')return raw;
  const key=Symbol.for('unoone.txt.receipt');
  if(upload && q.mode==='receipt') {
   const state=el[key];
   return raw===q.expected && state?.job===q.job ? state.status : null;
  }
  // Compare and dispatch in one synchronous task, without a selector retry.
  if(q.mode!=='apply'||raw!==q.expected||!Number.isSafeInteger(q.deadline)||Date.now()>=q.deadline)return null;
  if(upload) {
   // Reconstruct only the reviewed part, not the form or a live disk file.
   // No native submit, script handlers, ambient cookies or redirect following.
   if(destination!==q.endpoint || el[key]?.job===q.job || el[key]?.status==='pending' ||
      !/^[A-Za-z][A-Za-z0-9_-]{0,63}\.txt$/.test(q.name) || !q.text.trim() ||
      q.text.length>4096 || /[^\x20-\x7e\r\n\t]/.test(q.text))return null;
   const body=new FormData();
   body.append(fields[0].name,new File([q.text],q.name,{type:'text/plain'}));
   const state=el[key]={job:q.job,status:'pending'};
   fetch(destination,{method:'POST',body,mode:'same-origin',credentials:'omit',redirect:'error',
     cache:'no-store',referrerPolicy:'no-referrer',signal:AbortSignal.timeout(7000)})
    .then(r=>{
     const hash=r.headers.get('X-Received-SHA256');
     if(r.body)void r.body.cancel().catch(()=>{});
     state.status=r.status===200 && !r.redirected && r.url===destination && /^[a-f0-9]{64}$/.test(hash)?hash:'failed';
    }).catch(()=>{state.status='failed';});
  } else if(q.kind==='next')location.assign(destination);
  else HTMLFormElement.prototype.requestSubmit.call(el.form,el);
  return 'dispatched';
 } catch {return null;}
})
