const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const vm=require('node:vm');

const root=path.join(__dirname,'..');
const extSource=fs.readFileSync(path.join(root,'ui/extensions.js'),'utf8');
const indexHtml=fs.readFileSync(path.join(root,'ui/index.html'),'utf8');
const mockSource=fs.readFileSync(path.join(root,'ui/mock.js'),'utf8');
const rustSource=fs.readFileSync(path.join(root,'src-tauri/src/extensions.rs'),'utf8');

function loadExt(){
  const context={console};
  vm.createContext(context);
  vm.runInContext(extSource,context,{filename:'extensions.js'});
  return context;
}

test('扩展页每页默认只露 3 行',()=>{
  const ctx=loadExt();
  assert.equal(vm.runInContext('EXT_ROW_LIMIT',ctx),3);
});

test('公共页表格容器是 div，不是 tbody（防再次塌表）',()=>{
  assert.match(indexHtml,/<div id="ext-body"><\/div>/);
  assert.doesNotMatch(indexHtml,/<tbody[^>]*id="ext-body"/);
  assert.match(indexHtml,/<div id="view-ext" class="view" hidden>/);
});

test('宿主归属以后端 hostKinds 为准，前端兜底与 Rust 一致',()=>{
  const ctx=loadExt();
  vm.runInContext('EXT.hostKinds = {"claude":"claude","foo":"bar"}',ctx);
  assert.equal(vm.runInContext('extHostKind("claude")',ctx),'claude');
  assert.equal(vm.runInContext('extHostKind("foo")',ctx),'bar');

  const body=rustSource.match(/fn host_kind\(app_id: &str\) -> Option<&'static str> \{([\s\S]*?)\n\}/);
  assert.ok(body,'Rust host_kind 要能找到');
  const rustMap={};
  for(const line of body[1].split('\n')){
    const m=line.match(/((?:"[a-z-]+"\s*\|\s*)*"[a-z-]+")\s*=>\s*Some\("([a-z]+)"\)/);
    if(!m) continue;
    for(const id of [...m[1].matchAll(/"([a-z-]+)"/g)].map((x)=>x[1])) rustMap[id]=m[2];
  }
  const jsFn=extSource.match(/function extHostKind\(appId\) \{([\s\S]*?)\n\}/);
  assert.ok(jsFn,'JS extHostKind 要能找到');
  const jsMap={};
  for(const m of jsFn[1].matchAll(/'([a-z-]+)':\s*'([a-z]+)'/g)) jsMap[m[1]]=m[2];
  assert.deepEqual(jsMap,rustMap,'两份宿主映射不能漂移');
});

test('公共扩展按关键字过滤名称/描述/来源/路径/版本',()=>{
  const ctx=loadExt();
  vm.runInContext(`EXT.items = [
    {common:true,id:'a',name:'agent-sync',detail:'协同',source:'共享',path:'D:/x/agent-sync',version:'1.0'},
    {common:true,id:'b',name:'other',detail:'别的',source:'共享',path:'D:/x/other',version:'2.0'},
    {common:false,id:'c',name:'agent-sync',detail:'',source:'',path:'',version:''},
  ]; EXT.q = 'agent';`,ctx);
  const ids=vm.runInContext('extCommonItems().map(i=>i.id)',ctx);
  assert.deepEqual([...ids],['a']);
});

test('打开扩展走后端按 ID 定位，不再由前端传任意路径',()=>{
  assert.ok(extSource.includes("action: 'reveal'"));
  assert.ok(!extSource.includes("reveal_dir"));
  assert.match(mockSource,/hostKinds:/);
  assert.match(mockSource,/warnings: \[\]/);
});

test('更新按钮置灰而不是点了必报错',()=>{
  assert.match(extSource,/up\.disabled = true/);
  assert.match(extSource,/检查并安装新版本（开发中/);
});
