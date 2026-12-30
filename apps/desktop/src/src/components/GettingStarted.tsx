import { useEffect, useRef } from 'react';
import type { ViewId } from './Sidebar';

const destinations = [
  ['model', 'Model', 'Open SmartDeploy for a recommendation. Install Gemma 4 E4B, 12B or both. You can also add a GGUF or connect your own API key under Providers & routing.'],
  ['vault', 'Vault', 'Check encrypted storage and record counts without a model. Use Refresh to check again.'],
  ['knowledge', 'Knowledge', 'Open Skills in Learn to review, import or teach a procedure. Connecting a source is separate from approving training.'],
  ['datacontrols', 'Data Controls', 'Review connected items and their permissions before allowing more access.'],
  ['settings', 'Settings', 'Under Security, enable Unlock with Windows for this vault. In Model, choose Load and use at startup for the model you want after unlock.'],
] as const satisfies ReadonlyArray<readonly [ViewId, string, string]>;

/** First-run guide with explicit status for the one-time, permission-neutral core Skills setup. */
type CoreSkillsSetup =
  | { state: 'installing' }
  | { state: 'ready'; enabled: number; total: number }
  | { state: 'failed' }
  | null;

export function GettingStarted({
  onNavigate,
  coreSkillsSetup = null,
  onRetryCoreSkills,
}: {
  onNavigate: (view: ViewId) => void;
  coreSkillsSetup?: CoreSkillsSetup;
  onRetryCoreSkills?: () => void;
}) {
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => { heading.current?.focus(); }, []);
  return <section className="first-steps" aria-labelledby="first-steps-title">
    <div className="main-header">
      <h2 id="first-steps-title" ref={heading} tabIndex={-1}>Get started</h2>
      <button type="button" className="btn btn-secondary btn-sm" onClick={() => onNavigate('chat')}>Open Chat</button>
    </div>
    <div className="main-body">
      <div className="first-steps-content">
        {coreSkillsSetup?.state === 'installing' && <p role="status" aria-live="polite">
          Installing the built-in model-neutral Skills in this encrypted Vault… This does not grant file, desktop, browser or network access.
        </p>}
        {coreSkillsSetup?.state === 'ready' && <div role="status" aria-live="polite">
          <p>{coreSkillsSetup.enabled} of {coreSkillsSetup.total} built-in Skills are ready in this encrypted Vault. They are guidance only and grant no tools or folder permissions.</p>
          <button type="button" className="btn btn-secondary btn-sm" onClick={() => onNavigate('knowledge')}>Review Skills in Knowledge</button>
        </div>}
        {coreSkillsSetup?.state === 'failed' && <div role="alert">
          <p>Automatic Skills setup did not finish. Your Vault is ready; no folder, desktop, browser or network permissions were granted.</p>
          <button type="button" className="btn btn-secondary btn-sm" onClick={onRetryCoreSkills}>Retry Skills setup</button>{' '}
          <button type="button" className="btn btn-secondary btn-sm" onClick={() => onNavigate('knowledge')}>Open Knowledge</button>
        </div>}
        <div>
          <h3>Welcome to UnoOne Power · Beta</h3>
          <p>Start with test data on a trusted computer. Vault setup doesn’t install AI. Local chat needs a verified model and runtime, and answers can be wrong.</p>
        </div>
        <div className="first-steps-grid">
          {destinations.map(([view, label, hint]) => <button key={view} type="button" className="first-step"
            aria-describedby={`first-step-${view}`} aria-label={label} onClick={() => onNavigate(view)}>
            <strong>{label} <span aria-hidden="true">→</span></strong>
            <span id={`first-step-${view}`}>{hint}</span>
          </button>)}
        </div>
        <div>
          <h3>Try a read-only chat</h3>
          <p>In Chat, try “Check my system CPU and GPU usage please.” For files, choose <strong>Use my computer</strong> and approve new folders in Chat. Tools can change files. Commands and cloud access need separate permission. Recognized public questions go to Google automatically, even with Agent tools off. Chat history is not included in the query. Say “no web” to stay offline for search.</p>
        </div>
        <details>
          <summary>How do I back up or regain access?</summary>
          <p>Keep your recovery words offline and separate from your password. Before locking, make sure you have a way back in. Choose Lock → Create encrypted backup. A same-device copy won’t protect against disk loss; restore is not automatic.</p>
          <p>Forgot your password? On the lock screen, choose Use recovery phrase if enrolled. This opens a session, not a password reset. If you have no working unlock method, preserve the files. Don’t replace the vault.</p>
        </details>
      </div>
    </div>
  </section>;
}
