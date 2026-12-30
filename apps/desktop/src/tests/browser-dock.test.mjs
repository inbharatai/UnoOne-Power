// node --test tests/browser-dock.test.mjs (Node >= 22.18, native TS stripping)
import test from 'node:test';
import assert from 'node:assert/strict';
import { dockLayout, resizeDock, dockRect, dockQueue } from '../src/lib/BrowserDock.ts';

test('narrow windows overlay instead of squeezing chat; preference recovers on widen', () => {
  assert.equal(dockLayout(739, 480).compact, true);
  assert.deepEqual(dockLayout(740, 480), {compact:false, width:320, max:320});
  assert.equal(dockLayout(1200, 480).width, 480);
});

test('extreme drags leave a usable browser and chat', () => {
  for (let available=740; available<2400; available+=13) {
    for (const preferred of [-100, 316, 489.5, 9999]) {
      const {width} = dockLayout(available, preferred);
      assert.ok(Number.isInteger(width) && width >= 320 && available-width >= 420);
    }
  }
});

test('separator moves left to grow and right to shrink and supports limits', () => {
  assert.equal(resizeDock('ArrowLeft', 420, 530), 444);
  assert.equal(resizeDock('ArrowRight', 420, 530, 64), 356);
  assert.equal(resizeDock('ArrowLeft', 529, 530), 530);
  assert.equal(resizeDock('ArrowRight', 321, 530), 320);
  assert.equal(resizeDock('Home', 420, 530), 320);
  assert.equal(resizeDock('End', 420, 530), 530);
  assert.equal(resizeDock('Tab', 420, 530), undefined);
});

test('inward rounding and viewport clipping keep native page off toolbar', () => {
  assert.deepEqual(dockRect({left:653.2,top:49.5,right:1201,bottom:901},1200,900),
    {x:654,y:50,width:546,height:850});
  assert.equal(dockRect({left:20,top:801,right:1201,bottom:901},1200,900), null);
});

test('close supersedes queued drag frames but follows in-flight work', async () => {
  const enqueue = dockQueue();
  const order = [];
  const gate = Promise.withResolvers();
  const first = enqueue(async () => { await gate.promise; order.push('place'); return true; });
  await Promise.resolve();
  const stale = enqueue(async () => { order.push('stale'); return true; }, true);
  const last = enqueue(async () => { order.push('close'); return true; });
  gate.resolve();
  assert.deepEqual(await Promise.all([first, stale, last]), [true, false, true]);
  assert.deepEqual(order, ['place','close']);
});

test('failed IPC work does not poison future requests', async () => {
  const enqueue = dockQueue();
  assert.equal(await enqueue(async () => { throw Error('unavailable'); }), false);
  assert.equal(await enqueue(async () => true), true);
});
