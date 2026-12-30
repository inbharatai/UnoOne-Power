// React lifecycle / mock IPC only: no claim of native speech or audio quality.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mountChat, deferred, act } from './chat-view-harness.mjs';
const voice = {
  detect_vault: () => ({ detected: true, vault_root: '/mock' }),
  speech_asr_serves: () => true,
  start_recording: () => ({ state: 'RECORDING' }),
};
const speak = ui => ui.container.querySelector('.chat-actions button');
const mic = ui => ui.container.querySelector('button[aria-label="Dictate message"],button[aria-label="Stop and transcribe"]');

test('stop during synthesis discards late audio before read', async t => {
  const pending = deferred();
  const ui = await mountChat(t, { commands: { ...voice, synthesize_speech: () => pending.promise } });
  await ui.click(speak(ui));
  assert.match(ui.text(), /Preparing speech/);
  await ui.click(ui.container.querySelector('.chat-state button'));
  await ui.settle(pending, { audio_path: '/mock/a.wav' });
  assert.equal(ui.ipc('read_spoken_audio').length, 0);
  assert.doesNotMatch(ui.text(), /Preparing speech/);
});

test('playback rejection leaves manual controls and microphone interrupts playback', async t => {
  const ui = await mountChat(t, { commands: { ...voice, stop_recording: () => ({}), synthesize_speech: () => ({ audio_path: '/mock/a.wav' }), read_spoken_audio: () => [1,2] } });
  const media = ui.dom.window.HTMLMediaElement.prototype;
  let paused = 0;
  media.play = async () => { throw new Error('Playback blocked'); };
  media.pause = () => { paused++; };
  await ui.click(speak(ui));
  assert.match(ui.text(), /Playback blocked/);
  assert.ok(ui.container.querySelector('audio[controls]'));
  await ui.click(mic(ui));
  assert.ok(paused > 0);
  assert.equal(ui.container.querySelector('audio'), null);
  await ui.click(mic(ui));
  assert.equal(ui.ipc('stop_recording').length, 1);
});

test('startup is single-flight, a late transcript cannot enter another chat', async t => {
  const start = deferred(), stop = deferred();
  const ui = await mountChat(t, { commands: { ...voice, start_recording: () => start.promise, stop_recording: () => stop.promise } });
  await ui.click(mic(ui));
  assert.equal(mic(ui).disabled, true);
  await ui.settle(start, { state: 'RECORDING' });
  await ui.click(mic(ui));
  await ui.rerender({ threadRequest: { nonce: 1, threadId: null } });
  await ui.settle(stop, { transcript_path: 'vault://records/old' });
  assert.equal(ui.textarea().value, '');
  assert.equal(ui.ipc('vault_read_record').length, 0);
  assert.match(ui.text(), /Transcript not inserted/);
});

test('setup action does not submit a message', async t => {
  let opened = false;
  const ui = await mountChat(t, { turns: [], chatProps: { onOpenModels: () => { opened = true; } }, commands: {
    check_model_health: () => { throw new Error('offline'); }, get_startup_status: () => ({ phase: 'ERROR' }),
  } });
  await ui.click(ui.container.querySelector('.chat-state button'));
  assert.ok(opened);
  assert.equal(ui.ipc('harness_chat').length, 0);
});

test('prompt chips fill a draft only; IME Enter does not send', async t => {
  const ui = await mountChat(t, { turns: [] });
  await ui.click(ui.container.querySelector('.chat-prompts button'));
  assert.match(ui.textarea().value, /plan my day/);
  await act(async () => ui.textarea().dispatchEvent(new ui.dom.window.KeyboardEvent('keydown', { key: 'Enter', isComposing: true, bubbles: true })));
  assert.equal(ui.ipc('harness_chat').length, 0);
});
