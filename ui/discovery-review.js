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
  const labels = { registry: '安装记录', shortcut: '快捷方式', directory: '安装目录', portable: '便携程序',
    cli: '命令行', path: '环境变量', process: '运行中', package: '应用包', 'package-entry': '应用包入口' };
  return Array.isArray(sources) && sources.length ? sources.map(value => Object.hasOwn(labels, value) ? labels[value] : String(value ?? '')).filter(Boolean).join('、') : '未提供';
}

export function capabilitySummary(caps) {
  if (!caps) return '';
  if (caps.adaptive) {
    const a = caps.adaptive;
    return [a.multi ? '已验证多开' : a.family ? '可试独立档案' : '',
      a.parallel && !a.multi ? '已观察到并行窗口' : '',
      a.accounts ? '账号窗口切换' : a.windows?.length || a.profiles?.some(p => p.running) ? '窗口切换' : '',
      !a.accounts && a.sources?.records?.length ? '有历史账号记录' : '',
      a.quota ? '本机额度' : ''].filter(Boolean).join(' · ') || '仅启动';
  }
  if (caps.launch_only) return '仅启动';
  if (caps.identity_only) return '只读本机账号';
  const labels = [];
  if (caps.isolatable) labels.push('多开');
  if (caps.auth_switch || caps.swap_ok) labels.push('账号切换');
  if (caps.local_quota || caps.web_quota) labels.push('额度查询');
  return labels.join(' · ');
}

export function formatReasons(reasons) {
  return Array.isArray(reasons) && reasons.length ? reasons.map(value => String(value ?? '')).filter(Boolean).join('；') : '未提供';
}

