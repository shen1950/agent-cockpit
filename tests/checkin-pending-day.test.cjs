// 「正在等到账」按活跃日区分：同一个号欠着昨天和今天两笔时，两行必须长得不一样
// （2026-11-06 她圈出来的：两行都写"今天这份积分还没到账"，看不出在等哪天）
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const http = require('node:http');
const { firefox } = require('playwright');
const root = path.resolve(__dirname, '../ui');
const server = http.createServer((req, res) => {
  const p = path.resolve(root, '.' + (req.url === '/' ? '/index.html' : req.url.split('?')[0]));
  if (!p.startsWith(root + path.sep)) return res.writeHead(403).end();
  fs.readFile(p, (e, data) => {
    if (e) return res.writeHead(404).end();
    const type = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml' }[path.extname(p)];
    res.setHeader('Content-Type', type || 'application/octet-stream'); res.end(data);
  });
});

const day = (offset) => {
  const d = new Date();
  d.setDate(d.getDate() - offset);
  const p2 = (n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${p2(d.getMonth() + 1)}-${p2(d.getDate())}`;
};
const cnDate = (s) => `${Number(s.slice(5, 7))}月${Number(s.slice(8, 10))}日`;

(async () => {
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  const executablePath = process.env.CHECKIN_FIREFOX_EXE;
  const browser = await firefox.launch(executablePath
    ? { headless: true, channel: 'moz-firefox', executablePath } : { headless: true });
  try {
    const page = await browser.newPage({ viewport: { width: 1440, height: 1000 } });
    const errors = [];
    page.on('pageerror', e => errors.push(e.stack || e.message));
    await page.addInitScript(() => {
      if (location.hostname !== '127.0.0.1') return;
      localStorage.setItem('cockpit-toured', '1');
      const d = new Date();
      const pad = n => String(n).padStart(2, '0');
      localStorage.setItem('ac.expiringWarnedOn', [d.getFullYear(),pad(d.getMonth()+1),pad(d.getDate())].join('-'));
    });
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    await page.waitForFunction(() => typeof S !== 'undefined' && S.data);

    const y = day(1), t = day(0), d4 = day(4);
    await page.evaluate(({ y, t }) => {
      clearInterval(pollTimer);
      invoke = () => new Promise(() => {});
      // 先 render 再塞数据：render() 会用 mock 的 state 报文覆盖 S.checkin，反过来会被画回假数据
      S.view = 'checkin'; render();
      const row = { product: 'workbuddy-intl', app: 'workbuddy-intl', today: t, scope: 'product',
        name: 'WorkBuddy AI', supported: true, activity_on: true, signed_today: true, claimable: false,
        words: { done: '今天已签', done_act: '今天已领完' } };
      S.checkin = { ok: true, fetched_at: Math.floor(Date.now() / 1000), items: [
        {...row, product: 'workbuddy-activity', name: 'WorkBuddy 活跃地图'}, row,
        {...row, scope: 'account', parent: row.product, name: 'Alice', account: 'Alice'}],
        state: { log: [], pending: {
          [`workbuddy-intl@Gerald Fabinhu|${t}`]: { today: t, label: 'WorkBuddy AI · Gerald Fabinhu', expect: '今天这份积分' },
          [`workbuddy-intl@Gerald Fabinhu|${y}`]: { today: y, label: 'WorkBuddy AI · Gerald Fabinhu', expect: '今天这份积分' },
          [`workbuddy-intl@shen1950|${t}`]: { today: t, label: 'WorkBuddy AI · shen1950', expect: '今天这份积分' } } } };
      renderCheckin();
    }, { y, t });

    await page.evaluate(({y, t, d4}) => {
      S.checkin.state.log = [y, t, d4].map(at => ({ at, store: 'workbuddy-intl', source: 'external' }));
      renderCheckin();
    }, {y, t, d4});
    const sample = await page.evaluate(() => {
      const it = { product: 'workbuddy-intl', account: 'Alice', today: localDay(), signed_today: true };
      const rows = [
        { at: localDay(1), account: 'Alice', source: 'external' },
        { at: localDay(1), account: 'Alice', claimed: true },
        { at: localDay(2), account: 'Bob', claimed: true },
        { at: localDay(2), account: 'Alice', settling: true, arrived: true },
        { at: localDay(2), account: 'Alice', error: 'failed' },
      ].map(x => ({ ...x, store: it.product }));
      return [
        ciStreak(it, rows).textContent, ciStreak({ ...it, signed_today: false }, rows).textContent,
        ciStreak({ ...it, streak: 0 }, rows).textContent, ciStreak({ ...it, hidden: true }, rows).textContent,
        ciAction(it, 'Alice').textContent, ciAction({...it, signed_today:false}, 'Alice').textContent,
        ciState(it).word, ciState({ ...it, inferred_today_arrival:true }).word,
        ciStreak({ product:'workbuddy-travel', today:localDay() }, [
          { store:'workbuddy-travel', at:localDay(1), settling:true }]).textContent,
      ];
    });
    assert.deepEqual(sample, ['2 天本机','1 天本机','0 天','—','今天已领完','今天不用领',
      '今天已签','今天已签','0 天本机']);
    for (const [width, height] of [[940,620], [1320,860]]) {
      await page.setViewportSize({width,height});
      // 三行完成态必须是同一颗按钮：宽高、边框、内边距、底色逐项相等。
      // WorkBuddy AI 以前是 <span class="ci-used">，尺寸对不上「今天已领完」（2026-12-09 又退回来一次）
      const completed = page.locator('.ci-act button.ci-complete:disabled');
      assert.deepEqual(await completed.allTextContents(), ['今天已领完', '今天已领完', '今天已领完']);
      const sizes = await completed.evaluateAll(buttons => buttons.map(button => {
        const {width, height} = button.getBoundingClientRect();
        const style = getComputedStyle(button);
        return [width.toFixed(2), height.toFixed(2), style.border, style.padding, style.backgroundColor];
      }));
      assert.deepEqual(sizes[1], sizes[0]);
      assert.deepEqual(sizes[2], sizes[0]);
      assert.ok(await page.getByRole('textbox', { name: '自动领取开始时间' }).isVisible());
    }
    const filters = page.locator('.ciloghead .ci-chip');
    assert.deepEqual(await filters.allTextContents(), ['今天', '昨天', '近 7 天', '近 30 天', '全部']);
    await filters.filter({hasText: '昨天'}).click();
    assert.deepEqual(await page.locator('.cilogrow .cl-t').allTextContents(), [y]);
    await filters.filter({hasText: '近 7 天'}).click();
    assert.equal(await page.locator('.cilogrow').count(), 3);

    const texts = await page.locator('.cipend .cihit').allTextContents();
    assert.equal(texts.length, 3, `三笔都该画出来：${JSON.stringify(texts)}`);
    assert.notEqual(texts[0], texts[1], '同账号跨天的两行不许长一样');
    assert.match(texts[0], /昨天这份积分还没到账/, '等得最久的（昨天）排最前');
    assert.match(texts[1], /今天这份积分还没到账/);
    assert.match(texts[2], /shen1950：今天这份积分还没到账/);

    const out = path.resolve(__dirname, '../.agent-sync/checkin-pending-evidence');
    fs.mkdirSync(out, { recursive: true });
    await page.locator('.cipend').screenshot({ path: path.join(out, 'pending-two-days.png') });

    // 厂商短语带数量时要留住："今天这 30 积分" → "昨天这 30 积分"，不是"昨天这份积分"
    await page.evaluate(({ y }) => {
      S.checkin.state.pending = { 'k1': { today: y, label: 'WorkBuddy AI', expect: '今天这 30 积分' } };
      renderCheckin();
    }, { y });
    assert.equal(await page.locator('.cipend .cihit').first().textContent(),
      'WorkBuddy AI：昨天这 30 积分还没到账');

    // expect 里没有日期词时补一个"的"，别写出"昨天奖励积分"这种半截话
    await page.evaluate(({ y }) => {
      S.checkin.state.pending = { 'k2': { today: y, label: 'WorkBuddy AI', expect: '奖励积分' } };
      renderCheckin();
    }, { y });
    assert.equal(await page.locator('.cipend .cihit').first().textContent(),
      'WorkBuddy AI：昨天的奖励积分还没到账');

    // 老数据没有 today 字段：退回原样，不许写成"的这份积分"
    await page.evaluate(() => {
      S.checkin.state.pending = { 'k3': { label: 'WorkBuddy AI · Gerald Fabinhu', expect: '今天这份积分' } };
      renderCheckin();
    });
    assert.equal(await page.locator('.cipend .cihit').first().textContent(),
      'WorkBuddy AI · Gerald Fabinhu：今天这份积分还没到账');

    // 超过前天：报具体日期，不写"大前天"这种没完的相对词
    await page.evaluate(({ d4 }) => {
      S.checkin.state.pending = { 'k4': { today: d4, label: 'WorkBuddy AI', expect: '今天这份积分' } };
      renderCheckin();
    }, { d4 });
    assert.equal(await page.locator('.cipend .cihit').first().textContent(),
      `WorkBuddy AI：${cnDate(d4)}这份积分还没到账`);

    // 到期没等来的：从「正在等」里摘出去，但要留下欠的是哪天、什么时候收的手
    const DEADLINE = 1794442074, DROPPED = 1794528474;
    await page.evaluate(({ y, d4, DEADLINE, DROPPED }) => {
      S.checkin.state.pending = { k: { today: y, label: 'WorkBuddy AI · Gerald Fabinhu', expect: '今天这份积分' } };
      S.checkin.state.expired = [
        { key: `workbuddy-intl@Gerald Fabinhu|${d4}`, today: d4, label: 'WorkBuddy AI · Gerald Fabinhu',
          expect: '今天这份积分', deadline: DEADLINE, dropped_at: DROPPED },
        { key: 'old', today: '2026-01-02', label: 'WorkBuddy AI · 老号', expect: '今天这份积分',
          deadline: DEADLINE - 86400, dropped_at: DROPPED - 86400 },
      ];
      renderCheckin();
    }, { y, d4, DEADLINE, DROPPED });
    const pendRows = await page.locator('.cipend:not(.past) .cihit').allTextContents();
    const pastRows = await page.locator('.cipend.past .cihit').allTextContents();
    assert.equal(pendRows.length, 1, '到期的不许还挂在「正在等」里');
    assert.equal(pastRows.length, 2);
    assert.match(pastRows[0], /WorkBuddy AI · Gerald Fabinhu：\d+月\d+日这份积分至今未到账（盯到 \d\d-\d\d \d\d:\d\d）/,
      `最新那条该写清哪天欠的、什么时候收手：${pastRows[0]}`);
    assert.match(await page.locator('.cipend.past b').textContent(), /已停止追踪/);
    await page.locator('.cipend.past').screenshot({ path: path.join(out, 'pending-expired.png') });

    // 超过 10 条只摆最近 10 条，剩下的一句带过，别把签到页顶成流水账
    await page.evaluate(({ DEADLINE, DROPPED }) => {
      S.checkin.state.expired = Array.from({ length: 14 }, (_, i) => ({
        key: 'k' + i, today: '2026-11-01', label: 'L' + i, expect: '今天这份积分',
        deadline: DEADLINE, dropped_at: DROPPED + i,
      }));
      renderCheckin();
    }, { DEADLINE, DROPPED });
    const many = await page.locator('.cipend.past .cihit').allTextContents();
    assert.equal(many.length, 11, `10 条 + 一句「另有 N 条」，实际 ${many.length}`);
    assert.equal(many[0], 'L13：11月1日这份积分至今未到账（盯到 11-12 08:07）', '按收手时间从新到旧排');
    assert.equal(many[10], '另有 4 条更早的');

    const actionColors = await page.evaluate(() => {
      const cell = document.createElement('div');
      cell.className = 'ci-act';
      document.body.appendChild(cell);
      try {
        return [true,false].map(signed_today => {
          const button = ciAction({product:'qoder',signed_today,claimable:false}, 'Qoder');
          cell.appendChild(button);
          const style = getComputedStyle(button);
          return [button.disabled, style.opacity, style.backgroundColor];
        });
      } finally { cell.remove(); }
    });
    assert.ok(actionColors.every(([disabled, opacity]) => disabled && opacity === '1'));
    assert.notEqual(actionColors[0][2], actionColors[1][2]);
    await page.evaluate(() => { window.submissions = []; run = (action, payload) => window.submissions.push([action,payload]); });
    const from = page.getByRole('textbox', {name:'自动领取开始时间'});
    const to = page.getByRole('textbox', {name:'自动领取截止时间'});
    const save = page.locator('.cibar').getByRole('button', {name:'保存'});
    await from.fill('24:01');
    await to.fill('24:00');
    await save.click();
    assert.deepEqual(await page.evaluate(() => window.submissions), []);
    await from.fill('15:30');
    await save.click();
    assert.deepEqual(await page.evaluate(() => window.submissions.map(([a,p]) => [a,p.window_minutes])),
      [['checkin_auto',[930,1440]]]);
    assert.deepEqual(errors, []);
    console.log('pending-day: 跨天可区分、最久排前、四种 expect 形状、到期留痕且只摆最近 10 条。');
  } finally { await browser.close(); server.close(); }
})().catch((e) => { console.error(e); server.close(); process.exitCode = 1; });
