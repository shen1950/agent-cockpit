const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const readUi = (name) => fs.readFileSync(path.join(__dirname, '../ui', name), 'utf8');
const app = readUi('app.js');
const toolsSource = readUi('key-tools.js').replace(/^export\s+(?=function\s)/gm, '');
const plain = (value) => JSON.parse(JSON.stringify(value));
const CHAT = Object.freeze({ url: 'https://local-fixture.invalid/custom/v1/chat/completions', format: 'openai' });
const ALT = Object.freeze({ url: 'https://local-fixture.invalid/another/v1/chat/completions', format: 'openai' });
const OWN = Object.freeze({ url: 'https://local-fixture.invalid/isolated/v1/messages', format: 'anthropic' });

function deferred() {
  let resolve;
  const promise = new Promise((done) => { resolve = done; });
  return { promise, resolve };
}

function appBlock(start, end = '\n}') {
  const from = app.indexOf(start);
  assert.notEqual(from, -1, `找不到 ${start}`);
  const to = app.indexOf(end, from);
  assert.notEqual(to, -1, `找不到 ${start} 的结尾`);
  return app.slice(from, to + end.length);
}

// 只实现这些弹窗所用的 DOM 和事件；没有浏览器、真实存储或网络。
function stubDocument() {
  const doc = {};
  class Node {
    constructor(tag, text = '') {
      this.tag = tag;
      this.children = [];
      this.attributes = new Map();
      this.handlers = new Map();
      this.dataset = {};
      this.className = '';
      this.disabled = false;
      this._text = text;
    }
    get firstChild() { return this.children[0] || null; }
    get options() { return this.children.filter((node) => node.tag === 'option'); }
    get isConnected() { return this === doc.body || !!this.parent?.isConnected; }
    get value() {
      if (this.tag !== 'select') return this._value ?? '';
      if (this._value === undefined) return this.options[0]?.value ?? '';
      return this.options.some((option) => option.value === this._value) ? this._value : '';
    }
    set value(value) { this._value = String(value); }
    get textContent() { return this._text + this.children.map((node) => node.textContent).join(''); }
    set textContent(text) { this.replaceChildren(); this._text = String(text); }
    appendChild(node) { node.remove(); node.parent = this; this.children.push(node); return node; }
    append(...nodes) { nodes.forEach((node) => this.appendChild(node)); }
    add(node) { this.appendChild(node); }
    removeChild(node) {
      const index = this.children.indexOf(node);
      assert.notEqual(index, -1);
      this.children.splice(index, 1);
      node.parent = null;
      return node;
    }
    remove() { this.parent?.removeChild(this); }
    replaceChildren(...nodes) {
      while (this.firstChild) this.removeChild(this.firstChild);
      this._text = '';
      if (this.tag === 'select') this._value = undefined;
      this.append(...nodes);
    }
    setAttribute(name, value) { this.attributes.set(name, String(value)); }
    getAttribute(name) { return this.attributes.get(name) ?? null; }
    querySelector(selector) {
      assert.match(selector, /^[a-z]+$/, '此 DOM 替身只需要标签选择器');
      return descendants(this, (node) => node.tag === selector)[0] || null;
    }
    focus() { doc.activeElement = this; }
    addEventListener(type, handler) {
      if (!this.handlers.has(type)) this.handlers.set(type, new Set());
      this.handlers.get(type).add(handler);
    }
    removeEventListener(type, handler) { this.handlers.get(type)?.delete(handler); }
    dispatchEvent(event) { return Promise.all([...(this.handlers.get(event.type) || [])].map((fn) => fn(event))); }
    emit(type) { return this.dispatchEvent({ type, target: this }); }
    click() { return this.disabled ? Promise.resolve([]) : this.emit('click'); }
  }
  const keyboard = new Node('document');
  doc.body = new Node('body');
  doc.activeElement = doc.body;
  doc.createElement = (tag) => new Node(tag);
  doc.createTextNode = (value) => new Node('#text', value);
  doc.getElementById = (id) => descendants(doc.body, (node) => node.id === id)[0] || null;
  doc.addEventListener = keyboard.addEventListener.bind(keyboard);
  doc.removeEventListener = keyboard.removeEventListener.bind(keyboard);
  return doc;
}

