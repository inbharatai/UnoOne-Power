// Same optional, offline jsdom root as chat-view-harness.mjs. No native window.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const tools = process.env.CHAT_VIEW_TEST_TOOL_ROOT;
test('mounted dock preserves drafts, focus and native session across late checks and tiny layouts',
  { skip: !tools && 'set CHAT_VIEW_TEST_TOOL_ROOT for jsdom' }, async t => {
    const { JSDOM } = createRequire(resolve(tools, 'package.json'))('jsdom');
    const dom = new JSDOM('<main><button id="chat">Chat</button></main><div id="app"></div>', { pretendToBeVisual: true });
    const require = createRequire(import.meta.url);
    // Give the dock a real preceding main pane inside its React root.
    for (const key of ['document', 'window', 'MutationObserver', 'Event']) globalThis[key] = dom.window[key];
    globalThis.ResizeObserver = class { observe() {} disconnect() {} };
    globalThis.IS_REACT_ACT_ENVIRONMENT = true;
    const { act, createElement: h } = require('react');
    const { createRoot } = require('react-dom/client');
    const { mockIPC, clearMocks } = require('@tauri-apps/api/mocks');
    const out = mkdtempSync(resolve(tmpdir(), 'dock-test-'));
    const outfile = resolve(out, 'dock.cjs');
    t.after(() => rmSync(out, { recursive: true, force: true }));
    await require('esbuild').build({
      entryPoints: [fileURLToPath(new URL('../src/components/BrowserDock.tsx', import.meta.url))],
      outfile, bundle: true, platform: 'node', jsx: 'automatic',
      plugins: [{ name: 'shared-react', setup(build) {
        build.onResolve({ filter: /^react(-dom)?(\/.*)?$/ }, ({ path }) => ({ path: require.resolve(path), external: true }));
      } }],
    });
    const { BrowserDock } = require(outfile);
    const root = createRoot(document.querySelector('#app'));
    t.after(async () => { await act(async () => root.unmount()); clearMocks(); dom.window.close(); });
    const calls = [], requests = [];
    let gate = Promise.withResolvers();
    let sample, location = null;
    window.setInterval = callback => { sample = callback; return 1; };
    window.clearInterval = () => { sample = undefined; };
    let pin = { tab:0, generation:0 };
    const slots=['browser-dock','browser-dock-reference','browser-dock-3','browser-dock-4'];
    const labels = ['browser-dock'];
    let granted=[], visibility=0, preparing, adding, placing, hiding, hideFailures=0;
    mockIPC((command, args) => {
      if (command === 'plugin:window|get_all_windows') return labels;
      if (command === 'plugin:webview|create_webview_window') {
        assert.ok(slots.includes(args.options.label) && !labels.includes(args.options.label));
        assert.equal(args.options.visible,false);
        assert.equal(args.options.url,'about:blank');
        labels.push(args.options.label); return;
      }
      if (command === 'browser_dock') {
        calls.push(args);
        if (args.action === 'enabled') return true;
        if (args.action === 'hide') { visibility++; granted=[]; if (hideFailures>0) {hideFailures--; return false;} return hiding?.promise ?? true; }
        if (args.action === 'prepare') return preparing?.promise ?? {pin,visibility};
        if (args.action === 'place') {
          assert.deepEqual(args.pin,pin);
          assert.equal(args.visibility,visibility);
          return placing?.promise ?? true;
        }
        if (args.action === 'grant_read') {
          assert.deepEqual(args.pin,pin);
          assert.equal(args.expectedUrl,location);
          const read={tab:pin.tab,grant:42+pin.tab};
          granted.push(read); return read;
        }
        if (args.action === 'revoke_read') {
          granted=granted.filter(p=>p.grant!==args.readPin.grant);return true;
        }
        if (args.action === 'reads') return granted;
        if (args.action === 'close') pin = {tab:0,generation:pin.generation+2};
        if (['switch','add','remove','operate','url'].includes(args.action)) {
          assert.deepEqual(args.pin,pin);
          if (args.action === 'url') return location;
          if (args.action === 'operate') { requests.push(args); return gate.promise; }
          if (args.action === 'remove') labels.splice(labels.indexOf(slots[pin.tab]),1);
          assert.ok(labels.includes(slots[args.destinationTab]));
          pin = {tab:args.destinationTab,generation:pin.generation+2};
          return adding?.promise ?? pin;
        }
        return true;
      }

      throw Error(command);
    }, { shouldMockEvents: true });
    await act(async () => root.render([h('div', { key: 'pane' }), h(BrowserDock, { key: 'dock', visible: true, chat: true })]));
    const $ = selector => document.querySelector(selector);
    let left = 480, bottom = 580;
    $('#browser-dock-surface').getBoundingClientRect = () => ({ left, right: left + 480, top: 140, bottom });
    const click = button => act(async () => button.click());
    preparing = Promise.withResolvers();
    await click($('.dock-launch'));
    assert.equal(calls.at(-1).action,'prepare');
    await click($('[aria-label="Collapse browser"]'));
    assert.equal(calls.at(-1).action,'hide'); // before the probe completes
    await act(async()=>{ preparing.resolve({pin,visibility:0}); preparing=undefined; });
    assert.ok(!calls.some(c=>c.action==='place' || c.action==='close'));
    await click($('.dock-launch'));
    assert.deepEqual(calls.at(-2).pin,pin);
    // Same-sized slot moves during preparation, without a second resize.
    const places = () => calls.filter(c=>c.action==='place');
    const count = places().length;
    preparing = Promise.withResolvers();
    left = 470;
    await act(async()=>document.body.dispatchEvent(new Event('scroll')));
    assert.equal(calls.at(-1).action,'prepare');
    left = 440;
    await act(async()=>{ preparing.resolve({pin,visibility}); preparing=undefined; });
    assert.deepEqual(places().slice(count).map(c=>c.rect.x),[440]);
    left = 480;
    await act(async()=>document.body.dispatchEvent(new Event('transitionend')));
    assert.equal(places().at(-1).rect.x,480);
    const field = $('input');
    assert.equal(document.activeElement, field);
    const check = async () => {
      await click($('[aria-label="More browser controls"]'));
      await click([...document.querySelectorAll('button')].find(el => el.textContent === 'Check URL'));
    };
    await check();
    assert.deepEqual(requests, [{ action:'operate', pin, operation: { type: 'GetPageInfo' } }]);
    const url = 'https://example.test/';
    const answer = { success: true, verified: true, current_url: url, data: { url } };
    await act(async () => {
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(field, 'new draft');
      field.dispatchEvent(new Event('input', { bubbles: true }));
      gate.resolve(answer);
    });
    assert.equal(field.value, 'new draft');
    const esc = el => act(async () => { el.focus(); el.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
    await esc($('#chat'));
    assert.equal($('input'), field);
    await esc(field);
    assert.equal(field.value, url);
    const resize = () => act(async () => { window.dispatchEvent(new Event('resize')); });
    bottom = 180;
    await resize();
    assert.equal(calls.at(-1).action, 'hide');
    bottom = 580;
    await resize();
    assert.equal(calls.at(-1).action, 'place');
    // A restore must wait for the hide acknowledgement, but hide itself
    // cannot wait behind an in-flight native show.
    placing=Promise.withResolvers(); hiding=Promise.withResolvers();
    bottom=560;
    await resize();
    assert.equal(calls.at(-1).action,'place');
    const overlay=document.createElement('div'); overlay.setAttribute('aria-modal','true');
    overlay.getClientRects=()=>[{}];
    await act(async()=>document.body.append(overlay));
    assert.equal(calls.at(-1).action,'hide');
    await act(async()=>overlay.remove());
    await act(async()=>{ placing.resolve(false); placing=undefined; });
    assert.equal(calls.at(-1).action,'hide');
    await act(async()=>{ hiding.resolve(true); hiding=undefined; });
    assert.equal(calls.at(-1).action,'place');
    assert.equal(calls.at(-1).visibility,visibility);
    window.devicePixelRatio = 1.5;
    await resize();
    assert.equal(calls.at(-1).ratio, 1.5);
    assert.ok(!calls.some(c => c.action === 'close'));
    gate = Promise.withResolvers();
    await check();
    const hidesBeforeCollapse = calls.filter(c => c.action === 'hide').length;
    hideFailures=1;
    await click($('[aria-label="Collapse browser"]'));
    assert.ok(calls.filter(c => c.action === 'hide').length >= hidesBeforeCollapse+2);
    assert.ok(!calls.some(c => c.action === 'close'));
    await act(async () => { gate.resolve({ ...answer, current_url: url + 'late', data: { url: url + 'late' } }); });
    await click($('.dock-launch'));
    assert.equal($('input').value, url);
    const byText = text => [...document.querySelectorAll('button')].find(el => el.textContent === text);
    const extra = async text => {
      await click($('[aria-label="More browser controls"]'));
      await click(byText(text));
    };
    location = 'https://example.test/linked?secret=1#private';
    await act(async () => sample());
    assert.equal($('input').value, location);
    await extra('History');
    assert.equal($('#dock-history').querySelectorAll('bdi').length, 2);
    assert.doesNotMatch($('#dock-history').textContent, /secret|private/);
    await click($('[aria-label="Remove https://example.test/"]'));
    assert.equal($('#dock-history').querySelectorAll('bdi').length, 1);
    await click(byText('https://example.test/linked'));
    assert.equal($('input').value, 'https://example.test/linked');
    assert.equal(requests.length, 2); // selecting history does not navigate
    location = 'https://example.test/another';
    await act(async () => sample());
    assert.equal($('input').value, 'https://example.test/linked');
    await esc($('input'));
    assert.equal($('input').value, location);
    await extra('History');
    await click(byText('Clear history'));
    await act(async () => sample());
    assert.equal($('#dock-history').querySelectorAll('bdi').length, 0);
    await esc($('input'));
    assert.ok(!$('#dock-history'));
    const primaryDraft = $('input').value;
    const pendingRead = Promise.withResolvers();
    location = pendingRead.promise;
    const oldRead = sample();
    adding = Promise.withResolvers();
    await click(byText('+ Reference tab'));
    assert.equal(calls.at(-1).action,'add');
    const modal=document.createElement('dialog'); modal.open=true;
    modal.getClientRects=()=>[{}];
    await act(async()=>document.body.append(modal));
    assert.equal(calls.at(-1).action,'hide'); // selection IPC still pending
    await act(async()=>{ adding.resolve(pin); adding=undefined; });
    assert.equal(calls.at(-1).action,'hide');
    await act(async()=>modal.remove());
    assert.equal(calls.at(-1).action,'place');
    assert.deepEqual(calls.at(-1).pin,pin);
    assert.deepEqual(labels,['browser-dock','browser-dock-reference']);
    assert.equal(pin.tab,1);
    await act(async () => {pendingRead.resolve(url+'stale'); await oldRead;});
    assert.equal($('input').value,'');
    gate = Promise.withResolvers();
    await check();
    assert.deepEqual(requests.at(-1).pin,{tab:1,generation:2});
    assert.ok(byText('Primary · agent').disabled);
    await act(async () => gate.resolve(answer));
    assert.equal($('input').value,url);
    await click(byText('Primary · agent'));
    assert.equal($('input').value,primaryDraft);
    assert.deepEqual(pin,{tab:0,generation:4});
    await click(byText('Reference · manual'));
    assert.equal($('input').value,url);
    await click($('[aria-label="Close reference tab"]'));
    assert.deepEqual(labels,['browser-dock']);
    assert.equal($('input').value,primaryDraft);
    assert.deepEqual(pin,{tab:0,generation:8});
    gate=Promise.withResolvers();
    await act(async()=>{
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype,'value').set.call($('input'),'https://example.test/request');
      $('input').dispatchEvent(new Event('input',{bubbles:true}));
    });
    await click(byText('Go'));
    assert.ok($('[aria-label="Stop loading"]'));
    await click($('[aria-label="Stop loading"]'));
    assert.ok(calls.some(c=>c.action==='stop'&&c.pin?.generation===pin.generation));
    location='https://other.test/redirected';
    await act(async()=>gate.resolve({...answer,verified:false,current_url:location,data:{redirected:true}}));
    // A redirect may be observed only after leaving and restoring a tab.
    // Edits made in the other tab must not convert the pending URL to a draft.
    await click(byText('+ Reference tab'));
    await act(async()=>{
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype,'value').set.call($('input'),'other draft');
      $('input').dispatchEvent(new Event('input',{bubbles:true}));
    });
    await click(byText('Primary · agent'));
    await act(async()=>sample());await act(async()=>sample());
    assert.equal(byText('Allow AI read').disabled,true);
    assert.equal($('input').value,location);
    assert.match($('#dock-status').textContent,/Destination not verified/);
    gate=Promise.withResolvers();await check();
    await act(async()=>gate.resolve({...answer,current_url:location,data:{url:location}}));
    assert.match($('#dock-status').textContent,/Page address observed/);
    await click(byText('Reference · manual'));
    assert.equal($('input').value,'other draft');
    await click(byText('+ Workspace 3'));
    location='https://example.test/3';
    await act(async()=>sample());
    await click(byText('Allow AI read'));
    assert.deepEqual(granted,[{tab:2,grant:44}]);
    await click(byText('+ Workspace 4'));
    assert.deepEqual(labels,slots);
    assert.equal(pin.tab,3);
    assert.equal($('input').value,'');
    location='https://example.test/4';
    await act(async()=>sample());
    assert.equal($('input').value,location);
    assert.ok(byText('Revoke all (1)'));
    await click(byText('Workspace 3'));
    assert.equal($('input').value,'https://example.test/3');
    await click(byText('Revoke AI read'));
    assert.deepEqual(granted,[]);
    await click($('[aria-label="Close workspace 3 tab"]'));
    assert.equal(pin.tab,0);
    assert.deepEqual(labels,[slots[0],slots[1],slots[3]]);
    await click(byText('Workspace 4'));
    assert.equal($('input').value,location);
    await click($('[aria-label="Close workspace 4 tab"]'));
    await click(byText('Reference · manual'));
    await click($('[aria-label="Close reference tab"]'));
    gate=Promise.withResolvers();
    await check();
    await act(async()=>gate.resolve({...answer,verified:false}));
    assert.equal(byText('Allow AI read').disabled,true);
    assert.match($('#dock-status').textContent,/Destination not verified/);
    // Even a verified answer delivered after Stop is not fresh evidence.
    const beforeStop=$('input').value;
    gate=Promise.withResolvers(); await check();
    await click($('[aria-label="Stop loading"]'));
    await act(async()=>gate.resolve({...answer,current_url:url+'late',data:{url:url+'late'}}));
    assert.equal($('input').value,beforeStop);
    assert.equal(byText('Allow AI read').disabled,true);
    assert.match($('#dock-status').textContent,/Destination not verified/);
    // A rejected placement once destroyed the dock during a search, then
    // left a stale pin behind. No tool/navigation may be replayed on restore.
    const originalPin = {...pin}, originalCalls = requests.length;
    const originalCloses = calls.filter(c=>c.action==='close').length;
    placing = {promise:Promise.resolve(false)};
    left = 454;
    await resize();
    await act(async()=>{await new Promise(resolve=>setTimeout(resolve,120));});
    assert.ok(byText('Restore panel'));
    assert.equal(calls.at(-1).action,'hide');
    assert.equal(calls.filter(c=>c.action==='close').length,originalCloses);
    placing = undefined;
    await click(byText('Restore panel'));
    assert.equal(calls.at(-1).action,'place');
    assert.deepEqual(calls.at(-1).pin,originalPin);
    assert.equal(requests.length,originalCalls);
    assert.equal($('[role=alert]'),null);
    const late = Promise.withResolvers();
    location = late.promise;
    const inflight = sample();
    await click($('[aria-label="Close browser"]'));
    assert.equal(sample, undefined);
    await click($('.dock-launch'));
    assert.ok($('input'));
    assert.ok(calls.some(c => c.action === 'place'));
    await act(async () => { late.resolve(url); await inflight; });
    assert.equal($('input').value, '');
    await extra('History');
    assert.equal($('#dock-history').querySelectorAll('bdi').length, 0);
    await act(async () => {
      window.dispatchEvent(new window.KeyboardEvent('keydown', {key: 'l', ctrlKey: true}));
    });
    assert.ok(document.activeElement === $('input'));
    assert.ok(!$('#dock-history'));
    await act(async () => root.render([h('div', { key: 'pane' }), h(BrowserDock, { key: 'dock', visible: false, chat: false })]));
    assert.equal(sample, undefined);
    assert.equal(calls.at(-1).action, 'hide');
  });
