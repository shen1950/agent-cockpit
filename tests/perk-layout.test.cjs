/* 福利活动列表的行布局与「编辑」切换。
   三条底线：① 右边的时间（还剩 N 天 / 每天）永远是横着的一行、显示全；
   ② 内容行固定在标题下面一行、左边对齐，不许省略号截断；③ 表单开着时点另一条的「编辑」必须能切过去。
   邀请链接（kind=invite）与福利共用一套 .perk 行：它另有分组、整条链接和「复制」按钮，
   且必须能和福利互相切表单——所以下面把两类分开断言（.perk:not(.inv) vs .perk.inv）。 */
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const http = require('node:http');
const { firefox } = require('playwright');

const root = path.resolve(__dirname, '../ui');
const mime = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.png': 'image/png' };
const server = http.createServer((req, res) => {
  const pathname = decodeURIComponent(new URL(req.url, 'http://localhost').pathname);
  const file = path.resolve(root, '.' + (pathname === '/' ? '/index.html' : pathname));
  if (!file.startsWith(root + path.sep)) { res.writeHead(403).end(); return; }
  fs.readFile(file, (error, bytes) => {
    if (error) { res.writeHead(404).end(); return; }
    res.setHeader('Content-Type', mime[path.extname(file)] || 'application/octet-stream');
    res.end(bytes);
  });
});

const PERKS = [
  { id: 'p1', app: 'qoder-cn', app_name: 'Qoder CN', title: 'Deepseek-V4.1-flash 0×', detail: '', ends_on: '2026-10-31', daily: false, url: '', live: true, days_left: 4 },
  { id: 'p2', app: 'qoder-cn', app_name: 'Qoder CN', title: '每天免费用 Qwen3.8-Flash', detail: '官方公告至今没给结束日期（另有 09:00/15:00 的监控任务盯着）', ends_on: '', daily: true, url: '', live: true, days_left: null },
  { id: 'p3', app: 'workbuddy-intl', app_name: 'WorkBuddy AI', title: 'Deepseek-V4.1-flash 0×', detail: '', ends_on: '', daily: true, url: '', live: true, days_left: null },
  { id: 'p4', app: '', app_name: '通用', title: 'DeepSeek-V4 flash 倍率 0', detail: '按倍率计费的产品里这一档等于免费用', ends_on: '', daily: true, url: '', live: true, days_left: null },
];

const INVITES = [
  { id: 'i1', kind: 'invite', app: 'qoder-cn', app_name: 'Qoder CN', name: '演示账号 A', title: '改绑前的旧名', detail: '两人各得 3 天会员', url: 'https://example.test/r/' + 'abcdef0123456789'.repeat(24) + '?inviteCode=A%2BB&utm_source=copy_link#join', ends_on: '', daily: false, days_left: null, live: true },
];

async function seed(page) {
  // S.data 是 init() 里异步 import mock.js → invoke('get_state') 之后才填上的，
  // 页面 load 事件一到就 seed 会撞上 null（2026-11-26 实测）。等它就绪再铺数据。
  await page.waitForFunction(() => typeof S !== 'undefined' && !!S.data, null, { timeout: 20000 });
  await page.evaluate(() => {
    // 福利活动已经统一收到首页（原来在账号页底部），所以这里切首页再渲染
    S.view = 'home';
    S.cur = 'qoder-cn';
    render();
  });
}

function boxOf(page, sel) {
  return page.evaluate((s) => [...document.querySelectorAll(s)].map((n) => {
    const r = n.getBoundingClientRect();
    return {
      text: (n.textContent || '').trim(),
      w: Math.round(r.width), h: Math.round(r.height),
      scrollW: n.scrollWidth, clientW: n.clientWidth,
    };
  }), sel);
}

async function verify(browser) {
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  const base = `http://127.0.0.1:${server.address().port}/index.html`;
  const context = await browser.newContext({ viewport: { width: 1080, height: 900 } });
  try {
    await verifyPage(await context.newPage(), base);
  } finally {
    await context.close();
    server.close();
  }
}

