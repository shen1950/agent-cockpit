const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

/* 套餐「刷新额度」的交互守卫（2026-12-01 评审遗留）。钉住五件事：
   ① 连点只发一次请求，按钮当场禁用并变「读取中…」，完成后恢复；
   ② 完成后强制取一趟新状态（不复用刷新前发出的在途请求），并登记手动尝试时刻；
   ③ 请求永不返回时，看门狗到点放行按钮与页面，不许整页卡死在「读取中」；
   ④ 指针按在套餐页期间不重建（4 秒轮询的清空重建会吃掉按下与抬起之间的那次点击）；
   ⑤ 自动同步跳过正在手动刷新的那份，避免两路并发抓同一份后报「已丢弃旧读取结果」。
   全部在 vm 里跑真实源码切片，不起浏览器。 */

const src = fs.readFileSync(path.join(__dirname, '../ui/app.js'), 'utf8');

function slice(startMarker, endMarker) {
  const s = src.indexOf(startMarker);
  const e = src.indexOf(endMarker, s);
  assert.ok(s >= 0 && e > s, `找不到切片：${startMarker}`);
  return src.slice(s, e);
}

const regionGuards = slice('let planAutoSyncLock = false;', 'const planUnitText');
const regionAutoSync = slice('async function autoSyncPlans(plans) {', 'function renderPlans(d)');

function makeCtx(overrides = {}) {
  const listeners = { doc: {}, win: {} };
  const timers = [];
  const loadCalls = [];
  const ctx = {
    document: { addEventListener: (ev, fn) => { (listeners.doc[ev] ||= []).push(fn); } },
    window: { addEventListener: (ev, fn) => { (listeners.win[ev] ||= []).push(fn); } },
    setTimeout: (fn, ms) => { timers.push({ fn, ms, cleared: false }); return timers.length; },
    clearTimeout: (id) => { if (timers[id - 1]) timers[id - 1].cleared = true; },
    console: { info() {}, warn() {} },
    Date,
    run: async () => ({ ok: true, msg: '读到 1 笔资源包' }),
    load: async (...args) => { loadCalls.push(args); return true; },
    invoke: async () => ({ ok: true }),
    $: () => null,
    ...overrides,
  };
  vm.createContext(ctx);
  // 两段切片拼成同一个脚本，let/const 的詞法作用域才连得起来；末尾只导出测试要用的把手。
  vm.runInContext(regionGuards + '\n' + regionAutoSync + `
    globalThis.__t = {
      planBusy, planLastAutoTry, autoSyncPlans,
      refreshPlan: typeof refreshPlan === 'function' ? refreshPlan : null,
      plansRenderable: typeof plansRenderable === 'function' ? plansRenderable : null,
      watchdogMs: typeof PLAN_FETCH_WATCHDOG_MS === 'number' ? PLAN_FETCH_WATCHDOG_MS : null,
      get press() { return typeof planPress === 'boolean' ? planPress : false; },
      get lock() { return planAutoSyncLock; },
    };
  `, ctx);
  return { ctx, t: ctx.__t, listeners, timers, loadCalls };
}

const fakeBtn = () => ({ disabled: false, lastChild: { nodeValue: '刷新额度' } });
const webPlan = (id = 'p-1') => ({ id, product: 'LongCat 龙猫', source: { kind: 'web', last_ok: 0 } });

test('refreshPlan 互斥：连点只发一次请求，按钮当场进入读取中态', async () => {
  const calls = [];
  let resolveRun;
  const { t } = makeCtx({ run: (action, extra) => { calls.push(extra); return new Promise((r) => { resolveRun = r; }); } });
  assert.equal(typeof t.refreshPlan, 'function', 'refreshPlan 应当存在');
  const b = fakeBtn();
  const p = webPlan();
  const first = t.refreshPlan(p, b);
  const second = t.refreshPlan(p, b);
  assert.equal(calls.length, 1, '第二次点击不该再发请求');
  assert.equal(b.disabled, true);
  assert.equal(b.lastChild.nodeValue, '读取中…');
  assert.equal(t.planBusy.has(p.id), true);
  resolveRun({ ok: true, msg: '读到 1 笔资源包' });
  await Promise.all([first, second]);
  assert.equal(b.disabled, false);
  assert.equal(b.lastChild.nodeValue, '刷新额度');
  assert.equal(t.planBusy.has(p.id), false);
});

