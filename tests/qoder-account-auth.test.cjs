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
test('two concurrent card authorizations refresh only their original cards', async()=>{
  const f=fixture(async p=>{
    if(p.action==='qoder_auth_start') return {ok:true,request:p.name};
    if(p.action==='qoder_auth_poll') return {ok:true,user_id:p.request,account:p.request};
    if(p.action==='qoder_auth_finish') assert.equal(p.name,p.request);
    return {ok:true};
  });
  await Promise.all(['A','B'].map(name=>f.context.qoderLogin('qoder-cn',name)));
  assert.deepEqual(f.refreshed.sort(),['A','B']);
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
