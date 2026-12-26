/* 限免积分包行：纯视图模型 + 资源挂载检查 */
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

require('../ui/wb-free-quota.js');
const W = globalThis.WbFreeQuota;

const NOW = new Date('2026-12-25T17:00:00').getTime();

function kimi() {
  return {
    id: 'kimi-k3.2-flash', name: 'Kimi-K3.2-Flash', is_free_now: true, until_text: '2026-12-26 20:00',
    limit: { n: 1, median: 90.57, min: 90.57, max: 90.57 }, days_counted: 2, total_orig: 129.73,
    win: {
      pct: 22, remain_pct: 78, est_rem: 63.4, reset_ts: new Date('2026-12-25T21:16:00').getTime() / 1000,
      reset_iso: '2026-12-25 21:16', reset_pill: '21:16 重置', start_full: '2026-12-25 16:16', depleted_full: '2026-12-25 16:58',
      used: 17.89, ocr_ok: true, total: 81.30, window_hours_label: '5小时额度', is_hit: false,
    },
    past_windows: [
      { reset_ts: 1766655000, reset_iso: '2026-12-24 18:10', start_full: '2026-12-24 13:10', orig: 39.16, used: 39.16, total: 64.2, max_pct: 61, window_hours_label: '5小时额度' },
    ],
  };
}
function deepseek() {
  return {
    id: 'deepseek-v4.1-flash', name: 'DeepSeek-V4.1-Flash', is_free_now: true, until_text: '2027-01-01 00:00',
    win: {
      pct: 100, remain_pct: 0, reset_ts: new Date('2026-12-25T21:27:00').getTime() / 1000,
      reset_iso: '2026-12-25 21:27', reset_pill: '21:27 重置', start_full: '2026-12-24 21:27', depleted_full: '2026-12-25 10:12',
      used: 52.15, ocr_ok: true, total: 52.15, est_rem: 0, window_hours_label: '24小时额度', is_hit: true,
    },
    past_windows: [
      { reset_ts: 2, reset_iso: '2026-12-22 21:13', start_full: '2026-12-21 21:13', orig: 48.83, used: 48.83, total: 48.83, max_pct: 100, window_hours_label: '24小时额度' },
      { reset_ts: 1, reset_iso: '2026-12-21 19:01', start_full: '2026-12-20 19:01', orig: 54.5, used: 54.5, total: 66.5, max_pct: 82, window_hours_label: '24小时额度' },
    ],
  };
}

test('pkgRowView：与原生平台奖励积分同行版式（标题▪Nh额度 + 重置时间 + X天后重置 + 右侧已用/总额 剩余%）', () => {
  const rv = W.pkgRowView(deepseek(), NOW);
  assert.equal(rv.title, 'DeepSeek-V4.1-Flash▪24h额度');
  assert.equal(rv.whenText, '重置时间 2026-12-25 21:27');
  assert.equal(rv.pillText, '今天重置');
  assert.equal(rv.statText, '已用 52.15 / 52.15 积分　剩余 0%');
  assert.equal(rv.promoText, '限免至 01-01 00:00');
  assert.equal(rv.barPct, 100);

  const rv2 = W.pkgRowView(kimi(), NOW);
  assert.equal(rv2.title, 'Kimi-K3.2-Flash▪5h额度');
  assert.equal(rv2.usedText, '已用 17.89 / 81.30 积分');
  assert.equal(rv2.statText, '已用 17.89 / 81.30 积分　剩余 78%');
  assert.equal(W.resetDaysText(2), '2 天后重置');
  assert.equal(W.resetDaysText(0), '今天重置');
  assert.equal(W.resetDaysText(-1), '待刷新');
});

test('pkgRowView：未开窗口/原价未下发不伪造数字', () => {
  const idle = W.pkgRowView({ id: 'h', name: 'Hy4.1 flash', is_free_now: true, until_text: '2027-02-01 00:00', win: null }, NOW);
  assert.equal(idle.title, 'Hy4.1 flash▪限免额度');
  assert.equal(idle.statText, '未开启');
  assert.equal(idle.pillText, '');

  const cn = W.pkgRowView({ id: 'hy4.1-flash', name: 'Hy4.1 flash', until_text: '2027-02-01 00:00',
    win: { pct: 16, remain_pct: 84, reset_ts: new Date('2026-12-25T17:06:00').getTime() / 1000, reset_iso: '2026-12-25 17:06', used: null, ocr_ok: false, total: null, window_hours_label: '24小时额度' } }, NOW);
  assert.equal(cn.statText, '已用 — 积分　剩余 84%');
});

