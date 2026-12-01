const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const ui = fs.readFileSync(path.join(__dirname, '../ui/antigravity.js'), 'utf8');
const tick = () => new Promise(resolve => setImmediate(resolve));

function panel(invoke) {
  let redraws = 0, timer;
  const detail = { app: 'antigravity', sec: 'l10n' };
  const c = {
    S: { detail },
    invoke,
    askConfirm: async () => true,
    toast() {},
    setTimeout: callback => { timer = callback; return 1; },
    clearTimeout() {},
    secPanel: (...children) => children,
    el: (...children) => children,
    chatgptInfoRow: (...values) => values,
    btn: (label, cls, click) => ({ label, click }),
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
  finish({ ok: true, installed: true });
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
    return {
      ok: true,
      installed: true,
      enabled: true,
      version: '1.0.8',
      host_localization: 'off',
      language: 'auto',
      localized: false,
    };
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
  assert.equal(detail.l10n.version, '1.0.8');
  assert.match(JSON.stringify(c.antigravityL10nPanel()), /开启简体中文/);
  assert.equal(calls, 4);
});

test('toggling obsidian-prism host localization updates panel state', async () => {
  const calls = [];
  const { c, detail } = panel(async (_cmd, { payload }) => {
    calls.push(payload);
    if (payload.action === 'status') {
      return { ok: true, installed: true, enabled: true, version: '1.0.8', host_localization: 'auto', language: 'auto', localized: true };
    }
    return { ok: true, installed: true, enabled: true, version: '1.0.8', host_localization: 'off', language: 'auto', localized: false };
  });
  c.antigravityL10nPanel();
  await tick();
  assert.match(JSON.stringify(c.antigravityL10nPanel()), /关闭汉化/);
  await c.antigravityL10nAction(detail, 'disable');
  assert.equal(calls.at(-1).action, 'disable');
  assert.match(JSON.stringify(c.antigravityL10nPanel()), /开启简体中文/);
});
