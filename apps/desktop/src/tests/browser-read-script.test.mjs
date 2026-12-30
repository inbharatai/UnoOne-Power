// Exercise the production read-only renderer program with a synthetic page.
import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {runInNewContext} from 'node:vm';
const source=readFileSync(new URL('../../src-tauri/src/browser_dock.rs',import.meta.url),'utf8');
const script=source.match(/const READ_SCRIPT: &str = r#"([\s\S]*?)"#;/)[1];
const url='https://unit.test/path?q=1#page';
function sample(kind,{editable=false,designMode="off",visible=false,entry='doc',epoch=3,href=url,ready='complete',onRead=()=>{}}={}) {
  const window={navigation:{currentEntry:{id:entry}}};
  const document={designMode,visibilityState:visible?'visible':'hidden',readyState:ready,title:'Example',
    body:{isContentEditable:editable,querySelector:()=>null,get innerText(){onRead();return 'X'.repeat(66000);}},
    querySelectorAll(){onRead(); return [{checkVisibility:()=>true,matches:()=>false,
      tagName:'INPUT',getAttribute:()=>null,get value(){assert.fail('form value read');}}];}};
  const result=runInNewContext(script.replace('__ARGS__',JSON.stringify([kind,url,'doc',3])),
    {window,top:window,location:{href},document,performance:{timeOrigin:epoch}});
  return result && JSON.parse(result);
}
test('grant needs a visible complete page; pinned read can target the same background document',()=>{
  assert.equal(sample('grant'),null);
  assert.equal(sample('grant',{visible:true,ready:'loading'}),null);
  assert.equal(sample('grant',{visible:true}).url,url);
  assert.equal(sample('text').data.text.length,65536);
  assert.equal(sample('text').data.truncated,true);
  assert.equal(sample('controls').data.targets[0].tag,'input');
});
test('URL, entry and reload mismatch stop the renderer before reading page content',()=>{
  for(const context of [{href:url+'2'},{entry:'changed'},{epoch:4},{ready:'loading'}]) {
    for(const kind of ['text','controls']) {
      assert.equal(sample(kind,{...context,onRead:()=>assert.fail('unauthorized content read')}),null);
    }
  }
});

test('whole-document editors never provide text to a shared-tab reader',()=>{
  for (const flags of [{editable:true},{designMode:'on'}]) {
    assert.equal(sample('text',{...flags,onRead:()=>assert.fail('editor read')}),null);
  }
});