async function verifyPage(page, base) {
  // 从 mock 的状态源播种，让慢机器上恰好发生的轮询也读到相同数据。
  const mock = fs.readFileSync(path.join(root, 'mock.js'), 'utf8');
  await page.route('**/mock.js', route => route.fulfill({
    contentType: mime['.js'],
    body: mock + '\nDATA.perks = ' + JSON.stringify([...INVITES, ...PERKS])
      + ';\nDATA.instances.push(' + JSON.stringify({ app: 'qoder-cn', name: INVITES[0].name }) + ');',
  }));
  // 新手引导在 init 后 600ms 无条件弹出（除非 localStorage 有 cockpit-toured），
  // 它的遮罩会拦掉测试里所有点击；mock 自带的跳过逻辑要等 #expiry-modal 出现，
  // 等不到就永远不跳。这里预设标记，从源头不启动它。
  await page.addInitScript(() => {
    localStorage.setItem('cockpit-toured', '1');
    // 临期提醒当天只弹一次，弹开的 .modal 同样拦点击。按 expiry-alerts 的 localDay 格式预设掉。
    const d = new Date();
    const p = (n) => String(n).padStart(2, '0');
    localStorage.setItem('ac.expiringWarnedOn', `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`);
  });
  const fails = [];
  const check = (ok, msg) => { if (!ok) fails.push(msg); };

  for (const [width, height] of [[1080, 900], [860, 900], [720, 900], [940, 620], [1320, 860]]) {
    await page.setViewportSize({ width, height });
    await page.goto(base, { waitUntil: 'load' });
    await seed(page);
    await page.waitForSelector('#perks-list .perk:not(.inv)');

    const rows = await boxOf(page, '#perks-list .perk:not(.inv)');
    check(rows.length === 4, `[${width}px] 应有 4 行，实际 ${rows.length}`);

    // ① 时间：单行、不溢出（竖排时宽度只有十几 px、高度会翻倍）
    const exps = await boxOf(page, '#perks-list .perk:not(.inv) .exp');
    check(exps.length === 4, `[${width}px] 应有 4 个时间标签，实际 ${exps.length}`);
    for (const e of exps) {
      check(e.h <= 24, `[${width}px] 时间「${e.text}」被压成了 ${e.h}px 高（竖排）`);
      // 「每天」两个 13px 汉字就是 26px；竖排时高度会翻倍、宽度只剩一个字
      check(e.w >= 24, `[${width}px] 时间「${e.text}」只有 ${e.w}px 宽（被挤扁）`);
      check(e.scrollW <= e.clientW + 1, `[${width}px] 时间「${e.text}」被截断（${e.scrollW}>${e.clientW}）`);
    }

    // ② 内容行：永远在标题下面一行、左边跟标题对齐，换行而不是省略号
    const pds = await boxOf(page, '#perks-list .perk:not(.inv) .pd');
    check(pds.length === 2, `[${width}px] 应有 2 条带内容的福利，实际 ${pds.length}`);
    for (const d of pds) {
      check(d.scrollW <= d.clientW + 1, `[${width}px] 内容「${d.text.slice(0, 12)}…」仍被截断`);
      check(d.w >= 70, `[${width}px] 内容「${d.text.slice(0, 12)}…」被压到 ${d.w}px`);
    }
    const geo = await page.evaluate(() => [...document.querySelectorAll('#perks-list .perk:not(.inv)')].map((row) => {
      const b = row.querySelector('b');
      const pd = row.querySelector('.pd');
      if (!pd) return null;
      const rb = b.getBoundingClientRect();
      const rp = pd.getBoundingClientRect();
      return {
        title: b.textContent, dLeft: Math.round(rp.left - rb.left), dTop: Math.round(rp.top - rb.top),
        bBottom: Math.round(rb.bottom), titleClipped: b.scrollWidth > b.clientWidth + 1,
      };
    }).filter(Boolean));
    for (const g of geo) {
      check(Math.abs(g.dLeft) <= 1, `[${width}px] 内容没和标题左对齐（差 ${g.dLeft}px）：${g.title}`);
      check(g.dTop >= 0, `[${width}px] 内容跑到标题上面去了：${g.title}`);
      check(!g.titleClipped, `[${width}px] 标题被省略号截断：${g.title}`);
    }
    // 有内容的行必须比只有标题的行高（内容真的占了第二行）
    check(rows[1].h > rows[0].h, `[${width}px] 带内容的行没变高（${rows[1].h} vs ${rows[0].h}）`);
    const pdWrap = await page.evaluate(() => getComputedStyle(document.querySelector('#perks-list .perk:not(.inv) .pd')).textOverflow);
    check(pdWrap !== 'ellipsis', `[${width}px] 内容还是 text-overflow:ellipsis`);

    // ③ 点「＋ 添加福利」→ 必须弹出一个浮窗表单（以前内嵌在列表底部，点完看着没反应）
    await page.locator('#perks-list button', { hasText: '添加福利' }).first().click();
    await page.waitForSelector('#perk-modal:not([hidden]) .perkform');
    check(await page.locator('#perk-modal').isVisible(), `[${width}px] 添加福利应在浮窗里打开`);
    const emptyTitle = await page.inputValue('.perkform input[placeholder*="Qwen3.8-Max"]');
    check(emptyTitle === '', `[${width}px] 添加表单标题应为空，实际「${emptyTitle}」`);
    // 浮窗盖着列表（点不到后面的「编辑」）——取消必须能关掉它，且表单不该再塞回列表里
    await page.locator('.perkform').getByRole('button', { name: '取消' }).click();
    check(await page.locator('#perk-modal').isHidden(), `[${width}px] 取消后浮窗没关`);
    check(await page.locator('#perks-list .perkform').count() === 0, `[${width}px] 表单不应再塞回列表里`);

    await page.locator('#perks-list .perk:not(.inv)').nth(1).locator('button', { hasText: '编辑' }).click();
    await page.waitForSelector('#perk-modal:not([hidden]) .perkform');
    const t2 = await page.inputValue('.perkform input[placeholder*="Qwen3.8-Max"]');
    check(t2 === '每天免费用 Qwen3.8-Flash', `[${width}px] 点第 2 条「编辑」表单没切过去（标题「${t2}」）`);
    const d2 = await page.inputValue('.perkform input[placeholder*="0 倍率"]');
    check(d2.startsWith('官方公告至今'), `[${width}px] 编辑表单没带上内容（「${d2}」）`);

    // Esc 也能关；再点第 4 条：程序回到"通用"
    await page.keyboard.press('Escape');
    check(await page.locator('#perk-modal').isHidden(), `[${width}px] Esc 没关掉浮窗`);
    await page.locator('#perks-list .perk:not(.inv)').nth(3).locator('button', { hasText: '编辑' }).click();
    await page.waitForSelector('#perk-modal:not([hidden]) .perkform');
    const t4 = await page.inputValue('.perkform input[placeholder*="Qwen3.8-Max"]');
    check(t4 === 'DeepSeek-V4 flash 倍率 0', `[${width}px] 从第 2 条切到第 4 条失败（标题「${t4}」）`);
    const app4 = await page.inputValue('.perkform select');
    check(app4 === '', `[${width}px] 通用福利的程序应为空，实际「${app4}」`);

    // ④ 勾选框尺寸正常（不该被 input{min-width:120px} 撑开）
    const cb = await boxOf(page, '.perkform input[type="checkbox"]');
    check(cb.length === 1 && cb[0].w <= 22, `[${width}px] 勾选框宽 ${cb.length ? cb[0].w : '缺失'}px，被撑开了`);
    // 勾选框和「每天重复」两个字之间不该隔一大片空白
    const gap = await page.evaluate(() => {
      const c = document.querySelector('.perkform input[type="checkbox"]');
      const l = c.closest('label');
      const t = l.lastChild;
      const range = document.createRange();
      range.selectNodeContents(t);
      const r = range.getBoundingClientRect();
      return Math.round(r.left - c.getBoundingClientRect().right);
    });
    check(gap <= 10, `[${width}px] 勾选框与「每天重复」间隔 ${gap}px`);

    // 关掉浮窗：后面要点列表上的「复制」/ 邀请链接，浮窗的遮罩盖着点不到
    await page.locator('.perkform').getByRole('button', { name: '取消' }).click();
    check(await page.locator('#perk-modal').isHidden(), `[${width}px] 取消后浮窗没关`);

    // ⑤ 邀请链接：自己的分组、整条链接显示、「复制」按钮，以及和福利互相切表单
    const inv = await boxOf(page, '#perks-list .perk.inv');
    check(inv.length === 1, `[${width}px] 应有 1 条邀请链接，实际 ${inv.length}`);
    if (inv.length === 1) {
      check(inv[0].text.includes(INVITES[0].url), `[${width}px] 邀请行没显示完整链接`);
      check(inv[0].text.includes('两人各得 3 天会员'), `[${width}px] 邀请行没显示备注`);
      check(inv[0].scrollW <= inv[0].clientW + 1, `[${width}px] 邀请行整行被撑出溢出`);
    }
    const invBtns = await page.locator('#perks-list .perk.inv button', { hasText: '复制' }).count();
    check(invBtns === 1, `[${width}px] 邀请行应有「复制」按钮，实际 ${invBtns}`);
    const inviteRow = page.locator('#perks-list .perk.inv');
    assert.equal(await inviteRow.locator('b').innerText(), INVITES[0].name);
    const copy = inviteRow.getByRole('button', { name: '复制', exact: true });
    const layout = await copy.evaluate(button => {
      const link = button.closest('.inv').querySelector('.plink');
      const range = document.createRange();
      range.selectNodeContents(link);
      const lines = [...range.getClientRects()];
      const right = button.closest('.pright').getBoundingClientRect().left;
      const rect = button.getBoundingClientRect();
      return { wrapped: lines.length > 1, clear: lines.every(line => line.right <= right + 1),
        visible: rect.width > 0 && rect.left >= 0 && rect.right <= document.documentElement.clientWidth };
    });
    check(layout.wrapped && layout.clear && layout.visible, `[${width}px] 长链接或复制按钮越界：${JSON.stringify(layout)}`);
    await page.evaluate(() => Object.defineProperty(navigator, 'clipboard', { configurable: true,
      value: { writeText: async text => { window.copiedInvite = text; } } }));
    await copy.click();
    assert.equal(await page.evaluate(() => window.copiedInvite), INVITES[0].url);
    if (width === 720) {
      const expected = INVITES[0].url;
      await page.evaluate(() => {
        window.__TAURI_INTERNALS__ = {};
        const original = invoke;
        window.inviteCalls = [];
        invoke = (cmd, args) => {
          if (args?.payload?.action !== 'open_invite_link') return original(cmd, args);
          window.inviteCalls.push([cmd, args.payload.url]);
          return Promise.resolve({ ok: true });
        };
      });
      const link = inviteRow.getByRole('link');
      await link.click();
      await link.click({ modifiers: ['Control'] });
      assert.deepEqual(await page.evaluate(() => window.inviteCalls), [['action', expected], ['action', expected]]);
      assert.equal(page.context().pages().length, 1, '桌面模式不应额外打开 WebView 页面');
      await page.evaluate(() => { delete window.__TAURI_INTERNALS__; });
    }

    // 开着邀请的「添加」表单去点某条福利的「编辑」：必须能切过去。
    // formSig 少带 kind 的话这里会被护栏吃掉，表现为「点了没反应」。
    await page.locator('#perks-list button', { hasText: '添加邀请' }).first().click();
    await page.waitForSelector('#perk-modal:not([hidden]) .perkform');
    check(await page.locator('#perk-modal').isVisible(), `[${width}px] 添加邀请应在浮窗里打开`);
    check((await page.locator('#perk-modal-title').innerText()).includes('邀请'), `[${width}px] 浮窗标题没写「邀请」`);
    const sels = await page.locator('.perkform select').count();
    check(sels >= 2, `[${width}px] 邀请表单应有「程序 + 账号」两个下拉，实际 ${sels}`);
    const accOpts = await page.locator('.perkform select').nth(1).locator('option').allTextContents();
    check(accOpts.some((t) => t.includes('演示账号 A')), `[${width}px] 账号下拉没列出这个程序的账号：${accOpts.join('/')}`);
    const imageHandled = await page.evaluate(() => {
      const data = new DataTransfer();
      data.items.add(new File(['test'], 'invite.png', { type: 'image/png' }));
      const paste = new Event('paste', { bubbles: true, cancelable: true });
      Object.defineProperty(paste, 'clipboardData', { value: data });
      document.querySelector('.perkform input').dispatchEvent(paste);
      return paste.defaultPrevented;
    });
    assert.equal(imageHandled, false, '邀请表单不应接管截图粘贴');
    if (width === 720) {
      // 用桥接层的拒绝响应验证真实的保存按钮及重绘路径。唯一性在 Rust 单测中覆盖。
      await page.evaluate(() => {
        const original = invoke;
        invoke = (cmd, args) => {
          if (cmd === 'action' && args?.payload?.action === 'perk_save') {
            window.savedInvite = args.payload.perk;
            return Promise.resolve({ ok: false, msg: '这个账号已登记邀请链接' });
          }
          return original(cmd, args);
        };
      });
      const form = page.locator('.perkform');
      await form.locator('select').nth(1).selectOption(INVITES[0].name);
      await form.locator('input').first().fill(INVITES[0].url);
      await form.getByRole('button', { name: '保存' }).click();
      await page.waitForFunction(() => !!window.savedInvite);
      assert.equal(await form.locator('input').first().inputValue(), INVITES[0].url);
      assert.equal(await page.evaluate(() => window.savedInvite.title), INVITES[0].name);
    }

    // 浮窗盖着时列表点不到（这是浮窗模式的正常行为）：先取消关掉，再点福利「编辑」
    await page.locator('.perkform').getByRole('button', { name: '取消' }).click();
    check(await page.locator('#perk-modal').isHidden(), `[${width}px] 取消后浮窗没关（邀请）`);
    await page.locator('#perks-list .perk:not(.inv)').nth(1).locator('button', { hasText: '编辑' }).click();
    await page.waitForSelector('#perk-modal:not([hidden]) .perkform');
    const t5 = await page.inputValue('.perkform input[placeholder*="Qwen3.8-Max"]');
    check(t5 === '每天免费用 Qwen3.8-Flash', `[${width}px] 从邀请表单切到福利「编辑」失败（标题「${t5}」）`);

    // 空态：把邀请清空后仍要给出可操作的提示，不是静悄悄什么都没有。
    // page.evaluate 的函数跑在浏览器里，Node 侧的常量必须显式传参，不能闭包引用。
    await page.locator('.perkform').getByRole('button', { name: '取消' }).click();
    const emptyTxt = await page.evaluate((perks) => {
      S.data.perks = perks;
      render();
      return document.querySelector('#perks-list').textContent;
    }, PERKS);
    check(emptyTxt.includes('还没登记邀请链接'), `[${width}px] 邀请空态没提示文案`);

  }

  assert.deepEqual(fails, []);
  console.log('perk layout OK（720 / 860 / 940 / 1080 / 1320：长链接换行、复制、邀请粘贴、保存失败保留草稿、编辑与空态）');
}

(async () => {
  // 2026-12-10 改：原来 Windows 下强制走 connectOverCDP 连一个已经开着的 Chrome，
  // 就是为了不新建 Chromium 配置（新建会留 4625、满 10 条锁账户，见
  // ~/.agents/rules/windows-chromium-account-lockout.md）。
  // 这个用例只量 DOM 尺寸，Firefox 直接能做，不用再借 Chromium 的 CDP 通道。
  const browser = await firefox.launch({ headless: true });
  try {
    await verify(browser);
  } finally {
    await browser.close();
  }
})().catch(error => { console.error(error); process.exitCode = 1; });
