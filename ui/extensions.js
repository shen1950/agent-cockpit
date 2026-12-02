/* 外部扩展（插件 / 连接器 / MCP / 技能）。
   两个去处，刻意分开：
   1. **每个 Agent 自己的**（账号库页「接入本地网关」下面那块「已装扩展」）——
      用 插件 | 连接器 | MCP | 技能 标签页分开，每页默认只露 3 行。
   2. **公共的**（侧边栏「扩展管理」页）——不属于任何一个 Agent 的公共扩展。
      目前本机的公共源是跨工具共享技能（~/.agents/skills，驾驶舱与 agenthub/AgentFind
      共用）。公共扩展由各自的共享目录统一维护，这一页只读，不给启停/卸载。
   数据由后端 extensions.rs 统一扫，前端只按 hostKind / common 分流。 */

const EXT = {
  items: [],
  loading: false,
  loaded: false,
  // 后端由 host_kind 统一给出「哪个 Agent 属于哪个宿主族」，前端不再自己维护一份
  hostKinds: {},
  // 扫描时读不出来的宿主配置（解析失败/无权限），界面要能说出来而不是装作没装
  warnings: [],
  error: '',
  retryAt: 0,
  // 公共页：搜索词 + 当前标签
  q: '', commonTab: '',
  // Agent 页：标签 + 折叠 + 当前 Agent
  agentTab: '', agentExpand: false, agentApp: '',
  busy: new Set(),
};

const EXT_KIND_LABEL = { plugin: '插件', connector: '连接器', skill: '技能', mcp: 'MCP' };
/* 标签页顺序：插件 → 连接器 → MCP → 技能（与后端四类一致） */
const EXT_KIND_ORDER = ['plugin', 'connector', 'mcp', 'skill'];

/* Agent 页标签页默认只露这么多行，其余折起来——一屏能看完，又不至于把页面撑长 */
const EXT_ROW_LIMIT = 3;

/* 与后端 extensions.rs 的 host_kind() 保持一致：后端通过 extensions_list 的
   hostKinds 返回权威映射；这里留一份兜底，供 mock/旧后端响应使用。
   同一族的多个登记条目（antigravity / antigravity-ide）指向同一个安装 */
function extHostKind(appId) {
  if (EXT.hostKinds && EXT.hostKinds[appId]) return EXT.hostKinds[appId];
  return {
    'antigravity': 'antigravity', 'antigravity-ide': 'antigravity',
    'claude': 'claude', 'codex': 'codex',
    'workbuddy': 'workbuddy', 'workbuddy-intl': 'workbuddy',
    'cursor': 'vscode', 'windsurf': 'vscode', 'zed': 'vscode', 'kiro': 'vscode',
  }[appId] || '';
}

function extStateOf(item) {
  if (item.quarantined) return 'off';
  return item.enabled ? 'on' : 'off';
}

async function ensureExtItems(force = false) {
  if (EXT.loading) return;
  if (!force && EXT.loaded) return;
  // 失败后 30 秒内不自动重试：4 秒轮询会把一个坏掉的扫描变成重试风暴
  if (!force && EXT.retryAt && Date.now() < EXT.retryAt) return;
  EXT.loading = true;
  try {
    const r = await invoke('extensions_list');
    EXT.items = Array.isArray(r?.items) ? r.items : [];
    EXT.hostKinds = r?.hostKinds && typeof r.hostKinds === 'object' ? r.hostKinds : {};
    EXT.warnings = Array.isArray(r?.warnings) ? r.warnings : [];
    EXT.loaded = true;
    EXT.error = '';
    EXT.retryAt = 0;
  } catch (e) {
    EXT.error = String(e?.message || e);
    EXT.retryAt = Date.now() + 30000;
    toast(`读取扩展清单失败：${EXT.error}`, false);
  } finally {
    EXT.loading = false;
    if (S.data) render();
  }
}

/* ---------------- 共用的小件 ---------------- */

