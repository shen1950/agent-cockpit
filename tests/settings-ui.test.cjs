/* Actual browser fonts and menu alignment. Uses only the local preview bridge. */
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const http = require('node:http');
const { firefox } = require('playwright');
const root = path.resolve(__dirname, '../ui');
const artifacts = path.resolve(__dirname, '../.agent-sync/settings-evidence');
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

(async () => {
 await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
 fs.mkdirSync(artifacts, {recursive:true});
 let browser;
 try {
  browser = await firefox.launch({ headless: true });
  const page = await browser.newPage();
  const errors=[]; page.on('pageerror',e=>errors.push(e.message));
  await page.addInitScript(() => {
      localStorage.setItem('cockpit-toured', '1');
      const d = new Date(), p = n => String(n).padStart(2, '0');
      localStorage.setItem('ac.expiringWarnedOn', [d.getFullYear(), p(d.getMonth() + 1), p(d.getDate())].join('-'));
    });
  await page.goto(`http://127.0.0.1:${server.address().port}/`);
  await page.waitForFunction(()=>typeof S!=='undefined' && S.data && !S.busy);
  await page.evaluate(()=>{clearInterval(pollTimer); S.storage={root:'C:/Example/AgentCockpit',drive:'C',free_gb:100,sys_drive:'C',sys_free_gb:100,inbound:[]}; S.vault={supported:true,count:0}; S.view='settings'; setSection='about';render();});
  assert.equal(await page.locator('#set-nav button[aria-current="true"]').getAttribute('data-sec'),'about');
  assert(await page.locator('.about-hero img').evaluate(img=>img.complete && img.naturalWidth>0));
  assert.equal(await page.locator('.about-repo').getAttribute('href'),'https://github.com/shen1950/agent-cockpit');
  for (const theme of ['light','dark']) {
   for (const [width,height,scale] of [[1440,1000,100],[960,850,130]]) {
    await page.setViewportSize({width,height});
    await page.evaluate(({theme,scale})=>{S.data.settings.appearance.theme=theme;S.data.settings.appearance.font_scale=scale;applyAppearance(S.data.settings.appearance);},{theme,scale});
    for (const section of ['profile','general','appearance','quota','ai','storage','security','sessions','task_card','companion','usage','collab','keys','plans','proxy','checkin','remote','ext','advanced','logs','help','about']) {
     await page.locator(`#set-nav button[data-sec="${section}"]`).click();
     await page.waitForTimeout(80);
     assert.equal(await page.locator('#set-nav button[aria-current="true"]').getAttribute('data-sec'),section);
     const overflow = await page.locator('#set-body').evaluate(e=>e.scrollWidth-e.clientWidth);
     if(overflow>2) console.log(await page.locator('#set-body').evaluate(e=>[...e.querySelectorAll('*')].filter(n=>n.getBoundingClientRect().right>e.getBoundingClientRect().right).map(n=>n.outerHTML.slice(0,220))));
     assert(overflow<=2,`${theme} ${width} ${scale} ${section}: overflow ${overflow}`);
    }
    await page.screenshot({path:path.join(artifacts,`about-${theme}-${width}.png`)});
   }
  }
  await page.locator('#set-nav button[data-sec="help"]').click();
  await page.locator('.help-search').fill('换号');
  assert(await page.locator('.help-questions details').count()>0);
  await page.locator('.help-search').fill('no-matching-question');
  assert.equal(await page.locator('.help-questions details').count(),0);
  await page.locator('.help-search').fill('');
  await page.locator('.help-questions summary').first().click();
  const expanded = await page.locator('.help-questions details').first().evaluate(e=>e.open);
  await page.evaluate(()=>render());
  assert.equal(await page.locator('.help-questions details').first().evaluate(e=>e.open),expanded);
  // 侧栏「更多」里的 11 个入口在设置菜单里也要逐项列出：每节都有介绍、打开按钮和侧导菜单位置
  const featureIds = ['sessions','task_card','companion','usage','collab','keys','plans','proxy','checkin','remote','ext'];
  assert.equal(await page.locator('#set-nav button[data-sec]').count(), 23);
  assert(await page.locator('#set-nav .settings-group', { hasText: '更多功能' }).count() === 1);
  for (const id of featureIds) {
    await page.locator(`#set-nav button[data-sec="${id}"]`).click();
    assert.equal(await page.locator('#set-nav button[aria-current="true"]').getAttribute('data-sec'), id);
    assert(await page.locator('#set-body .panel .settings-copy').count() >= 1, `${id}: 缺少介绍`);
    assert(await page.locator('#set-body .panel button', { hasText: '调整侧导菜单' }).count() === 1, `${id}: 缺少侧导菜单位置入口`);
  }
  // 桌面助手的开关已经挪进「更多功能 → 桌面助手」，外观里不再重复一份
  await page.setViewportSize({ width: 1440, height: 1000 });
  await page.evaluate(() => { S.data.settings.appearance.font_scale = 100; applyAppearance(S.data.settings.appearance); });
  await page.locator('#set-nav button[data-sec="companion"]').click();
  const companionLabels = await page.locator('#set-body .setrow .lab').allTextContents();
  for (const label of ['悬浮球', '桌宠', '提醒卡片', '语音播报', '等待选择时唤起应用', '固定展开提醒卡片', '贴边提示条', '桌面助手颜色']) {
    assert(companionLabels.some((t) => t.replace('?', '').startsWith(label)), `桌面助手缺少设置项：${label}`);
  }
  assert.equal(await page.locator('#set-body button', { hasText: '打开桌面助手设置' }).count(), 0);
  await page.screenshot({ path: path.join(artifacts, 'companion-settings.png') });
  await page.locator('#set-nav button[data-sec="appearance"]').click();
  assert.equal(await page.locator('#set-body .panel h2', { hasText: '桌面助手' }).count(), 0, '外观里不应再有桌面助手设置');
  assert.equal(await page.locator('#set-desktop').count(), 0);
  await page.locator('#set-nav button[data-sec="checkin"]').click();
  await page.locator('#set-body .panel button', { hasText: '调整侧导菜单' }).click();
  await page.waitForTimeout(250);
  assert.equal(await page.evaluate(() => setSection), 'appearance');
  const navmenuShown = await page.locator('#set-navmenu').evaluate((el) => {
    const host = document.getElementById('set-body').getBoundingClientRect();
    const r = el.getBoundingClientRect();
    return r.top >= host.top - 4 && r.top <= host.bottom - 40;
  });
  assert(navmenuShown, '调整侧导菜单 没有定位到侧导菜单编辑器');
  await page.locator('#set-nav button[data-sec="usage"]').click();
  await page.locator('#set-body .panel button', { hasText: '打开用量统计' }).click();
  assert.equal(await page.evaluate(() => S.view), 'usage');
  assert.equal(await page.locator('#view-usage').isVisible(), true);
  await page.evaluate(() => { S.view = 'settings'; setSection = 'sessions'; render(); });
  assert.equal(await page.locator('#set-nav button[aria-current="true"]').getAttribute('data-sec'), 'sessions');
  // 左栏搜索栏：搜到具体设置项（标题 + 说明 + 路径标签），点击/回车跳转并定位高亮
  assert.equal(await page.locator('#set-nav > li').first().evaluate((el) => el.classList.contains('setnav-search')), true);
  assert.equal(await page.locator('.setnav-search-input').getAttribute('placeholder'), '搜索设置');
  await page.locator('.setnav-search-input').click();
  const searchFocus = await page.locator('.setnav-search-input').evaluate((el) => {
    const cs = getComputedStyle(el);
    return { outline: cs.outlineStyle, boxShadow: cs.boxShadow };
  });
  assert.equal(searchFocus.outline, 'none', '搜索框聚焦时内层 input 不应出现 outline 重影');
  assert.equal(searchFocus.boxShadow, 'none');
  await page.locator('.setnav-search-input').fill('助手');
  assert(await page.locator('.setnav-search-pop .ssp-item').count() >= 2);
  await page.screenshot({ path: path.join(artifacts, 'settings-search-items.png') });
  await page.locator('.setnav-search-input').fill('开机');
  assert.equal(await page.locator('.setnav-search-pop .ssp-item').count(), 1);
  assert.equal(await page.locator('.setnav-search-pop .ssp-item b').first().textContent(), '开机自动启动');
  assert.equal(await page.locator('.setnav-search-pop .ssp-tag').first().textContent(), '常规');
  await page.locator('.setnav-search-input').press('Enter');
  await page.waitForTimeout(300);
  assert.equal(await page.evaluate(() => setSection), 'general');
  assert.equal(await page.locator('.setnav-search-input').inputValue(), '');
  assert.equal(await page.locator('.setnav-search-pop').count(), 0);
  assert(await page.locator('#set-body .setrow.jump .lab', { hasText: '开机自动启动' }).count() === 1, '回车没有定位高亮到目标行');
  await page.locator('.setnav-search-input').fill('端口');
  assert(await page.locator('.setnav-search-pop .ssp-item').count() >= 1);
  assert((await page.locator('.setnav-search-pop .ssp-tag').allTextContents()).every((t) => t === '更多功能 / 模型反代'));
  await page.locator('.setnav-search-input').fill('主题');
  assert.equal(await page.locator('.setnav-search-pop .ssp-item b').first().textContent(), '主题');
  assert.equal(await page.locator('.setnav-search-pop .ssp-tag').first().textContent(), '外观');
  await page.locator('.setnav-search-pop .ssp-item').first().click();
  await page.waitForTimeout(300);
  assert.equal(await page.evaluate(() => setSection), 'appearance');
  assert(await page.locator('#set-body .setrow.jump .lab', { hasText: '主题' }).count() >= 1, '点击结果没有定位高亮到目标行');
  await page.locator('.setnav-search-input').fill('zzzz-no-such-setting');
  assert.equal(await page.locator('.setnav-search-pop .ssp-item').count(), 0);
  assert.equal(await page.locator('.setnav-search-pop .ssp-empty').isVisible(), true);
  await page.locator('.setnav-search-input').press('Escape');
  assert.equal(await page.locator('.setnav-search-input').inputValue(), '');
  assert.equal(await page.locator('.setnav-search-pop').count(), 0);
  assert.equal(await page.locator('#set-nav li[data-sec]').count(), 23);
  await page.locator('.setnav-search-input').fill('密码');
  assert(await page.locator('.setnav-search-pop .ssp-item').count() >= 2);
  await page.locator('.setnav-search-input').press('ArrowDown');
  const secondLabel = await page.locator('.setnav-search-pop .ssp-item').nth(1).locator('b').textContent();
  await page.locator('.setnav-search-input').press('Enter');
  await page.waitForTimeout(300);
  assert.equal(await page.evaluate(() => setSection), 'security');
  assert(await page.locator('#set-body .setrow.jump .lab', { hasText: secondLabel }).count() >= 1, `方向键 + 回车没有定位到第二条：${secondLabel}`);
  await page.locator('#set-nav button[data-sec="about"]').click();
  await page.evaluate(()=>{window.__TAURI_INTERNALS__={}; window.settingsCalls=[];invoke=async(c,args)=>{settingsCalls.push(args.payload);return {ok:true};};});
  await page.locator('.about-repo').click();
  assert.deepEqual(await page.evaluate(()=>settingsCalls[0]),{action:'open_project_link',path:''});
  assert.deepEqual(errors,[]);
  console.log('PASS: all 11 sections, light/dark, 100/130% scale, navigation, FAQ search/state, native link dispatch; screenshots in .agent-sync/settings-evidence');
 } finally { if(browser) await browser.close();server.close(); }
})().catch(e=>{console.error(e);process.exitCode=1;});
