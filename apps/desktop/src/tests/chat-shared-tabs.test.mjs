import test from 'node:test';import assert from 'node:assert/strict';
import {mountChat,act,grantRead,forgetReads} from './chat-view-harness.mjs';
test('only manually checked pages reach the next local turn; no transcript persistence or replay',async t=>{
 const ui=await mountChat(t,{turns:[],commands:{browser_dock:({pin})=>({tab:pin.tab,grant:100+pin.tab})}});
 await act(async()=>{for(const tab of [1,2,3])await grantRead({tab,generation:0},'https://fixture.test/',()=>true)});
 const marks=()=>[...ui.container.querySelectorAll('.tab-share-strip input')];assert.equal(marks().length,3);
 await ui.click(marks()[0]);await ui.click(marks()[2]);await ui.send('Compare the opening dates.');
 assert.deepEqual(ui.ipc('harness_chat')[0].sharedTabs,[{tab:1,grant:101},{tab:3,grant:103}]);assert.deepEqual(ui.ipc('harness_chat')[0].conversationHistory,[]);
 assert.equal(ui.ipc('save_chat_turn').length,0);assert.equal(ui.ipc('agent_chat').length,0);
 assert.ok(marks().every(x=>!x.checked));await ui.send('Continue');assert.equal(ui.ipc('harness_chat')[1].sharedTabs,undefined);
 assert.deepEqual(ui.ipc('harness_chat')[1].conversationHistory,[]);
 await ui.click(marks()[0]);await act(async()=>forgetReads(1));await ui.send('Read that page');assert.equal(ui.ipc('harness_chat').length,2);
 await ui.unmount();forgetReads();
});
