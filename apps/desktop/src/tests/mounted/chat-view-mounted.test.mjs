import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  act, mountChat, archive, archiveHistory, turn, deferred, reply,
  note, explanations,
} from '../chat-view-harness.mjs';

// These are mounted production React tests with official mockIPC. They do not
// invoke native IPC, Rust, a model, a real vault, WebView2 or Windows.
const restoredMessages = turns => turns.flatMap(turn => [
  { role: 'user', content: turn.user_message },
  { role: 'assistant', content: turn.assistant_message },
]);
const historyPair = (user, assistant) => [{ role: 'user', content: user }, { role: 'assistant', content: assistant }];
const validSession = id => assert.match(id, /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i);
const buttons = (ui, text) => [...ui.container.querySelectorAll('button')].filter(button => button.textContent.includes(text));
function assertNote(ui, explanation, count) {
  assert.equal(ui.status(), note(explanation, count), 'selected-history UI note matches actual request history');
}

test('lifecycle restores canonical pairs once for display, with exact recall args and listener cleanup', async t => {
  const ui = await mountChat(t);
  assert.deepEqual(ui.ipc('recall_chat_memory'), [{ limit: 30 }]);
  assert.deepEqual(ui.messages(), restoredMessages(archive));
  assert.match(ui.text(), /Restored 3 turns from your vault for display/);
  assert.match(ui.text(), /Named tasks pick their matching history/);
  assert.deepEqual(ui.ipc('save_chat_turn'), []);
  assert.deepEqual(ui.ipc('harness_chat'), []);
  // 2026-10-15: +1 assistant-items-changed listener feeds the Noted chip (I3).
  // 2026-11-18: +2 plan-approval listeners (request/decided) feed the Stage-5
  // owner-approval card; the reconciliation poll is an invoke, not a listener.
  assert.equal(ui.dom.window.__TAURI_INTERNALS__.callbacks.size, 5);
  await ui.unmount();
  assert.equal(ui.dom.window.__TAURI_INTERNALS__.callbacks.size, 0);
});

test('StrictMode effect replay restores once and displays the actual admitted count', async t => {
  const ui = await mountChat(t, { strict: true });
  assert.deepEqual(ui.ipc('recall_chat_memory'), [{ limit: 30 }]);
  assert.deepEqual(ui.messages(), restoredMessages(archive));
  assert.match(ui.text(), /Restored 3 turns from your vault for display/);
  await ui.send('hello');
  assert.deepEqual(ui.ipc('harness_chat')[0].conversationHistory, []);
  assert.equal(ui.ipc('save_chat_turn').length, 1);
});

test('exact temporal-framed continuation is selected in mounted UI without claiming date filtering', async t => {
  const ui = await mountChat(t);
  await ui.send('Continue the knowledge-base plan from yesterday');
  assert.deepEqual(ui.ipc('harness_chat')[0].conversationHistory, archiveHistory);
  assert.match(ui.status(), /only one matching archived task/);
  assert.match(ui.status(), /no date filtering performed/);
});

test('standalone greeting sends no archive and preserves displayed pairs and canonical typed save', async t => {
  const ui = await mountChat(t, { harness: () => reply('Hello from explicit IPC double.') });
  await ui.send('  hello  ', { enter: true });
  const [args] = ui.ipc('harness_chat');
  validSession(args.conversationId);
  validSession(args.taskId);
  assert.notEqual(args.taskId, args.conversationId);
  assert.deepEqual(args, {
    taskId: args.taskId,
    message: 'hello', conversationHistory: [], conversationId: args.conversationId, chatStopTicket: 'mock-chat-ticket',
    allowWorkspaceGoal: true, images: [], personalMode: false, personalTask: null, personalUserMessage: null,
  });
  assert.deepEqual(ui.ipc('save_chat_turn'), [{ saveToken:'session-a',
    sessionId: args.conversationId, userMessage: 'hello', assistantMessage: 'Hello from explicit IPC double.',
  }]);
  assert.deepEqual(ui.messages(), [...restoredMessages(archive), ...historyPair('hello', 'Hello from explicit IPC double.')]);
  assertNote(ui, explanations.greeting, 0);
  await ui.click(buttons(ui, 'Activity')[0]);
  assert.match(ui.container.querySelector('.chat-message.assistant:last-of-type')?.textContent ?? ui.text(), /standalone greeting; no prior task history sent/);
  assert.deepEqual(ui.activity, [true, false], 'lock deferral event spans only the run');
});

test('live assistant turn shows Harness model identity and provider-reported cloud usage', async t => {
  const ui = await mountChat(t, { turns: [], harness: () => ({ ...reply('Cloud answer'), model_id: 'openai:fixture-model', reported_cloud_tokens: [9, 2] }) });
  await ui.send('A standalone test question');
  const attribution = ui.container.querySelector('[aria-label="Model used"]');
  assert.equal(attribution?.textContent, 'Model · openai:fixture-model · Provider reported · 9 in / 2 out tokens');
  assert.equal(ui.ipc('save_chat_turn')[0].assistantMessage, 'Cloud answer');
});

test('restored Cloud-looking answers do not fabricate provider attribution or live receipts', async t => {
  const ui = await mountChat(t, { turns: [turn('A saved question', 'A saved Cloud answer')] });
  const assistant = ui.container.querySelector('.chat-message.assistant');
  assert.ok(assistant);
  assert.equal(assistant.querySelector('[aria-label="Model used"]'), null);
  assert.equal(assistant.querySelector('[role="status"]'), null);
});

test('Ollama Cloud live attribution uses reported counts, never local tags or estimated usage', async t => {
  const provider='ollama_cloud';
  const policy={mode:'cloud',provider,model:'hosted:32b',configured:true,connected:[provider],permission:'askfirst',
    authorized:false,limit_micro:0,held_micro:0,dispatch_enabled:false,manual_unpriced_authorized:true,
    manual_requests_used:0,manual_request_limit:3,manual_uncertain_unacknowledged:0};
  const ui=await mountChat(t,{commands:{smartbridge_settings:()=>policy},chatProps:{onOpenProviders(){}},
    harness:()=>({...reply('Hosted mock reply'),model_id:'ollama_cloud:hosted:32b',reported_cloud_tokens:[13,4]})});
  await ui.send('Continue the knowledge-base plan from yesterday');
  assert.deepEqual(ui.ipc('harness_chat')[0].conversationHistory,[]);
  assert.equal(ui.ipc('harness_chat')[0].allowWorkspaceGoal,true);
  assert.equal(ui.container.querySelector('[aria-label="Model used"]')?.textContent,
    'Model · ollama_cloud:hosted:32b · Provider reported · 13 in / 4 out tokens');
  assert.deepEqual(ui.ipc('smartbridge_discover'),[]);
});

test('Cloud chat ignores legacy request quotas and uses selected API authorization', async t => {
  const policy = { mode: 'cloud', permission: 'askfirst', provider: 'openrouter', model: 'fixture-model',
    authorized: false, limit_micro: 0, configured: true, held_micro: 0, dispatch_enabled: false,
    manual_unpriced_authorized: true, manual_input_bytes_limit: 8192, manual_input_token_limit: 2048,
    manual_output_token_limit: 1024, manual_request_limit: 2, manual_requests_used: 2,
    manual_uncertain_unacknowledged: 0, connected: ['openrouter'], additional: [] };
  const ui = await mountChat(t, { turns: [], commands: { smartbridge_settings: () => policy },
    chatProps: { onOpenProviders() {} } });
  await ui.type('A plain Cloud question');
  assert.match(ui.text(), /Cloud · selected provider checked at send time/);
  assert.equal(ui.sendButton().disabled, false, 'legacy request counters do not override the owner-selected provider');
  await ui.send('A plain Cloud question');
  assert.equal(ui.ipc('harness_chat').length, 1, 'the current message reaches the selected Cloud route');
  assert.deepEqual(ui.ipc('harness_chat')[0].conversationHistory, [], 'older conversation turns stay local');
});

