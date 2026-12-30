import { skillProblems } from './learning';

export type ProcedureText = { title: string; steps: string };
export const SKILL_FORMAT = 'unoone.procedure.v1';
const shapeError = 'Use one procedure with only format, title and steps. No extra fields or repeated keys.';

// Only plain text crosses this boundary. These checks catch common accidental
// pastes; security does not depend on detecting arbitrary code in natural language.
// Never interpret either field as markup, a location, tool calls or permissions.
function plainText(title: string, steps: string): ProcedureText {
  const problems = skillProblems(title, steps);
  if (problems.length) throw new Error(problems.join(' '));
  const text = `${title}\n${steps}`;
  if (/[\r\n\u2028\u2029]/u.test(title) || /[\p{Cs}\p{Cf}\u0000-\u0008\u000b-\u001f\u007f-\u009f]/u.test(text)) {
    throw new Error('Use a single-line title and plain steps without hidden control characters.');
  }
  const markupOrLink = /```|#!|<\/?[a-z!]|\b(?:javascript|vbscript|data|file|https?|ftp):|\bwww\./i;
  const executable = /\.(?:exe|bat|cmd|ps1|vbs|sh|zip|msi|dll|jar)\b|^\s*(?:MZ|UEsDB|TVqQ|f0VMRg)/im;
  const script = /\b(?:eval|alert|exec|require|console\.log|os\.system)\s*\(|\$\(|^\s*(?:@echo\s+off|import\s+os\b)/im;
  const command = /\b(?:powershell|cmd|bash|pwsh|wscript|cscript|sh|curl|wget|python3?|node|rm)(?:\.exe)?\s+[-/]/i;
  if (markupOrLink.test(text) || executable.test(text) || script.test(text) || command.test(text)) {
    throw new Error('Share written instructions only. Remove links, scripts, markup and packages.');
  }
  return { title: title.trim(), steps: steps.trim() };
}

export function parseProcedure(raw: string): ProcedureText {
  if (raw.length > 65536 || new TextEncoder().encode(raw).length > 65536) throw new Error('Paste one small procedure (64 KiB JSON maximum).');
  let value;
  try { value = JSON.parse(raw); } catch { throw new Error('Invalid JSON. Paste the complete procedure, including both braces.'); }
  // JSON.parse alone silently keeps the last duplicate. Count separators
  // outside string tokens, including when a key is escaped.
  if (!value || Array.isArray(value) || typeof value !== 'object' || Object.keys(value).length !== 3 ||
    !['format', 'title', 'steps'].every(key => Object.hasOwn(value, key)) ||
    value.format !== SKILL_FORMAT || typeof value.title !== 'string' || typeof value.steps !== 'string' ||
    raw.replace(/"(?:[^"\\]|\\.)*"/g, '').split(':').length !== 4) throw new Error(shapeError);
  return plainText(value.title, value.steps);
}

export function exportProcedure({ title, steps }: ProcedureText): string {
  // Whitelist fields even when passed a full vault record.
  const json = JSON.stringify({ format: SKILL_FORMAT, ...plainText(title, steps) }, null, 2);
  parseProcedure(json); // Every export must also be importable.
  return json;
}
