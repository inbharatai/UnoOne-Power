import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { readFileSync } from 'node:fs';
import ts from 'typescript';
import React, { act } from 'react';

const require = createRequire(import.meta.url);
const { JSDOM } = createRequire(resolve(process.env.ASSISTANT_TEST_TOOL_ROOT, 'package.json'))('jsdom');
const source = readFileSync(new URL('../src/components/LocalConnections.tsx', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, { compilerOptions: {
  module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX,
}});

test('offline owner review: no automatic reads, confirmed edits only and inert file preview', async t => {
  const dom = new JSDOM('<main></main>');
  globalThis.window = dom.window;
  globalThis.document = window.document;
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const { createRoot } = require('react-dom/client');
  const root = createRoot(document.querySelector('main'));
  t.after(async () => { await act(() => root.unmount()); dom.window.close(); });
  const calls = [];
  async function invoke(command, args) {
    calls.push([command,args]);
    if (command === 'whatsapp_local_review') return {revision:'a',lines:['excerpt'],saved:true,active:false};
    if (command === 'web_conn_local_review') return [{site:'fixture.invalid',status:'disconnected',evidence:'none',revision:'b',monitor:true}];
    throw Error('unexpected IPC');
  }
  let lock; const mod = {};
  new Function('require','exports',outputText)(id => id === '@tauri-apps/api/core' ? {invoke} : id==='@tauri-apps/api/event'?{listen:async(name,fn)=>{assert.equal(name,'unoone-session-locked');lock=fn;return ()=>{lock=null;};}}:require(id), mod);
  await act(() => root.render(React.createElement(mod.LocalConnections)));
  const button = label => [...document.querySelectorAll('button')].find(b => b.textContent === label);
  const click = label => act(async () => { button(label).click(); });
  assert.equal(calls.length, 0);
  await click('Review saved history');
  await click('Clear excerpts…');
  await click('Cancel');
  assert.equal(calls.length, 1);
  await click('Forget vault link…');
  await click('Confirm local change');
  assert.deepEqual(calls[1],['whatsapp_local_review',{action:'forget',revision:'a',confirmed:true}]);
  await click('Review saved websites');
  await click('Revoke saved alert preference…');
  assert.equal(calls.length,3);
  await click('Confirm local change');
  assert.deepEqual(calls[3],['web_conn_local_review',{action:'revoke',revision:'b',confirmed:true}]);
  let reads=0;
  const file = document.querySelector('input[type=file]');
  const fixture = {name:'export.txt',size:70000,arrayBuffer:async () => { reads++; return new TextEncoder().encode('<img>\nfixture').buffer; }};
  Object.defineProperty(file,'files',{value:[fixture]});
  await act(() => { file.dispatchEvent(new window.Event('change',{bubbles:true})); });
  assert.ok(button('Confirm and read once').disabled);
  await act(() => document.querySelector('input[type=checkbox]').click());
  await click('Confirm and read once');
  assert.equal(reads,0);
  fixture.size=13;
  await click('Confirm and read once');
  assert.equal(reads,1);
  assert.equal(document.querySelector('img'),null);
  assert.match(document.querySelector('pre').textContent,/<img>/);
  await click('Discard preview…');
  assert.ok(document.querySelector('pre'));
  await click('Confirm discard preview only');
  assert.equal(document.querySelector('pre'),null);
  assert.equal(calls.length,4);
  await act(async()=>lock());
  assert.doesNotMatch(document.body.textContent,/fixture.invalid|excerpt\n/);assert.equal(calls.length,4);
});
