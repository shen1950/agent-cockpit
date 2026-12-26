/* 用极简本地 DOM 桩在纯 Node 中驱动 wb-free-quota.js：额度块积分包组 + 卡片表面行 + 查看明细弹窗（不启动任何浏览器） */
const { test } = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');

class MiniEl {
  constructor(tag) {
    this.tagName = String(tag).toUpperCase();
    this.className = '';
    this._nodes = [];
    this.parentNode = null;
    this.dataset = {};
    this.attrs = {};
    this.listeners = {};
    this.disabled = false;
    this.title = '';
    this.style = {};
    this.hidden = false;
    this.scrollTop = 0;
  }
  get children() { return this._nodes.filter((n) => n.nodeType !== 3); }
  get classList() {
    const self = this;
    const parts = () => self.className.split(/\s+/).filter(Boolean);
    return {
      contains: (c) => parts().includes(c),
      add: (...cs) => { self.className = [...new Set([...parts(), ...cs])].join(' '); },
      toggle: (c, on) => {
        const has = parts().includes(c);
        if (on === undefined ? !has : on) { if (!has) self.className = [...parts(), c].join(' '); }
        else if (has) self.className = parts().filter((x) => x !== c).join(' ');
      },
    };
  }
  get textContent() { return this._nodes.map((c) => c.textContent).join(''); }
  set textContent(v) { this.replaceChildren({ nodeType: 3, textContent: String(v), parentNode: null }); }
  setAttribute(k, v) { this.attrs[k] = String(v); }
  getAttribute(k) {
    if (k.startsWith('data-')) {
      const dk = k.slice(5).replace(/-([a-z])/g, (_, c) => c.toUpperCase());
      return this.dataset[dk] !== undefined ? this.dataset[dk] : (this.attrs[k] || null);
    }
    return this.attrs[k] || null;
  }
  appendChild(c) {
    if (c.parentNode && c.parentNode._nodes) c.parentNode.removeChild(c);
    c.parentNode = this;
    this._nodes.push(c);
    return c;
  }
  removeChild(c) {
    const i = this._nodes.indexOf(c);
    if (i >= 0) this._nodes.splice(i, 1);
    c.parentNode = null;
    return c;
  }
  replaceChild(n, o) {
    const i = this._nodes.indexOf(o);
    if (i >= 0) { this._nodes[i] = n; n.parentNode = this; o.parentNode = null; }
    return o;
  }
  remove() { if (this.parentNode) this.parentNode.removeChild(this); }
  insertBefore(c, ref) {
    if (c.parentNode && c.parentNode._nodes) c.parentNode.removeChild(c);
    c.parentNode = this;
    const i = ref ? this._nodes.indexOf(ref) : -1;
    if (i < 0) this._nodes.push(c);
    else this._nodes.splice(i, 0, c);
    return c;
  }
  replaceChildren(...cs) {
    for (const c of this._nodes) c.parentNode = null;
    this._nodes = [];
    for (const c of cs) this.appendChild(c);
  }
  addEventListener(type, fn) { (this.listeners[type] ||= []).push(fn); }
  click() {
    if (this.disabled) return;
    let stopped = false;
    const ev = { target: this, key: '', preventDefault() {}, stopPropagation() { stopped = true; } };
    let cur = this;
    while (cur) {
      for (const fn of (cur.listeners.click || []).slice()) fn(ev);
      if (stopped) break;
      cur = cur.parentNode;
    }
  }
  closest(sel) {
    let cur = this;
    while (cur) {
      if (matchesSimple(cur, sel)) return cur;
      cur = cur.parentNode;
    }
    return null;
  }
  allDesc() {
    const out = [];
    const walk = (n) => { for (const c of n.children) { out.push(c); walk(c); } };
    walk(this);
    return out;
  }
  querySelectorAll(sel) {
    const groups = sel.split(',').map((s) => s.trim()).filter(Boolean);
    return this.allDesc().filter((n) => groups.some((g) => matchSelector(this, n, g)));
  }
  querySelector(sel) { return this.querySelectorAll(sel)[0] || null; }
}