function descendants(node, predicate) {
  return node.children.flatMap((child) => [...(predicate(child) ? [child] : []), ...descendants(child, predicate)]);
}
function one(root, predicate, label) {
  const nodes = descendants(root, predicate);
  assert.equal(nodes.length, 1, `应正好有一个${label}`);
  return nodes[0];
}
const hasClass = (name) => (node) => node.className.split(/\s+/).includes(name);
const byClass = (root, name) => one(root, hasClass(name), name);
const byId = (root, id) => one(root, (node) => node.id === id, id);
const button = (root, label) => one(root, (node) => node.tag === 'button' && node.textContent === label, label);
const aria = (root, label) => one(root, (node) => node.getAttribute('aria-label') === label, label);
const catalog = (key, base = CHAT) => ({ group: key.group, key_id: key.id, base: base.url, format: base.format, models: ['缓存模型-A'] });

function fixtureSite() {
  return {
    id: 'site-local', name: '离线测试站', key_groups: ['团队', '空组'], base_urls: [CHAT, ALT],
    keys: [
      { id: 'primary', label: '主用', group: '团队', masked: 'dummy-••••-A', last_status: 'ok' },
      { id: 'isolated', label: '专属', group: '团队', masked: 'dummy-••••-B', base_url: OWN.url, base_format: OWN.format },
      { id: 'legacy', label: '旧记录', masked: 'dummy-••••-C' },
    ],
  };
}

function fixture({ site = fixtureSite(), reply = () => ({ ok: true }), getSite = null } = {}) {
  const document = stubDocument();
  const calls = [];
  const storage = new Map();
  let reloads = 0;
  let repaints = 0;
  const invoke = async (command, { payload }) => {
    assert.equal(command, 'action');
    calls.push(plain(payload));
    return reply(payload);
  };
  const ctx = vm.createContext({ document, Event: class { constructor(type) { this.type = type; } } });
  const run = (source, filename = 'app.js') => vm.runInContext(source, ctx, { filename });
  run([appBlock('function el('), appBlock('function btn(')].join('\n'));
  run(toolsSource, 'key-tools.js');
  const tools = ctx.createKeyTools({
    el: ctx.el, btn: ctx.btn,
    getSite: getSite || ((id) => (id === site.id ? site : undefined)),
    invoke,
    toast: () => {}, reload: async () => { reloads += 1; },
    onKeysChanged: () => { repaints += 1; },
    storage: { getItem: (key) => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value) },
  });
  return { site, ctx, tools, root: document.body, document, run, calls, storage, reloads: () => reloads, repaints: () => repaints };
}

function probeControls(root) {
  const submit = [...descendants(root, (node) => node.tag === 'button')]
    .find((node) => ['开始检测', '开始测试', '开始请求'].includes(node.textContent));
  return {
    choice: byId(root, 'key-probe-choice'), model: byId(root, 'key-probe-model'),
    modelText: byId(root, 'key-probe-model-text'),
    submit, result: byClass(root, 'key-tool-result'),
  };
}

// 模型现在是下拉框；手输是下拉里的一个选项，选中才显示输入框。
const MANUAL = '__cockpit_manual_model__';
async function pickModel(root, name) {
  const { model, modelText } = probeControls(root);
  const option = model.options.find((item) => item.value === name);
  assert.ok(option, `下拉里应有模型 ${name}`);
  model.value = name;
  await model.emit('change');
  return { model, modelText };
}

function assertProbe(payload, site, key, base, model) {
  assert.match(payload?.request_id || '', /\S/);
  assert.deepEqual(payload, {
    action: 'key_probe_once', site: site.id, id: key.id, base: base.url, format: base.format,
    model, request_id: payload.request_id,
  });
}

test('密钥行打开后固定该密钥，只能从完整接入点和模型中组合检测', async () => {
  const f = fixture();
  const key = f.site.keys[0];
  f.tools.openProbe(f.site, { key });
  const { choice, model, submit } = probeControls(f.root);
  assert.match(byClass(f.root, 'key-tool-fixed').textContent, /主用.*团队.*dummy-••••-A/);
  assert.equal(choice.getAttribute('aria-label'), '请求的接入点');
  assert.equal(model.getAttribute('aria-label'), '检测的模型');
  assert.deepEqual(choice.options.map((option) => option.textContent), [`OpenAI Chat · ${CHAT.url}`, `OpenAI Chat · ${ALT.url}`]);
  assert.equal(f.calls.length, 0);
  choice.value = '1';
  await choice.emit('change');
  await pickModel(f.root, MANUAL);
  probeControls(f.root).modelText.value = 'fixture-model';
  await submit.click();
  assert.equal(f.calls.length, 1);
  assertProbe(f.calls[0], f.site, key, ALT, 'fixture-model');
});

