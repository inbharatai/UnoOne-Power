import test from 'node:test';
import assert from 'node:assert/strict';
import { initialAgentTools, rememberAgentTools } from '../src/lib/agentToolsPreference.ts';

test('new, unavailable, disabled and corrupt profiles start read-only', () => {
  for (const value of [null, 'off', '', 'true', 'ON', ' on ']) {
    assert.equal(initialAgentTools(() => value), false);
  }
  assert.equal(initialAgentTools(() => { throw new Error('no storage'); }), false);
});

test('only deliberate opt-in enables tools; first read never writes', t => {
  const preferences = new Map();
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'window');
  t.after(() => {
    if (previous) Object.defineProperty(globalThis, 'window', previous);
    else delete globalThis.window;
  });
  globalThis.window = { localStorage: {
    getItem: key => preferences.get(key) ?? null,
    setItem: (key, value) => preferences.set(key, value),
  } };
  assert.equal(initialAgentTools(), false);
  assert.equal(preferences.size, 0);
  rememberAgentTools(true);
  assert.equal(preferences.get('unoone.fullAccess'), 'on');
  assert.equal(initialAgentTools(), true);
  rememberAgentTools(false);
  assert.equal(initialAgentTools(), false);
});
