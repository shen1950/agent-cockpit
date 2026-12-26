'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const root = path.resolve(__dirname, '..');
const appJs = fs.readFileSync(path.join(root, 'ui', 'app.js'), 'utf8');
const commandsRs = fs.readFileSync(path.join(root, 'src-tauri', 'src', 'commands.rs'), 'utf8');
const stateRs = fs.readFileSync(path.join(root, 'src-tauri', 'src', 'state.rs'), 'utf8');

// 1. Card primary button offers 打开窗口 -> focus_window for non-CLI running instances
assert.match(
  appJs,
  /else if \(i\.running && i\.kind !== 'cli'\)\s*\{\s*primary = btn\('打开窗口', 'primary sm', \(\) => run\('focus_window', \{ app: i\.app, name: i\.name \}\)/,
  '运行中的非 CLI 实例卡片主按钮应为「打开窗口」并调用 focus_window',
);

// 2. Card reap button still offers 结束运行 -> kill for non-CLI running instances
assert.match(
  appJs,
  /: i\.running && i\.kind !== 'cli'\s*\?\s*btn\('结束运行', 'sm', \(\) => run\('kill', \{ app: i\.app, name: i\.name \}\)/,
  '运行中的非 CLI 实例卡片应保留「结束运行」并调用 kill',
);

// 3. Detail panel also shows both 打开窗口 and 结束运行
assert.match(
  appJs,
  /row\('实例操作',[\s\S]{0,240}btn\('打开窗口', 'primary sm', \(\) => run\('focus_window', \{ app, name \}\)\)[\s\S]{0,120}btn\('结束运行', 'danger sm', \(\) => run\('kill', \{ app, name \}\)\)/,
  '账号设置页运行操作应同时提供「打开窗口」与「结束运行」',
);

// 4. Backend kill & focus_window both share state::resolve_instance_pids
const focusBlock = commandsRs.slice(commandsRs.indexOf('"focus_window" =>'));
assert.ok(focusBlock.includes('state::resolve_instance_pids(&app, name, &meta, &snap)'), 'focus_window 必须复用 state::resolve_instance_pids');
assert.ok(focusBlock.includes('procs::focus_visible_window(&pids)'), 'focus_window 必须调用 procs::focus_visible_window');

const killBlock = commandsRs.slice(commandsRs.indexOf('"kill" =>'), commandsRs.indexOf('"delete" =>'));
assert.ok(killBlock.includes('state::resolve_instance_pids(&app, name, &meta, &snap)'), 'kill 必须复用 state::resolve_instance_pids');

// 5. state.rs uses owned_pids_for in home_state_with (single source of truth)
assert.ok(stateRs.includes('owned_pids_for('), 'state.rs 应使用共享函数 owned_pids_for');
const callCount = (stateRs.match(/owned_pids_for\(/g) || []).length;
assert.ok(callCount >= 3, `owned_pids_for 应被定义并在 resolve_instance_pids / home_state_with 中复用，当前出现 ${callCount} 次`);

console.log('instance-window-actions.test.cjs: PASS');
