import { test } from 'node:test';
import assert from 'node:assert/strict';
import { buildSync } from 'esbuild';
import { fileURLToPath } from 'node:url';

// No DOM, vault or external dependency root needed. Bundle production helpers in memory.
const built = buildSync({
  stdin: { contents: `export * from './skillExchange'; export {learningApi} from './learning';`,
    resolveDir: fileURLToPath(new URL('../src/lib/', import.meta.url)) },
  bundle: true, platform: 'node', format: 'esm', write: false,
});
const { parseProcedure, exportProcedure, learningApi } = await import(`data:text/javascript;base64,${Buffer.from(built.outputFiles[0].contents).toString('base64')}`);
const draft = { title: 'Résumé: weekly', steps: '1. List "done" tasks.\n2. Review: 👋' };
const packet = {format: 'unoone.procedure.v1', ...draft};

test('only format, title and steps cross the exchange boundary', () => {
  const json = exportProcedure({...draft, skill_id:'hidden', status:'verified', workspace:'company', receipt:{}, origin_correction_id:'secret'});
  assert.deepEqual(JSON.parse(json),packet);
  assert.deepEqual(parseProcedure(json),draft);
});

test('schema rejects duplicate and unknown fields, versions, identities, permissions, links and code', () => {
  for (const key of ['status','skill_id','workspace','approval','receipt','script','originCorrectionId','requested_capabilities','__proto__','constructor']) {
    assert.throws(() => parseProcedure(JSON.stringify({...packet,[key]:'bad'})));
  }
  for (const invalid of ['not json','https://example.org','null','[]',JSON.stringify([packet]),JSON.stringify(draft),
    JSON.stringify({...packet,format:'v2'}), JSON.stringify({...packet,title:[]}), JSON.stringify({...packet,steps:{}}),
    JSON.stringify(packet).replace('{','{"t\\u0069tle":"spoof",'), ' '.repeat(65537)]) assert.throws(() => parseProcedure(invalid));
  for (const steps of ['','\0','\u202Ehidden','\ud800','<script>','#!/bin/sh','```js','cmd.exe /c','https://example.org','data:text/plain,x','a.zip','😀'.repeat(8193)]) {
    assert.throws(() => parseProcedure(JSON.stringify({...packet,steps})));
    assert.throws(() => exportProcedure({...packet,steps}));
  }
  assert.throws(() => parseProcedure(JSON.stringify({...packet,title:'é'.repeat(257)})));
  assert.deepEqual(parseProcedure(JSON.stringify({...packet,steps:'a'.repeat(32768)})).steps.length,32768);
});

test('IPC carries exact opaque revisions without converting timezone or losing precision', async t => {
  const calls = [];
  globalThis.window = { __TAURI_INTERNALS__: { invoke: (name,args) => calls.push([name,args]) } };
  t.after(() => { delete globalThis.window; });
  const expectedRevision = '2026-11-08T12:00:00.123456789+03:00';
  await learningApi.skillSave(parseProcedure(JSON.stringify(packet)));
  await learningApi.skillVerify('x',expectedRevision);
  await learningApi.skillRemove('x',expectedRevision);
  await learningApi.skillCatalogApprove('y',expectedRevision);
  await learningApi.skillCatalogRemove('y',expectedRevision);
  assert.deepEqual(calls,[['learning_skill_save',draft],['learning_skill_verify',{skillId:'x',expectedRevision}],
    ['learning_skill_remove',{skillId:'x',expectedRevision}],['learning_skill_catalog_approve',{skillKey:'y',expectedRevision}],
    ['learning_skill_catalog_remove',{skillKey:'y',expectedRevision}]]);
});

test('production Skills workspace renders without a desktop host and offers only explicit review actions', async () => {
  const { createRequire } = await import('node:module');
  const require = createRequire(import.meta.url);
  const { createElement } = require('react');
  const { renderToStaticMarkup } = require('react-dom/server');
  const ui = buildSync({ entryPoints:[fileURLToPath(new URL('../src/components/KnowledgeView.tsx', import.meta.url))],
    bundle:true, platform:'node', format:'cjs', jsx:'automatic', external:['react','react/*'], write:false });
  const mod = { exports: {} };
  new Function('module','require',ui.outputFiles[0].text)(mod,require);
  const html = renderToStaticMarkup(createElement(mod.exports.KnowledgeView,{initialTab:'sources'}));
  for (const id of ['skill-import-preview','skill-save','skill-review-filter','skill-jump-history','autoskill-consent','autoskill-build']) {
    assert.ok(html.includes(`data-kn="${id}"`), id);
  }
  assert.doesNotMatch(html,/data-kn="skill-(?:export-output|import-save|pack-path|pack-import)"/);
});
