/* Whole-machine local usage/requests, with gateway telemetry kept as a separate diagnostic view. */
(function (root) {
  'use strict';
  const known = n => typeof n === 'number' && Number.isFinite(n) && n >= 0;
  const labels = { in_progress: '来源记录中', completed: '完成', failed: '失败', cancelled: '已取消', interrupted: '已中断', recorded: '状态未记录', unfinished: '结束未记录', unverified: '响应结束·未核验' };
  const number = n => known(n) ? n.toLocaleString('zh-CN', { maximumFractionDigits: 2 }) : '未记录';
  const seconds = ms => known(ms) ? `${(ms / 1000).toFixed(2)} 秒` : '未记录';
  const dollars = value => known(value) ? `$${value.toFixed(value < .01 ? 6 : value < 1 ? 4 : 2)}` : '未计';
  function cacheRate(row) {
    const read = row.cache_read_tokens, input = row.uncached_input_tokens;
    return known(read) && known(input) && read + input > 0 ? read / (read + input) : null;
  }
  const gatewaySnapshot = snapshot => snapshot?.gateway ?? (snapshot?.scope === 'machine' ? null : snapshot);
  function gatewayCoverage(snapshot) {
    const data = gatewaySnapshot(snapshot);
    if (!data?.available) return '';
    const limit = known(data.retention_limit) ? `本次启动最多保留最近 ${number(data.retention_limit)} 条已结束调用。` : '';
    const omitted = data.omitted > 0 ? `本次启动有 ${number(data.omitted)} 次调用因同时监测的请求达到上限而未记录。速度均值仅覆盖已记录样本。` : '';
    return limit + omitted;
  }
  function matchesApp(filter, app) {
    return !filter || (Array.isArray(filter) ? !filter.length || filter.includes(app) : filter === app);
  }
  function selectRows(snapshot, options = {}) {
    const mode = options.mode || 'machine';
    const data = mode === 'gateway' ? gatewaySnapshot(snapshot) : snapshot;
    if (!data?.available) return { active: [], recent: [], gatewayActive: [] };
    let rows, app = options.app || '';
    if (options.sourceId && mode !== 'gateway') {
      rows = data.by_source?.[options.sourceId];
      if (!Array.isArray(rows)) return { active: [], recent: [], gatewayActive: [] };
    } else if (options.sourceId) {
      const source = snapshot?.coverage?.find(row => row.id === options.sourceId);
      if (!source || source.channel !== 'gateway_ledger') return { active: [], recent: [], gatewayActive: [] };
      app = source.app_id;
    } else if (Array.isArray(app) && app.length && mode !== 'gateway' && data.by_app) {
      rows = [...new Set(app)].flatMap(id => data.by_app[id] || []);
    } else if (app && mode !== 'gateway' && Array.isArray(data.by_app?.[app])) rows = data.by_app[app];
    const now = known(snapshot?.generated_at) ? snapshot.generated_at : Date.now() / 1000;
    const window = options.window === 0 ? 0 : options.window || 900;
    const match = row => row && matchesApp(app, row.app_id)
      && (!options.model || String(row.model || '').toLowerCase() === options.model.toLowerCase())
      && (!options.status || row.outcome === options.status)
      && (mode !== 'local' || row.channel !== 'gateway_ledger');
    const active = rows ? rows.filter(row => row.outcome === 'in_progress') : data.active || [];
    const recent = rows ? rows.filter(row => row.outcome !== 'in_progress') : data.recent || [];
    return { active: active.filter(match), recent: recent.filter(row => match(row) && (!window || (known(row.started_at) && row.started_at >= now - window && row.started_at <= now))),
      gatewayActive: mode === 'machine' && !options.sourceId ? (snapshot?.gateway?.active || []).filter(match) : [] };
  }
  function summarize(rows) {
    // A recorded duration is useful even when the client never saved its final status; do not relabel it successful.
    const usable = rows.filter(row => ['completed', 'recorded'].includes(row.outcome));
    const first = usable.filter(row => known(row.first_content_ms));
    const wall = usable.filter(row => known(row.duration_ms));
    const timed = usable.filter(row => known(row.duration_ms) && row.duration_ms > 0 && known(row.output_tokens));
    const generating = timed.filter(row => row.phase_timing_compatible !== false && known(row.first_content_ms) && row.duration_ms > row.first_content_ms);
    const sum = (items, fn) => items.reduce((n, row) => n + fn(row), 0);
    const count = status => rows.filter(row => row.outcome === status).length;
    return { total: rows.length, completed: count('completed'), failed: count('failed'), cancelled: count('cancelled'), interrupted: count('interrupted'), recorded: count('recorded'), unverified: count('unverified'),
      firstSamples: first.length, timedSamples: timed.length, generationSamples: generating.length,
      firstMs: first.length ? sum(first, row => row.first_content_ms) / first.length : null,
      totalMs: wall.length ? sum(wall, row => row.duration_ms) / wall.length : null,
      output: timed.length ? sum(timed, row => row.output_tokens) : null,
      generationTps: generating.length ? sum(generating, row => row.output_tokens) * 1000 / sum(generating, row => row.duration_ms - row.first_content_ms) : null,
      endToEndTps: timed.length ? sum(timed, row => row.output_tokens) * 1000 / sum(timed, row => row.duration_ms) : null };
  }
  const api = { selectRows, summarize, seconds, dollars, cacheRate, gatewayCoverage };
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  root.UsageRequestMonitor = api;
  if (typeof document === 'undefined') return;
  const el = (tag, cls, text) => { const node = document.createElement(tag); if (cls) node.className = cls; if (text !== undefined) node.textContent = text; return node; };
  const state = { active: false, pending: false, timer: null, bridge: null, data: null, error: '', options: {}, window: 900, monitorModel: '', status: '', limit: 20, expanded: true, coverageOpen: false, mode: 'machine' };
  function schedule() { clearTimeout(state.timer); state.timer = null; if (state.active && !state.options.paused && !state.pending) state.timer = setTimeout(refresh, state.mode === 'gateway' || !state.data?.available ? 2000 : 15000); }
  async function refresh() {
    if (!state.active || state.pending || !state.bridge) return;
    state.pending = true;
    try { const data = await state.bridge('usage_request_monitor'); if (!data || typeof data.available !== 'boolean') throw new Error('当前程序未提供整机监测数据'); state.data = data; state.error = ''; }
    catch (error) { state.error = String(error?.message || error); }
    finally { state.pending = false; if (state.active) paint(); schedule(); }
  }
  function metric(label, value, note) { const node = el('div', 'ud-metric'); node.append(el('span', 'ud-metric-label', label), el('strong', '', value), el('span', 'ud-metric-detail', note)); return node; }
  function sourceCoverage() {
    const details = el('details', 'urm-coverage'); details.id = 'urm-coverage'; details.open = state.coverageOpen;
    const summary = el('summary', '', '整机来源覆盖与缺口（全源历史）'); summary.addEventListener('click', () => { state.coverageOpen = !details.open; }); details.append(summary);
    details.addEventListener('toggle', () => { if (details.isConnected) state.coverageOpen = details.open; });
    const wrap = el('div', 'ud-table-scroll urm-table-scroll'), table = el('table', 'ud-table urm-coverage-table'), head = el('tr');
    for (const title of ['Agent / 来源', '读取情况', '全源记录', 'usage样本', '耗时 / 首内容样本', '覆盖说明']) head.append(el('th', '', title)); table.append(head);
    for (const source of state.data?.coverage || []) {
      if (!matchesApp(state.options.app, source.app_id)) continue;
      const row = el('tr'), name = el('td'); name.append(el('strong', '', source.app_name || source.app_id), el('small', '', source.source_name || source.instance_name || '本机数据目录'));
      const availability = source.readable ? '已读记录' : source.status === 'cached' ? '仅账单汇总' : '无逐次记录';
      row.append(name, el('td', '', availability), el('td', '', known(source.record_count) ? `${number(source.record_count)} 条` : source.readable ? `索引 ${number(source.retained_records)} 条` : '未提供'),
        el('td', '', number(source.usage_records)), el('td', '', `${number(source.timed_records)} / ${number(source.first_content_records)}`),
        el('td', '', `${source.reason || '来源未提供请求级计时。'}${known(source.unreadable_files) && source.unreadable_files > 0 ? ` 有${number(source.unreadable_files)}个文件未读，数据不完整。` : ''}`));
      table.append(row);
    }
    wrap.append(table); details.append(wrap, el('p', 'ud-note', '覆盖表是本次扫描的全源情况，不随上面的15分钟窗口缩小。已发现但无可读日志、只有账单、缺少usage或计时的来源均保留说明，不以零代替缺失。'));
    return details;
  }
  function paint() {
    const target = document.getElementById('ud-request-content'); if (!target || !state.active) return;
    const previous = target.querySelector('.urm-table-scroll'), scroll = { x: previous?.scrollLeft || 0, y: previous?.scrollTop || 0 };
    const options = { ...state.options, window: state.window, mode: state.mode, model: state.monitorModel || state.options.model, status: state.status };
    const rows = selectRows(state.data, options), stats = summarize(rows.recent), nodes = [];
    const choices = [...new Set([...selectRows(state.data, { ...options, window: 0, status: '', model: '' }).recent,
      ...selectRows(state.data, { ...options, window: 0, status: '', model: '' }).active].map(row => String(row.model || '')).filter(Boolean))].sort();
    if (state.monitorModel && !choices.includes(state.monitorModel)) choices.push(state.monitorModel);
    const modelControl = document.getElementById('urm-model'), fingerprint = JSON.stringify(choices);
    if (modelControl && modelControl.dataset.choices !== fingerprint) {
      const option = (value, text) => { const node = el('option', '', text); node.value = value; return node; };
      modelControl.replaceChildren(option('', '跟随上方模型'), ...choices.map(model => option(model, model))); modelControl.value = state.monitorModel; modelControl.dataset.choices = fingerprint;
    }
    const gateway = state.mode === 'gateway';
    const available = gateway ? gatewaySnapshot(state.data)?.available : state.data?.available;
    const coverage = state.data?.coverage || [], readable = coverage.filter(source => source.readable).length;
    nodes.push(el('p', 'ud-note', gateway
      ? '网关实时诊断只是一种补充来源，不代表整机。它不与客户端日志直接相加，避免同一调用被统计两遍。'
      : '默认读取整机各客户端的本地日志和请求库，包含直连 API；网关账本仅在本地记录缺失时补充。记录口径随来源变化，模型用量事件不一定等同于 HTTP 请求。'));
    if (state.error) nodes.push(el('p', 'ud-error', `${state.error}。${state.data ? '当前保留上次快照。' : ''}`));
    if (!gateway) nodes.push(el('p', 'urm-status', `来源覆盖：${readable} / ${coverage.length} 个来源读到逐次记录；${coverage.length - readable} 个来源的缺口见下表。`));
    const status = el('p', 'urm-status'); status.setAttribute('role', 'status');
    status.textContent = !available ? (gateway ? gatewaySnapshot(state.data)?.reason || '网关监测数据暂不可用。' : state.data?.reason || '正在采集整机各来源记录…')
      : `${state.options.paused ? '页面刷新已暂停 · ' : state.error ? '上次快照 · ' : ''}${rows.active.length} 条${gateway ? '网关调用中' : '来源未结束记录'} · 窗口内已读取 ${stats.total} 条 · 完成 ${stats.completed} · 失败 ${stats.failed} · 取消 ${stats.cancelled} · 中断 ${stats.interrupted} · 未核验 ${stats.unverified} · 状态未记录 ${stats.recorded}${!gateway ? ` · 网关另有 ${rows.gatewayActive.length} 个实时调用` : ''}`;
    nodes.push(status);
    const grid = el('div', 'ud-monitor-grid'); grid.append(
      metric('平均首内容等待', seconds(stats.firstMs), `${stats.firstSamples} 条记录保存了首内容时间`),
      metric('平均记录耗时', seconds(stats.totalMs), '按来源保存的计时，不从日志间隔猜测'),
      metric('输出阶段速度', known(stats.generationTps) ? `${number(stats.generationTps)} tok/s` : '未记录', `${stats.generationSamples} 个有效样本，扣除首内容前等待`),
      metric('含等待吞吐', known(stats.endToEndTps) ? `${number(stats.endToEndTps)} tok/s` : '未记录', `${stats.timedSamples} 个有效样本，使用真实 output usage`)); nodes.push(grid);
    const active = [...rows.active.map(row => ({ ...row, liveLabel: gateway ? '网关调用中' : '来源报告未结束' })), ...rows.gatewayActive.map(row => ({ ...row, liveLabel: '网关实时（单列）' }))];
    for (const row of active.slice(0, 8)) nodes.push(el('p', 'urm-active', `${row.liveLabel} · ${row.app_name || row.app_id || row.provider} / ${row.model} · 已记录等待 ${seconds(row.duration_ms)}`));
    if (active.length > 8) nodes.push(el('p', 'ud-note', `另有 ${active.length - 8} 条活动观察。`));
    const scroller = el('div', 'ud-table-scroll urm-table-scroll'), table = el('table', 'ud-table urm-table'), head = el('thead'), titles = el('tr');
    for (const title of ['记录时间', 'Agent / 来源', '提供商 / 模型', '来源状态', '费用', '新增输入', '输出 Token', '缓存命中', '首内容等待', '记录耗时', '输出阶段速度', '含等待吞吐']) titles.append(el('th', '', title)); head.append(titles); table.append(head);
    const body = el('tbody');
    for (const row of rows.recent.slice(0, state.limit)) {
      const tr = el('tr'), source = el('td'); source.append(el('strong', '', row.app_name || row.app_id || '网关'), el('small', '', row.source_name || (gateway ? '实时转发' : '本机日志')));
      const model = el('td'); model.append(el('strong', '', row.model || '未记录模型'), el('small', '', row.provider || '未记录供应商'));
      const stateCell = el('td', `urm-outcome urm-${Object.hasOwn(labels, row.outcome) ? row.outcome : 'recorded'}`, labels[row.outcome] || '状态未记录');
      stateCell.append(el('small', '', known(row.status_code) ? `HTTP ${row.status_code}` : 'HTTP 状态未记录'));
      const stamp = known(row.started_at) ? new Date(row.started_at * 1000).toLocaleString('zh-CN') : row.date ? `${row.date}（仅日期）` : '时间未记录';
      const rate = cacheRate(row), cost = el('td', 'ud-number');
      cost.append(el('span', '', dollars(row.cost_usd)), el('small', '', row.cost_status === 'missing_price' ? '缺单价'
        : row.cost_status === 'missing_usage' ? '缺 usage' : row.cost_status === 'unverified' ? '未核验' : known(row.cost_usd) ? '按当前价目估算' : '非反代记录'));
      tr.append(el('td', 'ud-number', stamp), source, model, stateCell, cost,
        el('td', 'ud-number', number(row.uncached_input_tokens)),
        el('td', 'ud-number', number(row.output_tokens)), el('td', 'ud-number', known(rate) ? `${(rate * 100).toFixed(1)}%` : '未记录'),
        el('td', 'ud-number', seconds(row.first_content_ms)), el('td', 'ud-number', seconds(row.duration_ms)),
        el('td', 'ud-number', known(row.output_tokens_per_second) ? `${number(row.output_tokens_per_second)} tok/s` : '未记录'),
        el('td', 'ud-number', known(row.end_to_end_tokens_per_second) ? `${number(row.end_to_end_tokens_per_second)} tok/s` : '未记录')); body.append(tr);
    }
    table.append(body); scroller.append(table); nodes.push(scroller);
    if (available && !rows.recent.length) nodes.push(el('p', 'ud-note', gateway
      ? '当前筛选范围内没有已记录的网关调用。'
      : '当前筛选没有读到可定位的记录，不代表整机没有调用。可切换“全部已读取”查看缺少秒级时间的数据，并检查来源覆盖。'));
    const sampled = state.data?.sampled_at;
    const coverageNote = gateway ? gatewayCoverage(state.data)
      : `${known(sampled) ? `本地数据采集于 ${new Date(sampled * 1000).toLocaleString('zh-CN')}。` : ''}后台定期检查${known(state.data?.local_poll_seconds) ? "（约 " + state.data.local_poll_seconds + " 秒）" : ""}，日志落盘可能滞后。逐次显示索引最多 ${state.data?.retention_limit || 3000} 条、每源 ${state.data?.per_source_limit || 400} 条，历史总量仍按完整日志汇总。`;
    nodes.push(el('p', 'ud-note', `显示 ${Math.min(rows.recent.length, state.limit)} / ${rows.recent.length} 条已读取记录。${coverageNote}缺少时间、状态、output、单价或计时不会补零。费用只对驾驶舱反代、上游回报 usage 且价格匹配的请求显示；失败和未核验记录不参加速度均值。`));
    if (!gateway) nodes.push(sourceCoverage());
    target.replaceChildren(...nodes); scroller.scrollLeft = scroll.x; scroller.scrollTop = scroll.y;
  }
  function control(title, choices, value, change, id) {
    const label = el('label', 'ud-field'); label.append(el('span', '', title)); const select = el('select'); select.setAttribute('aria-label', title); if (id) select.id = id;
    for (const [key, text] of choices) { const option = el('option', '', text); option.value = key; select.append(option); } select.value = String(value);
    select.addEventListener('change', () => { change(select.value); paint(); }); label.append(select); return label;
  }
  api.render = function (options) {
    state.options = options; schedule(); const section = el('details', 'ud-card urm'); section.id = 'ud-request-monitor'; section.open = state.expanded;
    section.addEventListener('toggle', () => { if (section.isConnected) state.expanded = section.open; });
    const summary = el('summary', '', '整机调用与计速监测'); summary.addEventListener('click', () => { state.expanded = !section.open; }); section.append(summary);
    const controls = el('div', 'ud-rate-controls urm-controls'); controls.append(
      control('监测来源', [['machine', '全部来源（整机）'], ['local', '仅客户端日志 / 请求库'], ['gateway', '仅网关实时诊断']], state.mode, value => { state.mode = value; state.monitorModel = ''; }, 'urm-mode'),
      control('监测窗口', [['900', '近15分钟'], ['3600', '近1小时'], ['86400', '近24小时'], ['0', '全部已读取']], state.window, value => { state.window = Number(value); }, 'urm-window'),
      control('记录状态', [['', '全部'], ...Object.entries(labels).map(([key, text]) => [key, text])], state.status, value => { state.status = value; }, 'urm-status-filter'),
      control('显示条数', [['20', '20条'], ['50', '50条'], ['100', '100条']], state.limit, value => { state.limit = Number(value); }, 'urm-limit'),
      control('监测模型', [['', '跟随上方模型']], state.monitorModel, value => { state.monitorModel = value; }, 'urm-model'));
    const button = el('button', 'btn sm', '立即刷新'); button.type = 'button'; button.addEventListener('click', async () => { if (state.mode !== 'gateway' && root.UsageDashboard?.refresh) await root.UsageDashboard.refresh(true); await refresh(); }); controls.append(button); section.append(controls);
    const content = el('div'); content.id = 'ud-request-content'; section.append(content); queueMicrotask(paint); return section;
  };
  api.setPaused = function (paused) { const changed = state.options.paused !== !!paused; state.options.paused = !!paused; if (changed && !paused && state.active) refresh(); else schedule(); if (state.active) paint(); };
  api.setVisible = function (active, bridge, paused = state.options.paused) { state.options.paused = !!paused; const changed = state.active !== !!active; state.active = !!active; state.bridge = bridge || state.bridge; if (!active) { clearTimeout(state.timer); state.timer = null; return; } if (changed && !state.options.paused) refresh(); };
})(typeof globalThis === 'undefined' ? this : globalThis);