function matchesSimple(n, sel) {
  if (sel === 'button') return n.tagName === 'BUTTON';
  if (sel.startsWith('.')) return n.classList.contains(sel.slice(1));
  return n.tagName === sel.toUpperCase();
}
function matchPart(n, part) {
  const tagM = part.match(/^([a-zA-Z0-9_-]+|\*)/);
  if (tagM && tagM[1] !== '*' && n.tagName !== tagM[1].toUpperCase()) return false;
  const clsRe = /\.([a-zA-Z0-9_-]+)/g;
  let m;
  while ((m = clsRe.exec(part))) if (!n.classList.contains(m[1])) return false;
  const attrRe = /\[data-app="([^"]+)"\]/g;
  while ((m = attrRe.exec(part))) if (n.getAttribute('data-app') !== m[1]) return false;
  return true;
}
function matchSelector(scope, node, sel) {
  if (sel.startsWith(':scope > ')) return node.parentNode === scope && matchPart(node, sel.slice(9));
  const parts = sel.trim().split(/\s+/);
  if (!matchPart(node, parts[parts.length - 1])) return false;
  let cur = node.parentNode;
  for (let i = parts.length - 2; i >= 0; i--) {
    while (cur && !matchPart(cur, parts[i])) cur = cur.parentNode;
    if (!cur) return false;
    cur = cur.parentNode;
  }
  return true;
}

function makeSummary(used, opts = {}) {
  const ds = new Date(); ds.setHours(23, 59, 0, 0);
  const w = {
    pct: 100, remain_pct: 0, reset_ts: Math.floor(ds.getTime() / 1000),
    reset_iso: '2026-12-25 23:59', reset_pill: '23:59 重置', reset_hm: '23:59', start_text: '12-25 19:00',
    start_full: '2026-12-25 19:00', depleted_full: '2026-12-25 20:30',
    used, orig: used, ocr_ok: opts.origOk !== false, est_total: used, total: used, est_rem: 0,
    window_hours_label: '5小时额度', is_hit: true,
  };
  return {
    today_orig: used, models: [
      { id: 'kimi-k3.2-flash', name: 'Kimi-K3.2-Flash', is_free_now: true, until_ts: Date.now() + 2 * 86400e3, until_text: '2026-12-26 20:00',
        days_counted: 2, total_orig: 129.73, win: w,
        past_windows: [
          { reset_ts: 100, reset_iso: '2026-12-24 18:10', start_full: '2026-12-24 13:10', orig: 39.16, used: 39.16, total: 64.2, max_pct: 61, window_hours_label: '5小时额度' },
        ] },
      { id: 'deepseek-v4.1-flash', name: 'DeepSeek-V4.1-Flash', is_free_now: true, until_ts: Date.now() + 7 * 86400e3, until_text: '2027-01-01 00:00',
        days_counted: 21, total_orig: 506.17,
        win: { pct: 43, remain_pct: 57, reset_ts: w.reset_ts, reset_iso: '2026-12-25 23:59', start_full: '2026-12-24 21:27', used: 24.41, ocr_ok: true, total: 56.8, window_hours_label: '24小时额度', is_hit: false },
        past_windows: [
          { reset_ts: 200, reset_iso: '2026-12-22 21:13', start_full: '2026-12-21 21:13', orig: 48.83, used: 48.83, total: 48.83, max_pct: 100, window_hours_label: '24小时额度' },
          { reset_ts: 201, reset_iso: '2026-12-21 19:01', start_full: '2026-12-20 19:01', orig: 54.5, used: 54.5, total: 66.5, max_pct: 82, window_hours_label: '24小时额度' },
        ] },
      { id: 'hy4.1-flash', name: 'Hy4.1 flash', is_free_now: true, until_text: '2027-02-01 00:00', win: null, past_windows: [] },
      { id: 'hy4flash-free', name: 'Hy4 flash', is_free_now: true, until_text: '2027-02-01 00:00', win: null, past_windows: [] },
    ],
  };
}

// ---- DOM 桩：详情浮窗（#imodal/#im-body）+ 卡片列表（#cards） ----
const imodal = new MiniEl('div'); imodal.className = 'modal blur'; imodal.hidden = true;
const imBody = new MiniEl('div'); imBody.className = 'setbody'; imBody.setAttribute('id', 'im-body');
const imTitle = new MiniEl('h3'); imTitle.setAttribute('id', 'im-title');
const cardsHost = new MiniEl('div'); cardsHost.setAttribute('id', 'cards');
const body = new MiniEl('body');
const docListeners = {};

