// Trae CN 多卡的产品行只是标题（后端 guard_trae_status 给 signed_today:null / claimable:false）：
// 名下三个账号都已签时，产品行操作列也要写「今天已领完」，不能落到兜底的「今天不用领」
// （老师 2026-12-22 圈出来：3/3 已签，第一行却写「今天不用领」）。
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
      localStorage.setItem('ac.expiringWarnedOn', [d.getFullYear(), pad(d.getMonth() + 1), pad(d.getDate())].join('-'));
    });
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    await page.waitForFunction(() => typeof S !== 'undefined' && S.data);

    await page.evaluate(() => {
      clearInterval(pollTimer);
      invoke = () => new Promise(() => {});
      S.view = 'checkin'; render();
      const t = localDay();
      const prod = { product: 'trae-cn', app: 'traework-cn', scope: 'product', name: 'Trae CN',
        today: t, supported: true, auto: true, signed_today: null, claimable: false,
        note: '请查看各账号的签到状态' };
      const kid = (acc) => ({ product: 'trae-cn', app: 'traework-cn', scope: 'account', parent: 'trae-cn',
        name: acc, account: acc, today: t, supported: true, signed_today: true, claimable: false, reward: 50 });
      S.checkin = { ok: true, fetched_at: Math.floor(Date.now() / 1000),
        items: [prod, kid('古零'), kid('0998'), kid('1371')],
        state: { log: [], pending: {} } };
      renderCheckin();
    });

    // 产品行状态列仍是 3/3 汇总
    assert.equal(await page.locator('.ci-badge').first().textContent(), '3/3 已签');
    // 四行的操作列（产品行 + 三个账号行）都必须是同一颗禁用的「今天已领完」
    const acts = page.locator('.ci-act button.ci-complete');
    assert.deepEqual(await acts.allTextContents(), ['今天已领完', '今天已领完', '今天已领完', '今天已领完']);
    assert.equal(await page.locator('.ci-act button.ci-complete:disabled').count(), 4);
    assert.deepEqual(await page.locator('.ci-act button:not(.ci-complete)').allTextContents(),
      ['⋯', '⋯', '⋯']);
    assert.equal(await page.getByText('今天不用领', { exact: true }).count(), 0);

    // 场景二（2026-12-25 截图）：Qoder 国际版只有一个可见账号，它今天「活动未开」
    // （signed_today:null / claimable:false / activity_on:false），产品行自己 activity_on:true 但没可领项。
    // 汇总不能把「今天没活动」算成「0/1 已签」棕色待办——那会和操作列的「今天不用领」自相矛盾，
    // 要退回产品行自己的灰色「没有可领活动」。隐藏的账号照样不进分母。
    await page.evaluate(() => {
      const t = localDay();
      const prod = { product: 'qoder', app: 'qoder', scope: 'product', name: 'Qoder',
        today: t, supported: true, auto: false, signed_today: null, claimable: false,
        activity_on: true, note: '服务端今天确实没挂可领的活动' };
      const kid = (acc, extra) => ({ product: 'qoder', app: 'qoder', scope: 'account', parent: 'qoder',
        name: acc, account: acc, today: t, supported: true, signed_today: null, claimable: false, ...extra });
      S.checkin = { ok: true, fetched_at: Math.floor(Date.now() / 1000),
        items: [prod,
          kid('Brilliant Liare', { activity_on: false }),
          kid('Fabinhu Gerald', { activity_on: true, hidden: true }),
          kid('璐 任', { activity_on: true, hidden: true })],
        state: { log: [], pending: {} } };
      renderCheckin();
    });
    assert.equal(await page.locator('.ci-badge').first().textContent(), '没有可领活动');
    assert.equal(await page.locator('.ci-badge').first().getAttribute('class'), 'ci-badge off');
    assert.equal(await page.getByText('0/1 已签', { exact: true }).count(), 0);
    const idleBtn = page.locator('.ci-act button').first();
    assert.equal(await idleBtn.textContent(), '今天不用领');
    assert.equal(await idleBtn.isDisabled(), true);

    // 场景三：1 个已签 + 1 个今天没活动（余额已满）→ 只按有事项的那个算 1/1 已签，不能因为
    // 「满了没得领」的那行把徽章压回 1/2 待办。
    await page.evaluate(() => {
      const t = localDay();
      const prod = { product: 'qoder', app: 'qoder', scope: 'product', name: 'Qoder',
        today: t, supported: true, auto: false, signed_today: null, claimable: false, activity_on: true };
      const kid = (acc, extra) => ({ product: 'qoder', app: 'qoder', scope: 'account', parent: 'qoder',
        name: acc, account: acc, today: t, supported: true, signed_today: null, claimable: false, ...extra });
      S.checkin = { ok: true, fetched_at: Math.floor(Date.now() / 1000),
        items: [prod,
          kid('已签号', { signed_today: true, activity_on: true }),
          kid('满额号', { activity_on: true, is_full: true })],
        state: { log: [], pending: {} } };
      renderCheckin();
    });
    assert.equal(await page.locator('.ci-badge').first().textContent(), '1/1 已签');
    assert.equal(await page.locator('.ci-badge').first().getAttribute('class'), 'ci-badge done');
    assert.deepEqual(await page.locator('.ci-act button.ci-complete').allTextContents(),
      ['今天已领完', '今天已领完']);
    assert.equal(await page.locator('.ci-act button.ci-idle').first().textContent(), '余额已满');

    assert.deepEqual(errors, []);
    console.log('Trae CN 汇总行：3/3 已签时产品行与账号行操作列一致显示「今天已领完」。');
  } finally { await browser.close(); server.close(); }
})().catch(e => { console.error(e); server.close(); process.exitCode = 1; });
