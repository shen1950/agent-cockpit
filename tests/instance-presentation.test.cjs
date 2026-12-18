const test = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const fs = require('node:fs');
const path = require('node:path');

/* 面板要按 DOM 节点拼出来，测试里给一个够用的最小 DOM 助手 */
class Node {
  constructor(tag, attrs = {}, ...children) {
    this.tag = tag;
    this.attrs = attrs;
    this.children = children.flat().filter(x => x != null);
    this.events = {};
  }
  appendChild(child) { this.children.push(child); }
  addEventListener(name, fn) { this.events[name] = fn; }
  click() { (this.events.click || this.onclick)?.(); }
}
const make = (tag, attrs, ...kids) => new Node(tag, attrs, ...kids);
const text = node => node instanceof Node
  ? node.children.map(text).join(' ')
  : String(node ?? '');
const nodes = (node, out = []) => {
  if (!(node instanceof Node)) return out;
  out.push(node);
  node.children.forEach(child => nodes(child, out));
  return out;
};

const ctx = vm.createContext({
  el: make,
  btn: (label, cls, handler) => new Node('button', { class: cls }, label),
  stampTime: sec => `t${sec}`,
  copyText: () => {},
  invoke: () => Promise.resolve({ ok: true }),
  run: () => Promise.resolve({ ok: true }),
  load: () => {},
});
vm.runInContext(fs.readFileSync(path.join(__dirname, '../ui/instance-presentation.js'), 'utf8'), ctx);

test('launch tools include installed aliases and legacy discovery records', () => {
  for (const app of [{id:'auto-agent驾驶舱'}, {name:'Agent 驾驶舱'}, {id:'custom-magpie'}, {exe:'D:/Apps/magpie-windows-amd64.exe'}, {name:'Cockpit Tools'}]) {
    assert.equal(ctx.isLaunchTool(app), true);
    assert.equal(ctx.capabilityLabel(app), '启动工具');
  }
  assert.equal(ctx.isLaunchTool({name:'Magpie Studio'}), false);
});
test('one Claude product retains runtime ids and chooses the installed runtime', () => {
  const cli = {id:'claude', installed:false}, desktop = {id:'claude-desktop', installed:true};
  const entries = ctx.productEntries([cli, {id:'other'}, desktop]);
  assert.equal(entries.length, 2);
  assert.equal(entries[1].id, desktop.id);
  assert.deepEqual([...entries[1].runtimeIds], ['claude', 'claude-desktop']);
  assert.equal(ctx.productEntries([cli, {...desktop, hidden:true}])[0], cli);
});

test('the launch tool panel reports the program and its running processes', () => {
  const app = {
    id: 'auto-magpie', name: 'Magpie', installed: true, discovered: true,
    exe: 'D:/Apps/magpie-windows-amd64.exe', exe_size: 47 * 1024 * 1024,
    exe_modified: 1700000000, first_seen: 1699000000,
  };
  const panel = ctx.launchToolPanel(app, {
    procs: [{
      app: 'Magpie', app_id: 'auto-magpie', windows: 2, count: 9,
      pids: '100,200', detail: '2 个窗口 · 9 个进程（含渲染/GPU 子进程）',
    }],
  });
  const body = text(panel);
  assert.match(body, /Magpie/);
  assert.match(body, /D:\/Apps\/magpie-windows-amd64\.exe/);
  assert.match(body, /47\.0 MB/);
  assert.match(body, /运行中（2 个窗口）/);
  assert.match(body, /9 个/);
  assert.match(body, /100,200/);
  assert.match(body, /自动发现/);
  // 面板里要留得住启动动作
  assert.ok(nodes(panel).some(node => node.tag === 'button' && text(node) === '启动程序'));
});

test('a launch tool that is not running says so instead of guessing', () => {
  const panel = ctx.launchToolPanel({
    id: 'auto-cockpittools', name: 'Cockpit Tools', installed: false, discovered: true, exe: '',
  }, { procs: [] });
  const body = text(panel);
  assert.match(body, /未运行/);
  assert.match(body, /未找到可执行文件/);
  assert.match(body, /—/);
});

/* 玻尔·科学空间：plain（原生 WebView2）+ 登录态就在档案目录里（.cookies）。
   标签必须是「账号切换」而不是「桌面客户端」——否则界面上没有任何入口告诉人
   这张卡能换号；同时不能出现「支持多开」（它是单实例产品，实测没接过隔离参数）。 */