test('ordinary Cloud creation proposes one new file while existing-file edits keep their route', async t => {
  const policy = { mode: 'cloud', permission: 'askfirst', provider: 'openrouter', model: 'fixture-model',
    revision: 7, authorized: false, limit_micro: 0, configured: true, held_micro: 0,
    dispatch_enabled: false, manual_unpriced_authorized: true, manual_input_bytes_limit: 8192,
    manual_input_token_limit: 2048, manual_output_token_limit: 1024,
    manual_uncertain_unacknowledged: 0, connected: ['openrouter'], additional: [] };
  const ui = await mountChat(t, { turns: [], commands: { smartbridge_settings: () => policy },
    chatProps: { onOpenProviders() {} } });
  await ui.type('Create a modern website about AI');
  assert.doesNotMatch(ui.text(), /Advanced file options|Choose a different filename|Draft ID/);
  assert.equal(ui.container.querySelector('input[aria-label="New file name"], input[aria-label="Optional workspace filename"], select[aria-label="Chat or reviewed file"]'), null);
  await ui.send('Create a modern website about AI');
  const created = ui.ipc('harness_chat').at(-1);
  assert.deepEqual(created.fileTurn, ['create_new', '', 7]);
  assert.equal(created.allowWorkspaceGoal, true);
  const desktop = 'Create a website about AI and save it to my Desktop';
  await ui.type(desktop);
  assert.match(ui.text(), /Desktop save · grant access if needed/);
  await ui.send(desktop);
  const requested = ui.ipc('harness_chat').at(-1);
  assert.deepEqual(requested.fileTurn, ['create_new', '', 7]);
  assert.equal(requested.message, desktop);
  assert.deepEqual(requested.conversationHistory, []);
  for (const message of [
    'Create a website about not smoking tobacco products and save it to my Desktop',
    'Create a website about birds and only save it to the Desktop',
  ]) {
    await ui.send(message);
    assert.deepEqual(ui.ipc('harness_chat').at(-1).fileTurn, ['create_new', '', 7], message);
  }
  await ui.send('Edit the existing website');
  const edited = ui.ipc('harness_chat').at(-1);
  assert.equal(edited.fileTurn, undefined, 'existing-file changes never enter the new-file route');
});

test('Hybrid existing-file edits remain with the local Harness', async t => {
  const policy = { mode: 'hybrid', permission: 'askfirst', provider: 'openrouter', model: 'fixture-model',
    revision: 8, auto_handoff: true, authorized: false, limit_micro: 0, configured: true, held_micro: 0,
    dispatch_enabled: false, manual_unpriced_authorized: true, manual_input_bytes_limit: 8192,
    manual_input_token_limit: 2048, manual_output_token_limit: 1024,
    manual_uncertain_unacknowledged: 0, connected: ['openrouter'], additional: [] };
  const ui = await mountChat(t, { turns: [], commands: { smartbridge_settings: () => policy },
    chatProps: { onOpenProviders() {} } });
  await ui.send('Edit the existing website');
  const call = ui.ipc('harness_chat').at(-1);
  assert.equal(call.fileTurn, undefined);
  assert.equal(call.allowWorkspaceGoal, true);
  await ui.send('Create a website from my notes');
  assert.equal(ui.ipc('harness_chat').at(-1).fileTurn, undefined,
    'owned inputs stay with the existing Hybrid Harness');
});

test('Hybrid without Auto Handoff keeps creation on the local Harness', async t => {
  const policy = { mode: 'hybrid', permission: 'askfirst', provider: 'openrouter', model: 'fixture-model',
    revision: 9, auto_handoff: false, authorized: false, limit_micro: 0, configured: true, held_micro: 0,
    dispatch_enabled: false, manual_unpriced_authorized: true, manual_input_bytes_limit: 8192,
    manual_input_token_limit: 2048, manual_output_token_limit: 1024,
    manual_uncertain_unacknowledged: 0, connected: ['openrouter'], additional: [] };
  const ui = await mountChat(t, { turns: [], commands: { smartbridge_settings: () => policy },
    chatProps: { onOpenProviders() {} } });
  await ui.send('Create a website');
  const call = ui.ipc('harness_chat').at(-1);
  assert.equal(call.fileTurn, undefined);
  assert.equal(call.allowWorkspaceGoal, true);
});

test('Cloud sends only the current message from an existing chat and labels the provider control', async t => {
  const save = deferred();
  const policy = { mode: 'cloud', permission: 'askfirst', provider: 'openrouter', model: 'fixture-model',
    authorized: false, limit_micro: 0, configured: true, held_micro: 0, dispatch_enabled: false,
    manual_unpriced_authorized: true, manual_input_bytes_limit: 8192, manual_input_token_limit: 2048,
    manual_output_token_limit: 1024, manual_request_limit: 5, manual_requests_used: 0,
    manual_uncertain_unacknowledged: 0, connected: ['openrouter'], additional: [] };
  const ui = await mountChat(t, { commands: { smartbridge_settings: () => policy, chat_save_token: () => save.promise },
    harness: () => reply('Cloud test response'), chatProps: { onOpenProviders() {} } });
  assert.ok(ui.text().includes('Providers · Cloud · OpenRouter / fixture-model'));
  const routeStatus = ui.container.querySelector('.chat-state [data-state]');
  assert.equal(routeStatus?.textContent, 'Cloud · selected provider checked at send time');
  assert.equal(routeStatus?.getAttribute('data-state'), 'cloud', 'Cloud status does not inherit the green local-ready state');
  assert.equal(routeStatus?.hasAttribute('data-route-state'), false, 'Cloud status does not claim a ready route');
  assert.equal(ui.container.querySelector('[data-testid="cloud-send-guidance"]')?.textContent,
    'Provider requests can use standing approvals. Review what tools may share before enabling them.');
  assert.match(ui.text(), /Cloud uses the current message by default. A follow-up can ask you to review one previous exchange/);
  await ui.send('A new question in this existing conversation');
  assert.equal(ui.ipc('harness_chat').length, 0, 'Harness waits for the saved-turn token');
  assert.equal(ui.status(), 'Context: Cloud review includes only this message. Earlier messages stay on this device.',
    'Cloud disclosure is correct before the asynchronous save-token request resolves');
  await ui.settle(save, 'session-a');
  assert.deepEqual(ui.ipc('harness_chat')[0].conversationHistory, [],
    'earlier visible conversation turns are not included in a Cloud request');
  assert.equal(ui.status(), 'Context: Cloud review includes only this message. Earlier messages stay on this device.');
  assert.equal(ui.messages().filter(message => message.role === 'user').length, archive.length + 1,
    'excluding remote context does not remove the visible local conversation');
});

test('live approved Cloud text response says no local tools ran', async t => {
  const policy = { mode: 'cloud', permission: 'askfirst', provider: 'openrouter', model: 'fixture-model',
    authorized: false, limit_micro: 0, configured: true, held_micro: 0, dispatch_enabled: false,
    manual_unpriced_authorized: true, manual_input_bytes_limit: 8192, manual_input_token_limit: 2048,
    manual_output_token_limit: 1024, manual_request_limit: 5, manual_requests_used: 0,
    manual_uncertain_unacknowledged: 0, connected: ['openrouter'], additional: [] };
  const ui = await mountChat(t, { turns: [], commands: { smartbridge_settings: () => policy },
    harness: () => ({ ...reply('Cloud test response'), route_reason: 'approved_cloud_text' }),
    chatProps: { onOpenProviders() {} } });
  await ui.send('A standalone test question');
  const assistant = [...ui.container.querySelectorAll('.chat-message.assistant')].at(-1);
  assert.equal(assistant.querySelector('[role="status"]')?.textContent,
    'Cloud response only · no local tools ran.');
  assert.equal(ui.ipc('save_chat_turn')[0].assistantMessage, 'Cloud test response');
});

test('Hybrid preserves selected conversation context for the Harness', async t => {
  const policy = { mode: 'hybrid', permission: 'askfirst', provider: 'openrouter', model: 'fixture-model',
    authorized: false, limit_micro: 0, configured: true, held_micro: 0, dispatch_enabled: false,
    manual_unpriced_authorized: true, manual_input_bytes_limit: 8192, manual_input_token_limit: 2048,
    manual_output_token_limit: 1024, manual_request_limit: 5, manual_requests_used: 0,
    manual_uncertain_unacknowledged: 0, connected: ['openrouter'], additional: [] };
  const ui = await mountChat(t, { commands: { smartbridge_settings: () => policy },
    chatProps: { onOpenProviders() {} } });
  await ui.send('Continue the knowledge-base plan from yesterday');
  assert.deepEqual(ui.ipc('harness_chat')[0].conversationHistory, archiveHistory,
    'Hybrid retains selected context in the Harness; the native bridge separately constrains outbound remote requests');
  assert.doesNotMatch(ui.status(), /Cloud review includes only this message/);
});