function stubRenderDetail() {
  const d = global.S.detail;
  if (!d) return;
  const inst = global.S.data.instances.find((i) => i.app === d.app && i.name === d.name);
  if (!inst) return;
  imTitle.textContent = `${inst.app_name || inst.app} / ${d.name}`;
  imBody.replaceChildren();
  const panel = new MiniEl('section');
  panel.className = 'panel';
  const h2 = new MiniEl('h2');
  h2.textContent = d.sec === 'quota' ? '额度与用量' : '账号概览';
  panel.appendChild(h2);
  if (d.sec === 'quota') {
    const qpanel = new MiniEl('div'); qpanel.className = 'qpanel';
    const plan = new MiniEl('div'); plan.className = 'qplan'; plan.textContent = '订阅类型';
    qpanel.appendChild(plan);
    const qsum = new MiniEl('div'); qsum.className = 'qsum'; qsum.textContent = '总剩余 845.41 积分';
    qpanel.appendChild(qsum);
    const qgroup = new MiniEl('div'); qgroup.className = 'qgroup'; qgroup.textContent = '平台奖励积分 已用 0.07 / 760 积分';
    qpanel.appendChild(qgroup);
    const add = new MiniEl('div'); add.className = 'qgadd'; add.textContent = '＋ 添加积分包';
    qpanel.appendChild(add);
    const usage = new MiniEl('div'); usage.className = 'usage-trend'; usage.textContent = '用量统计';
    qpanel.appendChild(usage);
    panel.appendChild(qpanel);
  }
  imBody.appendChild(panel);
}
function stubCloseDetailNow() {
  global.S.detail = null;
  imodal.hidden = true;
}
function stubRenderCards() {
  // 模拟 app.js renderCards：每张卡重建 top + quota.jump + acts
  cardsHost.replaceChildren();
  for (const inst of global.S.data.instances) {
    if (!['workbuddy-intl', 'workbuddy', 'qoder'].includes(inst.app)) continue;
    const card = new MiniEl('div');
    card.className = 'card';
    card.dataset.app = inst.app; card.dataset.name = inst.name;
    card.__opened = 0;
    card.addEventListener('click', (e) => { if (!e.target.closest('button')) card.__opened++; });
    const top = new MiniEl('div'); top.className = 'top'; top.textContent = inst.name;
    const qbox = new MiniEl('div'); qbox.className = 'quota jump'; qbox.textContent = '总剩余 845.41 积分';
    card.__jumped = 0;
    qbox.addEventListener('click', (e) => { e.stopPropagation(); if (!e.target.closest('button')) card.__jumped++; });
    const stamp = new MiniEl('div'); stamp.className = 'stamp'; stamp.textContent = '上次读取 16:00';
    qbox.appendChild(stamp);
    const acts = new MiniEl('div'); acts.className = 'acts'; acts.textContent = '打开窗口 刷新额度';
    card.appendChild(top); card.appendChild(qbox); card.appendChild(acts);
    cardsHost.appendChild(card);
  }
}

global.document = {
  body,
  createElement: (t) => new MiniEl(t),
  createTextNode: (t) => ({ nodeType: 3, textContent: String(t), parentNode: null }),
  getElementById: (id) => ({ 'im-body': imBody, imodal, 'im-title': imTitle, cards: cardsHost }[id] || null),
  querySelector: (sel) => {
    if (sel === '#im-body > section.panel') return imBody.children.find((c) => c.classList.contains('panel')) || null;
    if (sel.startsWith('#im-body ')) return imBody.querySelector(sel.slice(9));
    return body.querySelector(sel) || cardsHost.querySelector(sel) || imBody.querySelector(sel) || null;
  },
  querySelectorAll: (sel) => {
    if (sel.startsWith('#im-body ')) return imBody.querySelectorAll(sel.slice(9));
    return [...body.querySelectorAll(sel), ...cardsHost.querySelectorAll(sel)];
  },
  addEventListener: (type, fn) => { (docListeners[type] ||= []).push(fn); },
  removeEventListener: (type, fn) => { docListeners[type] = (docListeners[type] || []).filter((f) => f !== fn); },
};
global.MutationObserver = class { constructor(cb) { this.cb = cb; } observe() {} };
const realSetInterval = global.setInterval;
const realSetTimeout = global.setTimeout;
global.setInterval = () => 1;
global.setTimeout = () => 1;

