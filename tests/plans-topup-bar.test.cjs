const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

/* 订阅套餐「补满式签到」面板（openminds 这类"领到目标额为止"的站）的两处守卫：
   ① 进度条**复用**套餐主条那套 .bar 组件（同一份 CSS、同样的分档色）。
      原来这里自成一个 .tp-bar（棕色 --accent 填充），跟同页龙猫那条绿色条并排放时
      像两个意思（2026-12-20 老师要求：「改成龙猫这种绿色填充的」）。
      注意 .bar i 的默认色其实是棕色 --accent——龙猫那条显绿是因为按剩余比例挂了 .ok 档；
      所以"对齐龙猫"= 复用同一组件 + 同一套分档，而不是硬编码一个绿色。
   ② 「每日额度剩余」算的是**当前持有的**每日额度 = 目标 − 今天还能领的。
      原来写成 `target - (target - avail)`，等于 avail，把「还剩多少」说成了「还能领多少」：
      实测目标 200 / 可领 0（已满）/ 已用 0 → 显示「每日额度剩余 0」，
      而同一块下面写着「总余额 400 = 每日额度 200」——同一张卡片自相矛盾。
   全部读真实源码与真实 CSS，不起浏览器。 */

const ui = path.join(__dirname, '../ui');
const css = fs.readFileSync(path.join(ui, 'styles.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const src = fs.readFileSync(path.join(ui, 'app.js'), 'utf8');

/* ── ① 进度条：复用 .bar，不再自成一个组件 ─────────────────── */
test('补满式面板的进度条直接用 .bar 组件，不再自成一个 tp-bar', () => {
  // 源码里画这条进度条时用的 class 必须是 bar（可带 .ok/.warn/.low 档位）
  const m = src.match(/class: `bar\$\{cls\}`[^]*?role: 'meter',\s*aria: \{ label: '每日额度已补比例'/);
  assert.ok(m, '补满式进度条应当用 `bar${cls}` 画，而不是另立一个类名');
  // CSS 里不该再有 .tp-bar 规则（留着就是第二套样式，改一处忘一处）
  assert.doesNotMatch(css, /\.tp-bar\s*[{ ]/, 'CSS 里还留着 .tp-bar 规则，会变成第二套样式');
  assert.doesNotMatch(css, /\.tp-bar\s+i\s*\{/, 'CSS 里还留着 .tp-bar i 的填充色');
});

test('进度条的档位跟 .bar 一致：越接近补满越绿，低档降级成琥珀/红', () => {
  // .bar 的三档必须都在
  for (const cls of ['ok', 'warn', 'low']) {
    assert.ok(css.match(new RegExp(`\\.bar\\.${cls} i\\s*\\{[^}]*background:`)),
      `.bar.${cls} 的填充色没了`);
  }
  // 源码里的分档阈值必须与套餐主条那套一致（15 / 35）
  const m = src.match(/const cls = filled <= (\d+) \? ' low' : filled <= (\d+) \? ' warn' : ' ok';/);
  assert.ok(m, '找不到补满式进度条的分档逻辑');
  assert.equal(m[1], '15', '低档阈值应与 .bar 一致');
  assert.equal(m[2], '35', '中档阈值应与 .bar 一致');
});

test('两处进度条的分档阈值同源（改一处必须改另一处）', () => {
  // 主条（龙猫那条）：pctLeft 决定档位
  const main = src.match(/const pctCls = pctLeft == null \? '' : pctLeft <= (\d+) \? ' low' : pctLeft <= (\d+) \? ' warn' : ' ok';/);
  assert.ok(main, '找不到主条的分档逻辑');
  // 补满条：filled 决定档位
  const topup = src.match(/const cls = filled <= (\d+) \? ' low' : filled <= (\d+) \? ' warn' : ' ok';/);
  assert.ok(topup, '找不到补满条的分档逻辑');
  assert.deepEqual([topup[1], topup[2]], [main[1], main[2]],
    `两处阈值不一致：主条 ${main[1]}/${main[2]}，补满条 ${topup[1]}/${topup[2]}`);
});

test('补满式进度条带着"已补 X%"字样，跟主条一样能一眼看出比例', () => {
  assert.match(src, /已补 \$\{pctTxt\(filled\)\}/,
    '进度条旁边应当说明已补百分比');
});

/* ── ② 每日额度算法 ───────────────────────────────────────── */
/* 直接从真实源码里抠出算式求值，不在此处重写一遍——重写就等于自己验自己。 */
function dailyLeftFn() {
  const m = src.match(/const dailyLeft = ([^;]+);/);
  assert.ok(m, '找不到 dailyLeft 的定义');
  return new Function('target', 'avail', `return (${m[1]});`);
}

test('每日额度剩余 = 当前持有的额度，不是今天还能领的额度', () => {
  const calc = dailyLeftFn();
  // 实测值（~/.agent-cockpit/plans.json，OpenMinds 2026-12-20）：
  // 目标 200 / 今天可领 0（余额已满）/ 今天已用 0 / 永久额度 200 / 总余额 400
  assert.equal(calc(200, 0), 200, '已满时持有的每日额度应是 200（= 总余额里的每日额度那一份）');
  assert.equal(calc(200, 200), 0, '还没补上时持有量应是 0');
  assert.equal(calc(200, 50), 150);
  assert.equal(calc(200, 300), 0, '可领超过目标时不该出负数');
});

test('「每日额度剩余」与下方「总余额 = 每日额度 + 永久额度」不打架', () => {
  const calc = dailyLeftFn();
  const target = 200, avail = 0, bonus = 200, balance = 399.9963;
  const dailyLeft = calc(target, avail);
  const barDaily = target - avail;   // 进度条那一行写的「每日额度」
  assert.equal(dailyLeft, barDaily, '两处算的「每日额度」必须是同一个数');
  const filled = (100 * (target - avail)) / target;
  assert.equal(Math.round(filled), 100, '已满时进度条应是 100%');
  assert.ok(Math.abs(balance - (barDaily + bonus)) < 1,
    `总余额 ${balance} 与 ${barDaily} + ${bonus} 对不上`);
});

test('每日额度剩余这一段显示的是持有量，不再是"还能领多少"', () => {
  // 界面上那段的标签与提示要对得上持有量这个口径
  const m = src.match(/seg\('每日额度剩余', num\(dailyLeft\),\s*\n?\s*`目标 \$\{num\(target\)\} · 今天已用 \$\{num\(usedToday\)\}`\)/);
  assert.ok(m, '「每日额度剩余」应当显示 dailyLeft（持有量）');
});
