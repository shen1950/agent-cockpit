const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const source = fs.readFileSync(path.join(__dirname, '../ui/discovery-review.js'), 'utf8');
const modPromise = import(`data:text/javascript;base64,${Buffer.from(source).toString('base64')}`);

class FakeNode {
  constructor(tag, attrs = {}, ...children) {
    this.tag = tag;
    this.attrs = { ...attrs };
    this.children = [];
    this.events = {};
    for (const [key, value] of Object.entries(attrs)) this[key] = value;
    this.append(...children);
  }
  append(...children) {
    for (const child of children.flat()) if (child !== null && child !== undefined && child !== false) this.children.push(child);
  }
  appendChild(child) { this.append(child); return child; }
  replaceChildren(...children) { this.children = []; this.append(...children); }
  removeChild(child) { this.children.splice(this.children.indexOf(child), 1); return child; }
  addEventListener(name, handler) { this.events[name] = handler; }
  get firstChild() { return this.children[0] ?? null; }
  get textContent() { return this.children.map(child => child instanceof FakeNode ? child.textContent : String(child)).join(''); }
  set textContent(value) { this.children = [String(value ?? '')]; }
  async click() { if (!this.disabled) return this.events.click?.(); }
  dispatch(name) { return this.events[name]?.({ target: this }); }
}

const el = (tag, attrs = {}, ...children) => new FakeNode(tag, attrs, ...children);
const btn = (label, cls, handler, title) => {
  const button = el('button', { class: `btn ${cls || ''}`.trim(), title }, label);
  button.addEventListener('click', handler);
  return button;
};
const makeHost = () => new FakeNode('host');
const walk = (root, result = []) => {
  if (!(root instanceof FakeNode)) return result;
  result.push(root);
  for (const child of root.children) walk(child, result);
  return result;
};
const byText = (root, tag, label) => walk(root).find(node => node.tag === tag && node.textContent === label);
const makeCandidate = (id, fields = {}) => ({
  id, name: `程序 ${id}`, path: `C:/Apps/${id}.exe`, launch: `${id}.exe`, entry_key: `entry-${id}`,
  sources: ['桌面快捷方式'], status: 'pending', suggested: true, reasons: ['本机发现'], executable: true, ...fields,
});
const view = (candidates, extra = {}) => ({
  ok: true, candidates, counts: { total: candidates.length }, scanned_at: '2026-11-21T10:00:00Z',
  rules_path: 'C:/AgentCockpit/discovery-rules.json', ...extra,
});
async function makeModule(options = {}) {
  const mod = await modPromise;
  const notices = [];
  const apiCalls = [];
  const instance = mod.createDiscoveryReview({
    el, btn,
    invoke: async (command, args) => {
      apiCalls.push({ command, args });
      return options.invoke ? options.invoke(command, args, apiCalls.length) : view([]);
    },
    toast: (message, success) => notices.push({ message, success }),
    reload: options.reload || (() => {}),
  });
  return { ...mod, instance, notices, apiCalls };
}


test('筛选、搜索、计数与分页按候选数据工作', async () => {
  const { filterCandidates, listCounts, paginateCandidates, formatCandidateStatus, formatSources, formatReasons } = await modPromise;
  const candidates = [
    makeCandidate('a'),
    makeCandidate('b', { status: 'recognized', publisher: 'Northwind' }),
    makeCandidate('c', { status: 'excluded', reasons: ['手动排除'] }),
  ];
  assert.deepEqual(filterCandidates(candidates).map(item => item.id), ['a']);
  assert.deepEqual(filterCandidates(candidates, { status: 'all', query: 'northwind' }).map(item => item.id), ['b']);
  assert.deepEqual(filterCandidates(candidates, { status: 'all', query: '手动排除' }).map(item => item.id), ['c']);
  assert.deepEqual(listCounts(candidates), { total: 3, pending: 1, recognized: 1, excluded: 1 });
  const many = Array.from({ length: 65 }, (_, index) => makeCandidate(index));
  assert.deepEqual(paginateCandidates(many, 2).items.map(item => item.id), many.slice(30, 60).map(item => item.id));
  assert.equal(paginateCandidates(many, 99).page, 3);
  assert.equal(formatCandidateStatus({ decision: 'include' }), '已识别');
  assert.equal(formatSources(['注册表', '开始菜单']), '注册表、开始菜单');
  assert.equal(formatReasons(['名称匹配', '路径匹配']), '名称匹配；路径匹配');
});


