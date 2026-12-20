// 无浏览器回归：执行产品实际的总览、分类与逐包渲染函数，检查生成的 DOM。
// 通过 agsync build --test-cmd "node tests/catpaw-progress.test.cjs" 执行。
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const assert = require('node:assert/strict');
const source = fs.readFileSync(path.join(__dirname, '../ui/app.js'), 'utf8');
class Element {
  constructor(tag, attrs = {}, children = []) { this.tag = tag; this.attrs = attrs; this.children = []; this.append(...children); }
  append(...children) { this.children.push(...children.flat().filter(c => c != null)); }
  appendChild(child) { if (child != null) this.children.push(child); return child; }
  addEventListener() {}
  get textContent() { return this.children.map(c => typeof c === 'object' ? c.textContent : String(c)).join(''); }
  set textContent(value) { this.children = [value]; }
}
const el = (tag, attrs, ...children) => new Element(tag, attrs, children);
const ids = new Map();
const ctx = vm.createContext({
  console, UNIT_CN: { credits: '积分' }, EXP_NONE: '未给出', SCOPE_EXCLUSIVE: /专属/,
  S: { data: { instances: [] } }, qdetail: null,
  el, clear: e => { e.children = []; }, $: id => { if (!ids.has(id)) ids.set(id, el('div', {})); return ids.get(id); },
  btn: (label, cls) => el('button', { class: cls }, label), iconBtn: () => el('button', { class: 'iconbtn' }),
  usageTrendPanel: () => null, stampTime: () => '2026-11-18', dtxt: s => String(s),
});
for (const name of ['nfmt', 'utxt', 'numv', 'unitPlan', 'scopeTag', 'quotaHasData', 'quotaRows',
  'quotaGroupProgress', 'quotaBox', 'staleNote', 'syncNote', 'webNote',
  'quotaGroups', 'quotaPct', 'usedPct', 'pctTxt', 'quotaAgg', 'quotaCaveat', 'expKey',
  ...(/^function subscriptionLabel\(/m.test(source) ? ['subscriptionLabel'] : []),
  'expCls', 'expText', 'quotaPendingText', 'expiryLabel', 'expiryLine', 'srcTxt', 'detailStamp', 'quotaPanel', 'renderQuotaDetail']) {
  const fn = source.match(new RegExp('^function ' + name + '\\([^]*?^}', 'm'));
  assert.ok(fn, `missing function ${name}`);
  vm.runInContext(fn[0], ctx);
}
const item = (label, total, used, left, date, expired = false, voided = null) => ({
  label, total, used, left, expires_on: date, expired, voided, used_est: true,
  unit: '积分', granted_on: '2026-07-28 00:49:27', granted_src: 'vendor',
});
const groups = [
  { name: '套餐基础积分', total: 200, used: 0, left: 200, live_count: 1, expired_count: 4, items: [
    item('赠送基础积分', 200, 200, 0, '2026-07-31 23:59:59', true),
    item('赠送基础积分', 200, 0, 200, '2026-08-31 23:59:59', true, 200),
    item('赠送基础积分', 200, 0, 200, '2026-09-30 23:59:59', true, 200),
    item('赠送基础积分', 200, 37.82, 162.18, '2026-10-31 23:59:59', true, 162.18),
    item('赠送基础积分', 200, 0, 200, '2026-11-30 23:59:59'),
  ] },
  { name: '平台奖励积分', total: 2000, used: 29.5, left: 1970.5, live_count: 2, expired_count: 0, items: [
    item('新用户注册奖励', 1000, 29.5, 970.5, '2027-07-28 23:59:59'),
    item('积分管理后台发放', 1000, 0, 1000, '2027-05-13 23:59:59'),
  ] },
];
const inst = { app: 'catpaw', name: '测试账号', quota: { left: 2170.5, total: 2200, groups } };
// 可选传入真实已保存的额度档案，只读，不复制凭据、不把姓名写入日志。
if (process.env.CATPAW_QUOTA_FIXTURE) {
  const saved = JSON.parse(fs.readFileSync(process.env.CATPAW_QUOTA_FIXTURE, 'utf8'));
  inst.quota = { left: saved.credits_left, total: saved.credits_total, groups: saved.quota_groups };
}
ctx.S.data.instances = [inst];
ctx.inst = inst;
function findClass(root, name) {
  if (!root || typeof root !== 'object') return [];
  return [...(String(root.attrs.class || '').split(' ').includes(name) ? [root] : []),
    ...root.children.flatMap(c => findClass(c, name))];
}
const panel = vm.runInContext('quotaPanel(inst)', ctx);
assert.equal(findClass(panel, 'bar').length, 1, '总览必须有进度条');
assert.equal(findClass(panel, 'cbar').length, 2, '两个分类各有进度槽');
assert.match(panel.textContent, /已用 29\.5 \/ 2,200 积分.*98\.66%/);
assert.match(panel.textContent, /套餐基础积分200 积分/);
assert.match(panel.textContent, /平台奖励积分1,970\.5 积分/);
const barWidths = [];
for (const [group, tab, expected] of [['套餐基础积分', 'live', 1], ['套餐基础积分', 'dead', 4], ['平台奖励积分', 'live', 2]]) {
  ctx.qdetail = { app: inst.app, name: inst.name, group, tab };
  vm.runInContext('renderQuotaDetail()', ctx);
  const list = ids.get('qm-list');
  const bars = findClass(list, 'cbar');
  assert.equal(bars.length, expected, `${group}/${tab} 每笔都有进度槽`);
  // 逐笔的「已用」不再挂「（推算）」：这个数是从厂商消耗流水逐笔扣出来的，
  // 加总与官方余额精确相等（真机 748 + 100 = 848），是实数不是估值。
  // 2026-11-26 用户明确反对在算准的数字旁边标「推算」。
  assert.doesNotMatch(list.textContent, /推算/,
    '逐笔已用算准了就不该标「推算」，那会让人觉得这数不可信');
  barWidths.push(...bars.map(b => b.children[0].attrs.style));
  if (tab === 'dead') {
    assert.match(list.textContent, /37\.82 \/ 200/);
    assert.match(list.textContent, /过期作废 162\.18/);
    assert.match(list.textContent, /已用 200 \/ 200/);
  }
}
assert.equal(barWidths.filter(w => w === 'width:0%').length, 4, '未使用的四笔保留空槽');
assert.ok(barWidths.includes('width:100%'), '首月包满格');
assert.ok(barWidths.some(w => Math.abs(parseFloat(w.slice(6)) - 18.91) < 0.001), '十月用量18.91%');
assert.ok(barWidths.some(w => Math.abs(parseFloat(w.slice(6)) - 2.95) < 0.001), '注册奖励用量2.95%');
console.log('PASS: 总览1条 + 分类2条 + 逐包7条；0/部分/全部使用及作废金额、推算标记、98.66%均正确。');

// partial（余额读到了、只是明细/逐包不完整）必须有一个说得清的数据来源标签。
// 2026-11-26：AStudio 的 balance 接口返回 849 完全正确，逐包摊派却与官方对不上，
// agenthub 把说明写进 live_error 后卡片顶着「读不到服务端」。改成 source=partial 之后，
// 这一行若返回空字符串，「数据来源」整句会从卡片上消失——同样是误导。
assert.equal(vm.runInContext("srcTxt('partial')", ctx), '服务端实时（明细不全）');
assert.equal(vm.runInContext("srcTxt('server')", ctx), '服务端实时');
assert.equal(vm.runInContext("srcTxt('local-cache')", ctx), '客户端缓存');
assert.equal(vm.runInContext("srcTxt('')", ctx), '');
console.log('PASS: srcTxt 把 partial 标成「服务端实时（明细不全）」，不落空、也不冒充旧缓存。');

// 逐笔「用量未知」时仍要有进度槽（空槽），不能整条消失。
// 2026-11-26：AStudio 的逐笔 used 从「假的 0」改回「诚实的 null」之后，
// usedPct 返回 null、整页一条进度条都不剩——用户第一反应是"进度条去哪了"。
// 正确做法跟原来一样：知道发放额就画一条槽，用量没有就是空槽；
// 右边那句「获得 100 积分」已经把"没有已用数据"说清楚了。
{
  const astudio = {
    app: 'astudio', name: 'AStudio号', account: 'AStudio号',
    quota: {
      source: 'partial', fetched_at: 1795673860, unit: '积分', account_only: false,
      groups: [{
        name: '通用积分', unit: '积分', total: 4100, left: 848, used: 3252,
        live_count: 3, expired_count: 0, usable_count: 3, expires: '2026-11-27 09:10',
        items: [
          { label: '每日登录赠送', total: 100, left: null, used: null, expires_on: '2026-11-27 09:10', expired: false, unit: '积分' },
          { label: '每日登录赠送', total: 100, left: null, used: null, expires_on: '2026-11-28 09:09', expired: false, unit: '积分' },
          { label: '1024 狂欢', total: 3900, left: null, used: null, expires_on: '2026-12-23 00:04', expired: false, unit: '积分' },
        ],
      }],
    },
  };
  ctx.S.data.instances = [astudio];
  ctx.inst = astudio;
  ctx.qdetail = { app: 'astudio', name: 'AStudio号', group: '通用积分', tab: 'live' };
  vm.runInContext('renderQuotaDetail()', ctx);
  const list = ids.get('qm-list');
  const bars = findClass(list, 'cbar');
  assert.equal(bars.length, 3, '用量未知的三笔也要有进度槽，不能整条消失');
  // 用量未知 → 空槽（width:0%），与原来一致
  const widths = bars.map((b) => b.children[0].attrs.style);
  assert.deepEqual(widths, ['width:0%', 'width:0%', 'width:0%'], '没有已用数据就画空槽');
  // 正文写「获得」而不是「已用 0」——厂商没给用量，不能宣称一分没用
  assert.match(list.textContent, /获得 100 积分/);
  assert.doesNotMatch(list.textContent, /已用 0/);
  // 悬停说明要说清"用量官方没给"，不能让人以为这条是 0
  assert.match(bars[0].attrs.title, /用量官方没给/);

  const group = astudio.quota.groups[0];
  group.official_pool = true;
  Object.assign(group.items[0], { left: 100, used: 0 });
  vm.runInContext('renderQuotaDetail()', ctx);
  assert.match(ids.get('qm-sum').textContent, /官方余额 848 积分（2 笔剩余待核）/);
  assert.doesNotMatch(ids.get('qm-sum').textContent, /合计剩 100 积分/);
  group.items = [group.items[0]];
  vm.runInContext('renderQuotaDetail()', ctx);
  assert.match(ids.get('qm-sum').textContent, /官方余额 848 积分/);
  group.items = [];
  vm.runInContext('renderQuotaDetail()', ctx);
  assert.match(ids.get('qm-sum').textContent, /官方余额 848 积分，未读到有效期内的逐笔明细/);

}
console.log('PASS: 逐笔用量未知时留空槽（不消失、也不宣称已用 0）。');

{
  const group = {
    name: '平台奖励积分', unit: '光子', total: 800, left: 498, official_pool: true,
    scope: '额外光子适用范围', detail: '全账户流水说明',
    items: [
      { total: 300, used: 2, left: 298, expires_on: '2026-12-18 00:00', detail: '官方临期余额' },
      { total: 200, used: null, left: null, expires_on: '2027-01-14', detail: '余额待核' },
      { total: 300, used: 39, left: 0, expired: true, voided: 261, expires_on: '2026-12-17 00:00' },
    ],
  };
  ctx.S.data.instances = [{ app: 'bohrium', name: '示例', quota: { groups: [group] } }];
  ctx.qdetail = { app: 'bohrium', name: '示例', group: group.name, tab: 'live' };
  vm.runInContext('renderQuotaDetail()', ctx);
  const list = ids.get('qm-list'), sum = ids.get('qm-sum');
  assert.match(sum.textContent, /2 笔 · 共获得 500 光子 · 用掉 — 光子 · 合计剩 498 光子/);
  assert.doesNotMatch(sum.textContent, /全账户|适用范围|待核|斜纹/);
  assert.deepEqual(findClass(list, 'qistat').map(n => n.textContent), ['已用 2 / 300 光子', '已用 — / 200 光子']);
  assert.deepEqual(findClass(list, 'cbar').map(n => n.attrs.class), ['cbar', 'cbar']);
  assert.doesNotMatch(list.textContent, /剩 298|已用 0|余额待核/);
  Object.assign(group.items[1], { used: 50, left: 150, used_est: true, detail: '按流水推算' });
  vm.runInContext('renderQuotaDetail()', ctx);
  assert.deepEqual(findClass(list, 'qistat').map(n => n.textContent), ['已用 2 / 300 光子', '已用 50 / 200 光子']);
  assert.equal(findClass(list, 'cbar')[1].children[0].attrs.style, 'width:25%');
  assert.match(sum.textContent, /估计用掉 52 光子 · 官方余额 498 光子/);
  assert.doesNotMatch(list.textContent, /按流水推算|已用 —/);
  Object.assign(group.items[0], { expired: true, used: 300, left: 0, voided: 0 });
  group.items.push({ expired: true, used: 300, left: 0, total: 300, voided: 0, expires_on: '2026-12-16 00:00' });
  ctx.qdetail.tab = 'dead';
  vm.runInContext('renderQuotaDetail()', ctx);
  assert.match(sum.textContent, /共获得 900 光子 · 用掉 639 光子 · 过期作废 261 光子/);
  assert.equal(findClass(list, 'cbar').filter(b => b.children[0].attrs.style === 'width:100%').length, 2);
  assert.doesNotMatch(list.textContent, /已用 —/);
  console.log('PASS: 玻尔共用逐包进度条和简洁用量格式。');
}

{
  const plan = { name: '套餐基础积分', unit: '光子', total: 4000, left: 3826, used: 174, official_pool: true };
  const rewards = { name: '平台奖励积分', unit: '光子', total: 82600, left: 0, used: null,
    used_known: false, official_pool: true, live_count: 23, expired_count: 3, note: '过期 81,066 光子' };
  const card = { app: 'bohrium', quota: { groups: [plan, rewards] } };
  for (const render of [ctx.quotaBox, ctx.quotaPanel]) {
    const empty = render(card);
    const bars = findClass(empty, 'cbar');
    assert.equal(bars.length, 2);
    assert.equal(bars[1].children[0].attrs.style, 'width:100%');
    assert.match(empty.textContent, /已扣减 82,600 \/ 82,600 光子（含过期）/);
    assert.doesNotMatch(empty.textContent, /已用 82,600|23 笔在效期/);
    assert.equal(findClass(empty, 'bar').length, 0);
    assert.equal(ctx.quotaGroups(card)[1].used, null);
    rewards.left = 65805;
    const active = render(card);
    assert.match(active.textContent, /已扣减 16,795 \/ 82,600 光子/);
    assert.equal(findClass(active, 'cbar')[1].children[0].attrs.style, `width:${16795 / 82600 * 100}%`);
    rewards.left = null;
    assert.equal(findClass(render(card), 'cbar').length, 1);
    rewards.left = 0;
  }
  assert.equal(ctx.quotaGroupProgress({ ...rewards, unit: '积分' }).bar, null);
  console.log('PASS: 玻尔分类条在卡片和设置页保持一致，扣减不计作消费。');
}
