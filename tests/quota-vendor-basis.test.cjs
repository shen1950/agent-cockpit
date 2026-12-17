/* 额度口径回归：厂商没给「已用」时，不许拿 total−left 反推一个假数。
 *
 * 背景（2026-11-12 小浣熊积分全面审查）：
 *   官网「积分构成」那一栏显示的是**当前余额**（balance.daily_points=1878），
 *   不是这一档历次发放的累加（7 笔 ×300 = 2100）。旧实现把两者混着用，
 *   `used = total − remaining` 于是算出一个两边口径不同的假数，
 *   界面上就出现「14000 + 2100 − 41 ≠ 15878」「已用 0 / 15,878」这种自相矛盾。
 *
 * 本测试直接跑 ui/app.js 里的 quotaGroups / quotaAgg / usedPct，
 * 验证 used_known=false 时：
 *   1. 档位 used 为 null（不是被反推出来的 0）
 *   2. 汇总的「已用」不再成立（顶部不摆「已用 X / Y」）
 *   3. used_known=true 时行为不变（别把别的产品也改坏了）
 */
const fs = require('fs');
const path = require('path');
const vm = require('vm');

const APP = path.join(__dirname, '..', 'ui', 'app.js');
const src = fs.readFileSync(APP, 'utf8');

// 只取需要的函数，避免整个 app.js 依赖 DOM
function extract(name) {
  const lines = src.split('\n');
  const decl = new RegExp(`^\\s*(function\\s+${name}\\b|(?:const|let|var)\\s+${name}\\s*=)`);
  for (let i = 0; i < lines.length; i++) {
    if (!decl.test(lines[i])) continue;
    let depth = 0, started = false, end = i;
    for (let j = i; j < lines.length; j++) {
      for (const ch of lines[j]) {
        if (ch === '{') { depth++; started = true; }
        else if (ch === '}') depth--;
      }
      if (started && depth === 0) { end = j; break; }
    }
    return lines.slice(i, end + 1).join('\n');
  }
  throw new Error(`没找到 ${name}`);
}

const numvSrc = extract('numv');
const utxtSrc = extract('utxt');
const unitCnSrc = `const UNIT_CN = { credits: '积分', credit: '积分', point: '积分', points: '积分' };`;
const diffSrc = `const diff = (total, left) => (total != null && left != null ? Math.max(0, total - left) : null);`;
const quotaGroupsSrc = extract('quotaGroups');
const quotaAggSrc = extract('quotaAgg');
const unitPlanSrc = extract('unitPlan');
const usedPctSrc = extract('usedPct');
const nfmtSrc = extract('nfmt');
const otherLeftsSrc = extract('otherLefts');

const sandbox = {
  console,
  Math,
  Number,
  Object,
  Array,
  JSON,
  String,
  isNaN,
  parseFloat,
  parseInt,
  EXP_NONE: '未给出',
  el: (tag, attrs, ...children) => ({ tag, attrs, children }),
  module: { exports: {} },
};
sandbox.globalThis = sandbox;

const code = [
  numvSrc, unitCnSrc, utxtSrc, diffSrc, unitPlanSrc, nfmtSrc, otherLeftsSrc,
  quotaAggSrc, usedPctSrc, quotaGroupsSrc, extract('quotaPendingText'), extract('expText'), extract('photonUsageBar'),
  `module.exports = { quotaGroups, quotaAgg, usedPct, otherLefts, quotaPendingText, expText, photonUsageBar };`,
].join('\n\n');

vm.createContext(sandbox);
vm.runInContext(code, sandbox, { filename: 'quota-basis.js' });
const { quotaGroups, quotaAgg, otherLefts, quotaPendingText, expText, photonUsageBar } = sandbox.module.exports;

let pass = 0, fail = 0;
function check(name, cond, extra) {
  if (cond) { pass++; console.log(`  ok   ${name}`); }
  else { fail++; console.log(`  FAIL ${name}${extra ? '  → ' + extra : ''}`); }
}

console.log('# 厂商口径：used_known=false 时不许反推「已用」');

// ① 厂商没给已用（total 就是当前余额）
const vendorBasis = {
  quota: {
    left: 15824, total: 15824,
    groups: [
      {
        name: '每日积分', unit: '积分', total: 1824, left: 1824, used: 0,
        used_known: false, granted_total: 2100,
        items: [{ label: '每日积分发放', total: 300, used: 276, left: 24, expires_on: '2026-11-12 23:59' }],
      },
      {
        name: '活动奖励', unit: '积分', total: 14000, left: 14000, used: 0,
        used_known: false, granted_total: 14000, items: [],
      },
    ],
  },
};
const g1 = quotaGroups(vendorBasis);
const daily = g1.find((g) => g.name === '每日积分');
check('档位 used 为 null（没被反推成 0）', daily.used === null, `实际 ${daily.used}`);
check('档位 used_known 透传为 false', daily.used_known === false);
check('档位 granted_total 透传', daily.granted_total === 2100);
check('档位 left 仍是厂商余额 1824', daily.left === 1824);

// ② 厂商给了已用（别的产品）：行为不变
const normal = {
  quota: {
    left: 3000, total: 5000,
    groups: [
      { name: '套餐基础积分', unit: 'credits', total: 5000, left: 3000, used: 2000, items: [] },
    ],
  },
};
const g2 = quotaGroups(normal);
check('厂商给了已用时 used 保留', g2[0].used === 2000, `实际 ${g2[0].used}`);
check('厂商给了已用时 used_known 为 true', g2[0].used_known === true);

