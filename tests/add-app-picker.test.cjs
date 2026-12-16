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
    const type = {'.html':'text/html','.js':'text/javascript','.css':'text/css','.svg':'image/svg+xml'}[path.extname(p)];
    res.setHeader('Content-Type', type || 'application/octet-stream'); res.end(data);
  });
});
(async () => {
  await new Promise(r => server.listen(0, '127.0.0.1', r));
  const browser = await firefox.launch({ headless: true });
  try {
    const page = await browser.newPage({viewport:{width:1440,height:1000}});
    // 引导遮罩和到期提醒弹窗会盖住整页：force:true 只跳过可见性检查，点击落点仍会被它们吃掉
    await page.addInitScript(() => {
      localStorage.setItem('cockpit-toured', '1');
      const d = new Date(), p = n => String(n).padStart(2, '0');
      localStorage.setItem('ac.expiringWarnedOn', [d.getFullYear(), p(d.getMonth() + 1), p(d.getDate())].join('-'));
    });
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    await page.waitForFunction(() => typeof S !== 'undefined' && S.data);
    await page.locator('#btn-add-app').click({force:true});
    assert.equal(await page.locator('#amodal').isVisible(), true, '添加程序弹窗应打开');
    await page.locator('#am-pick').click();
    await page.waitForFunction(() => document.querySelector('#am-exe').value.length > 0);
    assert.equal(await page.locator('#am-exe').inputValue(), 'C:\\Apps\\Demo\\Demo.exe');
    assert.equal(await page.locator('#am-name').inputValue(), 'Demo');
    console.log('add-app picker: 选择按钮回填路径并自动带出显示名 — pass');
  } finally { await browser.close(); server.close(); }
})().catch(e=>{console.error(e);server.close();process.exitCode=1;});