test('默认只显示可处理的建议，安全渲染元数据，扫描、规则和审核共用结果', async () => {
  assert.doesNotMatch(source, /innerHTML/);
  const dangerous = '<img src=x onerror=alert(1)>';
  const candidates = [
    makeCandidate('good', { name: dangerous }),
    makeCandidate('known', { name: '内置产品', known_id: 'builtin-x' }),
  ];
  let reloads = 0;
  const fixture = await makeModule({
    invoke: async (command, args) => {
      const action = command === 'scan_inventory' ? command : args.payload.action;
      if (action === 'discovery_view') return view(candidates);
      if (action === 'scan_inventory') return { ok: true, discovery: view(candidates) };
      if (action === 'discovery_rules') return view(candidates, { rules_path: 'C:/local/rules.json' });
      if (action === 'discovery_decide') {
        const status = args.payload.decision === 'include' ? 'recognized' : args.payload.decision === 'exclude' ? 'excluded' : 'pending';
        return view(candidates.map(candidate => candidate.id === args.payload.id ? { ...candidate, status, decision: args.payload.decision } : candidate));
      }
      throw new Error(`未知 action: ${action}`);
    },
    reload: () => { reloads += 1; },
  });
  const host = makeHost();
  await fixture.instance.render(host);
  assert.ok(host.textContent.includes(dangerous));
  assert.equal(walk(host).filter(node => node.tag === 'img').length, 0);
  assert.doesNotMatch(host.textContent, /内置产品/);
  const statusFilter = walk(host).find(node => node.tag === 'select');
  statusFilter.value = 'all';
  statusFilter.dispatch('change');
  const knownCard = walk(host).find(node => node.tag === 'article' && node.textContent.includes('内置产品'));
  assert.ok(knownCard);
  assert.equal(walk(knownCard).some(node => node.tag === 'button' && /排除|移除/.test(node.textContent)), false);
  assert.equal(fixture.apiCalls[0].command, 'action');
  assert.deepEqual(fixture.apiCalls[0].args.payload, { action: 'discovery_view' });

  await byText(host, 'button', '扫描 Agent').click();
  assert.deepEqual(fixture.apiCalls.map(call => call.command), ['action', 'scan_inventory']);

  const rules = walk(host).find(node => node.tag === 'textarea' && node.aria?.label === '本地规则 JSON');
  rules.value = JSON.stringify({ version: 1, rules: [{ id: 'local-rule', match_names: ['Test'] }] });
  await byText(host, 'button', '验证并导入').click();
  assert.deepEqual(fixture.apiCalls.at(-1).args.payload, {
    action: 'discovery_rules', rules: { version: 1, rules: [{ id: 'local-rule', match_names: ['Test'] }] },
  });
  rules.value = JSON.stringify({ version: 1, rules: [] });
  const beforeEmpty = fixture.apiCalls.length;
  await byText(host, 'button', '验证并导入').click();
  assert.equal(fixture.apiCalls.length, beforeEmpty, '空规则不能调用后端或清空已有规则');

  statusFilter.value = 'all';
  statusFilter.dispatch('change');
  await byText(host, 'button', '收录').click();
  assert.deepEqual(fixture.apiCalls.at(-1).args.payload, { action: 'discovery_decide', id: 'good', decision: 'include' });
  await byText(host, 'button', '忽略').click();
  assert.deepEqual(fixture.apiCalls.at(-1).args.payload, { action: 'discovery_decide', id: 'good', decision: 'exclude' });
  await byText(host, 'button', '恢复自动判断').click();
  assert.deepEqual(fixture.apiCalls.at(-1).args.payload, { action: 'discovery_decide', id: 'good', decision: 'reset' });
  await Promise.resolve();
  assert.equal(reloads, 5);
  assert.ok(fixture.notices.some(item => item.success === true && item.message === '已收录到 Agent 列表'));
});