test('接入点行打开后固定该 URL 和协议，候选不混入专属其他接入点的密钥', async () => {
  const f = fixture();
  f.tools.openProbe(f.site, { base: { url: ` ${ALT.url} ` } });
  const { choice, model, submit } = probeControls(f.root);
  assert.equal(byClass(f.root, 'key-tool-fixed').textContent, `OpenAI Chat · ${ALT.url}`);
  assert.equal(choice.getAttribute('aria-label'), '尝试的密钥');
  assert.deepEqual(choice.options.map((option) => option.textContent), ['主用 · 团队 · dummy-••••-A', '旧记录 · 未分组 · dummy-••••-C']);
  choice.value = '1';
  await choice.emit('change');
  await pickModel(f.root, MANUAL);
  probeControls(f.root).modelText.value = 'fixture-model';
  await submit.click();
  assert.equal(f.calls.length, 1);
  assertProbe(f.calls[0], f.site, f.site.keys[2], ALT, 'fixture-model');
});

test('模型是可选下拉框：已获取的模型直接列出，手输需先选中对应项', async () => {
  const site = fixtureSite();
  site.group_model_catalogs = [catalog(site.keys[0])];
  const f = fixture({ site });
  f.tools.openProbe(site, { key: site.keys[0] });
  const { model, modelText, submit, result } = probeControls(f.root);
  assert.equal(model.tag, 'select');
  assert.ok(model.options.some((option) => option.value === '缓存模型-A'), '已获取的模型应在下拉里');
  assert.ok(model.options.some((option) => option.value === MANUAL), '下拉里应保留手输选项');
  assert.equal(modelText.hidden, true);
  await submit.click();
  assert.equal(f.calls.length, 1);
  assertProbe(f.calls[0], site, site.keys[0], CHAT, '缓存模型-A');
});

test('同一接入点下同组另一把密钥获取的目录也能选到', async () => {
  const site = fixtureSite();
  const other = { id: 'other-key', group: '团队', masked: 'dummy-••••-D' };
  site.keys.push(other);
  site.group_model_catalogs = [catalog(other)];
  const f = fixture({ site });
  f.tools.openProbe(site, { key: site.keys[0] });
  const { model } = probeControls(f.root);
  assert.ok(model.options.some((option) => option.value === '缓存模型-A'), '同组同接入点的目录应可选');
});

test('没选模型不发请求；没有目录时仍能手动输入模型名', async () => {
  const f = fixture();
  const key = f.site.keys[1];
  f.tools.openProbe(f.site, { key });
  const { model, modelText, submit, result } = probeControls(f.root);
  assert.equal(model.options.length, 1, '没有目录时只应保留手输选项');
  assert.equal(model.value, MANUAL);
  assert.equal(modelText.hidden, false);
  for (const blank of ['', '   ']) {
    modelText.value = blank;
    await submit.click();
    assert.equal(f.calls.length, 0);
    assert.match(result.textContent, /请选择或输入模型名/);
    assert.equal(f.document.activeElement, modelText);
  }
  modelText.value = '  handwritten-model  ';
  await submit.click();
  assert.equal(f.calls.length, 1);
  assertProbe(f.calls[0], f.site, key, OWN, 'handwritten-model');
});

test('连续点击只发送一次；在途时锁住组合，结束后才可重试', async () => {
  const pending = deferred();
  const f = fixture({ reply: () => pending.promise });
  f.tools.openProbe(f.site, { key: f.site.keys[0] });
  const { choice, model, modelText, submit, result } = probeControls(f.root);
  model.value = MANUAL;
  await model.emit('change');
  modelText.value = 'fixture-model';
  const first = submit.click();
  assert.equal(submit.disabled && model.disabled && modelText.disabled && choice.disabled, true);
  const second = submit.click();
  const forced = submit.emit('click'); // 绕过 disabled，单独验证处理器的在途保护
  assert.equal(f.calls.length, 1);
  pending.resolve({ ok: true, elapsed_ms: 8.7, http_status: 200 });
  await Promise.all([first, second, forced]);
  assert.equal(result.dataset.state, 'ok');
  assert.match(result.textContent, /本次调用成功.*9 ms.*HTTP 200/);
  assert.equal(button(f.root, '重新请求').disabled, false);
  assert.equal(f.reloads(), 0, '请求结果不该再等一次整页刷新才显示');
});

