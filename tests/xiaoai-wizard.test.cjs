const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const source = fs.readFileSync(path.join(__dirname, '../ui/app.js'), 'utf8');
function fn(name, next) {
  const start = source.indexOf(`async function ${name}(`);
  const end = source.indexOf(next, start + 1);
  assert.ok(start >= 0 && end > start, `${name} function boundary`);
  return source.slice(start, end);
}
function context(wizard, more = {}) {
  const calls = [];
  const c = { S: { wizard, data: { instances: [] } }, renderWizard() {},
    run: async (action, payload) => { calls.push({ action, payload }); return { ok: true }; },
    ...more };
  vm.createContext(c);
  return { c, calls };
}

test('identity-only seed page does not enumerate, adopt or copy shared profiles', async () => {
  const w = { app: { id: 'x', identity_only: true } };
  const { c, calls } = context(w);
  vm.runInContext(fn('loadSeedSources', '// 第 2 步'), c);
  await c.loadSeedSources();
  assert.equal(calls.length, 0);
  assert.equal(w.origin, 'identity_only');
  assert.equal(w.mode, 'app');
  assert.equal(w.claimer, '');
  assert.equal(w.sources.length, 0);
});

test('quota page cannot silently replace the UID confirmed on the login page', async () => {
  const login = { ok: true, user_id: 'account-A', account: 'A' };
  const w = { app: { id: 'x', identity_only: true }, login, credits: [{ left: 888 }] };
  const { c, calls } = context(w);
  vm.runInContext(fn('wzLoadQuota', 'async function wzWebLogin'), c);
  await c.wzLoadQuota(true);
  assert.equal(calls.length, 0);
  assert.equal(w.login, login);
  assert.equal(w.credits.length, 0);
});

test('two accounts with the same nickname are not mistaken for duplicate identity cards', async () => {
  const w = { app: { id: 'x', identity_only: true }, name: 'card', step: 1 };
  const S = { wizard: w, data: { instances: [{ app: 'x', name: 'old', quota: { user_id: '111', local_account: 'same nickname' } }] } };
  const { c } = context(w, { S, safeCardName: x => x,
    run: async () => ({ ok: true, account: 'same nickname', user_id: '222', identity_only: true }) });
  vm.runInContext(fn('wzReadLogin', 'function stopWzPoll'), c);
  await c.wzReadLogin(true);
  assert.equal(w.login.card, '');
  assert.equal(w.step, 2);
});

test('new identity cards discard takeover mode and launch only the default client', async () => {
  const w = { app: { id: 'x', identity_only: true }, name: 'test', m: 'client', origin: 'adopt', mode: 'swap',
    claimer: 'other', credits: [{ label: 'forged', left: 999 }], total: '', left: '', exp: '',
    login: { ok: true, account: 'cached account', user_id: '123', source: 'local-identity-cache' } };
  const { c, calls } = context(w, { safeCardName: x => x, nameProblem: () => '', wzFixName() {},
    stopWzPoll() {}, closeWizard() {}, toast() {}, swapSetAndLaunch: () => { throw new Error('must not swap'); } });
  vm.runInContext(fn('wzCreate', 'async function wizardNext'), c);
  await c.wzCreate();
  assert.deepEqual(calls.map(x => x.action), ['new_instance', 'launch_app']);
  assert.equal(calls[0].payload.origin, 'identity_only');
  assert.equal(calls[0].payload.quota_user_id, '123');
  assert.equal(calls[0].payload.take_over, undefined);
  assert.equal(calls[0].payload.credits, undefined);
});

test('local identity enables login reading without claiming quota or online-session support', () => {
  assert.match(source, /!a\.local_identity && !a\.local_quota && !a\.web_quota/);
  assert.match(source, /if \(app\?\.identity_only\)\s*\{\s*primary = btn\('打开小爱客户端'/);
  assert.match(source, /未验证在线会话/);
  // 积分改为只读客户端缓存：界面上要给出剩余/上限/已用，而不是"尚未适配"
  assert.match(source, /积分：剩 \$\{nfmt\(L\.left\)\} \/ 共 \$\{nfmt\(L\.total\)\}/);
  assert.match(source, /已用 \$\{nfmt\(L\.used\)\}/);
  assert.doesNotMatch(source, /积分／会员额度尚未适配/);
});
