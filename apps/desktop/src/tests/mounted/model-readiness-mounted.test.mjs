import assert from 'node:assert/strict';
import test from 'node:test';
import { act, React, DocumentsView, ModelManager, model, config, mount } from '../model-manager-harness.mjs';

test('initial readiness performs reads only; selecting a missing asset is not loading it', async t => {
  const h = await mount(t);
  assert.match(h.text(), /Selected model loaded/);
  assert.doesNotMatch(h.text(), /manifest-verified/);
  await h.click([...h.container.querySelectorAll('.recording-item')][1]);
  assert.match(h.text(), /Missing on disk/);
  assert.ok(h.button('Switch model').disabled);
  assert.match(h.text(), /Another or unidentified model loaded/);
  await h.click(h.button('Refresh observations'));
  assert.match(h.text(), /Selection: \/two.gguf/);
  assert.ok(h.calls.every(c => ['smartbridge_settings', 'detect_vault', 'list_models', 'detect_acceleration', 'get_model_status', 'get_model_config', 'get_security_level', 'model_cache_status', 'get_context_budget', 'get_start_report', 'check_file_exists', 'check_model_health', 'get_startup_status'].includes(c.command)));
  for (const anchor of h.container.querySelectorAll('a')) assert.ok(h.container.querySelector(anchor.getAttribute('href')));
});
test('refresh lists a newly dropped user GGUF and explains its safe load path', async t => {
  let customModelAdded = false;
  const custom = { ...model('/existing/vault/MODELS/DESKTOP/custom/model.GGUF'), name: 'custom-model', quantization: 'Q4_K_M', user_provided: true };
  const h = await mount(t, {
    list_models: () => customModelAdded ? [model('/one.gguf'), custom] : [model('/one.gguf')],
  });
  assert.ok(h.container.querySelector('[aria-label="Local model path"]'));
  assert.match(h.text(), /Choose a GGUF file or a folder of models/);
  assert.doesNotMatch(h.text(), /custom-model/);
  customModelAdded = true;
  await h.click(h.button('Refresh models'));
  assert.match(h.text(), /custom-model/);
  assert.match(h.text(), /User GGUF · Q4_K_M/);
  assert.match(h.text(), /Automatic startup is optional and requires a successful load/);
  assert.ok(h.calls.some(call => call.command === 'list_models'));
  assert.ok(h.calls.every(call => call.command !== 'start_model_server'));
});

test('automatic startup changes only through explicit controls and reports the saved model', async t => {
  const h = await mount(t, {
    detect_vault: () => ({ detected: true, storage_kind: 'local', vault_root: '/existing/vault' }),
    get_model_setup_assessment: () => ({ schema_version: 1, catalog_state: 'missing', eligible_now: false, assets_ready: true, reason: '', decisions: [], device: { backends: [] }, local_models: [] }),
    local_startup_preference: ({ enabled }) => enabled === true ? 'owner-chat-model' : null,
  });
  assert.match(h.text(), /Automatic startup for user models is off/);
  assert.deepEqual(h.calls.filter(c => c.command === 'local_startup_preference').map(c => c.args.enabled), [undefined]);
  await h.click(h.button('Start the running user model automatically'));
  assert.match(h.text(), /Starts after Vault unlock: owner-chat-model/);
  await h.click(h.button('Turn off automatic startup'));
  assert.match(h.text(), /Automatic startup for user models is off/);
  assert.deepEqual(h.calls.filter(c => c.command === 'local_startup_preference').map(c => c.args.enabled), [undefined, true, false]);
  assert.ok(!h.calls.some(c => c.command === 'start_model_server' || c.command === 'begin_local_model_setup'));
});

