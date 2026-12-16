const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const context = vm.createContext({});
vm.runInContext(fs.readFileSync(require.resolve('../ui/instance-presentation.js'), 'utf8'), context);
test('switching and multiple windows are independent capabilities', () => {
  for (const id of ['workbuddy', 'workbuddy-intl', 'zcode']) {
    const app = {id, independent_windows: [], auth_switch: id !== 'zcode'};
    assert.deepEqual(Array.from(context.capabilityLabels(app)), ['账号切换', '支持多开']);
  }
  assert.deepEqual(Array.from(context.capabilityLabels({id:'cursor', isolatable:true,swap_ok:true})), ['账号切换','支持多开']);
  for (const [extra,expected] of [[{shared_profile:true},'客户端内换号'], [{swap_ok:true},'客户端内换号']]) {
    assert.deepEqual(Array.from(context.capabilityLabels({id:'raccoon', independent_windows:[], ...extra})), [expected,'支持多开']);
  }
});
test('account capability and runtime type use distinct colours', () => {
  for (const [input, label, tone] of [
    [{id:'zcode'}, '账号切换', 'no'],
    [{id:'antigravity'}, '账号切换', 'no'],
    [{id:'auto-magpie'}, '启动工具', 'cli'],
    [{id:'claude-desktop'}, '桌面客户端', 'cli'],
    [{id:'claude',runtimeIds:['claude','claude-desktop']}, '命令行与桌面端', 'cli'],
  ]) {
    assert.equal(context.capabilityLabel(input), label);
    assert.equal(context.capabilityTone(label), tone);
  }
});

function actions(app, instance = {}) {
  const calls = [];
  const button = (textContent, css, click) => ({textContent, click});
  const spy = action => (...args) => calls.push([action, ...args]);
  Object.assign(context, { btn: button, run: (action, payload) => calls.push([action, payload.app, payload.name]),
    authSwitch: spy('authSwitch'), openClient: spy('openClient'), recoverAuthPack: spy('recover'),
    zcodeAction: spy('zcodeAction'), openDetail: spy('detail'), swapSetAndLaunch: spy('swap') });
  const i = {app:app.id, name:'B', ...instance};
  return {buttons:context.accountWindowActions(i, {independent_windows:[], ...app}), calls};
}
test('saved WorkBuddy account has separate launch and native switch actions', () => {
  const {buttons, calls} = actions({id:'workbuddy', auth_switch:true, shared_profile:true}, {auth_pack:true});
  assert.equal(buttons.start.textContent, '启动');
  assert.equal(buttons.change.textContent, '切换账号并打开');
  buttons.start.click();
  buttons.change.click();
  assert.deepEqual(calls, [['profile_start_account','workbuddy','B'], ['authSwitch','workbuddy','B']]);
});
test('native current, prior isolated instance and bound profile each reuse their own window', () => {
  for (const [app,i,action] of [
    [{id:'workbuddy'}, {logged_in:true}, 'openClient'],
    [{id:'raccoon',isolatable:true}, {}, 'launch'],
    [{id:'workbuddy', independent_windows:[{account:'B',running:false}]}, {logged_in:true}, 'profile_start_account'],
  ]) {
    const {buttons,calls} = actions(app,i);
    buttons.start.click();
    assert.deepEqual(calls, [[action,app.id,'B']]);
  }
  const {buttons} = actions({id:'workbuddy',independent_windows:[{account:'B',running:true}]});
  assert.equal(buttons.start.disabled,true);
  assert.equal(context.legacyWindows({independent_windows:[{account:'B'}]}),null);
});
test('switch respects manual login, missing and mismatched credentials', () => {
  for (const [app,i,expected,label] of [
    [{id:'raccoon',shared_profile:true},{},'openClient','打开并手动换号'],
    [{id:'workbuddy',auth_switch:true},{auth_pack:true,pack_foreign:true},'recover','恢复登录凭据'],
    [{id:'zcode'},{zcode_auth:{has_auth:true}},'zcodeAction','切换账号并打开'],
    [{id:'zcode'},{},'detail','添加登录凭据'],
  ]) {
    const {buttons,calls} = actions(app,i);
    assert.equal(buttons.change.textContent,label);
    buttons.change.click();
    assert.equal(calls[0][0],expected);
  }
});

test('Trae 多开：每个号一个窗口，默认窗口的号复用登录，其余号走独立档案', () => {
  // 2026-12-06 语义变了：Trae CN 多开成立后没有「切换账号」，
  // 「打开日常窗口 / 打开独立窗口」合并成一个「打开窗口」：
  //   · 本机默认窗口此刻登的就是这个号（logged_in）→ launch_app，复用登录
  //   · 其余号 → profile_start_account，开它自己的独立档案窗口
  // 「独立窗口运行中」时按钮变「已启动」且不可点。
  {
    // 默认窗口登的就是这个号 → 直接开默认窗口
    const {buttons, calls} = actions({id:'traework-cn'}, {logged_in:true});
    assert.equal(buttons.start.textContent, '打开窗口');
    assert.equal(buttons.change, null, '多开后不再有第二个入口');
    buttons.start.click();
    assert.deepEqual(calls, [['launch_app','traework-cn','B']]);
  }
  {
    // 不是默认窗口那个号 → 开自己的独立档案窗口
    const {buttons, calls} = actions({id:'traework-cn'});
    assert.equal(buttons.start.textContent, '打开窗口');
    buttons.start.click();
    assert.deepEqual(calls, [['profile_start_account','traework-cn','B']]);
  }
  {
    // 独立窗口已经开着 → 按钮锁定，不重复开
    const {buttons, calls} = actions({id:'traework-cn', independent_windows:[{account:'B', running:true}]});
    assert.equal(buttons.start.textContent, '已启动');
    assert.equal(buttons.start.disabled, true);
    assert.deepEqual(calls, []);
  }
  {
    // 默认窗口那个号本来就在跑 → 也锁定
    const {buttons, calls} = actions({id:'traework-cn'}, {logged_in:true, running:true});
    assert.equal(buttons.start.textContent, '已启动');
    assert.equal(buttons.start.disabled, true);
    assert.deepEqual(calls, []);
  }
});
