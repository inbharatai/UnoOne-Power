// Mounted React and mocked IPC only. The real vault and intent predicates
// have separate Rust tests. Never transmit these fixtures to a provider.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {mountChat,reply,act,deferred} from './chat-view-harness.mjs';

function profile(mode,provider) {
  return {mode, provider, model:'sample-32b', configured:true, connected:[provider],
    permission:'askfirst',authorized:false,limit_micro:0,held_micro:0,dispatch_enabled:false,
    manual_unpriced_authorized:true,manual_requests_used:0,manual_request_limit:3,
    manual_uncertain_unacknowledged:0,auto_handoff:mode==='hybrid',revision:2,tool_support:true};
}

const modes=['local','hybrid','cloud'];
for (const [i,from] of modes.entries()) for(const [j,to] of modes.entries()) {
  const provider=['openrouter','ollama_cloud','sarvam'][(i+j)%3];
  test('same conversation after '+from+' to '+to+' with '+provider,async t=>{
    let active=profile(from,'openrouter');
    const outputs=['synthetic blue kite','Saved request from the same thread'];
    const ui=await mountChat(t,{turns:[],chatProps:{onOpenProviders(){}},
      commands:{smartbridge_settings:()=>active},
      harness:()=>({...reply(outputs.shift()),route_reason:outputs.length?'fixture':'local_history_readback'})});
    await ui.send('Repeat the words blue kite.');
    const first=ui.ipc('harness_chat')[0];
    assert.ok(first.conversationId);
    active={...profile(to,provider),model:'sample-8b'};
    await ui.rerender({active:false});
    await ui.rerender({active:true});
    await ui.send('what was the last thing I did?',{enter:true});
    const second=ui.ipc('harness_chat')[1];
    assert.equal(second.conversationId,first.conversationId);
    assert.equal(second.message,'what was the last thing I did?');
    if(to==='cloud')assert.deepEqual(second.conversationHistory,[]);
    assert.match(ui.text(),/Saved request from the same thread/);
    assert.equal(ui.ipc('agent_chat').length,0);
    assert.equal(ui.ipc('save_chat_turn')[0].sessionId,first.conversationId);
  });
}
test('a pending durable save finishes before another message is admitted',async t=>{
  const saved=deferred();
  const ui=await mountChat(t,{turns:[],commands:{save_chat_turn:()=>saved.promise}});
  await ui.send('a first test');
  assert.equal(ui.ipc('save_chat_turn').length,1);
  assert.ok(ui.textarea().disabled, 'input stays locked until the durable save settles');
  assert.equal(ui.ipc('harness_chat').length,1);
  await act(async()=>saved.resolve('stored'));
  await ui.flush();
  assert.ok(!ui.textarea().disabled);
  await ui.send('What did I just ask?');
  assert.equal(ui.ipc('harness_chat').length,2);
});
test('original spelling reaches native dispatch unchanged in all modes',async t=>{
  let active=profile('local','openrouter');
  const ui=await mountChat(t,{turns:[],chatProps:{onOpenProviders(){}},commands:{smartbridge_settings:()=>active}});
  const prompt='drwa an image of a human playing gitar and save in dekstop';
  for(const mode of modes){
    active=profile(mode,'openrouter');
    await ui.rerender({active:false});
    await ui.rerender({active:true});
    await ui.send(prompt);
  }
  assert.deepEqual(ui.ipc('harness_chat').map(a=>a.message),[prompt,prompt,prompt]);
  assert.equal(ui.ipc('agent_chat').length,0);
});

