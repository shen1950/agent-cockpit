const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

function api(globals = {}) {
  const file = path.join(__dirname, '../ui/expiry-alerts.js');
  assert.ok(fs.existsSync(file), '到期提醒数据模块尚未实现');
  const context = vm.createContext({ Date, Map, Set, JSON, Number, console, ...globals });
  vm.runInContext(fs.readFileSync(file, 'utf8'), context);
  return context.ExpiryAlerts;
}
const now = new Date(2026, 10, 22, 20, 41);
const item = (id, expires, extra = {}) => ({ resource_id: id, label: '平台赠送',
  expires_on: expires, left: 100, total: 100, unit: 'credits', ...extra });
const state = (items, quota = {}, settings = {}) => ({
  apps: [{ id: 'qoder', name: 'Qoder' }],
  settings: { quota: { warn_days: 30 }, ...settings },
  instances: [{ app: 'qoder', name: '测试账号', quota: {
    user_id: 'user-a', left: 900, stale: false, detail_stale: false,
    groups: [{ name: '平台奖励积分', gid: 'bonus', unit: 'credits', items }], ...quota,
  } }], alerts: [],
});
const plain = value => JSON.parse(JSON.stringify(value));

test('无厂商 ID 的同名批次可分别隐藏，改名和消费后仍认得原批次', () => {
  const mod = api();
  const batch = date => item('', date, { iid: 'i:平台奖励积分:平台赠送', orig: '平台赠送' });
  const first = batch('2026-11-23'), second = batch('2026-11-24');
  const rows = mod.collect(state([first, second, { ...first }]), now);
  assert.equal(rows.length, 2);
  const hidden = mod.createHiddenStore({ getItem: () => null, setItem() {} });
  hidden.hide(rows[0].key);
  const refreshed = mod.collect(state([second, { ...first, left: 15, label: '别名' }]), now);
  assert.deepEqual(plain(refreshed.map(row => hidden.has(row.key))), [true, false]);
});

test('整组手填日期只报一次组汇总，同时保留窗口内每个真实额度包', () => {
  const group = { name: '奖励', gid: 'g:奖励', left: 30, expires_left: 30, expires_manual: true,
    expires: '2026-11-23', manual_expires_on: '2026-11-23', items: [
      item('history', '2026-11-21', { voided: 5 }), item('later', '2027-01-01'),
      item('also-live', '2026-11-24'),
    ] };
  const collect = g => api().collect(state([], { groups: [g] }), now);
  assert.deepEqual(plain(collect(group).map(r => [r.expires, r.amount, r.summary])), [
    ['2026-11-21', 5, false], ['2026-11-23', 30, true], ['2026-11-24', 100, false],
  ]);
  const itemOnly = { ...group, manual_expires_on: null, items: [
    item('edited', '2026-11-23', { expires_manual: true }), item('next', '2026-11-24'),
  ] };
  assert.deepEqual(plain(collect(itemOnly).map(r => r.resourceId)), ['edited', 'next']);
});

test('明细过旧时采用最新的账号汇总，历史保留来源，串号和陈旧汇总不升级为新鲜', () => {
  const quota = { detail_stale: true, expires_on: '2026-11-23', left: 40, total: 100 };
  const data = state([item('old', '2026-11-21', { voided: 5 }), item('overlap', '2026-11-23'),
    item('other-date', '2026-11-24')], quota);
  const q = data.instances[0].quota;
  q.groups[0].unit = 'tokens';
  const collect = () => api().collect(data, now);
  const rows = collect();
  assert.deepEqual(plain(rows.filter(r => !r.summary).map(r => [r.resourceId, r.fresh])), [
    ['old', false], ['overlap', false], ['other-date', false],
  ]);
  assert.deepEqual(plain(rows.filter(r => r.summary).map(r => [r.amount, r.fresh, r.unit])), [[40, true, 'token']]);
  for (const flag of ['stale', 'bound_mismatch']) {
    q[flag] = true;
    assert.ok(collect().every(row => !row.fresh));
    q[flag] = false;
  }
  q.expires_on = '';
  assert.ok(collect().every(row => !row.fresh && !row.summary));
});

test('顶栏按红色提醒天数标红，保留今天已过期的提示', () => {
  const source = fs.readFileSync(path.join(__dirname, '../ui/app.js'), 'utf8');
  const render = source.slice(source.indexOf('function renderAlerts('), source.indexOf('let expWarnedOn'));
  const chip = { classList: { toggle(name, value) { chip[name] = value; } }, querySelector: () => ({}) };
  const visible = [{ dayOffset: 3, expired: false, group: 'later' }];
  const ctx = { expiryAlerts: { update: () => ({ visible, hiddenCount: 0 }) }, $: () => chip,
    win: { setTitle() {} }, warnExpiring() {} };
  vm.runInNewContext(render, ctx);
  for (const [threshold, expected] of [[2, false], [3, true], [7, true]]) {
    ctx.renderAlerts({ settings: { quota: { danger_days: threshold } } });
    assert.equal(chip.danger, expected);
  }
  visible[0] = { dayOffset: 0, expired: true, group: 'expired-today' };
  ctx.renderAlerts({});
  assert.equal(chip.danger, true);
  visible[0] = { dayOffset: -1, expired: true, group: 'yesterday' };
  ctx.renderAlerts({});
  assert.equal(chip.danger, false);
});