for (const startedPath of ['/one.gguf', '/fallback.gguf']) {
  test(`one-step setup only remembers the requested model when ${startedPath} starts`, async t => {
    let started = false;
    const h = await mount(t, {
      detect_vault: () => ({ detected: true, storage_kind: 'local', vault_root: '/existing/vault' }),
      list_models: () => [{ ...model('/one.gguf'), user_provided: true }],
      get_model_status: () => started ? 'LOADED' : 'NOT_LOADED',
      get_model_setup_assessment: () => ({ schema_version: 1, catalog_state: 'missing', eligible_now: false, assets_ready: true, reason: '', decisions: [], device: { backends: [] }, local_models: [] }),
      start_model_server: () => { started = true; return 54000; },
      check_model_health: () => started ? { model_id: 'running', embedding_ready: true } : {},
      get_start_report: () => started ? {
        requested_model_path: '/one.gguf',
        started_model_path: startedPath,
        started_config: { ...config, model_path: startedPath },
        fallback: startedPath !== '/one.gguf',
        requested_context: 4096,
        started_context: 4096,
        reasons: [],
        note: 'Verified model readiness',
      } : null,
    }, () => React.createElement(ModelManager, { setup: 'local' }));
    await h.click(h.button('Load and use at startup'));
    const saves = h.calls.filter(call => call.command === 'local_startup_preference' && call.args.enabled);
    assert.deepEqual(saves.map(call => call.args.expectedModelPath), startedPath === '/one.gguf' ? ['/one.gguf'] : []);
  });
}
test('the start report names the running model on the pill and badges the card', async t => {
  // The serving identity comes from the backend start report, not the
  // RAM-stepped defaults (whose model_path is always empty).
  const report = { requested_model_path: '/one.gguf', requested_context: 4096, started_model_path: '/one.gguf', started_context: 4096, started_config: { ...config }, fallback: false, note: '', reasons: [] };
  const h = await mount(t, { get_start_report: () => report });
  assert.match(h.text(), /Running now/);
  assert.match(h.text(), /LOADED · \/one\.gguf/);
});
test('a model switch labels the requested target separately from the still-serving model', async t => {
  const h = await mount(t, {
    list_models: () => [model('/one.gguf'), model('/two.gguf')],
    detect_vault: () => ({ detected: true, storage_kind: 'local', vault_root: '/existing/vault' }),
    get_model_setup_assessment: () => ({ schema_version: 1, catalog_state: 'ready', eligible_now: true, assets_ready: true, reason: '', decisions: [], device: { backends: [] }, local_models: [] }),
    start_model_server: () => new Promise(() => {}),
  });
  const cards = [...h.container.querySelectorAll('.recording-item')];
  await h.click(cards[1]);
  await h.click(h.button('Switch model') ?? h.button('Load Model'));
  assert.match(h.text(), /LOADING · target \/two\.gguf · current \/one\.gguf still serving/);
  assert.match(cards[0].textContent, /Still serving/);
  assert.match(cards[1].textContent, /Starting target/);
  assert.ok(h.calls.some(call => call.command === 'start_model_server'));
});

