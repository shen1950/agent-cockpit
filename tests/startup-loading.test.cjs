const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const app = fs.readFileSync(path.join(__dirname, '../ui/app.js'), 'utf8');
const extract = (begin, end) => app.slice(app.indexOf(begin), app.indexOf(end, app.indexOf(begin)));

function deferred() {
  let resolve;
  const promise = new Promise(done => { resolve = done; });
  return { promise, resolve };
}

function harness(invoke) {
  const els = new Map();
  function el(tag, attrs, ...children) {
    return { tag, attrs, children, appendChild(child) { this.children.push(child); },
      get firstElementChild() { return this.children[0]; } };
  }
  const S = { view: 'home', data: null, cur: null };
  const ctx = vm.createContext({ S, invoke, el, productEntries: x => x, appIconNode: () => el('i'),
    clear: n => { n.children = []; }, $: id => {
      if (!els.has(id)) els.set(id, el('div'));
      return els.get(id);
    },
    homeGo(id) { S.cur = id; S.view = 'agents'; ctx.renderStartupCatalog(); },
    renderHome(d, loading) { assert.equal(loading, true); assert.equal(d.stats.instances, d.instances.length); },
    schedulePoll() {}, toast() {}, performance: { now: () => 100 }, requestAnimationFrame: cb => cb(),
    render() {}, lastSettingsWrite: 0 });
  vm.runInContext(extract('let proxyDetails =', '/* ---------------- 渲染总入口') +
    extract('async function startHome()', 'async function init()'), ctx);
  return { S, els, ctx };
}

test('local catalog can be selected while full local state is still pending', async () => {
  const state = deferred();
  const detail = deferred();
  const calls = [];
  const app = { id: 'test', name: '测试程序', accounts: ['本机账号'] };
  const { ctx, S, els } = harness((cmd, args) => {
    calls.push(cmd);
    if (cmd === 'get_startup_catalog') return Promise.resolve([app]);
    if (cmd === 'get_state') { assert.equal(args.homeOnly, true); return state.promise; }
    if (cmd === 'get_proxy_details') return detail.promise;
    return Promise.resolve();
  });
  const init = ctx.startHome();
  await new Promise(setImmediate);
  assert.ok(els.get('applist').firstElementChild);
  assert.ok(calls.includes('startup_painted'));
  assert.ok(!calls.includes('get_proxy_details'));
  els.get('applist').firstElementChild.children[0].attrs.onclick();
  assert.equal(S.cur, 'test');
  state.resolve({ apps: [app], settings: {}, proxy: {} });
  await init;
  assert.equal(S.data.apps[0].id, 'test');
  assert.equal(S.view, 'agents');
  assert.ok(calls.includes('get_proxy_details'));
  detail.resolve({});
});

test('homepage retries after first IPC error and skips provider probes', async () => {
  let n = 0;
  const { ctx, S } = harness(cmd => {
    if (cmd === 'get_startup_catalog') return Promise.resolve([]);
    assert.equal(cmd, 'get_state');
    if (!n++) return Promise.reject(Error('busy'));
    return Promise.resolve({ apps: [], proxy: {}, settings: {} });
  });
  assert.equal(await ctx.startHome(), false);
  assert.equal(S.data, null);
  assert.equal(await ctx.load(false), true);
  assert.ok(S.data);
});

test('explicit provider refresh waits for the next observation after an in-flight probe', async () => {
  const first = deferred();
  const next = deferred();
  let requests = 0;
  const { ctx, S } = harness(cmd => {
    if (cmd === 'get_state') return Promise.resolve({ apps: [], settings: {}, proxy: {} });
    assert.equal(cmd, 'get_proxy_details');
    return ++requests === 1 ? first.promise : next.promise;
  });
  S.view = 'proxy';
  await ctx.load(false);
  const manual = ctx.load();
  await new Promise(setImmediate);
  assert.equal(requests, 1);
  first.resolve({ providers: ['old'] });
  await new Promise(setImmediate);
  assert.equal(requests, 2);
  next.resolve({ providers: ['new'] });
  assert.equal(await manual, true);
  assert.equal(S.data.proxy.providers[0], 'new');
});

test('cold start uses the home renderer and keeps program icons out of the statistics grid', () => {
  const preview = extract('function renderStartupCatalog()', 'function wantsProxyDetails()');
  assert.match(preview, /renderHome\(\{ apps: catalog,/);
  assert.doesNotMatch(preview, /class: 'hstats'|names\.join\(/);
  const home = extract('function renderHome(', 'async function refreshAllQuota()');
  assert.match(home, /class: 'hagents'/);
  assert.match(home, /class: .hacard\$/);
  const css = fs.readFileSync(path.join(__dirname, '../ui/styles.css'), 'utf8');
  assert.match(css, /\.hacard \.fav\s*\{[^}]*width:\s*20px;[^}]*height:\s*20px/);
});
