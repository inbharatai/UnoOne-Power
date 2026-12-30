import assert from 'node:assert/strict';
import test from 'node:test';
// Node 24's built-in type stripping executes the production pure helper, no copied logic.
import { speechTextForTts } from '../src/lib/speech.ts';

test('the exact live-caught defect: markdown bold is spoken as words, not asterisks', () => {
  const spoken = speechTextForTts('**My Autonomous Action Plan:**\n1. Fix things');
  assert.equal(spoken, 'My Autonomous Action Plan:\n1. Fix things');
});

test('emphasis markers are removed wherever the model drops them in prose', () => {
  assert.equal(speechTextForTts('this is *important* and __vital__ and ~~gone~~'), 'this is important and vital and gone');
});

test('fenced code blocks do not get read aloud symbol by symbol', () => {
  const spoken = speechTextForTts('Here is the patch:\n```python\nx = 1\n```\nRun it after saving.');
  assert.match(spoken, /Here is the patch:\n\(code block omitted\)\nRun it after saving\./);
});

test('headings keep their words and lose their hashes', () => {
  assert.equal(speechTextForTts('### Status Report\nAll done'), 'Status Report\nAll done');
});

test('bullets are stripped without eating the numbered steps', () => {
  const spoken = speechTextForTts('- first thing\n- second thing\n1. keep numbering');
  assert.equal(spoken, 'first thing\nsecond thing\n1. keep numbering');
});

test('a named link is spoken as its label; a bare URL is never read char by char', () => {
  assert.equal(speechTextForTts('see [the docs](https://example.com/page) now'), 'see the docs now');
  assert.equal(speechTextForTts('open https://10.0.16.20/vault/unlock now'), 'open a web link now');
});

test('inline code is spoken as its contents', () => {
  assert.equal(speechTextForTts('run `verify-only` first'), 'run verify-only first');
});

test('table separators are not spoken as a fence of dashes', () => {
  const spoken = speechTextForTts('| name | count |\n|------|-------|\n| one  | 1     |');
  assert.ok(!/-{3,}/.test(spoken), spoken);
});

test('plain prose passes through byte-identical', () => {
  const prose = 'Hello, this is a plain spoken reply. No markup anywhere.';
  assert.equal(speechTextForTts(prose), prose);
});

test('whitespace collapses but paragraph breaks survive', () => {
  const spoken = speechTextForTts('One paragraph.\n\n\nSecond.  Also   spaced.');
  assert.equal(spoken, 'One paragraph.\n\nSecond. Also spaced.');
});