const snapData = {
  ok: true, today: '2026-12-25',
  apps: {
    'workbuddy-intl': { current_uid: 'uA', by_uid: { uA: makeSummary(21.97), uB: makeSummary(5.5), '': makeSummary(21.97) } },
    workbuddy: { current_uid: 'uC', by_uid: { uC: makeSummary(0, { origOk: false, paidOther: 92.41 }), '': makeSummary(0, { origOk: false, paidOther: 92.41 }) } },
    qoder: { current_uid: 'q1', by_uid: { q1: makeSummary(9.9) } },
  },
};
let invokeCalls = 0;
global.invoke = (cmd) => { if (cmd === 'wb_free_quota_snapshot') invokeCalls++; return Promise.resolve(JSON.parse(JSON.stringify(snapData))); };
global.S = {
  detail: null,
  data: {
    instances: [
      { app: 'workbuddy-intl', app_name: 'WorkBuddy AI', name: 'A号', quota: { user_id: 'uA' } },
      { app: 'workbuddy-intl', app_name: 'WorkBuddy AI', name: 'B号', quota: { user_id: 'uB' } },
      { app: 'workbuddy', app_name: 'WorkBuddy', name: '国内号', quota: { user_id: 'uC' } },
      { app: 'qoder', app_name: 'Qoder', name: '非 WB', quota: { user_id: 'q1' } },
    ],
  },
};
global.renderDetail = stubRenderDetail;
global.closeDetailNow = stubCloseDetailNow;
global.renderCards = stubRenderCards;

const modulePath = path.join(__dirname, '..', 'ui', 'wb-free-quota.js');
require(modulePath);
global.setInterval = realSetInterval;
global.setTimeout = realSetTimeout;
const W = globalThis.WbFreeQuota;

function openQuota(app, name) {
  S.detail = { app, name, sec: 'quota' };
  imodal.hidden = false;
  renderDetail();
}
function panelEl() { return document.querySelector('#im-body > section.panel'); }
function boxEl() { return panelEl() ? panelEl().querySelector('.wb-free-box') : null; }
function cardOf(name) { return [...cardsHost.children].find((c) => c.dataset.name === name); }

test('额度块：去掉外层壳与白卡，每个模型直接是与平台奖励积分同级版式的 .qgroup', async () => {
  openQuota('workbuddy-intl', 'A号');
  await new Promise((r) => realSetTimeout(r, 20));
  const panel = panelEl();
  const qpanel = panel.querySelector(':scope > .qpanel');
  const box = boxEl();
  assert.ok(box && box.parentNode === qpanel, '锚点容器在 .qpanel 内');
  assert.ok(!box.classList.contains('qgroup'), '锚点容器自身不是 qgroup（无外壳框）');
  assert.ok(!box.classList.contains('wb-free-group'));
  const kids = qpanel.children;
  const gi = kids.findIndex((c) => c.classList.contains('qgroup'));
  const ai = kids.indexOf(box);
  const addIdx = kids.findIndex((c) => c.classList.contains('qgadd'));
  assert.equal(ai, gi + 1, '锚点紧跟最后一个原生 qgroup 之后');
  assert.ok(ai < addIdx, '排在 ＋添加积分包 之前');

  const groups = box.children;
  assert.equal(groups.length, 4, '四个限免模型各一个 .qgroup');
  for (const g of groups) {
    assert.ok(g.classList.contains('qgroup') && g.classList.contains('wb-free-group'));
    assert.ok(!g.querySelector('.qgitem'), '内部不得再有白卡 .qgitem');
    const head = g.querySelector('.qghead');
    assert.ok(head, '直接子级 qghead');
    assert.ok(head.querySelector('.qgname'), 'qgname 标题');
    assert.ok(head.querySelector('.qgwhen'), 'qgwhen 重置时间+药丸');
    assert.ok(head.querySelector('.qgstat'), '右侧 qgstat 已用/剩余');
    assert.ok(g.querySelector('.cbar'), '原生 cbar 进度条');
    assert.ok(g.querySelector('.qgfoot .qgcount'), '底行左侧 qgcount');
    assert.ok(g.querySelector('.qgfoot .btn'), '底行右侧按钮');
  }

  const g0 = groups[0];
  assert.equal(g0.querySelector('.qgname').textContent, 'Kimi-K3.2-Flash▪5h额度');
  const when = g0.querySelector('.qgwhen');
  assert.match(when.textContent, /^重置时间 \d{4}-\d{2}-\d{2} \d{2}:\d{2}/);
  assert.ok(when.querySelector('em'), '药丸是 em 元素（与原生 .qgwhen em 一致）');
  assert.match(when.querySelector('em').textContent, /重置/);
  assert.equal(g0.querySelector('.qgstat').textContent, '已用 21.97 / 21.97 积分\u3000剩余 0%');
  assert.equal(g0.querySelector('.qgfoot .qgcount').textContent, '限免至 12-26 20:00');
  assert.equal(g0.querySelector('.qgfoot .btn').textContent, '查看明细 ›');
  assert.doesNotMatch(box.textContent, /按各模型额度窗口统计|昨天|今天已用|已触顶|窗口待用/);

  S.detail.sec = 'info'; renderDetail();
  assert.ok(!panelEl().querySelector('.wb-free-box'));
  S.detail.sec = 'quota'; renderDetail();
  assert.ok(boxEl());
  openQuota('workbuddy-intl', 'B号');
  assert.match(boxEl().textContent, /已用 5\.50 \/ 5\.50 积分/);
  openQuota('qoder', '非 WB');
  assert.ok(!panelEl().querySelector('.wb-free-box'));
});