test('named archive continuation, active followup and new-task reset reach actual harness args', async t => {
  let index = 0;
  const answers = ['Selected Small Giant answer.', 'Active followup answer.', 'Invoice task answer.', 'Invoice fix answer.'];
  const ui = await mountChat(t, { harness: () => reply(answers[index++]) });
  const named = 'Continue our Small Giant knowledge-base plan';
  await ui.send(named);
  assert.deepEqual(ui.ipc('harness_chat')[0].conversationHistory, archiveHistory);
  assertNote(ui, explanations.named, 4);
  await ui.send('yes, continue');
  assert.deepEqual(ui.ipc('harness_chat')[1].conversationHistory, [...archiveHistory, ...historyPair(named, answers[0])]);
  assertNote(ui, explanations.active, 6);
  const newTask = 'Build a React invoice dashboard with CSV export';
  await ui.send(newTask);
  const fullArchiveHistory = archive.flatMap(t => historyPair(t.user_message, t.assistant_message));
  const boundedRecent = [...fullArchiveHistory, ...historyPair(named, answers[0]), ...historyPair('yes, continue', answers[1])];
  assert.deepEqual(ui.ipc('harness_chat')[2].conversationHistory, boundedRecent);
  assertNote(ui, explanations.newTask, 10);
  await ui.send('fix it');
  assert.deepEqual(ui.ipc('harness_chat')[3].conversationHistory, historyPair(newTask, answers[2]));
  assertNote(ui, explanations.active, 2);
  const ids = ui.ipc('harness_chat').map(args => args.conversationId);
  assert.equal(new Set(ids).size, 1, 'task reset does not reset stable conversation namespace');
  assert.equal(ui.ipc('save_chat_turn').length, 4);
  assert.deepEqual(ui.messages().slice(0, 6), restoredMessages(archive), 'context resets never erase displayed archive');
});

for (const [title, prompt, turns, explanation] of [
  ['unknown name', 'Continue the Atlas migration', archive, explanations.notFound],
  ['generic continuation', 'continue', archive, explanations.notFound],
  ['ambiguous name', 'Continue Small Giant', [...archive, turn('Create the Small Giant knowledge-base plan', 'Another archived Small Giant.', 'other-session')], explanations.ambiguous],
]) {
  test(`${title} sends only the bounded recent history and displays the correct selected-note`, async t => {
    const ui = await mountChat(t, { turns });
    await ui.send(prompt);
    assert.deepEqual(ui.ipc('harness_chat')[0].conversationHistory, turns.flatMap(t => historyPair(t.user_message, t.assistant_message)));
    assertNote(ui, explanation, turns.length * 2);
    assert.deepEqual(ui.messages().slice(0, turns.length * 2), restoredMessages(turns));
  });
}

test('read-only Harness failure preserves context but never downgrades to vault-only legacy agent', async t => {
  const prompt = 'Continue our Small Giant knowledge-base plan';
  const ui = await mountChat(t, {
    harness: () => { throw new Error('mock harness unavailable'); },
    legacy: () => ({ final_text: 'Read-only fallback result.', steps: [], context_note: 'Backend mock context note.' }),
  });
  await ui.click(ui.container.querySelector('input[aria-label="Manual agent tools"]'));
  assert.equal(ui.dom.window.localStorage.getItem('unoone.fullAccess'), 'off');
  await ui.send(prompt);
  const [harness] = ui.ipc('harness_chat');
  assert.equal(harness.allowWorkspaceGoal, false);
  assert.deepEqual(harness.conversationHistory, archiveHistory);
  assert.deepEqual(ui.ipc('agent_chat'), []);
  assert.match(ui.ipc('save_chat_turn')[0].assistantMessage, /Agent pipeline stopped: mock harness unavailable/);
  assert.equal(ui.ipc('save_chat_turn')[0].userMessage, prompt);
  assertNote(ui, explanations.named, 4);
  assert.doesNotMatch(ui.text(), /Read-only fallback result/);
  assert.match(ui.text(), /mock harness unavailable/);
  assert.match(ui.text(), /not retried through another agent/);
});

test('one-click agent tools control uses the existing saved access setting', async t => {
  const ui = await mountChat(t, { fullAccess: false });
  const toggle = ui.container.querySelector('button[aria-label="Turn agent tools on"]');
  assert.ok(toggle);
  assert.equal(toggle.getAttribute('aria-pressed'), 'false');
  await ui.click(toggle);
  const enabled = ui.container.querySelector('button[aria-label="Turn agent tools off"]');
  assert.equal(enabled?.getAttribute('aria-pressed'), 'true');
  assert.equal(ui.dom.window.localStorage.getItem('unoone.fullAccess'), 'on');
  await ui.send('List my Desktop folders');
  assert.equal(ui.ipc('harness_chat').at(-1).allowWorkspaceGoal, true);
});

test('full-access failure never silently downgrades; the failed turn persists its honest ending (2026-11-23 cure); failed new-task boundary does not revive older task', async t => {
  let index = 0;
  const ui = await mountChat(t, { harness: () => {
    if (++index === 2) throw new Error('mock pipeline failure');
    return reply(index === 1 ? 'Old active Small Giant.' : 'Followup after failed new task.');
  } });
  await ui.send('Continue Small Giant');
  await ui.send('Build a React invoice dashboard with CSV export');
  assert.deepEqual(ui.ipc('agent_chat'), []);
  // The failed turn is NOW persisted (live-caught 2026-11-23: throw-path
  // turns used to vanish from the thread entirely — the owner watched work
  // happen and then lost the conversation). Save #1 = success pair, #2 =
  // the failed turn ending with the honest failure.
  let saves = ui.ipc('save_chat_turn');
  assert.equal(saves.length, 2);
  assert.match(saves[1].assistantMessage, /⚠️ The run stopped with an error: Agent pipeline stopped: mock pipeline failure/);
  assert.match(saves[1].assistantMessage, /recorded honestly/);
  assert.match(ui.text(), /Agent pipeline stopped: mock pipeline failure/);
  await ui.send('fix it');
  // The saved honest failure is a completed pair for this new task, so a
  // followup can use it without reviving the prior unrelated task.
  assert.deepEqual(ui.ipc('harness_chat')[2].conversationHistory,
    historyPair('Build a React invoice dashboard with CSV export', saves[1].assistantMessage));
  assertNote(ui, explanations.active, 2);
  // Save #3 = the 'fix it' success pair.
  assert.equal(ui.ipc('save_chat_turn').length, 3);
});

test('text attachment payload cannot invent archive selection and is never persisted as typed user text', async t => {
  const ui = await mountChat(t, { harness: () => reply('Attachment result.') });
  const file = new ui.dom.window.File(['Continue Small Giant knowledge-base plan\nSECRET-ATTACHMENT-BODY'], 'Small Giant.md', { type: 'text/markdown' });
  await ui.attach([file]);
  await ui.send('  hello  ');
  const [args] = ui.ipc('harness_chat');
  const composed = 'hello\n\n[attached file: Small Giant.md]\nContinue Small Giant knowledge-base plan\nSECRET-ATTACHMENT-BODY';
  assert.equal(args.message, 'hello');
  assert.deepEqual(args.fileBlocks, [composed.slice('hello'.length)]);
  assert.deepEqual(args.images, []);
  assert.deepEqual(args.conversationHistory, archive.flatMap(t => historyPair(t.user_message, t.assistant_message)));
  assertNote(ui, explanations.newTask, 6); // Attachment prevents greeting shortcut, not continuity.
  assert.deepEqual(ui.ipc('save_chat_turn'), [{ saveToken:'session-a', sessionId: args.conversationId, userMessage: 'hello', assistantMessage: 'Attachment result.' }]);
  assert.equal(ui.container.querySelectorAll('button[title="Remove attachment"]').length, 0);
  assert.equal(ui.messages().at(-2).content, composed, 'composed display differs deliberately from canonical typed save');
  await ui.send('Continue Small Giant');
  assert.deepEqual(ui.ipc('harness_chat')[1].conversationHistory, archiveHistory, 'payload keywords did not become a live task name');
  assertNote(ui, explanations.named, 4);
});

