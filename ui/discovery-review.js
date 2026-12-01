const PAGE_SIZE = 30;
const RULES_EXAMPLE = JSON.stringify({
  version: 1,
  rules: [{
    id: 'example',
    match_names: ['Example AI'],
    match_exes: ['ExampleAI.exe'],
    match_packages: [],
    category: 'ai',
    reason: '产品名称与可执行文件名同时匹配',
  }],
}, null, 2);
const STATUS_LABELS = { pending: '待确认', recognized: '已识别', excluded: '已排除' };

function candidateStatus(candidate) {
  const status = typeof candidate === 'string' ? candidate : candidate?.status;
  if (status === 'pending' || status === 'recognized' || status === 'excluded') return status;
  const decision = typeof candidate === 'object' ? candidate?.decision : '';
  if (decision === 'include' || decision === 'included') return 'recognized';
  if (decision === 'exclude' || decision === 'excluded') return 'excluded';
  return 'pending';
}

export function formatCandidateStatus(candidate) {
  return STATUS_LABELS[candidateStatus(candidate)] || STATUS_LABELS.pending;
}

export function formatSources(sources) {
  return Array.isArray(sources) && sources.length ? sources.map(value => String(value ?? '')).filter(Boolean).join('、') : '未提供';
}

export function formatReasons(reasons) {
  return Array.isArray(reasons) && reasons.length ? reasons.map(value => String(value ?? '')).filter(Boolean).join('；') : '未提供';
}

export function formatScanTime(value) {
  if (!value) return '尚未盘点';
  const numeric = typeof value === 'number' || (typeof value === 'string' && /^\d{10,13}$/.test(value));
  const raw = Number(value);
  const date = numeric ? new Date(raw < 1e12 ? raw * 1000 : raw) : new Date(value);
  return Number.isNaN(date.getTime()) ? String(value) : date.toLocaleString();
}

export function listCounts(candidates = []) {
  const counts = { total: candidates.length, pending: 0, recognized: 0, excluded: 0 };
  for (const candidate of candidates) counts[candidateStatus(candidate)] += 1;
  return counts;
}

export function filterCandidates(candidates = [], { query = '', status = 'pending' } = {}) {
  const needle = String(query).trim().toLocaleLowerCase();
  return candidates.filter(candidate => {
    if (status !== 'all' && candidateStatus(candidate) !== status) return false;
    if (!needle) return true;
    const fields = [
      candidate?.name, candidate?.path, candidate?.launch, candidate?.entry_key,
      candidate?.description, candidate?.publisher, candidate?.package_id, candidate?.known_id,
      ...(Array.isArray(candidate?.sources) ? candidate.sources : []),
      ...(Array.isArray(candidate?.reasons) ? candidate.reasons : []),
    ];
    return fields.some(value => String(value ?? '').toLocaleLowerCase().includes(needle));
  });
}

export function paginateCandidates(candidates = [], page = 1, pageSize = PAGE_SIZE) {
  const size = Math.max(1, Math.floor(Number(pageSize) || PAGE_SIZE));
  const pageCount = Math.max(1, Math.ceil(candidates.length / size));
  const currentPage = Math.min(pageCount, Math.max(1, Math.floor(Number(page) || 1)));
  const start = (currentPage - 1) * size;
  return { items: candidates.slice(start, start + size), page: currentPage, pageCount, total: candidates.length };
}

function valueText(value, fallback = '未提供') {
  if (value === null || value === undefined || value === '') return fallback;
  return String(value);
}

function errorMessage(error, fallback) {
  if (error?.message) return String(error.message);
  if (error !== null && error !== undefined && error !== '') return String(error);
  return fallback;
}

function resultError(result, fallback) {
  return result?.msg || result?.error || fallback;
}

function replaceChildren(node, ...children) {
  node.replaceChildren(...children);
}