test('卡片表面：原生 .credits > .credit 三行结构，无窗口模型默认收起、可展开收起', () => {
  openQuota('workbuddy-intl', 'A号');
  S.detail = null; imodal.hidden = true;
  renderCards();
  W.refreshAll();
  const cardA = cardOf('A号');
  const qboxA = cardA.querySelector(':scope > .quota.jump');
  const boxA = qboxA.querySelector(':scope > .wb-free-card');
  assert.ok(boxA && boxA.classList.contains('credits'), '容器复用原生 .credits');
  assert.equal(cardA.children.length, 3, '不破坏卡片三行 subgrid');
  assert.equal(qboxA.children.indexOf(boxA), qboxA.children.length - 2, '在 .stamp 之前');

  let items = boxA.querySelectorAll('.credit');
  assert.equal(items.length, 2, '默认只展开有活跃窗口的模型（Kimi/DeepSeek），Hy4.1/Hy4 收起');
  const it0 = items[0];
  assert.equal(it0.querySelector('.row .clab').textContent, 'Kimi-K3.2-Flash▪5h额度');
  assert.match(it0.querySelector('.row .cleft').textContent, /^剩 .+（.+）$/);
  assert.ok(it0.querySelector('.row .exp'), '第一行右侧有重置药丸');
  assert.match(it0.querySelector('.row .cval').textContent, /^已用 21\.97 \/ 21\.97 积分$/);
  assert.ok(it0.querySelector('.cbar b'), '第三行是原生 cbar 进度条');

  const moreBtn = boxA.querySelector('.wbf-cmore');
  assert.ok(moreBtn && moreBtn.textContent === '还有 2 个 ›');
  moreBtn.click();
  items = boxA.querySelectorAll('.credit');
  assert.equal(items.length, 4, '展开后显示全部 4 个');
  assert.match(items[2].textContent, /Hy4\.1 模型·限免额度/);
  assert.match(items[3].textContent, /Hy4 模型·限免额度/);
  // 点「还有 N 个 ›」按钮不应触发跳转
  assert.equal(cardA.__jumped, 0, '点展开按钮只展开不跳转');
  boxA.querySelector('.wbf-cmore').click();
  assert.equal(boxA.querySelectorAll('.credit').length, 2, '收起后恢复 2 个');
  assert.equal(cardA.__jumped, 0, '点收起按钮也不跳转');

  // 单击限免行本体 → 冒泡到 .quota.jump，触发原生跳「额度与用量」，且不再冒泡到卡片自身设置
  boxA.querySelectorAll('.credit')[0].querySelector('.clab').click();
  assert.equal(cardA.__jumped, 1, '单击卡片表面限免行应跳转到额度与用量');
  assert.equal(cardA.__opened, 0, '跳转不应同时打开账号设置首页');

  assert.ok(cardOf('B号').querySelector('.quota.jump').querySelector('.wb-free-card'));
  assert.ok(!cardOf('非 WB').querySelector('.wb-free-card'));
});

