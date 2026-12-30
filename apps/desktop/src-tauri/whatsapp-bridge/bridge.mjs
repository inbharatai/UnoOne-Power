// UnoOne WhatsApp bridge — READ-ONLY watcher (2026-10-15).
//
// Owner-approved scope (see diagnostics\assistant-review-2026-10-15\
// IMPLEMENTATION-PLAN-2026-10-15.md §6): the assistant READS incoming
// WhatsApp text messages via a QR-linked WhatsApp-Web-style device session
// and derives evidence-grounded items from them. There is NO send path in
// this file, and there must never be one without an explicit per-message
// human authorization lane. Read receipts are never sent; media is never
// downloaded; broadcasts/status are ignored; the account's own outgoing
// messages are ignored.
//
// Protocol (one JSON object per line):
//   stdout → {type:"qr", svg} | {type:"status", state, me?} |
//            {type:"session", b64} | {type:"error", note}
//   stdin  ← {"cmd":"logout"} | {"cmd":"quit"}
//
// Session material travels ONLY between this process and the Rust parent,
// which stores it in the encrypted vault. Nothing is written to disk by this
// process outside the auth-state directory the parent points it at.
import { createRequire } from 'node:module';
import { readdir, readFile, writeFile, rm } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { join } from 'node:path';

const require = createRequire(import.meta.url);
const baileys = require('@whiskeysockets/baileys');
const pino = require('pino'); // Baileys requires a logger object; silent = our stdout stays protocol-only
const qrcode = require('qrcode');

const CRED_DIR = process.argv[2] || '';
if (!CRED_DIR || !existsSync(CRED_DIR)) {
  console.log(JSON.stringify({ type: 'error', note: 'auth dir missing/unreadable' }));
  process.exit(1);
}

const send = (obj) => { try { process.stdout.write(JSON.stringify(obj) + '\n'); } catch {} };

const clip = (s, max) => {
  const v = String(s ?? '');
  return v.length > max ? v.slice(0, max) : v;
};

/** Extract display text from a WAMessage; null when there is nothing readable. */
function textOf(message) {
  const m = message
    && (message.ephemeralMessage && message.ephemeralMessage.message)
    || (message.viewOnceMessageV2 && message.viewOnceMessageV2.message)
    || message;
  if (!m) return null;
  return (
    m.conversation
    || (m.extendedTextMessage && m.extendedTextMessage.text)
    || null
  );
}

async function emitQr(qr) {
  try {
    const svg = await qrcode.toString(qr, { type: 'svg', margin: 1, width: 264, color: { dark: '#161a22', light: '#ffffff' } });
    send({ type: 'qr', svg });
  } catch (err) {
    send({ type: 'error', note: 'qr render failed: ' + clip(err && err.message, 120) });
  }
}

/** Full auth-dir snapshot: {file basename: base64 content}, for the vault. */
async function snapshotAuth(dir) {
  const names = (await readdir(dir)).filter(n => !n.endsWith('.restore'));
  const files = {};
  for (const name of names) {
    try {
      const raw = await readFile(join(dir, name));
      files[name] = raw.toString('base64');
    } catch { /* unreadable file skipped */ }
  }
  return Buffer.from(JSON.stringify(files), 'utf8').toString('base64');
}

/** Parent-initiated restore: b64 snapshot → files, marker deleted. */
async function restoreAuth(dir, b64) {
  const files = JSON.parse(Buffer.from(String(b64), 'base64').toString('utf8'));
  for (const [name, content] of Object.entries(files)) {
    await writeFile(join(dir, name), Buffer.from(String(content), 'base64'));
  }
  await rm(join(dir, 'restore.json'), { force: true });
}

let lastSessionEmit = 0;
async function emitSession(dir, force) {
  const now = Date.now();
  if (!force && now - lastSessionEmit < 15_000) return;
  lastSessionEmit = now;
  try {
    send({ type: 'session', b64: await snapshotAuth(dir) });
  } catch (err) {
    send({ type: 'error', note: 'session snapshot failed: ' + clip(err && err.message, 120) });
  }
}

