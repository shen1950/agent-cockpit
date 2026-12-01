'use strict';
const assert = require('node:assert/strict');
const test = require('node:test');
const monitor = require('../ui/usage-request-monitor.js');

test('网关诊断展示本进程的保留上限和漏记数', () => {
  const gateway = { available: true, retention_limit: 500, omitted: 17 };
  const snapshot = { scope: 'machine', retention_limit: 3000, per_source_limit: 400, gateway };
  const note = monitor.gatewayCoverage(snapshot);
  assert.match(note, /500 条已结束调用/);
  assert.match(note, /17 次调用.*未记录/);
  assert.doesNotMatch(note, /3000|400/);
  assert.doesNotMatch(monitor.gatewayCoverage({ ...gateway, omitted: 0 }), /未记录/);
  assert.equal(monitor.gatewayCoverage({ scope: 'machine', available: true }), '');
});

test('generation speed and end-to-end throughput use different weighted denominators', () => {
  const result = monitor.summarize([
    { outcome: 'completed', duration_ms: 3000, first_content_ms: 1000, output_tokens: 100 },
    { outcome: 'completed', duration_ms: 1000, first_content_ms: 500, output_tokens: 50 },
    { outcome: 'failed', duration_ms: 1, first_content_ms: 0, output_tokens: 99999 },
    { outcome: 'cancelled', duration_ms: 1, output_tokens: 99999 },
    { outcome: 'unverified', duration_ms: 1, first_content_ms: 0, output_tokens: 99999 },
  ]);
  assert.equal(result.generationTps, 60);
  assert.equal(result.endToEndTps, 37.5);
  assert.equal(result.firstMs, 750);
  assert.equal(result.totalMs, 2000);
  assert.equal(result.generationSamples, 2);
  assert.equal(result.failed, 1);
  assert.equal(result.cancelled, 1);
});

test('missing output and impossible generation windows never become synthetic speeds', () => {
  const result = monitor.summarize([
    { outcome: 'completed', duration_ms: 3000, first_content_ms: 1000, output_tokens: null },
    { outcome: 'completed', duration_ms: 0, first_content_ms: 0, output_tokens: 100 },
    { outcome: 'completed', duration_ms: 20, first_content_ms: 20, output_tokens: 100 },
    { outcome: 'completed', duration_ms: 20, first_content_ms: 30, output_tokens: 100 },
  ]);
  assert.equal(result.generationTps, null);
  assert.equal(result.timedSamples, 2);
  assert.equal(monitor.summarize([]).firstMs, null);
  assert.equal(monitor.summarize([]).endToEndTps, null);
  assert.equal(monitor.seconds(null), '未记录');
  assert.equal(monitor.seconds(0), '0.00 秒');
});

test('a genuine recorded zero output remains zero while non-streaming TTFT remains unknown', () => {
  const result = monitor.summarize([{ outcome: 'completed', duration_ms: 1000, first_content_ms: null, output_tokens: 0 }]);
  assert.equal(result.endToEndTps, 0);
  assert.equal(result.generationTps, null);
  assert.equal(result.firstMs, null);
});

test('time window excludes old and future completions but retains long active calls', () => {
  const snapshot = { available: true, generated_at: 10000,
    active: [{ id: 'long', started_at: 1, outcome: 'in_progress', app_id: 'a', model: 'one' }],
    recent: [{ id: 'old', started_at: 9000 }, { id: 'inside', started_at: 9999 }, { id: 'future', started_at: 10001 }] };
  const rows = monitor.selectRows(snapshot, { window: 900 });
  assert.deepEqual(rows.recent.map(row => row.id), ['inside']);
  assert.equal(rows.active.length, 1);
});

test('Agent, model and status filters apply immediately without assigning calls to local profiles', () => {
  const snapshot = { available: true, generated_at: 100,
    active: [{ app_id: 'a', model: 'One', outcome: 'in_progress' }],
    recent: [{ id: 1, started_at: 99, app_id: 'a', model: 'One', outcome: 'failed' },
      { id: 2, started_at: 99, app_id: 'b', model: 'One', outcome: 'completed' }] };
  assert.deepEqual(monitor.selectRows(snapshot, { app: 'a', model: 'one', status: 'failed' }).recent.map(row => row.id), [1]);
  assert.equal(monitor.selectRows(snapshot, { status: 'failed' }).active.length, 0);
  assert.deepEqual(monitor.selectRows(snapshot, { sourceId: 'a|local-profile' }), { active: [], recent: [], gatewayActive: [] });
  assert.deepEqual(monitor.selectRows({ available: false }), { active: [], recent: [], gatewayActive: [] });
});

