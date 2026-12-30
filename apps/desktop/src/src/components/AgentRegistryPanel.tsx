import { useState, useEffect, useCallback } from 'react';
import { tauriApi } from '../lib/tauri';
import type { AgentRegistryEntry } from '../lib/tauri';

// Agent registry panel (Factory Phase-1, 2026-11-12): the owner-visible
// surface for the vault-bound named-agent registry. Lists saved agents
// (with authored-by provenance and usage counters), saves a new agent
// through the SAME backend validation the model-side lane uses
// (agent_registry_save refuses unknown tool ids and duplicate names), and
// tombstones entries on remove. Lazy: the registry reads fire only when the
// owner opens this section, keeping a plain Settings visit light.
const TOOL_CHOICES = [
  'fs.read', 'fs.write', 'fs.list', 'fs.mkdir', 'fs.copy',
  'workspace.search', 'workspace.patch', 'doc.create',
  'browser.act', 'computer.act', 'web.preview',
];

export function AgentRegistryPanel() {
  const [entries, setEntries] = useState<AgentRegistryEntry[] | null>(null);
  const [error, setError] = useState('');
  const [msg, setMsg] = useState('');
  const [busy, setBusy] = useState(false);
  const [formOpen, setFormOpen] = useState(false);
  const [removeTarget, setRemoveTarget] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<string | null>(null);
  const [sectionOpen, setSectionOpen] = useState(false);

  // Save form (validated by the backend — the UI never re-implements rules)
  const [name, setName] = useState('');
  const [description, setDescription] = useState('');
  const [instructions, setInstructions] = useState('');
  const [tools, setTools] = useState<string[]>(['fs.read', 'fs.write']);
  const [useVerify, setUseVerify] = useState(false);
  const [verifyPath, setVerifyPath] = useState('');
  const [verifyContains, setVerifyContains] = useState('');

  const load = useCallback(async () => {
    setError('');
    try {
      const list = await tauriApi.agentRegistryList();
      setEntries(Array.isArray(list) ? list : []);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setEntries(null);
    }
  }, []);

  useEffect(() => { if (sectionOpen) void load(); }, [sectionOpen, load]);

  const resetForm = () => {
    setName(''); setDescription(''); setInstructions('');
    setTools(['fs.read', 'fs.write']); setUseVerify(false);
    setVerifyPath(''); setVerifyContains('');
  };

  const save = async () => {
    setBusy(true); setError(''); setMsg('');
    try {
      await tauriApi.agentRegistrySave({
        name,
        description: description.trim() || null,
        instructions,
        tools,
        verify: useVerify ? { path: verifyPath, contains: verifyContains.split('\n').map(s => s.trim()).filter(Boolean) } : null,
        created_by: 'user',
        origin: null,
      });
      setMsg(`Saved "${name.trim()}" — the registry never overwrites a named agent.`);
      resetForm(); setFormOpen(false);
      await load();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const remove = async (target: string) => {
    setBusy(true); setError(''); setMsg(''); setRemoveTarget(null);
    try {
      const ok = await tauriApi.agentRegistryRemove(target);
      // Tombstoned entries stay in the vault for audit; the list drops them.
      setMsg(ok ? 'Removed (kept as a tombstone for audit).' : 'Not found — nothing removed.');
      await load();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const toggleTool = (t: string) =>
    setTools(prev => (prev.includes(t) ? prev.filter(x => x !== t) : [...prev, t]));

  return (
    <div className="settings-section" data-testid="agent-registry-panel">
      <div className="settings-section-header">
        <details
          onToggle={e => setSectionOpen((e.target as HTMLDetailsElement).open)}
        >
          <summary style={{ cursor: 'pointer', fontWeight: 600, padding: '10px 0' }}>
            Agent registry
          </summary>
          <div className="settings-section-body">
        <div className="settings-row-desc" style={{ marginBottom: 10 }}>
          Named sub-agents the model can spawn with agent.spawn's
          {' '}<strong>preset</strong> argument. Saved agents are vault-bound, encrypted,
          and validated against the audited tool set at save time — the registry
          never overwrites a named agent.
        </div>
        {error && (
          <div style={{ padding: '8px 12px', marginBottom: 10, background: 'var(--error-bg, #3a1c1c)', color: 'var(--error-text, #ff9e9e)', border: '1px solid var(--border)', borderRadius: 'var(--radius-md)', fontSize: '13px' }}>
            {error}
          </div>
        )}
        {msg && (
          <div style={{ padding: '8px 12px', marginBottom: 10, border: '1px solid var(--border)', borderRadius: 'var(--radius-md)', fontSize: '13px' }}>
            {msg}
          </div>
        )}
        {entries === null ? (
          <div className="settings-row-desc">Loading registry…</div>
        ) : entries.length === 0 ? (
          <div className="settings-row-desc">No saved agents yet.</div>
        ) : (
          <div style={{ marginBottom: 10 }}>
            {entries.map(e => (
              <div
                key={e.id}
                style={{ border: '1px solid var(--border)', borderRadius: 'var(--radius-md)', padding: '10px 12px', marginBottom: 8 }}
                data-testid={`registry-entry-${e.name}`}
              >
                <div style={{ display: 'flex', alignItems: 'baseline', gap: 10, flexWrap: 'wrap' }}>
                  <strong style={{ fontSize: 14 }}>{e.name}</strong>
                  <span className="settings-row-desc" style={{ fontSize: 12 }}>
                    {e.created_by === 'agent' ? 'saved by agent' : 'saved by you'}
                  </span>
                  <span className="settings-row-desc" style={{ fontSize: 12 }}>
                    spawns {e.spawn_attempts} · verified pass {e.verify_passes} · fail {e.verify_failures}
                  </span>
                  <span style={{ flex: 1 }} />
                  <button style={{ fontSize: 12 }} onClick={() => setExpanded(expanded === e.id ? null : e.id)}>
                    {expanded === e.id ? 'Hide details' : 'Details'}
                  </button>
                  {removeTarget === e.id ? (
                    <>
                      <button style={{ fontSize: 12 }} disabled={busy} onClick={() => void remove(e.name)}>Confirm remove</button>
                      <button style={{ fontSize: 12 }} onClick={() => setRemoveTarget(null)}>Cancel</button>
                    </>
                  ) : (
                    <button style={{ fontSize: 12 }} onClick={() => setRemoveTarget(e.id)}>Remove</button>
                  )}
                </div>
                {e.description && <div className="settings-row-desc" style={{ marginTop: 4 }}>{e.description}</div>}
                <div className="settings-row-desc" style={{ fontSize: 12, marginTop: 4 }}>Tools: {e.tools.join(' · ') || '(none)'}</div>
                {e.verify && (
                  <div className="settings-row-desc" style={{ fontSize: 12 }}>
                    Verify: reads {e.verify.path} and requires {e.verify.contains.length} line(s) on disk
                  </div>
                )}
                {expanded === e.id && (
                  <div style={{ marginTop: 8, fontSize: 12.5 }}>
                    <div className="settings-row-label" style={{ marginBottom: 2 }}>Instructions</div>
                    <pre style={{ whiteSpace: 'pre-wrap', margin: 0, fontFamily: 'inherit' }}>{e.instructions}</pre>
                    <div className="settings-row-desc" style={{ marginTop: 6 }}>Saved {e.saved_at} · id {e.id}</div>
                    {e.origin && <div className="settings-row-desc">Origin: {e.origin}</div>}
                  </div>
                )}
              </div>
            ))}
          </div>
        )}
        {formOpen ? (
          <div style={{ border: '1px solid var(--border)', borderRadius: 'var(--radius-md)', padding: '12px', display: 'grid', gap: 10 }}>
            <label style={{ display: 'grid', gap: 2 }}>
              <span className="settings-row-label">Name</span>
              <input value={name} onChange={e => setName(e.target.value)} maxLength={64} placeholder="e.g. report-writer" data-testid="registry-form-name" />
            </label>
            <label style={{ display: 'grid', gap: 2 }}>
              <span className="settings-row-label">Description</span>
              <input value={description} onChange={e => setDescription(e.target.value)} maxLength={300} placeholder="One line — what this agent is for" />
            </label>
            <label style={{ display: 'grid', gap: 2 }}>
              <span className="settings-row-label">Instructions</span>
              <textarea value={instructions} onChange={e => setInstructions(e.target.value)} rows={3} placeholder="Directives appended to the sub-agent's briefing" data-testid="registry-form-instructions" />
            </label>
            <div>
              <span className="settings-row-label">Tools</span>
              <div className="settings-row-desc" style={{ margin: '2px 0 6px' }}>
                Only audited tool ids are savable; unknown ids are refused by the backend.
              </div>
              <div style={{ display: 'flex', flexWrap: 'wrap', gap: 6 }}>
                {TOOL_CHOICES.map(t => (
                  <button
                    key={t}
                    style={{ fontSize: 12, opacity: tools.includes(t) ? 1 : 0.55, fontWeight: tools.includes(t) ? 600 : 400 }}
                    onClick={() => toggleTool(t)}
                    data-testid={`registry-tool-${t}`}
                  >
                    {t}
                  </button>
                ))}
              </div>
            </div>
            <label style={{ display: 'flex', gap: 8, alignItems: 'center' }}>
              <input type="checkbox" checked={useVerify} onChange={e => setUseVerify(e.target.checked)} data-testid="registry-form-verify-toggle" />
              <span className="settings-row-label" style={{ margin: 0 }}>Require a verified completion check</span>
            </label>
            {useVerify && (
              <div style={{ display: 'grid', gap: 8, paddingLeft: 22 }}>
                <label style={{ display: 'grid', gap: 2 }}>
                  <span className="settings-row-label">File path (relative to the granted workspace folder)</span>
                  <input value={verifyPath} onChange={e => setVerifyPath(e.target.value)} placeholder="e.g. bench-out/report.md" data-testid="registry-form-verify-path" />
                </label>
                <label style={{ display: 'grid', gap: 2 }}>
                  <span className="settings-row-label">Required lines (one per line)</span>
                  <textarea value={verifyContains} onChange={e => setVerifyContains(e.target.value)} rows={2} data-testid="registry-form-verify-contains" />
                </label>
              </div>
            )}
            <div style={{ display: 'flex', gap: 8 }}>
              <button disabled={busy} onClick={() => void save()} data-testid="registry-form-save">Save agent</button>
              <button onClick={() => { setFormOpen(false); resetForm(); }}>Cancel</button>
            </div>
          </div>
        ) : (
          <button onClick={() => setFormOpen(true)} data-testid="registry-form-open">Save a new agent</button>
        )}
          </div>
        </details>
      </div>
    </div>
  );
}
