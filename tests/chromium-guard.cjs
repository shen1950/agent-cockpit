// 需要 Chromium 才能给结论的用例，统一从这里启动浏览器。
//
// 为什么要这道闸：本机每启动一次 Chromium，Windows 安全日志就多一条 4625 登录失败，
// 10 分钟内满 10 条会把账户锁 10 分钟，PIN 一起失效（2026-11-17 出过事）。
// 规则：~/.agents/rules/windows-chromium-account-lockout.md
//
// 所以这些用例默认**不跑**，只在显式开启时才启动：
//   1. 先用管理员 PowerShell 核对基线，确认没有正在累积的失败登录：
//      Get-WinEvent -FilterHashtable @{LogName='Security'; Id=4625,4740; StartTime=(Get-Date).AddHours(-1)}
//   2. 同一个 shell 里只跑一次，不重试：
//      ALLOW_CHROMIUM_TESTS=1 node tests/<名字>.test.cjs
//
// 换不掉的几种情况（都是「Firefox 没有等价能力」而不是「懒得改」）：
//   typography-layout  CDP 的 CSS.getPlatformFontsForNode 取实际渲染字体
//   chatgpt-layout     Firefox 下详情页导航按钮的 DOM 顺序/数量与 WebView2 不一致
//   reminders-design   鼠标拖拽落点与状态字段在 Firefox 下取值不同
//   home-agent-sort    拖拽排序事件在 Firefox 下不触发
//   gateway-routes     切换 Agent 后模型列表的加载时序与 WebView2 不同
// 这些结论只对 WebView2（产品真实运行时）有效，Firefox 的通过/失败都不作数。
const WHY = '这个用例只能靠 Chromium 给结论（Firefox 无等价能力），结论只对 WebView2 有效。';

module.exports = function launchChromium(chromium, name, opts) {
  if (process.env.ALLOW_CHROMIUM_TESTS !== '1') {
    console.log(`SKIP ${name}：${WHY}`);
    console.log('     要跑就先核对 Security 4625/4740 基线，然后 ALLOW_CHROMIUM_TESTS=1 只跑一次，别重试。');
    process.exit(0);
  }
  console.log(`WARN ${name}：正在启动 Chromium，本次会占用 Windows 账户的一次登录失败计数。`);
  return chromium.launch(opts);
};
