const key = 'unoone.fullAccess';

// Access to localStorage itself can throw. Never infer consent from a missing,
// corrupted or inaccessible preference. Do not write a default on first run.
export function initialAgentTools(read = () => window.localStorage.getItem(key)): boolean {
  try { return read() === 'on'; }
  catch { return false; }
}

export function rememberAgentTools(enabled: boolean): void {
  try { window.localStorage.setItem(key, enabled ? 'on' : 'off'); }
  catch { /* Changes still apply in memory for this session. */ }
}
