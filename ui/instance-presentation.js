/* Keep the two Claude runtime IDs for actions and saved profiles. */
function isClaudeRuntime(app) {
  return app?.id === 'claude' || app?.id === 'claude-desktop';
}

function isLaunchTool(app) {
  return !!app?.adaptive || !!app?.launch_only || isUtilityProgram(app);
}

function isUtilityProgram(app) {
  if (!app) return false;
  const key = value => String(value || '').toLowerCase().replace(/[\s_-]/g, '');
  const names = ['agent驾驶舱', 'agentcockpit', 'magpie', 'cockpittools'];
  const id = key((app.id || '').replace(/^(?:auto|custom)-/, ''));
  const exe = (app.exe || '').split(/[\\/]/).pop().toLowerCase();
  return names.includes(id) || names.includes(key(app.name)) ||
    /^(?:agent-?cockpit|cockpit-tools|magpie(?:-windows-(?:amd64|arm64|386))?)\.exe$/.test(exe);
}

function productEntries(apps) {
  const visible = apps.filter(app => !app.hidden);
  const variants = visible.filter(isClaudeRuntime);
  if (variants.length < 2) return visible;
  const primary = variants.find(app => app.installed && app.id === 'claude') ||
    variants.find(app => app.installed) || variants[0];
  return visible.flatMap(app => !isClaudeRuntime(app) ? [app] : app === primary
    ? [{ ...primary, name: 'Claude', runtimeIds: variants.map(item => item.id) }] : []);
}

function capabilityLabels(app) {
  if (app.runtimeIds) return ['命令行与桌面端'];
  if (isUtilityProgram(app)) return ['启动工具'];
  if (app.adaptive) {
    const a = app.adaptive;
    const labels = [];
    if (a.multi) labels.push('已验证多开');
    else if (a.family) labels.push('可试独立档案');
    if (a.parallel && !a.multi) labels.push('已观察到并行窗口');
    if (a.accounts) labels.push('账号窗口切换');
    else if (a.windows?.length || a.profiles?.some(p => p.running)) labels.push('窗口切换');
    if (a.quota) labels.push('本机额度');
    return labels.length ? labels : ['仅启动'];
  }
  if (app.launch_only) return ['仅启动'];
  if (app.id === 'claude-desktop') return ['桌面客户端'];
  // Trae CN 多开成立后不再有「切换账号」这回事：每个号各开各的窗口，互不覆盖。
  // 早前 auth_switch 被禁、但 swap_ok 为真，标签被凑成「账号切换」却点不出按钮——死标签。
  if (app.id === 'traework-cn') return ['支持多开'];
  const dedicatedSwitch = ['zcode', 'antigravity'].includes(app.id);
  const multi = Array.isArray(app.independent_windows) || (!dedicatedSwitch && app.isolatable);
  const labels = [];
  if (dedicatedSwitch || app.auth_switch) labels.push('账号切换');
  else if (multi && (app.shared_profile || ['raccoon', 'minimax', 'opencode'].includes(app.id))) labels.push('客户端内换号');
  else if (multi && app.swap_ok && !app.identity_only) labels.push('账号切换');
  else if (!multi && (app.shared_profile || app.swap_ok)) labels.push('账号切换');
  if (multi) labels.push('支持多开');
  return labels.length ? labels : [app.kind === 'cli' ? '命令行' : '桌面客户端'];
}

function capabilityLabel(app) {
  return capabilityLabels(app).join(' · ');
}

function capabilityBadges(app, style) {
  return capabilityLabels(app).map(label => el('span', { class: style + ' ' + capabilityTone(label),
    title: label === '账号切换' && app.swap_ok && !app.auth_switch && !['zcode', 'antigravity'].includes(app.id) ? '切换整个账号档案，各档案分别占用磁盘空间。'
      : label === '客户端内换号' ? '打开原客户端，在同一份档案里退出并重新登录。' : label }, label));
}

/* 启动工具（Agent 驾驶舱、Magpie、Cockpit Tools 这类）：没有账号、没有额度，
   驾驶舱只负责把它叫起来。页面不摆空白，摆的是真能读到的信息——
   程序装在哪、多大、什么时候换过版、现在跑没跑着、跑的是哪些进程。 */
