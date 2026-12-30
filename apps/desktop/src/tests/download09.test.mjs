import test from 'node:test';
import assert from 'node:assert/strict';
import {createRequire} from 'node:module';
import {fileURLToPath} from 'node:url';
import {downloadArgs,matchesReceipt,progressLabel} from '../src/lib/download09.ts';
const pin={generation:4,tab:1};
const offer={id:'ticket',url:'https://example.org/hello.txt',path:'C:\\Granted\\UnoOne-ticket.txt'};
const receipt={id:'ticket',bytes:3,sha256:'a'.repeat(64)};
test('download accepts only matching complete digest receipts',()=>{
  assert.equal(matchesReceipt(receipt,offer),true);
  for(const bad of [{id:'old'}, {bytes:0}, {bytes:2097153},{bytes:0.1},{sha256:'not-a-hash'}]) assert.equal(matchesReceipt({...receipt,...bad},offer),false);
  assert.deepEqual(downloadArgs(pin,{kind:'start',id:offer.id}),{action:'download',pin,download:{kind:'start',id:'ticket'}});
  assert.equal(progressLabel({received:3,total:5}),'3 / 5 bytes');
  assert.equal(progressLabel({received:3,total:null}),'3 bytes');
});
const tools=process.env.CHAT_VIEW_TEST_TOOL_ROOT;
test('mounted: review cannot start a request, immutable consent, progress, cancellation and receipt', {skip:!tools}, async t=>{
  const require=createRequire(import.meta.url);
  const {JSDOM}=createRequire(tools+'/package.json')('jsdom');
  const dom=new JSDOM('<div id="mount"></div>',{pretendToBeVisual:true});
  const {window}=dom;globalThis.window=window;globalThis.document=window.document;
  globalThis.IS_REACT_ACT_ENVIRONMENT=true;
  const {act,createElement}=require('react');
  const root=require('react-dom/client').createRoot(document.querySelector('#mount'));
  const {mockIPC,clearMocks}=require('@tauri-apps/api/mocks');
  t.after(async()=>{await act(async()=>root.unmount());clearMocks();window.close();});
  const build=await require('esbuild').build({entryPoints:[fileURLToPath(new URL('../src/components/Download09.tsx',import.meta.url))],bundle:true,write:false,platform:'node',jsx:'automatic',external:['react','react/*']});
  const mod={exports:{}};
  new Function('require','module',build.outputFiles[0].text)(require,mod);
  let tick,gate=Promise.withResolvers();const calls=[];
  window.setInterval=fn=>{tick=fn;return 1;};window.clearInterval=()=>{tick=null;};
  mockIPC((cmd,request)=>{
    assert.equal(cmd,'browser_dock');assert.deepEqual(request.pin,pin);assert.equal(request.action,'download');
    calls.push(request.download);
    switch(request.download.kind){
      case 'review':return offer;
      case 'start':return gate.promise;
      case 'progress':return {received:2,total:3};
      case 'cancel':gate.reject('Cancelled');return true;
    }
    throw Error(cmd);
  });
  await act(async()=>root.render(createElement(mod.exports.Download09,{bind:()=>({pin})})));
  const click=label=>act(async()=>[...document.querySelectorAll('button')].find(b=>b.textContent===label).click());
  const field=document.querySelector('input');
  await act(async()=>{Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype,'value').set.call(field,offer.url);field.dispatchEvent(new window.Event('input',{bubbles:true}));});
  assert.equal(calls.length,0);await click('Review download');
  assert.deepEqual(calls,[{kind:'review',url:offer.url}]);assert.equal(document.querySelector('input'),null);assert.ok(document.body.textContent.includes(offer.path));
  await click('Download and save');assert.deepEqual(calls.at(-1),{kind:'start',id:offer.id});
  await act(async()=>tick());assert.match(document.body.textContent,/2 \/ 3 bytes/);
  await click('Cancel');assert.equal(calls.at(-1).kind,'cancel');assert.match(document.body.textContent,/Cancelled/);assert.equal(tick,null);
  gate=Promise.withResolvers();await click('Review download');await click('Download and save');
  await act(async()=>gate.resolve(receipt));assert.ok(document.body.textContent.includes(receipt.sha256));assert.equal(tick,null);
});
