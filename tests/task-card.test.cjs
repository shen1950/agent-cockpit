/* 任务卡片：AgentCockpit 只负责起/关原版独立卡片进程，界面不重写；数据规则用合成数据验证。 */
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const root = path.resolve(__dirname, '..');
const standalone = path.resolve(root, '../projects/01-agent-tooling/task-notes');

test('卡片本体与独立版逐字节一致，界面没有被重写', () => {
  for (const name of ['widget.py', 'app.py']) {
    const embedded = path.join(root, 'src-tauri/scripts/task-card', name);
    assert.ok(fs.existsSync(embedded), `缺少内置卡片脚本 ${name}`);
    const original = path.join(standalone, name);
    if (fs.existsSync(original)) {
      assert.deepEqual(
        fs.readFileSync(embedded),
        fs.readFileSync(original),
        `${name} 必须与独立版完全一致`,
      );
    }
  }
  const widget = fs.readFileSync(path.join(root, 'src-tauri/scripts/task-card/widget.py'), 'utf8');
  assert.match(widget, /import tkinter/);
  assert.match(widget, /正在进行的任务/);
});

test('驾驶舱只做起进程/关进程，不再自建卡片窗口', () => {
  const rs = fs.readFileSync(path.join(root, 'src-tauri/src/task_card.rs'), 'utf8');
  const main = fs.readFileSync(path.join(root, 'src-tauri/src/main.rs'), 'utf8');
  const settings = fs.readFileSync(path.join(root, 'src-tauri/src/settings.rs'), 'utf8');

  assert.match(rs, /include_str!\("\.\.\/scripts\/task-card\/widget\.py"\)/);
  assert.match(rs, /include_str!\("\.\.\/scripts\/task-card\/app\.py"\)/);
  assert.match(rs, /pythonw\.exe/);
  assert.match(rs, /import tkinter/);
  assert.match(rs, /LOCK_PORT: u16 = 8794/);
  assert.match(rs, /pub fn show/);
  assert.match(rs, /pub fn close/);
  // 界面交给原版脚本：这里不该再出现 WebView 窗口或自绘布局
  assert.doesNotMatch(rs, /WebviewWindowBuilder/);
  assert.doesNotMatch(rs, /tasks\.html/);
  assert.doesNotMatch(rs, /fn layout/);

  assert.match(main, /mod task_card;/);
  assert.match(main, /task_card::task_card,/);
  assert.match(main, /"task_card", "任务卡片"/);
  assert.match(main, /task_card_enabled\(\)/);
  assert.match(settings, /"task_card": \{ "enabled": false \}/);

  for (const name of ['tasks.html', 'tasks.css', 'tasks.js']) {
    assert.equal(fs.existsSync(path.join(root, 'ui', name)), false, `${name} 应已删除`);
  }
  const companionJs = fs.readFileSync(path.join(root, 'ui/companion.js'), 'utf8');
  assert.doesNotMatch(companionJs, /live_tasks/);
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
  assert.match(byAgent['TraeWork CN'].text, /贴边隐藏/);
  assert.equal(byAgent['TraeWork CN'].sid, 'trae-cn|m2');
  assert.equal(byAgent['Codex'].sid, 'codex|b');
  assert.equal(byAgent['WorkBuddy'].status, 'waiting');
  for (const task of data.tasks) {
    assert.ok(task.id && task.sid && task.text && task.agent && task.status && task.jumpable);
    assert.equal(task.group, undefined, '分组字段不应泄漏到接口输出');
  }
});