test('manual Load Model remains available with Cloud-only SmartBridge mode', async t => {
  let started = false;
  const h = await mount(t, {
    smartbridge_settings: ({ request }) => {
      assert.deepEqual(request, { action: 'view' });
      return { mode: 'cloud', provider: 'openrouter', model: 'fixture-cloud', configured: true,
        authorized: true, dispatch_enabled: true };
    },
    get_model_status: () => started ? 'LOADED' : 'NOT_LOADED',
    check_model_health: () => started ? { model_id: '/one.gguf' } : {},
    start_model_server: () => { started = true; return 54000; },
  });
  assert.equal(h.calls.filter(call => call.command === 'start_model_server').length, 0);
  await h.click(h.container.querySelector('.recording-item'));
  await h.click(h.button('Switch model') ?? h.button('Load Model'));
  assert.equal(h.calls.filter(call => call.command === 'start_model_server').length, 1);
  assert.equal(started, true);
});
test('a failed legacy/package replacement keeps the healthy incumbent visible', async t => {
  const h = await mount(t, {
    list_models: () => [model('/one.gguf'), model('/two.gguf')],
    detect_vault: () => ({ detected: true, storage_kind: 'removable', vault_root: '/existing/vault' }),
    get_model_status: () => 'LOADED',
    check_model_health: () => ({ model_id: '/one.gguf' }),
    start_model_server: () => { throw new Error('replacement admission failed'); },
  });
  const cards = [...h.container.querySelectorAll('.recording-item')];
  await h.click(cards[1]);
  await h.click(h.button('Switch model') ?? h.button('Load Model'));
  assert.match(h.text(), /Selection: \/two\.gguf/);
  assert.match(h.text(), /LOADED · \/one\.gguf/);
  assert.match(h.text(), /replacement admission failed/);
  assert.equal(h.calls.filter(call => call.command === 'stop_model_server').length, 0);
});
test('a failed replacement with no healthy serving model is reported as an error', async t => {
  const h = await mount(t, {
    list_models: () => [model('/one.gguf'), model('/two.gguf')],
    detect_vault: () => ({ detected: true, storage_kind: 'removable', vault_root: '/existing/vault' }),
    get_model_status: () => 'NOT_LOADED',
    check_model_health: () => ({}),
    start_model_server: () => { throw new Error('candidate could not start'); },
  });
  await h.click([...h.container.querySelectorAll('.recording-item')][1]);
  await h.click(h.button('Switch model') ?? h.button('Load Model'));
  assert.match(h.text(), /\bERROR\b/);
  assert.match(h.text(), /candidate could not start/);
  assert.doesNotMatch(h.text(), /LOADED · \/one\.gguf/);
  assert.equal(h.calls.filter(call => call.command === 'stop_model_server').length, 0);
});
test('active launcher settings stay separate from next-load requests and survive refresh', async t => {
  const active = { ...config, context_size: 16384, cache_type_k: 'q4_0', cache_type_v: 'q4_0' };
  const report = { requested_model_path: '/one.gguf', requested_context: 16384, started_model_path: '/one.gguf', started_context: 16384, started_config: active, fallback: false, note: '', reasons: [] };
  const requested = { ...config, context_size: 16384, cache_type_k: 'q8_0', cache_type_v: 'q8_0' };
  const h = await mount(t, { get_start_report: () => report, get_model_config: () => requested });
  assert.match(h.text(), /Active runtime · launcher report/);
  assert.match(h.text(), /16,384 context · K cache q4_0 · V cache q4_0/);
  assert.match(h.text(), /Next load configuration/);
  assert.match(h.text(), /Pre-load context estimate/);
  assert.match(h.text(), /Final admission rechecks available RAM, measured VRAM, and commit headroom/);
  assert.match(h.text(), /active runtime above is the launcher-reported value/);
  await h.click(h.button('Refresh observations'));
  assert.match(h.text(), /16,384 context · K cache q4_0 · V cache q4_0/);
});
test('active load receipt distinguishes requested context and KV cache from SmartDeploy-admitted values', async t => {
  const active = { ...config, context_size: 8192, cache_type_k: 'q4_0', cache_type_v: 'q4_0' };
  const report = {
    requested_model_path: '/one.gguf', requested_context: 16384,
    requested_cache_type_k: 'q8_0', requested_cache_type_v: 'q8_0',
    started_model_path: '/one.gguf', started_context: 8192, started_config: active,
    fallback: true, note: 'SmartDeploy reduced context and KV precision after measured admission.', reasons: [],
  };
  const h = await mount(t, { get_start_report: () => report });
  assert.match(h.text(), /Last load request · 16,384 context · K q8_0 · V q8_0/);
  assert.match(h.text(), /Active launch · 8,192 context · K q4_0 · V q4_0/);
  assert.match(h.text(), /SmartDeploy reduced context and KV precision after measured admission\./);
});
test('switching models restores the model profile instead of carrying a smaller admitted context forward', async t => {
  const requested = { ...config, context_size: 16384, cache_type_k: 'q8_0', cache_type_v: 'q8_0' };
  const admitted = { ...requested, context_size: 4096, cache_type_k: 'q4_0', cache_type_v: 'q4_0' };
  const report = { requested_model_path: '/one.gguf', requested_context: 16384, started_model_path: '/one.gguf', started_context: 4096, started_config: admitted, fallback: true, note: 'SmartDeploy reduced this model to fit measured hardware.', reasons: [] };
  const h = await mount(t, {
    get_model_config: () => requested,
    get_start_report: () => report,
    start_model_server: () => undefined,
    stop_model_server: () => undefined,
    check_model_health: () => ({ model_id: '/one.gguf' }),
  });
  await h.click(h.button('Switch model') ?? h.button('Load Model'));
  assert.match(h.text(), /4,096 context · K cache q4_0 · V cache q4_0/);
  const cards = [...h.container.querySelectorAll('.recording-item')];
  await h.click(cards[1]);
  const settings = h.container.querySelector('#model-configuration').nextElementSibling.nextElementSibling;
  assert.equal(settings.querySelectorAll('select')[0].value, '16384');
  assert.equal(settings.querySelectorAll('select')[1].value, 'q8_0');
  assert.match(h.text(), /Next load configuration/);
});
test('legacy serving lanes recover model identity from live health when no start report exists', async t => {
  const h = await mount(t, { check_model_health: () => ({ model_id: '/two.gguf' }) });
  assert.match(h.text(), /LOADED · \/two\.gguf/);
});
test('Check Health does not replace or hide configuration and controls', async t => {
  const h = await mount(t, { check_model_health: () => ({ model_id: 'real-response-shape' }) });
  await h.click(h.button('Check Health'));
  assert.match(h.text(), /Health response \(not workflow qualification\)/);
  assert.ok(h.button('Switch model') ?? h.button('Load Model'));
  assert.ok(h.container.querySelector('#model-configuration'));
});
test('a cache staging response for a previous selection cannot label the new selection verified', async t => {
  let resolveStage;
  const h = await mount(t, { stage_model_cache: () => new Promise(resolve => { resolveStage = resolve; }) });
  await h.click(h.button('Stage to host cache'));
  await h.click([...h.container.querySelectorAll('.recording-item')][1]);
  await act(async () => resolveStage({ staged: true, cached_path: '/cached/one.gguf', size_bytes: 1 }));
  await h.flush();
  assert.match(h.text(), /Selection: \/two.gguf/);
  assert.doesNotMatch(h.text(), /Verified cache marker present/);
});
test('cache probe failures remain unknown and errors do not hide advanced controls', async t => {
  const h = await mount(t, { model_cache_status: () => { throw new Error('no manifest'); }, check_model_health: () => { throw new Error('offline'); } });
  assert.match(h.text(), /Unknown \/ cache probe unavailable/);
  await h.click(h.button('Check Health'));
  assert.ok(h.button('Switch model') ?? h.button('Load Model'));
  assert.ok(h.container.querySelector('#model-configuration'));
});
test('source metadata renders as text, not markup or a verified-content badge', async t => {
  const id = '<img src=x onerror=alert(1)>';
  const h = await mount(t, { list_documents: () => [{ id, title: 'Existing source', document_type: 'PDF', file_size_bytes: 30, source_platform: 'ANDROID', word_count: 0, page_count: null }] }, DocumentsView);
  assert.match(h.text(), /Recorded words: 0/);
  assert.ok(h.text().includes(id));
  assert.equal(h.container.querySelectorAll('img').length, 0);
  assert.match(h.text(), /Metadata is not proof/);
  assert.match(h.text(), /no OCR fallback/);
  assert.deepEqual(h.calls.map(c => c.command), ['detect_vault', 'list_documents']);
});

