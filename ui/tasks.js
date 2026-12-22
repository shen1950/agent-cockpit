'use strict';
const invoke = (op, p = {}) => window.__TAURI__.core.invoke('task_card', {op, p});
const $ = id => document.getElementById(id);
const KEY = 'cockpit-task-card-v1';
const W = 396;
const TAB_V = {w: 26, h: 96};
const TAB_H = {w: 104, h: 26};
const HIDE_DELAY = 140;
const SHOW_DELAY = 60;

const defaults = {x: null, y: null, dock: '', pinned: false, done: {}, ignored: {}};
let stored;
try { stored = JSON.parse(localStorage.getItem(KEY) || '{}'); } catch (_) { stored = {}; }
const state = {...defaults, ...stored, done: stored.done || {}, ignored: stored.ignored || {}};
const save = () => { try { localStorage.setItem(KEY, JSON.stringify(state)); } catch (_) {} };

let tasks = [];
let hidden = false;
let busy = false;
let dragging = false;
let notice = '';
let noticeUntil = 0;
let lastUpdate = '';
let hideTimer = null;
let showTimer = null;

function el(tag, cls, text) {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text != null) node.textContent = text;
  return node;
}
function iconButton(glyph, title, click) {
  const b = el('button', '', glyph);
  b.type = 'button';
  b.title = title;
  b.setAttribute('aria-label', title);
  b.addEventListener('click', click);
  return b;
}
function relTime(ts) {
  const d = Math.max(0, Math.floor(Date.now() / 1000 - (Number(ts) || 0)));
  if (d < 60) return '刚刚';
  if (d < 3600) return Math.floor(d / 60) + ' 分钟前';
  if (d < 86400) return Math.floor(d / 3600) + ' 小时前';
  return Math.floor(d / 86400) + ' 天前';
}
function visibleTasks() {
  return tasks.filter(t => !state.done[t.id] && !state.ignored[t.id]);
}
function noticeText(text) {
  notice = text || '';
  noticeUntil = Date.now() + 4000;
  renderFoot();
}
function theme() {
  const dark = matchMedia('(prefers-color-scheme:dark)').matches;
  document.documentElement.dataset.theme = dark ? 'dark' : 'light';
}
function syncPin() {
  const pin = $('pin');
  pin.classList.toggle('on', !!state.pinned);
  pin.title = state.pinned ? '取消固定' : '固定展开';
  pin.setAttribute('aria-label', pin.title);
}

async function layoutPanel(detect = false) {
  if (document.body.dataset.mode !== 'panel') return null;
  const header = $('drag-bar');
  const footer = $('panel').querySelector('footer');
  const content = [...$('rows').children].reduce((sum, child) => sum + child.offsetHeight, 0);
  const h = Math.max(110, header.offsetHeight + content + footer.offsetHeight + 2);
  const p = {mode: 'panel', w: W, h, edge: detect ? '' : state.dock, detect};
  if (!detect && state.x != null && state.y != null) { p.x = state.x; p.y = state.y; }
  const r = await invoke('layout', p);
  if (r) {
    if (detect) state.dock = r.edge || '';
    state.x = r.x;
    state.y = r.y;
    save();
  }
  return r;
}

function renderTab() {
  const list = visibleTasks();
  const waiting = list.filter(t => t.status === 'waiting').length;
  const vertical = document.body.dataset.orient === 'vertical';
  const dot = $('tab-dot');
  const label = $('tab-label');
  if (!list.length) {
    dot.style.background = 'var(--muted)';
    label.textContent = vertical ? '0' : '暂无任务';
    return;
  }
  dot.style.background = waiting ? 'var(--waiting)' : 'var(--ok)';
  label.textContent = vertical ? String(list.length) : (waiting ? '等你回复 ' + waiting : '进行中 ' + list.length);
}

async function hideToTab() {
  if (hidden || !state.dock || state.pinned || dragging) return;
  hidden = true;
  const vertical = state.dock === 'left' || state.dock === 'right';
  document.body.dataset.orient = vertical ? 'vertical' : 'horizontal';
  document.body.dataset.mode = 'tab';
  renderTab();
  const dim = vertical ? TAB_V : TAB_H;
  try {
    const r = await invoke('layout', {mode: 'tab', w: dim.w, h: dim.h, edge: state.dock});
    if (r) { state.x = r.x; state.y = r.y; save(); }
  } catch (_) { /* 贴边失败时保持展开 */ }
}

async function expand() {
  clearTimeout(hideTimer);
  clearTimeout(showTimer);
  if (!hidden) return;
  hidden = false;
  document.body.dataset.mode = 'panel';
  render();
  await layoutPanel(false);
}

function renderFoot() {
  const note = $('foot-note');
  if (notice && Date.now() < noticeUntil) { note.textContent = notice; return; }
  notice = '';
  note.textContent = lastUpdate ? '更新 ' + lastUpdate : '正在读取…';
}

function markTask(task, kind) {
  if (!task) return;
  if (kind === 'done') state.done[task.id] = Date.now();
  else state.ignored[task.id] = Date.now();
  save();
  render();
  if (!hidden) layoutPanel(false).catch(() => {});
}

