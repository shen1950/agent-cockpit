const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const source = fs.readFileSync(path.join(__dirname,'../ui/app.js'),'utf8');
const code = source.slice(source.indexOf('const qoderLogins ='),source.indexOf('async function webLogin('));
function deferred() {
  let resolve;
  const promise=new Promise(done=>{resolve=done;});
  return {promise,resolve};
}
function fixture(handler) {
  const calls=[], refreshed=[];
  const context={ S:{wizard:null}, toast(){}, load:async()=>{}, renderWizard(){},
    refreshQuota:async (app,name)=>refreshed.push(name),safeCardName:x=>x,
    setTimeout:fn=>setImmediate(fn),
    invoke:async (_, {payload})=>{ calls.push(payload); return handler(payload); } };
  vm.createContext(context); vm.runInContext(code,context);
  return {context,calls,refreshed};
}
test('two concurrent card authorizations finish only for their original cards', async()=>{
  const f=fixture(async p=>{
    if(p.action==='qoder_auth_start') return {ok:true,request:p.name};
    if(p.action==='qoder_auth_poll') return {ok:true,user_id:p.request,account:p.request};
    if(p.action==='qoder_auth_finish') assert.equal(p.name,p.request);
    return {ok:true};
  });
  await Promise.all(['A','B'].map(name=>f.context.qoderLogin('qoder-cn',name)));
  assert.deepEqual(f.calls.filter(p=>p.action==='qoder_auth_finish').map(p=>p.name).sort(), ['A','B']);
  assert.deepEqual(f.refreshed,[]);
});
test('cancel while polling discards a late success without saving or refreshing', async()=>{
  const started=deferred(), done=deferred();
  const f=fixture(async p=>{
    if(p.action==='qoder_auth_start') return {ok:true,request:'one'};
    if(p.action==='qoder_auth_poll'){ started.resolve(); return done.promise; }
    return {ok:true};
  });
  const login=f.context.qoderLogin('qoder-cn','A');
  await started.promise; await f.context.cancelQoderLogin('qoder-cn','A');
  done.resolve({ok:true,user_id:'A'}); await login;
  assert.equal(f.calls.some(p=>p.action==='qoder_auth_finish'),false);
  assert.deepEqual(f.refreshed,[]);
});
test('a closed wizard cannot deliver identity to its replacement', async()=>{
  const started=deferred(), done=deferred();
  const f=fixture(async p=>{
    if(p.action==='qoder_auth_start') return {ok:true,request:'draft'};
    if(p.action==='qoder_auth_poll'){ started.resolve(); return done.promise; }
    return {ok:true};
  });
  const old={qoderDraft:'old'}, next={qoderDraft:'new'};
  f.context.S.wizard=old;
  const login=f.context.qoderLogin('qoder','',old);
  await started.promise; f.context.S.wizard=next; done.resolve({ok:true,user_id:'A',account:'A'});
  await login;
  assert.equal(old.login,null); assert.equal(next.login,undefined);
  assert.ok(f.calls.some(p=>p.action==='qoder_auth_cancel'));
});
test('identity mismatch from backend never reaches finish', async()=>{
  const f=fixture(async p=>p.action==='qoder_auth_start'?{ok:true,request:'req'}:
    p.action==='qoder_auth_poll'?{ok:false,msg:'wrong account'}:{ok:true});
  await f.context.qoderLogin('qoder-cn','A');
  assert.ok(!f.calls.some(p=>p.action==='qoder_auth_finish'));
  assert.deepEqual(f.refreshed,[]);
});

// refreshQuota 现在是「单飞包装 + refreshQuotaOnce」两段（2026-12-06），
// 切片要带上两段，否则 askConfirm 根本不在这个上下文里。
const refreshStart = Math.min(
  ...['function refreshQuota(', 'async function refreshQuota(']
    .map((needle) => source.indexOf(needle))
    .filter((index) => index >= 0));
const refreshSource = source.slice(refreshStart, source.indexOf('const qoderLogins ='));
for (const app of ['qoder', 'qoder-cn']) {
  test(app + ' legacy card opens its own website session only on confirmation', async () => {
    for (const consent of [false, true]) {
      const calls = [];
      const context = {
        isQoderAccount: id => id === app,
        toast() {},
        // 单飞表是 refreshQuota 的一部分，切片里要带上
        quotaRefreshes: new Map(),
        invoke: async (_, {payload}) => {
          calls.push(payload.action);
          return {ok: false, need_login: true};
        },
        askConfirm: async (message, options) => {
          assert.match(message, /专用官网窗口/);
          assert.equal(options.okText, '打开官网登录窗口');
          return consent;
        },
        qoderLogin: async (id, name) => calls.push([id, name])
      };
      vm.runInNewContext(refreshSource, context);
      await context.refreshQuota(app, '旧卡');
      assert.deepEqual(calls, consent ? ['quota_refresh', [app, '旧卡']] : ['quota_refresh']);
    }
  });
}

const quotaRust = fs.readFileSync(path.join(__dirname, '../src-tauri/src/webquota.rs'), 'utf8');
const pageRead = quotaRust.match(/const QODER_PAGE_READ: &str = r#"([\s\S]+?)"#;/)[1];
test('only the official page reads packs using its own session', async () => {
  const origin = 'https://qoder.cn';
  const calls = [];
  const usage = {user_id:'a',resource_package_quota:{quota_detail:[
    {id:'one',remaining_value:10,expires_at:100},{id:'two',remaining_value:5,expires_at:200}]}};
  const context = {location:{origin,pathname:'/account/usage'}, document:{readyState:'complete'},
    window:{}, setTimeout(){}, AbortSignal,
    fetch: async (path, options) => {
      calls.push(path);
      assert.equal(options.credentials, 'same-origin');
      assert.equal(options.redirect, 'error');
      assert.ok(path.startsWith('/api/'));
      return {ok:true,json: async () => path.endsWith('/big_model_credits') ? usage : {}};
    }};
  const read = vm.runInNewContext(pageRead,context);
  assert.equal(read([origin], 'k').pending, true);
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(read([origin], 'k').usage, usage);
  assert.equal(calls.length,5);
  context.location.origin='https://example.org';
  assert.equal(read([origin], 'k').need_login,true);
  assert.equal(calls.length,5);
});

test('double click and wrong-account recovery reuse the same login request', async () => {
  let polls = 0;
  const f = fixture(async p => {
    if (p.action === 'qoder_auth_start') return {ok:true,request:'same'};
    if (p.action === 'qoder_auth_poll' && ++polls === 1) return {ok:true,pending:true,msg:'请选择 A'};
    if (p.action === 'qoder_auth_poll') return {ok:true,user_id:'A',account:'A'};
    return {ok:true};
  });
  await Promise.all([f.context.qoderLogin('qoder-cn','A'), f.context.qoderLogin('qoder-cn','A')]);
  assert.equal(f.calls.filter(p => p.action === 'qoder_auth_start').length, 1);
  assert.equal(polls, 2);
  assert.equal(f.calls.filter(p => p.action === 'qoder_auth_finish' && p.request === 'same').length, 1);
});
