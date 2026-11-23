const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const vm = require('node:vm');
const crypto = require('node:crypto');
const { archiveStatus, install20 } = require('../tools/antigravity-l10n/localization_engine');
const ui = fs.readFileSync(path.join(__dirname, '../ui/antigravity.js'), 'utf8');
const tick = () => new Promise(resolve => setImmediate(resolve));

function panel(invoke) {
  let redraws = 0, timer;
  const detail = { app: 'antigravity', sec: 'l10n' };
  const c = {
    S: { detail }, invoke, askConfirm: async () => true, toast() {},
    setTimeout: callback => { timer = callback; return 1; }, clearTimeout() {},
    secPanel: (...children) => children, el: (...children) => children,
    chatgptInfoRow: (...values) => values, btn: (label, cls, click) => ({ label, click }),
    renderDetail() { redraws++; c.antigravityL10nPanel(); },
  };
  vm.runInNewContext(ui, c);
  return { c, detail, timeout: () => timer(), redraws: () => redraws };
}

test('repeated paints share one read and closing does not repaint the modal', async () => {
  let calls = 0, finish;
  const { c, redraws } = panel(() => { calls++; return new Promise(r => { finish = r; }); });
  for (let i = 0; i < 10; i++) c.antigravityL10nPanel();
  await tick();
  assert.equal(redraws(), 0);
  assert.equal(calls, 1);
  c.S.detail = null;
  finish({ ok: true, found: true });
  await tick();
  assert.equal(redraws(), 0);
});

test('timeout, rejection and empty replies stay retryable; late replies cannot overwrite a retry', async () => {
  let finish, calls = 0;
  const { c, detail, timeout } = panel(() => {
    calls++;
    if (calls === 1) return new Promise(r => { finish = r; });
    if (calls === 2) return Promise.reject(new Error('读取失败'));
    if (calls === 3) return null;
    return { ok: true, found: true, engine_ready: true, localized: false, version: '2.34.0' };
  });
  c.antigravityL10nPanel();
  timeout();
  await tick();
  for (const msg of [/超时/, /读取失败/, /未收到/]) {
    assert.match(detail.l10n.msg, msg);
    const retry = c.antigravityL10nPanel().at(-1);
    assert.equal(retry.label, '刷新状态');
    retry.click();
    await tick();
  }
  finish({ ok: false });
  await tick();
  assert.equal(detail.l10n.version, '2.34.0');
  assert.match(JSON.stringify(c.antigravityL10nPanel()), /安装汉化/);
  assert.equal(calls, 4);
});

test('one installation survives closing the dialog', async () => {
  let finish, calls = 0;
  const { c, detail, redraws } = panel(() => { calls++; return new Promise(r => { finish = r; }); });
  const job = c.antigravityL10nInstall(detail);
  await tick();
  assert.match(JSON.stringify(c.antigravityL10nPanel()), /可以关闭/);
  await c.antigravityL10nInstall(detail);
  c.S.detail = null;
  finish({ ok: true, localized: true });
  await job;
  assert.equal(calls, 1);
  assert.equal(redraws(), 1);
});

function fixture(version, preload = 'function start() {}') {
  const pkg = Buffer.from(JSON.stringify({ version }));
  const js = Buffer.from(preload);
  const files = {
    'package.json': { offset: '0', size: pkg.length },
    dist: { files: { 'preload.js': { offset: String(pkg.length), size: js.length,
      integrity: { algorithm: 'SHA256', blockSize: 65536 } } } },
    'native.node': { unpacked: true, size: 42 },
  };
  const json = Buffer.from(JSON.stringify({ files }));
  const prefix = Buffer.alloc(16 + Math.ceil(json.length / 4) * 4);
  [4, prefix.length - 8, prefix.length - 12, json.length].forEach((n, i) => prefix.writeUInt32LE(n, 4 * i));
  json.copy(prefix, 16);
  return Buffer.concat([prefix, pkg, js]);
}

test('offline installation preserves backup, external entries and hashes, and reapplies after an update', t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'cockpit-l10n-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const file = path.join(dir, 'app.asar'), backup = file + '.bak';
  for (const version of ['2.29.0', '2.34.0']) {
    const original = fixture(version);
    fs.writeFileSync(file, original);
    assert.deepEqual(archiveStatus(file), { version, localized: false });
    install20(dir);
    const result = fs.readFileSync(file);
    const { files } = JSON.parse(result.subarray(16, 16 + result.readUInt32LE(12)));
    const entry = files.dist.files['preload.js'];
    const offset = 8 + result.readUInt32LE(4) + Number(entry.offset);
    const bytes = result.subarray(offset, offset + entry.size);
    assert.equal(crypto.createHash('sha256').update(bytes).digest('hex'), entry.integrity.hash);
    assert.deepEqual(files['native.node'], { unpacked: true, size: 42 });
    assert.deepEqual(archiveStatus(file), { version, localized: true });
    install20(dir);
    assert.deepEqual(fs.readFileSync(file), result);
    assert.deepEqual(fs.readFileSync(backup), original);
  }
  const broken = fixture('3.0', 'if (');
  fs.writeFileSync(file, broken);
  assert.throws(() => install20(dir), SyntaxError);
  assert.deepEqual(fs.readFileSync(file), broken);
  assert.deepEqual(fs.readFileSync(backup), fixture('2.34.0'));
});