test('跨 Agent 可单独或同时折叠已过期和未过期已用完的包', () => {
  let instant = now.getTime(), tick;
  class Clock extends Date {
    constructor(...args) { super(...(args.length ? args : [instant])); }
    static now() { return instant; }
  }
  const elements = new Map();
  function el(tag, attrs, ...children) {
    const node = { ...attrs, children, dataset: {}, textContent: children[0],
      setAttribute(k, v) { this[k] = v; }, appendChild(child) { this.children.push(child); },
      replaceChildren(...kids) { this.children = kids; }, focus() {}, addEventListener() {},
      querySelectorAll() { return []; },
    };
    for (const cls of (attrs.class || '').split(' ')) elements.set(cls, node);
    return node;
  }
  const mod = api({ Date: Clock, document: { body: { appendChild() {} }, addEventListener() {} },
    setInterval(fn) { tick = fn; return 1; }, clearInterval() {} });
  const data = state([item('past', '2026-11-21', { voided: 8 }),
    item('live', '2026-11-22 20:41:01'), item('spent', '2026-11-23', { left: 0, expired: true })]);
  const unknown = item('unknown', '2026-11-24', { left: null, used: null });
  data.instances.push({ app: 'workbuddy', name: '示例', quota: { credits: [unknown] } });
  const storage = new Map();
  const createAlerts = () => mod.create({ el, storage: { getItem: k => storage.get(k), setItem: (k,v) => storage.set(k,v) },
    notify() {}, onChange() {} });
  const alerts = createAlerts();
  alerts.update(data);
  alerts.open();
  const body = elements.get('expiry-scroll');
  const expired = elements.get('expiry-fold-expired'), spent = elements.get('expiry-fold-spent');
  const keys = () => (body.children[0].children || []).filter(n => n.role === 'listitem')
    .map(n => JSON.parse(n.data.key)[2]);
  assert.deepEqual(keys(), ['live', 'unknown']);
  assert.equal(expired['aria-expanded'], 'false');
  assert.equal(spent['aria-expanded'], 'false');
  expired.onclick();
  alerts.close();
  alerts.open();
  assert.deepEqual(keys(), ['past', 'live', 'unknown']);
  spent.onclick();
  assert.deepEqual(keys(), ['past', 'live', 'spent', 'unknown']);
  spent.onclick();
  assert.deepEqual(keys(), ['past', 'live', 'unknown']);
  spent.onclick();
  expired.onclick();
  assert.deepEqual(keys(), ['live', 'spent', 'unknown']);
  spent.onclick();
  assert.equal(spent['aria-expanded'], 'false');
  assert.equal(expired['aria-expanded'], 'false');
  assert.deepEqual(keys(), ['live', 'unknown']);
  assert.equal(alerts.visible().length, 4);
  instant += 1000;
  tick();
  assert.deepEqual(keys(), ['unknown']);
  unknown.left = 0;
  alerts.update(data);
  assert.deepEqual(keys(), []);
  assert.equal(expired.textContent, '展开已过期（2）');
  assert.equal(spent.textContent, '展开已用完（2）');
  assert.equal(storage.size, 0);
  spent.onclick();
  assert.deepEqual(keys(), ['spent', 'unknown']);
  expired.onclick();
  assert.deepEqual(keys(), ['past', 'live', 'spent', 'unknown']);
  elements.get('expiry-row-action').onclick(); // 单独隐藏最后一笔
  expired.onclick();
  spent.onclick();
  const hiddenButton = elements.get('expiry-hidden-toggle');
  hiddenButton.onclick();
  assert.deepEqual(keys(), ['unknown']);
  hiddenButton.onclick();
  assert.deepEqual(keys(), []);
  expired.onclick();
  spent.onclick();
  assert.deepEqual(keys(), ['past', 'live', 'spent']);
  alerts.close();
  const restarted = createAlerts();
  restarted.update(data);
  restarted.open();
  assert.equal(elements.get('expiry-fold-expired')['aria-expanded'], 'false');
  assert.equal(elements.get('expiry-fold-spent')['aria-expanded'], 'false');
  restarted.close();
});

test('订阅套餐仍在有效期内的零余额包可以展开查看', () => {
  const data = { plans: [{ id: 'test-plan', packs: [{ label: '已用完', expires_on: '2026-11-23', left: 0 }] }] };
  const rows = api().collect(data, now);
  assert.deepEqual(plain(rows.map(row => [row.label, row.expired, row.amount])), [['已用完', false, 0]]);
});

