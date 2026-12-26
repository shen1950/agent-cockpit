const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

/* 订阅套餐页的「免费模型每日额度」块（龙猫 LongCat-2.6-Flash-Preview 活动）。
   钉住四件事，全部读真实源码 / 真实 CSS，不起浏览器：

   ① 这块**不混进资源包明细**。官网「用量管理」页上是并排两块账：
      Token 资源包（按笔买/送、各笔到期日不同、用光即删）与免费模型每日额度
      （按模型给、每天 0 点重置、不结转、没有到期日）。混进 packs 会让归档流程
      把「今天没返回的那笔」当成厂商删档留档，第二天又冒出同 id 的新笔，越攒越多。

   ② 这块**不参与余额合计**。上面那张大卡说的是"买了/送了多少、还剩多少"，
      这块说的是"今天还能用多少"。把 500 万每日额度加进总剩余，会让人以为
      自己有 1800 万可用——实际明天就归零。

   ③ 读失败**不能清空**，也不能冒充"今日剩余 0"——沿用台账那条口径：
      保留上一次的数字并标 stale，只换错误文案。

   ④ 进度条复用 .bar（同一条组件、同一套分档色），不另立第二套样式。 */

const ui = path.join(__dirname, '../ui');
const css = fs.readFileSync(path.join(ui, 'styles.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const src = fs.readFileSync(path.join(ui, 'app.js'), 'utf8');

/* ── ① 不混进资源包明细 ─────────────────────────────────────── */
test('免费模型额度自成一块，不塞进资源包明细', () => {
  // 资源包明细那段只认 p.packs / p.archived_packs，不能出现 free_model
  const packsSec = src.slice(
    src.indexOf('const archivedPacks = p.archived_packs'),
    src.indexOf('// ── 免费模型每日额度')
  );
  assert.ok(packsSec.length > 0, '找不到资源包明细那一段');
  assert.doesNotMatch(packsSec, /free_model/, '资源包明细里不该出现 free_model');
  // 免费额度那段自己是一块 plan-section
  assert.match(src, /class: 'plan-section free-model'/,
    '免费模型额度应当自成一块 plan-section');
});

test('免费模型额度渲染在套餐卡里，且在资源包明细之前', () => {
  const panel = src.slice(src.indexOf("return el('div', { class: 'panel plan' },"));
  const freeAt = panel.indexOf('freeSec');
  const packsAt = panel.indexOf('packsSec');
  assert.ok(freeAt >= 0, '套餐卡里没有 freeSec');
  assert.ok(packsAt >= 0, '套餐卡里没有 packsSec');
  assert.ok(freeAt < packsAt, '免费额度应排在资源包明细之前（先看今日，再看存量）');
});

/* ── ② 不参与余额合计 ───────────────────────────────────────── */
test('免费模型额度不进 left/total/pct 合计', () => {
  // 后端 stats() 里 free_model 只原样透传，不参与累加
  const rs = fs.readFileSync(path.join(__dirname, '../src-tauri/src/plans.rs'), 'utf8');
  const statsBody = rs.slice(rs.indexOf('fn stats(plan: &Value)'), rs.indexOf('pub fn login_url'));
  assert.ok(statsBody.length > 0, '找不到 stats()');
  assert.match(statsBody, /"free_model": plan\.get\("free_model"\)/,
    'free_model 应当原样透传给前端');
  // 累加变量里不该出现 free_model
  for (const v of ['live_left', 'live_total', 'live_used']) {
    const m = statsBody.match(new RegExp(`${v} \\+= ([^;]+);`, 'g')) || [];
    for (const line of m) {
      assert.doesNotMatch(line, /free_model/, `${v} 不该把免费模型额度加进来`);
    }
  }
});

/* ── ③ 读失败不清空、不冒充 0 ───────────────────────────────── */
test('读不到时保留上次数字并标 stale，而不是清成 0', () => {
  const rs = fs.readFileSync(path.join(__dirname, '../src-tauri/src/plans/longcat.rs'), 'utf8');
  // merge_free 必须存在且带 stale 标记
  assert.match(rs, /fn merge_free/, '缺少 merge_free');
  assert.match(rs, /kept\["stale"\] = json!\(true\)/, '读失败时应标 stale，保留上一次的数字');
  // 不能出现"读失败就写 0"的写法
  assert.doesNotMatch(rs, /"left": json!\(0\.0\)/, '读失败不许把剩余写成 0');
});

test('免费额度这一支读失败不影响资源包那支的成功', () => {
  const rs = fs.readFileSync(path.join(__dirname, '../src-tauri/src/plans.rs'), 'utf8');
  // 免费额度读取必须放在主接口成功之后、commit_snapshot 之前，
  // 且用 merge_free 兜住失败——不能 return fail() 把整次抓取判死
  const seg = rs.slice(rs.indexOf('let free_model = if url == longcat::SUMMARY_URL'),
    rs.indexOf('match commit_snapshot(&plan, |entry| {', rs.indexOf('let free_model = if url')));
  assert.ok(seg.length > 0, '找不到免费额度读取那一段');
  assert.doesNotMatch(seg, /return fail/, '免费额度读失败不该把整次抓取判成失败');
  assert.match(seg, /merge_free/, '应当用 merge_free 兜住失败');
});

test('界面上读不到时说明"下面是上次读到的"，不显示 0', () => {
  assert.match(src, /isStale \? '读不到，下面是上次读到的'/,
    '读不到时应说明是上次的数');
});

/* ── ④ 进度条复用 .bar ─────────────────────────────────────── */
test('免费额度的进度条复用 .bar，不另立组件', () => {
  assert.match(src, /class: `bar\$\{cls\}`[^]*?免费模型今日剩余比例/,
    '免费额度进度条应当用 `bar${cls}` 画');
  // CSS 里不该出现 .fm-bar 这种第二套进度条
  assert.doesNotMatch(css, /\.fm-bar\s*[{ ]/, 'CSS 里不该另立 .fm-bar');
  assert.match(css, /\.fm-row\s*\{/, '缺少 .fm-row 样式');
});

test('免费额度的分档阈值与主条一致（15 / 35）', () => {
  const main = src.match(/const pctCls = pctLeft == null \? '' : pctLeft <= (\d+) \? ' low' : pctLeft <= (\d+) \? ' warn' : ' ok';/);
  assert.ok(main, '找不到主条的分档逻辑');
  const fm = src.match(/const cls = pct == null \? ' ok' : pct <= (\d+) \? ' low' : pct <= (\d+) \? ' warn' : ' ok';/);
  assert.ok(fm, '找不到免费额度的分档逻辑');
  assert.deepEqual([fm[1], fm[2]], [main[1], main[2]],
    `阈值不一致：主条 ${main[1]}/${main[2]}，免费额度 ${fm[1]}/${fm[2]}`);
});

/* ── 文案：把"每日重置"说清楚 ──────────────────────────────── */
test('块标题写明"每日额度"，状态行说明每天 0 点重置', () => {
  assert.match(src, /'免费模型每日额度'/, '标题应写明"每日额度"');
  // 状态行用短句「每日 0 点重置」；站方那句完整说法（含"北京时间 00:00"）进 tooltip。
  // 直接在标题行放完整说法，在 1000px 宽的卡片里会被省略成「每日北京时间 …」，等于没说。
  assert.match(src, /: '每日 0 点重置'/, '状态行应说明每天 0 点重置（没有到期日这回事）');
  assert.match(src, /const resetFull = freeModel\.reset \|\| '每日北京时间 00:00 重置'/,
    '站方的完整说法应保留，放进 tooltip');
  // 标题与状态行在同一行：状态行靠右且可省略，标题不换行
  assert.match(css, /\.plan-section\.free-model \.fm-title\s*\{[^}]*white-space:\s*nowrap/,
    '标题不该被状态行挤成两行');
  assert.match(css, /\.plan-section\.free-model \.fm-reset\s*\{[^}]*text-overflow:\s*ellipsis/,
    '状态行过长时应省略，而不是撑破标题行');
});

test('模型名旁边只挂百分比，不挂"剩余"两个字', () => {
  // LongCat-2.6-Flash-Preview 本身就长；badge 再写「剩余 100%」会把名字挤成省略号
  assert.match(src, /exhausted \? '已用尽' : \(pct != null \? pctTxt\(pct\)/,
    'badge 只放百分比数字');
});

test('用尽时标「今日已用尽」，不写"已作废"', () => {
  // "已作废"是资源包到期的说法；每日额度只是今天用完了，明天又有
  assert.match(src, /title: exhausted \? '今日已用尽'/, '用尽时 tooltip 应说"今日已用尽"');
  assert.match(src, /exhausted \? '已用尽'/, 'badge 上用短的「已用尽」');
});