// Mounted synthetic assessments exercise the actual UI join (not native qualification).
function choiceFixture() {
  const light = { id: 'small', path: '/one.gguf', expected_sha256: 'a'.repeat(64), present: true, hash_verified: true,
    outcome: 'ALLOWED_WITH_LIMITS', state: 'UNKNOWN', required_available_bytes: 3 * 2**30,
    weights_bytes: null, kv_estimate_bytes: null, available_ram_bytes: null, context_tokens: 4096, reasons: ['Fit is estimated'] };
  const signed = { ...light, id: 'fit', path: '/two.gguf', expected_sha256: 'b'.repeat(64), state: 'QUALIFIED', outcome: 'RECOMMENDED', required_available_bytes: 6 * 2**30 };
  const local_choices = [
    { id: signed.id, sha256: signed.expected_sha256, role: 'QUALIFIED_FIT', evidence: 'QUALIFIED' },
    { id: light.id, sha256: light.expected_sha256, role: 'LIGHTER_FOOTPRINT', evidence: 'FITS_UNTESTED_NOT_QUALIFIED' },
  ];
  return {
    detect_vault: () => ({ detected: true, storage_kind: 'local', vault_root: '/existing/vault' }),
    list_models: () => [model(light.path), model(signed.path)],
    get_model_setup_assessment: () => ({ schema_version: 1, decisions: [], device: { backends: [] }, local_models: [light, signed], local_choices }),
  };
}

