// 无浏览器回归：确认框队列 + 「登录后的自动补数不弹框」。
// 场景（2026-12-04 实测）：妙手登录态掉了点刷新 → 打开官网窗口 → 四秒后它自己又刷新一次、
// 又弹一个「要登录一次」，登完那个框还在；点取消或点登录都得重登。
// 两个根因各钉一条：
//   1) 确认框只有一个 askCb：第二句确认一到就把第一句的 Promise 顶掉，前一句永远挂着，
//      界面上只剩后一句的字——她点了确定，过一会儿"又问她一遍"。
//   2) afterWebLogin 的自动补数复用会弹框的 refreshQuota：登录还没生效时那一次 401
//      再问一遍"要登录"，越点越乱。现在自动那条路（silent）绝不弹框。
// 跑法：node tests/miaoshou-login-prompt.test.cjs
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const assert = require('node:assert/strict');
const source = fs.readFileSync(path.join(__dirname, '../ui/app.js'), 'utf8');

function extract(ctx, names, pattern = '^(?:async )?function NAME\\([^]*?^}') {
  for (const name of names) {
    const re = new RegExp(pattern.replace('NAME', name), 'm');
    const fn = source.match(re);
    assert.ok(fn, `ui/app.js 里找不到函数 ${name}`);
    vm.runInContext(fn[0], ctx);
  }
}

/* ---------- 1. 确认框：排队、去重、可收掉 ---------- */
function fakeEl() {
  return {
    textContent: '', hidden: true, value: '', className: '',
    classList: { toggle() {} }, focus() {},
  };
}
const nodes = new Map();
const ctx = vm.createContext({
  console,
  document: { addEventListener() {}, removeEventListener() {} },
  $: (id) => {
    if (!nodes.has(id)) nodes.set(id, fakeEl());
    return nodes.get(id);
  },
});
// 这几个是 app.js 里的模块级声明，抽出函数时得一并放进来
vm.runInContext('let askCb = null; let askCur = null; const askQueue = []; const askWaiting = new Map();', ctx);
extract(ctx, ['askShow', 'askNext', 'dismissAsk', 'askDone', 'askSubmit', 'askKey', 'ask']);

(async () => {
  // 两句不同的确认：同一时刻只摆一句，先答完第一句才轮到第二句
  const p1 = vm.runInContext("ask({ msg: '第一句' })", ctx);
  const p2 = vm.runInContext("ask({ msg: '第二句' })", ctx);
  assert.equal(nodes.get('ask-body').textContent, '第一句', '第一句该先摆出来');
  assert.equal(nodes.get('ask').hidden, false);
  vm.runInContext('askDone(true)', ctx);
  assert.equal(await p1, true, '第一句的 Promise 必须能正常收尾（以前会被第二句顶掉、永远挂着）');
  assert.equal(nodes.get('ask-body').textContent, '第二句', '答完第一句才轮到第二句');
  vm.runInContext('askDone(null)', ctx);
  assert.equal(await p2, null);
  assert.equal(nodes.get('ask').hidden, true, '两句都答完后不该还挂着一个框');

  // 同一个号的登录确认：已经在等她，就不再叠第二层
  const p3 = vm.runInContext("ask({ msg: '要登录一次', key: 'login:catpaw:古零' })", ctx);
  const p4 = vm.runInContext("ask({ msg: '要登录一次', key: 'login:catpaw:古零' })", ctx);
  assert.equal(await p4, null, '同一个登录确认重复来，按取消收尾、不再叠一个框');
  assert.equal(nodes.get('ask-body').textContent, '要登录一次');
  vm.runInContext('askDone(true)', ctx);
  assert.equal(await p3, true);

  // 登录已经成功：挂着的"要登录一次"替她收掉
  const p5 = vm.runInContext("ask({ msg: '要登录一次', key: 'login:catpaw:古零' })", ctx);
  vm.runInContext("dismissAsk('login:catpaw:古零')", ctx);
  assert.equal(await p5, null);
  assert.equal(nodes.get('ask').hidden, true, '登上了就不该还举着登录框');

  /* ---------- 2. 自动补数：不弹框、同号只跑一趟 ---------- */
  let invokes = 0;
  let asked = 0;
  let release = null;
  const ctx2 = vm.createContext({
    console,
    invoke: async () => {
      invokes += 1;
      await new Promise((r) => { release = r; });
      return { ok: false, need_login: true, detail_error: '官网说没登录（会话过期了）' };
    },
    toast: () => {},
    isQoderAccount: () => false,
    readDone: () => {},
    rebindAndRetry: async () => {},
    launchAndSync: async () => {},
    askConfirm: async () => { asked += 1; return false; },
  });
  vm.runInContext('const quotaRefreshes = new Map();', ctx2);
  extract(ctx2, ['refreshQuota', 'refreshQuotaOnce']);

  // 两条自动轮询同时来（同一趟读不完会再来一次）：只有一趟后端调用，且绝不弹框
  const a = vm.runInContext("refreshQuota('catpaw', '古零', { silent: true })", ctx2);
  const b = vm.runInContext("refreshQuota('catpaw', '古零', { silent: true })", ctx2);
  release && release();
  await new Promise((r) => setImmediate(r));
  release && release();
  const [ra, rb] = await Promise.all([a, b]);
  assert.equal(invokes, 1, '同一个号的自动补数只该打一趟后端');
  assert.equal(asked, 0, '自动补数失败不能弹「要登录」的框——弹了就等于把她的登录作废');
  assert.equal(ra.need_login, true, '结果要原样交回去，轮询才知道该继续等');
  assert.equal(rb, ra);

  // 手动点刷新还是照旧会问（silent 只是自动那条路的开关）
  const c = vm.runInContext("refreshQuota('catpaw', '古零')", ctx2);
  await new Promise((r) => setImmediate(r));
  release && release();
  await c;
  assert.equal(asked, 1, '手动刷新该照常摆出「打开登录窗口」的确认');

  console.log('miaoshou-login-prompt: OK');
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
