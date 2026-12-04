'use strict';

process.env.CC_HOST_TEST = '1';
const test = require('node:test');
const assert = require('node:assert');
const { withTimeout, spliceText } = require('./host.js');

test('a change is spliced by UTF-16 offsets', () => {
  const text = 'a\u{1F600}b\r\nc';
  assert.strictEqual(spliceText(text, text.length, [{ start: 3, end: 4, text: 'B' }]), 'a\u{1F600}B\r\nc');
});

test('a change against a text of another length is refused', () => {
  assert.strictEqual(spliceText('abc', 4, [{ start: 0, end: 1, text: 'x' }]), null);
  assert.strictEqual(spliceText('abc', 3, [{ start: 2, end: 9, text: 'x' }]), null);
});

test('an activation that never finishes lets the queue go on', async () => {
  let timedOut = false;
  const started = Date.now();
  await withTimeout(new Promise(() => {}), 50, () => {
    timedOut = true;
  });
  assert.ok(timedOut);
  assert.ok(Date.now() - started < 1000);
});

test('an activation that finishes in time is not marked failed', async () => {
  let timedOut = false;
  await withTimeout(Promise.resolve(), 50, () => {
    timedOut = true;
  });
  await new Promise((r) => setTimeout(r, 100));
  assert.ok(!timedOut);
});
