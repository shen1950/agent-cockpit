/* 独立任务卡片窗口：前端/后端契约 + AgentFind live_tasks 数据规则（合成数据）。 */
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const root = path.resolve(__dirname, '..');

test('任务卡片是独立窗口：自己的页面、命令、托盘入口，桌面助手不包含任务页', () => {
  const html = fs.readFileSync(path.join(root, 'ui/tasks.html'), 'utf8');
  const js = fs.readFileSync(path.join(root, 'ui/tasks.js'), 'utf8');
  const rs = fs.readFileSync(path.join(root, 'src-tauri/src/task_card.rs'), 'utf8');
  const main = fs.readFileSync(path.join(root, 'src-tauri/src/main.rs'), 'utf8');
  const companionHtml = fs.readFileSync(path.join(root, 'ui/companion.html'), 'utf8');
  const companionJs = fs.readFileSync(path.join(root, 'ui/companion.js'), 'utf8');
  const companionRs = fs.readFileSync(path.join(root, 'src-tauri/src/companion.rs'), 'utf8');

  assert.match(html, /id="drag-bar"/);
  assert.match(html, /id="tab"/);
  assert.match(html, /id="rows"/);
  assert.match(js, /invoke\('live_tasks'\)/);
  assert.match(js, /invoke\('layout'/);
  assert.match(js, /invoke\('drag'/);
  assert.match(js, /invoke\('open', \{sid: task\.sid\}\)/);
  assert.match(js, /cockpit-task-card-v1/);
  assert.match(js, /hideToTab/);
  assert.match(js, /setInterval\(\(\) => refreshTasks\(\), 4000\)/);

  assert.match(rs, /const LABEL: &str = "task-card"/);
  assert.match(rs, /WebviewUrl::App\("tasks\.html"/);
  assert.match(rs, /always_on_top\(true\)/);
  assert.match(rs, /skip_taskbar\(true\)/);
  assert.match(rs, /\/api\/live-tasks/);
  assert.match(rs, /\/api\/open/);
  assert.match(rs, /"detect"/);
  assert.match(rs, /SNAP_DIST/);

  assert.match(main, /mod task_card;/);
  assert.match(main, /task_card::task_card,/);
  assert.match(main, /"task_card", "任务卡片"/);
  assert.match(main, /"task_card" =>/);
  assert.match(main, /task_card::show\(app\.handle\(\)\)/);

  assert.doesNotMatch(companionHtml, /data-tab="tasks"/);
  assert.doesNotMatch(companionJs, /live_tasks/);
  assert.doesNotMatch(companionJs, /renderTasks/);
  assert.doesNotMatch(companionRs, /live_tasks/);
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
  assert.equal(byAgent['Codex'].status, 'running');
  for (const task of data.tasks) {
    assert.ok(task.id && task.sid && task.text && task.agent && task.status && task.jumpable);
    assert.equal(task.group, undefined, '分组字段不应泄漏到接口输出');
  }
});