test('关闭时用原 request_id 取消，旧请求迟到不更新已关闭或新弹窗', async () => {
  const pending = deferred();
  const f = fixture({ reply: (payload) => payload.action === 'key_probe_once' ? pending.promise : { ok: true } });
  f.tools.openProbe(f.site, { key: f.site.keys[0] });
  const previous = probeControls(f.root);
  previous.model.value = MANUAL;
  await previous.model.emit('change');
  previous.modelText.value = 'fixture-old-model';
  const finished = previous.submit.click();
  await button(f.root, '关闭').click();
  assert.equal(f.root.children.length, 0);
  assert.equal(previous.result.isConnected, false);
  assert.equal(f.calls.length, 2);
  assert.deepEqual(f.calls[1], { action: 'key_probe_cancel', request_id: f.calls[0].request_id });
  f.tools.openProbe(f.site, { base: ALT });
  const { result } = probeControls(f.root);
  const before = previous.result.textContent;
  pending.resolve({ ok: true, msg: '迟到结果，不应渲染' });
  await finished;
  assert.equal(previous.result.textContent, before);
  assert.equal(result.textContent, '待检测');
  assert.equal(result.dataset.state, undefined);
  assert.equal(f.reloads(), 0);
});

test('请求失败仅标记所选组合本次失败，不改写密钥的全局状态', async () => {
  const response = { ok: false, category: 'model_unavailable', msg: '该模型不可用', http_status: 404 };
  const f = fixture({ reply: () => response });
  const key = f.site.keys[0];
  const before = plain(key);
  f.tools.openProbe(f.site, { key });
  const { model, modelText, submit, result } = probeControls(f.root);
  model.value = MANUAL;
  await model.emit('change');
  modelText.value = 'unavailable-model';
  await submit.click();
  assert.deepEqual(key, before);
  assert.equal(f.calls.length, 1);
  assertProbe(f.calls[0], f.site, key, CHAT, 'unavailable-model');
  assert.equal(result.dataset.state, 'fail');
  assert.match(result.textContent, /本次调用未成功.*该模型不可用.*HTTP 404/);
  assert.doesNotMatch(result.textContent, /密钥无效|全局失效/);
  const chip = f.tools.probeChip({ ...key, last_probe: { ...response, base: CHAT.url, format: CHAT.format, model: modelText.value } });
  assert.equal(chip.textContent, '本次未成功');
  assert.match(chip.title, /仅代表这一次请求/);
});

test('目录导航每组只渲染一行，多把密钥仅出现在所选组的下拉框', async () => {
  const site = fixtureSite();
  const extra = Array.from({ length: 36 }, (_, i) => ({ id: `extra-${i}`, group: '团队', masked: 'dummy-••••' }));
  site.keys.push(...extra);
  site.group_model_catalogs = [catalog(site.keys[0])];
  const f = fixture({ site });
  f.tools.openModels(site, '团队');
  const navigation = byClass(f.root, 'key-model-groups');
  const rows = descendants(navigation, hasClass('key-model-group'));
  assert.deepEqual(rows.map((row) => byClass(row, 'key-model-group-name').textContent), ['未分组', '团队', '空组']);
  assert.match(rows[1].textContent, /38 把 · 1 模型/);
  assert.equal(aria(f.root, '获取目录使用的密钥').options.length, 38);
  await rows[2].click();
  assert.equal(aria(f.root, '获取目录使用的密钥').options.length, 0);
  assert.equal(button(f.root, '获取模型').disabled, true);
  assert.equal(f.calls.length, 0);
});

test('获取目录失败保留这一组已有的缓存，不向候选密钥或其他接入点重试', async () => {
  const site = fixtureSite();
  const key = site.keys[0];
  site.group_model_catalogs = [catalog(key), { ...catalog(key, ALT), models: ['另一接入点的模型'] }];
  const f = fixture({ site, reply: () => ({ ok: false, msg: '目录暂不可用' }) });
  f.tools.openModels(site, '团队');
  const list = byClass(f.root, 'key-model-list');
  // 这一组的模型固定显示：取过一次就一直在这儿，除非再点「获取模型」。
  assert.match(list.textContent, /缓存模型-A/);
  assert.match(list.textContent, /另一接入点的模型/);
  await button(f.root, '获取模型').click();
  assert.match(list.textContent, /缓存模型-A/);
  assert.match(byClass(f.root, 'key-tool-status').textContent, /目录暂不可用.*保留上次成功目录/);
  assert.equal(f.calls.length, 1);
  assert.match(f.calls[0].request_id, /\S/);
  assert.deepEqual(f.calls[0], {
    action: 'group_models', site: site.id, group: key.group, id: key.id, base: CHAT.url, format: CHAT.format, request_id: f.calls[0].request_id,
  });
  assert.equal(f.reloads(), 0);
  assert.equal(button(f.root, '获取模型').disabled, false);
});

