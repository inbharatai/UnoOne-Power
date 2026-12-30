import assert from 'node:assert/strict';
import test from 'node:test';
import { mount } from './model-manager-harness.mjs';

const local = {
  detect_vault: () => ({ detected: true, storage_kind: 'local', vault_root: '/private/local-install' }),
  list_models: () => [],
  get_model_status: () => 'NOT_LOADED',
  get_model_setup_assessment: () => null,
  review_local_routing: () => null,
};

test('local CPU setup is explicit and hands no URL or path to native code', async t => {
  const h = await mount(t, {
    ...local,
    install_cpu_runtime: args => {
      assert.deepEqual(args ?? {}, {});
      return 'Verified and installed CPU runtime b13171.';
    },
  });
  await h.click(h.button('Local models'));
  assert.equal(h.calls.filter(x => x.command === 'install_cpu_runtime').length, 0);
  await h.click(h.button('Install or verify CPU runtime'));
  assert.equal(h.calls.filter(x => x.command === 'install_cpu_runtime').length, 1);
  assert.match(h.text(), /Verified and installed CPU runtime/);
});

test('a verification failure stays visible and offers a retry', async t => {
  const h = await mount(t, {
    ...local,
    install_cpu_runtime: () => { throw new Error('Runtime verification failed'); },
  });
  await h.click(h.button('Local models'));
  await h.click(h.button('Install or verify CPU runtime'));
  assert.match(h.text(), /Runtime verification failed/);
  assert.equal(h.button('Install or verify CPU runtime').disabled, false);
});

test('a packaged vault never offers the local installation command', async t => {
  const h = await mount(t);
  await h.click(h.button('Local models'));
  assert.equal(h.button('Install or verify CPU runtime'), undefined);
});