test('217 条倒计时每次 tick 只读取各状态文本一次', () => {
  let tick, reads = 0;
  class Clock extends Date {
    constructor(...args) { super(...(args.length ? args : [now.getTime()])); }
    static now() { return now.getTime(); }
  }
  function el(tag, attrs, ...children) {
    let label = children[0];
    return { ...attrs, dataset: {}, setAttribute() {}, addEventListener() {},
      focus() {}, appendChild() {}, replaceChildren() {},
      get textContent() { if (attrs.class?.includes('expiry-state')) reads++; return label; },
      set textContent(value) { label = value; },
    };
  }
  const mod = api({ Date: Clock, document: { body: { appendChild() {} }, addEventListener() {} },
    setInterval(fn) { tick = fn; return 1; }, clearInterval() {} });
  const alerts = mod.create({ el, storage: { getItem: () => null }, notify() {}, onChange() {} });
  alerts.update(state(Array.from({ length: 217 }, (_, i) => item(String(i), '2026-11-23'))));
  alerts.open();
  reads = 0;
  tick();
  assert.equal(reads, 217);
  alerts.close();
});

test('按自然日保留昨天整天，区分今天、明天、后续到期并按时间排序', () => {
  const rows = api().collect(state([
    item('late', '2026-11-25 16:24'), item('tomorrow', '2026-11-23 00:00'),
    item('yesterday-end', '2026-11-21 23:59:59', { voided: 30 }),
    item('today-past', '2026-11-22 19:00', { voided: 8 }),
    item('yesterday-start', '2026-11-21 00:00', { voided: 10 }),
    item('today-next', '2026-11-22 21:00'), item('day2', '2026-11-24 00:00'),
    item('old', '2026-11-20 23:59:59', { voided: 40 }),
  ]), now);
  assert.deepEqual(plain(rows.map(r => [r.resourceId, r.group])), [
    ['yesterday-start', 'yesterday'], ['yesterday-end', 'yesterday'],
    ['today-past', 'expired-today'], ['today-next', 'today'], ['tomorrow', 'tomorrow'],
    ['day2', 'later'], ['late', 'later'],
  ]);
  assert.deepEqual(plain(rows.map(r => r.status)), [
    '昨天已过期', '昨天已过期', '今天已过期', '今天将过期', '1 天后过期', '2 天后过期', '3 天后过期',
  ]);
});

test('同一到期时间的账号额度和订阅包跨午夜一起从明天转为今天', () => {
  const pack = item('cross-midnight', '2026-11-26 01:50');
  const data = { ...state([pack]), plans: [{ id: 'subscription', packs: [pack] }] };
  const groupsAt = time => plain(api().collect(data, time).map(row => row.group));
  assert.deepEqual(groupsAt(new Date(2026, 10, 24, 23, 59)), ['later', 'later']);
  assert.deepEqual(groupsAt(new Date(2026, 10, 25, 23, 59)), ['tomorrow', 'tomorrow']);
  assert.deepEqual(groupsAt(new Date(2026, 10, 26, 0, 0)), ['today', 'today']);
});

test('到期瞬间属于已过期，午夜后原昨天退出提醒而不是删除原数据', () => {
  const data = state([item('edge', '2026-11-22 20:41'), item('old', '2026-11-21 00:00', { voided: 9 })]);
  const before = JSON.stringify(data);
  assert.equal(api().collect(data, now).find(r => r.resourceId === 'edge').group, 'expired-today');
  const afterMidnight = api().collect(data, new Date(2026, 10, 23, 0, 0));
  assert.deepEqual(plain(afterMidnight.map(r => [r.resourceId, r.group])), [['edge', 'yesterday']]);
  assert.equal(JSON.stringify(data), before);
});

test('仅有日期的包在当天结束前仍有效，非法日期不滚动到下月', () => {
  const rows = api().collect(state([
    item('date-only', '2026-11-22'), item('invalid', '2026-11-31 12:00'),
    item('unknown', '未给出'), item('unlimited', '无限期'),
  ]), now);
  assert.equal(rows.length, 1);
  assert.equal(rows[0].status, '今天将过期');
  assert.equal(rows[0].dateOnly, true);
});

test('金额取本笔剩余而非整个分组余额，并保留大额 token 单位', () => {
  const rows = api().collect(state([
    item('points', '2026-11-23 00:00', { left: 616.29, total: 1000 }),
    item('tokens', '2026-11-23 09:00', { left: 414062629, unit: 'tokens' }),
  ]), now);
  assert.equal(rows[0].amount, 616.29);
  assert.equal(rows[1].amount, 414062629);
  assert.equal(rows[1].unit, 'token');
  assert.equal(rows[0].unit, '积分');
});

