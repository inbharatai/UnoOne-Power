// Node 22.18+ executes the production TypeScript adapter with in-memory Tauri
// substitutes. No browser or native window is launched.
import test from 'node:test';
import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
const hooks = registerHooks({resolve(id,ctx,next){
  const source = {
    '@tauri-apps/api/core': 'export const invoke = (...args) => globalThis.ipc(...args)',
    '@tauri-apps/api/webviewWindow': 'export class WebviewWindow {static getByLabel(){return globalThis.lookup()} constructor(){globalThis.created++}}',
  }[id];
  return source ? {url:'data:text/javascript,'+encodeURIComponent(source),shortCircuit:true} : next(id,ctx);
}});
const {placeDock, changeTab, subscribeReadPins, grantRead, revokeRead, refreshReads, forgetReads, readPins} = await import('../src/lib/dockHost.ts');
hooks.deregister();
const rect = {x:0,y:40,width:500,height:300};
for (const found of [true,false]) test(`collapse during lookup (existing window: ${found}) cannot close or create a window`, async()=>{
  const entered=Promise.withResolvers(); const pending=Promise.withResolvers();
  let current=true; const calls=[];
  globalThis.created=0;
  globalThis.ipc=async (_,request)=>{calls.push(request.action);return true;};
  globalThis.lookup=()=>{entered.resolve();return pending.promise;};
  const result=placeDock(rect,()=>current);
  await entered.promise; current=false;
  pending.resolve(found ? {close:async()=>calls.push('close')} : null);
  assert.equal(await result,false);
  assert.equal(globalThis.created,0);
  assert.deepEqual(calls,['enabled']);
});

test('missing or generation-mismatched native tab cannot be silently recreated or reused', async t => {
  globalThis.window = {devicePixelRatio:1};
  t.after(()=>{ delete globalThis.window; });
  const pin = {generation:8,tab:1};
  globalThis.created=0;
  const calls=[];
  globalThis.ipc=async (_,request)=>{
    calls.push(request.action);
    if(request.action === 'enabled') return true;
    assert.deepEqual(request.pin,pin);
    return {pin:{generation:10,tab:1},visibility:0};
  };
  globalThis.lookup=async()=>null;
  assert.equal(await placeDock(rect,()=>true,pin),false);
  assert.equal(globalThis.created,0);
  assert.deepEqual(calls,['enabled']);
  globalThis.lookup=async()=>({});
  assert.equal(await placeDock(rect,()=>true,pin),false);
  assert.deepEqual(calls,['enabled','enabled','prepare']);
});

test('selection pins cannot substitute another slot or default from the extended pair',async()=>{
  const pin={tab:2,generation:12};
  globalThis.ipc=async (_,args)=>{
    assert.deepEqual(args.pin,pin);
    assert.equal(args.destinationTab,3);
    return {tab:1,generation:14};
  };
  await assert.rejects(changeTab('switch',pin,rect,()=>true),/Missing destination/);
  await assert.rejects(changeTab('switch',pin,rect,()=>true,3),/Invalid selection/);
});

test('late permission is revoked; polling can neither mint nor resurrect a grant',async t=>{
  forgetReads();
  const logs=[];
  const stop=subscribeReadPins(()=>logs.push(readPins()));
  t.after(()=>{stop();forgetReads();});
  const pin={tab:2,generation:12};
  const url='https://unit.test/';
  const stale={tab:2,grant:21},current={tab:2,grant:23};
  const revoked=[];
  let next=stale, all=[];
  globalThis.ipc=async (_,args)=>{
    if(args.action==='grant_read') {
      assert.equal(args.expectedUrl,url); assert.deepEqual(args.pin,pin); return next;
    }
    if(args.action==='reads') return all;
    if(args.action==='revoke_read') { revoked.push(args.readPin);return true; }
    assert.fail(args.action);
  };
  assert.equal(await grantRead(pin,url,()=>false),false);
  assert.deepEqual(readPins(),[]);
  assert.deepEqual(revoked,[stale]);
  next=current;
  assert.ok(await grantRead(pin,url,()=>true));
  all=[current,{tab:3,grant:10}];
  await refreshReads(pin);
  assert.deepEqual(readPins(),[current]);
  await revokeRead(stale);
  assert.deepEqual(readPins(),[current]);
  all=[stale];
  await refreshReads(pin);
  assert.deepEqual(readPins(),[]);
  assert.deepEqual(logs,[[current],[]]);
});

test('transient placement failure uses the same prepared pin and visibility without closing or navigating',async t=>{
  globalThis.window={devicePixelRatio:1};
  t.after(()=>{delete globalThis.window;});
  globalThis.lookup=async()=>({});
  const pin={generation:8,tab:0}, calls=[];
  let saved, places=0;
  globalThis.ipc=async (_,args)=>{
    calls.push(args);
    if(args.action==='enabled') return true;
    if(args.action==='prepare') return {pin,visibility:6};
    return ++places===2;
  };
  assert.deepEqual(await placeDock(rect,()=>true,undefined,p=>{saved=p;}),pin);
  assert.deepEqual(saved,pin);
  assert.deepEqual(calls.map(a=>a.action),['enabled','prepare','place','place']);
  assert.deepEqual(calls[2],calls[3]);
  assert.equal(calls[3].visibility,6);
});

test('closing during placement cancels the second placement',async t=>{
  globalThis.window={devicePixelRatio:1};
  t.after(()=>{delete globalThis.window;});
  globalThis.lookup=async()=>({});
  const pin={generation:8,tab:0}, calls=[];
  let current=true;
  globalThis.ipc=async (_,args)=>{
    calls.push(args.action);
    if(args.action==='enabled') return true;
    if(args.action==='prepare') return {pin,visibility:6};
    current=false;
    return false;
  };
  await placeDock(rect,()=>current,pin);
  assert.deepEqual(calls,['enabled','prepare','place']);
});
