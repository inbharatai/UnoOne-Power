import {test} from 'node:test';import assert from 'node:assert/strict';
import {preference,changePreference,watchAppearance} from '../src/lib/appearance.ts';
test('host preferences validate, track system changes and fall back to session scope',()=>{
 const cache=new Map(),events={};let light=false;
 globalThis.localStorage={getItem:k=>cache.get(k),setItem:(k,v)=>cache.set(k,v)};
 globalThis.document={documentElement:{dataset:{}}};globalThis.window={matchMedia:()=>({matches:light,addEventListener:(k,f)=>events[k]=f}),addEventListener:(k,f)=>events[k]=f};
 assert.equal(preference('language'),'auto');watchAppearance();assert.equal(document.documentElement.dataset.theme,'dark');
 assert.equal(changePreference('theme','system'),true);light=true;events.change();assert.equal(document.documentElement.dataset.theme,'light');
 assert.equal(changePreference('language','bn'),true);assert.equal(changePreference('language','unlisted'),false);assert.equal(preference('language'),'bn');
 cache.set('unoone.ui.language','bad');events.storage({key:'unoone.ui.language'});assert.equal(preference('language'),'auto');
 localStorage.setItem=()=>{throw Error('blocked')};assert.equal(changePreference('theme','dark'),false);assert.equal(document.documentElement.dataset.theme,'dark');
});
