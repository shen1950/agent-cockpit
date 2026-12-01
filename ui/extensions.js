/* 外部扩展（插件 / 技能 / MCP）管理。
   数据全部来自后端 extensions.rs：那里按宿主适配器扫各家的扩展目录与启用配置，
   前端只负责列出来、把点的那一下传回去。两类启停机制（改配置 / 移进隔离区）
   对界面是同一件事——「停用」和「还原」，具体走哪条由后端按扩展类型决定。 */
const EXT = {
  items: [],
  hosts: [],
  q: '',
  host: '',
  kind: '',
  state: '',
  loading: false,
  busy: new Set(),
};

const EXT_KIND_LABEL = { plugin: '插件', skill: '技能', mcp: 'MCP' };

function extStateOf(item) {
  if (item.quarantined) return 'off';
  return item.enabled ? 'on' : 'off';
}

async function loadExtensions(force = false) {
  if (EXT.loading) return;
  if (!force && EXT.items.length) return;
  EXT.loading = true;
  try {
    const r = await invoke('extensions_list');
    EXT.items = Array.isArray(r?.items) ? r.items : [];
    EXT.hosts = Array.isArray(r?.hosts) ? r.hosts : [];
  } catch (e) {
    toast(`读取扩展清单失败：${e?.message || e}`, false);
    EXT.items = [];
    EXT.hosts = [];
  } finally {
    EXT.loading = false;
    extLoadedAt = Date.now();
    if (S.view === 'ext') { ensureExtBar(); renderExtensions(); }
  }
}

/* 筛选条只在第一次（和手动重新扫描）时建：render() 每 4 秒叫一次，
   重建会把搜索框里的焦点和正在输入的内容一起清掉。 */
function ensureExtBar() {
  const bar = $('ext-bar');
  if (!bar || bar.dataset.built) return;
  bar.dataset.built = '1';
  bar.appendChild(extBar());
}

function extFiltered() {
  const q = EXT.q.trim().toLowerCase();
  return EXT.items.filter((it) => {
    if (EXT.host && it.host !== EXT.host) return false;
    if (EXT.kind && it.kind !== EXT.kind) return false;
    if (EXT.state && extStateOf(it) !== EXT.state) return false;
    if (q) {
      const hay = `${it.name} ${it.hostName} ${it.source} ${it.path} ${it.version}`.toLowerCase();
      if (!hay.includes(q)) return false;
    }
    return true;
  });
}

function extBar() {
  // 宿主下拉的值必须是后端主键 host（id），显示用 hostName；两者别混用，
  // 否则筛选会静默失配（名字一样但 id 不同时就筛不出东西）
  const hosts = [];
  const seen = new Set();
  for (const it of EXT.items) {
    if (seen.has(it.host)) continue;
    seen.add(it.host);
    hosts.push([it.host, it.hostName]);
  }
  hosts.sort((a, b) => a[1].localeCompare(b[1]));
  const hostSel = el('select', { id: 'ext-host', class: 'ext-sel' },
    el('option', { value: '' }, '全部宿主'),
    hosts.map(([v, label]) => el('option', { value: v }, label)));
  hostSel.value = EXT.host;
  hostSel.addEventListener('change', () => { EXT.host = hostSel.value; renderExtensions(); });

  const kindSel = el('select', { id: 'ext-kind', class: 'ext-sel' },
    el('option', { value: '' }, '全部类型'),
    Object.entries(EXT_KIND_LABEL).map(([v, t]) => el('option', { value: v }, t)));
  kindSel.value = EXT.kind;
  kindSel.addEventListener('change', () => { EXT.kind = kindSel.value; renderExtensions(); });

  const stateSel = el('select', { id: 'ext-state', class: 'ext-sel' },
    el('option', { value: '' }, '全部状态'),
    el('option', { value: 'on' }, '启用'),
    el('option', { value: 'off' }, '停用 / 已卸载'));
  stateSel.value = EXT.state;
  stateSel.addEventListener('change', () => { EXT.state = stateSel.value; renderExtensions(); });

  const q = el('input', { id: 'ext-q', class: 'ext-q', placeholder: '搜索名称 / 宿主 / 来源 / 路径',
    autocomplete: 'off', spellcheck: 'false' });
  q.value = EXT.q;
  q.addEventListener('input', () => { EXT.q = q.value; renderExtensions(); });

  return el('div', { class: 'extbar' }, q, kindSel, hostSel, stateSel);
}

