'use strict';
const assert = require('node:assert/strict');
const test = require('node:test');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const usage = require('../ui/usage-dashboard.js');
const root = path.resolve(__dirname, '..');
const source = fs.readFileSync(path.join(root, 'src-tauri/scripts/agentfind.py'), 'utf8');
const page = source.split('PAGE = r"""')[1].split('\n"""')[0];

test('all embedded page scripts and linkage scripts are valid JavaScript', () => {
  const scripts = [...page.matchAll(/<script>([\s\S]*?)<\/script>/g)];
  assert.equal(scripts.length, 2);
  for (const [, script] of scripts) new vm.Script(script);
  for (const file of ['ui/client-connect.js', 'ui/usage-dashboard.js']) {
    new vm.Script(fs.readFileSync(path.join(root, file), 'utf8'));
  }
});

test('calendar presets use local calendar boundaries, not rolling 30 or 365 days', () => {
  const pure = page.slice(page.indexOf('const wcDay='), page.indexOf('function wcSyncDates'));
  const context = vm.createContext({ Date });
  vm.runInContext(pure + ';globalThis.bounds=wcBounds;', context);
  const bounds = (range, date) => JSON.parse(JSON.stringify(context.bounds(range, date)));
  const now = new Date(2026, 10, 21, 23, 59);
  assert.deepEqual(bounds('month', now), { from: '2026-11-01', to: '2026-11-21' });
  assert.deepEqual(bounds('year', now), { from: '2026-01-01', to: '2026-11-21' });
  assert.deepEqual(bounds('today', now), { from: '2026-11-21', to: '2026-11-21' });
  assert.deepEqual(bounds('yesterday', new Date(2026, 0, 1)), { from: '2025-12-31', to: '2025-12-31' });
  assert.deepEqual(bounds('yesterday', new Date(2024, 2, 1)), { from: '2024-02-29', to: '2024-02-29' });
  assert.deepEqual(bounds('all', now), { from: '', to: '' });
});

test('usage linkage carries only dates and an Agent, not an incompatible model or bill scope', () => {
  const options = { range: 'custom', from: '2026-11-01', to: '2026-11-21', app: '', sourceId: 'bill1', model: 'gpt-test' };
  assert.deepEqual(usage.vocabularyScope(options, [{ id: 'bill1', app_id: 'workbuddy' }]),
    { from: '2026-11-01', to: '2026-11-21', app: 'workbuddy', apps: ['workbuddy'] });
  assert.deepEqual(usage.vocabularyScope({ ...options, selectedDate: '2026-11-18' }),
    { from: '2026-11-18', to: '2026-11-18', app: '', apps: [] });
  assert.deepEqual(usage.vocabularyScope({ range: '7', app: 'claude' }, [], new Date(2026, 10, 21)),
    { from: '2026-11-15', to: '2026-11-21', app: 'claude', apps: ['claude'] });
});

function bridgeFixture() {
  const handlers = {}, frame = { hidden: true, src: '', contentWindow: {} }, notice = {}, state = { view: 'usage' }, selected = [];
  const context = vm.createContext({
    window: { addEventListener(type, handler) { handlers[type] = handler; } },
    document: { documentElement: { dataset: { theme: 'light' } } },
    URL, Date, Number, String, console,
    $: id => id === 'sessions-frame' ? frame : notice,
    S: state, render() {}, invoke: async () => 8790,
    UsageDashboard: { selectWindow: scope => selected.push(scope) }, toast() {},
  });
  vm.runInContext(fs.readFileSync(path.join(root, 'ui/client-connect.js'), 'utf8'), context);
  return { handlers, frame, state, selected };
}

test('usage-to-vocabulary navigation keeps dates and selected Agent in iframe URL', async () => {
  const fixture = bridgeFixture();
  fixture.handlers['cockpit-open-wordcloud']({ detail: { from: '2026-11-01', to: '2026-11-21', app: 'claude' } });
  await new Promise(resolve => setImmediate(resolve));
  const url = new URL(fixture.frame.src);
  assert.equal(fixture.state.view, 'sessions');
  for (const [key, value] of Object.entries({ view: 'wordcloud', agent: 'claude', from: '2026-11-01', to: '2026-11-21', wc_range: 'custom' })) {
    assert.equal(url.searchParams.get(key), value);
  }
});

test('one Agent with several conversation sources reaches the word cloud with all of them', async () => {
  const fixture = bridgeFixture();
  fixture.handlers['cockpit-open-wordcloud']({ detail: { from: '2026-11-01', to: '2026-11-21', app: '', apps: ['codex-desktop', 'codex'] } });
  await new Promise(resolve => setImmediate(resolve));
  const url = new URL(fixture.frame.src);
  assert.deepEqual(url.searchParams.getAll('app'), ['codex-desktop', 'codex']);
});

test('reverse linkage accepts messages only from the actual AgentFind iframe and matching origin', () => {
  const fixture = bridgeFixture();
  fixture.frame.src = 'http://127.0.0.1:8790/?embed=cockpit';
  const data = { type: 'cockpit-wordcloud-usage', from: '2026-11-01', to: '2026-11-21', app: 'claude' };
  const good = { source: fixture.frame.contentWindow, origin: 'http://127.0.0.1:8790', data };
  fixture.handlers.message({ ...good, source: {} });
  fixture.handlers.message({ ...good, origin: 'https://example.invalid' });
  fixture.handlers.message({ ...good, data: { ...data, from: '2026-02-30' } });
  assert.equal(fixture.selected.length, 0);
  fixture.handlers.message(good);
  assert.equal(fixture.selected.length, 1);
  assert.equal(fixture.selected[0].app, 'claude');
  assert.equal(fixture.selected[0].from, '2026-11-01');
  assert.equal(fixture.state.view, 'usage');
});