// ③ 汇总：总额与剩余同源时「已用」照旧成立
const a1 = quotaAgg(g2);
check('正常产品的汇总 left = 3000', a1.left === 3000);

// ④ 汇总：厂商口径下（总额=余额）不能算已用
const a2 = quotaAgg(g1);
check('厂商口径下汇总 left = 15824', a2.left === 15824, `实际 ${a2.left}`);
const allUnknown = g1.every((g) => g.used_known === false);
check('所有档位都标明厂商没给已用', allUnknown);

// ⑤ 混合单位（Trae 0998：两档积分 + 一档元）
//   大字只能加积分（不能把 39.63 元并进 1,300 积分），元那一份要单列成 `· 39.63 元`
console.log('# 混合单位：积分照加，元另列一份（不加"另有"之类虚词）');
const mixed = {
  quota: {
    groups: [
      { name: '每日签到', unit: '积分', total: 800, left: 800, used: 0, items: [] },
      { name: '每月登录赠送', unit: '积分', total: 500, left: 500, used: 0, items: [] },
      { name: '席位额度', unit: '元', total: 40, left: 39.63, used: 0.37, items: [] },
    ],
  },
};
const g3 = quotaGroups(mixed);
const a3 = quotaAgg(g3);
check('大字只加积分 1300（不含 39.63 元）', a3.left === 1300, `实际 ${a3.left}`);
check('元档落进 other', a3.other.length === 1 && a3.other[0].unit === '元');
const o3 = otherLefts(a3);
check('元那一份单列成 39.63 元',
  o3.length === 1 && o3[0].unit === '元' && o3[0].left === 39.63,
  `实际 ${JSON.stringify(o3)}`);
// 元档没给剩余时不能编出「0 元」，只能记成 miss
const g4 = quotaGroups({
  quota: { groups: [
    { name: '积分', unit: '积分', total: 100, left: 100, used: 0, items: [] },
    { name: '席位额度', unit: '元', left: null, items: [] },
  ] },
});
const o4 = otherLefts(quotaAgg(g4));
check('元档没给剩余时不摆假数（left=null、记 miss）',
  o4.length === 1 && o4[0].left === null && o4[0].miss === 1, `实际 ${JSON.stringify(o4)}`);

console.log('# 玻尔到期作废与官方剩余');
const photon = quotaGroups({ app: 'bohrium', quota: { groups: [{
  name: '额外光子', unit: '光子', left: 66258, total: 82600, used: null, official_pool: true,
  items: [
    { total: 300, left: 0, used: 39, voided: 261, expired: true },
    { total: 300, left: 300, used: 0 },
    { total: 300, left: 0, left_alloc: true },
    { total: 5000, left: null, used: null },
    { total: 300, left: 0, expired: true, used: null },
  ],
}] } })[0];
check('差额不推成用量', photon.used === null && !photon.used_known);
check('过期 261 不算已用', photon.items[0].used === 39 && photon.items[0].voided === 261);
check('新包一分未用', photon.items[1].used === 0 && photon.items[1].left === 300);
check('旧摊分不能冒充已用', photon.items[2].used === null && photon.items[2].left === null);
check('未核包保留空值', photon.items[3].used === null && photon.items[4].used === null);

check('仅统计有效包里待核的余额', quotaPendingText({
  ...photon, items: [...photon.items, { expired: true, left: null }, { spec: true }],
}) === ' · 2 笔余额待核');
check('日期次日零点的光子今晚到期', expText(1, '光子', '2026-12-18 00:00') === '今晚到期');
check('只给日期时不提前到期', expText(1, '光子', '2026-12-18') === '1 天后过期');
check('其他单位保留原提示', expText(1, '积分', '2026-12-18 00:00') === '1 天后过期');

const unknownBar = photonUsageBar(photon.items[3]);
check('待核包有斜纹槽，不能冒充已用零', unknownBar.attrs.class === 'cbar photon-pending'
  && !('valuenow' in unknownBar.attrs.aria) && !unknownBar.children.length);
check('已核未用与待核有区别', photonUsageBar(photon.items[1]).children[0].attrs.style === 'width:0%');
const expiredBar = photonUsageBar(photon.items[0]);
check('作废部分不填进消费进度', expiredBar.children[0].attrs.style === 'width:13%'
  && expiredBar.attrs.title.includes('过期作废 261'));
check('用完的包有完整的进度条', photonUsageBar({ total: 300, used: 300 }).children[0].attrs.style === 'width:100%');

// 非摊分笔（厂商真给了逐笔扣减）行为不变：仍允许 total−left 兜底
const realCase = quotaGroups({
  quota: { groups: [{ name: '积分', unit: '积分', left: 10, total: 100, used_known: true,
    items: [{ label: '真实包', total: 100, left: 10, unit: '积分' }] }] },
})[0];
check('非摊分笔仍按 total−left 兜底（别把别的产品改坏）', realCase.items[0].used === 90,
  String(realCase.items[0].used));

console.log(`\n# 通过 ${pass}，失败 ${fail}`);
process.exit(fail ? 1 : 0);