test('获取目录成功时，轮询换掉站点对象也不能把刚拿到的目录抹掉', async () => {
  // 她报的现象（2026-12-06）：第一次点「获取模型」没反应，等一会儿又回到"没获取过"，
  // 必须按第二次才出来。原因是请求在途时 4 秒轮询把站点换成了新对象，
  // 而刚写进去的目录挂在了旧对象上，refresh() 一换就丢。
  const site = fixtureSite();
  const key = site.keys[0];
  const pending = deferred();
  // 轮询换人：内容相同但引用不同的站点对象（模拟 get_state 每 4 秒返回新数组）
  const polled = { ...site, group_model_catalogs: [] };
  let polledNow = false;
  const f = fixture({
    site,
    reply: (payload) => (payload.action === 'group_models' ? pending.promise : { ok: true }),
    getSite: (id) => {
      if (id !== site.id) return undefined;
      // 轮询到达前给旧对象，到达后给新对象
      return polledNow ? polled : site;
    },
  });
  f.tools.openModels(site, '团队');
  // 请求在途 → 轮询到达，站点对象被换掉
  const clicked = button(f.root, '获取模型').click();
  polledNow = true;
  pending.resolve({ ok: true, msg: '获取到 3 个模型', catalog: { ...catalog(key), models: ['模型-1', '模型-2', '模型-3'] } });
  await clicked;
  // refresh() 会重建列表元素，所以按当前 DOM 重新取
  assert.match(byClass(f.root, 'key-model-list').textContent, /模型-1/, '第一次点就该把目录显示出来');
  assert.match(byClass(f.root, 'key-tool-status').textContent, /3 个模型/);
});

test('检测和模型目录只接受打码记录，无原文读取、密钥输入或原文桥接字段', async () => {
  const site = fixtureSite();
  const secretFields = ['key', 'secret', 'token', 'key_plain', 'plain_key', 'api_key'];
  const reads = [];
  const key = new Proxy(site.keys[0], {
    get(target, property) {
      if (secretFields.includes(property)) { reads.push(property); throw new Error('弹窗不应访问密钥原文'); }
      return Reflect.get(target, property);
    },
  });
  site.keys[0] = key;
  const f = fixture({ site, reply: (payload) => payload.action === 'group_models' ? { ok: false } : { ok: true } });
  f.tools.openProbe(site, { key });
  const { model, modelText, submit } = probeControls(f.root);
  const inputs = descendants(f.root, (node) => node.tag === 'input');
  assert.deepEqual(inputs, [modelText]);
  assert.equal(modelText.value, '');
  assert.match(byClass(f.root, 'key-tool-fixed').textContent, /dummy-••••-A/);
  model.value = MANUAL;
  await model.emit('change');
  modelText.value = 'fixture-model';
  await submit.click();
  f.tools.openModels(site, '团队');
  const dialogInputs = descendants(f.root, (node) => node.tag === 'input');
  assert.ok(dialogInputs.includes(aria(f.root, '搜索模型目录')));
  assert.ok(dialogInputs.every((node) => node.type === 'search' && node.value === ''), '目录只应提供空白搜索框');
  assert.match(aria(f.root, '获取目录使用的密钥').options[0].textContent, /dummy-••••-A/);
  await button(f.root, '获取模型').click();
  assert.deepEqual(reads, []);
  assert.deepEqual(f.calls.map((payload) => payload.action), ['key_probe_once', 'group_models']);
  for (const payload of [...f.calls, ...[...f.storage.values()].map((value) => JSON.parse(value))]) {
    for (const field of secretFields) assert.equal(Object.hasOwn(payload, field), false, `不应包含原文字段 ${field}`);
  }
});

