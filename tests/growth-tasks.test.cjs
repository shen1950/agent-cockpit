/* WorkBuddy 成长计划新任务气泡：后端把新任务写进 checkin.state.growth_notices，
   前端认新 id 弹一次、localStorage 记已弹；每条只弹一次，重启不重复。 */
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const SRC = fs.readFileSync(path.join(__dirname, '../ui/growth-tasks.js'), 'utf8');

function load() {
  const ctx = { console };
  vm.createContext(ctx);
  vm.runInContext(SRC, ctx);
  return ctx.GrowthTasks;
}

function memoryStorage(initial) {
  const map = new Map(Object.entries(initial || {}));
  return {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => { map.set(k, String(v)); },
    dump: () => Object.fromEntries(map),
  };
}

test('新任务提示只弹一次：首次弹气泡，之后同 id 不再弹', () => {
  const g = load();
  const storage = memoryStorage();
  const shown = [];
  const notify = (text, ok, ms) => shown.push({ text, ok, ms });
  const dc = { state: { growth_notices: [
    { id: 'growth-1', text: 'WorkBuddy 成长计划出现新任务：「领取一只 Buddy」（+300 积分）' },
  ] } };
  const first = g.notify(dc, { storage, notify });
  assert.equal(first.length, 1);
  assert.equal(shown.length, 1);
  assert.equal(shown[0].ms, 12000);
  assert.match(shown[0].text, /领取一只 Buddy/);
  assert.equal(shown[0].ok, true);

  const again = g.notify(dc, { storage, notify });
  assert.equal(again.length, 0);
  assert.equal(shown.length, 1);
});

test('出现更新的任务 id 会继续弹；无 growth_notices 不弹', () => {
  const g = load();
  const storage = memoryStorage();
  const shown = [];
  const notify = (text) => shown.push(text);
  g.notify({ state: { growth_notices: [{ id: 'a', text: '任务A' }] } }, { storage, notify });
  g.notify({ state: { growth_notices: [{ id: 'a', text: '任务A' }, { id: 'b', text: '任务B' }] } }, { storage, notify });
  g.notify({ state: {} }, { storage, notify });
  assert.deepEqual(shown, ['任务A', '任务B']);
});

test('通知没带 text 时有兜底文案；本地存储坏了也不崩', () => {
  const g = load();
  const storage = memoryStorage({ 'cockpit-growth-notices-seen': '{not-json' });
  const shown = [];
  const notify = (text, ok, ms) => shown.push({ text, ok, ms });
  g.notify({ state: { growth_notices: [{ id: 'x' }] } }, { storage, notify });
  assert.equal(shown.length, 1);
  assert.match(shown[0].text, /成长计划.*新任务/);
  assert.equal(shown[0].ms, 12000);
});

test('window 环境定时轮询 S.data：隐藏时不抢弹，恢复后补弹且只弹一次', () => {
  const storage = memoryStorage();
  const shown = [];
  let tickFn = null;
  const ctx = { console, window: {}, setInterval: (fn) => { tickFn = fn; return 1; },
    document: { hidden: true }, localStorage: storage, toast: (...a) => shown.push(a),
    S: { data: { checkin: { state: { growth_notices: [{ id: 'n1', text: '新任务来了' }] } } } } };
  vm.createContext(ctx);
  vm.runInContext(SRC, ctx);
  assert.equal(typeof tickFn, 'function');
  tickFn();
  assert.equal(shown.length, 0, '窗口在托盘/隐藏时不弹也不记已读');
  ctx.document.hidden = false;
  tickFn();
  assert.equal(shown.length, 1);
  assert.equal(shown[0][0], '新任务来了');
  assert.equal(shown[0][1], true);
  assert.equal(shown[0][2], 12000);
  tickFn();
  assert.equal(shown.length, 1, '同一 id 只弹一次');
  const saved = JSON.parse(storage.getItem(ctx.GrowthTasks.SEEN_KEY));
  assert.deepEqual(saved, ['n1']);
});
