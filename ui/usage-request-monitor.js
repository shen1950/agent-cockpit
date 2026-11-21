/* Gateway request telemetry. Uses recorded timing, never infers tokens from byte counts. */
(function (root) {
  'use strict';
  const known = n => typeof n === 'number' && Number.isFinite(n) && n >= 0;
  const labels = { in_progress: '调用中', completed: '成功', failed: '失败', cancelled: '已取消', interrupted: '已中断', unverified: '响应结束·未核验' };
  const number = n => known(n) ? n.toLocaleString('zh-CN', { maximumFractionDigits: 2 }) : '未记录';
  const seconds = ms => known(ms) ? `${(ms / 1000).toFixed(2)} 秒` : '未记录';
  function selectRows(snapshot, options = {}) {
    if (!snapshot?.available || options.sourceId) return { active: [], recent: [] };
    const now = known(snapshot.generated_at) ? snapshot.generated_at : Date.now() / 1000;
    const cutoff = now - (options.window || 900);
    const match = row => row && (!options.app || row.app_id === options.app)
      && (!options.model || String(row.model || '').toLowerCase() === options.model.toLowerCase())
      && (!options.status || row.outcome === options.status);
    return { active: (snapshot.active || []).filter(match), recent: (snapshot.recent || []).filter(row => known(row?.started_at) && row.started_at >= cutoff && row.started_at <= now && match(row)) };
  }
  function summarize(rows) {
    const done = rows.filter(row => row.outcome === 'completed');
    const first = done.filter(row => known(row.first_content_ms));
    const timed = done.filter(row => known(row.duration_ms) && row.duration_ms > 0 && known(row.output_tokens));
    const generating = timed.filter(row => known(row.first_content_ms) && row.duration_ms > row.first_content_ms);
    const sum = (items, fn) => items.reduce((n, row) => n + fn(row), 0);
    return { total: rows.length, completed: done.length, failed: rows.filter(row => row.outcome === 'failed').length,
      cancelled: rows.filter(row => row.outcome === 'cancelled').length, interrupted: rows.filter(row => row.outcome === 'interrupted').length,
      firstSamples: first.length, timedSamples: timed.length, generationSamples: generating.length,
      firstMs: first.length ? sum(first, row => row.first_content_ms) / first.length : null,
      totalMs: done.filter(row => known(row.duration_ms)).length ? sum(done.filter(row => known(row.duration_ms)), row => row.duration_ms) / done.filter(row => known(row.duration_ms)).length : null,
      output: timed.length ? sum(timed, row => row.output_tokens) : null,
      generationTps: generating.length ? sum(generating, row => row.output_tokens) * 1000 / sum(generating, row => row.duration_ms - row.first_content_ms) : null,
      endToEndTps: timed.length ? sum(timed, row => row.output_tokens) * 1000 / sum(timed, row => row.duration_ms) : null };
  }
  const api = { selectRows, summarize, seconds };
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  root.UsageRequestMonitor = api;
  if (typeof document === 'undefined') return;
  const el = (tag, cls, text) => { const node = document.createElement(tag); if (cls) node.className = cls; if (text !== undefined) node.textContent = text; return node; };
  const state = { active: false, pending: false, timer: null, bridge: null, data: null, error: '', options: {}, window: 900, monitorModel: '', status: '', limit: 20, expanded: true };
  function schedule() {
    clearTimeout(state.timer); state.timer = null;
    if (state.active && !state.options.paused && !state.pending) state.timer = setTimeout(refresh, 2000);
  }
  async function refresh() {
    if (!state.active || state.pending || !state.bridge) return;
    state.pending = true;
    try {
      const data = await state.bridge('usage_request_monitor');
      if (!data || typeof data.available !== 'boolean') throw new Error('当前程序未提供逐次请求监测');
      state.data = data; state.error = '';
    } catch (error) { state.error = String(error?.message || error); }
    finally { state.pending = false; if (state.active) paint(); schedule(); }
  }
  function metric(label, value, note) {
    const node = el('div', 'ud-metric'); node.append(el('span', 'ud-metric-label', label), el('strong', '', value), el('span', 'ud-metric-detail', note)); return node;
  }
  function paint() {
    const target = document.getElementById('ud-request-content');
    if (!target || !state.active) return;
    const previousScroll = target.querySelector('.urm-table-scroll');
    const position = { x: previousScroll?.scrollLeft || 0, y: previousScroll?.scrollTop || 0 };
    const rows = selectRows(state.data, { ...state.options, window: state.window, model: state.monitorModel || state.options.model, status: state.status });
    const modelControl=document.getElementById('urm-model');
    if (modelControl) {
      const choices=[...new Set([...(state.data?.active || []),...(state.data?.recent || [])].filter(row=>!state.options.app || row.app_id===state.options.app).map(row=>String(row.model || '')).filter(Boolean))].sort();
      if(state.monitorModel && !choices.includes(state.monitorModel)) choices.push(state.monitorModel);
      const fingerprint=JSON.stringify(choices);
      if(modelControl.dataset.choices!==fingerprint) {
        const option=(value,text)=>{const node=el('option','',text);node.value=value;return node;};
        modelControl.replaceChildren(option('','跟随上方模型'),...choices.map(model=>option(model,model)));
        modelControl.value=state.monitorModel;modelControl.dataset.choices=fingerprint;
      }
    }
    const stats = summarize(rows.recent), nodes = [];
    const note = state.options.sourceId ? '本地档案无法准确归属网关逐次请求。选择“全部来源”后，可按 Agent 和模型查看。'
      : '记录网关内部转发阶段，不含前置排队、视觉预处理和外层协议转换；重试/回环可能有多条记录，不代表客户端请求数。仅保留本进程最近 500 条。';
    nodes.push(el('p', 'ud-note', note));
    if (state.error) nodes.push(el('p', 'ud-error', `${state.error}。${state.data ? '保留上次成功采样，不能视为当前状态。' : ''}`));
    if (state.data?.available === false) nodes.push(el('p', 'ud-note', state.data.reason || '监测暂不可用'));
    if (state.options.sourceId) { target.replaceChildren(...nodes); return; }
    const available = state.data?.available === true;
    const status = el('p', 'urm-status'); status.setAttribute('role', 'status');
    status.textContent = !available ? '等待请求监测数据' : `${state.options.paused ? '页面刷新已暂停 · ' : state.error ? '上次采样 · ' : ''}${rows.active.length} 个调用中 · 窗口内 ${stats.total} 条已结束 · 成功 ${stats.completed} · 失败 ${stats.failed} · 取消 ${stats.cancelled} · 中断 ${stats.interrupted} · 未核验 ${rows.recent.filter(row => row.outcome === 'unverified').length}`;
    nodes.push(status);
    const grid = el('div', 'ud-monitor-grid');
    grid.append(metric('平均首字等待', seconds(stats.firstMs), `${stats.firstSamples} 个成功流式请求记录了首个内容时间`),
      metric('平均总耗时', seconds(stats.totalMs), '已核验成功记录，从转发阶段开始到结束'),
      metric('输出阶段速度', known(stats.generationTps) ? `${number(stats.generationTps)} tok/s` : '未记录', `${stats.generationSamples} 个有效样本，扣除首个内容前等待`),
      metric('端到端吞吐', known(stats.endToEndTps) ? `${number(stats.endToEndTps)} tok/s` : '未记录', `${stats.timedSamples} 个有效样本，包含首字等待`));
    nodes.push(grid);
    for (const row of rows.active.slice(0, 8)) {
      nodes.push(el('p', 'urm-active', `调用中 · ${row.provider || '未记录提供商'} / ${row.model || '未记录模型'} · 已等待 ${seconds(row.duration_ms)}${known(row.first_content_ms) ? ` · 首字 ${seconds(row.first_content_ms)}` : ' · 尚未观察到首个内容片段'}`));
    }
    if (rows.active.length > 8) nodes.push(el('p', 'ud-note', `另有 ${rows.active.length - 8} 个进行中的请求。`));
    const scroller = el('div', 'ud-table-scroll urm-table-scroll'), table = el('table', 'ud-table urm-table'), head = el('thead'), titles = el('tr');
    for (const title of ['开始时间', '提供商 / 模型', '状态', '首字等待', '总耗时', '输出 Token', '输出阶段速度', '端到端吞吐']) titles.append(el('th', '', title));
    head.append(titles); table.append(head); const body = el('tbody');
    for (const row of rows.recent.slice(0, state.limit)) {
      const tr = el('tr'), model = el('td'); model.append(el('strong', '', row.model || '未记录模型'), el('small', '', row.provider || '未记录提供商'));
      const statusCell = el('td', `urm-outcome urm-${Object.hasOwn(labels, row.outcome) ? row.outcome : 'interrupted'}`, labels[row.outcome] || '未知');
      statusCell.append(el('small', '', known(row.status_code) ? `HTTP ${row.status_code}` : '未取得 HTTP 状态'));
      tr.append(el('td', 'ud-number', new Date(row.started_at * 1000).toLocaleString('zh-CN')), model, statusCell,
        el('td', 'ud-number', seconds(row.first_content_ms)), el('td', 'ud-number', seconds(row.duration_ms)),
        el('td', 'ud-number', number(row.output_tokens)),
        el('td', 'ud-number', known(row.output_tokens_per_second) ? `${number(row.output_tokens_per_second)} tok/s` : '未记录'),
        el('td', 'ud-number', known(row.end_to_end_tokens_per_second) ? `${number(row.end_to_end_tokens_per_second)} tok/s` : '未记录'));
      body.append(tr);
    }
    table.append(body); scroller.append(table); nodes.push(scroller);
    if (available && !rows.recent.length) nodes.push(el('p', 'ud-note', '当前窗口没有匹配的已结束请求；直连其他接口的请求不会出现在这里。'));
    nodes.push(el('p', 'ud-note', `显示最近 ${Math.min(rows.recent.length, state.limit)} / ${rows.recent.length} 条。首字为转发首个内容片段（含推理/工具参数），不含心跳和 usage；非流式不推测首字。协议翻译可能补造结束或零值，相关响应标为“未核验”，不推测输出 usage、成功或 TPS；已核验成功记录才进入速度均值。`));
    if (state.data?.omitted) nodes.push(el('p', 'ud-note', `活动记录曾达到容量上限，${number(state.data.omitted)} 个请求未被监测；计数并非完整调用账单。`));
    target.replaceChildren(...nodes); scroller.scrollLeft = position.x; scroller.scrollTop = position.y;
  }
  function control(title, choices, value, change) {
    const label = el('label', 'ud-field'); label.append(el('span', '', title)); const select = el('select'); select.setAttribute('aria-label', title);
    for (const [key, text] of choices) { const option = el('option', '', text); option.value = key; select.append(option); }
    select.value = String(value); select.addEventListener('change', () => { change(select.value); paint(); }); label.append(select); return label;
  }
  api.render = function (options) {
    state.options = options; schedule();
    const section = el('details', 'ud-card urm'); section.id = 'ud-request-monitor'; section.open = state.expanded;
    section.addEventListener('toggle', () => { if (section.isConnected) state.expanded = section.open; });
    const summary=el('summary', '', '转发计速与调用状态 · 驾驶舱网关');
    // Save the intended state before focusout triggers a parent repaint; toggle is asynchronous.
    summary.addEventListener('click', () => { state.expanded = !section.open; });
    section.append(summary);
    const controls = el('div', 'ud-rate-controls urm-controls');
    controls.append(control('监测窗口', [['900', '近 15 分钟'], ['3600', '近 1 小时'], ['86400', '近 24 小时']], state.window, value => { state.window = Number(value); }),
      control('请求状态', [['', '全部'], ...Object.entries(labels).map(([key, text]) => [key, text])], state.status, value => { state.status = value; }),
      control('显示条数', [['20', '20 条'], ['50', '50 条'], ['100', '100 条']], state.limit, value => { state.limit = Number(value); }));
    const modelControl=control('监测模型',[['','跟随上方模型']],state.monitorModel,value=>{state.monitorModel=value;});
    modelControl.querySelector('select').id='urm-model';controls.append(modelControl);
    const button = el('button', 'btn sm', '立即刷新'); button.type = 'button'; button.addEventListener('click', refresh); controls.append(button); section.append(controls);
    const content = el('div'); content.id = 'ud-request-content'; section.append(content);
    queueMicrotask(paint); return section;
  };
  api.setPaused = function (paused) {
    const changed = state.options.paused !== !!paused; state.options.paused = !!paused;
    if (changed && !paused && state.active) refresh(); else schedule();
    if (state.active) paint();
  };
  api.setVisible = function (active, bridge, paused = state.options.paused) {
    state.options.paused = !!paused;
    const changed = state.active !== !!active; state.active = !!active; state.bridge = bridge || state.bridge;
    if (!active) { clearTimeout(state.timer); state.timer = null; return; }
    if (changed && !state.options.paused) refresh();
  };
})(typeof globalThis === 'undefined' ? this : globalThis);
