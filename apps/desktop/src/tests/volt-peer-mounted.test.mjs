// UI-only synthetic peer status. No sockets or native pairing involved.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import React, { act } from 'react';
import { build } from 'esbuild';
import { mockIPC, clearMocks } from '@tauri-apps/api/mocks';

const require = createRequire(import.meta.url);
const tools = process.env.PERSONAL_TEST_TOOL_ROOT || process.env.CHAT_VIEW_TEST_TOOL_ROOT || fileURLToPath(new URL('../../../../../test-tools/', import.meta.url));
const { JSDOM } = createRequire(resolve(tools, 'package.json'))('jsdom');
const { outputFiles } = await build({
  entryPoints: [fileURLToPath(new URL('../src/components/PeerSyncPanel.tsx', import.meta.url))],
  define: { __LAB_CONTROLS__: 'false' }, bundle: true, write: false,
  platform: 'node', format: 'cjs', jsx: 'automatic', external: ['react'],
});
const mod = {};
new Function('require', 'module', outputFiles[0].text)(require, mod);
const { PeerSyncPanel } = mod.exports;
const peer = { version: 1, fingerprint: 'b'.repeat(64), replica_id: 'mock-peer', person_id: 'person', agent_id: 'agent' };
const snapshot = {
  peer, offer: null, revoked: false, received: 2, message: 'Local status',
  tasks: [{task_id:'one', goal:'Check <img> report', status:'PENDING', deleted:false},
    {task_id:'two', goal:'removed goal', status:'DELETED', deleted:true}],
};
async function mount(t, handle) {
  const dom = new JSDOM('<main></main>', {pretendToBeVisual:true, url:'https://test.invalid/'});
  const globals = {window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT:true};
  const old = new Map(Object.keys(globals).map(key => [key, Object.getOwnPropertyDescriptor(globalThis,key)]));
  Object.assign(globalThis, globals);
  const calls = [];
  mockIPC((command,args) => {
    calls.push([command,args]);
    if (command === 'peer_sync_cancel') return null;
    if (command === 'peer_sync_command') return handle(args.command);
    throw Error('Unexpected IPC: '+command);
  });
  const container = document.querySelector('main');
  const root = require('react-dom/client').createRoot(container);
  t.after(async () => {
    await act(async () => root.unmount());
    clearMocks(); dom.window.close();
    for (const [key,desc] of old) {
      if (desc) Object.defineProperty(globalThis,key,desc);
      else delete globalThis[key];
    }
  });
  await act(async () => root.render(React.createElement(PeerSyncPanel)));
  const buttons = () => [...container.querySelectorAll('button')].map(b => b.textContent);
  const button = label => [...container.querySelectorAll('button')].find(b => b.textContent === label);
  const click = async label => {
    assert.equal(button(label).disabled, false);
    await act(async () => button(label).click());
  };
  assert.deepEqual(calls, []);
  assert.deepEqual(buttons(), ['Review paired device']);
  return {container, calls, click, button, buttons};
}

test('stable peer inspection is inert; confirmed revoke targets only the displayed peer', async t => {
  const ui = await mount(t, cmd => ({...snapshot, revoked:cmd.action === 'revoke'}));
  await ui.click('Review paired device');
  assert.deepEqual(ui.buttons(), ['Review paired device','Revoke peer']);
  assert.equal(ui.container.querySelector('code').textContent, peer.fingerprint);
  assert.match(ui.container.textContent, /Check <img> report.*review only.*Deleted task/);
  assert.doesNotMatch(ui.container.textContent, /removed goal/);
  assert.equal(ui.container.querySelector('input,textarea,img'), null);
  let prompt;
  window.confirm = text => { prompt = text; return false; };
  await ui.click('Revoke peer');
  assert.match(prompt, /copies remain/);
  assert.equal(ui.calls.length,1);
  window.confirm = () => true;
  await ui.click('Revoke peer');
  assert.deepEqual(ui.calls.map(([name,args]) => [name,args.command.action,args.command.offer]), [
    ['peer_sync_command','status',null], ['peer_sync_command','revoke',peer],
  ]);
  assert.match(ui.container.textContent,/Access revoked/);
  assert.ok(ui.button('Revoke peer').disabled);
});

test('stable peer review ignores a late status after hide and resume', async t => {
  let finish;
  const ui = await mount(t, () => new Promise(resolve => { finish = resolve; }));
  await ui.click('Review paired device');
  assert.ok(ui.button('Review paired device').disabled);
  for (const hidden of [true,false]) {
    Object.defineProperty(document,'hidden',{configurable:true,value:hidden});
    await act(async () => document.dispatchEvent(new window.Event('visibilitychange')));
  }
  await act(async () => finish(snapshot));
  assert.deepEqual(ui.calls.map(([name]) => name), ['peer_sync_command','peer_sync_cancel']);
  assert.deepEqual(ui.buttons(), ['Review paired device']);
  assert.equal(ui.container.querySelector('code'), null);
  assert.doesNotMatch(ui.container.textContent,/Local status|report/);
});