let quitting = false;
process.stdin.setEncoding('utf8');
let stdinBuf = '';
process.stdin.on('data', chunk => {
  stdinBuf += chunk;
  for (;;) {
    const nl = stdinBuf.indexOf('\n');
    if (nl === -1) break;
    const line = stdinBuf.slice(0, nl).trim();
    stdinBuf = stdinBuf.slice(nl + 1);
    if (!line) continue;
    let cmd = null;
    try { cmd = JSON.parse(line).cmd; } catch { return; }
    if (cmd === 'quit') { quitting = true; process.exit(0); }
    if (cmd === 'logout') { quitting = true; process.exit(0); }
  }
});

async function main() {
  const { state, saveCreds } = await baileys.useMultiFileAuthState(CRED_DIR);
  const hasRestore = existsSync(join(CRED_DIR, 'restore.json'));
  if (hasRestore) {
    try {
      const restoreRaw = await readFile(join(CRED_DIR, 'restore.json'), 'utf8');
      const { b64 } = JSON.parse(restoreRaw);
      await restoreAuth(CRED_DIR, b64);
      saveCreds();
    } catch (err) {
      send({ type: 'error', note: 'restore failed: ' + clip(err && err.message, 120) });
    }
  }

  let { version } = await baileys.fetchLatestBaileysVersion().catch(() => ({ version: undefined }));

  let attempts = 0;
  const connectOnce = async () => {
    attempts += 1;
    const sock = baileys.makeWASocket({
      version,
      auth: state,
      // Nothing is printed except the JSON line protocol above.
      logger: pino({ level: 'silent' }),
      // Read-only hardening: never emit presence, never keep "online".
      markOnlineOnSend: false,
      emitPresenceEvents: false,
      syncFullHistory: false,
      generateHighQualityLinkPreview: false,
    });
    sock.ev.on('creds.update', () => { void saveCreds().then(() => emitSession(CRED_DIR, false)).catch(() => {}); });
    sock.ev.on('connection.update', next => {
      if (next.qr) void emitQr(next.qr);
      if (next.connection === 'open') {
        attempts = 0;
        send({ type: 'status', state: 'linked', me: clip(sock.user && sock.user.id, 64) });
        void emitSession(CRED_DIR, true);
      }
      if (next.connection === 'close') {
        const code = next.lastDisconnect && next.lastDisconnect.error
          && next.lastDisconnect.error.output && next.lastDisconnect.error.output.statusCode;
        if (code === baileys.DisconnectReason.loggedOut) {
          send({ type: 'status', state: 'logged_out' });
          process.exit(0);
        }
        if (quitting) process.exit(0);
        // Reconnect with bounded attempts; the parent surfaces state honestly.
        if (attempts <= 8) setTimeout(() => connectOnce(), Math.min(attempts * 3000, 15000));
        else send({ type: 'status', state: 'offline', me: null });
      }
    });
    sock.ev.on('messages.upsert', async ({ messages }) => {
      for (const message of messages) {
        try {
          const key = message.key || {};
          if (key.fromMe) continue; // own outgoing traffic: ignored entirely
          const chat = key.remoteJid || '';
          if (!chat || chat === 'status@broadcast' || chat.endsWith('@g.us')) continue;
          const text = textOf(message);
          if (!text || !text.trim()) continue; // media-only etc.: nothing readable
          const stamp = message.messageTimestamp;
          const seconds = typeof stamp === 'number' ? stamp : Number(stamp && stamp.toNumber ? stamp.toNumber() : 0);
          const ts = Number.isFinite(seconds) && seconds > 0
            ? new Date(seconds * 1000).toISOString()
            : new Date().toISOString();
          const id = 'wa:' + clip(chat, 40) + ':' + clip(key.id || '', 48);
          send({
            type: 'message',
            id,
            chat: clip(chat, 60),
            name: clip(message.pushName || '', 60),
            ts,
            text: clip(text, 800),
          });
        } catch { /* one bad message never kills the watcher */ }
      }
    });
  };

  send({ type: 'status', state: hasRestore ? 'connecting-restore' : 'connecting' });
  connectOnce();
}

main().catch(err => send({ type: 'error', note: 'bridge failed: ' + clip(err && err.message, 160) }));