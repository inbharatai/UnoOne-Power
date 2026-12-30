import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

test('browser field receipts reject unselected dropdowns and replacement documents', () => {
  const sourcePath = fileURLToPath(new URL('../../src-tauri/src/browser.rs', import.meta.url));
  const source = readFileSync(sourcePath, 'utf8');
  const match = source.match(/const BROWSER_BRIDGE_SCRIPT: &str = r#"([\s\S]*?)"#;/);
  assert.ok(match, 'actual embedded browser bridge script is present');

  const window = {};
  new Function('window', 'location', 'crypto', 'setTimeout', match[1])(
    window,
    { href: 'https://fixture.invalid/' },
    globalThis.crypto,
    () => {},
  );
  const bridge = window.__unooneBrowserBridge;
  const doc = { URL: 'https://fixture.invalid/' };
  const select = {
    tagName: 'SELECT', value: '', selectedIndex: -1, isConnected: true,
    ownerDocument: doc, name: 'choice', type: 'select-one', form: null,
    getAttribute: () => null,
  };

  assert.equal(bridge.matchesField(select, ''), false, 'no selected option is not an empty selection');
  select.selectedIndex = 0;
  assert.equal(bridge.matchesField(select, ''), true, 'an explicitly selected empty-valued option remains valid');

  bridge.resolve = () => select;
  bridge.writable = () => true;
  const arm = () => bridge.armReadback([{ selector: 'select', value: '' }], false);
  const check = token => window[Symbol.for('unoone.field.readback')](token);
  assert.equal(check(arm()), true, 'the original field in its original document verifies');
  const receipt = arm();
  select.ownerDocument = { URL: doc.URL };
  assert.equal(check(receipt), false, 'same-URL replacement document does not verify the old field');
});