test('审核失败不刷新也不显示成功', async () => {
  let reloads = 0;
  const fixture = await makeModule({
    invoke: async (_command, args) => args.payload.action === 'discovery_view'
      ? view([makeCandidate('fail')])
      : { ok: false, msg: '后端拒绝本次操作' },
    reload: () => { reloads += 1; },
  });
  const host = makeHost();
  await fixture.instance.render(host);
  await byText(host, 'button', '收录').click();
  assert.equal(reloads, 0);
  assert.ok(fixture.notices.some(item => item.success === false && item.message === '后端拒绝本次操作'));
  assert.equal(fixture.notices.some(item => item.success === true && item.message === '已收录到 Agent 列表'), false);
});


test('重复 render 时较早的异步读取不能覆盖新 DOM', async () => {
  let resolveFirst;
  let resolveSecond;
  let calls = 0;
  const fixture = await makeModule({
    invoke: () => new Promise(resolve => {
      calls += 1;
      if (calls === 1) resolveFirst = resolve;
      else resolveSecond = resolve;
    }),
  });
  const host = makeHost();
  const first = fixture.instance.render(host);
  const second = fixture.instance.render(host);
  resolveSecond(view([makeCandidate('new', { name: '最新 DOM' })]));
  await second;
  resolveFirst(view([makeCandidate('old', { name: '过期 DOM' })]));
  await first;
  assert.match(host.textContent, /最新 DOM/);
  assert.doesNotMatch(host.textContent, /过期 DOM/);
});

test('报告按可用产品计数，技术路径默认折叠，普通程序可以找回', async () => {
  const fixture = await makeModule({ invoke: async () => view([
    makeCandidate('other', { suggested:false, name:'Editor' }),
    makeCandidate('icon', { executable:false, name:'SampleFolder_仅目录' }),
  ], { products:[{name:'ChatGPT', path:'C:/v2/ChatGPT.exe', hidden:true}],
    tools:[{name:'Magpie'}], copilot_host:{name:'GitHub Copilot'},
    report: { reclassified:[{name:'Orbit'}], changed:[{name:'ChatGPT'}], missing:[{name:'豆包'}] } }) });
  const host = makeHost();
  await fixture.instance.render(host);
  assert.match(host.textContent, /找到 1 个可用 Agent/);
  assert.match(host.textContent, /入口变化ChatGPT/);
  assert.match(host.textContent, /另有启动工具 · Magpie/);
  assert.match(host.textContent, /尚未验证 GitHub Copilot/);
  assert.match(host.textContent, /1 个已在侧栏隐藏/);
  assert.match(host.textContent, /不再计入 AgentOrbit/);
  assert.match(host.textContent, /程序仍在本机/);
  assert.match(host.textContent, /暂未找到豆包/);
  assert.doesNotMatch(host.textContent, /卸载|Editor|SampleFolder_仅目录/);
  const details = walk(host).find(n => n.tag === 'details' && n.textContent.includes('C:/v2'));
  assert.ok(details && !details.open);
  const input = walk(host).find(n => n.type === 'search');
  input.value = 'Editor';
  input.dispatch('input');
  assert.ok(byText(host, 'button', '收录'));
});

