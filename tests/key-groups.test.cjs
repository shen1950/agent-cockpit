const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const readUi = (name) => fs.readFileSync(path.join(__dirname, '../ui', name), 'utf8');
const app = readUi('app.js');
const { keyGroups, keyEndpoints, scopedModels } = vm.runInNewContext(
  readUi('key-tools.js').replace(/^export\s+(?=function\s)/gm, '') + '\n({ keyGroups, keyEndpoints, scopedModels });',
  {}, { filename: 'key-tools.js' },
);
// 将 vm 产出的数组和对象转换到当前 realm，再做严格比较。
const plain = (value) => JSON.parse(JSON.stringify(value));
const maskedKey = (id, group) => ({ id, masked: 'dummy-••••', ...(group === undefined ? {} : { group }) });
const base = (url, format) => ({ url, format });
const chat = base('https://local-fixture.invalid/custom/v1/chat/completions', 'openai');
const alternate = base('https://local-fixture.invalid/another/v1/chat/completions', 'openai');
const response = base(chat.url, 'openai-resp');

function sourceBlock(start, close = '}') {
  const from = app.indexOf(start);
  assert.notEqual(from, -1, `找不到 ${start}`);
  const end = app.indexOf(`\n${close}`, from);
  assert.notEqual(end, -1, `找不到 ${start} 的结尾`);
  return app.slice(from, end + close.length + 1);
}

function appContext(blocks, globals) {
  const ctx = vm.createContext(globals);
  vm.runInContext(blocks.join('\n'), ctx, { filename: 'app.js' });
  return ctx;
}

test('大量密钥仍归入同一组，每把只出现一次且保留顺序', () => {
  const keys = Array.from({ length: 128 }, (_, i) => maskedKey(`k-${i}`, i % 2 ? '  项目 A ' : '项目 A'));
  const groups = plain(keyGroups({ id: 'site-a', key_groups: ['项目 A', ' 项目 A '], keys }));
  assert.deepEqual(groups.map((group) => group.name), ['', '项目 A']);
  assert.deepEqual(groups[1].keys.map((key) => key.id), keys.map((key) => key.id));
  assert.equal(groups[0].keys.length, 0);
});

test('旧密钥归入未分组，空组和仅见于密钥记录的分组均保留', () => {
  const keys = [maskedKey('legacy'), maskedKey('blank', '  '), maskedKey('implicit', '隐式分组')];
  assert.deepEqual(plain(keyGroups({ keys, key_groups: ['尚无密钥', ''] })), [
    { name: '', keys: keys.slice(0, 2) },
    { name: '尚无密钥', keys: [] },
    { name: '隐式分组', keys: keys.slice(2) },
  ]);
  assert.deepEqual(plain(keyGroups({})), [{ name: '', keys: [] }]);
});

test('同名分组只包含各自站点的密钥', () => {
  const a = { id: 'site-a', key_groups: ['共享名称', '仅在 A'], keys: [maskedKey('a-only', '共享名称')] };
  const b = { id: 'site-b', key_groups: ['共享名称'], keys: [maskedKey('b-only', '共享名称')] };
  assert.deepEqual(plain(keyGroups(a)).map(({ name, keys }) => [name, keys.map(({ id }) => id)]), [
    ['', []], ['共享名称', ['a-only']], ['仅在 A', []],
  ]);
  assert.deepEqual(plain(keyGroups(b)), [{ name: '', keys: [] }, { name: '共享名称', keys: b.keys }]);
});

test('接入点以完整 URL 和协议去重，同协议不同路径、同路径不同协议均保留', () => {
  const site = { base_urls: [chat, alternate, response, { url: ` ${chat.url} ` }, { url: ' ' }] };
  assert.deepEqual(plain(keyEndpoints(site, maskedKey('default'))), [chat, alternate, response]);
});

test('自带接入点独占选择，保留完整路径及专属协议', () => {
  const own = base('https://local-fixture.invalid/isolated/v1/messages', 'anthropic');
  const site = { base_urls: [chat, alternate] };
  const key = { ...maskedKey('own'), base_url: ` ${own.url} `, base_format: own.format };
  assert.deepEqual(plain(keyEndpoints(site, key)), [own]);
  assert.deepEqual(plain(keyEndpoints(site, maskedKey('shared'))), [chat, alternate]);
});