test('signed fit and lightweight choices preserve native order, RAM evidence and explicit load', async t => {
  const h = await mount(t, choiceFixture());
  const cards = [...h.container.querySelectorAll('.model-options button')];
  assert.equal(cards.length, 2);
  assert.match(cards[0].textContent, /Best qualified fit.*Signed qualification.*6\.0 GiB/);
  assert.match(cards[1].textContent, /Lightweight.*untested, not qualified.*3\.0 GiB/);
  await h.click(cards[0]);
  assert.equal(cards[0].getAttribute('aria-pressed'), 'true');
  assert.equal(cards[1].getAttribute('aria-pressed'), 'false');
  assert.match(h.text(), /Selected: \/two.gguf/);
  assert.match(h.text(), /LOADED · \/one.gguf/);
  assert.equal(h.calls.some(c => /^(start|stop)_model_server$/.test(c.command)), false);
  assert.equal(h.container.querySelectorAll('details select[aria-label],details input[aria-label]:not([aria-label="Local model path"])').length, 7);
  assert.ok(h.container.querySelector('[aria-label="Local model path"]'));
});

test('a signed suggestion without an available inventory match is not offered or silently replaced', async t => {
  const h = await mount(t, { ...choiceFixture(), list_models: () => [model('/one.gguf'), model('/two.gguf', false)] });
  assert.equal(h.container.querySelectorAll('.model-options button').length, 1);
  assert.match(h.text(), /No signed fit to suggest/);
  assert.doesNotMatch(h.text(), /Best qualified fit/);
});

test('adapter reload keeps requested context/KV across a multi-tier round trip', async t => {
  const paths = ['/12B.gguf', '/26B.gguf', '/27B.gguf', '/4B.gguf'];
  const adapter = { lora_adapter_path: '/accepted.gguf', lora_adapter_sha256: 'a'.repeat(64), lora_base_sha256: 'b'.repeat(64) };
  const requested = { ...config, model_path: paths[0], context_size: 32768, cache_type_k: 'q8_0', cache_type_v: 'q8_0' };
  const active = { ...requested, ...adapter, context_size: 4096, cache_type_k: 'q4_0', cache_type_v: 'q4_0' };
  const h = await mount(t, {
    list_models: () => paths.map(p => model(p)), get_model_config: () => requested,
    get_start_report: () => ({ requested_model_path: paths[0], requested_context: 32768,
      started_model_path: paths[0], started_context: 4096, started_config: active, fallback: true, note: 'Reduced' }),
    start_model_server: () => 1234, stop_model_server: () => undefined,
    check_model_health: () => ({ model_id: paths[0] }),
  });
  await h.click(h.button('Switch model') ?? h.button('Load Model'));
  const sent = h.calls.find(c => c.command === 'start_model_server').args.config;
  assert.deepEqual(sent, { ...requested, ...adapter, mmproj_path: undefined });
  for (const i of [1, 2, 3, 0]) await h.click(h.container.querySelectorAll('.recording-item')[i]);
  assert.equal(h.container.querySelector('[aria-label="Context Size"]').value, '32768');
  assert.match(h.text(), /4,096 context · K cache q4_0 · V cache q4_0/);
});

