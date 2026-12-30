import { useState } from 'react';
import type { LearningSkill } from '../lib/learning';
import { exportProcedure, parseProcedure, SKILL_FORMAT, type ProcedureText } from '../lib/skillExchange';

export function SkillImport({ busy, skills, save }: {
  busy: boolean;
  skills: LearningSkill[] | null;
  save: (draft: ProcedureText) => Promise<boolean>;
}) {
  const [raw, setRaw] = useState('');
  const [preview, setPreview] = useState<ProcedureText | null>(null);
  const [error, setError] = useState('');
  const reset = (text: string) => { setRaw(text); setPreview(null); setError(''); };
  const duplicate = preview && skills?.some(item => item.title.trim() === preview.title && item.steps.trim() === preview.steps);
  return <details className="kn-skill-review" data-kn="skill-import">
    <summary>Import a procedure · paste JSON</summary>
    <p>Paste one plain-text procedure. No files, links, scripts or approvals. Nothing is saved until you review it.</p>
    <code>{JSON.stringify({ format: SKILL_FORMAT, title: 'Weekly recap', steps: 'List completed tasks.' })}</code>
    <textarea className="kn-input" aria-label="Procedure JSON" spellCheck={false} rows={4} data-kn="skill-import-input"
      value={raw} disabled={busy} onChange={e => {
        const text = e.target.value;
        if (text.length > 65536) { reset(''); setError('Paste one small procedure (64 KiB JSON maximum).'); }
        else reset(text);
      }} />
    <div className="ct-row">
      <button className="btn btn-secondary" data-kn="skill-import-preview" disabled={busy || !raw.trim()} onClick={() => {
        try { setPreview(parseProcedure(raw)); setError(''); }
        catch (e) { setPreview(null); setError((e as Error).message); }
      }}>Review before saving</button>
      <button className="btn btn-ghost" disabled={busy} onClick={() => reset('')}>Clear paste</button>
    </div>
    {error && <p role="alert" data-kn="skill-import-error">{error}</p>}
    {preview && <div data-kn="skill-import-review">
      <strong>Untrusted text · {preview.title}</strong><pre>{preview.steps}</pre>
      <p>Check every step for unsafe requests and private details. Saving creates a new, unverified proposal in this vault. It does not run or enable anything.</p>
      {!skills && <p>Load saved procedures before importing so duplicates can be checked.</p>}
      {duplicate && <p role="alert">This procedure is already saved. Review it in Saved procedures instead.</p>}
      <button className="btn btn-primary" disabled={busy || !skills || Boolean(duplicate)} data-kn="skill-import-save"
        onClick={async () => { if (await save(preview)) reset(''); }}>Save new local draft</button>
    </div>}
  </details>;
}

export function SkillExport({ item }: { item: LearningSkill }) {
  const [review, setReview] = useState(false);
  const [json, setJson] = useState('');
  const [error, setError] = useState('');
  if (!review) return <button className="btn btn-secondary btn-sm" data-kn="skill-export" onClick={() => setReview(true)}>Export JSON…</button>;
  return <div className="kn-skill-review" data-kn="skill-export-review">
    <strong>Privacy check · {item.workspace}</strong>
    <p>Only the title and steps below will leave the vault if you copy them. This is unencrypted text. Check for names, passwords and confidential information. Clipboard history may sync to other devices. No verification or permissions transfer.</p>
    <pre>{item.title}{'\n'}{item.steps}</pre>
    {!json && <button className="btn btn-secondary" data-kn="skill-export-show" onClick={() => {
      try { setJson(exportProcedure(item)); } catch (e) { setError((e as Error).message); }
    }}>I checked for private details · show plaintext</button>}
    {error && <p role="alert">{error}</p>}
    {json && <label>Copy manually with Ctrl+C or ⌘C. Nothing is copied automatically.
      <textarea className="kn-input" rows={5} data-kn="skill-export-output" readOnly spellCheck={false} value={json} onFocus={e => e.target.select()} />
    </label>}
    <button className="btn btn-ghost" data-kn="skill-export-close" onClick={() => { setReview(false); setJson(''); setError(''); }}>Close export</button>
  </div>;
}
