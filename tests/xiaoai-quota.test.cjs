const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const app = fs.readFileSync(path.join(__dirname, '../ui/app.js'), 'utf8');
const rust = fs.readFileSync(path.join(__dirname, '../src-tauri/src/xiaoai.rs'), 'utf8');

test('card refresh button is offered for local-cache quota products', () => {
  assert.match(app, /app\.local_quota \|\| app\.quota_local_read \|\| app\.web_quota/);
});

test('wizard shows remaining and used separately instead of the old “not supported” note', () => {
  assert.match(app, /积分：剩 \$\{nfmt\(L\.left\)\} \/ 共 \$\{nfmt\(L\.total\)\}/);
  assert.match(app, /已用 \$\{nfmt\(L\.used\)\}/);
  assert.doesNotMatch(app, /积分／会员额度尚未适配/);
  assert.match(app, /只从小爱客户端的本地缓存读/);
});

test('backend keeps the cache read read-only and refuses inconsistent snapshots', () => {
  assert.match(rust, /mode=ro/, 'must open sqlite read-only');
  assert.match(rust, /剩余与上限、已用对不上/, 'must refuse inconsistent numbers');
  assert.match(rust, /remaining: computed/, 'remaining is derived from limit - used');
  assert.match(rust, /quota_fetched_at/);
  assert.match(rust, /local-cache/);
  // 只允许清单里的积分字段进 payload，快照/令牌字段不进
  assert.match(rust, /pointsLimit/);
  assert.match(rust, /pointsRemaining/);
});