test('image and parsed-document attachments route through real frontend bindings and explicit parser double', async t => {
  const ui = await mountChat(t, { commands: {
    parse_attached_document: () => ({ kind: 'pdf', text: 'EXPLICIT PARSER DOUBLE TEXT', truncated: true }),
  } });
  const image = new ui.dom.window.File([Uint8Array.from([1, 2, 3])], 'frame.png', { type: 'image/png' });
  const pdf = new ui.dom.window.File(['fake pdf bytes'], 'note.pdf', { type: 'application/pdf' });
  await ui.attach([image, pdf]);
  assert.deepEqual(ui.ipc('parse_attached_document'), [{ filename: 'note.pdf', dataBase64: Buffer.from('fake pdf bytes').toString('base64') }]);
  await ui.send('Summarize this attached frame and document');
  const [args] = ui.ipc('harness_chat');
  assert.deepEqual(args.images, ['data:image/png;base64,AQID']);
  assert.equal(args.message, 'Summarize this attached frame and document');
  assert.deepEqual(args.fileBlocks, ['\n\n[attached file: note.pdf (pdf) — content truncated]\nEXPLICIT PARSER DOUBLE TEXT']);
  assert.deepEqual(args.conversationHistory, archive.flatMap(t => historyPair(t.user_message, t.assistant_message)));
  assert.equal(ui.ipc('save_chat_turn')[0].userMessage, 'Summarize this attached frame and document');
  assert.equal(ui.container.querySelectorAll('button[title="Remove attachment"], button[title="Remove image"]').length, 0);
});

test('read-only attachment failure does not replay with a different agent and canonical save stays typed', async t => {
  const ui = await mountChat(t, { fullAccess: false, harness: () => { throw new Error('mock read-only rollback'); } });
  await ui.attach([new ui.dom.window.File(['UNTRUSTED PER-TURN PAYLOAD'], 'notes.txt', { type: 'text/plain' })]);
  await ui.send('Continue Small Giant');
  const [harness] = ui.ipc('harness_chat');
  assert.equal(harness.allowWorkspaceGoal, false);
  assert.deepEqual(harness.conversationHistory, archiveHistory);
  assert.deepEqual(ui.ipc('agent_chat'), []);
  assert.equal(ui.ipc('save_chat_turn')[0].userMessage, 'Continue Small Giant');
  assertNote(ui, explanations.named, 4);
});

test('cooperative stop has pinned DOM control, exact namespace, no fallback/save/reuse of cancelled output', async t => {
  const pending = deferred();
  let index = 0;
  const ui = await mountChat(t, { fullAccess: false, harness: () => ++index === 1 ? pending.promise : reply('Followup after cancelled turn.') });
  await ui.send('Continue Small Giant');
  const [args] = ui.ipc('harness_chat');
  assert.equal(ui.textarea().disabled, true);
  assert.equal(ui.sendButton().disabled, true);
  const pinnedStop = buttons(ui, 'Stop').find(button => !button.closest('.chat-messages'));
  assert.ok(pinnedStop, 'stop is outside scrolling transcript');
  await ui.click(pinnedStop);
  assert.deepEqual(ui.ipc('harness_stop_run'), [{ conversationId: args.conversationId, chatStopTicket: 'mock-chat-ticket' }]);
  assert.equal(pinnedStop.disabled, true);
  await ui.click(pinnedStop);
  assert.equal(ui.ipc('harness_stop_run').length, 1, 'disabled control does not dispatch duplicate stop');
  await ui.settle(pending, new Error('cancelled:chat: user'), true);
  assert.match(ui.messages().at(-1).content, /Stopped — you stopped it/);
  assert.deepEqual(ui.ipc('save_chat_turn'), []);
  assert.deepEqual(ui.ipc('agent_chat'), []);
  assert.deepEqual(ui.activity, [true, false]);
  await ui.send('yes, continue');
  assert.deepEqual(ui.ipc('harness_chat')[1].conversationHistory, archiveHistory, 'only selected archive is reused, never cancelled pair');
  assertNote(ui, explanations.active, 4);
  assert.equal(ui.ipc('save_chat_turn').length, 1);
  assert.ok(!JSON.stringify(ui.ipc('harness_chat')[1]).includes('Stopped'));
});

for (const [title, recall] of [
  ['empty archive', () => ({ turns: [] })],
  ['locked/unavailable restore error', () => { throw new Error('vault locked (explicit restore double)'); }],
]) {
  test(`${title} leaves usable session-only chat, no restored badge, and whitespace is a no-op`, async t => {
    const ui = await mountChat(t, { recall });
    assert.ok(ui.container.querySelector('.empty-state'));
    assert.equal(ui.textarea().disabled, false);
    assert.doesNotMatch(ui.text(), /Restored \d+ turn/);
    await ui.type('   ');
    assert.equal(ui.sendButton().disabled, true);
    await ui.click(ui.sendButton());
    await act(async () => ui.textarea().dispatchEvent(new ui.dom.window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })));
    assert.deepEqual(ui.ipc('harness_chat'), []);
    assert.deepEqual(ui.ipc('save_chat_turn'), []);
    await ui.send('hello');
    assertNote(ui, explanations.greeting, 0);
    assert.deepEqual(ui.messages(), historyPair('hello', 'Mounted mock answer.'));
  });
}

for (const liveFinished of [false, true]) {
  test(`delayed restore after live ${liveFinished ? 'completion' : 'send in flight'} neither clobbers chat nor claims a false restored count`, async t => {
    const restore = deferred(), model = deferred();
    const ui = await mountChat(t, { recall: () => restore.promise, harness: () => model.promise });
    await ui.send('Build a React invoice dashboard with CSV export');
    if (liveFinished) await ui.settle(model, reply('Live invoice answer.'));
    const before = ui.messages();
    await ui.settle(restore, { turns: archive });
    assert.deepEqual(ui.messages(), before, 'late archive must not replace live messages');
    assert.doesNotMatch(ui.text(), /Restored \d+ turn/, 'ignored restore must not claim records were displayed');
    assert.doesNotMatch(ui.text(), /Small Giant/);
    assertNote(ui, explanations.newTask, 0);
    if (!liveFinished) await ui.settle(model, reply('Live invoice answer.'));
    assert.deepEqual(ui.messages(), historyPair('Build a React invoice dashboard with CSV export', 'Live invoice answer.'));
    assert.equal(ui.ipc('save_chat_turn').length, 1);
  });
}

test('restore/live-send updates queued in one act retain only live chat and an honest restore count', async t => {
  const restore = deferred(), model = deferred();
  const ui = await mountChat(t, { recall: () => restore.promise, harness: () => model.promise });
  await ui.type('Build the Aurora invoice dashboard');
  await act(async () => {
    ui.sendButton().dispatchEvent(new ui.dom.window.MouseEvent('click', { bubbles: true }));
    restore.resolve({ turns: archive });
  });
  await ui.flush();
  assert.equal(ui.messages()[0].content, 'Build the Aurora invoice dashboard');
  assert.doesNotMatch(ui.text(), /Small Giant|Restored \d+ turn/);
  assert.deepEqual(ui.ipc('harness_chat')[0].conversationHistory, []);
  await ui.settle(model, reply('Aurora invoice answer.'));
});

test('delayed restore before live send legitimately reports displayed count and named archive remains selectable', async t => {
  const restore = deferred();
  const ui = await mountChat(t, { recall: () => restore.promise });
  assert.doesNotMatch(ui.text(), /Restored/);
  await ui.settle(restore, { turns: archive.slice(0, 1) });
  assert.deepEqual(ui.messages(), restoredMessages(archive.slice(0, 1)));
  assert.match(ui.text(), /Restored 1 turn from your vault for display/);
  await ui.send('Continue Small Giant');
  assert.deepEqual(ui.ipc('harness_chat')[0].conversationHistory, archiveHistory.slice(0, 2));
  assertNote(ui, explanations.named, 2);
});

