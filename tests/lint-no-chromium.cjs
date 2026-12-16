// 门禁：tests/ 下不许再出现启动 Chromium 的写法。
// 每跑一次 chromium.launch / channel:'chrome' / channel:'msedge'，Windows 安全日志就多一条 4625
// 登录失败，10 分钟内满 10 条会把本机账户锁 10 分钟，PIN 也一起失效（2026-11-17 出过事）。
// 规则：~/.agents/rules/windows-chromium-account-lockout.md
//
// 跑法：node tests/lint-no-chromium.cjs   或   npm test（已挂在这条前面）
// 白名单里只放确实需要 Blink 专有能力、且换不掉的那一个。
const fs = require('node:fs');
const path = require('node:path');

// 白名单：确实需要 Blink/WebView2 专有能力、换不掉的那几个。
// 它们必须经过 tests/chromium-guard.cjs 启动（默认跳过，ALLOW_CHROMIUM_TESTS=1 才跑），
// 下面第二段会检查这一点——光进白名单、不接闸门照样报错。
const ALLOW = new Set([
  'typography-layout.test.cjs',   // CDP CSS.getPlatformFontsForNode：实际渲染字体
  'chatgpt-layout.test.cjs',      // 详情页导航在 Firefox 下 DOM 顺序/数量与 WebView2 不一致
  'reminders-design.test.cjs',    // 鼠标拖拽落点与状态字段在 Firefox 下取值不同
  'home-agent-sort.test.cjs',     // 拖拽排序事件在 Firefox 下不触发
  'gateway-routes.test.cjs',      // 切换 Agent 后模型列表加载时序与 WebView2 不同
]);

const BANNED = [
  [/chromium\s*\.\s*launch\s*\(/, 'chromium.launch() 会新建浏览器配置'],
  [/chromium\s*\.\s*connectOverCDP\s*\(/, 'connectOverCDP() 仍要 Chromium 进程'],
  [/channel\s*:\s*['"]chrome['"]/, "channel:'chrome' 用的是系统 Chrome，同样是新配置启动"],
  [/channel\s*:\s*['"]msedge['"]/, "channel:'msedge' 用的是 Edge，同一个账户计数"],
  [/PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH/, '指定 chromium 可执行文件同样是新进程'],
];

const dir = __dirname;
const hits = [];
const unguarded = [];
for (const name of fs.readdirSync(dir)) {
  if (!name.endsWith('.cjs') || name === path.basename(__filename) || name === 'chromium-guard.cjs') continue;
  const src = fs.readFileSync(path.join(dir, name), 'utf8');
  const lines = src.split('\n');
  // 白名单里的文件必须经过闸门：默认跳过，显式开启才启动 Chromium
  if (ALLOW.has(name) && !/launchChromium\s*\(/.test(src)) unguarded.push(name);
  if (ALLOW.has(name)) continue;
  lines.forEach((line, i) => {
    // 注释里提到这些词不算违规：只有真正调用才算
    const code = line.replace(/\/\/.*$/, '').replace(/\/\*[\s\S]*?\*\//g, '');
    for (const [re, why] of BANNED) {
      if (re.test(code)) hits.push(`${name}:${i + 1}  ${why}\n    ${line.trim()}`);
    }
  });
}

if (unguarded.length) {
  console.error('✗ 这些白名单用例没有接 tests/chromium-guard.cjs，会被随手跑起来：');
  for (const n of unguarded) console.error('  ' + n);
  console.error('\n改用：const launchChromium = require(\'./chromium-guard.cjs\');');
  process.exit(1);
}

if (hits.length) {
  console.error('✗ 这些测试会启动 Chromium，每跑一次给 Windows 账户记一笔失败登录：\n');
  for (const h of hits) console.error('  ' + h);
  console.error('\n改用 Firefox：const { firefox } = require(\'playwright\'); firefox.launch({ headless: true })');
  console.error('确实换不掉的，才允许加进本文件的 ALLOW 并在文件头写明原因。');
  process.exit(1);
}
console.log(`no-chromium: ${ALLOW.size} 个白名单用例之外，tests/ 已无 Chromium 启动写法。`);
