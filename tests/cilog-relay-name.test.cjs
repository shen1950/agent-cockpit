const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const vm=require('node:vm');
const source=fs.readFileSync(path.join(__dirname,'../ui/app.js'),'utf8');

/* 领取日志「Agent · 账号」那一列：中转站行显示中文名，不是 `relay:p-xxx`。
   2026-12-20 老师圈出来的正是这三行——
     relay:p-relay-apifuli / relay:p-relay-xingchi / relay:p-relay-omniai
   后端给中转站行的 store 是 `relay:<套餐 id>`（checkin::relay_store 定的），
   直接显示就是一串英文 id。套餐台账里存着人起的中文名，要拿它换掉。
   这个文件钉住：换得对、找不到时退回 id（不显示空白）、厂商行不受影响。 */
function fixture(plans){
  const context={
    S:{data:plans===undefined?{}:{plans:{plans}}},
    // CI_NAMES 是厂商那几家的静态表，测试里给一份等价的最小版
    CI_NAMES:{doubao:'豆包',astudio:'AStudio'},
  };
  vm.createContext(context);
  // ciRelayName / ciLogWho 都是纯函数，抽出来跑
  for(const name of ['ciRelayName','ciLogWho']){
    const m=source.match(new RegExp(`function ${name}\\([^)]*\\) \\{[\\s\\S]*?\\n\\}`));
    assert.ok(m,`没找到 ${name}`);
    vm.runInContext(m[0],context);
  }
  return context;
}

const PLANS=[
  {id:'p-relay-apifuli',product:'AI福利站'},
  {id:'p-relay-xingchi',product:'星驰API公益站'},
  {id:'p-relay-omniai',product:'OmniAi'},
];

test('中转站日志行显示套餐里的中文名',()=>{
  const c=fixture(PLANS);
  assert.equal(c.ciLogWho({store:'relay:p-relay-apifuli'}),'AI福利站');
  assert.equal(c.ciLogWho({store:'relay:p-relay-xingchi'}),'星驰API公益站');
  assert.equal(c.ciLogWho({store:'relay:p-relay-omniai'}),'OmniAi');
});

test('带账号时仍拼「名字 · 账号」',()=>{
  const c=fixture(PLANS);
  assert.equal(c.ciLogWho({store:'relay:p-relay-xingchi',account:'k1'}),'星驰API公益站 · k1');
});

test('台账还没加载/套餐已删时退回 store 名，不显示空白',()=>{
  const c=fixture([]);            // 台账空
  assert.equal(c.ciLogWho({store:'relay:p-relay-gone'}),'relay:p-relay-gone');
  const noData=fixture(undefined); // S.data 里根本没有 plans
  assert.equal(noData.ciLogWho({store:'relay:p-relay-xingchi'}),'relay:p-relay-xingchi');
});

test('厂商那几家不受影响，仍走 CI_NAMES',()=>{
  const c=fixture(PLANS);
  assert.equal(c.ciLogWho({store:'doubao'}),'豆包');
  assert.equal(c.ciLogWho({store:'astudio',account:'鸭神'}),'AStudio · 鸭神');
});

test('非 relay 的未知 store 原样显示，不会被误当套餐 id',()=>{
  const c=fixture(PLANS);
  assert.equal(c.ciLogWho({store:'some-vendor'}),'some-vendor');
  assert.equal(c.ciRelayName('some-vendor'),'','非 relay: 前缀不该去台账里查');
});
