const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const ui = fs.readFileSync(path.join(__dirname, '../ui/antigravity.js'), 'utf8');

function dialog(handler) {
  const calls = [], listeners = new Map();
  const el = (tag, attrs = {}, ...children) => ({
    tag, children, value: '', ...attrs, append(...nodes) { children.push(...nodes); },
    appendChild(node) { children.push(node); }, remove() { this.removed = true; }, focus() {},
  });
  const flat = n => typeof n === 'object' ? [n, ...n.children.flatMap(flat)] : [];
  const document = { body: el('body'), addEventListener: (k, f) => listeners.set(k, f),
    removeEventListener: k => listeners.delete(k) };
  let timer, loads = 0;
  const c = { document, el, S: {}, toast() {}, load: async () => { loads++; },
    btn: (label, cls, click) => Object.assign(el('button', {}, label), { label, click }),
    setTimeout: f => { timer = f; }, clearTimeout: () => { timer = null; },
    invoke: async (_, { payload }) => { calls.push(payload); return handler(payload); } };
  vm.runInNewContext(ui, c);
  const overlay = c.openAntigravityAdd();
  const nodes = flat(overlay);
  return { overlay, calls, listeners, nodes, loads: () => loads, poll: () => timer(),
    button: label => nodes.find(n => n.label === label), message: nodes.find(n => n.role === 'status') };
}

test('local import needs no name and refreshes the saved card', async () => {
  const d = dialog(() => ({ ok: true, account: 'me@example.test' }));
  await d.button('添加本机已登录的账号').click();
  assert.equal(d.calls[0].name, '');
  assert.equal(d.calls[0].action, 'antigravity_capture');
  assert.equal(d.loads(), 1);
  assert.equal(d.overlay.removed, true);
});

test('failed opener offers its link; double click and cancellation stay scoped', async () => {
  const d = dialog(p => p.action.endsWith('start')
    ? { ok: true, flow_id: 'f1', url: 'https://example.test/login', opened: false }
    : { ok: true, status: p.action.endsWith('cancel') ? 'cancelled' : 'waiting' });
  const start = d.button('使用 Google 登录');
  await Promise.all([start.click(), start.click()]);
  assert.equal(d.calls.filter(p => p.action.endsWith('start')).length, 1);
  assert.match(d.message.textContent, /复制链接/);
  assert.equal(d.nodes.find(n => n.readOnly).value, 'https://example.test/login');
  await d.button('取消这次登录').click();
  assert.equal(d.calls.at(-1).flow_id, 'f1');
  assert.equal(start.disabled, false);
  assert.match(d.message.textContent, /已取消/);
});

test('Escape during start cancels the late session', async () => {
  let resolve;
  const d = dialog(p => p.action.endsWith('start') ? new Promise(r => { resolve = r; })
    : { ok: true, status: 'cancelled' });
  const start = d.button('使用 Google 登录').click();
  d.listeners.get('keydown')({ key: 'Escape', preventDefault() {}, stopImmediatePropagation() {} });
  resolve({ ok: true, flow_id: 'late', url: 'https://example.test/', opened: true });
  await start;
  assert.equal(d.overlay.removed, true);
  assert.equal(d.calls.at(-1).action, 'antigravity_oauth_cancel');
  assert.equal(d.calls.at(-1).flow_id, 'late');
});

test('timeout enables retry and a successful callback reloads the list', async () => {
  for (const status of ['timeout', 'success']) {
    let polls = 0;
    const d = dialog(p => p.action.endsWith('start') ? { ok: true, flow_id: 's', url: 'https://example.test/' }
      : { ok: true, status: polls++ ? status : 'waiting', detail: status === 'timeout' ? '已过期' : 'me@example.test' });
    await d.button('使用 Google 登录').click();
    await new Promise(resolve => setImmediate(resolve));
    await d.poll();
    if (status === 'success') assert.equal(d.loads(), 1);
    else { assert.equal(d.button('使用 Google 登录').disabled, false); assert.equal(d.message.textContent, '已过期'); }
  }
});

test('file picker reads single-account backups and rejects malformed JSON', async () => {
  const d = dialog(() => ({ ok: true, account: 'me@example.test' }));
  const file = d.nodes.find(n => n.type === 'file');
  file.files = [{ size: 1, text: async () => '{' }];
  await d.button('从备份添加').click();
  assert.equal(d.calls.length, 0);
  file.files = [{ size: 30, text: async () => '[{"refresh_token":"fixture"}]' }];
  await d.button('从备份添加').click();
  assert.equal(d.calls[0].backup.refresh_token, 'fixture');
  assert.equal(d.calls[0].action, 'antigravity_import');
});
