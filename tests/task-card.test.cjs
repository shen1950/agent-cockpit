/* 内置卡片与实时任务接口的离线回归 */
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const root = path.resolve(__dirname, '..');

test('便签墙弹窗在全局边距清零后仍按窗口居中', () => {
  const css = fs.readFileSync(path.join(root, 'ui/settings-ui.css'), 'utf8');
  const style = css.match(/#task-wall\s*\{([^}]+)\}/)[1];
  assert.match(style, /position:\s*fixed;/);
  assert.match(style, /inset:\s*0;/);
  assert.match(style, /margin:\s*auto;/);
  assert.match(style, /background:\s*var\(--bg-raised\)/);
});

test('便签墙卡片紧凑化并保持四列排布', () => {
  const html = fs.readFileSync(path.join(root, 'src-tauri/scripts/task-card/index.html'), 'utf8');
  const style = html.match(/<style>([\s\S]*?)<\/style>/)[1];
  assert.match(style, /\.notes\s*\{[^}]*display:\s*grid;[^}]*grid-template-columns:\s*repeat\(4,\s*minmax\(0,\s*1fr\)\)/);
  assert.match(style, /\.note\s*\{[^}]*padding:\s*10px 11px 8px/);
  assert.match(style, /\.text\s*\{[^}]*font-size:\s*12\.5px/);
  assert.match(style, /-webkit-line-clamp:\s*3/);
  assert.match(style, /\.act\s*\{[^}]*font-size:\s*11px/);
  for (const width of ['860px', '640px', '460px']) assert.ok(style.includes('max-width:' + width), width);
  assert.doesNotMatch(style, /column-width/);
  assert.match(html, /function dayTitle\(day\) \{\s*if \(!\//);
  assert.ok(html.includes("return ['未分组', '']"));
});

test('Esc 先关便签墙，保留底下的设置页和驾驶舱', () => {
  const js = fs.readFileSync(path.join(root, 'ui/app.js'), 'utf8');
  const end = js.indexOf('\n  });', js.indexOf('else escapeToTray()'));
  const start = js.lastIndexOf("document.addEventListener('keydown'", end);
  const wall = {open:true};
  const S = {view:'settings'};
  let handle, hidden = false;
  require('node:vm').runInNewContext(js.slice(start, end + 6), {
    document:{addEventListener:(_, fn) => { handle = fn; }},
    $: id => id === 'task-wall' ? wall : {hidden:true},
    S, render() {}, escapeToTray(){ hidden = true; }
  });
  handle({key:'Escape'});
  assert.equal(S.view,'settings');
  wall.open = false;
  handle({key:'Escape'});
  assert.equal(S.view,'agents');
  wall.open = true;
  handle({key:'Escape'});
  assert.equal(hidden,false);
});

test('内置卡片只有一个来源，禁止按进程名强杀', () => {
  const rs = fs.readFileSync(path.join(root, 'src-tauri/src/task_card.rs'), 'utf8');
  assert.doesNotMatch(rs, /taskkill|Win32_Process|projects\/01-agent-tooling/);
  assert.match(rs, /task-card-state/);
  const settings = fs.readFileSync(path.join(root, 'ui/settings-ui.js'), 'utf8');
  for (const command of ['reset_size','sync_style']) {
    assert.ok(rs.includes(command) && settings.includes(command));
  }
  for (const label of ['卡片字体','卡片字号','卡片行间距','恢复默认文字']) assert.ok(settings.includes(label));
  const wall = fs.readFileSync(path.join(root, 'src-tauri/scripts/task-card/index.html'), 'utf8');
  assert.doesNotMatch(wall, /demoPayload|_blank/);
  new Function(wall.split('<script>')[1].split('</script>')[0]);
});

test('实际卡片八向缩放、字体布局、尺寸恢复、贴边提示、刷新动画与任务操作', () => {
  const out = spawnSync('python', ['-B', '-X', 'utf8', path.join(__dirname, 'task-card-refresh.py')], {encoding:'utf8'});
  assert.equal(out.status, 0, out.stderr || out.stdout);
  console.log(out.stdout);
});

test('卡片保留待验收任务，完成或忽略后可跨重启恢复', () => {
  const out = spawnSync('python', ['-B', '-X', 'utf8', path.join(__dirname, 'task-card-retention.py')], {encoding:'utf8'});
  assert.equal(out.status, 0, out.stderr || out.stdout);
  console.log(out.stdout);
});

test('AgentFind live_tasks：同一场对话合并、重复文本去重、状态判定', () => {
  const script = [
    'import sys, json, time, sqlite3, pathlib, importlib.util',
    'root = pathlib.Path(sys.argv[1])',
    "spec = importlib.util.spec_from_file_location('af_live', root / 'src-tauri' / 'scripts' / 'agentfind.py')",
    'af = importlib.util.module_from_spec(spec)',
    "sys.modules['af_live'] = af",
    'spec.loader.exec_module(af)',
    'now = time.time()',
    "db = sqlite3.connect(':memory:')",
    'db.row_factory = sqlite3.Row',
    'db.execute("create table session(sid text primary key, source text, label text, title text, project text, project_name text, started real, ended real, day text, n_msg integer, models text, branch text, src_file text, artifacts text, auto integer not null default 0)")',
    'db.execute("create table desktop_signal(sid text primary key, ts real not null, kind text not null, summary text, call_id text)")',
    'db.execute("create virtual table msg_fts using fts5(body, sid unindexed, role unindexed, ts unindexed, day unindexed, seq unindexed, tokenize=\'trigram\')")',
    'def add(sid, source, label, title, ended, src_file, msgs, signal=None):',
    "    db.execute('insert into session values(?,?,?,?,?,?,?,?,?,?,?,?,?,?,0)', (sid, source, label, title, '', 'proj', ended-60, ended, '', 1, '', '', src_file, ''))",
    '    for i, (ts, body) in enumerate(msgs, 1):',
    "        db.execute('insert into msg_fts(body,sid,role,ts,day,seq) values(?,?,?,?,?,?)', (body, sid, 'user', ts, '', str(i)))",
    '    if signal:',
    "        db.execute('insert into desktop_signal values(?,?,?,?,?)', (sid, signal[0], signal[1], '', ''))",
    "mem = r'C:\\x\\20261222\\session_memory_abc.jsonl'",
    "add('trae-cn|m1', 'trae-cn', 'TraeWork CN', '回合1', now-300, mem, [(now-300, '排查并解决 ZCode 任务刷新后未出现的问题')])",
    "add('trae-cn|m2', 'trae-cn', 'TraeWork CN', '回合2', now-60, mem, [(now-60, '为标签卡片实现贴边隐藏功能，调整一下动画')])",
    "add('codex|a', 'codex', 'Codex', '会话A', now-120, r'C:\\x\\a.jsonl', [(now-120, '把会话看板做全面的优化，必须修改这些地方')])",
    "add('codex|b', 'codex', 'Codex', '会话B', now-30, r'C:\\x\\b.jsonl', [(now-30, '把会话看板做全面的优化，必须修改这些地方')])",
    "add('workbuddy|w', '.workbuddy', 'WorkBuddy', '等待确认', now-3600, r'C:\\x\\w.jsonl', [(now-3600, '为什么登录后一直显示等待重新登录')], signal=(now-100, 'choice'))",
    "add('qoder|old', '.qoder-cn', 'Qoder CN', '旧任务', now-7200, r'C:\\x\\o.jsonl', [(now-7200, '很久以前的一个任务，已经结束了')])",
    'data = af.live_tasks(db, force=True)',
    "print(json.dumps(data, ensure_ascii=False))",
  ].join('\n');
  const python = process.env.AGENTCOCKPIT_TEST_PYTHON || 'python';
  const out = spawnSync(python, ['-B', '-X', 'utf8', '-c', script, root], { encoding: 'utf8' });
  assert.equal(out.status, 0, out.stderr || out.stdout);
  const data = JSON.parse(out.stdout);
  assert.equal(data.ok, true);
  assert.equal(data.count, 3, '应合并 TraeWork 同对话、去重 Codex 重复文本、排除已静默会话');
  assert.equal(data.waiting, 1);
  assert.equal(data.running, 2);
  const byAgent = Object.fromEntries(data.tasks.map(t => [t.agent, t]));
  assert.match(byAgent['TraeCN'].text, /贴边隐藏/);
  assert.equal(byAgent['TraeCN'].sid, 'trae-cn|m2');
  assert.equal(byAgent['Codex'].sid, 'codex|b');
  assert.equal(byAgent['WorkBuddy'].status, 'waiting');
  for (const task of data.tasks) {
    assert.ok(task.id && task.sid && task.text && task.agent && task.status && task.jumpable);
    assert.equal(task.group, undefined, '分组字段不应泄漏到接口输出');
  }
});