test('优先官方作废数量，台账和未结算的余额只当过期前记录', () => {
  const rows = api().collect(state([
    item('official', '2026-11-21 00:00', { voided: 17, left: 0, total: 1000 }),
    item('ledger', '2026-11-21 02:00', { from_ledger: true, voided: null, left: 43 }),
    item('unsettled', '2026-11-22 19:00', { voided: null, left: 12 }),
  ]), now);
  assert.equal(rows[0].amount, 17);
  assert.equal(rows[0].amountKind, 'voided');
  assert.equal(rows[1].amount, 43);
  assert.equal(rows[1].amountKind, 'snapshot');
  assert.equal(rows[2].amount, 12);
  assert.equal(rows[2].amountKind, 'snapshot');
});

test('从昨天零点到未来窗口末日都展示实际包，包括零余额、已用尽、零作废', () => {
  const data = state([
    item('too-old', '2026-11-20 23:59:59', { left: 0 }),
    item('no-loss', '2026-11-21 00:00:00', { left: 0, voided: 0 }),
    item('spent', '2026-11-22 00:00:00', { left: 0, used: 100 }),
    item('flagged', '2026-11-23', { expired: true, ended_on: '2026-11-20 15:00', left: 0 }),
    item('empty', '2026-11-25 23:59:59', { left: 0 }),
    item('too-late', '2026-11-26 00:00:00', { left: 0 }),
    item('spec', '2026-11-23', { spec: true }),
  ], {}, { quota: { warn_days: 3 } });
  assert.deepEqual(plain(api().collect(data, now).map(r => [r.resourceId, r.amount])), [
    ['no-loss', 0], ['spent', 0], ['flagged', 0], ['empty', 0],
  ]);
});

test('WorkBuddy 成长计划奖励在到期前、到期时和次日持续显示已用 9、剩余 0', () => {
  const data = state([item('growth', '2026-11-23 18:05', {
    label: '成长计划奖励', ended_on: '2026-11-22 16:14', used: 9, total: 9, left: 0,
  })]);
  const alerts = api();
  for (const [time, group] of [[new Date(2026, 10, 23, 13), 'today'],
    [new Date(2026, 10, 23, 18, 5), 'expired-today'], [new Date(2026, 10, 24, 23, 59, 59), 'yesterday']]) {
    assert.deepEqual(plain(alerts.collect(data, time).map(r => [r.group, r.used, r.total, r.amount])),
      [[group, 9, 9, 0]]);
  }
  assert.equal(alerts.collect(data, new Date(2026, 10, 25)).length, 0);
});

test('缺少逐笔余额不会用发放总额补成确数', () => {
  const row = api().collect(state([item('unknown', '2026-11-23', { left: null, total: 10000 })]), now)[0];
  assert.equal(row.amount, null);
  assert.equal(row.amountKind, 'unknown');
});

test('沿用提醒天数设置，不因显示历史而放宽未来窗口', () => {
  const rows = api().collect(state([
    item('d3', '2026-11-25'), item('d4', '2026-11-26'),
    item('past', '2026-11-21', { voided: 8 }),
  ], {}, { quota: { warn_days: 3 } }), now);
  assert.deepEqual(plain(rows.map(r => r.resourceId)), ['past', 'd3']);
});

test('未刷新数据照常显示最近余额，只标待刷新而不进入自动提醒', () => {
  const rows = api().collect(state([item('stale', '2026-11-23')], { stale: true }), now);
  assert.equal(rows[0].fresh, false);
  assert.equal(rows[0].amount, 100);
  assert.equal(rows[0].amountKind, 'remaining');
});

test('明细陈旧与账号身份不匹配仍显示余额，但标为数据待刷新', () => {
  for (const flags of [{ detail_stale: true }, { bound_mismatch: true }]) {
    const row = api().collect(state([item('stale', '2026-11-23')], flags), now)[0];
    assert.equal(row.fresh, false);
    assert.equal(row.amount, 100);
  }
});

test('账号卡隐藏是总开关：临期提醒跟着藏（她 2026-12-01）', () => {
  const data = state([item('visible', '2026-11-23')]);
  data.instances.push({
    app: 'qoder', name: '藏起来的号', hidden: true,
    quota: { user_id: 'user-b', left: 500, stale: false, detail_stale: false,
      groups: [{ name: '平台奖励积分', gid: 'bonus-b', unit: 'credits',
        items: [item('hidden-one', '2026-11-24')] }] },
  });
  // 「实例卡片隐藏了其他都隐藏」：藏掉账号卡，它的临期提醒也不出现
  assert.deepEqual(plain(api().collect(data, now).map(r => r.resourceId)), ['visible']);
  // 反过来不成立：只藏临期那一笔（localStorage）不会影响账号卡，见下面 createHiddenStore 用例
});