test('the Hybrid chip distinguishes disabled handoff from automatic local first',async t=>{
  let active={...profile('hybrid','openrouter'),auto_handoff:false};
  const ui=await mountChat(t,{turns:[],chatProps:{onOpenProviders(){}},
    commands:{smartbridge_settings:()=>active}});
  assert.match(ui.text(),/Hybrid · auto handoff off/);
  active={...active,auto_handoff:true,revision:3};
  await ui.rerender({active:false});
  await ui.rerender({active:true});
  assert.doesNotMatch(ui.text(),/auto handoff off/);
  assert.match(ui.text(),/Hybrid · [^·]{1,40} first/);
});
test('failed delivery is visible and saves the exact output without replay',async t=>{
  const ui=await mountChat(t,{turns:[],chatProps:{onOpenProviders(){}},
    commands:{smartbridge_settings:()=>profile('hybrid','openrouter'),
      harness_ack_return:()=>{throw Error('fixture delivery refused');}},
    harness:()=>({...reply('recorded fixture'),return_receipt:'single-delivery'})});
  await ui.send('a synthetic test');
  assert.equal(ui.ipc('harness_chat').length,1);
  const session=ui.ipc('harness_chat')[0].conversationId;
  assert.deepEqual(ui.ipc('harness_ack_return'),[{receipt:'single-delivery',conversationId:session,text:'recorded fixture'}]);
  assert.equal(ui.ipc('save_chat_turn').length,1);
  assert.match(ui.text(),/Delivery could not be confirmed/);
});

test('a long plan shows live counts and only public action labels until it closes', async t=>{
  const task=deferred();
  const ui=await mountChat(t,{turns:[],harness:()=>task.promise});
  await ui.send('Create a test file and read it back');
  const id=ui.ipc('harness_chat')[0].conversationId;
  const delta=(delta,conversation_id=id)=>ui.emit('chat-token',{conversation_id,delta});
  const card=()=>ui.container.querySelector('[data-testid="chat-plan-progress"]');
  const fence=String.fromCharCode(96).repeat(3);
  const start=fence+'unoone-plan\n';
  await delta(start+'{}','other-thread');
  assert.equal(card(),null);
  await delta(start+'{"objective":"hidden-goal","steps":[{"step_id":"a","tool_id":"fs.wr');
  assert.match(card().textContent,/Plan draft · \d+ characters received/);
  const before=card().textContent;
  await delta('ite","arguments":{"tool_id":"web.search","path":"hidden-path"}},{"tool_id":"fs.read"},{"tool_id":"untrusted-name"}]}');
  assert.notEqual(card().textContent,before);
  assert.match(card().textContent,/Proposed · Write file → Read file/);
  assert.doesNotMatch(ui.text(),/Search the web|hidden-path|hidden-goal|untrusted-name|step_id|unoone-plan/);
  assert.equal(ui.container.querySelector('[data-testid="chat-inline-activity"]'),null);
  await delta('\n'+fence);
  assert.equal(card(),null);
  await ui.emit('agent-progress',{run_id:id,phase:'call',tool:'fs.write',detail:'Writing file',at:'12:01'});
  assert.match(ui.container.querySelector('[data-testid="chat-inline-activity"]').textContent,/Writing file/);
  await act(async()=>task.resolve(reply('Finished fixture')));
  await ui.flush();
  assert.equal(card(),null);
  assert.doesNotMatch(JSON.stringify(ui.ipc('save_chat_turn')),/hidden-path|untrusted-name|characters received/);
});

test('a tool draft never shows arguments and ends with the turn',async t=>{
  const task=deferred();
  const ui=await mountChat(t,{turns:[],harness:()=>task.promise});
  await ui.send('Inspect a file');
  const id=ui.ipc('harness_chat')[0].conversationId;
  await ui.emit('chat-token',{conversation_id:id,delta:String.fromCharCode(96).repeat(3)+'tool_code\nprivate-path'});
  assert.match(ui.text(),/Action draft/);
  assert.doesNotMatch(ui.text(),/private-path/);
  await act(async()=>task.resolve(reply('Done')));
  await ui.flush();
  assert.doesNotMatch(ui.text(),/private-path|Action draft/);
});

