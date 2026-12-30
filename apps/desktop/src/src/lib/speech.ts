/**
 * Spoken-form normalization for the offline TTS lane (omnivoice).
 *
 * Live-caught 2026-10-12 (user report): assistant replies carry the markdown
 * they were written in, and the TTS model reads the symbols aloud verbatim —
 * "**bold**" is spoken as "asterisk asterisk bold asterisk asterisk". The
 * fix is to speak the MEANING a listener would hear, not the markup a reader
 * sees, and it lives here so chat and any future speech surface share one
 * truth. Rules are deliberately conservative: they remove markup characters
 * and never reorder or paraphrase content words.
 */
export function speechTextForTts(input: string): string {
  if (!input) return input;
  let text = spokenBlocks(input);
  // Headings: drop the leading hashes but keep the heading words.
  text = text.replace(/^[ \t]{0,3}#{1,6}[ \t]+/gm, '');
  // Horizontal rules become a spoken pause, not ten dashes.
  text = text.replace(/^[ \t]{0,3}([-*_])[ \t]*\1[ \t]*\1[-*_ \t]*$/gm, '—');
  // A silent checkbox can reverse the meaning of an action list. Preserve
  // ordered steps and announce state only for Markdown list items.
  text = text.replace(/^[ \t]*(?:[-*+]|(\d+[.)]))[ \t]+\[([ xX])\][ \t]+/gm,
    (_, number, state) => `${number ? number + ' ' : ''}${state === ' ' ? 'Pending' : 'Completed'}: `);
  // Lists: bullets are silence, numbering stays (it means order).
  text = text.replace(/^[ \t]*[-*•+][ \t]+/gm, '');
  text = text.replace(/^[ \t]*[-*•+][ \t]*$/gm, '');
  // Tables: separators only; keep cell text as a spoken row.
  text = text.replace(/^[ \t|:=-]+$/gm, '');
  text = text.replace(/\|/g, ' ');
  // Emphasis markers (bold / italic / strikethrough / underline):
  // remove the markers, keep the emphasized words.
  text = text.replace(/(\*\*\*|___)(.+?)\1/g, '$2');
  text = text.replace(/(\*\*|__)(.+?)\1/g, '$2');
  text = text.replace(/([*_~])([^*_~\s][^*_~]*?)\1/g, '$2');
  // Links: "[text](url)" is spoken as its label — a raw URL read aloud is
  // char-by-char noise; the listener gets the meaning instead.
  text = spokenLinks(text, '(');
  text = spokenLinks(text, '[');
  text = text.replace(/https?:\/\/\S+/g, 'a web link');
  text = text.replace(/\b(?:www\.)\S+\.\S+/g, 'a web link');
  // Inline code: keep what the code says, drop the backticks.
  text = text.replace(/`([^`]+)`/g, '$1');
  // Markdown escapes: the backslash itself is never spoken.
  text = text.replace(/\\([\\`*{}[\]()#+\-.!_>~|])/g, '$1');
  // Asterisks are never meaningful in spoken form — anything not already
  // consumed above is dropped, along with stray backticks and tildes.
  text = text.replace(/[*`~]+/g, '');
  // Collapse whitespace runs; paragraphs stay as line breaks (the TTS lane
  // treats newlines as sentence pauses).
  text = text.replace(/[ \t]{2,}/g, ' ');
  text = text.replace(/\n{3,}/g, '\n\n');
  return text.trim();
}

// Scan each link form once. In an incomplete reply, regex retries at
// every '[' used to rescan the same suffix on the UI thread before TTS.
function spokenLinks(text: string, opener: '(' | '['): string {
  const closer = opener === '(' ? ')' : ']';
  const parts: string[] = [];
  let copied = 0;
  let cursor = 0;
  while (cursor < text.length) {
    const start = text.indexOf('[', cursor);
    if (start < 0) break;
    const end = text.indexOf(']', start + 1);
    if (end < 0) break;
    // All nested starts would have the same label end and destination.
    cursor = end + 1;
    if (text[cursor] !== opener) continue;
    const stop = text.indexOf(closer, cursor + 1);
    if (stop < 0) break;
    const label = text.slice(start + 1, end);
    parts.push(text.slice(copied, start), opener === '(' && !label.trim() ? 'a web link' : label);
    cursor = stop + 1;
    copied = cursor;
  }
  if (!copied) return text;
  parts.push(text.slice(copied));
  return parts.join('');
}

// Omit code before Chat's speech budget is applied. A shorter fence inside
// a Markdown example, or a delimiter inside a string, cannot end the block.
function spokenBlocks(input: string): string {
  const output: string[] = [];
  let fence = '';
  let depth = 0;
  for (const raw of input.split(/\r\n?|\n/)) {
    // Keep threshold expressions such as >90% or >=10 intact.
    const quote = raw.match(/^(?:[ \t]{0,3}>(?![=\d])[ \t]?)+/)?.[0] ?? '';
    const quoteDepth = quote.split('>').length - 1;
    const line = raw.slice(quote.length);
    // An unfinished quoted example ends when its containing quote ends.
    if (quoteDepth < depth) fence = '';
    if (fence) {
      const closer = line.match(/^[ \t]*(`{3,}|~{3,})[ \t]*$/)?.[1];
      if (quoteDepth === depth && closer?.startsWith(fence)) fence = '';
      continue;
    }
    const opener = line.match(/^[ \t]*(`{3,}|~{3,})(.*)$/);
    if (opener && !(opener[1][0] === '`' && opener[2].includes('`'))) {
      fence = opener[1];
      depth = quoteDepth;
      output.push('(code block omitted)');
    } else {
      // Keep handling same-line triple-backtick snippets without letting
      // them swallow subsequent paragraphs.
      output.push(line.replace(/```.*?```/g, '(code block omitted)'));
    }
  }
  return output.join('\n');
}