async function jumpTask(task) {
  if (!task || !task.sid) return;
  try {
    const r = await invoke('open', {sid: task.sid});
    noticeText((r && r.text) || ('已跳到 ' + (task.agent || 'Agent')));
  } catch (e) {
    noticeText('跳转失败：' + String(e));
  }
}

function render() {
  const list = visibleTasks();
  $('head-count').textContent = list.length ? ' ' + list.length + ' 条' : '';
  const rows = $('rows');
  rows.replaceChildren();
  if (!list.length) {
    const empty = el('div', 'empty');
    empty.append(el('b', '', tasks.length ? '进行中的任务都处理完了' : '现在没有正在进行的任务'));
    empty.append(el('span', '', tasks.length ? '' : 'Agent 一开工，这里就会多出一行'));
    rows.append(empty);
  }
  list.forEach(t => {
    const row = el('article', 'row' + (t.status === 'waiting' ? ' waiting' : ''));
    row.append(el('span', 'dot'));
    const body = el('div', 'body');
    const title = el('strong', '', t.text || '');
    if (t.sid) {
      title.title = '点击跳到 ' + (t.agent || 'Agent');
      title.addEventListener('click', () => jumpTask(t));
    }
    const meta = [t.status === 'waiting' ? '等你回复' : '进行中', t.agent || 'Agent', t.project || '', relTime(t.active_ts || t.ts)]
      .filter(Boolean).join(' · ');
    body.append(title, el('p', 'meta', meta));
    row.append(body);
    const acts = el('div', 'acts');
    if (t.sid) acts.append(iconButton('↗', '跳到 ' + (t.agent || 'Agent'), () => jumpTask(t)));
    acts.append(iconButton('✓', '标记完成', () => markTask(t, 'done')));
    acts.append(iconButton('✕', '忽略', () => markTask(t, 'ignore')));
    row.append(acts);
    rows.append(row);
  });
  const handled = tasks.filter(t => state.done[t.id] || state.ignored[t.id]).length;
  const restore = $('restore');
  restore.hidden = !handled;
  restore.textContent = handled ? '恢复已处理的 ' + handled + ' 条' : '';
  renderFoot();
}

async function refreshTasks(manual = false) {
  if (busy) return;
  busy = true;
  try {
    const data = await invoke('live_tasks');
    tasks = Array.isArray(data && data.tasks) ? data.tasks : [];
    lastUpdate = new Date().toLocaleTimeString('zh-CN', {hour12: false});
    if (manual) noticeText('已刷新');
    if (hidden) {
      renderTab();
    } else {
      render();
      await layoutPanel(false);
    }
  } catch (e) {
    if (manual) noticeText('读取失败：' + String(e));
  } finally {
    busy = false;
  }
}

const dragBar = $('drag-bar');
dragBar.addEventListener('dragstart', e => e.preventDefault());
dragBar.addEventListener('pointerdown', e => {
  if (e.button !== 0 || e.target.closest('button')) return;
  clearTimeout(hideTimer);
  dragging = true;
  invoke('drag').then(async () => {
    dragging = false;
    if (hidden) { await expand(); return; }
    await layoutPanel(true);
  }).catch(err => { dragging = false; noticeText(String(err)); });
});

$('panel').addEventListener('mouseenter', () => clearTimeout(hideTimer));
$('panel').addEventListener('mouseleave', () => {
  if (!state.dock || state.pinned || dragging || hidden) return;
  clearTimeout(hideTimer);
  hideTimer = setTimeout(() => hideToTab(), HIDE_DELAY);
});

const tab = $('tab');
tab.addEventListener('mouseenter', () => {
  clearTimeout(showTimer);
  showTimer = setTimeout(() => expand(), SHOW_DELAY);
});
tab.addEventListener('mouseleave', () => clearTimeout(showTimer));
tab.addEventListener('click', () => expand());
tab.addEventListener('keydown', e => {
  if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); expand(); }
});

$('pin').addEventListener('click', () => {
  state.pinned = !state.pinned;
  save();
  syncPin();
  if (state.pinned && hidden) expand();
  noticeText(state.pinned ? '已固定，不再自动隐藏' : '已取消固定');
});
$('refresh').addEventListener('click', () => refreshTasks(true));
$('close').addEventListener('click', () => invoke('close').catch(() => {}));
$('restore').addEventListener('click', () => {
  state.done = {};
  state.ignored = {};
  save();
  render();
  if (!hidden) layoutPanel(false).catch(() => {});
});

matchMedia('(prefers-color-scheme:dark)').addEventListener?.('change', theme);

(async () => {
  theme();
  syncPin();
  document.body.dataset.mode = 'panel';
  document.body.dataset.orient = 'vertical';
  await refreshTasks();
  render();
  await layoutPanel(false);
  try {
    await window.__TAURI__.event.listen('task-card-expand', () => { expand(); });
  } catch (_) {}
  setInterval(() => refreshTasks(), 4000);
})().catch(e => noticeText(String(e)));