const LAUNCH_TOOL_PURPOSE = {
  agent驾驶舱: '驾驶舱自身。账号、额度、模型反代都在这个程序里管理。',
  magpie: '模型路由工具。模型与供应商由它自己管理，驾驶舱只负责启动。',
  cockpittools: '多 Agent 管理工具。账号与实例由它自己管理，驾驶舱只负责启动。',
};

function launchToolPurpose(app) {
  if (app?.adaptive && !isUtilityProgram(app)) return '默认启动沿用原程序入口。独立档案、窗口和额度分别检测。';
  if (app?.launch_only && !isUtilityProgram(app)) return '可以从这里打开程序。登录和账号管理请在原程序内完成。';
  const key = String(app?.name || '').toLowerCase().replace(/[\s_-]/g, '');
  return LAUNCH_TOOL_PURPOSE[key] || '启动工具。账号与模型由它自己管理，驾驶舱只负责启动。';
}

function launchFileSize(bytes) {
  const n = Number(bytes);
  if (!Number.isFinite(n) || n <= 0) return '—';
  if (n >= 1024 * 1024 * 1024) return `${(n / 1024 / 1024 / 1024).toFixed(1)} GB`;
  if (n >= 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  if (n >= 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${n} 字节`;
}

function adaptiveMeter(m) {
  if (!m || !Number.isFinite(m.left)) return el('span', { class: 'sub' }, '没有可确认的额度');
  const total = Number.isFinite(m.total) ? ' / ' + m.total : '';
  return el('div', {}, el('strong', {}, (m.stale ? '历史剩余 ' : '剩余 ') + m.left + total + (m.unit || '')),
    el('div', { class: 'sub' }, (m.stale ? '读数已过期 · ' : '') +
      m.source + ' · ' + stampTime(m.updated)));
}

function adaptivePanel(app) {
  const a = app.adaptive;
  if (!a || isUtilityProgram(app)) return null;
  const extra = { app: app.id, binding: a.binding };
  const launch = async name => {
    const creating = !name;
    if (creating) name = (await askText('为新档案取一个名字。首次打开后在客户端内登录。', '',
      { title: '试用独立档案', okText: '下一步' }))?.trim();
    if (!name) return;
    const confirmed = await askConfirm('将打开「' + app.name + '」的「' + name +
      '」档案。客户端可能忽略独立目录，或与其他窗口共用登录。请先核对账号，再操作。不会复制原登录数据。',
      { title: '打开独立窗口', okText: '确认打开' });
    if (confirmed) await run(creating ? 'adaptive_create' : 'adaptive_open', { ...extra, name, confirmed });
  };
  const item = (name, desc, ...actions) => el('div', { class: 'setrow' },
    el('div', {}, el('div', { class: 'lab' }, name), desc),
    el('div', { class: 'launch-actions' }, ...actions));
  const note = t => el('div', { class: 'sub' }, t);
  const sources = a.sources || {};
  const records = [
    ['snapshot', '账号快照'], ['sync', '上次同步记录'], ['database', '账号档案表'],
  ].filter(([key]) => sources.records?.includes(key)).map(([, label]) => label);
  const evidence = records.length
    ? '找到' + records.join('、') + '。仅能确认本机保存过账号记录，当前登录请在客户端核对。'
    : sources.profile ? '找到客户端配置，尚未确认账号。' : '';
  const profiles = (a.profiles || []).map(p => item(p.name,
    el('div', {}, note(p.running ? (p.initialized ? '独立窗口运行中' : '档案尚未验证') : '未检测到窗口'), adaptiveMeter(p.meter)),
    p.running ? btn('切到此窗口', 'sm', () => run('adaptive_switch', { ...extra, name: p.name }))
      : a.family ? btn('打开档案', 'sm', () => launch(p.name)) : null));
  const windows = (a.windows || []).map(w => item('已有窗口 · PID ' + w.pid, note('仅切换到已打开的窗口，账号请在客户端核对'),
    btn('切到此窗口', 'sm', () => run('adaptive_focus', { ...extra, window: w.id }))));
  return el('div', { class: 'launch-block' }, el('h3', {}, '自动适配'),
    a.family ? note('识别到 ' + a.family + '。' + (a.multi ? '已核实两个不同档案的窗口同时运行。' :
      '还需确认客户端是否接受独立档案。'))
      : note(a.direct ? '未识别出可安全使用的独立档案参数。' : '启动入口带参数或归属不明，继续沿用原入口。'),
    a.parallel && !a.multi ? note('检测到多个主进程各有可见窗口。尚未验证驾驶舱能否另开档案。') : null,
    a.accounts ? note('独立档案的本机额度记录显示不同账号。切换窗口不会替换默认登录。')
      : note('独立窗口可能共用登录，实际账号以客户端内显示为准。'),
    evidence ? note(evidence) : null,
    sources.ambiguous ? note('有同名或相近的安装入口，已暂停自动关联档案和额度。') : null,
    !a.bound && sources.files > 1 ? note('找到多份额度快照，无法自动选择。') : null,
    !a.bound && sources.files === 1 && !a.default_meter ? note('找到一份额度文件，尚无法确认归属或有效余额。') : null,
    sources.deferred ? note('本机数据库可能正在更新，已跳过这次读取。') : null,
    sources.plan_schema && !a.quota ? note('发现订阅表，尚未找到可核实的剩余额度。') : null,
    ...profiles, ...windows,
    a.family ? el('div', { class: 'launch-actions' }, btn('新建独立档案', 'sm', () => launch())) : null,
    a.direct ? item(a.bound ? '指定目录的本机额度' : '默认客户端的本机额度',
      el('div', {}, adaptiveMeter(a.default_meter), note('仅读取本地额度快照。多个来源冲突时，请选择只含一份快照的目录。')),
      btn('刷新读数', 'sm', () => load()),
      btn('选择额度目录', 'sm', () => run('adaptive_bind', extra), '选择只含一份额度快照的目录。也会检查常见子目录，不读取登录凭据。'),
      a.bound ? btn('恢复自动查找', 'sm', () => run('adaptive_unbind', extra)) : null) : null);
}

function launchToolPanel(app, d) {
  const exe = app.exe || '';
  const procs = (d?.procs || []).filter((p) => p.app_id === app.id);
  const windows = procs.reduce((sum, p) => sum + (p.windows || 0), 0);
  const count = procs.reduce((sum, p) => sum + (p.count || 0), 0);
  const pids = procs.map((p) => p.pids).filter(Boolean).join('、');
  const detail = procs.map((p) => p.detail).filter(Boolean).join('；');

  const field = (label, text, control) => el('div', { class: 'setrow' },
    el('div', {}, el('div', { class: 'lab' }, label)),
    el('div', { class: 'ctl' }, control || el('span', { class: 'kv' }, text)));

  const info = el('div', { class: 'launch-block' },
    el('h3', {}, '程序信息'),
    field('程序名称', app.name),
    field('程序类别', isUtilityProgram(app) ? '启动工具' : app.kind === 'cli' ? '命令行 Agent' : '桌面 Agent'),
    field('收录方式', app.discovered ? '自动发现' : (app.custom ? '手动添加' : '内置登记')),
    field('安装状态', app.installed ? '已安装' : '未找到可执行文件'),
    field('可执行文件', exe,
      exe ? el('div', { class: 'ctlrow wrap' },
        el('code', { class: 'launch-path' }, exe),
        btn('打开所在文件夹', 'sm', () => invoke('action', {
          payload: { action: 'reveal_dir', dir: exe.replace(/[\\/][^\\/]*$/, '') },
        }).catch(() => null), '在资源管理器里打开这个程序所在的文件夹'),
        btn('复制路径', 'sm', () => copyText(exe), '复制可执行文件的完整路径'))
        : el('span', { class: 'kv' }, '未找到可执行文件')),
    field('文件大小', launchFileSize(app.exe_size)),
    field('修改时间', app.exe_modified ? stampTime(app.exe_modified) : '—'),
    field('首次收录', app.first_seen ? stampTime(app.first_seen) : '—'),
    app.native_data_dir ? field('资料目录', app.native_data_dir) : null);

  const unknown = !!app.adaptive && !count;
  const status = el('div', { class: 'launch-block' },
    el('h3', {}, app.adaptive ? '默认入口的运行状态' : '运行状态'),
    field('当前状态', unknown ? '未确认默认进程' : count ? `运行中${windows ? `（${windows} 个窗口）` : ''}` : '未运行'),
    field('进程数量', unknown ? '—' : count ? `${count} 个` : '0 个'),
    field('进程编号', pids || '—'),
    field('进程详情', detail || (unknown ? '独立窗口单独列在自动适配中' : '当前没有该程序的进程')),
    el('div', { class: 'launch-actions' },
      btn('启动程序', 'primary', () => run('launch_app', { app: app.id }),
        '打开这个程序。账号与模型由它自己管理'),
      btn('刷新状态', 'sm', () => load(), '重新读取进程与文件信息')));

  const saved = (app.launch_only || app.adaptive) ? (d?.instances || []).filter(i => i.app === app.id && !i.hidden) : [];
  const previous = saved.length ? el('details', { class: 'launch-block' },
    el('summary', {}, '历史账号记录 · ' + saved.length),
    ...saved.map(i => el('div', { class: 'launch-actions' }, el('span', {}, i.name),
      btn('查看目录', 'sm', () => run('open_dir', { app: app.id, name: i.name })),
      btn('删除账号', 'sm', () => del(app.id, i.name))))) : null;
  return el('section', { class: 'panel launch-tool', data: { product: app.id } },
    el('div', { class: 'panelhead' },
      el('h2', {}, isUtilityProgram(app) ? '启动工具' : '程序入口'),
      el('span', { class: 'sub' }, launchToolPurpose(app))),
    adaptivePanel(app), el('div', { class: 'launch-tool-grid' }, info, status), previous);
}

function capabilityTone(label) {
  return label === '支持多开' ? 'yes' : label === '账号切换' ? 'no' : 'cli';
}

// Older named windows remain reachable until their owner retires them.
function legacyWindows(app) {
  const windows = app.independent_windows?.filter(w => w.legacy || w.orphan_dir);
  if (!windows?.length) return null;
  return el('div', { class: 'cpt-actions' }, windows.map(w => {
    if (w.orphan_dir) return btn('已移除账号的档案 · ' + w.name.slice(0, 8), 'sm',
      () => run('reveal_dir', { dir: w.orphan_dir }), '在文件管理器中查看保留的独立档案：' + w.orphan_dir);
    const button = btn(w.name + (w.running ? ' · 运行中' : ''), 'sm',
      () => run('profile_open', { app: app.id, name: w.name }));
    button.disabled = w.running;
    return button;
  }));
}

function accountWindowActions(i, app) {
  if (!Array.isArray(app?.independent_windows)) return null;
  const bound = app.independent_windows.find(w => w.account === i.name);
  const current = !!(i.logged_in || i.zcode_auth?.current || i.antigravity_auth?.current || (i.swapped && !app.shared_profile && !app.auth_switch));
  const existingInstance = app.isolatable && !app.shared_profile && !i.in_place;
  const native = !bound && current && !existingInstance;
  const payload = { app: i.app, name: i.name };
  if (i.app === 'traework-cn') {
    // Trae 的登录态是**单点**的：同一个号在别处登录，旧的那份立刻被服务端作废
    // （401 / code 4014）。所以两种用法分开摆，别再让"打开窗口"猜（2026-12-14 用户报）：
    //   · 切换账号并打开：把这张卡存过的登录态写回默认客户端并重启——只结束默认窗口
    //     那批进程，别的多开窗口不受影响。对话历史不跟着换（storage.json 只带登录态）。
    //   · 多开窗口：这个号自己的 --user-data-dir 窗口，与默认客户端互不影响。
    const isCurrent = !!i.logged_in;
    const independentRunning = !!bound?.running;
    const windowRunning = isCurrent ? !!i.running : independentRunning;
    const start = btn(windowRunning ? '已启动' : '打开窗口', 'primary sm',
      () => run(isCurrent ? 'launch_app' : 'profile_start_account', payload),
      isCurrent
        ? '默认客户端现在登的就是这个号，直接打开它。'
        : '打开这个号自己的独立窗口。登录态在它自己的档案里，不需要动默认客户端。');
    start.disabled = windowRunning;
    const change = i.auth_pack
      ? btn('切换账号并打开', 'sm', () => authSwitch('traework-cn', i.name),
        '把这张卡存过的登录态写回默认客户端并重启。只结束默认窗口那批进程，'
        + '不影响其它多开窗口；对话历史不跟着换（storage.json 只带登录态）。')
      : btn('存登录态', 'sm', () => openClient('traework-cn', i.name),
        '这张卡还没存过登录态。打开客户端登它一次，驾驶舱会自动收下；之后就能一键切。');
    const extra = btn('多开窗口', 'sm', () => run('profile_start_account', payload),
      '开这个号自己的窗口，与默认客户端并存。若窗口里显示未登录，说明这个号的登录态'
      + '被别处登录顶掉了——在窗口里重新登录一次，驾驶舱会收下新的那份。');
    extra.disabled = independentRunning;
    return { start, change, extra, running: windowRunning };
  }
  const start = btn('启动', 'primary sm', () => {
    if (native) return openClient(i.app, i.name);
    return run(!bound && existingInstance ? 'launch' : 'profile_start_account', payload);
  }, native ? '打开本机当前账号，复用现有档案。' : '打开这个账号的实例。首次使用独立档案时，在客户端登录一次。');
  if (bound?.running || (!bound && existingInstance && i.running)) {
    start.disabled = true;
    start.textContent = '已启动';
  }
  const switchOpen = (fn, tip) => btn('切换账号并打开', 'sm', fn, tip);
  const open = () => openClient(i.app, i.name);
  let change;
  if (current) {
    change = switchOpen(open, '本机已经是这个账号，直接打开原客户端。');
  } else if (i.app === 'zcode' || i.app === 'antigravity') {
    const saved = i.app === 'zcode' ? i.zcode_auth?.has_auth : i.antigravity_auth?.ready;
    change = saved ? switchOpen(() => i.app === 'zcode'
      ? zcodeAction('zcode_switch', i.name) : antigravityAction('antigravity_switch', i.name), '使用已保存的登录重开原客户端。')
      : btn('添加登录凭据', 'sm', () => openDetail(i.app, i.name, 'auth'));
  } else if (i.pack_foreign && app.auth_switch) {
    change = btn('恢复登录凭据', 'sm', () => recoverAuthPack(i.app, i.name));
  } else if (app.auth_switch && i.auth_pack) {
    change = switchOpen(() => authSwitch(i.app, i.name), '使用已保存的登录重开原客户端。');
  } else if (app.swap_ok && !app.auth_switch && !app.shared_profile && !i.in_place &&
      !capabilityLabels(app).includes('客户端内换号')) {
    change = switchOpen(() => swapSetAndLaunch(i.app, i.name), '将默认入口切到这个账号的档案，再打开程序。');
  } else {
    change = btn('打开并手动换号', 'sm', open, '打开原客户端，在同一份档案里登录这个账号。');
  }
  return { start, change, running: !!bound?.running };
}

function renderClaudeRuntime(app, apps) {
  const host = $('claude-runtime');
  host.hidden = !isClaudeRuntime(app);
  if (host.hidden) return;
  clear(host);
  const choices = el('div', { class: 'runtime-choices', role: 'group', aria: { label: 'Claude 运行环境' } });
  for (const [id, label] of [['claude', 'Claude Code 命令行'], ['claude-desktop', 'Claude 桌面客户端']]) {
    const runtime = apps.find(a => a.id === id && !a.hidden);
    if (!runtime) continue;
    const button = btn(id === 'claude' && runtime.installed && runtime.isolatable ? label + ' · 支持多开' : label, 'sm', () => { S.cur = id; render(); });
    button.setAttribute('aria-pressed', String(id === app.id));
    choices.append(button);
  }
  const cli = app.id === 'claude';
  const mode = cli && app.isolatable ? '各账号使用独立配置目录，可在多个终端同时运行。' :
    cli ? '通过命令行运行，实例能力取决于本机配置。' :
    '包含 Chat、Cowork 和 Code。账号在桌面客户端内切换，驾驶舱按单个客户端启动。';
  const routing = cli ? '可为本机默认配置或指定实例选择网关模型。' :
    '第三方网关使用一个选定的模型，断开后可恢复原配置。';
  host.append(choices, el('p', {}, mode + routing));
}

function profileStatus(instance) {
  const identity = instance.identity || {};
  if (identity.state === 'none') return '档案未初始化';
  if (identity.state === 'elsewhere') return '已建立，登录凭据由客户端单独保存';
  if (identity.state === 'logged') return '已检测到登录数据';
  if (identity.state === 'init') return '已建立，未检测到登录数据';
  return '未读取';
}