test('有明细时不重复加入credits和分组汇总，无明细时保留汇总来源', () => {
  const detailed = state([item('one', '2026-11-23')], { credits: [item('dup', '2026-11-23')] });
  assert.equal(api().collect(detailed, now).length, 1);
  const buckets = state([], { groups: [], credits: [item('bucket', '2026-11-23', { category: '签到' })] });
  assert.equal(api().collect(buckets, now)[0].type, '签到');
  const total = state([], { groups: [], credits: [], expires_on: '2026-11-23', left: 60 });
  const rows = api().collect(total, now);
  assert.equal(rows.length, 1);
  assert.equal(rows[0].amount, 60);
  assert.equal(rows[0].summary, true);
});

test('同刻同额但不同资源ID的包不合并，重复的同一ID只显示一次', () => {
  const rows = api().collect(state([
    item('a', '2026-11-23'), item('b', '2026-11-23'), item('a', '2026-11-23'),
  ]), now);
  assert.equal(rows.length, 2);
  assert.notEqual(rows[0].key, rows[1].key);
});

test('消费、分类改名、账号显示名变更不使隐藏失效，新批次不会被误隐藏', () => {
  const mod = api();
  const original = state([item('same', '2026-11-23')]);
  const changed = state([item('same', '2026-11-23', { left: 65 }), item('new', '2026-11-24')]);
  changed.instances[0].name = '改过名字的账号';
  changed.instances[0].quota.groups[0].name = '自定义分类';
  const first = mod.collect(original, now)[0];
  const rows = mod.collect(changed, now);
  assert.equal(rows[0].key, first.key);
  assert.notEqual(rows[1].key, first.key);
  assert.notEqual(mod.collect(state([item('same', '2026-11-23')], { user_id: 'user-b' }), now)[0].key, first.key);
});

test('跨夏令时依然按自然日分组，不用24小时取整误算天数', () => {
  const rows = api().collect(state([item('dst', '2026-03-09 00:30')]), new Date(2026, 2, 8, 0, 30));
  assert.equal(rows[0].dayOffset, 1);
  assert.equal(rows[0].group, 'tomorrow');
});

test('隐藏和恢复跨重新加载持久化，不修改积分数据', () => {
  const memory = new Map();
  const storage = { getItem: k => memory.get(k) ?? null, setItem: (k, v) => memory.set(k, v) };
  const mod = api();
  const rows = mod.collect(state([item('a', '2026-11-23'), item('b', '2026-11-24')]), now);
  const hidden = mod.createHiddenStore(storage);
  hidden.hide(rows[0].key);
  const reloaded = mod.createHiddenStore(storage);
  assert.equal(reloaded.has(rows[0].key), true);
  assert.equal(reloaded.has(rows[1].key), false);
  reloaded.restore(rows[0].key);
  assert.equal(mod.createHiddenStore(storage).has(rows[0].key), false);
  hidden.hide(rows[0].key);
  hidden.clear();
  assert.equal(mod.createHiddenStore(storage).size, 0);
});

test('存储写入失败不能假装隐藏已成功', () => {
  const store = api().createHiddenStore({ getItem: () => null, setItem: () => { throw new Error('quota'); } });
  assert.throws(() => store.hide('a'), /quota/);
  assert.equal(store.has('a'), false);
});

test('本地损坏的隐藏设置不会阻断整个界面', () => {
  const store = api().createHiddenStore({ getItem: () => '{invalid', setItem() {} });
  assert.equal(store.size, 0);
  assert.ok(store.error);
});

const element = (tag, attrs, ...children) => ({ tag, attrs, children: children.flat().filter(value => value != null && value !== false) });
const text = node => typeof node === 'object' ? node.children.map(text).join('') : String(node);

test('未过期额度显示真实已用/总量与待使用余额', () => {
  const mod = api();
  const row = mod.collect(state([item('live', '2026-11-23', { used: 59, total: 100, left: 41 })]), now)[0];
  assert.equal(row.used, 59);
  assert.equal(row.total, 100);
  assert.equal(row.amount, 41);
  const line = mod.usageLine(row, element);
  assert.deepEqual(line.children.map(text), ['已使用 59/100 积分', '剩余 41 积分', '11-23 23:59:59']);
  assert.equal(text(line).includes('（待使用）'), false, '不再附加待使用标注');
  assert.equal(line.children[2].attrs.class, 'expiry-when', '日期与剩余额度同一行');
  assert.equal(line.children[0].children.some(child => child?.tag === 'strong'), false, '已用数不加粗突出');
});

test('光子零点到期，作废分列，旧摊分不能当余额', () => {
  const mod = api();
  const data = state([item('carsi', '2026-11-23 00:00', { unit: '光子', total: 300, used: 39, left: 261 })]);
  const [live] = mod.collect(data, now);
  assert.equal(live.status, '今晚到期');
  assert.equal(live.amount, 261);
  const pack = data.instances[0].quota.groups[0].items[0];
  Object.assign(pack, { voided: 261, left: 0 });
  const [dead] = mod.collect(data, new Date(2026, 10, 23));
  assert.deepEqual(mod.usageLine(dead, element).children.map(text),
    ['已使用 39/300 光子', '过期作废 261 光子', '11-23 00:00:00']);
  Object.assign(pack, { left_alloc: true, used: 300, voided: null });
  const [old] = mod.collect(data, now);
  assert.equal(old.amount, null);
  assert.equal(old.used, null);
});

