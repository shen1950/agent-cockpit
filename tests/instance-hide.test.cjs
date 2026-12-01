/* 隐藏是**单向联动**（她 2026-12-01）：「实例卡片隐藏了其他都隐藏，其他的不会影响实例卡片」。
     ① 账号卡隐藏（registry 实例记录的 `hidden`）= 总开关
        → 账号库页不摆这张卡 + 签到行藏掉 + 临期提醒藏掉；恢复时一起放回来。
     ② 签到隐藏（checkin.json 的 hidden_accounts）= 只管签到那几行
        → 不写账号卡记录，账号库页的卡片照旧摆着。
     ③ 临期提醒隐藏（浏览器 localStorage）= 只管那一笔
        → 同样不影响账号卡。
   背景：她发现在签到页藏了 Qoder 的号，账号库页的卡片也跟着没了，而那个实例她还要用。 */
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const read = rel => fs.readFileSync(path.join(__dirname, '..', rel), 'utf8');
const app = read('ui/app.js');
const checkin = read('src-tauri/src/checkin.rs');
const expiry = read('ui/expiry-alerts.js');

const slice = (source, from, to) => {
  const start = source.indexOf(from);
  assert.ok(start > 0, `找不到 ${from}`);
  const end = to ? source.indexOf(to, start) : source.indexOf('\n}', start);
  assert.ok(end > start, `找不到 ${from} 的结尾`);
  return source.slice(start, end);
};

test('账号卡页：隐藏的号不进列表，底部给出可展开的恢复入口', () => {
  const src = slice(app, 'function renderCards(', 'function claudeDesktopPanel(');
  assert.match(src, /i\.hidden !== true/, '可见卡片要按 hidden 过滤');
  assert.match(src, /已隐藏 \$\{hiddenList\.length\} 个账号/, '底部要说明藏了几个');
  assert.match(src, /S\.cardShowHidden/, '展开/收起要可切换');
  assert.match(src, /card-hidden/, '展开后要按灰色卡画');
});

test('账号卡隐藏是总开关：前端连带改账号卡、签到与临期三份视图', () => {
  const src = slice(app, 'async function toggleCardHidden(');
  assert.match(src, /hide_card/);
  assert.match(src, /unhide_card/);
  assert.match(src, /S\.data\.instances/, '账号库页那张卡的隐藏');
  assert.match(src, /S\.checkin\.items/, '签到页那一行要跟着隐藏/恢复');
  // 临期提醒读的是账号卡那份 hidden（后端 state 输出），前端不用再改
  assert.match(expiry, /instance\.hidden === true/, '临期提醒要跟着账号卡隐藏');
});

test('账号卡隐藏写账号卡记录，并联动签到清单', () => {
  const card = slice(checkin, 'pub fn set_card_hidden(');
  assert.match(card, /registry::set_instance_hidden/, '要写账号卡自己的 hidden');
  assert.match(card, /sync_checkin_hidden/, '要联动签到：把同一个号写进/移出签到清单');
});

test('签到隐藏只写自己的清单，不碰账号卡', () => {
  const acct = checkin.slice(checkin.indexOf('pub fn set_account_hidden('),
    checkin.indexOf('pub fn set_card_hidden('));
  assert.doesNotMatch(acct, /set_instance_hidden/,
    '签到隐藏不能再写账号卡的 hidden——那会让账号库页的卡片一起消失');
  assert.match(acct, /sync_checkin_hidden/, '签到隐藏要更新自己的清单与缓存');
  assert.match(acct, /per_account/, '签到页的隐藏要保留原来的产品限制');
});

test('签到账号行的隐藏读独立清单，且清单会落盘（刷新后不失效）', () => {
  const items = slice(checkin, 'pub fn account_items(', '\n/// 签到隐藏的账号清单');
  assert.match(items, /account_hidden\(/, '账号行要按清单判断隐藏');
  assert.doesNotMatch(items, /m\["hidden"\]/,
    '账号行的隐藏不能来自账号卡记录');
  const sync = slice(checkin, 'fn sync_checkin_hidden(');
  assert.match(sync, /set_hidden_key/, '清单要写进 state，刷新重建账号行时才认得');
  assert.match(sync, /save_state\(&st\)/, '清单要落盘');
  // 领取也不该被账号卡的隐藏拦住
  const claim = slice(checkin, 'pub fn claim(');
  assert.match(claim, /account_hidden\(&load_state\(\), store, name\)/);
});
