/* 外部扩展（插件 / 连接器 / MCP / 技能）。
   两个去处，刻意分开：
   1. **每个 Agent 自己的**（账号库页选中该 Agent 后，卡片上方那块「已装扩展」）——
      按 插件 / 连接器 / MCP / 技能 四类分开摆，因为它们的安装位置和开关都不一样。
   2. **公共的**（侧边栏「公共技能」页）——跨工具共享的技能（~/.agents/skills），
      不属于任何一个 Agent；扫到了但不归任何已登记 Agent 的扩展也放这里。
   数据由后端 extensions.rs 统一扫，前端只按 hostKind / common 分流。 */
const EXT = {
  items: [],
  loading: false,
  loaded: false,
  // 公共页的筛选
  q: '', kind: '', state: '',
  busy: new Set(),
};

const EXT_KIND_LABEL = { plugin: '插件', connector: '连接器', skill: '技能', mcp: 'MCP' };
const EXT_KIND_ORDER = ['plugin', 'connector', 'skill', 'mcp'];

/* 与后端 extensions.rs 的 host_kind() 保持一致：
   同一族的多个登记条目（antigravity / antigravity-ide）指向同一个安装 */
function extHostKind(appId) {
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
  if (EXT.loading || (!force && EXT.loaded)) return;
  EXT.loading = true;
  try {
    const r = await invoke('extensions_list');
    EXT.items = Array.isArray(r?.items) ? r.items : [];
    EXT.loaded = true;
  } catch (e) {
    toast(`读取扩展清单失败：${e?.message || e}`, false);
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
  }
  if (item.path) {
    acts.push(btn('打开', 'sm', () => invoke('action', {
      payload: { action: 'reveal_dir', dir: item.path },
    }).catch(() => null), item.quarantined ? '打开隔离区里这份副本' : '在资源管理器里打开所在文件夹'));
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
    el('td', {}, item.hostName),
    el('td', { class: 'mono' }, item.version || '—'),
    el('td', {}, el('span', { class: `tag st-${state}` },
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

function extGroup(kind, items, compact) {
  const head = el('div', { class: 'exg-head' },
    el('span', { class: 'exg-title' }, EXT_KIND_LABEL[kind] || kind),
    el('span', { class: 'exg-n' }, String(items.length)));
  const table = el('table', { class: 'tbl ext' },
    el('thead', {}, el('tr', {},
      el('th', { class: 'col-name' }, '名称'),
      el('th', { class: 'col-s' }, '宿主'),
      el('th', { class: 'col-m' }, '版本'),
      el('th', { class: 'col-s' }, '状态'),
      compact ? null : el('th', { class: 'col-num' }, '安装时间'),
      compact ? null : el('th', { class: 'col-num' }, '大小'),
      el('th', { class: 'col-path' }, '位置'),
      el('th', { class: 'col-act' }, ''))),
    el('tbody', {}, items.map((i) => extRow(i, compact))));
  return el('section', { class: `exg k-${kind}` }, head, table);
}

/* ---------------- 1. 每个 Agent 自己的扩展 ---------------- */

let extPanelSig = '';

/* 账号库页顶部那块。render() 每 4 秒叫一次，所以先算签名：
   宿主、条目集合、各自的启用/隔离状态都没变就整块不动，
   否则每次轮询都会把这一页顶部的滚动位置和正在点的按钮冲掉。 */
function renderAgentExtensions(app) {
  const host = $('agent-ext');
  if (!host) return;
  const kind = app ? extHostKind(app.id) : '';
  const mine = kind ? EXT.items.filter((i) => i.hostKind === kind) : [];
  const sig = `${app?.id || ''}|${kind}|${mine.map((i) => `${i.id}:${i.enabled ? 1 : 0}${i.quarantined ? 'q' : ''}`).join(',')}`;

  if (!kind) { host.hidden = true; return; }
  if (sig === extPanelSig) return;
  extPanelSig = sig;

  if (!mine.length) {
    // 扫完了还没有 → 整块不显示（大多数 Agent 都没装第三方扩展，
    // 挨个挂一句「没装」只是噪音）。还在扫就先留个占位。
    if (EXT.loaded) { host.hidden = true; return; }
    host.hidden = false;
    clear(host);
    host.appendChild(el('header', { class: 'panelhead' }, el('h2', {}, '已装扩展'),
      el('span', { class: 'sub' }, '正在扫描…')));
    return;
  }

  host.hidden = false;
  clear(host);
  host.appendChild(el('header', { class: 'panelhead' },
    el('h2', {}, '已装扩展'),
    el('span', { class: 'sub' }, `${mine.length} 项 · 按类型分`)));

  const grid = el('div', { class: 'exgrid' });
  for (const k of EXT_KIND_ORDER) {
    const list = mine.filter((i) => i.kind === k);
    if (list.length) grid.appendChild(extGroup(k, list, true));
  }
  host.appendChild(grid);
}

/* ---------------- 2. 公共技能与未归属扩展 ---------------- */

function ensureExtBar() {
  const bar = $('ext-bar');
  if (!bar || bar.dataset.built) return;
  bar.dataset.built = '1';

  const q = el('input', { id: 'ext-q', class: 'ext-q', placeholder: '搜索名称 / 来源 / 路径',
    autocomplete: 'off', spellcheck: 'false' });
  q.value = EXT.q;
  q.addEventListener('input', () => { EXT.q = q.value; renderExtensions(); });

  const kindSel = el('select', { id: 'ext-kind', class: 'ext-sel' },
    el('option', { value: '' }, '全部类型'),
    EXT_KIND_ORDER.map((k) => el('option', { value: k }, EXT_KIND_LABEL[k])));
  kindSel.value = EXT.kind;
  kindSel.addEventListener('change', () => { EXT.kind = kindSel.value; renderExtensions(); });

  const stateSel = el('select', { id: 'ext-state', class: 'ext-sel' },
    el('option', { value: '' }, '全部状态'),
    el('option', { value: 'on' }, '启用'),
    el('option', { value: 'off' }, '停用 / 已卸载'));
  stateSel.value = EXT.state;
  stateSel.addEventListener('change', () => { EXT.state = stateSel.value; renderExtensions(); });

  bar.appendChild(el('div', { class: 'extbar' }, q, kindSel, stateSel));
}

function extCommonItems() {
  const q = EXT.q.trim().toLowerCase();
  return EXT.items.filter((i) => {
    if (!i.common) return false;
    if (EXT.kind && i.kind !== EXT.kind) return false;
    if (EXT.state && extStateOf(i) !== EXT.state) return false;
    if (q && !`${i.name} ${i.source} ${i.path} ${i.version}`.toLowerCase().includes(q)) return false;
    return true;
  });
}

function tickExtView() {
  if (S.view !== 'ext') return;
  ensureExtBar();
  renderExtensions();
  if (!EXT.loaded) void ensureExtItems();
}

function renderExtensions() {
  const body = $('ext-body');
  if (!body) return;
  clear(body);
  const items = extCommonItems();
  const on = items.filter((i) => extStateOf(i) === 'on').length;
  $('ext-count').textContent = `${items.length} 项 · 启用 ${on}`;
  if (!EXT.loaded && EXT.loading) {
    body.appendChild(el('div', { class: 'ext-empty' }, '正在扫描…'));
    return;
  }
  if (!items.length) {
    body.appendChild(el('div', { class: 'ext-empty' },
      EXT.items.some((i) => i.common) ? '当前筛选下没有匹配的公共项。' : '没有公共技能，也没有未归属的扩展。'));
    return;
  }
  for (const k of EXT_KIND_ORDER) {
    const list = items.filter((i) => i.kind === k);
    if (list.length) body.appendChild(extGroup(k, list, false));
  }
}

/* ---------------- 操作 ---------------- */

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