test('per-request cost, cache and timing stay separate and label missing data', () => {
  const row = { outcome: 'completed', cost_usd: .006, cost_status: 'priced',
    cache_read_tokens: 30, uncached_input_tokens: 10, input_tokens: 40, output_tokens: 50,
    duration_ms: 3000, first_content_ms: 1000, output_tokens_per_second: 25,
    end_to_end_tokens_per_second: 50 / 3 };
  const missing = { outcome: 'completed', cost_status: 'missing_price', cached_tokens: 20, input_tokens: 50 };
  assert.equal(monitor.dollars(row.cost_usd), '$0.006000');
  assert.equal(monitor.cacheRate(row), .75);
  assert.equal(monitor.cacheRate(missing), null);
  assert.equal(monitor.cacheRate({ outcome: 'completed' }), null);
  assert.equal(monitor.cacheRate({ cached_tokens: 30, input_tokens: 20 }), null);
  assert.equal(monitor.cacheRate({ cache_read_tokens: 0, uncached_input_tokens: 20, cached_tokens: 80 }), 0);
  assert.equal(monitor.cacheRate({ cache_read_tokens: 100, uncached_input_tokens: 0, input_tokens: 100 }), 1);
  assert.equal(monitor.dollars(null), '未计');
});

test('machine default includes direct clients and does not add overlapping gateway history', () => {
  const a = { id: 'direct-dsh', app_id: 'dsh', model: 'byok', started_at: 99, channel: 'local', outcome: 'completed' };
  const b = { id: 'db-zcode', app_id: 'zcode', model: 'custom', started_at: 99, channel: 'local', outcome: 'recorded' };
  const ledger = { id: 'fallback', app_id: 'traework-cn', started_at: 99, channel: 'gateway_ledger', outcome: 'recorded' };
  const frame = { scope: 'machine', available: true, generated_at: 100, active: [], recent: [a, b, ledger],
    by_source: { 'local-profile': [a] }, by_app: { dsh: [a] },
    gateway: { available: true, active: [{ app_id: 'dsh', model: 'byok', outcome: 'in_progress' }], recent: [{ ...a, id: 'same-wire-call' }] } };
  assert.deepEqual(monitor.selectRows(frame).recent.map(row => row.id), ['direct-dsh', 'db-zcode', 'fallback']);
  assert.equal(monitor.selectRows(frame).gatewayActive.length, 1);
  assert.deepEqual(monitor.selectRows(frame, { mode: 'local' }).recent.map(row => row.id), ['direct-dsh', 'db-zcode']);
  assert.deepEqual(monitor.selectRows(frame, { mode: 'gateway' }).recent.map(row => row.id), ['same-wire-call']);
  assert.equal(monitor.selectRows(frame, { sourceId: 'local-profile' }).recent[0].id, 'direct-dsh');
  assert.equal(monitor.selectRows(frame, { app: 'dsh' }).recent[0].id, 'direct-dsh');
});

test('all-read window preserves undated records without inventing a midnight timestamp', () => {
  const frame = { scope: 'machine', available: true, generated_at: 100, active: [], recent: [{ id: 'daily', started_at: null, date: '2026-11-21', outcome: 'recorded' }] };
  assert.equal(monitor.selectRows(frame).recent.length, 0);
  assert.equal(monitor.selectRows(frame, { window: 0 }).recent.length, 1);
});

test('recorded timing is usable without falsely calling an unknown status successful', () => {
  const result = monitor.summarize([{ outcome: 'recorded', duration_ms: 1000, first_content_ms: 0, output_tokens: 0 }]);
  assert.equal(result.completed, 0); assert.equal(result.recorded, 1);
  assert.equal(result.endToEndTps, 0); assert.equal(result.generationTps, 0); assert.equal(result.firstMs, 0);
});