test('模型候选取同接入点同协议的目录（同组其他密钥也算），再合并显式模型', () => {
  const key = { ...maskedKey('target', '团队'), models_list: '手工模型，重复模型' };
  const exact = { group: '团队', key_id: key.id, base: chat.url, format: chat.format };
  const site = {
    models_list: '站点模型,重复模型',
    group_model_catalogs: [
      { ...exact, group: '其他组', key_id: 'other-key', models: ['错分组'] },
      { ...exact, key_id: 'other', models: ['同组其他密钥'] },
      { ...exact, base: alternate.url, models: ['错路径'] },
      { ...exact, format: response.format, models: ['错协议'] },
      { ...exact, models: ['精确目录', '重复模型'] },
    ],
  };
  // 同组 + 同一接入点同一协议的目录也要能选：用户换一个密钥检测时不该看到空下拉。
  const candidates = plain(scopedModels(site, key, chat));
  assert.ok(candidates.includes('同组其他密钥'));
  assert.ok(candidates.includes('精确目录'));
  // 不同接入点、不同协议、不同分组的一律不混进来。
  assert.ok(!candidates.includes('错路径'));
  assert.ok(!candidates.includes('错协议'));
  assert.ok(!candidates.includes('错分组'));
  assert.deepEqual(plain(scopedModels({ id: 'site-b', group_model_catalogs: [] }, key, chat)), ['手工模型', '重复模型']);
});

test('app.js 编辑密钥时挂载分组选择，保存时把分组写入密钥记录', async () => {
  assert.match(sourceBlock('function openKeyModal('), /keyTools\.groupPicker\([^\n]+id:\s*['"]k-group['"]/);
  const values = { 'k-label': '用途', 'k-source': '', 'k-group': '  项目 A  ', 'k-base': '', 'k-key': '', 'k-exp': '', 'k-note': '' };
  const calls = [];
  let closed = 0;
  const ctx = appContext([
    sourceBlock('function normExpDate('), sourceBlock('function collectKeyItem('), sourceBlock('async function saveKeyModal('),
  ], {
    keyEditing: { site: { id: 'site-a' }, key: maskedKey('target', '旧分组') },
    $: (id) => ({ value: values[id] }),
    // 保存现在走 invoke（不再经 run 的包装），并带自己的忙闲锁
    invoke: async (_command, { payload }) => { calls.push(plain(payload)); return { ok: true, msg: '已保存' }; },
    keySaving: false,
    setKeySaveBusy: () => {},
    lastKeysWrite: 0,
    applySiteLocally: () => {},
    renderKeys: () => {},
    toast: () => {},
    load: () => {},
    S: { data: { keys: [] } },
    closeKeyModal: () => { closed += 1; },
  });
  await vm.runInContext('saveKeyModal()', ctx);
  assert.equal(calls.length, 1);
  assert.equal(calls[0].action, 'key_upsert_key');
  assert.equal(calls[0].site, 'site-a');
  assert.equal(calls[0].item.id, 'target');
  assert.equal(calls[0].item.group, '项目 A');
  assert.equal(closed, 1);
});

test('app.js 批量编辑支持分组，仅提交勾选字段，空值可清回未分组', async () => {
  const calls = [];
  const modal = { hidden: false };
  let rows = [];
  const ctx = appContext([
    sourceBlock('const BE_FIELDS = [', '];'), sourceBlock('async function beApply('),
  ], {
    bem: { sel: new Set() },
    S: { data: {} },
    document: { querySelectorAll: () => rows },
    invoke: async (cmd, { payload }) => { assert.equal(cmd, 'action'); calls.push(plain(payload)); return { ok: true }; },
    $: (id) => { assert.equal(id, 'bemodal'); return modal; },
    keySel: () => new Set(), toast: () => {}, load: async () => {}, renderKeys: () => {},
  });
  const fields = plain(vm.runInContext('BE_FIELDS.map(({ f, kind }) => [f, kind])', ctx));
  assert.deepEqual(fields.filter(([f]) => f === 'group'), [['group', 'text']]);
  for (const [input, expected] of [['  项目 A ', '项目 A'], ['  ', '']]) {
    ctx.bem.sel = new Set(['site-a|target', 'site-b|target']);
    rows = fields.map(([f]) => ({
      querySelector: (selector) => selector === '.be-on' ? { checked: f === 'group' } : { value: f === 'group' ? input : '不应提交' },
    }));
    await vm.runInContext('beApply()', ctx);
    assert.deepEqual(calls.at(-1), {
      action: 'key_batch_update', ids: [{ site: 'site-a', id: 'target' }, { site: 'site-b', id: 'target' }], patch: { group: expected },
    });
  }
  assert.equal(calls.length, 2);
  assert.equal(modal.hidden, true);
});
