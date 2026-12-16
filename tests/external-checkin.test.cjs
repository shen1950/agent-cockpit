const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const http = require('node:http');
// 2026-12-09 改：原来用 chromium.launch({channel:'chrome'})，每次跑都是新建 Chrome 进程，
// 踩本机「Chromium 新配置会触发 Windows 空密码登录、累计 10 次锁账户」那条硬规则
// （见 ~/.agents/rules/windows-chromium-account-lockout.md）。
// 这个用例只验 DOM，不需要 Chromium，换 Firefox 跑。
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
  const browser = await firefox.launch({headless:true});
  try {
    const page = await browser.newPage({viewport:{width:1440,height:1000}});
    // 新手引导的 .tourmask 和额度到期弹窗都会盖住整页、吃掉点击：
    // 这个用例验补记，不验引导和到期提醒，先把两者关掉
    await page.addInitScript(() => {
      if (location.hostname !== '127.0.0.1') return;
      localStorage.setItem('cockpit-toured', '1');
      const d = new Date();
      const pad = n => String(n).padStart(2, '0');
      localStorage.setItem('ac.expiringWarnedOn', [d.getFullYear(),pad(d.getMonth()+1),pad(d.getDate())].join('-'));
    });
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    await page.waitForFunction(() => typeof S !== 'undefined' && S.data);
    await page.evaluate(() => {
      clearInterval(pollTimer);
      window.__calls = [];
      // app.js 顶上是 `let invoke`（不是 window 属性），普通赋值才覆盖得到
      invoke = (cmd, args) => {
        const act = args && args.payload && args.payload.action;
        window.__calls.push({ cmd, action: act, payload: args && args.payload });
        if (act === 'checkin_external')
          return Promise.resolve({ ok: true, message: '已补记 2026-11-04 的外部签到' });
        // checkin_view 等一路挂住：render() 会用 state 报文同步覆盖 S.checkin，
        // 挂住才不会在断言中途把 mock 数据画回来（workbuddy-accounts 同款做法）
        return new Promise(() => {});
      };
      // askConfirm 是 const：确认动作直接点弹窗的「确定」按钮
      window.toast = () => {};
      S.view = 'checkin'; render();
      const common = {product:'workbuddy-intl',app:'workbuddy-intl',today:'2026-11-04',
        supported:true,auto:true,activity_on:true,reward:30,
        signed_today:true,claimable:false,words:{done:'今天已签',done_act:'今天已领完'}};
      const qoder = {product:'qoder-cn',app:'qoder-cn',today:'2026-11-04',
        supported:true,auto:true,activity_on:true,reward:15,
        signed_today:false,claimable:true,words:{go:'今天可领',act:'立刻签到'}};
      const logRows = [];
      for (let i = 0; i < 40; i++)
        logRows.push({at:'2026-11-04',store:'qoder-cn',account:'',claimed:true,credit:15,message:'CLAIMED'});
      // 台账里没有这家的包：累计列退回驾驶舱日志累加（40 × 15 = 600）
      for (let i = 0; i < 40; i++)
        logRows.push({at:'2026-11-04',store:'astudio',account:'',claimed:true,credit:15,message:'领取成功'});
      S.checkin = {ok:true,fetched_at:Math.floor(Date.now()/1000),items:[
        {...common,scope:'product',name:'WorkBuddy AI'},
        {...common,scope:'account',parent:'workbuddy-intl',name:'Gerald Fabinhu',account:'Gerald Fabinhu'},
        // 积分包台账给了累计的：主数字用它，不再看日志
        {...qoder,scope:'product',name:'Qoder CN',
          earned:{signin:1200,signin_packs:12,all:1500,packs:15,from:'2026-11-01'}},
        {...qoder,product:'astudio',app:'astudio',scope:'product',name:'AStudio'}],
        state:{pending:{},log:logRows}};
      // 这几条日志固定写在 2026-11-04；默认只看“今天”会让它们随时间推移被筛掉，
      // 这组用例验的是补记/重绘/滚动，不是日期筛选，所以显式看全部。
      S.ciLogRange = 'all';
      renderCheckin();
    });
    // ① 有账号子行的产品，补记只在账号行上；无子行的产品行也有
    //    2026-12-10：补记 / 隐藏 从操作列挪进行尾「⋯」菜单（它们不常用，
    //    竖着堆在主按钮下面会把每行撑成三行高），所以这里改成验那颗点点和菜单项
    const actCells = page.locator('#checkin-body .ci-act');
    assert.equal(await actCells.count(), 4);
    assert.equal(await actCells.nth(0).locator('.ci-more').count(), 0, '产品行有子行时没有可做的低频动作');
    assert.equal(await actCells.nth(1).locator('.ci-more').count(), 1, '账号行有「⋯」');
    assert.equal(await actCells.nth(2).locator('.ci-more').count(), 1, '无子行的产品行有「⋯」');
    // 累计列：① 积分包台账给了数就用它（1200）；② 台账没这家的退回驾驶舱日志（600，带虚线下划线标记）
    const nums = await page.locator('#checkin-body .citab > .ci-num').allTextContents();
    assert.ok(nums.includes('1200'), `台账口径要显示 1200，实际 ${JSON.stringify(nums)}`);
    const earned = page.locator('#checkin-body .citab > .ci-earned-local');
    assert.equal(await earned.count(), 1, '只有 AStudio 走日志台账');
    assert.equal((await earned.textContent()).trim(), '600', '日志台账把带金额的领取加起来');
    // ② 账号行的「⋯」里是补记 + 隐藏；点补记 → checkin_external 带上 store + account
    await actCells.nth(1).locator('.ci-more').click();
    assert.deepEqual(await page.locator('#ctx button').allTextContents(), ['补记外部签到', '隐藏此账号'],
      '账号行给补记和隐藏');
    await page.locator('#ctx button', { hasText: '补记外部签到' }).click();
    await page.locator('#ask-ok').click();
    await page.waitForTimeout(150);
    const sent = await page.evaluate(() =>
      window.__calls.filter(c => c.action === 'checkin_external').map(c => c.payload));
    assert.equal(sent.length, 1);
    assert.equal(sent[0].store, 'workbuddy-intl');
    assert.equal(sent[0].account, 'Gerald Fabinhu');
    // 无子行的产品行只给补记
    await actCells.nth(2).locator('.ci-more').click();
    assert.deepEqual(await page.locator('#ctx button').allTextContents(), ['补记外部签到']);
    // 别用 Esc 关菜单：全局 Esc 在浮层都关掉之后会把视图切回 agents，后面的滚动断言就没页可测了
    await page.evaluate(() => hideCtx());
    // ③ 同一份数据重复 renderCheckin 不重建：滚动位置、DOM 身份都原样
    await page.evaluate(() => {
      const list = document.querySelector('.cilogrows');
      list.scrollTop = 500;
      list.__marker = 'kept';
      renderCheckin();
    });
    const s1 = await page.evaluate(() => {
      const l = document.querySelector('.cilogrows');
      return { marker: l.__marker || '', top: l.scrollTop };
    });
    assert.equal(s1.marker, 'kept', '数据没变就不该整页重建');
    assert.ok(Math.abs(s1.top - 500) <= 1, '未重建时滚动位置不动');
    // ④ 数据变了要重建，且滚动位置带到新列表上
    await page.evaluate(() => {
      S.checkin.state.log.unshift({at:'2026-11-04',store:'qoder-cn',account:'',
        source:'external',message:'官方客户端已签到（驾驶舱读状态时检测到，非驾驶舱领取）'});
      renderCheckin();
    });
    const s2 = await page.evaluate(() => {
      const l = document.querySelector('.cilogrows');
      return { marker: l.__marker || '', top: l.scrollTop };
    });
    assert.notEqual(s2.marker, 'kept', '数据变了要重建');
    assert.ok(s2.top > 0, '重建后日志滚动位置保留');
    // ⑤ 外部签到的行有独立的颜色档和说明文案；旧的「（驾驶舱读状态时检测到，非驾驶舱领取）」要剥掉
    const extRow = page.locator('#checkin-body .cilogrows .cl-r.ext').first();
    const extText = await extRow.textContent();
    assert.match(extText, /官方客户端已签到/);
    assert.doesNotMatch(extText, /非驾驶舱领取|驾驶舱读状态时检测到/);
    // ⑥ 每条日志都写清本次获得多少 + 单位：豆包=额度、玻尔=光子，外部/自动都算
    const extra = await page.evaluate(() => {
      S.checkin.state.log.unshift(
        {at:'2026-11-04',store:'doubao',account:'古零',source:'external',credit:200,unit:'额度',
         message:'官方客户端已签到（驾驶舱读状态时检测到，非驾驶舱领取）'},
        {at:'2026-11-04',store:'bohrium',account:'',source:'external',credit:10,unit:'光子',
         message:'官方客户端已签到（驾驶舱读状态时检测到，非驾驶舱领取）'},
        {at:'2026-11-04',store:'qoder-cn',account:'',source:'auto',claimed:true,credit:15,
         message:'OK'});
      renderCheckin();
      return [...document.querySelectorAll('.cilogrows .cl-r')].map(n => n.textContent);
    });
    assert.ok(extra.some(t => /本次获得 200 额度/.test(t)), `豆包外部签到要写额度：${JSON.stringify(extra.slice(0,4))}`);
    assert.ok(extra.some(t => /本次获得 10 光子/.test(t)), `玻尔要写光子：${JSON.stringify(extra.slice(0,4))}`);
    assert.ok(extra.some(t => /领到 15 积分/.test(t)), `自动领的要带单位：${JSON.stringify(extra.slice(0,4))}`);
    assert.ok(!extra.some(t => /非驾驶舱领取|驾驶舱读状态时检测到/.test(t)), '旧旁注不能出现在结果列');
    // ⑦ 同一天的日志按 at_time 倒序排（不能只按日期）
    const order = await page.evaluate(() => {
      S.checkin.state.log.push(
        {at:'2026-11-05',at_time:'01:03:05',store:'qoder-cn',account:'',source:'auto',claimed:true,credit:1,message:'A'},
        {at:'2026-11-05',at_time:'00:35:28',store:'qoder-cn',account:'',source:'auto',claimed:true,credit:1,message:'B'},
        {at:'2026-11-05',at_time:'00:52:46',store:'qoder-cn',account:'',source:'auto',claimed:true,credit:1,message:'C'});
      renderCheckin();
      return [...document.querySelectorAll('.cilogrows .cl-t')].slice(0, 3).map(n => n.textContent);
    });
    assert.deepEqual(order, ['2026-11-05 01:03:05', '2026-11-05 00:52:46', '2026-11-05 00:35:28']);
    console.log('external checkin: button gating, payload, scroll kept across re-render, ext tone — all pass');
  } finally { await browser.close(); server.close(); }
})().catch(e=>{console.error(e);server.close();process.exitCode=1;});