test('cardRowView：卡片表面三行 .credit 视图（全名▪Nh额度 | 剩X(X%) + 重置药丸 | 已用 X/Y 积分）', () => {
  const rv = W.cardRowView(kimi(), NOW);
  assert.equal(rv.title, 'Kimi-K3.2-Flash▪5h额度');
  assert.equal(rv.leftText, '剩 63.4（78%）');
  assert.equal(rv.pillText, '今天重置');
  assert.equal(rv.usedText, '已用 17.89 / 81.30 积分');
  assert.equal(rv.barPct, 22);

  const rv2 = W.cardRowView(deepseek(), NOW);
  assert.equal(rv2.title, 'DeepSeek-V4.1-Flash▪24h额度');
  assert.equal(rv2.leftText, '剩 0（0%）');
  assert.equal(rv2.usedText, '已用 52.15 / 52.15 积分');

  const early = W.cardRowView({ id: 'k', name: 'Kimi-K3.2-Flash', win: { pct: 1, remain_pct: 99, est_rem: null, used: 11.33, total: null, reset_ts: new Date('2026-12-26T02:16:00').getTime()/1000, window_hours_label: '5小时额度' } }, NOW);
  assert.equal(early.leftText, '剩 99%', '总额未估算出来时不许编剩余 0');
  const idle = W.cardRowView({ id: 'hy4.1-flash', name: 'Hy4.1 flash', win: null }, NOW);
  assert.equal(idle.title, 'Hy4.1 模型·限免额度');
  assert.equal(idle.leftText, '未开启');
});

test('totalStyleFor / formulaLine：计算出的总额画实线（中位数才虚线），公式严格一行且等式成立', () => {
  const ratio = { pct: 12, used: 15.22, total: 126.83, est_basis: 'ratio', window_hours_label: '5小时额度' };
  assert.match(W.totalStyleFor(ratio, false).cls, /wbf-tot-solid/);
  const line = W.formulaLine({ win: ratio }, 'live');
  assert.equal(line, '已消耗15.22积分，据后台数据已消耗占比12%，故估算：本轮总额度 15.22 ➗ 12% = 126.83积分');
  assert.ok(line.length < 70, '公式文字保持单行长度');
  assert.doesNotMatch(line, /下划线|未采用|对照|图例/);

  const med = { pct: 30, used: 32.47, total: 90.57, est_basis: 'history_hit_median' };
  assert.match(W.totalStyleFor(med, false).cls, /wbf-tot-dash/);

  const hit = { pct: 100, used: 52.15, total: 52.15, est_basis: 'hit_actual' };
  assert.match(W.totalStyleFor(hit, false).cls, /wbf-tot-solid/);
  assert.match(W.formulaLine({ win: hit }, 'live'), /52\.15 ➗ 100% = 52\.15积分$/);
});

test('detailTabs：有效期内 = 当前窗口，已过期 = 所有历史窗口', () => {
  const k = W.detailTabs(kimi());
  assert.equal(k.live.length, 1);
  assert.equal(k.dead.length, 1);
  assert.equal(k.dead[0].w.start_full, '2026-12-24 13:10');
});

test('pickNudge：只保留限免临期提示', () => {
  const soon = W.pickNudge({ models: [{ name: 'Kimi-K3.2-Flash', until_ts: NOW + 2 * 3600e3 }] }, NOW);
  assert.equal(soon.level, 'warn');
  assert.equal(W.pickNudge({ today_orig: 21.97, models: [] }, NOW).text, '');
});

test('挂载资源齐全，界面代码不含旧文案', () => {
  const root = path.join(__dirname, '..');
  const html = fs.readFileSync(path.join(root, 'ui/index.html'), 'utf8');
  assert.match(html, /href="wb-free-quota\.css"/);
  const css = fs.readFileSync(path.join(root, 'ui/wb-free-quota.css'), 'utf8');
  assert.match(css, /\.wb-free-box\s*\{\s*display:\s*contents/);
  assert.ok(!css.includes('.qgitem'), '不再渲染嵌套白卡 .qgitem');
  const js = fs.readFileSync(path.join(root, 'ui/wb-free-quota.js'), 'utf8');
  for (const banned of ['昨天', '今天已用', '重置后可用', '已触顶', '窗口待用', 'wbf-task', '步数']) {
    assert.ok(!js.includes(banned), `界面代码不应再出现「${banned}」`);
  }
});