test('已过期额度斜杠前保留已用数，剩余取作废量而非清零的left', () => {
  const mod = api();
  const row = mod.collect(state([item('dead', '2026-11-21', { used: 59, total: 100, left: 0, voided: 41 })]), now)[0];
  const line = mod.usageLine(row, element);
  assert.deepEqual(line.children.map(text), ['已使用 59/100 积分', '剩余 41 积分', '11-21 23:59:59']);
  assert.equal(text(line).includes('（作废）'), false, '不再附加作废标注');
});

test('只透传已用和总量，不拿余额或作废量编造缺失的已用数', () => {
  const mod = api();
  const row = mod.collect(state([item('missing', '2026-11-23', { used: null, total: 100, left: 41 })]), now)[0];
  assert.equal(row.used, null);
  assert.deepEqual(mod.usageLine(row, element).children.map(text), ['已使用 —/100 积分', '剩余 41 积分', '11-23 23:59:59']);
});

test('历史未结算照常显示余额并标为过期前记录，不再显示醒目的待核实', () => {
  const mod = api();
  const row = mod.collect(state([item('history', '2026-11-21', { used: 59, total: 100, left: 41, from_ledger: true })]), now)[0];
  assert.equal(row.amount, 41);
  assert.equal(row.amountKind, 'snapshot');
  assert.deepEqual(mod.usageLine(row, element).children.map(text), ['已使用 59/100 积分', '剩余 41 积分', '11-21 23:59:59']);
  assert.equal(text(mod.usageLine(row, element)).includes('待核实'), false);
});

test('已用为零和大额token保持原数值与单位，数字用独立元素突出', () => {
  const mod = api();
  const row = mod.collect(state([item('token', '2026-11-23', { used: 0, total: 414062629, left: 414062629, unit: 'token' })]), now)[0];
  const line = mod.usageLine(row, element);
  assert.deepEqual(line.children.map(text), ['已使用 0/414,062,629 token', '剩余 414,062,629 token', '11-23 23:59:59']);
  const strong = node => typeof node === 'object' ? [...(node.tag === 'strong' ? [text(node)] : []), ...node.children.flatMap(strong)] : [];
  assert.deepEqual(strong(line), ['414,062,629']);
});

test('推算的已用值保留来源标记', () => {
  const row = api().collect(state([item('estimate', '2026-11-23', { used: 59, total: 100, left: 41, used_derived: true })]), now)[0];
  assert.equal(row.usageEstimated, true);
});

test('48小时以内显示完整时分秒，超过48小时保留按天提示', () => {
  const mod = api();
  assert.equal(mod.countdownText(now.getTime() + 6599000, now.getTime()), '1小时49分59秒后过期');
  assert.equal(mod.countdownText(now.getTime() + 172800000, now.getTime()), '48小时0分0秒后过期');
  assert.equal(mod.countdownText(now.getTime() + 172800001, now.getTime()), null);
});

test('不足一秒不提前归零，到期后不出现负倒计时', () => {
  const mod = api();
  assert.equal(mod.countdownText(now.getTime() + 1, now.getTime()), '0小时0分1秒后过期');
  assert.equal(mod.countdownText(now.getTime(), now.getTime()), null);
  assert.equal(mod.countdownText(now.getTime() - 1000, now.getTime()), null);
});

test('倒计时每次依据真实时钟重算，页面挂起后不会累积误差', () => {
  const mod = api();
  const end = now.getTime() + 6599000;
  assert.equal(mod.countdownText(end, now.getTime() + 1000), '1小时49分58秒后过期');
  assert.equal(mod.countdownText(end, now.getTime() + 600000), '1小时39分59秒后过期');
});

test('到期时间补齐秒，纯日期沿用日末截止规则', () => {
  const rows = api().collect(state([
    item('minute', '2026-11-23 09:58'), item('second', '2026-11-23 09:58:43'),
    item('date', '2026-11-23'),
  ]), now);
  assert.deepEqual(plain(rows.map(row => row.clock)), ['09:58:00', '09:58:43', '23:59:59']);
});

test('倒计时归零后重读已有数据会转入今天已过期，只保留过期前余额', () => {
  const mod = api();
  const data = state([item('crossing', '2026-11-22 20:41:01', { used: 59, total: 100, left: 41 })]);
  const original = JSON.stringify(data);
  const before = mod.collect(data, now)[0];
  assert.equal(mod.countdownText(before.expiresTime, now.getTime()), '0小时0分1秒后过期');
  const after = mod.collect(data, new Date(now.getTime() + 1000))[0];
  assert.equal(after.status, '今天已过期');
  assert.equal(after.group, 'expired-today');
  assert.equal(after.amount, 41);
  assert.equal(after.amountKind, 'snapshot');
  assert.equal(JSON.stringify(data), original);
});

