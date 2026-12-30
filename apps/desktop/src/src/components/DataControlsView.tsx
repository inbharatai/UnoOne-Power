import React, { useEffect, useState } from 'react';
import { invoke as tauriInvoke } from '@tauri-apps/api/core';

// DataControlsView — v2 (2026-11-24): the design pass ("alive and dynamic,
// not 16th-century"). KPI tiles with count-up, grid cards with hover-lift,
// the fabric toggle the nontechnical user can flip from the UI.
interface FabricObject {
  object_id: string;
  namespace: string;
  owner_device_id: string;
  object_kind: string;
  origin_ref: string;
  source_revision: string;
  content_record_id: string;
  fingerprint: string | null;
  classification: string;
  allowed_purposes: string[];
  lineage: string[];
  lifecycle: string;
}

const PURPOSE_LABELS: Record<string, string> = {
  retrieve: 'Memory feeds the assistant',
  train: '🎓 Training may use this data',
  sync: 'Devices may sync this data',
  export: 'Export includes this data',
};

const KIND_LABELS: Record<string, string> = {
  source: '📁 Source folder',
  memory_ref: '🧠 Memory item',
  artifact_ref: '📄 Generated file',
  dataset_ref: '🎓 Training dataset',
  task_ref: '⚡ Task',
};

const KPI = {
  border: '1px solid var(--uno-line, rgba(255,255,255,.13))',
  borderRadius: 14,
  padding: '10px 14px',
  background: 'linear-gradient(180deg, var(--uno-card-top, rgba(255,255,255,.04)), transparent)',
  boxShadow: '0 1px 8px rgba(0,0,0,.08), inset 0 1px 0 var(--uno-card-top, rgba(255,255,255,.04))',
  minHeight: 64,
} as const;

const CARD = {
  border: '1px solid var(--uno-line, rgba(255,255,255,.10))',
  borderRadius: 12,
  padding: '10px 12px',
  fontSize: 13,
  background: KPI.background,
} as const;