export function formatScanTime(value) {
  if (!value) return '尚未扫描';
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
      candidate?.description, candidate?.publisher, candidate?.package_id, candidate?.known_id, formatSources(candidate?.sources),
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

export function createDiscoveryReview({ el, btn, invoke, toast, reload, add, onBusy }) {
  let view = null;
  let version = 0;
  let busy = '';
  let error = '';
  let query = '';
  let filter = 'suggested';
  let page = 1;
  let rulesText = RULES_EXAMPLE;
  let draw = () => {};
  const note = text => el('div', { class: 'discovery-note' }, text);
  const row = (...children) => el('div', { class: 'discovery-row' }, ...children);
  const available = c => c.executable === true && !c.known_id && candidateStatus(c) === 'pending';
  const suggested = c => available(c) && c.suggested === true;

  // 扫描和审核共用请求序号。切换页面、轮询、过期读取都不能覆盖较新的结果。
  async function request(kind, payload, message) {
    if (busy) return;
    const serial = ++version;
    const scan = kind === 'scan';
    if (kind !== 'read') busy = kind;
    error = '';
    if (scan) onBusy?.(true);
    draw();
    try {
      const result = scan ? await invoke('scan_inventory') : await invoke('action', { payload });
      if (serial !== version) return;
      if (!result?.ok) throw new Error(result?.msg || '未能获取扫描结果，请重试');
      const next = scan ? result.discovery : result;
      if (!Array.isArray(next?.candidates)) throw new Error('扫描结果不完整，请重试');
      view = next;
      if (scan) { query = ''; filter = 'suggested'; page = 1; }
      if (kind !== 'read') {
        toast?.(message || result.msg || '扫描完成', true);
        await reload?.();
      }
    } catch (e) {
      if (serial !== version) return;
      error = String(e?.message || e);
      if (kind !== 'read') toast?.(error, false);
    } finally {
      if (serial === version) {
        busy = '';
        if (scan) onBusy?.(false);
        draw();
      }
    }
  }

  function scan() { return request('scan'); }

  function decide(c, decision) {
    if (c.known_id || (decision === 'include' && !available(c))) return;
    const message = { include: '已收录到 Agent 列表', exclude: '已忽略，程序和账号均保留', reset: '已恢复自动判断' };
    return request('decision', { action: 'discovery_decide', id: c.id, decision }, message[decision]);
  }

  function saveRules() {
    let rules;
    try { rules = JSON.parse(rulesText); }
    catch { error = '规则格式有误，请检查 JSON。'; draw(); return; }
    if (!rules?.rules?.length) { error = '请至少填写一条规则。现有规则已保留。'; draw(); return; }
    return request('rules', { action: 'discovery_rules', rules }, '已合并本地规则');
  }

  function candidateCard(c) {
    const status = candidateStatus(c);
    const actions = [];
    if (available(c)) actions.push(btn('收录', 'primary sm', () => decide(c, 'include'), '将这个程序加入 Agent 列表'));
    if (!c.known_id && c.executable && status !== 'excluded') {
      actions.push(btn('忽略', 'sm', () => decide(c, 'exclude'), '从自动发现列表移除，保留程序和账号'));
    }
    if (!c.known_id && c.decision) actions.push(btn('恢复自动判断', 'sm', () => decide(c, 'reset')));
    for (const button of actions) button.disabled = Boolean(busy);
    const detail = el('details', {}, el('summary', {}, '查看路径和识别依据'),
      el('div', { class: 'discovery-path' }, c.path || '未找到路径'),
      el('div', {}, '来源 · ', formatSources(c.sources)),
      el('div', {}, formatReasons(c.reasons)));
    for (const [label, key] of [['启动入口','launch'], ['入口标识','entry_key'], ['说明','description'], ['发布者','publisher'], ['软件包','package_id']]) {
      if (c[key]) detail.append(el('div', {}, label, ' · ', c[key]));
    }
    return el('article', { class: 'discovery-candidate' },
      row(el('strong', {}, c.name || '未命名程序'), ...actions),
      note(!c.executable ? '未找到可启动的程序文件' : [
        c.publisher || formatSources(c.sources),
        c.decision === 'include' ? '手动收录' : c.decision === 'exclude' ? '已忽略'
          : c.inferred && status === 'recognized' ? '自动识别 · ' + (capabilitySummary(view?.capabilities?.[c.id]) || '仅启动')
          : status === 'pending' ? (suggested(c) ? '可能是 Agent' : '未识别') : formatCandidateStatus(c),
      ].join(' · ')), detail);
  }

  function render(host) {
    const heading = el('div', { class: 'discovery-title', role: 'status', aria: { live: 'polite' } });
    const scanButton = btn('扫描 Agent', 'primary sm', scan);
    const changes = el('div', { class: 'discovery-note' });
    const notices = el('div', { class: 'discovery-note' });
    const summary = el('section', { class: 'panel discovery-summary' },
      row(heading, scanButton), changes, notices);
    const search = el('input', { class: 'discovery-search', type: 'search',
      placeholder: '搜索名称、发布者或路径', aria: { label: '搜索程序' } });
    const select = el('select', { aria: { label: '筛选程序' } });
    const list = el('div', {});
    const pager = el('div', { class: 'discovery-row discovery-pager' });
    const manual = add ? btn('手动添加', 'sm', add, '选择本机程序文件') : null;
    const inbox = el('section', { class: 'panel discovery-inbox' },
      row(el('strong', { class: 'discovery-title' }, '选择要收录的程序'), manual),
      row(select, search), list, pager);
    const textarea = el('textarea', { value: rulesText, rows: 10, spellcheck: false, aria: { label: '本地规则 JSON' } });
    const save = btn('验证并导入', 'sm', () => { rulesText = textarea.value; return saveRules(); });
    const path = note('');
    const rules = el('details', { class: 'panel discovery-rules' },
      el('summary', {}, '高级 · 自定义识别规则'), path,
      note('按规则 ID 合并，同名规则会更新。导入后会重新判断已扫描的程序。'),
      textarea, save);
    const folders = el('textarea', { rows: 3, spellcheck: false, placeholder: '例如 D:\\AI 应用',
      aria: { label: '额外扫描目录，每行一个' } });
    let editingFolders = false;
    folders.addEventListener('input', () => { editingFolders = true; });
    const saveFolders = btn('保存目录并扫描', 'sm', async () => {
      const roots = folders.value.split(/\r?\n/).map(s => s.trim()).filter(Boolean);
      await request('folders', { action: 'discovery_roots', roots }, '扫描目录已保存');
      if (!error) { editingFolders = false; return scan(); }
    });
    const folderPanel = el('details', { class: 'panel discovery-rules' },
      el('summary', {}, '额外扫描目录'),
      note('把绿色软件所在的文件夹加到这里，每行一个。扫描本目录及下一级文件夹中的程序。移除目录会停止监测，已收录的程序保留。'),
      folders, saveFolders);
    const section = el('section', { class: 'discovery-review', aria: { label: 'Agent 发现' } },
      summary, inbox, note('本机扫描不会启动候选程序。新识别的 Agent 会分别检测独立窗口和本机额度。可在「自动识别」中查看依据或忽略。'), folderPanel, rules);
    host.replaceChildren(section);

    function drawList() {
      const candidates = view?.candidates || [];
      const subset = filter === 'suggested' ? candidates.filter(suggested)
        : filter === 'inferred' ? candidates.filter(c => c.inferred && !c.decision && c.status === 'recognized' && c.executable)
        : filter === 'other' ? candidates.filter(c => available(c) && !suggested(c))
        : filter === 'excluded' ? candidates.filter(c => c.decision === 'exclude')
        : filter === 'recognized' ? candidates.filter(c => c.status === 'recognized' && c.executable)
        : candidates;
      const filtered = filterCandidates(subset, { status: 'all', query });
      const pages = paginateCandidates(filtered, page, 12);
      page = pages.page;
      list.replaceChildren(...pages.items.map(candidateCard));
      if (!filtered.length) {
        const msg = busy === 'scan' ? '正在检查本机程序…'
          : !view ? (error ? '暂时无法显示程序。' : '正在读取上次结果…')
          : !view.scanned_at ? '扫描后，可在这里确认不确定的程序。'
          : query ? '没有匹配的程序。可切换到「全部线索」搜索。'
          : filter === 'suggested' ? '没有需要确认的 Agent。漏掉的程序可以在「其他程序」里找，或手动添加。'
          : '这里没有符合条件的程序。';
        list.append(note(msg));
      }
      pager.replaceChildren();
      if (pages.pageCount > 1) {
        const prev = btn('上一页', 'sm', () => { page--; drawList(); });
        const next = btn('下一页', 'sm', () => { page++; drawList(); });
        prev.disabled = page === 1;
        next.disabled = page === pages.pageCount;
        pager.append(prev, note(page + ' / ' + pages.pageCount), next);
      }
    }
    search.addEventListener('input', () => {
      query = search.value;
      if (query && filter === 'suggested') { filter = 'all'; select.value = filter; }
      page = 1;
      drawList();
    });
    select.addEventListener('change', () => { filter = select.value; page = 1; drawList(); });
    textarea.addEventListener('input', () => { rulesText = textarea.value; });
    draw = () => {
      const scanning = busy === 'scan';
      const candidates = view?.candidates || [];
      const products = view?.products || [];
      const report = view?.report;
      const pending = candidates.filter(suggested).length;
      scanButton.disabled = save.disabled = saveFolders.disabled = Boolean(busy);
      if (!editingFolders) folders.value = (view?.roots || []).join('\n');
      if (manual) manual.disabled = Boolean(busy);
      scanButton.textContent = scanning ? '扫描中…' : '扫描 Agent';
      const title = scanning ? '正在查找本机 Agent…'
        : report ? '找到 ' + products.length + ' 个可用 Agent'
        : view?.scanned_at ? '请扫描一次，更新旧版结果' : view ? '还没有扫描过' : error ? '读取失败' : '正在读取…';
      heading.replaceChildren(el('strong', {}, title), note(scanning ? '正在检查安装记录、快捷方式和程序文件，可以切换页面。'
        : view?.scanned_at ? '上次成功扫描 · ' + formatScanTime(view.scanned_at) : '扫描后，已识别的程序会自动加入侧栏。'));
      changes.replaceChildren();
      if (report && !scanning) {
        const groups = [['added', '新增可用'], ['repaired', '已修复路径'], ['changed', '入口变化'], ['reclassified', '不再计入 Agent'], ['missing', '暂未找到']];
        if (report.first_run) changes.append(note('首次扫描已记录当前列表，以后只报告变化。'));
        for (const [key, label] of groups) {
          const items = report[key] || [];
          if (!items.length) continue;
          const names = [...new Set(items.map(p => p.name))];
          changes.append(el('div', { class: 'discovery-change' }, el('b', {}, label), el('span', {}, names.join('、'))));
        }
        if (!changes.firstChild) changes.append(note('与上次扫描相比，没有变化。'));
        if (report.reclassified?.length) changes.append(note('程序仍在本机，当前识别依据不足。可在「全部线索」中查看原因。'));
        if (report.missing?.length) changes.append(note('程序可能移动了位置，账号和档案已保留。可用「手动添加」指定新位置。'));
        const hidden = products.filter(p => p.hidden).length;
        if (hidden) changes.append(note('其中 ' + hidden + ' 个已在侧栏隐藏，可在「高级」里恢复。'));
        if (view.tools?.length) changes.append(note('另有启动工具 · ' + view.tools.map(p => p.name).join('、')));
        if (view.copilot_host) changes.append(note('检测到 VS Code，尚未验证 GitHub Copilot 扩展，未计入 Agent。'));
        if (products.length) {
          const details = el('details', {}, el('summary', {}, '查看可用程序和路径'));
          for (const p of products) {
            const caps = capabilitySummary(view.capabilities?.[p.id]);
            details.append(el('div', { class: 'discovery-product' },
            el('strong', {}, p.name, p.hidden ? '（侧栏已隐藏）' : ''), caps ? note(caps) : null,
              el('div', { class: 'discovery-path' }, p.path)));
          }
          changes.append(details);
        }
      }
      notices.replaceChildren();
      for (const text of new Set([error, view?.rules_error, view?.probe_error])) {
        if (text) notices.append(el('p', { class: 'discovery-error', role: 'alert' }, text));
      }
      path.textContent = view?.rules_path || '';
      select.replaceChildren(...[
        ['suggested', '待确认 ' + pending],
        ['inferred', '自动识别 ' + candidates.filter(c => c.inferred && !c.decision && c.status === 'recognized' && c.executable).length],
        ['other', '其他程序'], ['recognized', '已识别入口'],
        ['excluded', '已忽略'], ['all', '全部线索'],
      ].map(([value, label]) => el('option', { value }, label)));
      search.value = query;
      select.value = filter;
      drawList();
    };
    if (busy) { draw(); return; }
    return request('read', { action: 'discovery_view' });
  }
  return { render, scan, refresh: () => request('read', { action: 'discovery_view' }) };
}