test('streamed tokens are namespace filtered, not persisted as a separate turn, and scrolling releases follow lock', async t => {
  const pending = deferred();
  const ui = await mountChat(t, { turns: [], harness: () => pending.promise });
  await ui.send('Build a status dashboard');
  const id = ui.ipc('harness_chat')[0].conversationId;
  await ui.emit('chat-token', { conversation_id: 'other-session', delta: 'WRONG SESSION' });
  assert.doesNotMatch(ui.text(), /WRONG SESSION/);
  await ui.emit('chat-token', { conversation_id: id, delta: 'Partial streamed content.' });
  assert.match(ui.text(), /Partial streamed content/);
  assert.deepEqual(ui.ipc('save_chat_turn'), []);
  const transcript = ui.container.querySelector('.chat-messages');
  Object.defineProperties(transcript, { scrollHeight: { value: 1000 }, clientHeight: { value: 100 }, scrollTop: { value: 0, writable: true } });
  await act(async () => transcript.dispatchEvent(new ui.dom.window.Event('scroll', { bubbles: true })));
  const scrolled = ui.scrollCalls.length;
  await ui.emit('chat-token', { conversation_id: id, delta: ' More streamed text.' });
  assert.equal(ui.scrollCalls.length, scrolled, 'scroll spy sees no forced follow after user scrolls away');
  await ui.settle(pending, reply('Authoritative completed answer.'));
  assert.deepEqual(ui.messages(), historyPair('Build a status dashboard', 'Authoritative completed answer.'));
  assert.equal(ui.ipc('save_chat_turn')[0].assistantMessage, 'Authoritative completed answer.');
  assert.equal(ui.textarea().disabled, false);
  assert.deepEqual(ui.activity, [true, false]);
});

test('live activity is part of the active assistant turn, filters sessions, and preserves user collapse', async t => {
  const pending = deferred();
  const ui = await mountChat(t, {
    turns: [],
    harness: () => pending.promise,
  });
  assert.equal(ui.container.querySelector('[data-testid="chat-live-work-panel"]'), null, 'Chat has no separate idle Live Work panel');
  assert.equal(ui.container.querySelector('[data-testid="chat-inline-activity"]'), null, 'activity is absent until a run reports an event');

  await ui.send('Research and save the requested report');
  const conversationId = ui.ipc('harness_chat')[0].conversationId;
  assert.match(ui.container.querySelector('.chat-message.assistant .chat-bubble').textContent, /Preparing the first response/, 'the active assistant turn shows its current state');
  assert.equal(ui.container.querySelector('[data-testid="chat-inline-activity"]'), null, 'no empty activity widget appears before the first event');

  await ui.emit('agent-progress', {
    phase: 'call', tool: 'web_search', detail: 'Searching approved sources',
    code_preview: null, at: '12:00:01', kind: null, run_id: 'another-conversation',
  });
  assert.equal(ui.container.querySelector('[data-testid="chat-inline-activity"]'), null, 'events from another conversation do not create an activity disclosure');
  await ui.emit('agent-progress', {
    phase: 'call', tool: 'web_search', detail: 'Searching approved sources',
    code_preview: null, at: '12:00:02', kind: null, run_id: conversationId,
  });
  let activity = ui.container.querySelector('[data-testid="chat-inline-activity"]');
  assert.ok(activity, 'live progress is attached to the assistant turn');
  assert.equal(activity.open, true, 'the activity disclosure opens with the active run');
  assert.match(activity.textContent, /Searching approved sources/);
  assert.match(activity.textContent, /web_search/);
  assert.match(activity.textContent, /0\/1 steps/);
  assert.equal(activity.querySelector('.chat-inline-activity-footer button'), null, 'activity has no separate-page link');

  await ui.click(activity.querySelector('summary'));
  assert.equal(activity.open, false, 'the user can collapse activity during a run');
  await ui.emit('agent-progress', {
    phase: 'result', tool: 'web_search', detail: 'Found three relevant sources',
    code_preview: null, at: '12:00:03', kind: null, run_id: conversationId,
  });
  activity = ui.container.querySelector('[data-testid="chat-inline-activity"]');
  assert.equal(activity.open, false, 'incoming progress does not reopen activity the user collapsed');
  assert.doesNotMatch(activity.textContent, /another-conversation/);
  assert.match(activity.textContent, /results received/);
  assert.ok([...activity.querySelectorAll('.chat-inline-activity-mark')].some(mark => mark.textContent === '↳'), 'a tool result is not presented as a success checkmark');

  await ui.settle(pending, reply('Report saved and verified.'));
  assert.equal(ui.container.querySelector('[data-testid="chat-inline-activity"]'), null, 'completed activity is folded into the assistant message history');
  assert.equal(ui.container.querySelector('[data-testid="chat-live-work-panel"]'), null, 'no separate Live Work panel remains in Chat');
  const assistantBubble = ui.container.querySelector('.chat-message.assistant .chat-bubble');
  const historyDisclosure = [...assistantBubble.querySelectorAll('button')].find(button => button.textContent.includes('Used: web_search'));
  assert.ok(historyDisclosure, 'completed activity remains expandable in its assistant chat message');
  await ui.click(historyDisclosure);
  assert.match(assistantBubble.textContent, /Found three relevant sources/, 'the completed tool result stays beside the chat reply');
  assert.deepEqual(ui.activity, [true, false]);
});

test('SmartVM shows truthful sandbox status and keeps its receipt in the chat', async t => {
  const pending = deferred();
  const ui = await mountChat(t, { turns: [], harness: () => pending.promise });
  await ui.send('Run the selected WASI module and show me its result');
  const conversationId = ui.ipc('harness_chat')[0].conversationId;

  await ui.emit('agent-progress', {
    phase: 'call', tool: 'smartvm.run_wasi', detail: 'Executing the granted module',
    code_preview: null, at: '12:10:01', kind: null, run_id: conversationId,
  });
  let card = ui.container.querySelector('[data-testid="smartvm-run-card"]');
  assert.ok(card, 'the current isolated WASI run appears inline in its chat turn');
  assert.equal(card.getAttribute('data-state'), 'running');
  assert.equal(card.getAttribute('aria-busy'), 'true');
  assert.match(card.textContent, /Running the granted module/);
  assert.equal(card.querySelector('[role="status"]')?.getAttribute('aria-live'), 'polite');
  assert.doesNotMatch(card.textContent, /Network blocked/, 'unverified runs do not claim sandbox boundaries');

  await ui.emit('agent-progress', {
    phase: 'result', tool: 'smartvm.run_wasi', detail: 'Done: WASI computation completed',
    code_preview: null, at: '12:10:02', kind: 'smartvm-run', run_id: conversationId,
    meta: {
      kind: 'smartvm-run', isolation: 'Windows AppContainer · verified', runtime: 'WASI Preview 1',
      compute: 'CPU-only', cpu_rate_percent: '10.0', host_filesystem: 'not exposed to worker', network: 'not exposed to worker',
      desktop_input: 'not exposed to worker', worker_commit_mib: '192', wasm_memory_mib: '64',
      fuel_used: '15', elapsed_seconds: '0.61', output_bytes: '2', output_preview: '42',
      module_sha256_prefix: '5647c39a1d25',
    },
  });
  card = ui.container.querySelector('[data-testid="smartvm-run-card"]');
  assert.equal(card.getAttribute('data-state'), 'verified');
  assert.match(card.textContent, /192 MiB/);
  assert.match(card.textContent, /64 MiB/);
  assert.match(card.textContent, /42/);
  assert.match(card.textContent, /Windows AppContainer/);
  assert.match(card.textContent, /Network blocked/, 'boundaries appear after a verified receipt');
  assert.equal(card.getAttribute('aria-busy'), 'false');
  const liveWork = ui.container.querySelector('[data-testid="chat-inline-activity"]');
  assert.ok(liveWork, 'SmartVM lifecycle remains in the shared Live Work trail');
  assert.match(liveWork.textContent, /1\/1 steps/);
  assert.match(liveWork.textContent, /smartvm\.run_wasi/);
  assert.match(liveWork.textContent, /Executing the granted module/);
  assert.match(liveWork.textContent, /WASI computation completed/);
  const workspaceToggle = card.querySelector('[data-testid="smartvm-workspace-toggle"]');
  assert.ok(workspaceToggle, 'the run card exposes an accessible workspace disclosure');
  assert.equal(workspaceToggle.getAttribute('aria-expanded'), 'false');
  const workspaceId = workspaceToggle.getAttribute('aria-controls');
  let workspace = card.querySelector(`#${workspaceId}`);
  assert.ok(workspace, 'aria-controls always points to the in-chat workspace');
  assert.equal(workspace.hidden, true, 'the workspace starts collapsed');
  await ui.click(workspaceToggle);
  assert.equal(workspaceToggle.getAttribute('aria-expanded'), 'true');
  workspace = card.querySelector('[data-testid="smartvm-run-workspace"]');
  assert.ok(workspace, 'expanded workspace is embedded in the chat turn');
  assert.match(workspace.textContent, /No host files/);
  assert.match(workspace.textContent, /Sandbox output/);
  assert.match(workspace.textContent, /192 MiB/);
  assert.match(workspace.textContent, /64 MiB/);
  assert.match(workspace.textContent, /10\.0% total/);
  await ui.click(workspaceToggle);
  assert.equal(workspaceToggle.getAttribute('aria-expanded'), 'false', 'the workspace collapses on request');
  assert.equal(workspace.hidden, true);

  await ui.settle(pending, reply('The isolated module returned 42.'));
  card = ui.container.querySelector('[data-testid="smartvm-run-card"]');
  assert.ok(card, 'the verified sandbox receipt remains attached to the completed assistant message');
  assert.equal(card.getAttribute('data-state'), 'verified');
  assert.match(card.textContent, /42/);
});

