import test from 'node:test';import assert from 'node:assert/strict';
import {modelChoices} from '../src/lib/modelChoices.ts';
import {configure,editPolicy} from '../src/lib/smartbridge.ts';
const base={permission:'auto',mode:'hybrid',provider:'openrouter',model:'sample',limit:'20',authorized:true};
test('approval and operating mode are separate',()=>{assert.equal(configure(base).permission,'auto');assert.equal(configure({...base,permission:'askfirst'}).permission,undefined);assert.equal(editPolicy({limit_micro:0}).permission,'askfirst');assert.equal(configure({...base,permission:'anything'}),null);assert.equal(configure({...base,limit:'1000000001'}),null)});
const fit = {id:'small', expected_sha256:'a'.repeat(64), present:true, hash_verified:true, outcome:'ALLOWED_WITH_LIMITS', state:'UNKNOWN', required_available_bytes:10};
const signed = {...fit, id:'signed', expected_sha256:'b'.repeat(64), state:'QUALIFIED', outcome:'RECOMMENDED'};
const light = {role:'LIGHTER_FOOTPRINT', id:fit.id, sha256:fit.expected_sha256, evidence:'FITS_UNTESTED_NOT_QUALIFIED'};
const qualified = {role:'QUALIFIED_FIT', id:signed.id, sha256:signed.expected_sha256, evidence:'QUALIFIED'};
const resolve = (local_models, local_choices) => modelChoices({local_models, local_choices});
test('no recommendation without a native role, even for apparently qualified reports', () => {
  assert.deepEqual(resolve([fit,signed]), []);
  assert.deepEqual(resolve([signed], [{...qualified, role:undefined}]), []);
  assert.deepEqual(resolve([fit,signed], [light]), [{choice:light,report:fit}]);
});
test('native roles and order survive a smaller file and a larger context in inventory', () => {
  const other = {...signed,id:'other',expected_sha256:'c'.repeat(64),required_available_bytes:1,context_tokens:131072};
  assert.deepEqual(resolve([other,fit,signed],[qualified,light]), [{choice:qualified,report:signed},{choice:light,report:fit}]);
});
test('missing, ambiguous, stale, refused and mismatched references cannot produce cards', () => {
  for (const change of [{id:'other'}, {present:false}, {hash_verified:false}, {outcome:'REFUSED'}, {expected_sha256:null}, {expected_sha256:fit.expected_sha256}, {state:'WORKS_HERE'}])
    assert.deepEqual(resolve([{...signed,...change}],[qualified]), []);
  assert.deepEqual(resolve([signed,signed],[qualified]), []);
  assert.deepEqual(resolve([fit],[{...light,role:'QUALIFIED_FIT'}]), []);
});
test('native combined role renders once and aliases never pad a second card', () => {
  const alias = {...fit, expected_sha256:signed.expected_sha256.toUpperCase()};
  const combined = {...qualified,role:'LIGHTEST_AND_QUALIFIED'};
  assert.deepEqual(resolve([signed,alias],[combined]), [{choice:combined,report:signed}]);
  assert.equal(resolve([signed,alias],[qualified,{...light,sha256:qualified.sha256}]).length,1);
});
