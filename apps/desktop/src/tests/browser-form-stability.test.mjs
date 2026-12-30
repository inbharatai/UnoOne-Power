import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {runInNewContext} from 'node:vm';
const script=readFileSync(new URL('../../src-tauri/src/browser.rs',import.meta.url),'utf8').match(/const BROWSER_BRIDGE_SCRIPT: &str = r#"([\s\S]*?)"#;/)[1];
function fixture(){
  const window={}, controls={};
  const document={querySelectorAll:s=>[controls[s]]};
  runInNewContext(script,{window,document,Event,getComputedStyle:()=>({visibility:'visible',opacity:'1'})});
  const events=[];
  for(const name of ['a','b']) controls[name]={name,tagName:'INPUT',type:'text',value:'',isConnected:true,
    getAttribute:()=>null,getClientRects:()=>[1],matches:()=>false,focus(){},dispatchEvent:e=>events.push(e.type),click:()=>events.push('click')};
  const fill=()=>window.__unooneBrowserBridge.fillForm(['a','b'].map(selector=>({selector,value:'true'})));
  return {controls,events,fill};
}
test('focus-time target drift stops before input or change',()=>{
  for(const drift of [c=>c.a.name='other',c=>c.a.readOnly=true,c=>c.a={...c.a},c=>c.a.type='checkbox']){
    const {controls,events,fill}=fixture();
    controls.a.focus=()=>drift(controls);
    assert.equal(fill(),0);assert.deepEqual(events,[]); assert.equal(controls.b.value,'');
  }
});
test('conflicting radio group and disabled option group fail before any edits',()=>{
  const {controls,events,fill}=fixture();
  for(const el of Object.values(controls)) Object.assign(el,{type:'radio',name:'same',checked:false});
  assert.equal(fill(),0);assert.deepEqual(events,[]);
  Object.assign(controls.b,{tagName:'SELECT',type:'select-one',options:[{value:'true',matches:()=>false,closest:()=>({disabled:true})}]});
  assert.equal(fill(),0);assert.deepEqual(events,[]);
});
test('stable fill and retry do not duplicate input events',()=>{
  const {events,fill}=fixture(); assert.equal(fill(),2);assert.equal(fill(),2);
  assert.deepEqual(events,['input','change','input','change']);
});