test('app.js 密钥行保留测试与请求两个入口：测试一键直测，请求先开弹窗', async () => {
  const f = fixture();
  const opened = [];
  const tested = [];
  Object.assign(f.ctx, {
    keyTools: {
      testNow: (site, key) => tested.push(key.id),
      openProbe: (site, options) => opened.push(options.mode),
      groupPicker: () => f.ctx.el('select', { aria: { label: '密钥所属分组' } }),
      probeChip: () => f.ctx.el('span', {}),
    },
    keySelSig: (siteId, keyId) => `${siteId}|${keyId}`, keySel: () => new Set(),
    dragDot: () => f.document.createElement('span'), expChip: () => null, wireKeyDrag: () => {},
  });
  f.run([appBlock('const ACT_ICONS = {', '\n};'), appBlock('function iconBtn('), appBlock('function keyActTd('), appBlock('function keyRow(')].join('\n'));
  const key = f.site.keys[0];
  const row = f.ctx.keyRow(f.site, key);
  const icons = descendants(row, hasClass('iconbtn'));
  const labels = icons.map((icon) => icon.getAttribute('aria-label'));
  assert.ok(labels.includes('测试'), `测试按钮应在：${labels.join('/')}`);
  assert.ok(labels.includes('请求'), `请求按钮应在：${labels.join('/')}`);
  await icons.find((icon) => icon.getAttribute('aria-label') === '测试').click();
  assert.deepEqual(tested, [key.id], '测试应一键直接开始，不弹窗');
  assert.deepEqual(opened, [], '测试不再打开选择弹窗');
  await icons.find((icon) => icon.getAttribute('aria-label') === '请求').click();
  assert.deepEqual(opened, ['chat'], '请求保持原样：先开弹窗');
});

test('测试一键直测：固定这条密钥、默认第一个接入点读一次目录；请求打开后仍固定这条密钥', async () => {
  const f = fixture({
    reply: () => ({ ok: true, msg: '目录可读（5ms）：读到 1 个模型', elapsed_ms: 5, checked_at: '2026-12-06 21:00:00' }),
  });
  Object.assign(f.ctx, {
    keyTools: f.tools, keySelSig: (siteId, keyId) => `${siteId}|${keyId}`, keySel: () => new Set(),
    dragDot: () => f.document.createElement('span'), expChip: () => null, wireKeyDrag: () => {},
  });
  f.run([appBlock('const ACT_ICONS = {', '\n};'), appBlock('function iconBtn('), appBlock('function keyActTd('), appBlock('function keyRow(')].join('\n'));
  const key = f.site.keys[0];
  const row = f.ctx.keyRow(f.site, key);
  const icons = descendants(row, hasClass('iconbtn'));
  await icons.find((icon) => icon.getAttribute('aria-label') === '测试').click();
  assert.equal(f.calls.length, 1, '一键测试应立刻发一次目录请求');
  assert.deepEqual({
    action: f.calls[0].action, site: f.calls[0].site, id: f.calls[0].id,
    base: f.calls[0].base, format: f.calls[0].format,
  }, {
    action: 'key_catalog_check', site: f.site.id, id: key.id, base: CHAT.url, format: CHAT.format,
  });
  await icons.find((icon) => icon.getAttribute('aria-label') === '请求').click();
  assert.match(byClass(f.root, 'key-tool-fixed').textContent, /主用/);
  assert.equal(f.calls.length, 1, '请求弹窗打开时不该发请求');
});

test('新建分组：保存后立刻关窗，不等整页刷新，新组立刻出现在下拉里', async () => {
  const f = fixture({ reply: () => ({ ok: true, msg: '分组已创建' }) });
  f.tools.openGroupEditor(f.site, '', () => {});
  const input = aria(f.root, '分组名称');
  const save = button(f.root, '保存');
  input.value = '新组';
  await save.click();
  assert.equal(f.root.children.length, 0, '保存成功后弹窗应立刻关闭');
  assert.equal(f.reloads(), 0, '不应等整页刷新才关窗');
  assert.equal(f.repaints(), 1, '应立刻通知外层重画密钥表');
  assert.ok(f.site.key_groups.includes('新组'));
});

test('新建分组：回车与点保存走同一条路，且不会重复提交', async () => {
  const pending = deferred();
  const f = fixture({ reply: () => pending.promise });
  f.tools.openGroupEditor(f.site, '', () => {});
  const input = aria(f.root, '分组名称');
  input.value = '回车建的组';
  const enter = new f.ctx.Event('keydown');
  enter.key = 'Enter';
  enter.preventDefault = () => {};
  enter.stopPropagation = () => {};
  await input.dispatchEvent(enter);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(f.calls.length, 1, '回车只应提交一次');
  assert.equal(f.calls[0].action, 'key_group_update');
  assert.equal(f.calls[0].op, 'create');
  assert.equal(f.calls[0].new_group, '回车建的组');
  pending.resolve({ ok: true });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(f.root.children.length, 0);
});

