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
  sources: ['桌面快捷方式'], status: 'pending', reasons: ['本机发现'], executable: true, ...fields,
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


test('安全渲染元数据，并按约定调用刷新、盘点、规则合并和审核', async () => {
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
      if (action === 'scan_inventory') return { ok: true, old_field: true, discovery: { scanned_at: '2026-11-21T10:00:00Z' } };
      if (action === 'discovery_rules') return { ok: true, rules_path: 'C:/local/rules.json' };
      if (action === 'discovery_decide') {
        const status = args.payload.decision === 'include' ? 'recognized' : args.payload.decision === 'exclude' ? 'excluded' : 'pending';
        return view(candidates.map(candidate => candidate.id === args.payload.id ? { ...candidate, status } : candidate));
      }
      throw new Error(`未知 action: ${action}`);
    },
    reload: () => { reloads += 1; },
  });
  const host = makeHost();
  await fixture.instance.render(host);
  assert.ok(host.textContent.includes(dangerous));
  assert.equal(walk(host).filter(node => node.tag === 'img').length, 0);
  const knownCard = walk(host).find(node => node.tag === 'article' && node.textContent.includes('内置产品'));
  assert.ok(knownCard);
  assert.equal(walk(knownCard).some(node => node.tag === 'button' && /排除|移除/.test(node.textContent)), false);
  assert.equal(fixture.apiCalls[0].command, 'action');
  assert.deepEqual(fixture.apiCalls[0].args.payload, { action: 'discovery_view' });

  await byText(host, 'button', '刷新候选').click();
  assert.deepEqual(fixture.apiCalls.at(-1).args.payload, { action: 'discovery_view' });
  await byText(host, 'button', '重新盘点').click();
  assert.deepEqual(fixture.apiCalls.slice(-2).map(call => call.command === 'scan_inventory' ? call.command : call.args.payload.action), ['scan_inventory', 'discovery_view']);

  const rules = walk(host).find(node => node.tag === 'textarea');
  rules.value = JSON.stringify({ version: 1, rules: [{ id: 'local-rule', match_names: ['Test'] }] });
  await byText(host, 'button', '验证并导入').click();
  assert.deepEqual(fixture.apiCalls.at(-1).args.payload, {
    action: 'discovery_rules', rules: { version: 1, rules: [{ id: 'local-rule', match_names: ['Test'] }] },
  });
  rules.value = JSON.stringify({ version: 1, rules: [] });
  const beforeEmpty = fixture.apiCalls.length;
  await byText(host, 'button', '验证并导入').click();
  assert.equal(fixture.apiCalls.length, beforeEmpty, '空规则不能调用后端或清空已有规则');

  const statusFilter = walk(host).find(node => node.tag === 'select');
  statusFilter.value = 'all';
  statusFilter.dispatch('change');
  await byText(host, 'button', '识别并收录').click();
  assert.deepEqual(fixture.apiCalls.at(-1).args.payload, { action: 'discovery_decide', id: 'good', decision: 'include' });
  await byText(host, 'button', '排除').click();
  assert.deepEqual(fixture.apiCalls.at(-1).args.payload, { action: 'discovery_decide', id: 'good', decision: 'exclude' });
  await byText(host, 'button', '恢复自动判断').click();
  assert.deepEqual(fixture.apiCalls.at(-1).args.payload, { action: 'discovery_decide', id: 'good', decision: 'reset' });
  await Promise.resolve();
  assert.equal(reloads, 5);
  assert.ok(fixture.notices.some(item => item.success === true && item.message === '已审核并收录'));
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
  await byText(host, 'button', '识别并收录').click();
  assert.equal(reloads, 0);
  assert.ok(fixture.notices.some(item => item.success === false && item.message === '后端拒绝本次操作'));
  assert.equal(fixture.notices.some(item => item.success === true && item.message === '已审核并收录'), false);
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
