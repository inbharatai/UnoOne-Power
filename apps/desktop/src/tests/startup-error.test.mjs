import test from 'node:test';
import assert from 'node:assert/strict';
import { startupFailureMessage } from '../src/lib/startupError.ts';

test('a failed model switch does not label a still-reported loaded server as limited mode', () => {
  assert.equal(
    startupFailureMessage(new Error('candidate health check failed'), 'LOADED'),
    'Model startup check failed; Model Manager still reports LOADED. candidate health check failed',
  );
});

test('a generation in progress remains truthfully identified after candidate startup failure', () => {
  assert.equal(
    startupFailureMessage('candidate was rejected', 'GENERATING'),
    'Model startup check failed; Model Manager still reports GENERATING. candidate was rejected',
  );
});

test('without a serving model the startup failure is reported as limited mode', () => {
  assert.equal(startupFailureMessage('asset validation failed', 'NOT_LOADED'), 'Limited mode: asset validation failed');
  assert.equal(startupFailureMessage('status unavailable', null), 'Limited mode: status unavailable');
});
