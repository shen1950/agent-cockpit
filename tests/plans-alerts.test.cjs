const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

/* 订阅套餐（百炼 Token Plan / 龙猫资源包）要进同一套临期提醒。
   这个文件钉住四件事：
     ① 套餐的逐笔资源包会被摊成和账号额度同样的行（徽章、弹窗、托盘都靠它）；
     ② 已经用光的那几笔不再催（和账号额度同一个口径）；
     ③ 联网来源超过 8 小时没读成（stale）时整份不催——拿旧数字催"还有 2 天"比不提醒更糟；
     ④ 到期日离得远的、没有到期日的，都不进来。 */
function load() {
  const source = fs.readFileSync(path.join(__dirname, '../ui/expiry-alerts.js'), 'utf8');
  const ctx = {};
  vm.createContext(ctx);
  vm.runInContext(source, ctx);
  return ctx.ExpiryAlerts;
}

const pad = (n) => String(n).padStart(2, '0');
/** 从今天往后 n 天 23:59（本地），格式与 agenthub 一致 */
function dayAhead(n) {
  const d = new Date();
  d.setDate(d.getDate() + n);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} 23:59`;
}

function pack(over = {}) {
  return {
    label: '赠送 500 万', total: 10000000, used: 1732600, left: 8267400,
    unit: 'tokens', expires_on: dayAhead(3), expired: false, days_left: 3,
    ...over,
  };
}

function plan(over = {}) {
  return {
    id: 'p-1', product: 'LongCat 龙猫', account: 'rl19…', name: 'Token 资源包',
    unit: 'tokens', packs: [pack()], stale: false, source: { kind: 'manual' },
    live_count: 1, expired_count: 0,
    ...over,
  };
}

const state = (plans) => ({
  settings: { quota: { warn_days: 30 } },
  apps: [], instances: [], plans: { plans },
});

test('套餐资源包会进临期提醒，口径与账号额度一致', () => {
  const { collect } = load();
  const rows = collect(state([plan()]));
  assert.equal(rows.length, 1);
  const row = rows[0];
  assert.equal(row.type, '订阅套餐');
  assert.equal(row.app, 'LongCat 龙猫 · Token 资源包');
  assert.equal(row.account, 'rl19…');
  assert.equal(row.amount, 8267400);
  assert.equal(row.unit, 'token');
  assert.equal(row.status, '3 天后过期');
  assert.equal(row.expired, false);
  assert.equal(row.key.includes('plan'), true);
});

test('用光的那一笔可查看，但不触发七天弹窗', () => {
  const { collect, shouldNotify } = load();
  const rows = collect(state([plan({ packs: [pack({ left: 0, used: 10000000 })] })]));
  assert.equal(rows.length, 1);
  assert.equal(rows.some(shouldNotify), false);
  assert.equal(collect(state([plan()])).some(shouldNotify), true);
});

test('不同批次的同名同额包分别提醒，刷新消费后保留隐藏标识', () => {
  const { collect } = load();
  const rows = left => collect(state([plan({ packs: [pack({ resource_id: 'a', left }),
    pack({ resource_id: 'b' })] })]));
  assert.equal(rows(80).length, 2);
  assert.deepEqual(rows(80).map(r => r.key), rows(10).map(r => r.key));
});

test('联网来源没读成的整份不催', () => {
  const { collect } = load();
  const p = plan({ stale: true, source: { kind: 'web' } });
  assert.equal(collect(state([p])).length, 0);
});

test('旧台账缺少批次 ID 时两笔同名同额额度仍分别显示', () => {
  const { collect } = load();
  const rows = collect(state([plan({ packs: [pack({ left: 2 }), pack({ left: 6 })] })]));
  assert.equal(rows.length, 2);
  assert.notEqual(rows[0].key, rows[1].key);
});

test('卡片和提醒都按本地日末解释纯日期', () => {
  const { expiry } = load();
  const source = fs.readFileSync(path.join(__dirname, '../ui/app.js'), 'utf8');
  const start = source.indexOf('function planLeftText(');
  const end = source.indexOf('function planCard(', start);
  const today = new Date(2026, 10, 23, 12);
  const context = { ExpiryAlerts: { expiry }, Date: { now: () => +today } };
  vm.runInNewContext(source.slice(start, end), context);
  assert.equal(context.planLeftText('2026-11-23'), '剩 11 小时');
  assert.equal(context.planLeftText('2026-11-22'), '已到期');
});

test('U Plan 卡片区分五小时窗口、周重置和订阅到期', () => {
  const source = fs.readFileSync(path.join(__dirname, '../ui/app.js'), 'utf8');
  const start = source.indexOf('function planCard(');
  const end = source.indexOf('function renderPlans(', start);
  const element = (...args) => ({ args, appendChild(child) { args.push(child); } });
  const context = {
    el: element, btn: element, planAmount: (v) => String(v ?? '—'),
    planUnitText: () => '积分', planLeftText: () => '',
  };
  const percentFormat = source.slice(source.indexOf('function pctTxt('), source.indexOf('function quotaAgg('));
  vm.runInNewContext(percentFormat, context);
  vm.runInNewContext(source.slice(start, end), context);
  const p = plan({
    unit: 'credits', left: 2000, total: 2500, expires_on: '2027-01-31',
    uplan: { tier: 'Free', points_available: false, five_hour_limit: 500,
      five_hour_left: 0, weekly_reset: '3 天', five_hour_reset: '10 分钟' },
    packs: [pack({ label: '本周积分', total: 2500, left: 2000, expires_on: '2027-01-31' })],
  });
  const content = JSON.stringify(context.planCard(p));
  for (const expected of ['本周剩余', '当前不可用', '5 小时', '0 / 500', '3 天', '10 分钟', '2027-01-31']) {
    assert.ok(content.includes(expected), expected);
  }
  for (const inactive of [{ five_hour_inactive: true }, { five_hour_unlimited: true }]) {
    const card = JSON.stringify(context.planCard({ ...p, uplan: inactive }));
    assert.ok(card.includes('5 小时窗口尚未开启，下次调用时开启'));
  }
  assert.ok(!JSON.stringify(context.planCard(plan())).includes('5 小时'));
  const gifts = [
    ['u2-radimed', 474954, 475000, 'Token'], ['u2-asr', 7.99, 8, '小时'],
    ['u2-tts', 0, 40000, '字'], ['u2-ocr', 7375000, 7375000, 'Token'],
    ['u2-ocr-med', null, 7375000, 'Token'],
  ].map(([model, left, total, unit]) => ({ model, left, total, unit }));
  gifts[1].display_left = '8';
  const detail = JSON.stringify(context.planCard({ ...p, uplan: { ...p.uplan, gifts } }));
  for (const expected of ['5 小时限额', '每周限额', '剩余 80%', '剩余 0%', '赠送模型额度',
    ...gifts.map(g => g.model), '474,954 Token', '剩 8 小时', '剩 0 字', '剩 — Token']) {
    assert.ok(detail.includes(expected), expected);
  }
  assert.ok(content.includes('点「刷新额度」更新模型额度'));
  const widths = card => Array.from(JSON.stringify(card).matchAll(/"style":"width:([\d.]+)%"/g),
    match => Number(match[1]));
  // 5 小时用尽(剩 0%)、周额度剩 80%，随后依次是五个模型（缺数的最后一行不画条）。
  const actual = widths(context.planCard({ ...p, uplan: { ...p.uplan, gifts } }));
  const expected = [0, 80, 474954 / 475000 * 100, 7.99 / 8 * 100, 0, 100];
  assert.equal(actual.length, expected.length);
  actual.forEach((value, index) => assert.ok(Math.abs(value - expected[index]) < 1e-9));
  const free = context.planCard({ ...p, left: 2486.16, total: 2500, uplan: { five_hour_inactive: true } });
  const [inactiveWidth, weeklyWidth] = widths(free);
  assert.equal(inactiveWidth, 100);
  assert.ok(Math.abs(weeklyWidth - 99.4464) < 1e-9);
  assert.ok(JSON.stringify(free).includes('剩余 99.45%'));
  const expired = context.planCard({ ...p, left: 0, total: null, packs: [
    pack({ resource_id: 'uplan-weekly', expired: true, left: 2000, total: 2500 }),
  ] });
  assert.ok(JSON.stringify(expired).includes('订阅已到期 · 以下为上次同步的历史额度'));
});

test('到期日太远、没有到期日都不进提醒', () => {
  const { collect } = load();
  const far = plan({ packs: [pack({ expires_on: dayAhead(90), days_left: 90 })] });
  const none = plan({ id: 'p-2', packs: [pack({ expires_on: '' })] });
  assert.equal(collect(state([far, none])).length, 0);
});

test('已过期的那一笔仍然出现，状态写清是哪天', () => {
  const { collect } = load();
  const rows = collect(state([plan({ packs: [pack({ expires_on: dayAhead(-1), expired: true })] })]));
  assert.equal(rows.length, 1);
  assert.equal(rows[0].expired, true);
  assert.equal(rows[0].status, '昨天已过期');
});