test('完成后强制新鲜 load(true,true)，并登记手动尝试时刻抑制自动同步', async () => {
  const { t, loadCalls } = makeCtx();
  assert.equal(typeof t.refreshPlan, 'function');
  const p = webPlan();
  await t.refreshPlan(p, fakeBtn());
  assert.deepEqual(loadCalls.at(-1), [true, true], '完成后要等旧在途请求落地再取新快照');
  assert.ok(t.planLastAutoTry.get(p.id) > 0, '手动刷过要登记时刻，自动同步别紧接着再抓');
});

test('run 意外抛错也恢复按钮与 busy', async () => {
  const { t } = makeCtx({ run: async () => { throw new Error('boom'); } });
  assert.equal(typeof t.refreshPlan, 'function');
  const b = fakeBtn();
  const p = webPlan();
  await assert.rejects(() => t.refreshPlan(p, b));
  assert.equal(b.disabled, false);
  assert.equal(b.lastChild.nodeValue, '刷新额度');
  assert.equal(t.planBusy.has(p.id), false);
});

test('看门狗：请求永不返回时到点放行按钮与页面', async () => {
  const { t, timers } = makeCtx({ run: () => new Promise(() => {}) });
  assert.equal(typeof t.refreshPlan, 'function');
  const b = fakeBtn();
  const p = webPlan();
  t.refreshPlan(p, b);
  assert.equal(t.planBusy.has(p.id), true);
  const wd = timers.find((x) => !x.cleared);
  assert.ok(wd, '应当挂了一个看门狗定时器');
  assert.equal(wd.ms, t.watchdogMs);
  assert.ok(t.watchdogMs >= 30000 && t.watchdogMs <= 60000, '看门狗要盖过后端最坏耗时又不至于太久');
  wd.fn();
  assert.equal(t.planBusy.has(p.id), false, '看门狗到点必须放行，否则整页永不重建');
  assert.equal(b.disabled, false);
  assert.equal(b.lastChild.nodeValue, '刷新额度');
});

test('指针按在套餐页期间不重建，抬起后恢复', () => {
  const { t, listeners } = makeCtx();
  assert.equal(typeof t.plansRenderable, 'function');
  assert.equal(t.plansRenderable(), true);
  const down = listeners.doc.pointerdown?.[0];
  const up = listeners.win.pointerup?.[0];
  assert.ok(down && up, '应当注册了 pointerdown/pointerup 守卫');
  down({ target: { closest: (sel) => (sel === '#view-plans' ? {} : null) } });
  assert.equal(t.press, true);
  assert.equal(t.plansRenderable(), false, '按着的时候轮询不许清空重建');
  up();
  assert.equal(t.press, false);
  assert.equal(t.plansRenderable(), true);
  down({ target: { closest: () => null } });
  assert.equal(t.plansRenderable(), true, '按在别的页面不影响套餐页');
});

test('手动刷新在飞时 plansRenderable 为 false', async () => {
  let resolveRun;
  const { t } = makeCtx({ run: () => new Promise((r) => { resolveRun = r; }) });
  assert.equal(typeof t.refreshPlan, 'function');
  const done = t.refreshPlan(webPlan(), fakeBtn());
  assert.equal(t.plansRenderable(), false);
  resolveRun({ ok: true });
  await done;
  assert.equal(t.plansRenderable(), true);
});

test('autoSyncPlans 跳过正在手动刷新的那份', async () => {
  const fetched = [];
  const { t } = makeCtx({ invoke: async (cmd, args) => { fetched.push(args.payload.id); return { ok: true }; } });
  const busy = webPlan('p-busy');
  const idle = webPlan('p-idle');
  t.planBusy.add(busy.id);
  await t.autoSyncPlans([busy, idle]);
  assert.deepEqual(fetched, ['p-idle'], '正在手动刷新的不该被自动同步再抓一遍');
});

test('render 与导航点击都走 plansRenderable 守卫', () => {
  assert.match(src, /S\.view === 'plans' && plansRenderable\(\)/, '4 秒轮询的套餐重建要过守卫');
  assert.match(src, /planSel = id; if \(plansRenderable\(\)\) renderPlans\(S\.data\);/, '导航点击不许绕过守卫直接重建');
});