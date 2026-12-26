// Run once via agsync. One guarded browser, no external requests or real accounts.
const {openBrowser}=require('D:/AIHome/.agents/browser-lockout-guard/safe-pw.cjs');
const path = require('node:path');
const fs = require('node:fs');
const assert = require('node:assert/strict');
const ui = path.resolve(__dirname, '../ui');
const evidence = path.resolve(__dirname, '../.agent-sync/raccoon-ledger-ui');
async function run() {
  fs.mkdirSync(evidence, {recursive:true});
  const browser=await openBrowser();
  try {
    for (const [width,height,theme] of [[940,620,'dark'],[1320,860,'light']]) {
      const context = await browser.newContext({viewport:{width,height},serviceWorkers:'block'});
      const page = await context.newPage();
      const errors = [];
      page.on('pageerror',e=>errors.push(String(e)));
      page.on('console',e=>{if(e.type()==='error') errors.push(e.text());});
      await page.route('**/*',route=>{
        const url = new URL(route.request().url());
        const file = path.resolve(ui, '.' + url.pathname);
        if(url.origin !== 'http://127.0.0.1:8899' || !file.startsWith(ui+path.sep) || !fs.existsSync(file))
          return route.fulfill({status:204});
        return route.fulfill({path:file});
      });
      await page.addInitScript(()=>localStorage.setItem('cockpit-toured','1'));
      await page.goto('http://127.0.0.1:8899/index.html');
      await page.waitForFunction(()=>typeof S!=='undefined' && S.data?.instances?.length);
      const search = await page.evaluate(theme=>{
        clearInterval(pollTimer);
        document.documentElement.dataset.theme=theme;
        const app={id:'raccoon',name:'商汤小浣熊',kind:'electron',local_quota:true};
        const inst={app:app.id,name:'离线测试账号',identity:{state:'init',label:'测试'},kind:app.kind,
          quota:{left:398,total:398,credits:[],groups:[],source:'partial',live_error:'缺少 98 分到账'}};
        const mock={ok:true,rev:2,snapshot:'sample',at:'2026-12-26 14:00:00',
          balances:{每日积分:398,月度积分:0,活动奖励:0,充值积分:0},
          warnings:['缺少 98 分到账'],history:[],
          packs:[{pid:'first',origin:'签到',group:'每日积分',label:'每日积分领取',total:300,left:300,
            granted_on:'2026-12-26 00:00:00',expires_on:'2027-01-01 23:59:59'}]};
        const prior = invoke;
        invoke = async (cmd,args) => {
          if(args?.payload?.action!=='raccoon_audit') return prior(cmd,args);
          if(args.payload.edits){
            window.savedAudit=args.payload;
            return {ok:true};
          }
          return structuredClone(mock);
        };
        const fixture=card(inst,app);
        fixture.id='offline-card';
        fixture.style.cssText='position:fixed;inset:25px auto auto 25px;z-index:20000;width:460px;background:var(--bg-raised)';
        document.body.append(fixture);
        return settingsSearchItems().some(x=>x.label==='小浣熊积分同步');
      },theme);
      assert(search);
      await page.locator('#offline-card').getByText('积分对账',{exact:true}).click();
      const dialog=page.locator('#raccoon-audit');
      const save=dialog.getByText('确认并保存',{exact:true});
      await dialog.getByText('补录到账',{exact:true}).first().waitFor();
      assert(await save.isDisabled());
      await dialog.getByText('补录到账',{exact:true}).first().click();
      await dialog.getByLabel('名称',{exact:true}).fill('补录积分');
      await dialog.getByLabel('发放额',{exact:true}).fill('98');
      await dialog.getByLabel('到期时间',{exact:true}).last().fill('2026-12-31T23:59');
      await dialog.getByLabel('剩余积分',{exact:true}).last().fill('98');
      assert(await save.isEnabled());
      assert(await dialog.evaluate(d=>d.scrollWidth<=d.clientWidth+1 && d.getBoundingClientRect().bottom<=innerHeight));
      await page.screenshot({path:path.join(evidence,theme+'.png')});
      await save.click();
      await dialog.waitFor({state:'detached'});
      const saved = await page.evaluate(()=>window.savedAudit);
      assert.equal(saved.edits.length,1);
      assert.equal(saved.edits[0].left,98);
      assert.equal(saved.snapshot,'sample');
      assert.deepEqual(errors,[]);
      console.log(theme,width,height,'card, search, gap guard, manual receipt, close OK');
      await context.close();
    }
  } finally { await browser.close(); }
}
run().catch(e=>{console.error(e);process.exitCode=1;});
