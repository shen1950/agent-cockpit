const {test} = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const html = fs.readFileSync(path.resolve(__dirname,'../src-tauri/scripts/task-card/index.html'),'utf8');
const src = html.split('<script>')[1].split('</script>')[0];
function setup(request) {
  const fields = {};
  const button = {dataset:{jump:'trae-cn|1'}};
  const document = {
    querySelector:id=>fields[id] ||= {classList:{add(){},remove(){}},value:''},
    querySelectorAll:()=>[button]
  };
  const ctx = vm.createContext({document, AbortSignal, fetch:request, localStorage:{getItem:()=>null}});
  new vm.Script(src);
  const state = vm.runInContext(src.slice(0,src.lastIndexOf('\nbind();')) + `
    const events=[];
    render = () => events.push(data.days);
    renderFooter = () => events.push('footer');
    toast = message => events.push(message);
    ({load,prefs,jump,events,visibleTasks});
  `,ctx);
  return {...state,button,fields};
}
const response = (data) => ({ok:true,json:async()=>data});
test('便签墙默认卡片，切换范围与后台刷新交叉时丢弃旧结果，重复数据不重建', async()=>{
  const urls=[];
  let finish;
  const s=setup(url=>{
    urls.push(url);
    if (urls.length===1) return new Promise(resolve=>{finish=resolve;});
    return response({days:3,sources:[],tasks:[],stats:{}});
  });
  const first=s.load(true);
  s.prefs.days=7;s.load();
  s.prefs.days=3;const last=s.load();
  finish(response({days:0,sources:[],tasks:[],stats:{}}));
  await Promise.all([first,last]);
  assert.deepEqual(urls,['/api/tasks?days=0','/api/tasks?days=3']);
  assert.deepEqual([...s.events],[3]);
  await s.load(true);
  assert.deepEqual([...s.events],[3,'footer']);
  await s.load(false,true);
  assert.equal(urls.at(-1),'/api/tasks?days=3&refresh=1');
});
test('只发送一次原始 SID，未定位到目标时保留提示，成功时区分请求和核验', async()=>{
  const calls=[];
  let result={level:'focus',ok:true};
  const s=setup((path,opt)=>{
    calls.push([path,JSON.parse(opt.body).sid]);
    return response(result);
  });
  const task={session_sid:'trae-cn|1',session_title:'原来的标题',agent:'TraeCN'};
  const pending=s.jump(task);
  assert.equal(s.button.disabled,true);
  await Promise.all([pending,s.jump(task)]);
  assert.deepEqual(calls,[['/api/jump','trae-cn|1']]);
  assert.equal(s.button.disabled,false);
  assert.equal(s.fields['#jump-result'].hidden,false);
  assert.match(s.fields['#jump-message'].textContent,/原来的标题.*未确认/);
  result={ok:false,error:'目标不可见'};
  await s.jump(task);
  assert.match(s.fields['#jump-message'].textContent,/目标不可见/);
  result={ok:true,level:'locate',verified:true};
  await s.jump(task);
  assert.equal(s.events.at(-1),'已定位目标会话');
  assert.equal(s.fields['#jump-result'].hidden,true);
  result={ok:true,level:'uri',verified:false};
  await s.jump(task);
  assert.equal(s.events.at(-1),'已发送会话请求');
});
test('历史提问可检索，进行中排除验收、忽略和已结束条目',()=>{
  const s=setup();
  const tasks=[{status:'review'},{status:'running',done:true},{status:'active',ignored:true},{status:'running',history:[{text:'上次反馈'}]},{status:'active'}];
  s.prefs.tab='active';
  assert.equal(s.visibleTasks(tasks).length,2);
  s.fields['#q'].value='上次反馈';
  assert.equal(s.visibleTasks(tasks)[0],tasks[3]);
  assert.ok(html.includes('.notes{display:grid;grid-template-columns:repeat(4,'));
  assert.ok(html.includes('@media (max-width:860px)') && html.includes('.notes{grid-template-columns:repeat(3,'));
});
