/** Serialized shape shared by the native privacy-guardian receipt and its UI. */
export type GuardianDecision = {
  guardian_version: number;
  severity: 'ALLOW' | 'WARN' | 'BLOCK';
  intent_kind: string;
  fingerprint: string;
  signals: string[];
  explanation: string;
  verification_route: string | null;
  model_note: string | null;
  decided_by?: 'POLICY' | 'HUMAN';
  proceeded?: boolean;
  at_ms?: number;
};

export const GUARDIAN_RECEIPT_PREFIX = 'GUARDIAN RECEIPT v1';
export const GUARDIAN_CORRECTION_PREFIX = 'GUARDIAN CORRECTION v1';

/** Parse a native guardian note; ordinary task drafts stay ordinary text. */
export function parseGuardianNote(draft: string | undefined | null): {
  kind: 'RECEIPT' | 'CORRECTION';
  head: string;
  body: GuardianDecision | Record<string, unknown> | null;
} | null {
  if (!draft) return null;
  const kind = draft.startsWith(GUARDIAN_RECEIPT_PREFIX)
    ? 'RECEIPT'
    : draft.startsWith(GUARDIAN_CORRECTION_PREFIX)
      ? 'CORRECTION'
      : null;
  if (!kind) return null;
  const newline = draft.indexOf('\n');
  const head = newline === -1 ? draft : draft.slice(0, newline);
  let body: GuardianDecision | Record<string, unknown> | null = null;
  if (newline !== -1) {
    try { body = JSON.parse(draft.slice(newline + 1)); } catch { body = null; }
  }
  return { kind, head, body };
}
