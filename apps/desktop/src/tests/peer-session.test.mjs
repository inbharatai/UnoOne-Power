import test from 'node:test';
import assert from 'node:assert/strict';
import { PeerSession } from '../src/lib/peerSession.ts';

for (const first of ['cancel', 'transfer']) test(`restart waits for both replies: ${first} first`, async () => {
  const session = new PeerSession();
  const transfer = Promise.withResolvers();
  const cancel = Promise.withResolvers();
  let calls = 0;
  const worker = session.start(() => transfer.promise);
  const done = session.stop(() => { calls++; return cancel.promise; });
  assert.equal(session.stop(() => assert.fail('duplicate stop')), done);
  (first === 'cancel' ? cancel : transfer).resolve();
  await new Promise(r => setImmediate(r));
  assert.equal(session.stopping, true);
  assert.throws(() => session.start(() => assert.fail('early restart')), /still active/);
  (first === 'cancel' ? transfer : cancel).resolve();
  assert.equal(await done, true);
  await worker;
  assert.equal(calls, 1);
  assert.equal(await session.start(async () => 'next page'), 'next page');
});

test('failed cancellation is not reported as confirmed; failed worker releases session', async () => {
  const session = new PeerSession();
  const failed = session.start(async () => { throw Error('lost reply'); });
  const done = session.stop(() => { throw Error('IPC unavailable'); });
  await assert.rejects(failed, /lost reply/);
  assert.equal(await done, false);
  assert.equal(session.stopping, false);
  assert.equal(await session.start(async () => 1), 1);
});