test('浏览器mock晚于load事件加载也能自动打开预览，深浅主题由预览地址选择', () => {
  const source = fs.readFileSync(path.join(__dirname, '../ui/mock.js'), 'utf8');
  const start = source.indexOf("if (new URLSearchParams(location.search).has('expiry-preview'))");
  const end = source.indexOf('DATA.backups =', start);
  for (const theme of ['light', 'dark']) {
    const timers = [];
    let opened = 0;
    const document = { readyState: 'complete',
      getElementById: id => id === 'tour' ? { hidden: true } : id === 'c-alerts' ? { click() { opened++; } } : {},
    };
    const DATA = { settings: { general: {}, appearance: {} } };
    vm.runInNewContext(source.slice(start, end), { DATA, Date, URLSearchParams, document,
      location: { search: `?expiry-preview=1&theme=${theme}` }, window: { addEventListener() {} },
      setInterval(callback) { timers.push(callback); return 1; }, clearInterval() {}, setTimeout() {},
    });
    assert.equal(timers.length, 1, '初始化不能仅等待已经结束的load事件');
    timers[0]();
    assert.equal(opened, 1);
    assert.equal(DATA.settings.appearance.theme, theme);
  }
});

test('绑定补上或丢失 user_id 后，已隐藏的那笔不会复活（altKey 兜底）', () => {
  const mod = api();
  const memory = new Map();
  const storage = { getItem: k => memory.get(k) ?? null, setItem: (k, v) => memory.set(k, v) };
  const hidden = mod.createHiddenStore(storage);
  // 先没有 user_id：按卡名藏
  const before = mod.collect(state([item('a', '2026-11-23')], { user_id: undefined }), now);
  hidden.hide(before[0].key);
  if (before[0].altKey != null) hidden.hide(before[0].altKey);
  // 后来绑定补上 user_id：主键变了，仍要认得隐藏
  const after = mod.collect(state([item('a', '2026-11-23')]), now);
  assert.notEqual(after[0].key, before[0].key);
  const isHidden = row => hidden.has(row.key) || (row.altKey != null && hidden.has(row.altKey));
  assert.equal(isHidden(after[0]), true);
  // 反向：user_id 在场时藏，之后丢失 user_id 也仍隐藏
  memory.clear();
  const h2 = mod.createHiddenStore(storage);
  const withId = mod.collect(state([item('b', '2026-11-24')]), now);
  h2.hide(withId[0].key);
  if (withId[0].altKey != null) h2.hide(withId[0].altKey);
  const noId = mod.collect(state([item('b', '2026-11-24')], { user_id: undefined }), now);
  assert.equal(h2.has(noId[0].key) || (noId[0].altKey != null && h2.has(noId[0].altKey)), true);
});

test('ChatGPT 5 小时 / 每周额度窗口与订阅到期进入临期提醒，重置窗口不误报过期与空转弹窗', () => {
  const mod = api();
  const fiveHourReset = Math.floor(new Date(2026, 10, 22, 23, 30, 0).getTime() / 1000);
  const weeklyReset = Math.floor(new Date(2026, 10, 25, 10, 0, 0).getTime() / 1000);
  const subUntil = new Date(2026, 11, 5, 12, 0, 0).toISOString();
  const data = {
    apps: [{ id: 'codex-desktop', name: 'ChatGPT' }],
    settings: { quota: { warn_days: 30 } },
    instances: [{
      app: 'codex-desktop', name: '主力号',
      chatgpt_auth: { mode: 'chatgpt', has_auth: true, account_id: 'acct-1', subscription_active_until: subUntil },
      chatgpt_quota: {
        state: 'live', mode: 'chatgpt',
        windows: [
          { id: '5h', label: '5 小时', used_percent: 0, remaining_percent: 100, reset_at: fiveHourReset },
          { id: 'weekly', label: '每周', used_percent: 45, remaining_percent: 55, reset_at: weeklyReset },
        ],
      },
    }],
  };
  const rows = mod.collect(data, now);
  assert.equal(rows.length, 3);
  assert.deepEqual(plain(rows.map(r => [r.app, r.type, r.status, r.amount, r.unit, r.resettable || false, mod.shouldNotify(r)])), [
    ['ChatGPT', '5 小时限额', '今天将重置', 100, '%', true, false],
    ['ChatGPT', '每周限额', '3 天后重置', 55, '%', true, true],
    ['ChatGPT', '本期订阅', '13 天后过期', null, '', false, false],
  ]);
  assert.match(mod.countdownText(rows[0].expiresTime, now.getTime(), rows[0].resettable), /后重置$/);
});