test('with Cloud unavailable a history question can only ask for a device read',async t=>{
  const unavailable={...profile('cloud','openrouter'),configured:false,
    manual_unpriced_authorized:false,manual_uncertain_unacknowledged:1};
  const ui=await mountChat(t,{turns:[],chatProps:{onOpenProviders(){}},
    commands:{smartbridge_settings:()=>unavailable},
    harness:()=>({...reply('A saved local answer'),route_reason:'local_history_readback'})});
  await ui.send('What was the last thing I did?');
  const call=ui.ipc('harness_chat')[0];
  assert.equal(call.historyOnly,true);
  assert.equal(call.allowWorkspaceGoal,false);
  assert.deepEqual(call.conversationHistory,[]);
  assert.match(ui.text(),/A saved local answer/);
  assert.equal(ui.ipc('save_chat_turn').length,0);
  assert.equal(ui.ipc('agent_chat').length,0);
  await ui.send('What did I tell you about Atlas?',{enter:true});
  assert.equal(ui.ipc('harness_chat')[1].historyOnly,true);
  for(const phrase of ['what i last said','wht did i just ask','what was i working on?']){
    await ui.send(phrase,{enter:true});
    const read=ui.ipc('harness_chat').at(-1);
    assert.equal(read.message,phrase);
    assert.equal(read.historyOnly,true);
    assert.equal(read.allowWorkspaceGoal,false);
    assert.deepEqual(read.conversationHistory,[]);
  }
  assert.equal(ui.ipc('save_chat_turn').length,0);
});

test('switching providers keeps memory readbacks out of the next task and vault',async t=>{
  let active=profile('hybrid','sarvam');
  const ui=await mountChat(t,{turns:[],chatProps:{onOpenProviders(){}},
    commands:{smartbridge_settings:()=>active},
    harness:()=>({...reply('private-quoted-result'),route_reason:'local_history_readback'})});
  await ui.send('What is my name?');
  active=profile('cloud','ollama_cloud');
  await ui.rerender({active:false});
  await ui.rerender({active:true});
  await ui.send('What did I tell you about Atlas?');
  const calls=ui.ipc('harness_chat');
  assert.equal(calls.length,2);
  assert.equal(calls[0].conversationId,calls[1].conversationId);
  assert.doesNotMatch(JSON.stringify(calls[1]),/private-quoted-result/);
  assert.equal(ui.ipc('save_chat_turn').length,0);
});

for(const mode of ['hybrid','cloud']) test(mode+' HTTP 429 keeps activity, never retries and still permits device recall',async t=>{
  const task=deferred();
  let settings=profile(mode,'openrouter'), n=0;
  const ui=await mountChat(t,{turns:[],chatProps:{onOpenProviders(){}},
    commands:{smartbridge_settings:()=>settings},
    harness:()=>++n===1?task.promise:{...reply('History from this device'),route_reason:'local_history_readback'}});
  const prompt='what are the top 5 news in canada  tdy';
  await ui.send(prompt);
  const id=ui.ipc('harness_chat')[0].conversationId;
  await ui.emit('agent-progress',{run_id:id,phase:'call',tool:'web.search',detail:'Search requested',at:'12:02',code_preview:'never-echo'});
  settings={...settings,manual_uncertain_unacknowledged:1};
  await act(async()=>task.reject(Error('invalid_input:bridge.structured: Stage withheld: provider rate-limited or out of quota (HTTP 429). Check grants, attempt and tool receipts before continuing')));
  await ui.flush();
  assert.equal(ui.ipc('harness_chat').length,1);
  assert.equal(ui.ipc('agent_chat').length,0);
  assert.equal(ui.ipc('harness_chat')[0].message,prompt);
  assert.equal(ui.ipc('save_chat_turn').length,1);
  assert.match(ui.text(),/HTTP 429/);
  assert.match(ui.text(),/did not retry/);
  assert.doesNotMatch(ui.text(),/invalid_input|Agent pipeline stopped|never-echo/);
  const activity=ui.container.querySelector('.chat-message.assistant button[aria-expanded]');
  assert.ok(activity);
  await ui.click(activity);
  assert.match(ui.text(),/web.search/);
  assert.doesNotMatch(ui.text(),/never-echo/);
  await ui.send('What was the last thing I did?');
  assert.equal(ui.ipc('harness_chat').length,2);
  if(mode==='cloud')assert.equal(ui.ipc('harness_chat')[1].historyOnly,true);
  assert.match(ui.text(),/History from this device/);
  assert.equal(ui.ipc('save_chat_turn').length,1);
});
