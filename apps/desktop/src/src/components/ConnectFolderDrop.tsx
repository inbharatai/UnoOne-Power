import { localTrainingUi } from '../lib/experimental';
import React, { useState } from 'react';
import { invoke as tauriInvoke } from '@tauri-apps/api/core';
import { learningApi, learningFolderSourceId, sameLearningFolderRoot, TRAINING_CONSENT_SENTENCE } from '../lib/learning';

// ConnectFolderDrop — owner directive 2026-11-23 ("butter"): ONE slot where
// a folder dragged from the Desktop becomes a connected source. One card,
// one decision; no forms to understand. The optional training toggle states
// its exact consent sentence inline — nothing trains unless the owner taps
// Allow with that sentence shown, and the same sentence is what the vault
// stores.
//
// Drag-and-drop needs a native folder NAME, which a WebView only receives
// if the drag carries one. The slot therefore offers two butter paths:
//   1) drop the folder on the card (works when the OS carries the path), or
//   2) paste/type the folder path and press Connect (always works).
// Both arrive at the exact same source-registration outcome. Registration
// does not scan/index folder contents; content enters Knowledge explicitly
// through Distiller or staged material.

const TRAINING_SOURCE_CONSENT = TRAINING_CONSENT_SENTENCE;

// The vault commands are invoked directly here (camelCase keys, exactly the
// wire contract the sources form uses) so the slot cannot drift from the
// source registry's own semantics.
const connectSource = (sourceId: string, label: string, root: string, workspace: string, includeInRetrieval: boolean) =>
  tauriInvoke<unknown>('learning_source_upsert', {
    sourceId, label, root, workspace, includeInRetrieval,
  });
const authorizeTraining = (sourceId: string, sentence: string) =>
  tauriInvoke<unknown>('learning_source_authorize_training', {
    sourceId, authorize: true, consentSentence: sentence,
  });

export function ConnectFolderDrop({ onConnected }: { onConnected?: () => void }) {
  const [path, setPath] = useState('');
  const [hover, setHover] = useState(false);
  const [busy, setBusy] = useState(false);
  const [allowTraining, setAllowTraining] = useState(false);
  const [status, setStatus] = useState('');
  const [error, setError] = useState('');

  const connect = async () => {
    const folder = path.trim().replace(/^["']|["']$/g, '');
    if (!folder) { setError('Drag a folder here, or paste its path.'); return; }
    setBusy(true); setError(''); setStatus('');
    let sourceConnected = false;
    let label = folder;
    try {
      const registered = await learningApi.list();
      const prior = registered.sources.find(source => sameLearningFolderRoot(source.root, folder));
      const slug = prior?.source_id ?? learningFolderSourceId(folder);
      label = (folder.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || folder).slice(0, 120);
      await connectSource(slug, label, folder, prior?.workspace ?? 'personal', prior?.include_in_retrieval ?? true);
      sourceConnected = true;
      if (localTrainingUi && allowTraining) {
        await authorizeTraining(slug, TRAINING_SOURCE_CONSENT);
      }
      setStatus(`Connected "${label}" as a source${allowTraining ? ' and allowed it for training dataset preparation' : ''}. Folder contents were not imported, and no training run started.`);
      setPath('');
      setAllowTraining(false);
      onConnected?.();
    } catch (e) {
      if (sourceConnected) {
        setStatus(`Connected "${label}" as a source, but the follow-up training permission was not saved. No training run started.`);
        onConnected?.();
      }
      setError(String(e instanceof Error ? e.message : e).slice(0, 240));
    } finally {
      setBusy(false);
    }
  };

  const onDrop = async (e: React.DragEvent) => {
    e.preventDefault();
    setHover(false);
    const files = (e.dataTransfer?.files ?? []) as ArrayLike<File>;
    if (files && files.length > 0) {
      const f = files[0] as File & { path?: string };
      if (f.path) { setPath(f.path); return; }
    }
    // Without a native path the drop still fills the card honestly:
    setError('The system did not carry a folder path — paste the path below and press Connect.');
  };

  return (
    <div
      data-testid="connect-folder-slot"
      onDragOver={e => { e.preventDefault(); setHover(true); }}
      onDragLeave={() => setHover(false)}
      onDrop={onDrop}
      style={{
        border: `2px dashed ${hover ? 'var(--uno-accent, #4f8fd9)' : 'var(--uno-line, #8886)'}`,
        borderRadius: 10, padding: '14px 16px', marginBottom: 12,
        background: hover ? 'var(--uno-accent-wash, rgba(79,143,217,0.08))' : 'transparent',
        transition: 'background 120ms, border-color 120ms',
      }}
    >
      <div style={{ fontWeight: 600, marginBottom: 4 }}>Connect a folder</div>
      <div style={{ opacity: 0.75, fontSize: 13, marginBottom: 8 }}>
        Drop a folder or paste its path to register it as a source. This does not read or index the folder. Use Distiller or explicit staging to add selected content; approved patterns and procedures can then be retrieved for eligible task runs. Training requires separate source permission and a consented run.
      </div>
      <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap', alignItems: 'center' }}>
        <input
          id="connect-folder-path-input"
          data-testid="connect-folder-path"
          aria-label="Folder path to connect"
          value={path}
          onChange={e => setPath(e.target.value)}
          placeholder="C:\\path\\to\\folder"
          className="kn-input"
          style={{ flex: '1 1 260px', minWidth: 200 }}
        />
        <button className="btn btn-secondary btn-sm" data-testid="connect-folder-button" aria-label="Connect the folder" onClick={connect} disabled={busy}>
          {busy ? 'Connecting…' : 'Connect'}
        </button>
      </div>
      {localTrainingUi && <label className="ct-check" style={{ marginTop: 8, fontSize: 13 }}>
        <input type="checkbox" checked={allowTraining} onChange={e => setAllowTraining(e.target.checked)} />
        Allow this source in training dataset preparation
      </label>}
      {localTrainingUi && allowTraining && (
        <div style={{ fontSize: 12, opacity: 0.8, marginTop: 4 }}>
          This saves the source permission below. It does not build a dataset or start training. Consent text: “{TRAINING_SOURCE_CONSENT}”
        </div>
      )}
      {status && <div data-testid="connect-folder-status" style={{ color: 'var(--uno-ok, #2f8f4f)', fontSize: 13, marginTop: 6 }}>{status}</div>}
      {error && <div data-testid="connect-folder-error" style={{ color: 'var(--uno-danger, #c25542)', fontSize: 13, marginTop: 6 }}>{error}</div>}
    </div>
  );
}
