import assert from 'node:assert/strict';
import test from 'node:test';
import { createRequire } from 'node:module';
import { mkdtempSync, rmSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
const frontend = fileURLToPath(new URL('../', import.meta.url));
const require = createRequire(join(frontend, 'package.json'));
const tools = createRequire(join(resolve(process.env.LOCAL_VAULT_TEST_TOOL_ROOT || '/agent/workspace/test-tools'), 'package.json'));
const { JSDOM } = tools('jsdom');
assert.equal(tools('jsdom/package.json').version, '26.1.0');
const React = require('react'); const { act } = React;
const { mockIPC, clearMocks } = require('@tauri-apps/api/mocks');
const dir = mkdtempSync(join(tmpdir(), 'local-vault-ui-'));
process.on('exit', () => rmSync(dir, { recursive: true, force: true }));
const out = join(dir, 'unlock.cjs');
await require('esbuild').build({ entryPoints: [join(frontend, 'src/components/UnlockScreen.tsx')], outfile: out, bundle: true, platform: 'node', format: 'cjs', jsx: 'automatic', plugins: [{ name: 'react', setup(b) { b.onResolve({ filter: /^react(?:\/.*)?$/ }, ({ path }) => ({ path: require.resolve(path), external: true })); } }] });
const { UnlockScreen } = require(out);
const local = state => ({ detected: true, storage_kind: 'local', vault_root: '/private/local-install', install_root: '/private/local-install', vault_id: state === 'locked' ? 'own-id' : '', local_vault_state: state, assets_ready: false, validation_failures: [] });
async function mount(t, commands) {
  const dom = new JSDOM('<div id="root"></div>', { url: 'https://local-vault.test.invalid/' });
  const keys = ['window', 'document', 'navigator', 'Event', 'MouseEvent', 'HTMLElement', 'IS_REACT_ACT_ENVIRONMENT'];
  const old = new Map(keys.map(k => [k, Object.getOwnPropertyDescriptor(globalThis, k)]));
  for (const k of keys) Object.defineProperty(globalThis, k, { configurable: true, writable: true, value: k === 'IS_REACT_ACT_ENVIRONMENT' ? true : dom.window[k] });
  const calls = [], unlocked = [], unexpected = [];
  // Smooth-lock round (2026-11-05): the unlock screen queries the Windows
  // seals on every detect; suites that need a seal pass their own override.
  const all = { windows_unlock_status: () => ({ session_seal: false, recovery_seal: false }), ...commands };
  mockIPC((command, args) => {
    calls.push({ command, args });
    if (command === 'plugin:event|listen') return calls.length;
    if (command === 'plugin:event|unlisten') return;
    if (!all[command]) { unexpected.push(command); throw new Error(`Unexpected ${command}`); }
    return all[command](args);
  });
  const root = require('react-dom/client').createRoot(dom.window.document.getElementById('root'));
  const flush = async () => { for (let i=0;i<3;i++) await act(async () => { await new Promise(r => setImmediate(r)); }); };
  t.after(async () => { await act(async () => root.unmount()); clearMocks(); dom.window.close(); for (const [k,v] of old) { if(v) Object.defineProperty(globalThis,k,v); else delete globalThis[k]; } assert.deepEqual(unexpected,[]); });
  await act(async () => root.render(React.createElement(UnlockScreen, { onUnlock: (...args) => unlocked.push(args) })));
  await flush();
  const container=dom.window.document.getElementById('root');
  return { calls, unlocked, container, text:()=>container.textContent,
    click: async text => { const el=[...container.querySelectorAll('button')].find(b=>b.textContent===text); assert.ok(el, text); await act(async()=>el.dispatchEvent(new dom.window.MouseEvent('click',{bubbles:true}))); await flush(); },
    fill: async (id, value) => { const el=container.querySelector(`#${id}`); assert.ok(el); await act(async()=> { Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(el,value); el.dispatchEvent(new dom.window.Event('input',{bubbles:true})); }); await flush(); },
    submit: async () => { await act(async()=>container.querySelector('form').dispatchEvent(new dom.window.Event('submit',{bubbles:true,cancelable:true}))); await flush(); },
  };
}
test('ordinary first run is explicit local creation, no dev bypass, download or drive wait', async t => {
  const h=await mount(t,{detect_vault:()=>local('new'),setup_vault: args=>{ assert.equal(args.vaultRoot,'/private/local-install'); assert.equal(args.password,'my-password'); return {success:true,vault_id:'new-id',recovery_key:'private recovery words'}; },unlock_vault:()=>({success:true,vault_id:'new-id'})});
  assert.match(h.text(),/Create your local vault/); assert.doesNotMatch(h.text(),/Waiting for.*drive/);
  await h.submit(); assert.match(h.text(),/enter it identically twice/); assert.equal(h.calls.filter(c=>c.command==='setup_vault').length,0);
  await h.fill('vault-password','my-password'); await h.fill('vault-confirm','my-password'); await h.submit();
  assert.match(h.text(),/Save your recovery key/); assert.deepEqual(h.unlocked,[]);
  assert.equal(h.calls.filter(c=>c.command==='unlock_vault').length,0);
  await h.click("I've Saved My Recovery Key"); assert.deepEqual(h.unlocked,[['new-id','/private/local-install','local']]);
  assert.doesNotMatch(h.text(),/private recovery words/);
  assert.equal(window.localStorage.length,0);
});
test('wrong password stays locked; recovery has a distinct explicit IPC and no reset claim',async t=>{
  const h=await mount(t,{detect_vault:()=>local('locked'),unlock_vault:()=>({success:false,error:'Wrong password'}),recover_local_vault:args=>{assert.equal(args.recoveryPhrase,'test recovery words');return {success:true,vault_id:'own-id'};}});
  await h.fill('vault-password','wrong'); await h.submit(); assert.match(h.text(),/Wrong password/); assert.deepEqual(h.unlocked,[]);
  await h.click('Use recovery phrase'); assert.match(h.text(),/does not reset your password/); await h.fill('local-recovery','test recovery words'); await h.submit(); assert.equal(h.unlocked.length,1);
  assert.equal(h.container.querySelector('#local-recovery').value,'');
});
// Universality law (owner 2026-11-05: "all fixes has to be universal"): the
// recovery-phrase path must exist for PACKAGE-storage installs too — it used
// to be local-only, which left a package user who lost their password with
// NO phrase unlock on the lock screen even though Settings could enroll one.
test('package storage gets the same recovery-phrase path (universal ladder)',async t=>{
  const pkg = { detected: true, storage_kind: 'legacy_drive', vault_root: 'C:/Users/anyone/Desktop/UnoOne.app/VAULT', install_root: null, vault_id: 'pkg-id', validation_failures: [] };
  const h=await mount(t,{detect_vault:()=>pkg,unlock_vault:()=>({success:false,error:'Wrong password'}),recover_local_vault:args=>{ assert.equal(args.recoveryPhrase,'the phrase words'); assert.equal(args.vaultRoot,'C:/Users/anyone/Desktop/UnoOne.app/VAULT'); return {success:true,vault_id:'pkg-id'};}});
  // No password attempt needed to expose the ladder: the phrase toggle is
  // offered for a detected package vault as well.
  await h.click('Use recovery phrase'); assert.match(h.text(),/Recovery opens this session; it does not reset your password/);
  await h.fill('local-recovery','the phrase words'); await h.submit();
  assert.equal(h.unlocked.length,1); assert.deepEqual(h.unlocked,[['pkg-id','C:/Users/anyone/Desktop/UnoOne.app/VAULT','legacy_drive']]);
});
// Universal backup (2026-11-05): package storage gets the SAME encrypted
// backup button the local lane always had — the storage kind whose physical
// loss is most likely must not be the one without a safety copy.
test('package storage gets the encrypted backup with its vault root (universal ladder)',async t=>{
  const pkg = { detected: true, storage_kind: 'legacy_drive', vault_root: 'C:/Users/anyone/Desktop/UnoOne.app', install_root: null, vault_id: 'pkg-id', validation_failures: [] };
  const h=await mount(t,{detect_vault:()=>pkg,unlock_vault:()=>({success:false,error:'Wrong password'}),backup_local_vault:args=>{ assert.equal(args.vaultRoot,'C:/Users/anyone/Desktop/UnoOne.app'); return 'C:/Users/anyone/AppData/backups/unique-id';}});
  await h.click('Create encrypted backup');
  assert.match(h.text(),/Encrypted backup saved to/); assert.match(h.text(),/Restore\/import is not automated/);
  const calls=h.calls.filter(c=>c.command==='backup_local_vault');
  assert.equal(calls.length,1);
});
test('local encrypted backup keeps sending its vault root',async t=>{
  const h=await mount(t,{detect_vault:()=>local('locked'),backup_local_vault:args=>{ assert.equal(args.vaultRoot,'/private/local-install'); return '/private/local-backups/unique-id'; }});
  assert.equal(h.calls.filter(c=>c.command==='backup_local_vault').length,0);await h.click('Create encrypted backup');
  assert.match(h.text(),/not protection against disk loss/);assert.match(h.text(),/Restore\/import is not automated/);
});
test('interrupted create only resumes on explicit password verification, never invokes setup',async t=>{
  let resumed=false; const h=await mount(t,{detect_vault:()=>local(resumed?'locked':'interrupted'),resume_local_vault:args=>{assert.equal(args.password,'original');resumed=true;}});
  assert.match(h.text(),/Recover interrupted creation/); await h.fill('vault-password','original');await h.submit();
  assert.match(h.text(),/Creation recovered/);assert.deepEqual(h.unlocked,[]);assert.equal(h.container.querySelector('#vault-password').value,'');
});
test('malformed storage never offers replacement creation',async t=>{
  const h=await mount(t,{detect_vault:()=>{throw new Error('Malformed local vault identity');}});
  assert.match(h.text(),/Existing files have not been replaced/);assert.equal(h.container.querySelectorAll('form').length,0);assert.deepEqual(h.unlocked,[]);
});
test('backup is user-triggered and accurately labels same-device and restore limits',async t=>{
  const h=await mount(t,{detect_vault:()=>local('locked'),backup_local_vault:()=>'/private/local-backups/unique-id'});
  assert.equal(h.calls.filter(c=>c.command==='backup_local_vault').length,0);await h.click('Create encrypted backup');
  assert.match(h.text(),/not protection against disk loss/);assert.match(h.text(),/Restore\/import is not automated/);
});
test('older explicit legacy detect contract still unlocks without local recovery or import',async t=>{
  const h=await mount(t,{detect_vault:()=>({detected:true,vault_root:'/legacy/UNOONE',vault_id:'legacy-id',validation_failures:[]}),unlock_vault:()=>({success:true,vault_id:'legacy-id'})});
  assert.match(h.text(),/Desktop package \(verified manifest\)/);
  await h.fill('vault-password','existing');await h.submit();assert.deepEqual(h.unlocked,[['legacy-id','/legacy/UNOONE',undefined]]);
});
test('local automatic boot uses the native chain and disconnect listener is storage-bound',()=>{
  const src=readFileSync(join(frontend,'src/App.tsx'),'utf8');
  // The backend decides per present file; the mounted App boot tests cover
  // the post-unlock SmartBridge mode gate.
  assert.doesNotMatch(src,/No verified local model\/runtime has been provisioned/);
  assert.ok(src.indexOf('await tauriApi.selectDesktopModel(bootRoot)') < src.indexOf('await tauriApi.startModelServer('));
  assert.match(src,/if \(!active \|\| storageKind === 'local'\) return;\s+handleLock\(\)/);
});

test('first unlock failure lets the user return to password or recovery without repeating setup', async t => {
  let created = false;
  const h = await mount(t, {
    detect_vault: () => local(created ? 'locked' : 'new'),
    setup_vault: () => { created = true; return { success: true, recovery_key: 'private sample words' }; },
    unlock_vault: () => ({ success: false, error: 'Unlock unavailable' }),
  });
  assert.match(h.text(), /Step 1 of 2/);
  assert.equal(h.container.querySelector('#vault-password').getAttribute('aria-describedby'), 'password-hint');
  await h.fill('vault-password', 'mock-pass'); await h.fill('vault-confirm', 'mock-pass'); await h.submit();
  assert.match(h.text(), /Step 2 of 2/);
  await h.click("I've Saved My Recovery Key");
  assert.match(h.text(), /private sample words/);
  await h.click('I saved the words — return to unlock');
  assert.doesNotMatch(h.text(), /private sample words/);
  assert.equal(h.container.querySelector('#vault-password').value, '');
  await h.click('Use recovery phrase');
  assert.ok(h.container.querySelector('#local-recovery'));
  assert.equal(h.calls.filter(c => c.command === 'setup_vault').length, 1);
  assert.deepEqual(h.unlocked, []);
});

test('missing recovery key on successful create blocks a second submission', async t => {
  const h = await mount(t, {
    detect_vault: () => local('new'), setup_vault: () => ({ success: true, recovery_key: '' }),
  });
  await h.fill('vault-password', 'mock-pass'); await h.fill('vault-confirm', 'mock-pass'); await h.submit();
  assert.match(h.text(), /no recovery words were returned/);
  assert.equal(h.container.querySelector('form'), null);
  assert.deepEqual(h.unlocked, []);
});
test('rehearsal is separate from unlock, explicit and clears the input even on failure',async t=>{
 let n=0;const h=await mount(t,{detect_vault:()=>local('locked'),backup_local_vault:args=>{n++;assert.equal(args.vaultRoot,'/private/local-install');assert.equal(args.testPassword,'synthetic-check');if(n===1)throw Error('Synthetic verification failure');return '/private/test-copy'}});
 const field=()=>h.container.querySelector('#vault-password');const button='Back up and test password';
 assert.equal([...h.container.querySelectorAll('button')].find(e=>e.textContent===button).disabled,true);
 await h.fill('vault-password','synthetic-check');await h.click(button);assert.match(h.text(),/Synthetic verification failure/);assert.equal(field().value,'');assert.deepEqual(h.unlocked,[]);
 await h.fill('vault-password','synthetic-check');await h.click(button);assert.match(h.text(),/temporary copy opened/);assert.equal(field().value,'');assert.equal(n,2);assert.deepEqual(h.unlocked,[]);assert.equal(window.localStorage.length,0);
});

test('controlled restore requires new storage and consent, clears secrets, re-detects locked without setup or auto-unlock', async t => {
  let attempts = 0;
  const h = await mount(t, {
    detect_vault: () => local(attempts === 2 ? 'locked' : 'new'),
    restore_new_local_vault: args => {
      assert.deepEqual(args, { backupPath: '/private/sealed-copy', password: 'synthetic-password', retireOriginal: true });
      if (++attempts === 1) throw Error('Synthetic authentication failure');
      return 3;
    },
  });
  await h.click('Restore from backup');
  assert.equal(h.container.querySelector('#vault-confirm'), null);
  await h.fill('restore-path', '/private/sealed-copy');
  const consent = async () => { await act(async () => h.container.querySelector('#restore-confirm').click()); };
  await h.fill('restore-password', 'synthetic-password');
  await h.submit(); assert.equal(attempts, 0);
  await consent(); await h.submit();
  assert.match(h.text(), /Synthetic authentication failure/);
  assert.equal(h.container.querySelector('#restore-password').value, '');
  assert.equal(h.container.querySelector('#restore-confirm').checked, false);
  await h.fill('restore-password', 'synthetic-password'); await consent(); await h.submit();
  assert.match(h.text(), /Restored 3 authenticated records/);
  assert.equal(h.container.querySelector('#vault-password').value, '');
  assert.doesNotMatch(h.text(), /Restore from backup/);
  assert.deepEqual(h.unlocked, []); assert.equal(window.localStorage.length, 0);
  assert.equal(h.calls.filter(c => c.command === 'windows_unlock_status').length, 0);
});

for (const optIn of [false, true]) test('Windows unlock is a separate opt-in after password verification: '+optIn, async t => {
  const h=await mount(t,{
    detect_vault:()=>local('locked'),
    unlock_vault:()=>({success:true,vault_id:'sample'}),
    enable_windows_unlock:()=>({success:true}),
  });
  const box=h.container.querySelector('input[aria-label="Enable Windows unlock on launch"]');
  assert.equal(box.checked,false);
  if (optIn) await act(async()=>box.click());
  await h.fill('vault-password','fixture-only');
  assert.ok(!h.calls.some(c=>c.command==='enable_windows_unlock'));
  await h.submit();
  assert.equal(h.unlocked.length,1);
  assert.deepEqual(h.calls.filter(c=>['unlock_vault','enable_windows_unlock'].includes(c.command)).map(c=>c.command),
    optIn ? ['unlock_vault','enable_windows_unlock'] : ['unlock_vault']);
});

test('first-setup Windows enrollment waits for the saved-words confirmation', async t => {
  const h=await mount(t,{
    detect_vault:()=>local('new'),
    setup_vault:()=>({success:true,vault_id:'sample',recovery_key:'sample words'}),
    unlock_vault:()=>({success:true,vault_id:'sample'}),
    enable_windows_unlock:()=>({success:true}),
  });
  for(const id of ['vault-password','vault-confirm']) await h.fill(id,'fixture-only');
  await h.submit();
  const box=h.container.querySelector('input[aria-label="Enable Windows unlock on launch"]');
  assert.equal(box.checked,false);
  await act(async()=>box.click());
  assert.ok(!h.calls.some(c=>c.command==='enable_windows_unlock'));
  await h.click("I've Saved My Recovery Key");
  assert.equal(h.unlocked.length,1);
  assert.deepEqual(h.calls.filter(c=>['unlock_vault','enable_windows_unlock'].includes(c.command)).map(c=>c.command),
    ['unlock_vault','enable_windows_unlock']);
});
