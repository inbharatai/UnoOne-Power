import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import ts from 'typescript';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';

const req = createRequire(import.meta.url);
const { JSDOM } = createRequire(resolve(process.env.LOCAL_VAULT_TEST_TOOL_ROOT, 'package.json'))('jsdom');
const source = readFileSync(new URL('../src/components/SafeAccount.tsx', import.meta.url),'utf8');
const {outputText} = ts.transpileModule(source,{compilerOptions:{module:ts.ModuleKind.CommonJS,jsx:ts.JsxEmit.ReactJSX,target:ts.ScriptTarget.ES2022}});

test('local inspect, scoped actions, inert content, stale responses and disconnected revoke',async t=>{
  const dom = new JSDOM('<main></main>');
  Object.assign(globalThis,{window:dom.window,document:dom.window.document,IS_REACT_ACT_ENVIRONMENT:true});
  const root=createRoot(document.querySelector('main'));
  t.after(async()=>{await act(()=>root.unmount()); dom.window.close()});
  let lock, finish;
  const calls=[];
  const view={account:'owner@example.invalid',configured:true,binding:'session-one',pending:0,scopes:['mail'],required:['mail','calendar']};
  const disconnected={...view,account:null,scopes:[],configured:false};
  const answer={view,used:'mail',rows:['<img src=x>']};
  const replies=[{view},answer,()=>new Promise(r=>{finish=r}),{view:disconnected},{view:disconnected}];
  const mock={listen:async(_,cb)=>{lock=cb; return ()=>{}},invoke:async(name,{request})=>{
    assert.equal(name,'safe_account'); calls.push(request); const reply=replies.shift(); return typeof reply==='function'?reply():reply;
  }};
  const out={};
  new Function('require','exports',outputText)(name=>name.startsWith('@tauri-apps/')?mock:req(name),out);
  const button=s=>[...document.querySelectorAll('button')].find(b=>b.textContent.startsWith(s));
  const click=s=>act(async()=>button(s).click());
  await act(async()=>root.render(React.createElement(out.SafeAccount)));
  assert.deepEqual(calls,[]);
  await click('Inspect'); assert.ok(button('Primary').disabled);
  await click('Inbox'); assert.equal(document.querySelector('img'),null); assert.match(document.body.textContent,/Read with mail.*<img src=x>/);
  assert.deepEqual(calls,[{action:'inspect'},{action:'inbox',binding:'session-one'}]);
  await click('Inbox'); await act(async()=>{lock();finish(answer)});
  assert.doesNotMatch(document.body.textContent,/owner@|<img/);
  await click('Inspect'); assert.ok(button('Inbox').disabled);
  await click('Revoke'); assert.equal(calls.length,4);
  await click('Confirm'); assert.equal(calls.at(-1).action,'revoke');
  assert.match(document.body.textContent,/Google-side permission was not changed/);
});