test('SmartVM cancellation closes the Live Work step and is shown as stopped, not failed', async t => {
  const pending = deferred();
  const ui = await mountChat(t, { turns: [], harness: () => pending.promise });
  await ui.send('Run the selected WASI module');
  const conversationId = ui.ipc('harness_chat')[0].conversationId;

  await ui.emit('agent-progress', {
    phase: 'call', tool: 'smartvm.run_wasi', detail: 'Executing the granted module',
    code_preview: null, at: '12:11:01', kind: null, run_id: conversationId,
  });
  let card = ui.container.querySelector('[data-testid="smartvm-run-card"]');
  assert.equal(card?.getAttribute('data-state'), 'running');

  // ProgressTool emits this terminal ToolResult when the harness cancellation
  // token reaches the worker. Preserve that receipt on the stopped turn.
  await ui.emit('agent-progress', {
    phase: 'result', tool: 'smartvm.run_wasi', detail: 'Failed: cancelled:smartvm.run_wasi: user',
    code_preview: null, at: '12:11:02', kind: 'cancelled', run_id: conversationId,
  });
  card = ui.container.querySelector('[data-testid="smartvm-run-card"]');
  assert.equal(card?.getAttribute('data-state'), 'stopped');
  assert.equal(card?.getAttribute('aria-busy'), 'false');
  assert.match(card?.textContent ?? '', /Stopped before a verified result/);
  assert.doesNotMatch(card?.textContent ?? '', /Sandbox verified|Network blocked/);

  const liveWork = ui.container.querySelector('[data-testid="chat-inline-activity"]');
  assert.match(liveWork?.textContent ?? '', /1\/1 steps/);
  assert.match(liveWork?.textContent ?? '', /Failed: cancelled:/);

  await ui.settle(pending, new Error('cancelled:smartvm.run_wasi: user'), true);
  card = ui.container.querySelector('[data-testid="smartvm-run-card"]');
  assert.ok(card, 'the terminal SmartVM receipt stays visible after the stopped chat turn settles');
  assert.equal(card.getAttribute('data-state'), 'stopped');
  assert.match(ui.messages().at(-1)?.content ?? '', /Stopped — you stopped it/);
  assert.doesNotMatch(card.closest('.chat-message')?.textContent ?? '', /Running the granted module/);
  assert.equal(card.closest('.chat-message')?.querySelector('.spinner'), null, 'the stopped receipt is not left in the active generation bubble');
  assert.deepEqual(ui.ipc('save_chat_turn'), [], 'cancelled output is not persisted as a completed answer');
});

test('internal harness plan and tool protocols stay out of the visible chat stream and archive', async t => {
  const pending = deferred();
  const ui = await mountChat(t, { turns: [], harness: () => pending.promise });
  await ui.send('Play Bubble Shooter autonomously');
  const id = ui.ipc('harness_chat')[0].conversationId;
  await ui.emit('chat-token', {
    conversation_id: id,
    delta: '```unoone-plan\n{"kind":"unoone_plan","plan_id":"p-test"}',
  });
  assert.doesNotMatch(ui.text(), /unoone-plan|plan_id|p-test/);
  assert.match(
    ui.container.querySelector('.chat-message.assistant .chat-bubble').textContent,
    /Preparing an action plan/,
    'Live Work describes hidden plan generation without exposing its protocol',
  );
  await ui.emit('chat-token', { conversation_id: id, delta: '\n```' });
  assert.doesNotMatch(ui.container.querySelector('.chat-message.assistant .chat-bubble').textContent, /Preparing an action plan/, 'closed plan is no longer described as active');
  await ui.emit('chat-token', { conversation_id: id, delta: '\nStarting the game.' });
  assert.doesNotMatch(ui.text(), /unoone-plan|plan_id|p-test/);
  assert.match(ui.text(), /Starting the game/);
  await ui.emit('chat-token', {
    conversation_id: id,
    delta: '\n```tool_code\nbrowser.act(navigate="https://old.example")',
  });
  assert.doesNotMatch(ui.text(), /tool_code|browser\.act|old\.example/);
  await ui.emit('chat-token', { conversation_id: id, delta: '\n```\nThe game is ready.' });
  assert.doesNotMatch(ui.text(), /tool_code|browser\.act|old\.example/);
  assert.match(ui.text(), /The game is ready/);
  await ui.settle(
    pending,
    reply('```unoone-plan\n{"kind":"unoone_plan"}\n```\n```tool_code\nbrowser.act()\n```\nGame started.'),
  );
  assert.equal(ui.messages().at(-1).content, 'Game started.');
  assert.equal(ui.ipc('save_chat_turn')[0].assistantMessage, 'Game started.');
});

test('live control turn omits stale semantic game memory and names the current screen as authority', async t => {
  const ui = await mountChat(t, {
    turns: [],
    semantic: () => ({
      service_up: true,
      hits_above_threshold: 1,
      turns: [{
        score: 0.99,
        turn: {
          session_id: 'old-game-session',
          user_message: 'Play Bubble Shooter at https://old.example/game',
          assistant_message: 'The old game was at the previous URL and the cursor was at 14%, 63%.',
          timestamp: '2026-11-01T00:00:00Z',
        },
      }],
    }),
  });
  await ui.send('Open Google Chrome and play a bubble shooter game');
  const [request] = ui.ipc('harness_chat');
  assert.equal(request.conversationHistory.some(entry => entry.content.includes('old-game-session')), false);
  assert.equal(request.conversationHistory.some(entry => entry.content.includes('old.example')), false);
  assert.match(ui.status(), /old chat transcripts omitted; matching encrypted workflow hints may be supplied by the harness/);
});

test('default-budget Unicode archive clipping emits only nonempty complete pairs to IPC', async t => {
  const followup = 'please '.repeat(284) + 'continue!!!';
  const turns = [turn('🦀 Create Small Giant knowledge-base plan', 'OLD_ORPHAN_ASSISTANT'),
    ...Array.from({ length: 3 }, () => turn(followup, 'a'.repeat(6000)))];
  const ui = await mountChat(t, { turns });
  await ui.send('Continue Small Giant');
  const history = ui.ipc('harness_chat')[0].conversationHistory;
  assert.equal(history.length, 6);
  assert.deepEqual(history, restoredMessages(turns.slice(1)));
  assert.ok(history.every(entry => entry.content.trim().length > 0));
  assert.ok(!history.some(entry => entry.content.includes('OLD_ORPHAN')));
  assert.match(ui.status(), /History truncated/);
  assert.equal(ui.messages().length, 10, 'displayed archive remains unchanged plus completed live pair');
});

test('cross-panel image bridge reaches pending payload without replacing already typed text', async t => {
  const ui = await mountChat(t, { turns: [] });
  await ui.type('My typed accessibility question');
  const frame = 'data:image/png;base64,AQID';
  await act(async () => ui.dom.window.dispatchEvent(new ui.dom.window.CustomEvent('unoone:ask-in-chat', { detail: { text: 'Suggested question', imageDataUrl: frame } })));
  assert.equal(ui.textarea().value, 'My typed accessibility question');
  assert.equal(ui.container.querySelector('img[alt="attachment 1"]').src, frame);
  await ui.click(ui.sendButton());
  assert.equal(ui.ipc('harness_chat')[0].message, 'My typed accessibility question');
  assert.deepEqual(ui.ipc('harness_chat')[0].images, [frame]);
  assert.equal(ui.ipc('save_chat_turn')[0].userMessage, 'My typed accessibility question');
});