test('accepted adapter on A survives loading B and returns only to A with requested context/KV', async t => {
  const adapter = { lora_adapter_path: '/accepted.gguf', lora_adapter_sha256: 'a'.repeat(64), lora_base_sha256: 'b'.repeat(64) };
  const requested = { ...config, model_path: '/one.gguf', context_size: 32768, cache_type_k: 'q8_0', cache_type_v: 'q8_0' };
  const activeA = { ...requested, ...adapter, context_size: 4096, cache_type_k: 'q4_0', cache_type_v: 'q4_0' };
  let report = { requested_model_path: '/one.gguf', requested_context: 32768,
    started_model_path: '/one.gguf', started_context: 4096, started_config: activeA, fallback: true, note: 'Reduced' };
  let serving = '/one.gguf';
  const h = await mount(t, {
    list_models: () => [model('/one.gguf'), model('/two.gguf')],
    get_model_config: () => requested,
    get_start_report: () => report,
    start_model_server: ({ config: next }) => {
      serving = next.model_path;
      report = { requested_model_path: serving, requested_context: next.context_size,
        started_model_path: serving, started_context: 4096,
        started_config: serving === '/one.gguf' ? activeA : { ...next, context_size: 4096 },
        fallback: true, note: 'Reduced' };
      return 1234;
    },
    stop_model_server: () => undefined,
    check_model_health: () => ({ model_id: serving }),
  });
  const cards = () => h.container.querySelectorAll('.recording-item');
  await h.click(cards()[1]);
  await h.click(h.button('Switch model') ?? h.button('Load Model'));
  const firstLoad = h.calls.filter(call => call.command === 'start_model_server')[0].args.config;
  assert.equal(firstLoad.model_path, '/two.gguf');
  assert.equal(firstLoad.lora_adapter_path, undefined, 'A adapter must not attach to B');
  assert.equal(firstLoad.lora_adapter_sha256, undefined);
  assert.equal(firstLoad.lora_base_sha256, undefined);
  await h.click(cards()[0]);
  await h.click(h.button('Switch model') ?? h.button('Load Model'));
  const secondLoad = h.calls.filter(call => call.command === 'start_model_server')[1].args.config;
  assert.equal(secondLoad.model_path, '/one.gguf');
  assert.deepEqual({ lora_adapter_path: secondLoad.lora_adapter_path,
    lora_adapter_sha256: secondLoad.lora_adapter_sha256,
    lora_base_sha256: secondLoad.lora_base_sha256 }, adapter);
  assert.equal(secondLoad.context_size, 32768, 'SmartDeploy admission did not replace A request');
  assert.equal(secondLoad.cache_type_k, 'q8_0');
  assert.equal(secondLoad.cache_type_v, 'q8_0');
  assert.match(h.text(), /4,096 context · K cache q4_0 · V cache q4_0/, 'serving values remain separate');
});

test('cached A adapter survives B then reloads only through A verified cache alias', async t => {
  const cacheA = '/verified-cache/a.gguf';
  const adapter = { lora_adapter_path: '/accepted.gguf', lora_adapter_sha256: 'a'.repeat(64), lora_base_sha256: 'b'.repeat(64) };
  const requested = { ...config, model_path: '/one.gguf', context_size: 32768, cache_type_k: 'q8_0', cache_type_v: 'q8_0' };
  const activeA = { ...requested, ...adapter, model_path: cacheA, context_size: 4096, cache_type_k: 'q4_0', cache_type_v: 'q4_0' };
  let report = { requested_model_path: '/one.gguf', requested_context: 32768,
    started_model_path: cacheA, started_context: 4096, started_config: activeA, fallback: true, note: 'Reduced' };
  let serving = cacheA;
  const h = await mount(t, {
    list_models: () => [model('/one.gguf'), model('/two.gguf')],
    get_model_config: () => requested,
    model_cache_status: ({ modelPath, model_path }) => {
      const path = modelPath ?? model_path;
      return path === '/one.gguf'
        ? { staged: true, cached_path: cacheA, sha256: 'a'.repeat(64) }
        : { staged: false, cached_path: null, sha256: 'b'.repeat(64) };
    },
    get_start_report: () => report,
    start_model_server: ({ config: next }) => {
      serving = next.model_path;
      report = serving === cacheA
        ? { requested_model_path: '/one.gguf', requested_context: next.context_size,
            started_model_path: cacheA, started_context: 4096, started_config: activeA, fallback: true, note: 'Reduced' }
        : { requested_model_path: '/two.gguf', requested_context: next.context_size,
            started_model_path: '/two.gguf', started_context: 4096,
            started_config: { ...next, context_size: 4096 }, fallback: true, note: 'Reduced' };
      return 1234;
    },
    stop_model_server: () => undefined,
    check_model_health: () => ({ model_id: serving }),
  });
  const cards = () => h.container.querySelectorAll('.recording-item');
  await h.flush();
  await h.click(cards()[1]);
  await h.click(h.button('Switch model') ?? h.button('Load Model'));
  const firstLoad = h.calls.filter(call => call.command === 'start_model_server')[0].args.config;
  assert.equal(firstLoad.model_path, '/two.gguf');
  assert.equal(firstLoad.lora_adapter_path, undefined);
  assert.equal(firstLoad.lora_adapter_sha256, undefined);
  assert.equal(firstLoad.lora_base_sha256, undefined);
  await h.click(cards()[0]);
  await h.click(h.button('Switch model') ?? h.button('Load Model'));
  const secondLoad = h.calls.filter(call => call.command === 'start_model_server')[1].args.config;
  assert.equal(secondLoad.model_path, cacheA);
  assert.deepEqual({ lora_adapter_path: secondLoad.lora_adapter_path,
    lora_adapter_sha256: secondLoad.lora_adapter_sha256,
    lora_base_sha256: secondLoad.lora_base_sha256 }, adapter);
  assert.equal(secondLoad.context_size, 32768);
  assert.equal(secondLoad.cache_type_k, 'q8_0');
  assert.equal(secondLoad.cache_type_v, 'q8_0');
  assert.match(h.text(), /4,096 context · K cache q4_0 · V cache q4_0/);
});