test('重复点击只探测一次，失败时保留上一次成功结果，重试清除警告', async () => {
  let finish;
  const data = view([], { products:[], report:{first_run:true} });
  let scans = 0;
  const fixture = await makeModule({ invoke: cmd => {
    if (cmd === 'action') return data;
    if (++scans > 1) return {ok:true, discovery:view([], {products:[], report:{}})};
    return new Promise(resolve => { finish = resolve; });
  }});
  const host = makeHost();
  await fixture.instance.render(host);
  const first = fixture.instance.scan();
  await fixture.instance.scan();
  assert.equal(scans, 1);
  assert.ok(byText(host,'button','扫描中…').disabled);
  finish({ok:false, msg:'扫描超时'});
  await first;
  assert.match(host.textContent, /扫描超时/);
  assert.match(host.textContent, /首次扫描/);
  await fixture.instance.scan();
  assert.doesNotMatch(host.textContent, /扫描超时/);
  assert.match(host.textContent, /没有变化/);
});

test('侧栏只有一个扫描动作，手动添加单独保留，页面轮询不重建发现列表', () => {
  const html = fs.readFileSync(path.join(__dirname,'../ui/index.html'),'utf8');
  const app = fs.readFileSync(path.join(__dirname,'../ui/app.js'),'utf8');
  assert.equal((html.match(/id="btn-scan"/g) || []).length, 1);
  assert.match(html, /id="btn-add-app".*手动添加/);
  assert.doesNotMatch(html + app, /btn-inv|扫描登记|多半是卸载了|stale_paths/);
  assert.match(app, /'help', 'about', 'discovery'/);
});

test('automatic admission shows evidence, keeps permission separate and supports ignoring',async () => {
  const data = view([makeCandidate('new',{status:'recognized',inferred:true,suggested:false,reasons:['软件包明确声明 AI 助手']})],
    { products:[{id:'new',name:'Novel',path:'D:/Novel.exe'}], capabilities:{new:{launch_only:true}}, report:{} });
  const fixture=await makeModule({invoke:async () => data});
  const host=makeHost();
  await fixture.instance.render(host);
  const filter=walk(host).find(n=>n.tag==='select');
  filter.value='inferred'; filter.dispatch('change');
  assert.match(host.textContent,/自动识别 · 仅启动/);
  assert.match(host.textContent,/软件包明确声明/);
  await byText(host,'button','忽略').click();
  assert.deepEqual(fixture.apiCalls.at(-1).args.payload,{action:'discovery_decide',id:'new',decision:'exclude'});
});

test('extra scan folders are explicitly saved and only then scanned',async () => {
  const data=view([],{roots:['D:/AI']});
  const fixture=await makeModule({invoke:async key=>key==='scan_inventory'?{ok:true,discovery:data}:data});
  const host=makeHost(); await fixture.instance.render(host);
  const folders=walk(host).find(n=>n.tag==='textarea' && n.aria?.label?.includes('额外扫描目录'));
  assert.equal(folders.value,'D:/AI');
  folders.value='D:/AI\n  D:/New  '; folders.dispatch('input');
  await byText(host,'button','保存目录并扫描').click();
  assert.deepEqual(fixture.apiCalls.at(-2).args.payload,{action:'discovery_roots',roots:['D:/AI','D:/New']});
  assert.equal(fixture.apiCalls.at(-1).command,'scan_inventory');
});

test('automatic capabilities appear independently in discovery',async ()=>{
  const {capabilitySummary}=await modPromise;
  const summarize=adaptive=>capabilitySummary({adaptive,launch_only:true});
  assert.equal(summarize({quota:true}), '本机额度');
  assert.equal(summarize({sources:{records:['snapshot'],plan_schema:true}}),'有历史账号记录');
  assert.equal(summarize({sources:{profile:true,records:[],plan_schema:true}}),'仅启动');
  assert.equal(summarize({family:'Electron'}), '可试独立档案');
  assert.equal(summarize({multi:true,accounts:true,quota:true}), '已验证多开 · 账号窗口切换 · 本机额度');
  assert.equal(summarize({windows:[{pid:27}]}),'窗口切换');
  assert.equal(summarize({parallel:true, windows:[{pid:1},{pid:2}]}),'已观察到并行窗口 · 窗口切换');
});