test('查看明细：有效期内与已过期同版式照抄原生 .qitem，口径说明分 6 行', () => {
  openQuota('workbuddy-intl', 'A号');
  const box = boxEl();
  const btns = box.allDesc().filter((n) => n.tagName === 'BUTTON' && n.textContent === '查看明细 ›');
  assert.equal(btns.length, 4);
  btns[0].click(); // Kimi
  const modal = body.children.find((n) => n.classList.contains('wbf-qmodal'));
  assert.ok(modal);
  const dlg = modal.querySelector('.dialog');
  assert.equal(dlg.querySelector('h3').textContent, 'Kimi-K3.2-Flash 限免明细');
  const tabs = dlg.querySelectorAll('.qtab');
  assert.equal(tabs.length, 2);
  assert.match(tabs[0].textContent, /有效期内 1/);
  assert.match(tabs[1].textContent, /已过期 1/);

  const it = dlg.querySelector('.qitem');
  assert.equal(it.querySelector('b').textContent, 'Kimi-K3.2-Flash·5小时额度');
  // 标题后面不再有 12-25 16:16 之类 tag
  assert.equal(it.querySelector('.qitop').children.filter((c) => c.classList.contains('qtag')).length, 0);
  assert.equal(it.querySelector('.qtag-grant').textContent, '2026-12-25 19:00 使用');
  const mid = it.querySelector('.qimid');
  assert.match(mid.querySelector('.qexp').textContent, /重置时间 2026-12-25 23:59/);
  assert.match(mid.querySelector('.qexp').textContent, /耗尽时间 2026-12-25 20:30/);
  assert.match(mid.querySelector('.exp').textContent, /重置/);
  assert.equal(mid.querySelector('.qistat').textContent, '已用 21.97 / 21.97 积分');
  assert.ok(mid.querySelector('.qistat .wbf-tot.wbf-tot-solid'), '总额画实线 wbf-tot-solid');
  assert.ok(it.querySelector('.cbar'));
  assert.doesNotMatch(it.textContent, /官方已用|已用完|最高用到/);
  assert.match(dlg.querySelector('.qsumline').textContent, /当前窗口 1 个/);
  assert.match(dlg.querySelector('.qsumline .qscope').textContent, /逐笔明细：本地会话日志统计/);

  // 已过期页签：结构完全一致，药丸写「已过期」，未扣光窗口不显示耗尽时间
  tabs[1].click();
  const modal2 = body.children.find((n) => n.classList.contains('wbf-qmodal'));
  const deadItem = modal2.querySelector('.qitem');
  assert.equal(deadItem.querySelector('b').textContent, 'Kimi-K3.2-Flash·5小时额度');
  assert.equal(deadItem.querySelector('.qtag-grant').textContent, '2026-12-24 13:10 使用');
  assert.match(deadItem.querySelector('.qexp').textContent, /重置时间 2026-12-24 18:10/);
  assert.doesNotMatch(deadItem.querySelector('.qexp').textContent, /耗尽时间/);
  assert.equal(deadItem.querySelector('.qimid .exp').textContent, '已过期');
  assert.equal(deadItem.querySelector('.qistat').textContent, '已用 39.16 / 64.20 积分');
  assert.doesNotMatch(deadItem.textContent, /已用完|最高用到/);

  // 口径说明分条分行，不再是一整段坨在一起
  const fm = modal2.querySelector('.wbf-formula');
  assert.ok(fm, '条目下方应有公式行 .wbf-formula');
  assert.match(fm.textContent, /本轮总额度 .* ➗ .*% = .*积分/);
  const wb = modal2.querySelector('.wbf-qm-body');
  const wkids = wb.children;
  assert.ok(wkids.findIndex((n) => n.classList.contains('qitems')) < wkids.findIndex((n) => n.classList.contains('wbf-formula')), '公式行在条目列表下方');
  assert.ok(wkids.findIndex((n) => n.classList.contains('wbf-formula')) < wkids.findIndex((n) => n.classList.contains('wbf-qm-foot')), '公式行在口径说明上方');
  const footRows = modal2.querySelectorAll('.wbf-foot-row');
  assert.equal(footRows.length, 6);
  assert.match(footRows[0].textContent, /^已用积分：/);
  assert.match(footRows[3].textContent, /^耗尽时间：/);
  for (const r of footRows) assert.ok(!r.textContent.includes('；'), '每行一条，不用分号串成一长段');

  modal2.querySelector('.dialogfoot .btn').click();
  assert.ok(!body.children.some((n) => n.classList.contains('wbf-qmodal')), '关闭应移除弹窗');
});

test('关详情浮窗：限免行与明细弹窗一并清理', () => {
  openQuota('workbuddy-intl', 'A号');
  boxEl().allDesc().filter((n) => n.tagName === 'BUTTON' && n.textContent === '查看明细 ›')[0].click();
  assert.ok(body.children.some((n) => n.classList.contains('wbf-qmodal')));
  closeDetailNow();
  assert.ok(!body.children.some((n) => n.classList.contains('wbf-qmodal')));
  assert.ok(!imBody.querySelector('.wb-free-box'));
});
