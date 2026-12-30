import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const frontend = fileURLToPath(new URL('../../', import.meta.url));
const require = createRequire(join(frontend, 'package.json'));
const toolRoot = process.env.READINESS_TEST_TOOL_ROOT;
if (!toolRoot) throw new Error('Set READINESS_TEST_TOOL_ROOT to the prepared lab DOM test tools.');
const tools = createRequire(join(toolRoot, 'package.json'));
const { JSDOM } = tools('jsdom');
const React = require('react');
const { act } = React;
const { build } = require('esbuild');
const dir = mkdtempSync(join(tmpdir(), 'unoone-cloud-review-'));
process.on('exit', () => rmSync(dir, { recursive: true, force: true }));
const outfile = join(dir, 'cloud-review.cjs');
await build({ define: { __SMARTBRIDGE_UI__: 'true' }, entryPoints: [join(frontend, 'src/components/CloudReview.tsx')], outfile,
  bundle: true, platform: 'node', format: 'cjs', jsx: 'automatic',
  plugins: [
    { name: 'real-react', setup(builder) {
      builder.onResolve({ filter: /^react(?:\/.*)?$/ }, ({ path }) => ({ path: require.resolve(path), external: true }));
    } },
    { name: 'mock-tauri', setup(builder) {
      builder.onResolve({ filter: /^@tauri-apps\/api\/(event|core)$/ }, ({ path }) => ({ path, namespace: 'tauri-mock' }));
      builder.onLoad({ filter: /.*/, namespace: 'tauri-mock' }, ({ path }) => ({
        loader: 'js', contents: path.endsWith('/event')
          ? 'exports.listen=async (name,callback)=>{globalThis.__cloudReviewListeners.set(name,callback);return ()=>globalThis.__cloudReviewListeners.delete(name)};'
          : 'exports.invoke=async (command,args)=>{globalThis.__cloudReviewCalls.push({command,args});return true};',
      }));
    } },
  ] });
const { CloudReview } = require(outfile);

async function mount(t) {
  const dom = new JSDOM('<div id="app"></div>', { url: 'https://fixture.invalid/' });
  const keys = ['window', 'document', 'Event', 'HTMLElement', 'IS_REACT_ACT_ENVIRONMENT'];
  const old = keys.map(key => Object.getOwnPropertyDescriptor(globalThis, key));
  keys.forEach(key => Object.defineProperty(globalThis, key, { configurable: true,
    value: key === 'IS_REACT_ACT_ENVIRONMENT' ? true : dom.window[key] }));
  globalThis.__cloudReviewListeners = new Map();
  globalThis.__cloudReviewCalls = [];
  const root = require('react-dom/client').createRoot(document.querySelector('#app'));
  t.after(async () => {
    await act(async () => root.unmount());
    dom.window.close();
    keys.forEach((key, index) => { if (old[index]) Object.defineProperty(globalThis, key, old[index]); else delete globalThis[key]; });
    delete globalThis.__cloudReviewListeners;
    delete globalThis.__cloudReviewCalls;
  });
  await act(async () => {
    root.render(React.createElement(CloudReview));
    await new Promise(resolve => setTimeout(resolve, 0));
  });
  return globalThis.__cloudReviewListeners;
}

const byokReview = {
  id: 'review-1', provider: 'openrouter', model: 'fixture-model', maximum: null, cost_unknown: true,
  input_bytes_limit: 50000, input_token_limit: 12000, output_token_limit: 4096,
  payload: '{"input":"test"}',
};

test('shows the approved input-byte ceiling with token limits before allowing once', async t => {
  const listeners = await mount(t);
  await act(async () => listeners.get('unoone:cloud-review')({ payload: byokReview }));
  assert.match(document.body.textContent, /Approved input allowance: 50,000 bytes/);
  assert.doesNotMatch(document.body.textContent, /checked against 12000 tokens/);
  assert.match(document.body.textContent, /Requested output: up to 4,096 tokens/);
  assert.ok([...document.querySelectorAll('button')].some(button => button.textContent.includes('Allow once')));
});

test('refuses an unpriced approval card whose input-byte ceiling is missing', async t => {
  const listeners = await mount(t);
  await act(async () => listeners.get('unoone:cloud-review')({ payload: { ...byokReview, input_bytes_limit: undefined } }));
  assert.match(document.body.textContent, /No cloud approval was confirmed/);
  assert.equal(document.querySelector('[role="alertdialog"]'), null);
});

test('rejects obsolete priced cards without offering an approval', async t => {
  const listeners = await mount(t);
  await act(async () => listeners.get('unoone:cloud-review')({ payload: {
    ...byokReview, cost_unknown: false, maximum: 1250,
    input_bytes_limit: null, input_token_limit: null,
  } }));
  assert.equal(document.querySelector('[role="alertdialog"]'), null);
  assert.match(document.body.textContent,/No cloud approval was confirmed/);
  assert.doesNotMatch(document.body.textContent,/USD|Allow once/);
});

test('Ollama Cloud approval identifies hosted destination and does not invent model limits',async t=>{
  const listeners=await mount(t);
  await act(async()=>listeners.get('unoone:cloud-review')({payload:{...byokReview,provider:'ollama_cloud'}}));
  assert.match(document.body.textContent,/Ollama Cloud \(ollama\.com\)/);
  assert.match(document.body.textContent,/input: not reported.*output: not reported/);
  assert.ok([...document.querySelectorAll('button')].some(b=>b.textContent==='Allow once'));
});

for(const invalid of [false,true]) test(`provider-managed review requires omitted output field: invalid=${invalid}`,async t=>{
  const listeners=await mount(t);
  const payload=JSON.stringify({model:'fixture-model',messages:[{role:'user',content:'one request'}],stream:false,...(invalid?{max_tokens:0}:{})});
  await act(async()=>listeners.get('unoone:cloud-review')({payload:{...byokReview,payload,provider_managed_output:true,input_token_limit:null,output_token_limit:null}}));
  assert.equal(!!document.querySelector('[role="alertdialog"]'),!invalid);
  if(!invalid)assert.match(document.body.textContent,/Output: provider default/);
});


test('scoped review shows local action alongside the expanded payload before allowing once', async t => {
  const listeners = await mount(t);
  const body = '{"model":"fixture-model","tools":[]}';
  const disclosure = 'Read one file in the approved folder; send only a yes/no match.';
  await act(async () => listeners.get('unoone:cloud-review')({payload:{...byokReview, payload:body, local_observation:disclosure}}));
  const dialog=document.querySelector('[role="alertdialog"]');
  assert.ok([...dialog.querySelectorAll(':scope > p')].some(p=>p.textContent.includes(disclosure)));
  assert.equal(dialog.querySelector('pre').textContent,body);
  assert.equal(dialog.querySelector('details').open,true);
  const allow=[...dialog.querySelectorAll('button')].find(button=>button.textContent==='Allow once');
  await act(async()=>allow.click());
  assert.deepEqual(globalThis.__cloudReviewCalls,[{command:'decide_cloud_once',args:{id:byokReview.id,allow:true}}]);
});