test('删除分组：确认后立刻关掉确认窗，密钥保留为未分组', async () => {
  const site = fixtureSite();
  const kept = { ...catalog(site.keys[2]), group: '', models: ['保留模型'] };
  site.group_model_catalogs = [catalog(site.keys[0]), kept];
  site.models_list = '手工模型, 缓存模型-A, 保留模型';
  site.group_notes = { '团队': '临时用', '空组': '保留介绍' };
  const f = fixture({ site, reply: () => ({ ok: true, msg: '分组已删除', models_list: '手工模型, 保留模型' }) });
  f.tools.openModels(f.site, '团队');
  await button(f.root, '删除分组').click();
  const confirm = button(f.root, '确认删除分组');
  await confirm.click();
  assert.equal(descendants(f.root, (node) => node.textContent === '确认删除分组').length, 0, '删除成功后确认窗应立刻关闭');
  assert.equal(f.reloads(), 0);
  assert.ok(!f.site.key_groups.includes('团队'));
  assert.deepEqual(site.keys.map(key => [key.id, key.group || '']), [['primary', ''], ['isolated', ''], ['legacy', '']]);
  assert.deepEqual(plain(site.group_model_catalogs), [kept]);
  assert.deepEqual(site.group_notes, { '空组': '保留介绍' });
  assert.equal(site.models_list, '手工模型, 保留模型');
  assert.doesNotMatch(byClass(f.root, 'key-model-list').textContent, /缓存模型-A/);
});

test('分组名去空格后仍能对上，不会报"分组不存在"', async () => {
  const site = fixtureSite();
  site.keys[2].group = '  团队  ';
  const f = fixture({ site, reply: () => ({ ok: true }) });
  f.tools.openModels(site, '团队');
  await button(f.root, '删除分组').click();
  await button(f.root, '确认删除分组').click();
  assert.equal(f.calls.length, 1);
  assert.equal(f.calls[0].group, '团队');
  assert.ok(!site.key_groups.includes('团队'));
});

function siteInfo(f, tools = f.tools) {
  Object.assign(f.ctx, { S: {}, BASE_FMT: [['openai', 'OpenAI Chat']], keyTools: tools, chip: (label) => f.ctx.el('span', { class: 'chip' }, label), copyText: () => {} });
  f.run(appBlock('function siteInfo('));
  return f.ctx.siteInfo(f.site);
}

test('app.js 每个接入点有检测按钮，点击固定选中行的完整接入点', async () => {
  const f = fixture();
  const card = siteInfo(f);
  const rows = descendants(card, hasClass('sirow'));
  assert.equal(rows.length, f.site.base_urls.length);
  for (const [index, row] of rows.entries()) {
    await button(row, '连通检测').click();
    assert.match(byClass(f.root, 'key-tool-fixed').textContent, /OpenAI Chat/);
    assert.ok(byClass(f.root, 'key-tool-fixed').textContent.endsWith(f.site.base_urls[index].url));
    assert.equal(byId(f.root, 'key-probe-choice').getAttribute('aria-label'), '尝试的密钥');
  }
  assert.equal(f.calls.length, 0);
});

test('app.js 站点卡有分组管理与获取模型两个入口，各自只开自己的窗口', async () => {
  const f = fixture();
  const opened = [];
  const card = siteInfo(f, {
    openProbe: () => {}, openModels: (site) => opened.push(`models:${site.id}`),
    openGroupManager: (site) => opened.push(`groups:${site.id}`),
  });
  assert.ok(button(card, '获取模型'));
  assert.ok(button(card, '分组管理'));
  for (const entry of descendants(card, (node) => node.tag === 'button')) await entry.click();
  assert.deepEqual(opened.sort(), [`groups:${f.site.id}`, `models:${f.site.id}`]);
  assert.equal(f.calls.length, 0);
});

