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
  // 领取守卫：显式账号与产品行（解析当前登录号）都要拦被隐藏的号
  const claim = slice(checkin, 'fn claim_with_source(');
  assert.match(claim, /account_hidden\(&load_state\(\), store, name\)/);
  assert.match(claim, /acct\.is_none\(\) && per_account\(store\)/,
    '产品行不传 account 时也要解析当前登录号再查隐藏，否则 qoder/qoder-cn 能绕过去');
});

test('卡隐藏与签到隐藏分两份清单，恢复卡不清掉用户的独立选择', () => {
  assert.match(checkin, /fn card_hidden_list\(/, '要有卡隐藏那份清单');
  assert.match(checkin, /"hidden_by_card"/, '卡隐藏键落在 hidden_by_card');
  const ah = slice(checkin, 'fn account_hidden(');
  assert.match(ah, /hidden_list\(st\)/);
  assert.match(ah, /card_hidden_list\(st\)/, '两份清单任一命中都算隐藏');
  const card = slice(checkin, 'pub fn set_card_hidden(');
  assert.match(card, /sync_checkin_hidden\(store, name, hide, true\)/, '卡联动写卡那份');
  const acct = checkin.slice(checkin.indexOf('pub fn set_account_hidden('),
    checkin.indexOf('pub fn set_card_hidden('));
  assert.match(acct, /sync_checkin_hidden\(store, name, hide, false\)/, '签到隐藏写用户那份');
  assert.match(acct, /return set_card_hidden\(app_id, name, false\)/,
    '卡隐藏导致的行隐藏，恢复时委托恢复卡，不再死胡同');
});

test('单卡隐藏也展开（含整机一份登录态的产品），刷新按清单补标记，改名迁移隐藏键', () => {
  const items = slice(checkin, 'pub fn account_items(', '\n/// 签到隐藏的账号清单');
  assert.match(items, /cards\.len\(\) < 2 && !cards\.first\(\)\.is_some_and\(\|\(_, hidden\)\| \*hidden\)/,
    '唯一的号被隐藏就要摆出隐藏行，不再限定 per_account');
  assert.match(checkin, /fn reconcile_hidden_marks\(/, '刷新取锁后按清单补齐隐藏标记');
  assert.match(checkin, /fn rename_hidden_keys\(/, '改名要迁移两份隐藏清单的键');
  assert.match(checkin, /pub fn reconcile_card_hidden_once\(/, '启动对账旧数据');
});