function fmtExtTime(sec) {
  if (!sec) return '—';
  const d = new Date(sec * 1000);
  const p = (n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

function fmtMb(bytes) {
  if (!bytes) return '—';
  if (bytes > 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  if (bytes > 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${bytes} B`;
}

/* 打开目录/定位配置文件。后端按 ID 找路径，前端不再传任意路径。 */
function extReveal(id) {
  invoke('extensions_action', { payload: { action: 'reveal', id } })
    .then((r) => { if (!r?.ok) toast(r?.msg || '打开失败', false); })
    .catch((e) => toast(String(e?.message || e), false));
}

function extActions(item) {
  const acts = [];
  if (item.quarantined) {
    acts.push(btn('还原', 'sm', () => extAct('restore', item.id)));
  } else {
    acts.push(btn(item.enabled ? '停用' : '启用', 'sm', () => extAct('toggle', item.id, !item.enabled),
      item.configBound ? '改的是宿主自己的启用配置' : '把目录移进隔离区，可随时还原'));
    if (item.removable) {
      acts.push(btn('卸载', 'danger sm', () => extAct('uninstall', item.id),
        '把目录移进隔离区，并从宿主配置里删掉登记（可还原）'));
    }
    // 更新还没实现：按钮置灰，避免每点一次弹一条红色错误
    const up = btn('更新', 'sm', () => {}, '检查并安装新版本（开发中：各宿主的版本源还没接）');
    up.disabled = true;
    acts.push(up);
  }
  if (item.path) {
    acts.push(btn('打开', 'sm', () => extReveal(item.id),
      item.quarantined ? '打开隔离区里这份副本' : '在资源管理器里打开所在文件夹'));
  }
  return el('div', { class: 'rowacts' }, acts);
}

function extRow(item, compact) {
  const state = extStateOf(item);
  const kids = [el('div', { class: 'ext-name' }, item.name)];
  if (item.detail) kids.push(el('div', { class: 'ext-detail', title: item.detail }, item.detail));
  else if (!compact) kids.push(el('div', { class: 'ext-detail' }, item.hostName));

  const cells = [
    el('td', { class: 'col-name' }, ...kids),
    el('td', { class: 'col-host' }, item.hostName),
    el('td', { class: 'mono col-m' }, item.version || '—'),
    el('td', { class: 'col-s' }, el('span', { class: `tag st-${state}` },
      item.quarantined ? (item.note || '已停用') : state === 'on' ? '启用' : '停用')),
  ];
  if (!compact) {
    cells.push(el('td', { class: 'col-num' }, fmtExtTime(item.installTime)));
    cells.push(el('td', { class: 'col-num' }, fmtMb(item.sizeBytes)));
  }
  cells.push(el('td', { class: 'col-path', title: item.path }, item.path || '—'));
  cells.push(el('td', { class: 'col-act' }, extActions(item)));
  const tr = el('tr', { class: `ext-row k-${item.kind}` }, ...cells);
  if (EXT.busy.has(item.id)) tr.classList.add('busy');
  return tr;
}

function extGroupTable(items, compact) {
  const head = el('tr', {},
    el('th', { class: 'col-name' }, '名称'),
    el('th', { class: 'col-host' }, '宿主'),
    el('th', { class: 'col-m' }, '版本'),
    el('th', { class: 'col-s' }, '状态'),
    compact ? null : el('th', { class: 'col-num' }, '安装时间'),
    compact ? null : el('th', { class: 'col-num' }, '大小'),
    el('th', { class: 'col-path' }, '位置'),
    el('th', { class: 'col-act' }, ''));
  const table = el('table', { class: 'tbl ext' },
    el('thead', {}, head),
    el('tbody', {}, items.map((i) => extRow(i, compact))));
  extResizeInit(table, `extw-${compact ? 'compact' : 'full'}`);
  return el('div', { class: 'tablewrap' }, table);
}

/* 每列允许拖到的最小宽度。名称/位置是「一定要看得见」的两列，给足；
   操作列要放得下四个按钮，也不能拖没。 */
function extColMin(th) {
  const c = th.className || '';
  if (c.includes('col-name')) return 150;
  if (c.includes('col-path')) return 150;
  if (c.includes('col-act')) return 240;
  if (c.includes('col-num')) return 96;
  if (c.includes('col-host') || c.includes('col-m')) return 80;
  return 56;
}

/* 列宽可拖，像资源管理器那样。拖某一列的右边缘时，把相邻的下一列一起反向补偿，
   总宽不变、表格不会被撑出横向滚动条。宽度按「紧凑/完整」两套记在 localStorage。
   存之前先按最小宽度筛一遍——被拖到快没的列不恢复，避免一坏就一直坏。 */
function extResizeInit(table, key) {
  const ths = [...table.querySelectorAll('thead th')];
  if (ths.length < 2) return;
  const mins = ths.map((th) => extColMin(th));
  let saved = null;
  try { saved = JSON.parse(localStorage.getItem(key) || 'null'); } catch (_) { saved = null; }
  if (Array.isArray(saved) && saved.length === ths.length
      && saved.every((w, i) => Number(w) >= mins[i])) {
    ths.forEach((th, i) => { th.style.width = `${Math.round(Number(saved[i]))}px`; });
  }
  ths.forEach((th, i) => {
    if (i >= ths.length - 1) return;      // 最后一列（操作）不拖
    const grip = el('span', { class: 'col-grip', title: '拖动调整这一列的宽度' });
    th.appendChild(grip);
    grip.addEventListener('pointerdown', (e) => {
      e.preventDefault();
      e.stopPropagation();
      const startX = e.clientX;
      const next = ths[i + 1];
      const w1 = th.getBoundingClientRect().width;
      const w2 = next.getBoundingClientRect().width;
      const total = w1 + w2;
      const lo1 = mins[i];
      const lo2 = mins[i + 1];
      grip.classList.add('on');
      document.body.classList.add('col-resizing');
      const move = (ev) => {
        const d = ev.clientX - startX;
        const n1 = Math.min(Math.max(lo1, Math.round(w1 + d)), Math.round(total - lo2));
        th.style.width = `${n1}px`;
        next.style.width = `${Math.round(total - n1)}px`;
      };
      const up = () => {
        removeEventListener('pointermove', move);
        removeEventListener('pointerup', up);
        grip.classList.remove('on');
        document.body.classList.remove('col-resizing');
        try {
          const widths = ths.map((t) => Math.round(t.getBoundingClientRect().width));
          // 拖完仍小于最小值的列不写回去（这种情况只可能来自别的列被拖没）
          if (widths.every((w, i) => w >= mins[i])) localStorage.setItem(key, JSON.stringify(widths));
          else localStorage.removeItem(key);
        } catch (_) { /* 存不下就下次重拖，不影响用 */ }
      };
      addEventListener('pointermove', move);
      addEventListener('pointerup', up);
    });
  });
}

/* 清掉记住的列宽，下一帧重画就回到默认。 */
function extResetWidths() {
  try {
    localStorage.removeItem('extw-compact');
    localStorage.removeItem('extw-full');
  } catch (_) {}
  rerenderAgentExt();
}

/* Agent 页标签内容：表格 + 底部工具条（重置列宽 + 展开/收起） */
function extTabBody(items, compact) {
  const shown = EXT.agentExpand ? items : items.slice(0, EXT_ROW_LIMIT);
  const wrap = el('div', { class: 'exttabbody' });
  if (!shown.length) {
    wrap.appendChild(el('div', { class: 'ext-empty' }, '这一类没有扩展。'));
    return wrap;
  }
  wrap.appendChild(extGroupTable(shown, compact));

  const foot = el('div', { class: 'ext-foot' },
    btn('重置列宽', 'sm', () => extResetWidths(),
      '把这一页的列宽恢复成默认'));
  if (items.length > EXT_ROW_LIMIT) {
    const rest = items.length - EXT_ROW_LIMIT;
    foot.appendChild(el('span', { class: 'sp' }));
    foot.appendChild(btn(EXT.agentExpand ? '收起，只留前 3 项' : `展开其余 ${rest} 项`, 'sm', () => {
      EXT.agentExpand = !EXT.agentExpand;
      rerenderAgentExt();
    }));
  }
  wrap.appendChild(foot);
  return wrap;
}

/* ---------------- 1. 每个 Agent 自己的扩展 ---------------- */

let extPanelSig = '';

function rerenderAgentExt() {
  renderAgentExtensions(S.data?.apps.find((a) => a.id === S.cur), true);
}

/* 账号库页「接入本地网关」下面那块。render() 每 4 秒叫一次，所以先算签名：
   宿主、标签、折叠状态、条目集合都没变就整块不动，否则每次轮询都会把滚动
   位置和正在点的按钮冲掉。 */
function renderAgentExtensions(app, force) {
  const host = $('agent-ext');
  if (!host) return;
  const kind = app ? extHostKind(app.id) : '';
  const mine = kind ? EXT.items.filter((i) => i.hostKind === kind) : [];

  if (!kind) {
    // 切到没有扩展宿主的 Agent 时面板隐藏；同时把签名作废——否则切回上一个
    // 有扩展的 Agent 时签名和离开时完全相同，会被下面的守卫当成「不用重画」，
    // 面板就一直 hidden（实测：WorkBuddy → Qoder CN → WorkBuddy 扩展区消失）。
    extPanelSig = '';
    host.hidden = true;
    return;
  }
  if (app?.id !== EXT.agentApp) { EXT.agentApp = app?.id || ''; EXT.agentTab = ''; }

  const counts = EXT_KIND_ORDER
    .map((k) => [k, mine.filter((i) => i.kind === k).length])
    .filter(([, n]) => n > 0);
  if (!counts.some(([k]) => k === EXT.agentTab)) EXT.agentTab = (counts[0] || [])[0] || '';

  const sig = `${EXT.agentApp}|${EXT.agentTab}|${EXT.agentExpand ? 1 : 0}|`
    + `${[...EXT.busy].sort().join(';')}|`
    + mine.map((i) => `${i.id}:${i.enabled ? 1 : 0}${i.quarantined ? 'q' : ''}`).join(',');
  if (!force && sig === extPanelSig) return;
  extPanelSig = sig;

  if (!mine.length) {
    // 扫完了还没有 → 整块不显示（大多数 Agent 都没装第三方扩展，
    // 挨个挂一句「没装」只是噪音）。还在扫就先留个占位。
    if (EXT.loaded) { host.hidden = true; return; }
    host.hidden = false;
    clear(host);
    host.appendChild(el('header', { class: 'panelhead' }, el('h2', {}, '已装扩展'),
      el('span', { class: 'sub' }, EXT.error ? `扫描失败：${EXT.error}` : '正在扫描…')));
    return;
  }

  host.hidden = false;
  clear(host);
  host.appendChild(el('header', { class: 'panelhead' },
    el('h2', {}, '已装扩展'),
    el('span', { class: 'sub' }, `${mine.length} 项 · ${EXT_KIND_LABEL[EXT.agentTab] || ''}`)));
  if (EXT.warnings.length) {
    host.appendChild(el('div', { class: 'ext-warn', title: EXT.warnings.join('\n') },
      `部分宿主读取异常：${EXT.warnings.join('；')}`));
  }

  host.appendChild(el('div', { class: 'extabs', role: 'tablist', aria: { label: '扩展类型' } },
    counts.map(([k, n]) => {
      const b = btn(`${EXT_KIND_LABEL[k]} ${n}`, EXT.agentTab === k ? 'sm on' : 'sm', () => {
        EXT.agentTab = k; EXT.agentExpand = false; rerenderAgentExt();
      });
      b.setAttribute('role', 'tab');
      b.setAttribute('aria-selected', String(EXT.agentTab === k));
      return b;
    })));

  host.appendChild(extTabBody(mine.filter((i) => i.kind === EXT.agentTab), true));
}

/* ---------------- 2. 扩展管理（公共扩展） ---------------- */

function ensureExtBar() {
  const bar = $('ext-bar');
  if (!bar || bar.dataset.built) return;
  bar.dataset.built = '1';

  const q = el('input', { id: 'ext-q', class: 'ext-q', placeholder: '搜索名称 / 描述 / 路径',
    autocomplete: 'off', spellcheck: 'false' });
  q.value = EXT.q;
  q.addEventListener('input', () => { EXT.q = q.value; renderExtensions(); });

  bar.appendChild(el('div', { class: 'extbar' }, q));
}

function extCommonItems() {
  const q = EXT.q.trim().toLowerCase();
  return EXT.items.filter((i) => {
    if (!i.common) return false;
    if (q) {
      const hay = `${i.name} ${i.detail || ''} ${i.source || ''} ${i.path || ''} ${i.version || ''}`.toLowerCase();
      if (!hay.includes(q)) return false;
    }
    return true;
  });
}

function extCommonRow(item) {
  const nameKids = [el('div', { class: 'ext-name', title: item.name }, item.name)];
  if (item.detail) nameKids.push(el('div', { class: 'ext-detail', title: item.detail }, item.detail));
  return el('tr', { class: `ext-row k-${item.kind}` },
    el('td', { class: 'col-name' }, ...nameKids),
    el('td', { class: 'mono col-m' }, item.version || '—'),
    el('td', { class: 'col-num' }, fmtMb(item.sizeBytes)),
    el('td', { class: 'col-num' }, fmtExtTime(item.installTime)),
    el('td', { class: 'col-path', title: item.path || '' }, item.path || '—'),
    el('td', { class: 'col-act' },
      el('div', { class: 'rowacts' },
        btn('打开', 'sm', () => extReveal(item.id), '在资源管理器里打开所在文件夹'))));
}

/* 公共页的表格：表头和数据行同一处生成，整张表放在普通 div 里。
   （以前把它塞进 index.html 的 <tbody>，非法嵌套导致列宽整张塌掉。） */
function extCommonTable(items) {
  return el('div', { class: 'tablewrap' },
    el('table', { class: 'tbl ext ext-common' },
      el('thead', {}, el('tr', {},
        el('th', { class: 'col-name' }, '名称'),
        el('th', { class: 'col-m' }, '版本'),
        el('th', { class: 'col-num' }, '大小'),
        el('th', { class: 'col-num' }, '安装时间'),
        el('th', { class: 'col-path' }, '位置'),
        el('th', { class: 'col-act' }, ''))),
      el('tbody', {}, items.map((i) => extCommonRow(i)))));
}

function tickExtView() {
  if (S.view !== 'ext') return;
  ensureExtBar();
  renderExtensions();
  if (!EXT.loaded) void ensureExtItems();
}

/* render() 每 4 秒调一次；数据与筛选都没变就整块不动，
   避免把正在悬停的行和刚滚动到的位置冲掉。 */
let extCommonSig = '';

function renderExtensions(force = false) {
  const body = $('ext-body');
  if (!body) return;
  const all = EXT.loaded ? extCommonItems() : [];
  const sig = `${EXT.loaded ? 1 : 0}|${EXT.q}|${EXT.commonTab}|${EXT.error}|${EXT.warnings.join('|')}|`
    + all.map((i) => `${i.id}:${i.name}:${i.installTime}:${i.sizeBytes}:${i.detail || ''}`).join(',');
  if (!force && sig === extCommonSig) return;
  extCommonSig = sig;

  clear(body);
  if (!EXT.loaded) {
    $('ext-count').textContent = EXT.error ? '扫描失败' : '正在扫描…';
    body.appendChild(el('div', { class: 'ext-empty' },
      EXT.error ? `扫描失败：${EXT.error}。稍后点右上角「重新扫描」重试。`
        : EXT.loading ? '正在扫描…' : '还没有扫描结果，点右上角「重新扫描」。'));
    return;
  }

  $('ext-count').textContent = EXT.q.trim() ? `筛出 ${all.length} 项` : `${all.length} 项`;
  if (!EXT.commonTab) {
    const total = EXT.items.filter((i) => i.common);
    EXT.commonTab = EXT_KIND_ORDER.find((k) => total.some((i) => i.kind === k)) || 'skill';
  }

  if (EXT.warnings.length) {
    body.appendChild(el('div', { class: 'ext-warn', title: EXT.warnings.join('\n') },
      `部分宿主读取异常：${EXT.warnings.join('；')}`));
  }

  const counts = EXT_KIND_ORDER.map((k) => [k, all.filter((i) => i.kind === k).length]);
  body.appendChild(el('div', { class: 'extabs', role: 'tablist', aria: { label: '扩展类型' } },
    counts.map(([k, n]) => {
      const b = btn(`${EXT_KIND_LABEL[k]} ${n}`, EXT.commonTab === k ? 'sm on' : 'sm', () => {
        EXT.commonTab = k; renderExtensions(true);
      });
      b.setAttribute('role', 'tab');
      b.setAttribute('aria-selected', String(EXT.commonTab === k));
      return b;
    })));

  const shown = all.filter((i) => i.kind === EXT.commonTab);
  if (!shown.length) {
    body.appendChild(el('div', { class: 'ext-empty' },
      EXT.q.trim()
        ? '当前搜索下这一类没有匹配项。'
        : '这一类还没有公共扩展。各 Agent 自己装的扩展，在左边选中该 Agent 后的账号库页顶部看。'));
    return;
  }
  body.appendChild(extCommonTable(shown));
}

/* ---------------- 操作（Agent 页） ---------------- */

async function extAct(action, id, enable = true) {
  if (EXT.busy.has(id)) return;
  const item = EXT.items.find((i) => i.id === id);
  if (action === 'uninstall' && !await askConfirm(
    `卸载「${item?.name || id}」？\n\n原目录会移进驾驶舱隔离区（可还原），宿主配置里的登记会删掉。`,
    { title: '卸载扩展', okText: '卸载' })) return;
  if (action === 'toggle' && enable === false && !await askConfirm(
    `停用「${item?.name || id}」？\n\n宿主下次启动后就不再加载它，随时可以还原。`
    + (item?.configBound ? '\n\n这一项改的是宿主自己的配置文件（写前会自动备份）。宿主正在运行时可能把它再写回去，改完建议重启一次宿主。' : ''),
    { title: '停用扩展', okText: '停用' })) return;
  EXT.busy.add(id);
  if (S.data) render();
  try {
    const r = await invoke('extensions_action', { payload: { action, id, enable } });
    if (!r?.ok) throw new Error(r?.msg || '操作没有成功');
    toast(r.msg, true);
    EXT.busy.delete(id);
    await ensureExtItems(true);
  } catch (e) {
    toast(String(e?.message || e), false);
    EXT.busy.delete(id);
    if (S.data) render();
  }
}