test('assistant bubbles render bounded markdown in the DOM and user text stays verbatim', async t => {
  const answer = '## Plan\nDo the **bold** thing with `code` support:\n1. First item\n- second item\n```js\nconst x = 1;\n```\n*also italic*';
  const ui = await mountChat(t, { turns: [], harness: () => reply(answer) });
  await ui.send('Show me the plan');
  const bubble = [...ui.container.querySelectorAll('.chat-message.assistant')].at(-1).querySelector('.chat-md');
  assert.ok(bubble, 'assistant bubble uses the markdown renderer');
  assert.equal(bubble.querySelector('.chat-code-block')?.textContent, 'const x = 1;');
  assert.match(bubble.querySelector('.chat-md-heading')?.textContent ?? '', /Plan/);
  assert.equal(bubble.querySelectorAll('.chat-list-row').length, 2);
  assert.match(bubble.querySelector('strong')?.textContent ?? '', /bold/);
  assert.doesNotMatch(bubble.textContent, /\*\*|## /, 'no raw markdown markers visible');
  // Inline emphasis renders while the unclosed-marker case stays literal.
  assert.match(bubble.querySelector('em')?.textContent ?? '', /also italic/);
  // User bubbles stay verbatim raw text (renderer is assistant-only).
  const userBubble = [...ui.container.querySelectorAll('.chat-message.user')].at(-1);
  assert.equal(userBubble.querySelector('.chat-md'), null, 'user bubbles stay verbatim text');
  assert.match(userBubble.textContent, /Show me the plan/);
  await ui.unmount();
  assert.equal(ui.dom.window.__TAURI_INTERNALS__.callbacks.size, 0);
});

// ---- Stage-5 plan-specific owner approval (2026-11-18) -------------------
// The FE only matches windows whose conversation_id is the ACTIVE send
// session (the same id the backend attributes to the run) — derive it from
// a real send so the tests exercise the production coherence rule itself.
const approvalWindowBase = {
  run_id: '4242',
  plan_digest: 'a'.repeat(64),
  anchor: 'write a 5000 word article on solar energy with 7 sections',
  steps: [
    {
      step_id: 's1', tool_id: 'fs.read', declared_effect: 'read-only',
      arguments_canonical: '{"path":"article/notes.md"}',
    },
    {
      step_id: 's2', tool_id: 'fs.write', declared_effect: 'writes one file in the workspace',
      arguments_canonical: '{"path":"article/sections.md","content_bytes":4096}',
    },
  ],
  created_at_ms: Date.now() - 1000,
  expires_at_ms: Date.now() + 30 * 60 * 1000,
};
async function mountWithApproval(t, extra = {}) {
  const ui = await mountChat(t, extra);
  await ui.send('hello');
  const conversationId = ui.ipc('harness_chat')[0].conversationId;
  const window = { ...approvalWindowBase, conversation_id: conversationId };
  return { ui, conversationId, window };
}

test('Stage-5 pending approval shows the exact canonical plan and only an explicit click reaches decide', async t => {
  const { ui, conversationId, window: approvalWin } = await mountWithApproval(t, {
    commands: { plan_approval_decide: () => ({ decided: true, approved: true, view: null }) },
  });
  await ui.emit('plan-approval-request', { ...approvalWin, conversation_id: 'conv-OTHER' });
  assert.equal(ui.container.querySelector('[data-testid="plan-approval-card"]'), null, 'foreign-conversation windows never render');
  await ui.emit('plan-approval-request', approvalWin);
  const card = ui.container.querySelector('[data-testid="plan-approval-card"]');
  assert.ok(card, 'a pending window for THIS conversation renders the approval card');
  assert.match(card.textContent, /nothing has run/);
  assert.match(card.textContent, /write a 5000 word article on solar energy with 7 sections/);
  // Every step surfaces tool identity, declared effect and exact arguments.
  const steps = [...card.querySelectorAll('[data-testid="plan-approval-step"]')];
  assert.equal(steps.length, 2);
  assert.match(steps[0].textContent, /fs\.read/);
  assert.match(steps[0].textContent, /"path":"article\/notes\.md"/, 'canonical arguments shown as-is');
  assert.match(steps[1].textContent, /fs\.write/);
  assert.match(steps[1].textContent, /writes one file in the workspace/);
  await ui.click([...card.querySelectorAll('button')].find(b => b.textContent === 'Approve plan'));
  // The FE echoes back only what the backend showed it — no plan content.
  assert.deepEqual(ui.ipc('plan_approval_decide'), [{
    conversationId: conversationId,
    planDigest: approvalWin.plan_digest,
    approved: true,
  }]);
  await ui.emit('plan-approval-decided', {
    conversation_id: conversationId,
    plan_digest: approvalWin.plan_digest,
    approved: true,
  });
  assert.equal(ui.container.querySelector('[data-testid="plan-approval-card"]'), null, 'decided event clears the card');
});

test('Stage-5.2 slotted steps disclose the generation contract and never fake prose', async t => {
  const { ui, conversationId, window: approvalWin } = await mountWithApproval(t);
  const slotted = {
    ...approvalWin,
    steps: [
      {
        step_id: 'w1', tool_id: 'doc.create', declared_effect: 'write',
        arguments_canonical: '{"filename":"solar-energy-brief.md","format":"md","append":true}',
        content_slot: {
          argument: 'content', max_words: 900, max_bytes: 16 * 1024,
          must_begin_with: '## Section 2:',
        },
      },
      {
        step_id: 'r1', tool_id: 'fs.read', declared_effect: 'read-only',
        arguments_canonical: '{"path":"solar-energy-brief.md"}',
      },
    ],
  };
  await ui.emit('plan-approval-request', { ...slotted, conversation_id: conversationId });
  const card = ui.container.querySelector('[data-testid="plan-approval-card"]');
  assert.ok(card);
  const steps = [...card.querySelectorAll('[data-testid="plan-approval-step"]')];
  assert.equal(steps.length, 2);
  // The slotted step carries the honest disclosure — bound, byte limit and
  // shape contract — inside the card, never invented prose.
  const slot = steps[0].querySelector('[data-testid="plan-approval-slot"]');
  assert.ok(slot, 'a slotted step discloses its slot');
  assert.match(slot.textContent, /content generated after approval/);
  assert.match(slot.textContent, /"content"/);
  assert.match(slot.textContent, /≤900 words/);
  assert.match(slot.textContent, /≤16384 bytes/);
  assert.match(slot.textContent, /must begin "## Section 2:"/);
  assert.match(slot.textContent, /≤\d+ words · ≤\d+ bytes · must begin/, 'bound and shape appear together');
  // Non-slotted steps render no slot line at all.
  assert.equal(steps[1].querySelector('[data-testid="plan-approval-slot"]'), null);
  // Arguments stay canonical for the slotted step — no slot value exists yet.
  assert.match(steps[0].textContent, /"filename":"solar-energy-brief\.md"/);
});

test('Stage-5 request events honor the conversation binding', async t => {
  const { ui, conversationId } = await mountWithApproval(t);
  await ui.emit('plan-approval-request', { ...approvalWindowBase, conversation_id: 'conv-OTHER' });
  assert.equal(ui.container.querySelector('[data-testid="plan-approval-card"]'), null, 'foreign-conversation windows never render');
  await ui.emit('plan-approval-request', { ...approvalWindowBase, conversation_id: conversationId });
  assert.ok(ui.container.querySelector('[data-testid="plan-approval-card"]'), 'matching request event renders the card');
});

test('Stage-5 denial reaches decide with approved:false and decide refusals surface honestly', async t => {
  const ui = await mountChat(t, {
    commands: { plan_approval_decide: () => { throw new Error('the submitted digest does not match the pending plan — refusing'); } },
  });
  await ui.send('hello');
  const conversationId = ui.ipc('harness_chat')[0].conversationId;
  await ui.emit('plan-approval-request', { ...approvalWindowBase, conversation_id: conversationId });
  const card = ui.container.querySelector('[data-testid="plan-approval-card"]');
  assert.ok(card, 'matching request event renders the card');
  await ui.click(buttons(ui, 'Deny').find(b => b.closest('[data-testid="plan-approval-card"]')));
  assert.deepEqual(ui.ipc('plan_approval_decide'), [{
    conversationId: conversationId,
    planDigest: approvalWindowBase.plan_digest,
    approved: false,
  }]);
  assert.match(ui.container.querySelector('[data-testid="plan-approval-error"]').textContent, /digest does not match/);
  assert.ok(ui.container.querySelector('[data-testid="plan-approval-card"]'), 'a refused decision leaves the window open');
});

test('keep-alive chat forgets readiness after unload and blocks Enter until rechecked', async t => {
  const returned = deferred();
  let loaded = true;
  const ui = await mountChat(t, { commands: {
    check_model_health: () => loaded ? { status: 'ok' } : returned.promise,
    get_startup_status: () => ({ phase: 'READY' }), // previous boot, not current health
  } });
  assert.match(ui.text(), /Local runtime ready/);
  await ui.type('preserve my draft');
  await ui.rerender({ active: false });
  await act(async () => ui.dom.window.dispatchEvent(new ui.dom.window.Event('unoone:model-manual-control')));
  loaded = false;
  assert.equal(ui.ipc('check_model_health').length, 1);
  await ui.rerender({ active: true });
  assert.match(ui.text(), /Checking model/);
  assert.ok(ui.sendButton().disabled);
  await act(async () => ui.textarea().dispatchEvent(new ui.dom.window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
  assert.equal(ui.ipc('harness_chat').length, 0);
  await ui.settle(returned, new Error('unloaded'), true);
  assert.match(ui.text(), /Model unavailable/);
  assert.ok(ui.sendButton().disabled);
  assert.equal(ui.textarea().value, 'preserve my draft');
});

test('failed reload rejects stale success and serializes probes through hide/show', async t => {
  const stale = deferred(), current = deferred();
  let count = 0;
  const ui = await mountChat(t, { strict: true, commands: {
    check_model_health: () => [ { status: 'ok' }, stale.promise, current.promise ][count++],
    get_startup_status: () => ({ phase: 'ERROR' }),
  } });
  await ui.type('not yet');
  await act(async () => ui.dom.window.dispatchEvent(new ui.dom.window.Event('unoone:model-manual-control')));
  assert.ok(ui.sendButton().disabled);
  await ui.rerender({ active: false });
  await ui.rerender({ active: true });
  assert.equal(count, 2);
  await ui.settle(stale, { status: 'ok' });
  assert.equal(count, 3);
  assert.match(ui.text(), /Checking model/);
  assert.ok(ui.sendButton().disabled);
  await ui.settle(current, new Error('failed reload'), true);
  assert.match(ui.text(), /Model unavailable/);
  assert.ok(ui.sendButton().disabled);
});

test('active chat rechecks after success, detects loss and recovers without another view switch', async t => {
  let online = true;
  const ui = await mountChat(t, { chatProps: { active: false }, commands: {
    check_model_health: () => {
      if (!online) throw new Error('server stopped');
      return { status: 'ok' };
    },
    get_startup_status: () => ({ phase: 'LIMITED_MODE' }),
  } });
  const timers = [];
  const win = ui.dom.window;
  const schedule = win.setTimeout.bind(win);
  t.mock.method(win, 'setTimeout', (callback, delay, ...args) => {
    if (delay !== 5000) return schedule(callback, delay, ...args);
    timers.push(callback);
    return 90001;
  });
  await ui.rerender({ active: true });
  await ui.type('wait for recovery');
  assert.equal(ui.sendButton().disabled, false);
  online = false;
  await act(async () => timers.shift()());
  assert.match(ui.text(), /Model unavailable/);
  assert.ok(ui.sendButton().disabled);
  online = true;
  await act(async () => timers.shift()());
  assert.match(ui.text(), /Local runtime ready/);
  assert.equal(ui.sendButton().disabled, false);
  assert.equal(ui.ipc('check_model_health').length, 3);
});

test('short file plus explicit no-tools keeps bytes out of direct text IPC', async t => {
  const ui = await mountChat(t);
  await ui.attach([new ui.dom.window.File(['PRIVATE'], 'note.txt', { type: 'text/plain' })]);
  await ui.send('No tools. Say yes.');
  const [args] = ui.ipc('harness_chat');
  assert.equal(args.message, 'No tools. Say yes.');
  assert.deepEqual(args.fileBlocks, ['\n\n[attached file: note.txt]\nPRIVATE']);
  assert.equal(ui.ipc('save_chat_turn')[0].userMessage, args.message);
});

test('read-only provider block is terminal even without recognizable prose', async t => {
  const ui = await mountChat(t, { fullAccess: false, harness: () => ({
    ...reply('Authorization denied.'), route_reason: 'provider_blocked', session_id: 'not-started',
  }) });
  await ui.send('hello');
  assert.deepEqual(ui.ipc('agent_chat'), []);
  assert.match(ui.text(), /Authorization denied/);
});

test('older read-only Cloud rejection cannot roll back locally', async t => {
  const ui = await mountChat(t, { fullAccess: false, harness: () => { throw new Error('Cloud unavailable. No local fallback.'); } });
  await ui.send('hello');
  assert.deepEqual(ui.ipc('agent_chat'), []);
  assert.match(ui.text(), /Cloud unavailable/);
});

test('optional value and field helpers require selection and reset on read-only',async t=>{
  const ui=await mountChat(t);
  const opt=()=>[...ui.container.querySelectorAll('label')].find(l=>l.textContent.includes('Calculate and extract')).querySelector('input');
  const fields=()=>[...ui.container.querySelectorAll('label')].find(l=>l.textContent.includes('Match labeled')).querySelector('input');
  assert.equal(opt().checked,false);assert.equal(fields().checked,false);
  await ui.click(opt());await ui.send('Give me a total');
  assert.equal(ui.ipc('harness_chat').at(-1).valueAssist,true);
  assert.equal(ui.ipc('harness_chat').at(-1).fieldAssist,undefined);
  await ui.click(fields());await ui.click(ui.container.querySelector('input[aria-label="Manual agent tools"]'));
  assert.equal(opt().checked,false);assert.equal(fields().checked,false);assert.equal(fields().disabled,true);
  await ui.unmount();
});

for (const fullAccess of [false, true]) {
  test(`native resources work without a model and stay ephemeral, tools=${fullAccess}`, async t => {
    const ui = await mountChat(t, {fullAccess, commands: {
      check_model_health: () => { throw new Error('unloaded'); }, get_startup_status: () => ({phase: 'LIMITED_MODE'}),
    }, harness: () => ({...reply('CPU fixture 37%'), route_reason: 'native_resources', tool_calls: 1})});
    for (const text of ['Write CPU usage to Desktop', 'Check CPU and send it', 'No tools, show GPU usage', 'Hello']) {
      await ui.type(text);
      assert.ok(ui.sendButton().disabled);
    }
    await ui.send('What is my CPU, RAM and GPU status right now? Use direct system measurements.');
    await ui.send('use task nmanager and tell me the cpu status', {enter:true});
    await ui.send('whats thecpu gpu status');
    assert.equal(ui.ipc('harness_chat').length, 3);
    for (const call of ui.ipc('harness_chat')) {
      assert.deepEqual(call.conversationHistory, []);
      assert.equal(call.allowWorkspaceGoal, false);
    }
    assert.match(ui.text(), /CPU fixture 37%/);
    assert.deepEqual(ui.ipc('agent_chat'), []);
    assert.deepEqual(ui.ipc('save_chat_turn'), []);
    assert.deepEqual(ui.ipc('chat_save_token'), []);
    assert.deepEqual(ui.ipc('recall_semantic_turns'), []);
  });
}
test('resource receipt is not saved or exported into a later model prompt', async t => {
  const ui = await mountChat(t, {harness: ({message}) => message === 'CPU status?'
    ? {...reply('private-sample-732'), route_reason:'native_resources', tool_calls:1} : reply('ordinary answer')});
  await ui.send('CPU status?');
  assert.deepEqual(ui.ipc('save_chat_turn'), []);
  await ui.send('Describe the solar system');
  assert.equal(ui.ipc('harness_chat').length, 2);
  assert.doesNotMatch(JSON.stringify(ui.ipc('harness_chat')[1]), /private-sample-732/);
  assert.equal(ui.ipc('save_chat_turn').length, 1);
});
