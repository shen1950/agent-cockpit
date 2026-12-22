'use strict';
const invoke = (op, p = {}) => window.__TAURI__.core.invoke('task_card', {op, p});
const $ = id => document.getElementById(id);
const KEY = 'cockpit-task-card-v1';
const W = 396;
const HEADER_H = 44;
const FOOTER_H = 30;
const ROW_H = 58;
const MAX_ROWS = 6;
const EMPTY_H = 96;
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
let appliedZoom = 0;

// WebView2 在这个窗口上会带着额外的 DPI 缩放（devicePixelRatio 比显示器 scale 大），
// 页面整体被放大、右侧按钮被窗口裁掉。这里按 layout 返回的显示器 scale 把 body 等比缩回
// 「1 CSS px = 1 逻辑 px」，并把 body 尺寸按比例放大，保证卡片正好铺满窗口、字号与旧版一致。
// 用 transform 而不是 CSS zoom：zoom 在根元素上会连带改视口尺寸，算出来的宽度不可控。
function applyZoom(scale) {
  if (!scale) return;
  const z = scale / (window.devicePixelRatio || 1);
  if (Math.abs(z - appliedZoom) < 0.01) return;
  appliedZoom = z;
  const b = document.body;
  if (Math.abs(z - 1) < 0.01) {
    b.style.transform = '';
    b.style.width = '';
    b.style.height = '';
    return;
  }
  b.style.transformOrigin = '0 0';
  b.style.transform = 'scale(' + z + ')';
  b.style.width = (100 / z).toFixed(4) + '%';
  b.style.height = (100 / z).toFixed(4) + '%';
}

function el(tag, cls, text) {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text != null) node.textContent = text;
  return node;
}
function roundButton(glyph, cls, title, click) {
  const b = el('button', 'round ' + cls, glyph);
  b.type = 'button';
  b.title = title;
  b.setAttribute('aria-label', title);
  b.addEventListener('click', e => { e.stopPropagation(); click(); });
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
  const count = visibleTasks().length;
  const bodyH = count ? Math.min(count * ROW_H, MAX_ROWS * ROW_H) : EMPTY_H;
  const h = HEADER_H + bodyH + FOOTER_H + 2;
  const p = {mode: 'panel', w: W, h, edge: detect ? '' : state.dock, detect};
  if (!detect && state.x != null && state.y != null) { p.x = state.x; p.y = state.y; }
  const r = await invoke('layout', p);
  if (r) {
    applyZoom(r.scale);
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
  dot.style.background = waiting ? 'var(--accent)' : 'var(--ok)';
  label.textContent = vertical ? String(list.length) : (waiting ? '等你回复 ' + waiting : '进行中 ' + list.length);
}

async function hideToTab() {
  if (hidden || !state.dock || state.pinned || dragging) return;
  hidden = true;
  closeMenu();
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

function updateScrollInfo() {
  const info = $('scroll-info');
  const list = visibleTasks();
  if (list.length <= MAX_ROWS) { info.hidden = true; return; }
  const rows = $('rows');
  const first = Math.floor(rows.scrollTop / ROW_H);
  const visible = Math.min(MAX_ROWS, list.length - first);
  info.hidden = false;
  info.textContent = (first + 1) + '-' + (first + visible) + ' / ' + list.length;
}

function markTask(task, kind) {
  if (!task) return;
  closeMenu();
  if (kind === 'done') state.done[task.id] = Date.now();
  else state.ignored[task.id] = Date.now();
  save();
  render();
  if (!hidden) layoutPanel(false).catch(() => {});
}

async function jumpTask(task) {
  if (!task || !task.sid) return;
  closeMenu();
  try {
    const r = await invoke('open', {sid: task.sid});
    noticeText((r && r.text) || ('已跳到 ' + (task.agent || 'Agent')));
  } catch (e) {
    noticeText('跳转失败：' + String(e));
  }
}

const menu = el('div', 'menu');
menu.hidden = true;
document.body.append(menu);
function closeMenu() { menu.hidden = true; }
function menuItem(label, click) {
  const b = el('button', '', label);
  b.type = 'button';
  b.addEventListener('click', e => { e.stopPropagation(); closeMenu(); click(); });
  return b;
}
function openMenu(x, y, task) {
  menu.replaceChildren();
  if (task.sid) menu.append(menuItem('跳到 ' + (task.agent || 'Agent'), () => jumpTask(task)));
  menu.append(menuItem('复制任务文本', () => {
    try { navigator.clipboard.writeText(task.text || ''); noticeText('已复制任务文本'); }
    catch (_) { noticeText('复制失败'); }
  }));
  menu.append(menuItem('标记完成', () => markTask(task, 'done')));
  menu.append(menuItem('忽略这条', () => markTask(task, 'ignore')));
  menu.hidden = false;
  // body 被等比缩放后，菜单坐标要换算回 body 的 CSS 空间，尺寸按缩放还原。
  const z = appliedZoom || 1;
  const rect = menu.getBoundingClientRect();
  const w = rect.width / z;
  const h = rect.height / z;
  menu.style.left = Math.max(0, Math.min(x / z, document.body.clientWidth - w - 6)) + 'px';
  menu.style.top = Math.max(0, Math.min(y / z, document.body.clientHeight - h - 6)) + 'px';
}

function render() {
  const list = visibleTasks();
  $('head-count').textContent = list.length ? list.length + ' 条' : '';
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
    const title = el('strong', 'title', t.text || '');
    title.title = t.sid ? '点击跳到 ' + (t.agent || 'Agent') : (t.text || '');
    if (t.sid) {
      title.dataset.jump = '1';
      title.addEventListener('click', () => jumpTask(t));
    }
    const meta = el('p', 'meta');
    meta.append(el('span', 'st', t.status === 'waiting' ? '等你回复' : '进行中'));
    const rest = [' · ' + (t.agent || 'Agent'), t.project ? ' · ' + t.project : '', ' · ' + relTime(t.active_ts || t.ts)].join('');
    meta.append(document.createTextNode(rest));
    body.append(title, meta);
    row.append(body);
    const acts = el('div', 'acts');
    if (t.sid) acts.append(roundButton('↗', 'jump', '跳到 ' + (t.agent || 'Agent'), () => jumpTask(t)));
    acts.append(roundButton('✓', 'done', '标记完成', () => markTask(t, 'done')));
    row.append(acts);
    row.addEventListener('contextmenu', e => { e.preventDefault(); openMenu(e.clientX, e.clientY, t); });
    rows.append(row);
  });
  rows.scrollTop = Math.min(rows.scrollTop, Math.max(0, list.length - MAX_ROWS) * ROW_H);
  updateScrollInfo();
  const handled = tasks.filter(t => state.done[t.id] || state.ignored[t.id]).length;
  const restore = $('restore');
  restore.hidden = !handled;
  restore.textContent = handled ? '恢复 ' + handled + ' 条' : '';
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
  closeMenu();
  dragging = true;
  invoke('drag').then(async () => {
    dragging = false;
    if (hidden) { await expand(); return; }
    await layoutPanel(true);
  }).catch(err => { dragging = false; noticeText(String(err)); });
});

$('panel').addEventListener('mouseenter', () => clearTimeout(hideTimer));
$('panel').addEventListener('mouseleave', () => {
  if (!state.dock || state.pinned || dragging || hidden || !menu.hidden) return;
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
$('rows').addEventListener('scroll', updateScrollInfo);
document.addEventListener('click', closeMenu);
document.addEventListener('keydown', e => { if (e.key === 'Escape') closeMenu(); });
window.addEventListener('blur', closeMenu);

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
