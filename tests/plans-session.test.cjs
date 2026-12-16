const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

/* 共享会话罐的界面入口（2026-12-03）：联网套餐卡片上要有「登录会话」按钮，
   点它走 plans_login_open（驾驶舱自己的共享 WebView 登录窗），不再让用户手抄 Cookie；
   手工登记的套餐不该出现这颗按钮。401 的提示文案要指向这颗按钮而不是「抄 Cookie」。 */

const src = fs.readFileSync(path.join(__dirname, '../ui/app.js'), 'utf8');
const start = src.indexOf('function planCard(p) {');
const end = src.indexOf('function uPlanDetails(', start);
assert.ok(start >= 0 && end > start);
const slice = src.slice(start, end);

function harness(plan) {
  const buttons = [];
  const runs = [];
  const node = (tag, attrs = {}, ...kids) => ({
    tag, attrs, kids,
    appendChild(c) { this.kids.push(c); return c; },
    append(...c) { this.kids.push(...c); },
    prepend(c) { this.kids.unshift(c); },
    addEventListener() {},
    classList: { add() {}, toggle() {} },
    style: {},
    set textContent(v) { this._text = v; },
    get textContent() { return this._text || ''; },
  });
  const ctx = {
    el: node,
    btn: (label, cls, handler, title) => {
      const n = node('button', { class: cls, title });
      n.label = label; n.handler = handler;
      buttons.push(n);
      return n;
    },
    planAmount: (v) => String(v ?? '—'),
    planUnitText: () => 'Token',
    planLeftText: () => '',
    run: async (action, extra) => { runs.push({ action, extra }); return { ok: true, msg: 'ok' }; },
    invoke: async () => ({ ok: true }),
    askConfirm: async () => true,
    openPlanModal: () => {},
    refreshPlan: async () => {},
    planBusy: new Set(),
    console,
  };
  vm.createContext(ctx);
  vm.runInContext(slice, ctx);
  ctx.planCard(plan);
  return { buttons, runs };
}

const webPlan = {
  id: 'p-1', product: 'LongCat 龙猫', name: 'Token 资源包', unit: 'tokens',
  packs: [], source: { kind: 'web', url: 'https://longcat.chat/api/x', last_ok: 0, last_error: '' },
};

test('联网套餐卡片有「登录会话」按钮，点它走 plans_login_open', async () => {
  const { buttons, runs } = harness(webPlan);
  const login = buttons.find((b) => b.label === '登录会话');
  assert.ok(login, '应当有「登录会话」按钮');
  await login.handler();
  assert.equal(runs.length, 1);
  assert.equal(runs[0].action, 'plans_login_open');
  assert.equal(runs[0].extra.id, 'p-1');
});

test('手工登记套餐不出现「登录会话」按钮', () => {
  const { buttons } = harness({ ...webPlan, source: { kind: 'manual' } });
  assert.ok(!buttons.some((b) => b.label === '登录会话'));
});

test('401 提示指向驾驶舱登录而不是手抄 Cookie', () => {
  const plansSrc = fs.readFileSync(path.join(__dirname, '../src-tauri/src/plans.rs'), 'utf8');
  assert.ok(!/重新从浏览器抄一次 Cookie/.test(plansSrc), '401 文案不应再让用户手抄 Cookie');
  assert.ok(/登录会话/.test(plansSrc), '401 文案应指向「登录会话」入口');
});