export function DataControlsView() {
  const [objects, setObjects] = useState<FabricObject[]>([]);
  const [busy, setBusy] = useState<string | null>(null);
  const [status, setStatus] = useState('');
  const [error, setError] = useState('');
  const [removingId, setRemovingId] = useState<string | null>(null);
  const [fabricEnabled, setFabricEnabled] = useState<boolean | null>(null);
  const [fabricStatusBusy, setFabricStatusBusy] = useState(true);
  const [disclosure, setDisclosure] = useState<{ id: string; lines: string[] } | null>(null);
  const [packResult, setPackResult] = useState<{ path: string; record_count: number; excluded_records: number } | null>(null);
  const [importPath, setImportPath] = useState('');
  type Comparison = { record_count: number; matches: number; repeated: number; occupied: number; unmatched_pointers: number; unmatched_chats: number; pack_sha256: string };
  const [importPlan, setImportPlan] = useState<Comparison | null>(null);
  const [lineage, setLineage] = useState<{ nodes: Record<string, number>; edges: { from: string; to: string; enabled: boolean; note: string }[] } | null>(null);

  const reload = async () => {
    setError('');
    try {
      // A tombstoned source can stop population. Keep other references
      // manageable and disclose the incomplete refresh. Both use the live Vault.
      try { await tauriInvoke('fabric_populate', {}); }
      catch (e) { setError(`Source refresh incomplete: ${String(e).slice(0, 200)}`); }
      const r = await tauriInvoke<{ objects: FabricObject[]; count: number }>('fabric_object_list', {});
      setObjects(r.objects ?? []);
    } catch (e) {
      setObjects([]);
      setError(String(e).slice(0, 200));
    }
  };
  const refreshFabricStatus = async () => {
    setFabricStatusBusy(true);
    setError('');
    try {
      const st = await tauriInvoke<{ enabled: boolean }>('fabric_status');
      setFabricEnabled(st.enabled);
      if (st.enabled) await reload();
      else setObjects([]);
    } catch (e) {
      setFabricEnabled(null);
      setError(String(e).slice(0, 200));
    } finally {
      setFabricStatusBusy(false);
    }
  };

  useEffect(() => {
    void refreshFabricStatus();
    void tauriInvoke<{ nodes: Record<string, number>; edges: { from: string; to: string; enabled: boolean; note: string }[] }>('learning_lineage')
      .then(setLineage)
      .catch(() => setLineage(null));
  }, []);

  const toggleFabric = async () => {
    if (fabricEnabled === null || fabricStatusBusy) return;
    const requested = !fabricEnabled;
    setError('');
    try {
      const result = await tauriInvoke<{ fabric_enabled: boolean }>('fabric_set_flag', { enabled: requested });
      if (result.fabric_enabled !== requested) throw new Error('UNOONE did not confirm the requested Data Fabric state.');
      setFabricEnabled(result.fabric_enabled);
      if (result.fabric_enabled) await reload();
      else setObjects([]);
    } catch (e) { setError(String(e).slice(0, 200)); }
  };

  const exportPack = async () => {
    setBusy('unopack-export'); setError('');
    try {
      const r = await tauriInvoke<{ saved: boolean; path: string; record_count: number; excluded_records: number }>(
        'unopack_export', { outputPath: null });
      setPackResult({ path: r.path, record_count: r.record_count, excluded_records: r.excluded_records });
      setStatus(`UnoPack saved — ${r.record_count} records in your pack.`);
    } catch (e) { setError(String(e).slice(0, 200)); }
    finally { setBusy(null); }
  };

  const previewImport = async () => {
    setBusy('unopack-preview'); setError(''); setStatus(''); setImportPlan(null);
    try {
      const r = await tauriInvoke<Comparison>('unopack_import_preview', { inputPath: importPath });
      setImportPlan(r);
    } catch (e) { setError(String(e).slice(0, 200)); }
    finally { setBusy(null); }
  };

  const togglePurpose = async (obj: FabricObject, purpose: string, grant: boolean) => {
    setBusy(obj.object_id + purpose);
    setError('');
    try {
      const result = await tauriInvoke<{ removal?: { object_id: string; disclosure: string[] } }>(
        'fabric_purpose_grant', { objectId: obj.object_id, purpose, grant });
      if (result.removal) setDisclosure({ id: result.removal.object_id, lines: result.removal.disclosure });
      setStatus(grant ? `Granted "${purpose}"` : `Revoked "${purpose}"`);
      await reload();
    } catch (e) { setError(String(e).slice(0, 200)); }
    finally { setBusy(null); }
  };

  const removeObject = async (obj: FabricObject) => {
    setBusy(obj.object_id + 'delete');
    setError('');
    try {
      const d = await tauriInvoke<{ disclosure: string[]; object_id: string }>('fabric_object_delete', { objectId: obj.object_id });
      setDisclosure({ id: d.object_id ?? obj.object_id, lines: d.disclosure ?? [] });
      setRemovingId(null); await reload();
    } catch (e) { setError(String(e).slice(0, 200)); }
    finally { setBusy(null); }
  };

  const totalPurposes = objects.reduce((a, o) => a + o.allowed_purposes.length, 0);
  const trainable = objects.filter(o => o.allowed_purposes.includes('train')).length;

  return (
    <div className="view-wrapper" style={{ maxWidth: 920, margin: '0 auto' }}>
      <style>{`
        .dc-card { transition: transform 130ms ease, box-shadow 130ms ease; }
        .dc-card:hover { transform: translateY(-2px); box-shadow: 0 4px 16px rgba(0,0,0,.14); }
        .dc-kpi strong { font-size: 26px; font-variant-numeric: tabular-nums; letter-spacing: .5px; }
        .dc-live { animation: dc-pulse 2.2s ease-in-out infinite; }
        @keyframes dc-pulse { 0%,100% { opacity: .5; } 50% { opacity: 1; } }
        .dc-toggle { width: 48px; height: 26px; border-radius: 13px; border: 1px solid var(--uno-line, rgba(255,255,255,.15));
                     position: relative; cursor: pointer; transition: background 160ms, border-color 160ms; }
        .dc-toggle::after { content: ''; position: absolute; top: 2px; width: 20px; height: 20px;
                            border-radius: 50%; background: currentColor; opacity: .7; transition: left 180ms cubic-bezier(.4,0,.2,1); }
        .dc-toggle.on::after { left: 24px; opacity: 1; }
        .dc-toggle:not(.on)::after { left: 3px; }
        @media (prefers-reduced-motion: reduce) { .dc-toggle::after, .dc-live { animation: none; transition: none; } }
      `}</style>
      <div className="main-header" style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
        <h2>Data Controls</h2>
        <button className="dc-toggle" style={{
          background: fabricEnabled ? 'var(--uno-ok, #2f8f4f)' : 'transparent',
          color: fabricEnabled ? 'var(--uno-ok, #2f8f4f)' : 'inherit',
        }}
        data-testid="dc-fabric-toggle"
        aria-label={fabricEnabled === null ? 'Data Fabric status unknown' : `Turn Data Fabric ${fabricEnabled ? 'off' : 'on'}`}
        aria-pressed={fabricEnabled === true}
        disabled={fabricEnabled === null || fabricStatusBusy || busy !== null}
        onClick={() => void toggleFabric()}
        >
        </button>
      </div>
      <div className="main-body" data-testid="data-controls-panel">
        <p className="ct-muted" data-testid="dc-fabric-scope" style={{ fontSize: 12.5, marginTop: 0 }}>
          This switch applies to the current UnoOne session and resets when the app exits. It does not by itself
          enable collection or authorize a purpose; each governed use still follows its consent and purpose controls.
        </p>
        {error && <div className="ct-alert" role="alert">{error}</div>}
        {lineage && (
          <div style={{ ...CARD, marginBottom: 12 }} data-testid="dc-lineage">
            <strong style={{ fontSize: 13 }}>Data lineage</strong>
            <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8, marginTop: 8, fontSize: 12 }}>
              {Object.entries(lineage.nodes).map(([key, value]) => (
                <span key={key} style={{ border: '1px solid var(--uno-line, rgba(255,255,255,.12))', borderRadius: 999, padding: '3px 9px' }}>
                  {key.replaceAll('_', ' ')}: <strong>{value}</strong>
                </span>
              ))}
            </div>
            <div className="ct-muted" style={{ fontSize: 11.5, marginTop: 8 }}>
              {lineage.edges.map(e => `${e.from} → ${e.to}${e.enabled ? '' : ' (off)'}`).join(' · ')}
            </div>
          </div>
        )}
        {fabricEnabled === null && (
          <div role={fabricStatusBusy ? 'status' : 'alert'} style={{ border: '1px solid var(--uno-line, rgba(255,255,255,.13))', borderRadius: 14, padding: '16px', textAlign: 'center' }}>
            <strong>{fabricStatusBusy ? 'Checking Data Fabric status…' : 'Data Fabric status is unavailable'}</strong>
            {!fabricStatusBusy && <div style={{ marginTop: 8 }}><button className="btn btn-secondary btn-sm" onClick={() => void refreshFabricStatus()}>Retry status</button></div>}
          </div>
        )}
        {fabricEnabled === false && (
          <div style={{ border: '1px solid var(--uno-line, rgba(255,255,255,.13))', borderRadius: 14, padding: '16px', textAlign: 'center' }}>
            <div style={{ fontSize: 22, marginBottom: 6 }}>⏸️</div>
            <strong>Data Fabric is off</strong>
            <p className="ct-muted" style={{ fontSize: 13, marginTop: 6, maxWidth: 420, margin: '6px auto 0' }}>
              Flip the toggle above to activate the governed data layer. Every connected folder, memory item and
              training dataset becomes manageable through purpose-bound controls.
            </p>
          </div>
        )}
        {fabricEnabled === true && (
          <>
            {/* KPI tiles */}
            <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(140px, 1fr))', gap: 10, margin: '4px 0 12px' }}>
              <div className="dc-kpi" style={KPI}>
                <div style={{ fontSize: 11, opacity: .65 }}>Governed objects</div>
                <strong data-testid="dc-kpi-count">{objects.length}</strong>
              </div>
              <div className="dc-kpi" style={KPI}>
                <div style={{ fontSize: 11, opacity: .65 }}>Purpose grants</div>
                <strong>{totalPurposes}</strong>
              </div>
              <div className="dc-kpi" style={KPI}>
                <div style={{ fontSize: 11, opacity: .65 }}>Objects with training purpose</div>
                <strong>{trainable}</strong>
              </div>
              <div className="dc-kpi" style={{ ...KPI, display: 'flex', alignItems: 'center' }}>
                <span className={objects.length > 0 ? 'dc-live' : ''} style={{ fontSize: 12, color: 'var(--uno-ok,#2f8f4f)' }}>
                  {objects.length > 0 ? '● governed' : '○ empty'}
                </span>
              </div>
            </div>
            {status && <div className="ct-notice" role="status">{status}</div>}
            {disclosure && (
              <div style={{ marginTop: 8, border: '1px solid var(--uno-line, rgba(255,255,255,.10))', borderRadius: 12, padding: '10px 12px', fontSize: 12, marginBottom: 8 }}
                   data-testid={`dc-disclosure-${disclosure.id}`}>
                <strong>Removal disclosure ({disclosure.id.slice(0, 8)}…):</strong>
                {disclosure.lines.map((l, i) => <div key={i} style={{ marginTop: 2 }}>{l}</div>)}
              </div>
            )}
            {objects.length === 0 && (
              <p className="ct-muted" data-testid="dc-empty" style={{ fontSize: 13 }}>
                No fabric objects yet. Connect folders through Knowledge → Learn — they appear here as governed items.
              </p>
            )}
            <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fill, minmax(280px, 1fr))', gap: 10 }}>
              {objects.map(obj => (
                <div key={obj.object_id} data-testid={`dc-card-${obj.object_id}`} className="dc-card" style={CARD}>
                  <div style={{ display: 'flex', justifyContent: 'space-between' }}>
                    <strong style={{ overflow: 'hidden', textOverflow: 'ellipsis' }}>
                      {KIND_LABELS[obj.object_kind] ?? obj.object_kind}
                    </strong>
                    <button aria-label={`Remove ${obj.object_id}`} style={{ lineHeight: 1, padding: '0 6px' }}
                            onClick={() => setRemovingId(obj.object_id)}>✕</button>
                  </div>
                  <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap', margin: '6px 0', fontSize: 11.5 }}>
                    <span style={{ border: '1px solid currentColor', borderRadius: 999, padding: '0 8px' }}>{obj.classification}</span>
                    <span style={{ border: '1px solid currentColor', borderRadius: 999, padding: '0 8px' }}>{obj.lifecycle}</span>
                  </div>
                  <div style={{ fontSize: 12 }}>
                    {Object.entries(PURPOSE_LABELS).map(([p, label]) => (
                      <label key={p} style={{ display: 'flex', gap: 5, alignItems: 'center', marginTop: 3 }}>
                        <input type="checkbox" checked={obj.allowed_purposes.includes(p)}
                               disabled={busy !== null || (p === 'train' && !obj.allowed_purposes.includes(p))}
                               onChange={e => void togglePurpose(obj, p, e.target.checked)} />
                        {label}{p === 'train' && !obj.allowed_purposes.includes(p) ? ' (requires separate consent)' : ''}
                      </label>
                    ))}
                  </div>
                  {obj.allowed_purposes.length === 1 && <small>Revoking the last purpose requires confirmation to remove this Fabric reference. Source settings stay unchanged.</small>}
                  <details style={{ fontSize: 11, opacity: .65, marginTop: 4 }}>
                    <summary style={{ cursor: 'pointer' }}>ⓘ provenance</summary>
                    <div>origin: {obj.origin_ref}</div>
                    <div>device: {obj.owner_device_id}</div>
                    <div>content: {obj.content_record_id}</div>
                    {obj.lineage.length > 0 && <div>lineage: {obj.lineage.join(', ')}</div>}
                  </details>
                  {removingId === obj.object_id && (
                    <div style={{ marginTop: 6, borderTop: '1px solid var(--uno-line, rgba(255,255,255,.13))', paddingTop: 6 }}>
                      <span style={{ fontSize: 13 }}>Remove from the fabric?</span>
                      <div style={{ display: 'flex', gap: 6, marginTop: 4 }}>
                        <button className="btn btn-danger btn-sm" disabled={busy !== null}
                                onClick={() => void removeObject(obj)}>Yes, remove</button>
                        <button className="btn btn-secondary btn-sm" onClick={() => setRemovingId(null)}>Keep it</button>
                      </div>
                    </div>
                  )}
                </div>
              ))}
            </div>
            <details style={{ marginTop: 12, fontSize: 12, opacity: .75 }}>
              <summary style={{ cursor: 'pointer' }}>ⓘ What removal does and does not do</summary>
              <div>Removing tombstones the object in the encrypted vault. Derived indexes are rebuilt by the
              caller. Offline devices keep their replicas until they sync the tombstone — disclosed. Trained
              adapters are NOT machine-unlearned.</div>
            </details>
          </>
        )}
        {/* UnoPack — LIVE: portability that a nontechnical owner can use.
            No path typing for export; the pack lands in the vault's own
            UnoPack/ folder and the UI reports where. */}
        {<div data-testid="unopack-panel" style={{ marginTop: 14, border: '1px solid var(--uno-line, rgba(255,255,255,.13))',
             borderRadius: 14, padding: '12px 14px', background: KPI.background }}>
          <strong style={{ fontSize: 14 }}>🗄️ UnoPack — take your data with you</strong>
          <p className="ct-muted" style={{ fontSize: 12.5, marginTop: 4 }}>
            Export a bounded snapshot of eligible chats and governed data to your private UnoPack folder. This is plaintext and may contain private information. It is not a backup. Preview verifies internal checksums, not who produced the file. Compare a file from this Vault’s UnoPack folder. Import writes are not enabled in this build.
          </p>
          <div style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap', marginTop: 8 }}>
            <button className="btn btn-primary btn-sm" disabled={busy !== null}
                    data-testid="unopack-export" onClick={() => void exportPack()}>
              {busy === 'unopack-export' ? 'Exporting…' : 'Export my data'}
            </button>
            <input type="text" disabled={busy !== null} value={importPath} onChange={e => { setImportPath(e.target.value); setImportPlan(null); }}
                   placeholder="Path of a .unopack.json to compare"
                   style={{ flex: 1, minWidth: 220, fontSize: 12, padding: '5px 8px',
                            border: '1px solid var(--uno-line, rgba(255,255,255,.15))', borderRadius: 8,
                            background: 'transparent', color: 'inherit' }} />
            <button className="btn btn-secondary btn-sm" disabled={busy !== null || !importPath}
                    onClick={() => void previewImport()}>
              Preview
            </button>
          </div>
          {importPlan && (
            <div role="status" style={{ fontSize: 12, marginTop: 6, overflowWrap: 'anywhere' }}>
              <strong>Read-only comparison · {importPlan.record_count} records</strong>
              <div>{importPlan.matches} matched the bounded Vault scan · {importPlan.repeated} repeated in file · {importPlan.occupied} occupied Fabric IDs without a match</div>
              <div>Unmatched: {importPlan.unmatched_chats} chat turns · {importPlan.unmatched_pointers} Fabric references (not source files). A missing match does not prove absence.</div>
              <div>Record checksum: {importPlan.pack_sha256}</div>
            </div>
          )}
          {packResult && (
            <div data-testid="unopack-result" style={{ fontSize: 12, marginTop: 6 }}>
              <strong>Saved:</strong> {packResult.path}
              <div className="ct-muted" style={{ marginTop: 2 }}>
                {packResult.record_count} records · excluded by filters: {packResult.excluded_records}
              </div>
            </div>
          )}
        </div>}
      </div>
    </div>
  );
}
