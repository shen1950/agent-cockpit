'use strict';
const test=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const vm=require('node:vm');
const path=require('node:path');
const page=fs.readFileSync(path.join(__dirname,'../src-tauri/scripts/agentfind.py'),'utf8').split('PAGE = r"""')[1].split('\n"""')[0];
const block=(start,end)=>page.slice(page.indexOf(start),page.indexOf(end,page.indexOf(start)));
const ctx=vm.createContext({GROUP:'project'});
vm.runInContext(block('const esc=s=>','let sel=')+block('function groupSessions','function badge(')
 +block('const ROLE_CN=', 'let detailRequest')+';globalThis.tkey=x=>x.ended;',ctx);

test('mixed prompt and image tags keep the question',()=>{
 assert.equal(ctx.plainText('@image#1:Clipboard_Screenshot.png 编辑侧导菜单 @image#2:截图-1.jpg 设置'),'编辑侧导菜单 设置');
 const copy=text=>ctx.readingCopy({role:'user',text});
 assert.equal(ctx.readingCopy({role:'summary',text:'摘要正文'}),'摘要正文');
 assert.equal(copy('<image_local_path>D:\\a.jpg</image_local_path>'),'');
 assert.equal(copy('<INSTRUCTIONS>rules</INSTRUCTIONS>\n如何修改？'),'如何修改？');
 assert.equal(copy('# Files mentioned by the user:\n## file.png\n# My request:\n检查菜单'),'检查菜单');
 assert.equal(ctx.readingCopy({role:'tool',text:'read file'}),'');
 assert.equal(ctx.readingCopy({role:'assistant',text:'**答复**'}),'**答复**');
});
test('only generated markup is active',()=>{
 const html=ctx.richText('**设置** <img src=x> ```js\n<script>```');
 assert.match(html,/<strong>设置<\/strong>/);
 assert.ok(!html.includes('<img')&&!html.includes('<script>'));
});
test('Windows aliases share one group and retain relevance order',()=>{
 const groups=ctx.groupSessions([{project:'D:\\Demo',ended:2},{project:'d:/demo/',ended:6}]);
 assert.equal(groups.length,1);
 assert.equal(groups[0].items[0].ended,2);
});
test('toolbar and detail script syntax',()=>{
 for(const [,src] of page.matchAll(/<script>([\s\S]*?)<\/script>/g))new vm.Script(src);
 assert.equal((page.match(/id="search-panel"/g)||[]).length,1);
 assert.ok(page.includes("focus:['打开应用'")&&page.includes('在命令行恢复')&&page.includes('只看我的提问'));
});

test('one click requests the desktop without a launch confirmation', async()=>{
 const calls=[];
 const sandbox=vm.createContext({window:{},MessageChannel:undefined,ALL:[], $:()=>({}),jpost:async(path,body)=>{calls.push([path,body]);return {ok:true,text:'ok'}},
  toast:()=>{},setTimeout:fn=>fn()});
 vm.runInContext(block('let jumpSequence=','function fmt(ts)'),sandbox);
 await sandbox.jump({dataset:{sid:'dsh|session-1',lv:'focus'}});
 assert.equal(calls.length,1);
 assert.equal(calls[0][0],'/api/open');
 assert.equal(calls[0][1].level,'focus');
 assert.doesNotMatch(page,/窗口查找|can_start|没有找到已打开的客户端窗口/);
});

test('copying the client search title does not activate the window',async()=>{
 const values=[];
 const sandbox=vm.createContext({cp:value=>values.push(value),jpost:async(path,body)=>{
  assert.equal(body.level,'hint');return {hint:'上级标题'};
 }});
 vm.runInContext(block('async function copySearchTitle','function jumpButton'),sandbox);
 await sandbox.copySearchTitle({sid:'zcode|child',open_level:'focus'});
 await sandbox.copySearchTitle({sid:'zcode|child',open_level:'locate'});
 assert.deepEqual(values,['上级标题','上级标题']);
});

test('failed jump persists above either board view without navigating or copying',async()=>{
 const calls=[],read=[],panel={hidden:true},message={};
 const sandbox=vm.createContext({window:{},MessageChannel:undefined,ALL:[],jpost:async(path,body)=>{
  assert.equal(button.textContent,'定位中…');
  calls.push([path,body.sid,body.level,body.start]);
  return {error:'未确认目标会话',unverified:true};
 },$:id=>id==='jump-status'?panel:message,openS:async sid=>read.push(sid),toast:()=>{},setTimeout:fn=>fn()});
 vm.runInContext(block('let jumpSequence=','function fmt(ts)'),sandbox);
 const button={textContent:'定位会话',dataset:{sid:'trae-cn|history',lv:'locate'}};
 await sandbox.jump(button);
 assert.deepEqual(calls,[['/api/open','trae-cn|history','locate',false]]);
 assert.deepEqual(read,[]);
 assert.equal(panel.hidden,false);
 assert.equal(message.textContent,'未确认目标会话');
 assert.doesNotMatch(block('async function jump(b)','function fmt(ts)'),/prompt\(|clipboard|openS\(/);
 assert.ok(page.includes('id="jump-status" role="status"'));
 assert.equal(button.disabled,false);
 assert.equal(button.textContent,'定位会话');
});

test('only a visible, trusted board can request a foreground grant and it cannot choose the PID',async()=>{
 const listeners={},calls=[],replies=[],frame={src:'http://127.0.0.1:8790/',hidden:false,contentWindow:{}};
 const sandbox=vm.createContext({window:{addEventListener:(key,fn)=>listeners[key]=fn},URL,$:()=>frame,
   S:{view:'sessions'},invoke:async(cmd,args)=>{calls.push([cmd,args.port,args.pid]);return true}});
 vm.runInContext(fs.readFileSync(path.join(__dirname,'../ui/client-connect.js'),'utf8'),sandbox);
 const req={origin:'http://127.0.0.1:8790',source:frame.contentWindow,data:{type:'agentfind-focus',pid:123,port:21},
   ports:[{postMessage:r=>replies.push(r)}]};
 listeners.message({...req,origin:'http://127.0.0.1:9999'});
 listeners.message({...req,source:{}});
 frame.hidden=true;listeners.message(req);frame.hidden=false;
 listeners.message(req);
 await new Promise(resolve=>setImmediate(resolve));
 assert.deepEqual(calls,[['agentfind_foreground',8790,undefined]]);
 assert.deepEqual(replies,[true]);
});