function extRow(item) {
  const state = extStateOf(item);
  const cells = [
    el('td', { class: 'col-name' },
      el('div', { class: 'ext-name' }, item.name),
      item.detail ? el('div', { class: 'ext-detail', title: item.detail }, item.detail) : null),
    el('td', {}, EXT_KIND_LABEL[item.kind] || item.kind),
    el('td', {}, item.hostName),
    el('td', { class: 'mono' }, item.version || '—'),
    el('td', {},
      el('span', { class: `tag st-${state}` },
        item.quarantined ? (item.note || '已停用') : state === 'on' ? '启用' : '停用')),
    el('td', { class: 'col-num' }, fmtExtTime(item.installTime)),
    el('td', { class: 'col-num' }, item.sizeBytes ? fmtMb(item.sizeBytes) : '—'),
    el('td', { class: 'col-path', title: item.path }, item.path || '—'),
  ];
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
  cells.push(el('td', { class: 'col-act' }, el('div', { class: 'rowacts' }, acts)));

  const tr = el('tr', { class: `ext-row k-${item.kind}` }, ...cells);
  if (EXT.busy.has(item.id)) tr.classList.add('busy');
  return tr;
}

function fmtExtTime(sec) {
  if (!sec) return '—';
  const d = new Date(sec * 1000);
  const p = (n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

function fmtMb(bytes) {
  if (bytes > 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  if (bytes > 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${bytes} B`;
}

function renderExtensions() {
  const body = $('ext-body');
  if (!body) return;
  clear(body);
  const items = extFiltered();
  const on = EXT.items.filter((i) => extStateOf(i) === 'on').length;
  $('ext-count').textContent = `${EXT.items.length} 项 · 启用 ${on} · 停用 ${EXT.items.length - on}`;
  if (!EXT.items.length && !EXT.loading) {
    body.appendChild(el('tr', {}, el('td', { class: 'ext-empty', colspan: '9' },
      '没扫到任何扩展。宿主的插件/技能目录是空的，或者这个宿主还不支持。')));
    return;
  }
  if (!items.length) {
    body.appendChild(el('tr', {}, el('td', { class: 'ext-empty', colspan: '9' }, '当前筛选下没有匹配的扩展。')));
    return;
  }
  for (const it of items) body.appendChild(extRow(it));
}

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
  renderExtensions();
  try {
    const r = await invoke('extensions_action', { payload: { action, id, enable } });
    if (!r?.ok) throw new Error(r?.msg || '操作没有成功');
    toast(r.msg, true);
    await loadExtensions(true);
  } catch (e) {
    toast(String(e?.message || e), false);
    EXT.busy.delete(id);
    renderExtensions();
  }
}

let extWasOpen = false;

/* 这一页的数据不在 4 秒一轮的 state 里，得自己扫。
   但 render() 每 4 秒就把这个函数叫一次，无脑重扫会把后端压垮；
    筛选条重建还会让搜索框每 4 秒丢一次焦点。所以：
    只在**刚切进这一页**（和手动「重新扫描」）时扫，平时只重画表格。 */
function tickExtView() {
  if (S.view !== 'ext') { extWasOpen = false; return; }
  const entered = !extWasOpen;
  extWasOpen = true;
  ensureExtBar();
  renderExtensions();
  if ((entered || !EXT.items.length) && !EXT.loading) void loadExtensions(true);
}