test('one Agent spanning several conversation sources keeps its whole scope', () => {
  const fixture = bridgeFixture();
  fixture.frame.src = 'http://127.0.0.1:8790/?embed=cockpit';
  // ChatGPT is codex-desktop plus codex in the conversation index.
  fixture.handlers.message({
    source: fixture.frame.contentWindow, origin: 'http://127.0.0.1:8790',
    data: { type: 'cockpit-wordcloud-usage', from: '2026-11-01', to: '2026-11-21',
            app: '', apps: ['codex-desktop', 'codex'], sourceCount: 2 },
  });
  assert.equal(fixture.selected.length, 1);
  assert.deepEqual(fixture.selected[0].apps, ['codex-desktop', 'codex']);
  assert.equal(fixture.selected[0].app, '');
});

test('usage sources map to every app id that shares the same conversation source', () => {
  const registry = { 'codex-desktop': 'codex-desktop', codex: 'codex', claude: '.claude' };
  assert.deepEqual(usage.usageAppsFor('codex-desktop', registry), ['codex-desktop']);
  assert.deepEqual(usage.usageAppsFor('.claude', registry), ['claude']);
  assert.deepEqual(usage.usageAppsFor('codex', registry), ['codex']);
  assert.deepEqual(usage.usageAppsFor('unknown', registry), []);
});

test('the usage Agent filter accepts several app ids without widening the scope', () => {
  const sources = usage.normalizeSources({ sources: [
    { id: 'a', app_id: 'codex-desktop', app_name: 'ChatGPT', unit: 'tokens', days: [{ date: '2026-11-01', exact_tokens: 10 }] },
    { id: 'b', app_id: 'codex', app_name: 'Codex', unit: 'tokens', days: [{ date: '2026-11-01', exact_tokens: 5 }] },
    { id: 'c', app_id: 'claude', app_name: 'Claude', unit: 'tokens', days: [{ date: '2026-11-01', exact_tokens: 7 }] },
  ] });
  const both = usage.aggregate(sources, { app: ['codex-desktop', 'codex'] });
  assert.equal(both.total, 15);
  const one = usage.aggregate(sources, { app: 'codex-desktop' });
  assert.equal(one.total, 10);
  assert.equal(usage.aggregate(sources, { app: '' }).total, 22);
});

test('invalid incoming dates do not navigate', async () => {
  const fixture = bridgeFixture();
  fixture.handlers['cockpit-open-wordcloud']({ detail: { from: '2026-13-01', to: '2026-11-21' } });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(fixture.frame.src, '');
  assert.equal(fixture.state.view, 'usage');
});

test('ChatGPT account sessions include CLI history; explicit usage filters stay exact', () => {
  const locate = page.slice(page.indexOf(" const agent=u.get('agent')"), page.indexOf(" syncSource();$('chips').innerHTML", page.indexOf(" const agent=u.get('agent')")));
  function sources(query) {
    const sel = new Set();
    vm.runInNewContext(locate, {sel, u: new URLSearchParams(query), META: { registry_sources: {codex: 'codex', 'codex-desktop': 'codex-desktop'} }});
    return [...sel];
  }
  assert.deepEqual(sources('agent=codex-desktop'), ['codex-desktop', 'codex']);
  assert.deepEqual(sources('app=codex-desktop&agent=codex-desktop'), ['codex-desktop']);
  assert.deepEqual(sources('app=codex-desktop&app=codex'), ['codex-desktop', 'codex']);
});

test('inner table and page scroll back to top restore only auto-collapsed filters', () => {
  const listener = page.slice(page.indexOf("document.addEventListener('scroll',event=>"), page.indexOf('const esc=s=>'));
  let onscroll;
  const document = {addEventListener: (_, fn) => { onscroll = fn; }};
  const table = {classList: {contains: name => name === 'twrap'}, scrollTop: 0};
  const context = { document, window: {scrollY:0}, searchScrollPositions: new WeakMap(),
    searchScrollDistance:0, searchScrollSettling:false, searchCollapsed:false, searchAutoCollapsed:false, searchPinned:false };
  context.setSearchCollapsed = flag => { context.searchCollapsed=flag; if (!flag) context.searchAutoCollapsed=false; };
  vm.runInNewContext(listener, context);
  for (const target of [table, document]) {
    const scroll = pos => { if (target === table) table.scrollTop = pos; else context.window.scrollY = pos; onscroll({target}); };
    scroll(100); assert.equal(context.searchCollapsed, true);
    scroll(0); assert.equal(context.searchCollapsed, false);
    context.searchCollapsed = true; context.searchAutoCollapsed = false;
    scroll(100); scroll(0); assert.equal(context.searchCollapsed, true);
    context.searchCollapsed = false;
  }
});

test('restoring the search bar from a direct wordcloud entry reapplies board filters', () => {
  const code = page.slice(page.indexOf('function closeWordcloud('), page.indexOf('function wcUsage('));
  const nodes = new Map(); let applied = 0;
  const context = { WC_OPEN:true, WC_REQ:0, REQ:0, WC_BAR_HIDDEN:true, apply(){ applied++; }, $(id) {
    if (!nodes.has(id)) nodes.set(id, {setAttribute() {}});
    return nodes.get(id);
  }};
  vm.runInNewContext(code + ';restoreBar()', context);
  assert.equal(applied, 1);
  assert.equal(context.WC_OPEN, false);
  assert.equal(nodes.get('out').hidden, false);
  assert.equal(nodes.get('search-panel').hidden, false);
});