test('app.js 保存并检测：落盘成功立刻关窗并发起一键测试，不等整页刷新', async () => {
  const f = fixture();
  const saveResult = deferred();
  const trace = [];
  const buttons = new Map();
  for (const id of ['km-save', 'km-next', 'km-test']) {
    const b = f.document.createElement('button');
    buttons.set(id, b);
  }
  const [savedKey] = f.site.keys;
  const item = { id: savedKey.id, group: savedKey.group, key: '' };
  const siteObj = { ...f.site, keys: [...f.site.keys] };
  Object.assign(f.ctx, {
    $: (id) => buttons.get(id) || null,
    keyEditing: { site: f.site, key: { id: savedKey.id, masked: 'dummy-••••-旧' } },
    S: { data: { keys: [] } },
    keySaving: false,
    collectKeyItem: () => item,
    setKeySaveBusy: (on, which) => {
      if (on) trace.push(`忙:${which}`);
      for (const b of buttons.values()) b.disabled = on;
    },
    invoke: async (command, { payload }) => {
      assert.equal(command, 'action');
      assert.deepEqual(plain(payload), { action: 'key_upsert_key', site: f.site.id, item });
      trace.push('保存');
      return saveResult.promise;
    },
    applySiteLocally: (site) => { f.ctx.S.data.keys = [site]; },
    renderKeys: () => {},
    toast: (message) => { if (!message) assert.fail('不该弹空提示'); },
    load: () => { trace.push('刷新(后台)'); return new Promise(() => {}); },
    closeKeyModal: () => { trace.push('关闭编辑'); f.ctx.keyEditing = null; },
    keyTools: { testNow: (site, key) => { trace.push('一键检测'); assert.equal(key.id, savedKey.id); } },
    lastKeysWrite: 0,
  });
  f.run(appBlock("$('km-test').addEventListener('click',", '\n  });'));
  const completed = buttons.get('km-test').click();
  assert.deepEqual(trace, ['忙:test', '保存']);
  assert.equal(buttons.get('km-test').disabled, true, '保存中三个按钮都应锁住');
  saveResult.resolve({ ok: true, msg: '已新增该 key', id: savedKey.id, site_obj: siteObj });
  await completed;
  assert.deepEqual(trace, ['忙:test', '保存', '关闭编辑', '刷新(后台)', '一键检测'],
    '关窗在前、刷新在后台、一键检测不依赖刷新是否落地');
  assert.equal(f.calls.length, 0, '一键检测走的是 testNow，不在这个切片里发请求');
});

test('app.js 保存站点：连点只保存一次，成功后立刻关窗，整页刷新不挡关窗', async () => {
  const f = fixture();
  const saveResult = deferred();
  const trace = [];
  const saveButton = f.document.createElement('button');
  saveButton.textContent = '保存站点';
  Object.assign(f.ctx, {
    $: (id) => (id === 'sm-save' ? saveButton : null),
    siteEditing: { id: '' },
    siteSaving: false,
    collectPosts: () => [{ format: 'openai', url: 'https://x.example.com/v1/chat/completions' }],
    invoke: async (command, { payload }) => {
      assert.equal(command, 'action');
      assert.equal(payload.action, 'key_upsert');
      trace.push('保存');
      return saveResult.promise;
    },
    closeSiteModal: () => trace.push('关窗'),
    applySiteLocally: () => trace.push('就地重画'),
    S: { data: { keys: [] }, keysOpen: {} },
    renderKeys: () => {},
    toast: () => {},
    openKeyModal: () => trace.push('打开密钥表单'),
    load: () => { trace.push('刷新(后台)'); return new Promise(() => {}); },
    lastKeysWrite: 0,
  });
  // 表单上只服务这个切片的三个输入
  const name = f.document.createElement('input'); name.value = '新站';
  const kind = f.document.createElement('input'); kind.value = 'relay';
  const home = f.document.createElement('input'); home.value = '';
  const note = f.document.createElement('input'); note.value = '';
  const ids = { 's-name': name, 's-kind': kind, 's-home': home, 's-note': note, 'sm-save': saveButton };
  Object.assign(f.ctx, { $: (id) => ids[id] || null });
  f.run(appBlock('async function saveSiteModal('));
  const first = f.ctx.saveSiteModal();
  const second = f.ctx.saveSiteModal();
  assert.equal(saveButton.disabled, true, '第一下点完按钮就该锁住');
  assert.equal(saveButton.textContent, '保存中…');
  assert.equal(f.calls.length, 0);
  saveResult.resolve({ ok: true, msg: '已新增站点', site: 'p-new', site_obj: { id: 'p-new', name: '新站', kind: 'relay', base_urls: [], keys: [] } });
  await Promise.all([first, second]);
  assert.deepEqual(trace, ['保存', '关窗', '就地重画', '打开密钥表单', '刷新(后台)'],
    '连点只保存一次；关窗在后台刷新之前');
  assert.equal(saveButton.disabled, false);
});