test('first chat selection skips encoders and keeps text-only across switches', async t => {
  const chat = { ...model('/chat.gguf'), user_provided: true, mmproj_path: '/clip.gguf', mmproj_candidates: ['/clip.gguf'] };
  const h = await mount(t, {
    get_model_config: () => ({ ...config, model_path: '' }),
    get_model_status: () => 'NOT_LOADED',
    check_model_health: () => ({}),
    list_models: () => [{ ...model('/encoder.gguf'), artifact_role: 'embedding_or_ranking' }, chat, model('/other.gguf')],
  });
  const projector = () => h.container.querySelector('[aria-label="Vision projector"]');
  assert.equal(projector()?.value, '/clip.gguf');
  await act(async () => { projector().value = ''; projector().dispatchEvent(new window.Event('change', { bubbles: true })); });
  for (const i of [2, 1]) await h.click(h.container.querySelectorAll('.recording-item')[i]);
  assert.equal(projector()?.value, '');
});

test('refresh drops a stale projector even if its file still exists', async t => {
  let current = '/old.gguf';
  const h = await mount(t, {
    list_models: () => [{ ...model('/one.gguf'), user_provided: true, mmproj_path: current, mmproj_candidates: [current] }],
    check_file_exists: () => true, check_model_health: () => ({ model_id: '/one.gguf' }),
    start_model_server: () => 1234, stop_model_server: () => undefined,
  });
  current = '/new.gguf';
  await h.click(h.button('Refresh models'));
  await h.click(h.button('Switch model') ?? h.button('Load Model'));
  assert.equal(h.calls.find(c => c.command === 'start_model_server').args.config.mmproj_path, undefined);
});

const pc = {
  total: 24 * 2**30, available: 17 * 2**30, free: 30 * 2**30, runtime: true,
  choices: [
    {id:'e4b', min_ram:8, fits:true, comfortable:true, bytes:5968723904, present:false},
    {id:'12b', min_ram:16, fits:true, comfortable:true, bytes:7837647488, present:false},
  ],
};

async function smartDeploy(t, device = pc, install) {
  let items = [];
  let running = '';
  return mount(t, {
    detect_vault: () => ({ detected: true, storage_kind: 'local', vault_root: '/existing/vault' }),
    list_models: () => items,
    get_model_status: () => running ? 'LOADED' : 'NOT_LOADED',
    check_model_health: () => ({ model_id: running }),
    get_model_setup_assessment: () => ({ catalog_state:'UNCONFIGURED', decisions:[], device:{backends:[]}, local_models:[] }),
    desktop_model_choices: () => device,
    install_desktop_models: ({ids}) => {
      if (install) return install();
      items = ids.map(id => ({ ...model('/' + id + '.gguf'), user_provided:true }));
      return items;
    },
    start_model_server: ({config}) => { running = config.model_path; return 54000; },
  }, () => React.createElement(ModelManager, { setup:'local' }));
}