export function createDiscoveryReview({ el, btn, invoke, toast, reload }) {
  const state = {
    candidates: [], counts: {}, scannedAt: null, rulesPath: '', rulesError: '', probeError: '',
    query: '', status: 'pending', page: 1, rulesText: RULES_EXAMPLE, busy: false,
    loadError: '', actionError: '', loaded: false,
  };
  let renderId = 0;
  let dataRequestId = 0;
  let activeSection = null;
  let activeHost = null;
  let activeDraw = () => {};
  let activeRulesNotice = null;
  let toolbarButtons = [];
  let candidateButtons = [];
  let pageButtons = [];

  const notify = (message, success) => { if (typeof toast === 'function') toast(message, success); };
  const refreshAfterDecision = () => {
    if (typeof reload === 'function') Promise.resolve().then(() => reload()).catch(error => notify(`审核已完成，但刷新失败：${errorMessage(error, '未知错误')}`, false));
  };
  const isCurrent = (id, section, host) => id === renderId && section === activeSection && host === activeHost;
  const syncDisabled = () => {
    for (const button of [...toolbarButtons, ...candidateButtons]) button.disabled = state.busy;
    for (const item of pageButtons) item.button.disabled = state.busy || item.locked;
  };
  const showNotice = (node, text, isError = false) => {
    replaceChildren(node, ...(text ? [el('p', {
      class: isError ? 'discovery-error' : 'discovery-hint',
      style: `margin:0;color:${isError ? 'var(--danger, #c33)' : 'var(--text-muted)'}`,
      role: isError ? 'alert' : 'status',
    }, text)] : []));
  };

  async function readView(id, section, host) {
    const requestId = ++dataRequestId;
    try {
      const result = await invoke('action', { payload: { action: 'discovery_view' } });
      if (!result?.ok) throw new Error(resultError(result, '读取候选失败'));
      if (!isCurrent(id, section, host) || requestId !== dataRequestId) return result;
      state.candidates = Array.isArray(result.candidates) ? result.candidates : [];
      state.counts = result.counts && typeof result.counts === 'object' ? result.counts : {};
      state.scannedAt = result.scanned_at ?? null;
      state.rulesPath = result.rules_path ?? '';
      state.rulesError = result.rules_error ?? '';
      state.probeError = result.probe_error ?? '';
      state.loadError = '';
      state.loaded = true;
      state.page = 1;
      drawActive();
      return result;
    } catch (error) {
      if (isCurrent(id, section, host) && requestId === dataRequestId) {
        state.loadError = errorMessage(error, '读取候选失败');
        drawActive();
      }
      return null;
    }
  }

  function render(host) {
    const id = ++renderId;
    activeHost = host;
    activeDraw = () => {};
    activeRulesNotice = null;
    toolbarButtons = [];
    candidateButtons = [];
    pageButtons = [];

    const section = el('section', {
      class: 'panel discovery-review',
      style: 'display:grid;gap:12px;padding:16px;color:var(--text);border:1px solid var(--border);background:var(--bg);',
      aria: { label: '程序发现与审核' },
    });
    activeSection = section;
    const heading = el('div', { style: 'display:grid;gap:4px' },
      el('h2', { style: 'margin:0' }, '程序发现与审核'),
      el('p', { style: 'margin:0;color:var(--text-muted)' }, '先盘点再判断；未知项目保留待确认。本地处理、不上传。自动收录不代表隔离或积分支持。'));
    const search = el('input', {
      type: 'search', value: state.query, placeholder: '搜索名称、路径、入口或来源…',
      aria: { label: '搜索候选' }, style: 'min-width:180px;flex:1;',
    });
    const statusSelect = el('select', { aria: { label: '候选状态' } },
      el('option', { value: 'pending' }, '待确认'),
      el('option', { value: 'recognized' }, '已识别'),
      el('option', { value: 'excluded' }, '已排除'),
      el('option', { value: 'all' }, '全部'));
    statusSelect.value = state.status;
    const refreshButton = btn('刷新候选', '', () => runRead(id, section, host), '仅读取已缓存的候选');
    const scanButton = btn('重新盘点', 'primary', () => runScan(id, section, host), '扫描并更新本地候选');
    const controls = el('div', { style: 'display:flex;gap:8px;align-items:center;flex-wrap:wrap' }, refreshButton, scanButton, search, statusSelect);
    toolbarButtons = [refreshButton, scanButton];
    const summary = el('div', { class: 'discovery-counts', style: 'color:var(--text-muted)' });
    const notices = el('div', { style: 'display:grid;gap:5px' });
    const list = el('div', { style: 'display:grid;gap:8px' });
    const pagination = el('div', { style: 'display:flex;gap:8px;align-items:center;justify-content:flex-end;flex-wrap:wrap' });
    const rulesDetails = el('details', {
      class: 'panel discovery-rules',
      style: 'padding:12px;border:1px solid var(--border);background:var(--bg);',
    });
    const rulesPath = el('p', { style: 'margin:8px 0;color:var(--text-muted);overflow-wrap:anywhere' });
    const rulesHelp = el('p', { style: 'margin:8px 0;color:var(--text-muted)' }, '保存会按规则 id 追加或合并，不会清空未知已有规则；空规则不会触发保存。导入内容会由后端再次验证。');
    const rulesTextarea = el('textarea', {
      rows: 12, spellcheck: false, value: state.rulesText,
      aria: { label: '本地发现规则 JSON' },
      style: 'box-sizing:border-box;width:100%;font-family:monospace;color:var(--text);background:var(--bg);border:1px solid var(--border);',
    });
    const rulesNotice = el('div', { class: 'discovery-rules-notice', style: 'margin-top:6px' });
    activeRulesNotice = rulesNotice;
    const importRulesButton = btn('验证并导入', '', () => saveRules(id, section, host, rulesTextarea), '解析 JSON 后交由后端验证并按 id 合并');
    const saveRulesButton = btn('保存并合并本地规则', '', () => saveRules(id, section, host, rulesTextarea), '解析 JSON 后交由后端验证并按 id 合并');
    rulesDetails.append(el('summary', {}, '本地规则'), rulesPath, rulesHelp, rulesTextarea,
      el('div', { style: 'display:flex;gap:8px;align-items:center;flex-wrap:wrap;margin-top:8px' }, importRulesButton, saveRulesButton), rulesNotice);
    toolbarButtons.push(importRulesButton, saveRulesButton);
    section.append(heading, controls, summary, notices, list, pagination, rulesDetails);
    replaceChildren(host, section);

    search.addEventListener('input', () => { state.query = search.value; state.page = 1; drawList(); });
    statusSelect.addEventListener('change', () => { state.status = statusSelect.value; state.page = 1; drawList(); });
    rulesTextarea.addEventListener('input', () => { state.rulesText = rulesTextarea.value; });

    function draw() {
      if (!isCurrent(id, section, host)) return;
      const counts = listCounts(state.candidates);
      const countValue = key => {
        const value = state.counts?.[key];
        return value !== null && value !== undefined && value !== '' && Number.isFinite(Number(value)) ? Number(value) : counts[key];
      };
      const rawTotal = state.counts?.total ?? state.counts?.all;
      const total = rawTotal !== null && rawTotal !== undefined && rawTotal !== '' && Number.isFinite(Number(rawTotal)) ? Number(rawTotal) : counts.total;
      summary.textContent = `候选 ${total} 条 · 待确认 ${countValue('pending')} · 已识别 ${countValue('recognized')} · 已排除 ${countValue('excluded')} · 最近盘点 ${formatScanTime(state.scannedAt)}`;
      replaceChildren(notices);
      if (state.loadError) showNotice(notices, state.loadError, true);
      else if (!state.scannedAt) showNotice(notices, '尚未盘点，请点击“重新盘点”开始。');
      if (state.rulesError) notices.append(el('p', { class: 'discovery-error', style: 'margin:0;color:var(--danger, #c33)' }, `规则错误：${String(state.rulesError)}`));
      if (state.probeError) notices.append(el('p', { class: 'discovery-error', style: 'margin:0;color:var(--danger, #c33)' }, `扫描探测错误：${String(state.probeError)}`));
      if (state.actionError) notices.append(el('p', { class: 'discovery-error', style: 'margin:0;color:var(--danger, #c33)' }, state.actionError));
      rulesPath.textContent = `规则文件：${valueText(state.rulesPath, '后端未提供路径')}`;
      rulesTextarea.value = state.rulesText;
      drawList();
      syncDisabled();
    }
    activeDraw = draw;

    function drawList() {
      if (!isCurrent(id, section, host)) return;
      candidateButtons = [];
      replaceChildren(list);
      const filtered = filterCandidates(state.candidates, { query: state.query, status: state.status });
      const page = paginateCandidates(filtered, state.page, PAGE_SIZE);
      state.page = page.page;
      if (!filtered.length) {
        list.append(el('p', { style: 'margin:0;padding:12px;color:var(--text-muted)' }, state.loaded ? '没有符合条件的候选。' : '正在读取候选…'));
      }
      for (const candidate of page.items) list.append(candidateCard(candidate));
      replaceChildren(pagination);
      const prev = btn('上一页', 'sm', () => { state.page = Math.max(1, state.page - 1); drawList(); }, '查看上一页');
      const next = btn('下一页', 'sm', () => { state.page += 1; drawList(); }, '查看下一页');
      pageButtons = [
        { button: prev, locked: state.page <= 1 },
        { button: next, locked: state.page >= page.pageCount },
      ];
      pagination.append(prev, el('span', { style: 'color:var(--text-muted)' }, `${page.total} 条 · 第 ${page.page} / ${page.pageCount} 页`), next);
      syncDisabled();
    }

    function candidateCard(candidate) {
      const status = candidateStatus(candidate);
      const known = Boolean(candidate?.known_id);
      const executable = candidate?.executable === true;
      const entry = candidate?.launch || candidate?.entry_key;
      const card = el('article', {
        class: 'discovery-candidate',
        style: 'display:grid;gap:5px;padding:12px;border:1px solid var(--border);border-radius:8px;background:var(--bg);min-width:0;',
      },
      el('div', { style: 'display:flex;gap:8px;align-items:baseline;flex-wrap:wrap' },
        el('strong', { style: 'overflow-wrap:anywhere' }, valueText(candidate?.name, '未命名程序')),
        el('span', { style: 'color:var(--text-muted)' }, formatCandidateStatus(candidate))),
      el('p', { style: 'margin:0;overflow-wrap:anywhere' }, `路径：${valueText(candidate?.path)}`),
      el('p', { style: 'margin:0;overflow-wrap:anywhere' }, `入口：${valueText(entry)}`),
      el('p', { style: 'margin:0;color:var(--text-muted);overflow-wrap:anywhere' }, `来源：${formatSources(candidate?.sources)}`),
      el('p', { style: 'margin:0;color:var(--text-muted);overflow-wrap:anywhere' }, `理由：${formatReasons(candidate?.reasons)}`));
      if (candidate?.launch && candidate?.entry_key) card.append(el('p', { style: 'margin:0;overflow-wrap:anywhere' }, `入口标识：${String(candidate.entry_key)}`));
      if (candidate?.description) card.append(el('p', { style: 'margin:0;color:var(--text-muted);overflow-wrap:anywhere' }, `说明：${String(candidate.description)}`));
      if (candidate?.publisher) card.append(el('p', { style: 'margin:0;color:var(--text-muted);overflow-wrap:anywhere' }, `发布者：${String(candidate.publisher)}`));
      if (candidate?.package_id) card.append(el('p', { style: 'margin:0;color:var(--text-muted);overflow-wrap:anywhere' }, `包标识：${String(candidate.package_id)}`));
      if (known) card.append(el('p', { style: 'margin:0;color:var(--text-muted);overflow-wrap:anywhere' }, `已关联内置产品：${String(candidate.known_id)}`));
      if (!executable) {
        const directoryClue = Array.isArray(candidate?.reasons) && candidate.reasons.some(reason => /目录|folder|directory/i.test(String(reason)));
        card.append(el('p', { style: 'margin:0;color:var(--text-muted)' }, directoryClue ? '无法执行 · 仅目录线索，不能直接收录。' : '无法执行，不能直接收录。'));
      }
      const actions = [];
      if (!known && status === 'pending' && executable) {
        const include = btn('识别并收录', 'primary sm', () => decide(candidate, 'include', id, section, host), '仅启用可执行且待确认的发现候选');
        actions.push(include);
        candidateButtons.push(include);
      }
      if (!known && status !== 'excluded') {
        const exclude = btn('排除', 'sm', () => decide(candidate, 'exclude', id, section, host), '仅排除此发现记录，不删除文件或账号');
        actions.push(exclude);
        candidateButtons.push(exclude);
      }
      if (!known && status !== 'pending') {
        const reset = btn('恢复自动判断', 'sm', () => decide(candidate, 'reset', id, section, host), '清除人工决定；已知规则仍可能自动识别，不删除文件或账号');
        actions.push(reset);
        candidateButtons.push(reset);
      }
      if (actions.length) card.append(el('div', { style: 'display:flex;gap:8px;flex-wrap:wrap;margin-top:4px' }, ...actions));
      return card;
    }

    showNotice(rulesNotice, '');
    syncDisabled();
    return readView(id, section, host);
  }

  async function runRead(id, section, host) {
    await runBusy(id, section, host, async () => {
      const requestId = ++dataRequestId;
      const result = await invoke('action', { payload: { action: 'discovery_view' } });
      if (!result?.ok) throw new Error(resultError(result, '读取候选失败'));
      if (!isCurrent(id, section, host) || requestId !== dataRequestId) return;
      state.candidates = Array.isArray(result.candidates) ? result.candidates : [];
      state.counts = result.counts && typeof result.counts === 'object' ? result.counts : {};
      state.scannedAt = result.scanned_at ?? null;
      state.rulesPath = result.rules_path ?? '';
      state.rulesError = result.rules_error ?? '';
      state.probeError = result.probe_error ?? '';
      state.loadError = '';
      state.loaded = true;
      state.page = 1;
      drawActive();
      notify('候选已刷新', true);
    }, '刷新候选失败');
  }

  async function runScan(id, section, host) {
    await runBusy(id, section, host, async () => {
      const requestId = ++dataRequestId;
      const scanned = await invoke('scan_inventory');
      if (!scanned?.ok) throw new Error(resultError(scanned, '重新盘点失败'));
      const result = await invoke('action', { payload: { action: 'discovery_view' } });
      if (!result?.ok) throw new Error(resultError(result, '盘点完成，但读取候选失败'));
      if (!isCurrent(id, section, host) || requestId !== dataRequestId) return;
      state.candidates = Array.isArray(result.candidates) ? result.candidates : [];
      state.counts = result.counts && typeof result.counts === 'object' ? result.counts : {};
      state.scannedAt = result.scanned_at ?? scanned.discovery?.scanned_at ?? state.scannedAt;
      state.rulesPath = result.rules_path ?? '';
      state.rulesError = result.rules_error ?? '';
      state.probeError = result.probe_error ?? '';
      state.loadError = '';
      state.loaded = true;
      state.page = 1;
      drawActive();
      notify('重新盘点完成', true);
      refreshAfterDecision();
    }, '重新盘点失败');
  }

  async function decide(candidate, decision, id, section, host) {
    if (decision === 'include' && (candidateStatus(candidate) !== 'pending' || candidate?.executable !== true)) return;
    if (candidate?.known_id) return;
    await runBusy(id, section, host, async () => {
      const requestId = ++dataRequestId;
      const result = await invoke('action', {
        payload: { action: 'discovery_decide', id: candidate.id, decision },
      });
      if (!result?.ok) throw new Error(resultError(result, '审核操作失败'));
      const successMessage = decision === 'include' ? '已审核并收录' : decision === 'exclude' ? '已排除发现记录' : '已清除人工决定并恢复自动判断';
      if (!isCurrent(id, section, host) || requestId !== dataRequestId) {
        notify(successMessage, true);
        refreshAfterDecision();
        return;
      }
      state.candidates = Array.isArray(result.candidates) ? result.candidates : state.candidates;
      state.counts = result.counts && typeof result.counts === 'object' ? result.counts : state.counts;
      state.scannedAt = result.scanned_at ?? state.scannedAt;
      state.rulesPath = result.rules_path ?? state.rulesPath;
      state.rulesError = result.rules_error ?? '';
      state.probeError = result.probe_error ?? '';
      state.actionError = '';
      state.page = 1;
      drawActive();
      notify(successMessage, true);
      refreshAfterDecision();
    }, decision === 'include' ? '收录失败' : '审核操作失败');
  }

  async function saveRules(id, section, host, textarea) {
    state.rulesText = textarea.value;
    let parsed;
    try {
      parsed = JSON.parse(state.rulesText);
    } catch (error) {
      const message = `JSON 格式错误：${errorMessage(error, '无法解析')}`;
      showRulesNotice(id, section, host, message, true);
      notify(message, false);
      return;
    }
    const rules = Array.isArray(parsed) ? parsed : parsed?.rules;
    if (Array.isArray(rules) && rules.length === 0) {
      const message = '规则为空，未执行保存，现有本地规则保持不变。';
      showRulesNotice(id, section, host, message, false);
      notify(message, false);
      return;
    }
    await runBusy(id, section, host, async () => {
      const result = await invoke('action', {
        payload: { action: 'discovery_rules', rules: parsed },
      });
      if (!result?.ok) throw new Error(resultError(result, '保存本地规则失败'));
      if (!isCurrent(id, section, host)) return;
      state.rulesPath = result.rules_path ?? state.rulesPath;
      state.rulesError = result.rules_error ?? '';
      state.candidates = Array.isArray(result.candidates) ? result.candidates : state.candidates;
      state.counts = result.counts ?? state.counts;
      drawActive();
      refreshAfterDecision();
      showRulesNotice(id, section, host, '规则已交由后端验证并合并保存。', false);
      notify('本地规则已合并保存', true);
    }, '保存本地规则失败');
  }

  async function runBusy(id, section, host, action, fallback) {
    if (state.busy) return;
    state.busy = true;
    state.actionError = '';
    drawActive();
    try {
      await action();
    } catch (error) {
      const message = errorMessage(error, fallback);
      if (isCurrent(id, section, host)) {
        state.actionError = message;
        drawActive();
      }
      notify(message, false);
    } finally {
      state.busy = false;
      syncDisabled();
    }
  }

  function drawActive() {
    activeDraw();
  }

  function showRulesNotice(id, section, host, message, isError) {
    if (!isCurrent(id, section, host) || !activeRulesNotice) return;
    showNotice(activeRulesNotice, message, isError);
  }

  return { render };
}
