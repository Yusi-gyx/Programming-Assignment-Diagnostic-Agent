import test from 'node:test';
import assert from 'node:assert/strict';
import { parseSseBlock, SseLineDecoder } from '../js/sse.js';

test('parseSseBlock ignores heartbeat comments and parses JSON frames', () => {
  assert.equal(parseSseBlock(': heartbeat'), null);
  const frame = parseSseBlock(
    'id: 42\nevent: diagnostic_report_ready\ndata: {"id":42,"event":{"type":"diagnostic_report_ready","hint_level":2}}'
  );
  assert.equal(frame.id, 42);
  assert.equal(frame.event, 'diagnostic_report_ready');
  assert.equal(frame.data.event.hint_level, 2);
});

test('SseLineDecoder handles split chunks across frame boundaries', () => {
  const dec = new SseLineDecoder();
  assert.deepEqual(dec.push('id: 1\nevent: notice\nda'), []);
  const frames = dec.push('ta: {"msg":"ok"}\n\n: heartbeat\n\nid: 2\ndata: {"msg":"two"}\n\n');
  assert.equal(frames.length, 2);
  assert.equal(frames[0].id, 1);
  assert.equal(frames[0].data.msg, 'ok');
  assert.equal(frames[1].id, 2);
  assert.equal(frames[1].data.msg, 'two');
});
