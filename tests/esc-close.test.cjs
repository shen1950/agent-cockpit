const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const vm=require('node:vm');
const source=fs.readFileSync(path.join(__dirname,'../ui/app.js'),'utf8');

/* 按 Esc 收起驾驶舱（2026-11-22 用户要求）。
   规则：Esc 先逐层关浮层（弹窗 / 右键菜单 / 侧栏菜单 / 钉住的气泡），
   都关完了才走 hideToTray —— 和右上角 × 完全同一条路径，所以「关闭时：直接退出」
   的用户按 Esc 也是退出，不会被偷偷改成收托盘。
   焦点在输入框里时 Esc 只退出输入，不带走窗口。
   这个文件钉住上面两条行为 + 各浮层必须独占 Esc（stopPropagation），
   免得以后哪个页面自己加个 Esc 监听，按一下就连窗口一起收掉。 */
function fixture(closeAction){
  const calls=[];
  const context={
    win:{hide(){calls.push('hide');},close(){calls.push('close');}},
    S:{data:{settings:{general:{close_action:closeAction}}}},
    document:{activeElement:null},
    toast(){calls.push('toast');},
  };
  vm.createContext(context);
  const pick=(re,name)=>{const m=source.match(re);assert.ok(m,`没找到 ${name}`);vm.runInContext(m[0],context);};
  pick(/function escapeToTray\(\) \{[\s\S]*?\n\}/,'escapeToTray');
  pick(/function hideToTray\(\) \{[\s\S]*?\n\}/,'hideToTray');
  return {calls,context};
}

test('没有浮层时按 Esc 收进托盘',()=>{
  const {calls,context}=fixture('tray');
  context.escapeToTray();
  assert.deepEqual(calls.filter(c=>c!=='toast'),['hide']);
});

test('关闭时选「直接退出」时 Esc 也是退出',()=>{
  const {calls,context}=fixture('exit');
  context.escapeToTray();
  assert.deepEqual(calls.filter(c=>c!=='toast'),['close']);
});

test('正在输入框里按 Esc 只退出输入，不动窗口',()=>{
  const {calls,context}=fixture('tray');
  let blurred=false;
  context.document.activeElement={tagName:'INPUT',blur(){blurred=true;}};
  context.escapeToTray();
  assert.equal(blurred,true,'应该先 blur');
  assert.deepEqual(calls.filter(c=>c!=='toast'),[],'不该 hide/close');
});

test('textarea 与 contenteditable 同样只退出输入',()=>{
  for(const el of [{tagName:'TEXTAREA',blur(){}},{tagName:'DIV',isContentEditable:true,blur(){}}]){
    const {calls,context}=fixture('tray');
    context.document.activeElement=el;
    context.escapeToTray();
    assert.deepEqual(calls.filter(c=>c!=='toast'),[]);
  }
});

test('Esc 兜底挂在浮层链的最末尾，而不是抢先关窗',()=>{
  const chain=source.match(/document\.addEventListener\('keydown', \(e\) => \{\s*\n\s*if \(e\.key === 'Escape'\) \{[\s\S]*?\n    \}/);
  assert.ok(chain,'没找到 Esc 处理链');
  const body=chain[0];
  assert.ok(/else if \(S\.view !== 'agents'\)/.test(body),'保留「先退回首页」那一级');
  assert.ok(/else escapeToTray\(\);/.test(body),'最后一级才是收起窗口');
  assert.ok(
    body.indexOf("S.view !== 'agents'")<body.indexOf('escapeToTray();'),
    '收起窗口必须排在视图回退之后'
  );
});

test('右键菜单和侧栏菜单开着时独占 Esc',()=>{
  const ctx=source.match(/keydown', \(e\) => \{\s*\n\s*if \(e\.key !== 'Escape' \|\| \$\('ctx'\)\.hidden\) return;[\s\S]*?\n  \}\);/);
  assert.ok(ctx,'右键菜单的 Esc 没做状态判断或没 stopPropagation');
  assert.ok(/stopPropagation\(\)/.test(ctx[0]),'右键菜单要 stopPropagation');
  const side=source.match(/keydown', \(e\) => \{\s*\n\s*if \(e\.key !== 'Escape' \|\| !sidePop\) return;[\s\S]*?\n  \}\);/);
  assert.ok(side,'侧栏菜单的 Esc 没做状态判断或没 stopPropagation');
  assert.ok(/stopPropagation\(\)/.test(side[0]),'侧栏菜单要 stopPropagation');
});