test('bohrium is presented as an account-switch product, not a plain client', () => {
  const app = {
    id: 'bohrium', name: '玻尔·科学空间', kind: 'plain', installed: true,
    swap_ok: true, auth_switch: true, isolation: false, shared_profile: false,
  };
  // vm 里造出来的 Array 与宿主不是同一个 realm，deepEqual 要比内容不是比原型
  const labels = Array.from(ctx.capabilityLabels(app));
  assert.deepEqual(labels, ['账号切换']);
  assert.equal(ctx.capabilityLabel(app), '账号切换');
  // 没有登录态、也换不了号的时候退回普通桌面客户端，不许挂着点不动的标签
  const bare = { ...app, swap_ok: false, auth_switch: false };
  assert.deepEqual(Array.from(ctx.capabilityLabels(bare)), ['桌面客户端']);
});

test('newly inferred CLI uses the launch panel without promising isolation', () => {
  const app = {id:'auto-inventory-demo',launch_only:true,kind:'cli',isolatable:true};
  assert.equal(ctx.isLaunchTool(app),true);
  assert.equal(ctx.capabilityLabel(app),'仅启动');
  assert.match(ctx.launchToolPurpose(app), /原程序/);
  assert.match(text(ctx.launchToolPanel(app, {})), /命令行 Agent/);
  const tool = {id:'auto-magpie', name:'Magpie', launch_only:true};
  assert.equal(ctx.capabilityLabel(tool),'启动工具');
  assert.match(ctx.launchToolPurpose(tool), /模型路由/);
});

test('automatic capabilities separate window, account evidence, and local balances',()=>{
  const app={id:'auto-inventory-demo',name:'Moonrise',installed:true,
    adaptive:{family:'Electron 客户端',profiles:[],windows:[],direct:true}};
  assert.equal(ctx.capabilityLabel(app),'可试独立档案');
  assert.equal(ctx.isLaunchTool(app),true);
  assert.match(text(ctx.launchToolPanel(app,{})),/新建独立档案/);
  app.adaptive={...app.adaptive,multi:true,accounts:false,quota:true,
    profiles:[{name:'个人',initialized:true,running:true,meter:{left:0,total:30,unit:'积分',source:'quota.json',updated:100}},
      {name:'临时',running:false}],default_meter:{left:13,total:50,source:'usage.json',updated:123,stale:true}};
  const body=text(ctx.launchToolPanel(app,{}));
  assert.match(body,/剩余 0 \/ 30积分/);
  assert.match(body,/历史剩余 13 \/ 50/);
  assert.match(body,/切到此窗口/);
  assert.match(body,/打开档案/);
  assert.match(body,/没有可确认的额度/);
  assert.doesNotMatch(ctx.capabilityLabel(app),/账号窗口切换/);
  app.adaptive.accounts=true;
  assert.match(ctx.capabilityLabel(app),/账号窗口切换/);
  app.adaptive={direct:false,profiles:[],windows:[]};
  assert.doesNotMatch(text(ctx.launchToolPanel(app,{})),/新建独立档案|选择额度目录/);
});

test('两个已有窗口不能证明已验证多开、换号或可以新建档案',()=>{
  const app={id:'auto-inventory-package', name:'Packaged', installed:true,
    adaptive:{direct:false, parallel:true, profiles:[], windows:[{pid:12},{pid:34}]}};
  assert.match(ctx.capabilityLabel(app),/已观察到并行窗口/);
  const body=text(ctx.launchToolPanel(app,{}));
  assert.match(body,/已有窗口 · PID 12/);
  assert.match(body,/已有窗口 · PID 34/);
  assert.doesNotMatch(body+ctx.capabilityLabel(app),/已验证多开|新建独立档案|选择额度目录|账号窗口切换/);
});

test('本机配置、历史快照和订阅表分别提示，不授予操作能力',()=>{
  const app={id:'auto-inventory-sample',name:'Example',installed:true,
    adaptive:{direct:false,profiles:[],windows:[],sources:{profile:true,records:[]}}};
  assert.match(text(ctx.launchToolPanel(app,{})),/找到客户端配置，尚未确认账号/);
  app.adaptive.sources={records:['sync','database','snapshot','private'],plan_schema:true,deferred:true};
  const body=text(ctx.launchToolPanel(app,{}));
  assert.match(body,/账号快照、上次同步记录、账号档案表/);
  assert.match(body,/尚未找到可核实的剩余额度/);
  assert.match(body,/跳过这次读取/);
  app.adaptive.sources={files:2,ambiguous:true};
  assert.match(text(ctx.launchToolPanel(app,{})),/找到多份额度快照/);
  assert.match(text(ctx.launchToolPanel(app,{})),/暂停自动关联/);
  assert.doesNotMatch(body,/private|新建独立档案|切到此窗口/);
  assert.doesNotMatch(ctx.capabilityLabel(app),/账号窗口切换|本机额度/);
});
