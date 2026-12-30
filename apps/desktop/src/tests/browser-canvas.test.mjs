// Exercise the exact renderer source with synthetic DOM geometry, not a native view.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
const source = readFileSync(new URL('../../src-tauri/src/browser.rs',import.meta.url),'utf8');
const bridge = source.match(/const BROWSER_BRIDGE_SCRIPT: &str = r#"([\s\S]*?)"#;/)[1];

test('only on-screen canvas bounds are reported; clipped center hit is independent of focus', () => {
  const canvas = (x, y) => ({
    width: 600, height: 240,
    getBoundingClientRect: () => ({x,y,width:300,height:120,left:x,top:y,right:x+300,bottom:y+120}),
    getContext: () => assert.fail('inspection must not change the renderer context'),
  });
  const board=canvas(-80,15);
  const window={innerWidth:400,innerHeight:100,location:{href:'https://unit.test/'},
    getComputedStyle:()=>({display:'block',visibility:'visible',opacity:'1'})};
  const document={defaultView:window,activeElement:board,querySelector:()=>null,
    querySelectorAll:selector=>selector==='canvas'?[canvas(0,101),board]:[],
    elementFromPoint:()=>null};
  runInNewContext(bridge,{window,document,...window});
  const inspect=window.__unooneBrowserBridge.inspectInteractive;
  const observation=inspect();
  assert.equal(observation.visible_canvas_count,1);
  const [surface]=observation.surfaces;
  assert.deepEqual([...surface.bitmap_size],[600,240]);
  assert.deepEqual([...surface.visible_css],[0,15,220,85]);
  assert.equal(surface.focus,true);
  assert.equal(surface.center_hit,false);
  document.elementFromPoint=(x,y)=>x===110 && y===57.5 ? board : null;
  assert.equal(inspect().surfaces[0].center_hit,true);
});