test('全量台账快照保留过去与 30 天外的到期项，弹窗视图仍按窗口过滤', async () => {
  const calls = [];
  const invoke = (name, payload) => { calls.push([name, payload]); return Promise.resolve({ ok: true }); };
  const mod = api({ __TAURI__: { core: { invoke } } });
  const data = state([
    item('past', '2026-11-01', { left: 0, total: 10 }),
    item('near', '2026-11-24'),
    item('far', '2027-02-01'),
  ]);
  assert.deepEqual(plain(mod.collect(data, now).map(r => r.resourceId)), ['near']);
  const all = mod.ledgerSnapshot(data, now);
  assert.deepEqual(plain(all.map(r => r.resource_id).sort()), ['far', 'near', 'past']);
  const past = all.find(r => r.resource_id === 'past');
  assert.equal(past.expired, true);
  assert.equal(past.amount, 0);
  assert.equal(past.expires, '2026-11-01');
  assert.equal(typeof past.key, 'string');
  mod.syncLedger(data);
  assert.equal(calls.length, 0); // 第一次在微任务里发
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(calls.length, 1);
  assert.equal(calls[0][0], 'expiry_ledger_sync');
  assert.equal(calls[0][1].rows.length, 3);
  mod.syncLedger(data);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(calls.length, 1); // 没变化且 60 秒内不重复写
});

test('临期提醒支持自定义起止日期，更早的过期项按天数标注状态', () => {
  const mod = api();
  const data = state([
    item('old', '2026-11-01', { left: 0, total: 10 }),
    item('near', '2026-11-24'),
    item('far', '2026-12-25'),
  ]);
  assert.deepEqual(plain(mod.collect(data, now).map(r => r.resourceId)), ['near']);
  const ranged = mod.collect(data, now, { range: { from: '2026-11-01', to: '2026-12-31' } });
  assert.deepEqual(plain(ranged.map(r => [r.resourceId, r.status])), [
    ['old', '21 天前已过期'], ['near', '2 天后过期'], ['far', '33 天后过期'],
  ]);
  const onlyPast = mod.collect(data, now, { range: { from: '2026-10-01', to: '2026-11-10' } });
  assert.deepEqual(plain(onlyPast.map(r => r.resourceId)), ['old']);
});

test('临期提醒卡片可调显示范围并记住选择', () => {
  const instant = new Date(2026, 10, 22, 20, 41).getTime();
  class Clock extends Date {
    constructor(...args) { super(...(args.length ? args : [instant])); }
    static now() { return instant; }
  }
  const elements = new Map();
  function el(tag, attrs = {}, ...children) {
    const node = { ...attrs, children, dataset: {}, listeners: {},
      setAttribute(k, v) { this[k] = v; }, appendChild(child) { this.children.push(child); },
      replaceChildren(...kids) { this.children = kids; }, focus() {},
      addEventListener(k, fn) { this.listeners[k] = fn; }, querySelectorAll() { return []; },
    };
    for (const cls of (attrs.class || '').split(' ')) if (cls) elements.set(cls, node);
    return node;
  }
  const mod = api({ Date: Clock, document: { body: { appendChild() {} }, addEventListener() {}, activeElement: null },
    setInterval() { return 1; }, clearInterval() {} });
  const data = state([
    item('old', '2026-10-01', { left: 0, total: 10 }),
    item('near', '2026-11-24'),
    item('far', '2027-01-20'),
  ]);
  const storage = new Map();
  const store = { getItem: k => storage.get(k) ?? null, setItem: (k, v) => storage.set(k, v), removeItem: k => storage.delete(k) };
  const make = () => mod.create({ el, storage: store, notify() {}, onChange() {} });
  const alerts = make();
  alerts.update(data);
  alerts.open();
  const from = elements.get('expiry-range-from'), to = elements.get('expiry-range-to');
  assert.equal(from.value, '2026-11-21');
  assert.equal(to.value, '2026-12-22');
  assert.deepEqual(plain(alerts.visible().map(r => r.resourceId)), ['near']);
  from.value = '2026-10-01'; from.listeners.change();
  to.value = '2027-01-31'; to.listeners.change();
  assert.deepEqual(plain(alerts.visible().map(r => r.resourceId)), ['old', 'near', 'far']);
  assert.equal(storage.get('ac.expiry.range.v1'), JSON.stringify({ from: '2026-10-01', to: '2027-01-31' }));
  alerts.close();
  elements.delete('expiry-range-from'); elements.delete('expiry-range-to');
  const again = make();
  again.update(data);
  again.open();
  assert.equal(elements.get('expiry-range-from').value, '2026-10-01');
  assert.equal(elements.get('expiry-range-to').value, '2027-01-31');
  assert.deepEqual(plain(again.visible().map(r => r.resourceId)), ['old', 'near', 'far']);
  elements.get('expiry-range-reset').onclick();
  assert.equal(storage.has('ac.expiry.range.v1'), false);
  assert.equal(elements.get('expiry-range-from').value, '2026-11-21');
  assert.deepEqual(plain(again.visible().map(r => r.resourceId)), ['near']);
});
