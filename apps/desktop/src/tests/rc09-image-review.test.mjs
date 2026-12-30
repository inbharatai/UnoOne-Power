import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const frontend = fileURLToPath(new URL('../', import.meta.url));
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
await build({ entryPoints: [join(frontend, 'src/components/CloudReview.tsx')], outfile,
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

const review = {
  id:'one-image',provider:'openrouter',model:'sample/image-v1',maximum:null,cost_unknown:true,
  input_bytes_limit:8192,output_token_limit:null,provider_managed_output:true,
  image_destination:'C:/synthetic/desktop',payload:JSON.stringify({
    model:'sample/image-v1',prompt:'a blue kite',response_format:'b64_json',n:1,aspect_ratio:'1:1',
  })
};
test('explicit image review shows provider, exact payload and approved destination',async t=>{
  const listeners=await mount(t);
  await act(async()=>listeners.get('unoone:cloud-review')({payload:review}));
  assert.match(document.body.textContent,/sample\/image-v1/);
  assert.match(document.body.textContent,/synthetic\/desktop/);
  assert.match(document.body.textContent,/a blue kite/);
  assert.doesNotMatch(document.body.textContent,/4,096 tokens/);
  assert.equal(globalThis.__cloudReviewCalls.length,0);
  const deny=[...document.querySelectorAll('button')].find(b=>b.textContent.includes('send'));
  assert.ok(deny);
  await act(async()=>deny.click());
  assert.deepEqual(globalThis.__cloudReviewCalls,[{command:'decide_cloud_once',args:{id:'one-image',allow:false}}]);
});
for(const [problem,override] of [
  ['unreviewed tools',{payload:JSON.stringify({...JSON.parse(review.payload),tools:[]})}],
  ['wrong model',{model:'unexpected'}],
  ['missing destination',{image_destination:undefined}],
  ['empty target',{image_destination:''}],
  ['oversized prompt',{payload:JSON.stringify({...JSON.parse(review.payload),prompt:'x'.repeat(8193)})}],
])test('image review rejects '+problem,async t=>{
  const listeners=await mount(t);
  await act(async()=>listeners.get('unoone:cloud-review')({payload:{...review,...override}}));
  assert.equal(document.querySelectorAll('button').length,0);
  assert.match(document.body.textContent,/No cloud approval was confirmed/);
});

for (const provider of ['ollama_cloud','sarvam','openrouter']) {
  test(provider+' shows one prior exchange for a separately reviewed follow-up',async t=>{
    const listeners=await mount(t);
    const request={...review,provider,model:'fixture',image_destination:null,previous_exchange:true,
      payload:JSON.stringify({model:'fixture',stream:false,messages:[{role:'user',content:'marker_729\nDouble that'}]})};
    await act(async()=>listeners.get('unoone:cloud-review')({payload:request}));
    assert.match(document.body.textContent,/previous question and answer/);
    assert.match(document.querySelector('details[open]').textContent,/marker_729/);
    assert.equal(globalThis.__cloudReviewCalls.length,0);
    await act(async()=>document.querySelector('button').click());
    assert.deepEqual(globalThis.__cloudReviewCalls,[{command:'decide_cloud_once',args:{id:request.id,allow:false}}]);
  });
}

test('desktop review offers explicit scoped reuse and sends the reuse flag', async t => {
  const listeners = await mount(t);
  const request = {
    ...review,
    id: 'desktop-1',
    provider: 'ollama_cloud',
    model: 'fixture',
    image_destination: null,
    provider_managed_output: false,
    output_token_limit: 4096,
    desktop_review: true,
    payload: JSON.stringify({
      model: 'fixture',
      stream: false,
      max_tokens: 4096,
      messages: [{ role: 'user', content: '{"untrusted_desktop_observation":"Calculator 12","observation_id":"abc123"}' }],
      tools: [{ type: 'function', function: { name: 'computer.act' } }],
    }),
  };
  await act(async () => listeners.get('unoone:cloud-review')({ payload: request }));
  const reuse = [...document.querySelectorAll('button')].find(button => button.textContent.includes('Reuse this exact result'));
  assert.ok(reuse);
  await act(async () => reuse.click());
  assert.deepEqual(globalThis.__cloudReviewCalls, [{ command: 'decide_cloud_once', args: { id: 'desktop-1', allow: true, reuse: true } }]);
});