for (const ids of [['e4b'], ['12b'], ['12b','e4b']]) {
  test('SmartDeploy installs only the checked models and starts one: ' + ids.join(' + '), async t => {
    const h = await smartDeploy(t);
    assert.match(h.text(), /Gemma 4 12B · Recommended/);
    assert.ok(!h.calls.some(c => c.command === 'install_desktop_models'));
    for (const id of ids) await h.click(h.container.querySelector('input[aria-label="Gemma 4 ' + id.toUpperCase() + '"]'));
    const go = [...h.container.querySelectorAll('button')].find(b => /^Install [0-9]/.test(b.textContent));
    assert.equal(go?.disabled, false);
    await h.click(go);
    assert.deepEqual(h.calls.filter(c => c.command === 'install_desktop_models').map(c => c.args.ids), [ids]);
    assert.deepEqual(h.calls.filter(c => c.command === 'start_model_server').map(c => c.args.config.model_path), ['/' + ids[0] + '.gguf']);
    assert.ok(!h.calls.some(c => c.command === 'local_startup_preference' && c.args.enabled));
  });
}

test('SmartDeploy blocks a combined download without enough disk space', async t => {
  const h = await smartDeploy(t, {...pc, free:10*2**30});
  for (const el of h.container.querySelectorAll('input[aria-label^="Gemma 4"]')) await h.click(el);
  assert.match(h.text(), /Choose one model or free up more space/);
  assert.ok([...h.container.querySelectorAll('button')].find(b => /^Install [0-9]/.test(b.textContent))?.disabled);
});

test('SmartDeploy recommends E4B on a smaller PC and does not start failed downloads', async t => {
  const h = await smartDeploy(t, {...pc, choices:[pc.choices[0], {...pc.choices[1],fits:false}]},
    () => { throw new Error('Checksum mismatch'); });
  assert.match(h.text(), /Gemma 4 E4B · Recommended/);
  assert.ok(h.container.querySelector('input[aria-label="Gemma 4 12B"]').disabled);
  await h.click(h.container.querySelector('input[aria-label="Gemma 4 E4B"]'));
  await h.click([...h.container.querySelectorAll('button')].find(b => /^Install [0-9]/.test(b.textContent)));
  assert.match(h.text(), /Checksum mismatch/);
  assert.ok(!h.calls.some(c => c.command === 'start_model_server'));
});

test('SmartDeploy counts only the remaining download when resuming', async t => {
  const h=await smartDeploy(t, {...pc, free:3*2**30, choices:[{...pc.choices[0],partial:5e9},pc.choices[1]]});
  await h.click(h.container.querySelector('input[aria-label="Gemma 4 E4B"]'));
  assert.match(h.text(), /Resume · 0.97 GB left/);
  assert.equal(h.button('Install 0.97 GB and load Gemma 4 E4B')?.disabled,false);
});

test('a local GGUF defaults to private copying and can be linked instead', async t => {
  const h = await mount(t, {
    detect_vault: () => ({ detected:true, storage_kind:'local', vault_root:'/existing/vault' }),
    desktop_model_choices: () => pc,
    get_model_setup_assessment: () => ({ catalog_state:'UNCONFIGURED', decisions:[], device:{backends:[]}, local_models:[] }),
    register_user_model: () => { throw new Error('Synthetic import stopped'); },
  }, () => React.createElement(ModelManager, { setup:'local' }));
  const input = h.container.querySelector('[aria-label="Local model path"]');
  const toggle = [...h.container.querySelectorAll('label')].find(label =>
    label.textContent.includes('Copy models and vision files')).querySelector('input');
  assert.ok(toggle.checked);
  const path = '/my local models/model.gguf';
  const win = input.ownerDocument.defaultView;
  await act(async () => {
    Object.getOwnPropertyDescriptor(win.HTMLInputElement.prototype,'value').set.call(input,path);
    input.dispatchEvent(new win.Event('input',{bubbles:true}));
  });
  await h.click(h.button('Add model'));
  assert.match(h.text(), /Synthetic import stopped/);
  await h.click(toggle);
  assert.equal(toggle.checked,false);
  await h.click(h.button('Add model'));
  assert.deepEqual(h.calls.filter(c=>c.command==='register_user_model').map(c=>c.args),
    [{path,copyToVault:true},{path,copyToVault:false}]);
  assert.ok(!h.calls.some(c=>c.command==='start_model_server'));
});
