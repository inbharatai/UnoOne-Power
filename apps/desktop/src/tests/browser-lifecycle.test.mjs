import test from 'node:test';
import assert from 'node:assert/strict';
import { dockQueue } from '../src/lib/BrowserDock.ts';
import { historyAddress, visitPage, checkedAddress, dockShortcut, dockInterrupted, navigationNotice, observedAddress, placementOutcome, webAddress } from '../src/lib/dockLifecycle.ts';

test('UI requires verified result and same canonical address, not merely same origin', () => {
  const request = 'https://EXAMPLE.com:443';
  const good = {success:true, verified:true, current_url:'https://example.com/'};
  assert.equal(navigationNotice(good,request), 'Requested address observed.');
  for (const change of [{success:false},{verified:false},{current_url:null},{current_url:'invalid'},
    {current_url:'https://example.com/old'},{current_url:'https://example.com/?x'},
    {current_url:'http://example.com/'},{current_url:'https://login.example.com/'}]) {
    assert.match(navigationNotice({...good,...change},request), /Could not verify/);
  }
});

for (const late of [true,false]) test(`collapse while placement pending (${late}) hides without detaching`,async()=>{
  const enqueue=dockQueue(); const gate=Promise.withResolvers(); const effects=[];
  let current=true;
  const placing=enqueue(async()=>{
    const result=placementOutcome(await gate.promise,current);
    if(result!=='cancelled') effects.push(result);
    return result==='placed';
  });
  await Promise.resolve(); current=false;
  const hide=enqueue(async()=>{effects.push('hide');return true;},true);
  gate.resolve(late);
  assert.deepEqual(await Promise.all([placing,hide]),[false,true]);
  assert.deepEqual(effects,['hide']);
});

test('active placement can still distinguish genuine fallback from success',()=>{
  assert.equal(placementOutcome(false,true),'detach');
  assert.equal(placementOutcome(true,true),'placed');
});

for (const action of ['Back', 'Forward', 'Reload']) {
  test(`${action} needs a verified web address, not just a truthy observation`, () => {
    const good = { success: true, verified: true, current_url: 'https://EXAMPLE.com:443/path' };
    assert.equal(observedAddress(good), 'https://example.com/path');
    assert.equal(navigationNotice(good, '', action), `${action} verified by the browser.`);
    for (const change of [
      { success: false }, { verified: false }, { verified: 'false' },
      { current_url: 'not a URL' }, { current_url: 'https://[' },
      { current_url: 'about:blank' }, { current_url: 'https://user@example.com' },
    ]) {
      const result = { ...good, ...change };
      assert.equal(observedAddress(result), null);
      assert.equal(navigationNotice(result, '', action), `${action} not verified. Check the page.`);
    }
  });
}

test('matching invalid or non-web addresses cannot verify a navigation', () => {
  for (const url of ['https://', 'https:example.com', 'file:///tmp/test', 'https://user@example.com/']) {
    assert.equal(webAddress(url), null);
    assert.match(navigationNotice({ success: true, verified: true, current_url: url }, url), /Could not verify/);
  }
});

for (const change of [{ blocked: true }, { visible: false }]) {
  test(`temporary interruption ${JSON.stringify(change)} cancels late fallback after restore`, async () => {
    const initial = { visible: true, blocked: false };
    const interrupted = { ...initial, ...change };
    const gate = Promise.withResolvers();
    let revision = 0;
    const token = revision;
    const placement = gate.promise.then(ok => placementOutcome(ok, token === revision));
    if (dockInterrupted(initial, interrupted)) revision++;
    assert.equal(dockInterrupted(interrupted, initial), false);
    assert.equal(dockInterrupted(initial, initial), false);
    gate.resolve(false);
    assert.equal(await placement, 'cancelled');
  });
}

test('page check requires agreeing page data and verified host observation, not cached URL alone', () => {
  const url = 'https://example.com/path';
  const good = { success: true, verified: true, current_url: url, data: { url: 'https://EXAMPLE.com:443/path' } };
  assert.equal(checkedAddress(good), url);
  for (const change of [{ success: false }, { verified: false }, { data: null }, { data: {} },
    { data: { url: url + '?stale' } }, { current_url: null }, { data: { url: 42 } }]) {
    assert.equal(checkedAddress({ ...good, ...change }), null);
  }
  for (const invalid of ['https:///missing-host', 'https://site.test\\path', 'https://ex\nample.test', 'https://user:pass@site.test/']) {
    assert.equal(checkedAddress({ ...good, data: { url: invalid }, current_url: invalid }), null);
  }
});

test('native redirect requires review and is not a verified observation', () => {
  const result = { success: true, verified: false, current_url: 'https://site.test/?private', data: { redirected: true } };
  assert.equal(observedAddress(result), null);
  assert.match(navigationNotice(result, 'https://site.test'), /^Redirect reported/);
  assert.doesNotMatch(navigationNotice(result, 'https://site.test'), /private/);
  assert.match(navigationNotice({ ...result, success: false }, ''), /Could not verify/);
});

test('Escape respects chat, editing, resize and IME; location shortcut respects prior handlers', () => {
  const esc = { key: 'Escape' };
  assert.equal(dockShortcut(esc, false, false, false), undefined);
  assert.equal(dockShortcut(esc, true, false, true), 'discard');
  assert.equal(dockShortcut(esc, false, true, false), 'cancel-resize');
  assert.equal(dockShortcut(esc, true, false, false), 'dismiss');
  assert.equal(dockShortcut({ ...esc, isComposing: true }, true, false, false), undefined);
  const key = { key: 'l', ctrlKey: true };
  assert.equal(dockShortcut(key, false, false, false), 'address');
  assert.equal(dockShortcut({ ...key, defaultPrevented: true }, true, false, false), undefined);
});

test('session history is bounded, most-recent first, path only and excludes credentials', () => {
  for (const value of ['file:///local', 'https://user:pass@example.test', 'https://site.test/' + 'a'.repeat(2048)]) {
    assert.equal(historyAddress(value), null);
  }
  let history = [];
  for (let i = 0; i < 60; i++) history = visitPage(history, `https://site.test/${i}?q=private#fragment`);
  assert.equal(history.length, 50);
  assert.equal(history.at(-1), 'https://site.test/10');
  history = visitPage(history, 'https://site.test/12');
  assert.deepEqual(history.slice(0, 2), ['https://site.test/12', 'https://site.test/59']);
  assert.equal(new Set(history).size, 50);
});

test('address validation bounds canonical byte length and rejects even empty credentials', () => {
  for (const bad of ['https://@unit.test/', 'https://:@unit.test/', 'https://unit.test/'+'é'.repeat(1400)]) {
    assert.equal(webAddress(bad), null);
    assert.equal(historyAddress(bad), null);
  }
  assert.equal(webAddress('https://unit.test/a@b?q=@user'), 'https://unit.test/a@b?q=@user');
});
