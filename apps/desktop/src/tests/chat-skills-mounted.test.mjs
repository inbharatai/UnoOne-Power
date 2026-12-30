import test from 'node:test';
import assert from 'node:assert/strict';
import { mountChat, deferred, reply, turn } from './chat-view-harness.mjs';

function noLeaks(ui) {
  for (const name of ['provider_request', 'agent_chat', 'save_chat_turn', 'recall_semantic_turns']) {
    assert.deepEqual(ui.ipc(name), [], name);
  }
}

async function verifyBoundary(ui) {
  const n = ui.ipc('harness_chat').length;
  await ui.send('yes, continue');
  assert.equal(ui.ipc('harness_chat').length, n);
  assert.match(ui.text(), /State a new request/);
  await ui.send('Describe the solar system');
  assert.deepEqual(ui.ipc('harness_chat')[n].conversationHistory, []);
  await ui.send('Make a list of planets');
  assert.deepEqual(ui.ipc('harness_chat')[n + 1].conversationHistory, [
    {role:'user', content:'Describe the solar system'}, {role:'assistant', content:'Public answer'},
  ]);
}

test('malformed reserved families stop locally before provider dispatch or archive', async t => {
  const ui = await mountChat(t, {fullAccess:false, harness: () => reply('Public answer')});
  for (const text of [' Run skills : check my email', 'find\tskill? check my calendar', 'RUN\nSKILLS:', 'Find skill—test', 'Find skill', 'Export skills ? check my email', 'Export skill: Example | field=private']) {
    await ui.send(text);
    assert.match(ui.text(), /Use Find skill:/);
  }
  assert.deepEqual(ui.ipc('harness_chat'), []);
  noLeaks(ui);
  await verifyBoundary(ui);
});

for (const mode of ['success', 'blocked', 'failed', 'stop']) {
  test(`private Skills ${mode}: no fallback, no archive, no stale followup`, async t => {
    const pending = deferred();
    const ui = await mountChat(t, {fullAccess:false, harness: ({message}) => {
      if (!message.startsWith('FiNd')) return reply('Public answer');
      if (mode === 'stop') return pending.promise;
      if (mode === 'failed') throw new Error('raw secret');
      return {...reply('private result'), route_reason: mode === 'blocked' ? 'model_setup_blocked' : 'private_skill_readback'};
    }});
    await ui.send('FiNd skill: check my email and continue Small Giant', {enter:true});
    const [args] = ui.ipc('harness_chat');
    assert.deepEqual(args.conversationHistory, []);
    assert.equal(args.allowWorkspaceGoal, false);
    if (mode === 'stop') {
      await ui.click([...ui.container.querySelectorAll('button')].find(b => b.textContent.includes('■ Stop')));
      assert.equal(ui.ipc('harness_stop_run').length, 1);
      await ui.settle(pending, 'cancelled:skill: user', true);
      assert.match(ui.text(), /Stopped/);
    } else if (mode === 'failed') {
      assert.match(ui.text(), /Local Skills request stopped/);
      assert.doesNotMatch(ui.text(), /raw secret/);
    } else assert.match(ui.text(), /private result/);
    noLeaks(ui);
    await verifyBoundary(ui);
  });
}

test('local readback works without a loaded model and never enables workspace tools', async t => {
  const ui = await mountChat(t, {fullAccess:true, commands:{check_model_health:()=>{throw Error('offline')}, get_startup_status:()=>({phase:'ERROR'})}});
  await ui.type('Ordinary question');
  assert.equal(ui.sendButton().disabled, true);
  await ui.send('Run skills: First title | field=value');
  assert.equal(ui.ipc('harness_chat')[0].allowWorkspaceGoal, false);
  noLeaks(ui);
});

test('ordinary pinned rider reconciliation suppresses stale success, save and replay', async t => {
  const ui = await mountChat(t, {harness: ({message}) => message === 'Update my document'
    ? {...reply('stale success'), route_reason:'skill_reconcile'} : reply('Public answer')});
  await ui.send('Update my document');
  assert.match(ui.text(), /status is unknown. Check the destination/);
  assert.doesNotMatch(ui.text(), /stale success|no files were written|nothing was completed/i);
  noLeaks(ui);
  await verifyBoundary(ui);
});

test('legacy archived private pairs cannot ride along with ordinary requests', async t => {
  const ui = await mountChat(t, {turns:[turn('Run skills : private', 'private answer')]});
  await ui.send('Find skills training');
  assert.deepEqual(ui.ipc('harness_chat')[0].conversationHistory, []);
  assert.equal(ui.ipc('save_chat_turn').length, 1);
});

test('legacy semantic matches omit both halves of private pairs', async t => {
  const ui = await mountChat(t, {turns:[], semantic: () => ({service_up:true, turns:[
    {score:1, turn:turn('Find skill: Small Giant', 'hidden reply')},
    {score:1, turn:turn('Small Giant', 'ordinary archive')},
  ]})});
  await ui.send('Recall previous Small Giant');
  assert.equal(ui.ipc('recall_semantic_turns').length, 1);
  const history = JSON.stringify(ui.ipc('harness_chat')[0].conversationHistory);
  assert.match(history, /ordinary archive/);
  assert.doesNotMatch(history, /hidden reply|Find skill/);
});

test('attachments are held locally, not concatenated into a Skills command', async t => {
  const ui = await mountChat(t, {fullAccess:false});
  await ui.attach([new ui.dom.window.File(['secret'], 'private.txt', {type:'text/plain'})]);
  await ui.send('Run skills: Example | key=value');
  assert.deepEqual(ui.ipc('harness_chat'), []);
  assert.match(ui.text(), /without a reviewed draft, attachments or shared tabs/);
  noLeaks(ui);
});

test('private export cannot route to a provider without agent tools',async t=>{
 const ui=await mountChat(t,{fullAccess:false,harness:()=>reply('Public answer')});
 await ui.send('Export skills: Mailbox | labels -> report.txt');
 assert.match(ui.text(),/require a qualification build/);assert.equal(ui.ipc('harness_chat').length,0);noLeaks(ui);
});

test('memory invalidation keeps verdict out of archive and speech',async t=>{
 const ui=await mountChat(t,{harness:()=>({...reply('Memory changed. Check the source again.'),route_reason:'memory_reconcile'})});
 await ui.send('Which venue is current?');noLeaks(ui);assert.equal(ui.ipc('synthesize_speech').length,0);
});
test('missing original session never grants a later chat save',async t=>{
 const ui=await mountChat(t,{commands:{chat_save_token:()=>null},harness:()=>reply('Draft')});
 await ui.send('Describe an orchard');assert.equal(ui.ipc('chat_save_token').length,1);assert.equal(ui.ipc('save_chat_turn').length,0);
});

test('a native skill hold never reaches persistence even when UI classification differs',async t=>{
 const ui=await mountChat(t,{harness:()=>({...reply('Held'),route_reason:'skill_hold'})});
 await ui.send('Unexpected local command syntax');noLeaks(ui);assert.match(ui.text(),/Held/);
});
