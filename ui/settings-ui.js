/* Settings presentation. Links intentionally use the repository's real destinations. */
const COCKPIT_REPO = 'https://github.com/shen1950/agent-cockpit';
const SETTINGS_META = {
  profile: ['个人偏好', '个人资料', '为这台机器设置便于辨认的名称与备注。', 'M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8 M4 21v-2a8 8 0 0 1 16 0v2'],
  general: ['', '常规', '管理启动、关闭窗口与日常刷新行为。', 'M4 7h16 M4 17h16 M8 4v6 M16 14v6'],
  appearance: ['', '外观', '选择适合你的主题、字号、密度与导航布局。', 'M12 3a9 9 0 1 0 9 9c0-2-3-1-5-2s-1-7-4-7 M7 10h.01 M9 6h.01 M6 14h.01'],
  quota: ['功能与数据', '额度提醒', '设置额度临期提醒，及时处理即将到期的资源。', 'M5 17h14l-2-3V9a5 5 0 0 0-10 0v5z M10 21h4'],
  discovery: ['', 'Agent 发现', '在本机查找已安装的 Agent，自动收录能确认身份的程序。', 'M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0 M15 15l6 6'],
  ai: ['', 'AI 识别', '配置文本和截图识别使用的服务与模型。', 'M12 3l3 6 6 3-6 3-3 6-3-6-6-3 6-3z'],
  storage: ['', '存储', '查看数据位置、管理磁盘空间与迁移数据。', 'M4 5h16v14H4z M4 10h16 M8 15h3'],
  security: ['', '凭据安全', '管理加密保管箱与主密码。', 'M12 3l8 3v6c0 5-8 9-8 9s-8-4-8-9V6z M8 12l3 3 5-6'],
  advanced: ['维护与支持', '高级', '管理兼容性、备份和隐藏的程序。', 'M4 7h16 M4 17h16 M15 4v6 M9 14v6'],
  logs: ['', '运行日志', '查看启动、退出与异常记录，帮助定位问题。', 'M6 3h9l4 4v14H6z M10 11h5 M10 15h5'],
  help: ['', '帮助中心', '从第一次添加账号，到解决日常使用问题。', 'M9 8a3 3 0 1 1 5 2c-2 1-2 2-2 4 M12 18h.01 M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0'],
  about: ['', '关于与更新', '了解 AgentCockpit、查看发布记录与项目资源。', 'M12 11v6 M12 7h.01 M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0'],
  // 「更多功能」：侧栏「更多」弹层里的 11 个入口，在设置菜单里逐项给介绍与位置。
  // 顺序与 app.js 的 SIDE_MENU_ITEMS 一致；图标是 24 网格的 path 数组（可多段）。
  sessions: ['更多功能', '会话看板', '查看本机各 Agent 的历史会话与词云统计。',
    ['M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z']],
  task_card: ['', '任务卡片', '在桌面跟踪进行中、等你回复和待验收的任务。卡片独立于桌面助手。',
    ['M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2', 'm6 9 2 2 4-4 M14 9h4 M6 16h12']],
  companion: ['', '桌面助手', '悬浮球、桌宠与提醒卡片，桌面随时看额度与待办。',
    ['M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18z', 'M9 10h.01', 'M15 10h.01', 'M8.5 14.5c1.8 1.6 5.2 1.6 7 0']],
  usage: ['', '用量统计', '查看每日用量、模型占比与速率监测。',
    ['M3 3v18h18', 'M7 16v-4', 'M12 16V8', 'M17 16v-7']],
  collab: ['', '协作', '连接 AgentHub 看板，查看工作流、频道、验收与空间。',
    ['M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2', 'M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8z', 'M22 21v-2a4 4 0 0 0-3-3.87', 'M16 3.13a4 4 0 0 1 0 7.75']],
  keys: ['', '密钥管理', '按站点管理接入密钥、接入点与模型。',
    ['m15.5 7.5 2.3 2.3a1 1 0 0 0 1.4 0l2.1-2.1a1 1 0 0 0 0-1.4L19 4', 'm21 2-9.6 9.6', 'M7.5 10a5.5 5.5 0 1 0 0 11 5.5 5.5 0 0 0 0-11z']],
  plans: ['', '订阅套餐', '登记订阅套餐，跟踪多笔额度与到期日。',
    ['m12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83z', 'm22 17.65-9.17 4.16a2 2 0 0 1-1.66 0L2 17.65', 'm22 12.65-9.17 4.16a2 2 0 0 1-1.66 0L2 12.65']],
  proxy: ['', '模型反代', '管理本机反代端口、上游组、路由与请求日志。',
    ['M8 3 4 7l4 4', 'M4 7h16', 'm16 21 4-4-4-4', 'M20 17H4']],
  checkin: ['', '每日签到', '查看各家每日签到状态，一键领取可领积分。',
    ['M8 2v4', 'M16 2v4', 'M5 4h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2z', 'M3 10h18', 'm9 16 2 2 4-4']],
  remote: ['', '远程控制', '用手机扫码远程查看额度、刷新和签到。',
    ['M7 2h10a2 2 0 0 1 2 2v16a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2z', 'M12 18h.01']],
  ext: ['', '扩展管理', '查看与管理跨工具共享的公共扩展。',
    ['M4 4h6v6H4z', 'M14 4h6v6h-6z', 'M4 14h6v6H4z', 'M14 14h6v6h-6z']],
};
function settingsIcon(id) {
  const svg = svgNode('svg', { viewBox: '0 0 24 24', fill: 'none', stroke: 'currentColor', 'stroke-width': 1.7, 'stroke-linecap': 'round', 'stroke-linejoin': 'round', 'aria-hidden': 'true' });
  const paths = SETTINGS_META[id][3];
  for (const d of Array.isArray(paths) ? paths : [paths]) svg.append(svgNode('path', { d }));
  return svg;
}
/* 「更多功能」每一节的介绍、打开方式与相关设置位置。
   open 在点击时才执行（它调的 S / render / cockpitSessions 都是 app.js 里的全局量）。
   companion 比较特殊：它自己就是设置页，悬浮球/桌宠/卡片等开关直接铺在这一节里，
   不再往 外观 里跳。 */
const SETTINGS_FEATURE_META = {
  sessions: {
    intro: '内嵌 AgentFind 会话看板：按 Agent 汇总本机已落盘的会话，支持搜索、查看正文与词云统计；正文存在服务端的来源会如实标注未覆盖。',
    entry: '会话看板是独立页面，可从侧栏或这里直接打开。',
    openLabel: '打开会话看板',
    open: () => cockpitSessions.open(),
  },
  task_card: {
    intro: '关闭窗口只影响本次使用。点 × 后，可从这里或托盘的「显示任务卡片」重新打开。',
  },
  companion: {
    intro: '桌面上的悬浮球、桌宠和提醒卡片，用来显示积分、会话和待办；支持语音播报、贴边收起与深浅色。下面的开关改完立即生效。',
  },
  usage: {
    intro: '按天统计各 Agent 的调用量与 token 用量，展示模型占比和请求速率；数据来自本机会话记录，可在页面顶部切换统计范围。',
    entry: '用量统计是独立页面，可从侧栏或这里直接打开。',
    openLabel: '打开用量统计',
    open: () => { S.view = 'usage'; render(); },
  },
  collab: {
    intro: '连接本机 AgentHub 看板服务（默认 127.0.0.1:8766），集中查看项目进度、Agent 负载与派工时间线，并可切到频道、验收和空间。看板服务未启动时页面会给出启动提示。',
    entry: '协作是独立页面，可从侧栏或这里直接打开。',
    openLabel: '打开协作',
    open: () => { S.view = 'collab'; ensureCollab(false); render(); },
  },
  keys: {
    intro: '把同一站点的密钥归到一组：接入点与模型挂在站点上，改一处就对站内所有密钥生效；支持查找、临期筛选与批量整理。',
    entry: '密钥管理是独立页面，可从侧栏或这里直接打开。',
    openLabel: '打开密钥管理',
    open: () => { S.view = 'keys'; render(); },
  },
  plans: {
    intro: '额度跟着账号走、一次买好几笔、各自到期。可登记订阅套餐（含中转站），支持联网套餐定时同步、临期提醒与全部刷新。',
    entry: '订阅套餐是独立页面，可从侧栏或这里直接打开。',
    openLabel: '打开订阅套餐',
    open: () => { S.view = 'plans'; render(); },
  },
  proxy: {
    intro: '把各 Agent 的模型请求接到本机反代端口（默认 8788），再按上游组和路由分发到不同供应商；页内可看实时路由、反代全景、本地桥与请求日志。',
    entry: '模型反代是独立页面，可从侧栏或这里直接打开；端口与日志保留条数在页内「高级」里改。',
    openLabel: '打开模型反代',
    open: () => { S.view = 'proxy'; render(); },
  },
  checkin: {
    intro: '集中查看各产品的每日签到状态与累计积分，可一键领取今天可领的部分；部分厂商已改为客户端内手动领取，这里会如实标注并提醒。',
    entry: '每日签到是独立页面，可从侧栏或这里直接打开。',
    openLabel: '打开每日签到',
    open: () => { S.view = 'checkin'; render(); },
  },
  remote: {
    intro: '开启后可用手机扫码配对，远程查看各账号额度、刷新状态和领取签到；配对码、公网连接与已配对设备都在这一页管理。',
    entry: '远程控制是独立页面，可从侧栏或这里直接打开。',
    openLabel: '打开远程控制',
    open: () => { S.view = 'remote'; render(); },
  },
  ext: {
    intro: '公共扩展的集中视图：插件 / 连接器 / MCP / 技能。这里只列跨工具共享的扩展（如 ~/.agents/skills）；每个 Agent 自己装的扩展在选中该 Agent 后的账号库页顶部查看。',
    entry: '扩展管理是独立页面，可从侧栏或这里直接打开。',
    openLabel: '打开扩展管理',
    open: () => { S.view = 'ext'; render(); },
  },
};
function settingsNavigate(id) { clearSettingsSearch(); setSection = id; renderSettings(); }
/* 从设置里跳到「外观」的某一块（侧导菜单）：切节后定位并闪一下，
   跟「更多 → 编辑侧导菜单」走同一条 jumpToPanel。 */
function settingsJumpToAppearance(selector) {
  clearSettingsSearch();
  setSection = 'appearance';
  S.view = 'settings';
  renderSettings();
  jumpToPanel(selector);
}
/* 这一项现在在侧栏的哪一格：显示在侧栏上 / 收在「更多」里 / 已隐藏 */
function sideMenuPlacement(id) {
  const a = S.data?.settings?.appearance || {};
  const hidden = Array.isArray(a.side_hidden) ? a.side_hidden : [];
  if (hidden.includes(id)) return '已隐藏（侧栏和「更多」里都不显示）';
  return sideMenuSplit(true).vis.includes(id) ? '显示在侧栏上' : '收在「更多」里';
}
/* 桌面助手的开关：从 设置 → 外观 挪到这里（用户 12-22 点名）。
   用 app.js 的 row / switchCtrl / segCtrl 与 setDesktopWindow / setDesktopSetting，
   跟原面板同一套渲染与落盘路径，视觉也与其它设置行一致。 */
function companionSettingRows() {
  const d = S.data?.settings?.desktop_companion || {};
  return [
    row('悬浮球', '在桌面显示圆形入口，可自由拖动', switchCtrl(d.orb, (v) => setDesktopWindow('orb', v))),
    row('桌宠', '在桌面显示小伙伴，可自由拖动', switchCtrl(d.pet, (v) => setDesktopWindow('pet', v))),
    row('提醒卡片', '显示积分、会话和待办，靠近屏幕边缘可收起', switchCtrl(d.panel, (v) => setDesktopWindow('panel', v))),
    row('语音播报', '播报新提醒和到期的待办', switchCtrl(d.voice, (v) => setDesktopSetting('voice', v))),
    row('等待选择时唤起应用', 'Agent 需要选择时尝试打开对应应用', switchCtrl(d.focus, (v) => setDesktopSetting('focus', v))),
    row('固定展开提醒卡片', '开启后卡片保持展开', switchCtrl(d.pin, (v) => setDesktopSetting('pin', v))),
    row('贴边提示条', '收起后在屏幕边缘留一个可见的提示标签；关闭时只留 3px 细缝，靠近边缘悬停即可展开', switchCtrl(d.edge_hint, (v) => setDesktopSetting('edge_hint', v))),
    row('桌面助手颜色', '选择桌面助手的深浅色', segCtrl([['system', '跟随系统'], ['light', '浅色'], ['dark', '深色']], d.theme || 'system', (v) => setDesktopSetting('theme', v))),
  ];
}
/* 设置 → 更多功能：每个入口一页，给介绍、打开按钮和侧栏位置入口。
   companion 没有「打开」行——它自己就是桌面助手的设置页。
   说明直接铺在行里（不走 row() 的问号悬停）——「当前收在哪儿」得一眼看见。 */
function renderSettingsFeature(body, panel, actBtn, id) {
  const meta = SETTINGS_FEATURE_META[id];
  const line = (label, desc, ctl) => el('div', { class: 'setrow' },
    el('div', {}, el('div', { class: 'lab' }, label), el('div', { class: 'desc' }, desc)),
    el('div', { class: 'ctl' }, ctl));
  const parts = [];
  if (id === 'task_card') {
    const st = S.data.card_status || {};
    const on = !!st.running;
    const control = switchCtrl(on, value => cardCommand(value ? 'show' : 'close'));
    control.disabled = !!st.busy;
    control.setAttribute('aria-label', '显示任务卡片');
    const startup = switchCtrl(S.data.settings.task_card?.enabled, value => setSetting('task_card', 'enabled', value));
    startup.setAttribute('aria-label', '启动驾驶舱时显示');
    const hint = switchCtrl(!!S.data.settings.task_card?.edge_hint, async value => {
      hint.disabled = true;
      const before = !!S.data.settings.task_card?.edge_hint;
      try {
        await setSetting('task_card', 'edge_hint', value);
        if (S.data.settings.task_card?.edge_hint !== value) throw new Error('请检查配置目录的写入权限。');
      } catch (error) {
        S.data.settings.task_card.edge_hint = before;
        renderSettings();
        toast('贴边提示条设置失败，' + String(error), false);
        return;
      }
      await cardCommand('sync_hint');
    });
    hint.setAttribute('aria-label', '任务卡片贴边提示条');
    const reset = actBtn('恢复位置', () => cardCommand('reset'));
    const wall = actBtn('打开便签墙', () => cardCommand('wall'));
    reset.disabled = wall.disabled = !on || !!st.busy;
    const status = st.error || (st.busy ? (on ? '正在关闭…' : '正在启动…') : on ? '已打开。贴边隐藏后仍在运行。' : '已关闭。打开后在桌面置顶，退出驾驶舱时一起关闭。');
    parts.push(line('显示任务卡片', status, control),
      line('启动驾驶舱时显示', '仅影响下次启动，和 Windows 开机自启分开设置。', startup),
      line('贴边提示条', '拖到屏幕边缘后，移开鼠标会自动隐藏。默认不留浮条，悬停原位置可展开。开启后显示状态和任务数。', hint),
      line('恢复位置', '取消贴边，回到屏幕右上方。拖到桌面中间可常驻，旗帜按钮可固定展开。', reset),
      line('便签墙', '默认列出全部卡片记录和手动便签，可筛选进行中、待验收或暂放。按天查看还会包含会话、派工和共同记忆。可搜索并展开历史提问。', wall));
  } else if (id === 'companion') parts.push(...companionSettingRows());
  else if (meta.entry) parts.push(line('打开', meta.entry, actBtn(meta.openLabel, () => meta.open())));
  const data = S.data || {}, cfg = data.settings || {};
  const guide = {
    sessions: ['查不到会话', '先确认来源是否已被索引。只有摘要的来源无法显示逐字正文，跳转能力取决于对应客户端。'],
    companion: ['提醒卡片与任务卡片', '提醒卡片显示积分、会话和待办。跟踪任务和验收结果，请使用独立的任务卡片。', '任务卡片', 'task_card'],
    usage: ['统计范围', '只统计能读取的本机用量记录。服务商的实际余额请在账号或订阅套餐中核对。'],
    collab: ['连接检查', '看板为空时，先确认本机 AgentHub 服务已启动，再检查项目筛选。'],
    keys: ['调整接入点', '更改站点接入点会影响站点下的密钥。AI 识别使用单独的服务配置。', 'AI 识别', 'ai'],
    plans: ['自动同步', '联网套餐按后台间隔检查，当前为 ' + (cfg.quota?.auto_fetch_min || 30) + ' 分钟。手动套餐需要自行更新。', '调整间隔', 'quota', '自动抓取间隔'],
    proxy: ['运行状态', data.proxy?.running ? '正在监听端口 ' + data.proxy.port + '。停止后，使用本机网关的请求会中断，并清理关联模型。' : '当前未运行。启动前检查上游组和端口，使用网关的客户端需要连接对应端口。'],
    checkin: ['自动签到', (cfg.checkin?.enabled ? '已开启。' : '已关闭。') + '请在每日签到页设置领取时间并逐项授权。到点提醒不会代你领取。'],
    remote: ['设备权限', '配对后可在手机上操作账号。不要分享配对码，不再使用时请在远程控制中移除设备并关闭连接。'],
    ext: ['找不到扩展', '确认它是公共扩展还是单个 Agent 的私有扩展。修改公共扩展会影响使用它的多个工具。'],
  }[id];
  if (guide) parts.push(line(guide[0], guide[1], guide[2] ? actBtn(guide[2], () => openSettingsSearchItem({sec:guide[3], target:guide[4]})) : null));
  parts.push(line('侧栏入口', `当前：${sideMenuPlacement(id)}。显隐、顺序和在「侧栏 / 更多」之间的归属都在 外观 → 侧导菜单 里调整。`,
    actBtn('调整侧导菜单', () => settingsJumpToAppearance('#set-navmenu'))));
  body.append(panel(id === 'companion' ? '开关与显示' : SETTINGS_META[id][1],
    el('p', { class: 'settings-copy' }, meta.intro), ...parts));
  if (id === 'task_card') {
    const defaults = {family:'yahei', size:10, spacing:'normal'};
    const text = {...defaults, ...cfg.task_card?.text};
    const save = async change => {
      const next = {...text, ...change};
      const prev = cfg.task_card?.text;
      const controls = Array.from(body.querySelectorAll('[data-card-text]'));
      controls.forEach(c => c.disabled = true);
      try {
        await setSetting('task_card', 'text', next);
        if (Object.keys(defaults).some(k => S.data.settings.task_card?.text?.[k] !== next[k]))
          throw new Error('请检查配置目录的写入权限。');
      } catch (error) {
        (S.data.settings.task_card ||= {}).text = prev;
        if (S.view === 'settings' && setSection === 'task_card') renderSettings();
        toast('卡片文字设置保存失败，' + String(error), false);
        return;
      } finally { controls.forEach(c => c.disabled = false); }
      await cardCommand('sync_style');
    };
    const select = (key, label, options) => {
      const control = el('select', {class:'px-select'}, ...options.map(([value,name]) => el('option',{value:String(value)},name)));
      control.setAttribute('aria-label', label);
      control.dataset.cardText = key;
      control.style.minWidth='0';
      control.style.width='148px';
      control.style.maxWidth='100%';
      control.value = String(text[key]);
      if (control.selectedIndex < 0) control.value = String(defaults[key]);
      control.addEventListener('change', () => save({[key]:key === 'size' ? Number(control.value) : control.value}));
      return control;
    };
    const reset = actBtn('恢复尺寸', () => cardCommand('reset_size'));
    reset.disabled = !data.card_status?.running || !!data.card_status?.busy;
    const restore = actBtn('恢复默认文字', () => save(defaults));
    restore.dataset.cardText = 'restore';
    body.append(panel('尺寸与文字',
      line('卡片尺寸', '拖动四边或四角调整大小，松手后记住尺寸。默认宽度为 396，自动显示最多六行。打开卡片后可恢复默认尺寸，保留位置。', reset),
      line('卡片字体', '只改变任务卡片。卡片打开时立即生效，关闭时保存到下次打开。', select('family','卡片字体',[
        ['yahei','微软雅黑 UI'],['deng','等线'],['song','宋体'],['hei','黑体'],['kai','楷体']])),
      line('文本大小', '任务标题使用所选字号，状态和时间小一号。', select('size','卡片字号',
        Array.from({length:9},(_,i)=>[8+i,(8+i)+' 磅'+(i===2?'（默认）':'')]))),
      line('行间距', '调整每条任务的上下留白。字号较大时自动留足文字空间。', select('spacing','卡片行间距',[
        ['compact','紧凑'],['normal','标准'],['loose','宽松']])),
      line('恢复默认文字', '微软雅黑 UI，10 磅，标准行间距。保留卡片尺寸。', restore)));
  }
  if (id === 'task_card') body.append(panel('刷新与状态',
    el('p', {class:'settings-copy'}, '卡片每 4 秒检查一次，自动读取可复用 20 秒内的结果。点 ↻ 立即重读本地索引。上游尚未写入的会话需要等索引更新。'),
    el('p', {class:'settings-copy'}, '首次补回最近 24 小时的会话。Codex 派出的子任务和附属侧边对话不单独列入验收。收录后会保存在本机，停止活动或 Agent 返回结果只会转为「待验收」，不会自动移出清单。'),
    el('p', {class:'settings-copy'}, '点会话条目打开原会话。星标把重点任务排到前面，再点取消。单击时钟将任务暂放在末尾，保留到你主动恢复。点击底部「暂放」查看，再点时钟恢复。'),
    el('p', {class:'settings-copy'}, '右键时钟可选 30 分钟后、2 小时后或明天 09:00 自动恢复排序。暂放和定时都不会暂停 Agent 或自动验收。便签墙也能筛选重点、暂放和稍后。'),
    el('p', {class:'settings-copy'}, '点 ✓ 验收完成，或右键忽略。误操作可在「便签墙 → 全部卡片记录」选择已完成或已忽略，再点恢复或取消忽略。'),
    el('p', {class:'settings-copy'}, '优先使用客户端的运行和结束记录。信号不足时，根据近期活动估计状态。便签墙打开时每 4 秒同步一次，任务状态与本机验收标记分开保存。'),
    el('p', {class:'settings-copy'}, '打开会话时会显示定位进度。部分客户端只能切到应用，未确认具体会话时请按提示用标题查找。'),
    el('p', {class:'settings-copy'}, '需要本机 Python 和 Tk。启动失败请检查运行环境及端口 8794，跳转失败请检查 AgentFind 服务。')));

}
function settingsLink(label, path = '', cls = '') {
  const link = el('a', { class: `btn ${cls}`, href: COCKPIT_REPO + path, target: '_blank', rel: 'noopener noreferrer' }, label, el('span', { aria: { hidden: 'true' } }, ' ↗'));
  link.addEventListener('click', async (event) => {
    if (!window.__TAURI_INTERNALS__) return;
    event.preventDefault();
    try {
      const result = await invoke('action', { payload: { action: 'open_project_link', path } });
      if (!result.ok) toast(result.msg, false);
    } catch (error) { toast(`打开链接失败：${error}`, false); }
  });
  return link;
}
/* 左栏搜索栏（照 SnowShot 的「搜索功能」）：搜的是**具体设置项**，不是只到节名。
   SETTINGS_ITEM_ROWS 把每节里的设置行/面板按 [节, 标题, 说明, 路径标签?, 定位目标?] 列出来，
   再加 10 个「更多功能」的入口行；输入后在搜索框下方弹出结果（标题 + 说明 + 所属路径），
   点击/回车跳到对应设置节并滚到那一行闪一下。SETTINGS_SEARCH_TERMS 是每节的别名关键词，
   让「端口」「悬浮球」「开机」这类说法也能命中该节下的条目。 */
const SETTINGS_SEARCH_TERMS = {
  profile: ['昵称', '备注', '名字', '机器名'],
  general: ['开机', '自启动', '自动启动', '关闭窗口', '托盘', '退出', '临期提醒', '弹窗', '刷新间隔', '轮询', '自动发现', '扫描'],
  appearance: ['主题', '深色', '浅色', '暗色', '密度', '紧凑', '字号', '字体', '导航栏', '宽度', '侧栏', '侧导菜单', '更多', '设置菜单', '品牌', 'logo', '图标', '颜色'],
  quota: ['过期', '到期', '临期', '提醒', '自动抓取', '间隔', '台账', '历史记录'],
  discovery: ['发现', '扫描', '未识别', '待确认', '收录', '自动发现'],
  ai: ['ai', '识别', '截图', 'ocr', '模型', 'api key', 'base url', '连通性', '视觉', '百炼', '多模态'],
  storage: ['存储', '数据目录', '数据根', '磁盘', '空间', '迁移', '换盘', '搬到别的盘', '清理', '缓存', '大文件'],
  security: ['凭据', '密码', '主密码', '保管箱', '加密', '锁定', '解锁', 'vault', '保护'],
  advanced: ['高级', '多开', '重置', '数据目录', '备份', '隐藏', '未安装', '手动添加', '程序', '快捷方式', 'windows 集成'],
  logs: ['日志', 'lifecycle', '启动', '退出', 'panic', '崩溃', '异常'],
  help: ['帮助', '教程', '引导', '手册', '常见问题', 'faq', '反馈', '搜索问题'],
  about: ['关于', '版本', '更新', 'github', '许可', '许可证', '免责', '隐私', '数据与隐私', '本机信息'],
  sessions: ['会话', '看板', 'agentfind', '历史', '词云', '聊天记录', '搜索会话'],
  task_card: ['任务卡片', '任务便签', '便签墙', '进行中', '待验收', '任务记录', '等你回复', '刷新', '贴边', '浮条', '贴边提示条', '置顶', '恢复位置', '任务清单'],
  companion: ['桌面助手', '悬浮球', '桌宠', '提醒卡片', '语音', '播报', '贴边', '颜色', '唤起', '固定展开', '设置'],
  usage: ['用量', '统计', 'token', '模型占比', '速率', '消耗', '花费', '每日用量'],
  collab: ['协作', 'agenthub', '看板', '频道', '验收', '空间', '派工', '工作流', '8766'],
  keys: ['密钥', 'key', 'api key', '站点', '接入点', '模型', '中转', '批量', '查重', '临期'],
  plans: ['套餐', '订阅', 'coding plan', '额度', '续费', '到期', '中转站', '同步'],
  proxy: ['反代', '代理', '端口', '8788', '上游', '路由', '供应商', '本地桥', '模型反代', '请求日志'],
  checkin: ['签到', '每日', '领取', '积分', '福利', '自动签到'],
  remote: ['远程', '手机', '扫码', '二维码', '配对', '公网', '设备', '远控'],
  ext: ['扩展', '插件', '连接器', 'mcp', '技能', 'skill', '公共扩展', '共享'],
};
/* [节, 条目标题, 说明, 路径标签(可选，默认节名), 定位目标(可选，默认同标题)] */
const SETTINGS_ITEM_ROWS = [
  ['profile', '昵称', '显示在窗口标题与备份文件名里，方便多机辨认是谁的配置'],
  ['profile', '备注', '这台机器的说明'],
  ['general', '开机自动启动', '登录后驻留托盘，继续监控额度与临期提醒'],
  ['general', '关闭窗口时', '关闭窗口后收进托盘继续监控，或直接退出；托盘菜单的「退出」始终可彻底结束'],
  ['general', '临期提醒自动弹窗', '管理驾驶舱弹窗及后台系统通知'],
  ['general', '界面刷新间隔', '进程与额度状态的轮询频率，越小越跟手越费电'],
  ['general', '自动发现 Agent', '启动时扫描，安装记录或程序入口变化后自动复扫；关闭后可在侧栏手动扫描'],
  ['appearance', '图标外观', '应用图标跟随主题或固定浅色 / 深色', '外观 / 应用图标'],
  ['appearance', '自定义图标', '上传浅色 / 深色图标图片，仅保存在本机', '外观 / 应用图标', '应用图标'],
  ['appearance', '恢复 Copper 默认图标', '一键恢复默认的 Copper 图标', '外观 / 应用图标', '应用图标'],
  ['task_card', '显示任务卡片', '显示或关闭桌面任务清单，托盘同步', '更多功能 / 任务卡片'],
  ['task_card', '启动驾驶舱时显示', '下次启动自动打开任务卡片', '更多功能 / 任务卡片'],
  ['task_card', '贴边提示条', '任务卡片贴边提示条、浮条和自动隐藏', '更多功能 / 任务卡片'],
  ['task_card', '恢复位置', '取消贴边，找回卡片', '更多功能 / 任务卡片'],
  ['task_card', '便签墙', '查看历史任务、恢复已处理任务和添加便签', '更多功能 / 任务卡片'],
  ['task_card', '卡片尺寸', '任务卡片大小、拉伸、压缩、宽度、高度、恢复尺寸', '更多功能 / 任务卡片'],
  ['task_card', '卡片字体', '任务卡片字体、微软雅黑、等线、宋体、黑体、楷体', '更多功能 / 任务卡片'],
  ['task_card', '文本大小', '卡片字号、任务卡片字号、卡片文本大小、恢复默认文字', '更多功能 / 任务卡片'],
  ['task_card', '行间距', '卡片行高、行距、紧凑、宽松', '更多功能 / 任务卡片'],
  ['task_card', '刷新与状态', '重点、星标、时钟、暂放、待办、稍后处理、现在处理、待验收、保留任务记录、恢复、手动刷新和数据来源', '更多功能 / 任务卡片'],
  ['companion', '悬浮球', '在桌面显示圆形入口，可自由拖动', '更多功能 / 桌面助手'],
  ['companion', '桌宠', '在桌面显示小伙伴，可自由拖动', '更多功能 / 桌面助手'],
  ['companion', '提醒卡片', '显示积分、会话和待办，靠近屏幕边缘可收起', '更多功能 / 桌面助手'],
  ['companion', '语音播报', '播报新提醒和到期的待办', '更多功能 / 桌面助手'],
  ['companion', '等待选择时唤起应用', 'Agent 需要选择时尝试打开对应应用', '更多功能 / 桌面助手'],
  ['companion', '固定展开提醒卡片', '开启后卡片保持展开', '更多功能 / 桌面助手'],
  ['companion', '贴边提示条', '收起后在屏幕边缘留一个可见的提示标签；关闭时只留 3px 细缝', '更多功能 / 桌面助手'],
  ['companion', '桌面助手颜色', '选择桌面助手的深浅色', '更多功能 / 桌面助手'],
  ['appearance', '主题', '深色石墨 + 琥珀金；浅色暖纸 + 深琥珀', '外观'],
  ['appearance', '界面密度', '紧凑模式缩小间距，一屏能看更多账号', '外观'],
  ['appearance', '字号', '小 / 标准 / 大 / 特大', '外观'],
  ['appearance', '导航栏宽度', '调整左侧导航栏宽度；也可以拖动竖线，双击恢复默认', '外观'],
  ['appearance', '侧栏形态', '只剩一列程序图标，悬停可看名字；点 « / » 或 Ctrl+B 切换', '外观'],
  ['appearance', '侧导菜单', '决定哪些入口显示在侧栏、哪些收进「更多」，可拖动排序', '外观'],
  ['appearance', '「设置」菜单', '侧栏「设置」弹层里放哪些项、按什么顺序', '外观'],
  ['quota', '黄色提醒：过期前多少天', '顶栏的「临期 N」徽章里会出现该账号'],
  ['quota', '红色提醒：过期前多少天', '更紧急的临期阈值，徽章变红'],
  ['quota', '自动抓取间隔', '账号额度和联网套餐后台检查频率'],
  ['quota', '历史到期记录', '保留所有见过的到期记录，已过期、已消失的都在'],
  ['discovery', '扫描 Agent', '扫描本机已安装的程序，找出可以收录的 Agent'],
  ['discovery', '搜索程序', '在发现列表里按名称、发布者或路径筛选'],
  ['discovery', '筛选程序', '按待确认 / 已识别 / 已排除筛选候选'],
  ['discovery', '手动添加', '选择本机程序文件手动登记'],
  ['discovery', '本地规则 JSON', '自定义发现规则，验证并导入'],
  ['discovery', '额外扫描目录', '指定额外扫描目录，每行一个'],
  ['ai', 'Base URL', 'OpenAI 兼容接口地址，程序请求 <Base URL>/chat/completions'],
  ['ai', 'API Key', '只存本机，落盘前进加密保管箱；发请求时由程序拼进 Authorization 头'],
  ['ai', '文本模型', '解析 key 清单这类纯文字任务用的快模型'],
  ['ai', '截图模型', '识别截图用的视觉模型'],
  ['ai', '获取模型列表', '向 <Base URL>/models 发一次请求，列出支持的模型'],
  ['ai', '连通性测试', '发一句「只回复 OK」验证地址、Key、模型三者是否配对'],
  ['ai', '积分截图 → 逐笔额度', '在账号卡片「额度与用量 → 截图识别」里识别积分截图'],
  ['ai', '活动截图 → 一条福利', '在「福利活动 → 添加福利」表单里粘贴截图'],
  ['ai', '文字 / 截图 → API 台账', '「快速登记」先跑本机规则，认不出才交给模型'],
  ['storage', '驾驶舱的数据根', '配置、账号数据、备份、共用大文件与加密保管箱的位置'],
  ['storage', '所在盘剩余空间', '当前盘与系统盘的剩余空间'],
  ['storage', '目标目录', '搬到别的盘：填一个本地固定 NTFS 盘上的空目录'],
  ['storage', '开始迁移', '复制 → 校验 → 改路径 → 重挂入口 → 原位置留底'],
  ['storage', '退回原来的位置', '把指针和入口链接改回旧位置'],
  ['storage', '多账号共用大文件', '可再生的大目录收进 shared/ 只留一份，账号目录里挂链接'],
  ['storage', '换号入口', '各 Agent 的账号切换入口位置'],
  ['storage', '可回收的残留', '扫描可以安全清理的残留文件'],
  ['security', '凭据保护', '本机保护层级：DPAPI + 加密保管箱'],
  ['security', '保管箱', '站点 Key、AI 识别 Key、账号 token 整包加密存进 vault.json'],
  ['security', '现在的保护层级', '查看当前生效的加密保护方式'],
  ['security', '已收多少凭据', '保管箱里已加密保存的凭据数量'],
  ['security', '文件位置', '密文文件 vault.json 的位置，跟着数据根走'],
  ['security', '输入主密码', '解锁保管箱'],
  ['security', '新主密码', '设置第二层主密码（至少 6 位）'],
  ['security', '改主密码', '先解锁，再用新随机盐重新派生并整包重加密'],
  ['advanced', '重置多开能力判定', '清掉实测记录，下次启动账号时重新判断该产品能否独立目录多开'],
  ['advanced', '打开数据目录', '账号档案、备份、设置都在这里'],
  ['advanced', '账号备份', '把某个账号的整个数据目录打包成 zip 存到 backups/'],
  ['advanced', '登记一个本机程序', '自动扫描认不出来的程序：填可执行文件路径即可'],
  ['advanced', '显示未安装的程序', '登记表里预置了十几个 Agent 的默认安装位置，默认只显示装了或有账号卡的'],
  ['advanced', '已隐藏的程序', '这里列出已被隐藏的程序，点「恢复显示」放回左侧列表'],
  ['logs', '运行日志', '查看启动、退出、panic 记录，帮助定位问题'],
  ['help', '开始新手引导', '跟随引导熟悉主界面：选择 Agent → 添加账号 → 完成登录 → 查看额度'],
  ['help', '使用手册', '查阅完整使用手册'],
  ['help', '搜索问题', '在常见问题里搜索，例如：换号、额度、数据'],
  ['help', '查看运行日志', '遇到异常时先看运行日志'],
  ['help', '反馈问题', '提交反馈请说明版本、操作步骤与实际结果'],
  ['help', '重新检测多开能力', '清除检测记录，下次启动账号时重新判断'],
  ['about', '应用版本', '反馈问题时可复制版本信息，不包含账号与密钥'],
  ['about', '数据目录', '应用数据保存位置，可一键打开'],
  ['about', '数据与隐私', '账号配置保存在本机，凭据由加密保管箱保护'],
  ['about', '文档与支持', '帮助中心、使用手册与问题反馈入口'],
  ['about', '许可与致谢', 'MIT License · 基于 Tauri、Rust 与 WebView2 构建'],
  ['about', '法律与免责', '查看完整免责条款与反代风险说明'],
];
let settingsSearchIndex = null;
function settingsSearchItems() {
  if (settingsSearchIndex) return settingsSearchIndex;
  const list = [];
  const push = (sec, label, desc, tag, target) => {
    const path = tag || SETTINGS_META[sec]?.[1] || '';
    list.push({
      sec, label, desc: desc || '', tag: path,
      target: target === undefined ? label : target,
      text: [label, desc, path].filter(Boolean).join(' ').toLowerCase(),
      kw: (SETTINGS_SEARCH_TERMS[sec] || []).join(' ').toLowerCase(),
    });
  };
  for (const [sec, label, desc, tag, target] of SETTINGS_ITEM_ROWS) push(sec, label, desc, tag, target);
  for (const [id, meta] of Object.entries(SETTINGS_FEATURE_META)) {
    const title = SETTINGS_META[id][1];
    // companion 没有「打开」行（设置就在本节），其它 9 项才有一条打开独立页面的入口
    if (meta.openLabel && meta.entry) push(id, meta.openLabel, meta.entry, `更多功能 / ${title}`, '打开');
    push(id, `${title} · 侧栏入口`, '查看这一项现在在侧栏的位置，或调整显隐与顺序', `更多功能 / ${title}`, '侧栏入口');
  }
  settingsSearchIndex = list;
  return list;
}
function settingsSearchHits(q) {
  const terms = String(q || '').trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (!terms.length) return [];
  const direct = [];
  const viaKeyword = [];
  for (const item of settingsSearchItems()) {
    if (terms.every((t) => item.text.includes(t))) {
      const label = item.label.toLowerCase();
      // 标题直接命中的排前面；同分保持清单原顺序（Array.sort 稳定）
      direct.push({ item, score: terms.every((t) => label.includes(t)) ? 0 : 1 });
    } else if (terms.every((t) => item.kw.includes(t))) {
      // 别名关键词只在没有条目直接命中时兜底（如「端口」→ 模型反代），避免「开机」把整节都拉出来
      viaKeyword.push(item);
    }
  }
  if (direct.length) return direct.sort((a, b) => a.score - b.score).slice(0, 40).map((x) => x.item);
  return viaKeyword.slice(0, 40);
}
let settingsSearchPop = null;
let settingsSearchActive = 0;
let settingsSearchHitsNow = [];
function closeSettingsSearchPop() {
  if (settingsSearchPop) { settingsSearchPop.remove(); settingsSearchPop = null; }
}
function positionSettingsSearchPop() {
  if (!settingsSearchPop) return;
  const box = document.querySelector('.setnav-searchbox');
  if (!box) return;
  const r = box.getBoundingClientRect();
  const zoom = Number(document.body.style.zoom) || 1;
  const left = Math.max(8, r.left / zoom);
  const top = r.bottom / zoom + 6;
  const width = Math.min(460, Math.max(260, window.innerWidth / zoom - left - 16));
  settingsSearchPop.style.left = `${left}px`;
  settingsSearchPop.style.top = `${top}px`;
  settingsSearchPop.style.width = `${width}px`;
  settingsSearchPop.style.maxHeight = `${Math.max(160, window.innerHeight / zoom - top - 16)}px`;
}
function markSettingsSearchActive() {
  if (!settingsSearchPop) return;
  settingsSearchPop.querySelectorAll('.ssp-item').forEach((n, i) => {
    n.classList.toggle('active', i === settingsSearchActive);
    n.setAttribute('aria-selected', String(i === settingsSearchActive));
  });
  settingsSearchPop.querySelector('.ssp-item.active')?.scrollIntoView({ block: 'nearest' });
}
function openSettingsSearchItem(item) {
  closeSettingsSearchPop();
  clearSettingsSearch();
  settingsNavigate(item.sec);
  if (!item.target) return;
  requestAnimationFrame(() => requestAnimationFrame(() => {
    const body = $('set-body');
    if (!body) return;
    const norm = (s) => String(s || '').replace(/\s+/g, '');
    const want = norm(item.target);
    const lab = [...body.querySelectorAll('.setrow .lab')].find((n) => norm(n.textContent).startsWith(want));
    const hit = lab ? lab.closest('.setrow')
      : [...body.querySelectorAll('.panel h2')].find((n) => norm(n.textContent).startsWith(want));
    if (!hit) return;
    try { hit.scrollIntoView({ block: 'center', behavior: 'smooth' }); } catch { hit.scrollIntoView(); }
    hit.classList.remove('jump');
    void hit.offsetWidth;      // 强制重排，同一项连着点两次也要重放高亮
    hit.classList.add('jump');
    setTimeout(() => hit.classList.remove('jump'), 1400);
  }));
}
function drawSettingsSearchPop() {
  const input = document.querySelector('.setnav-search-input');
  if (!input) return;
  const q = input.value;
  const clearBtn = document.querySelector('.setnav-search-clear');
  if (clearBtn) clearBtn.hidden = !q;
  settingsSearchHitsNow = settingsSearchHits(q);
  if (!String(q).trim()) { closeSettingsSearchPop(); return; }
  if (!settingsSearchPop) {
    settingsSearchPop = el('div', { class: 'setnav-search-pop', role: 'listbox', aria: { label: '设置搜索结果' } });
    document.body.appendChild(settingsSearchPop);
  }
  settingsSearchPop.replaceChildren();
  if (!settingsSearchHitsNow.length) {
    settingsSearchPop.append(el('div', { class: 'ssp-empty' }, '没有匹配的设置项，换个关键词试试'));
  } else {
    if (settingsSearchActive >= settingsSearchHitsNow.length) settingsSearchActive = 0;
    settingsSearchHitsNow.forEach((item, i) => {
      const node = el('div', { class: `ssp-item${i === settingsSearchActive ? ' active' : ''}`, role: 'option', aria: { selected: String(i === settingsSearchActive) } },
        el('div', { class: 'ssp-main' },
          el('b', {}, item.label),
          item.desc ? el('span', {}, item.desc) : null),
        el('span', { class: 'ssp-tag', title: item.tag }, item.tag));
      node.addEventListener('mouseenter', () => { settingsSearchActive = i; markSettingsSearchActive(); });
      node.addEventListener('click', (e) => { e.stopPropagation(); openSettingsSearchItem(item); });
      settingsSearchPop.append(node);
    });
  }
  positionSettingsSearchPop();
}
function clearSettingsSearch() {
  const input = document.querySelector('.setnav-search-input');
  if (input && input.value) input.value = '';
  const clearBtn = document.querySelector('.setnav-search-clear');
  if (clearBtn) clearBtn.hidden = true;
  settingsSearchActive = 0;
  settingsSearchHitsNow = [];
  closeSettingsSearchPop();
}
function renderSettingsNavigation(nav) {
  const searchLi = el('li', { class: 'setnav-search' });
  const box = el('div', { class: 'setnav-searchbox' });
  const ico = svgNode('svg', { viewBox: '0 0 16 16', fill: 'none', stroke: 'currentColor', 'stroke-width': 1.6, 'stroke-linecap': 'round', 'aria-hidden': 'true' });
  ico.append(svgNode('circle', { cx: 7, cy: 7, r: 4.3 }), svgNode('path', { d: 'm10.3 10.3 3.4 3.4' }));
  const input = el('input', { type: 'text', class: 'setnav-search-input', placeholder: '搜索设置', autocomplete: 'off', spellcheck: 'false', aria: { label: '搜索设置' } });
  const clearBtn = el('button', { type: 'button', class: 'setnav-search-clear', title: '清空搜索', aria: { label: '清空搜索' }, hidden: true }, '×');
  input.addEventListener('input', () => { settingsSearchActive = 0; drawSettingsSearchPop(); });
  input.addEventListener('focus', () => { if (input.value.trim()) { settingsSearchActive = 0; drawSettingsSearchPop(); } });
  input.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      clearSettingsSearch();
      input.focus();
    } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      if (!settingsSearchHitsNow.length) return;
      e.preventDefault();
      const n = settingsSearchHitsNow.length;
      settingsSearchActive = (settingsSearchActive + (e.key === 'ArrowDown' ? 1 : n - 1)) % n;
      markSettingsSearchActive();
    } else if (e.key === 'Enter') {
      e.preventDefault();
      const hit = settingsSearchHitsNow[settingsSearchActive] || settingsSearchHitsNow[0];
      if (hit) openSettingsSearchItem(hit);
    }
  });
  clearBtn.addEventListener('click', () => { clearSettingsSearch(); input.focus(); });
  box.append(ico, input, clearBtn);
  searchLi.append(box);
  nav.append(searchLi);
  for (const [id] of SET_SECTIONS) {
    const [group, label] = SETTINGS_META[id];
    if (group) nav.append(el('li', { class: 'settings-group' }, group));
    const button = el('button', { type: 'button', data: { sec: id }, aria: { current: String(id === setSection) } }, settingsIcon(id), label);
    button.addEventListener('click', () => settingsNavigate(id));
    nav.append(el('li', { data: { sec: id } }, button));
  }
  // 点结果面板和搜索框以外的地方只收起下拉，不清输入；窗口变化时跟着搜索框重新定位
  document.addEventListener('click', (e) => {
    if (!settingsSearchPop) return;
    if (e.target.closest?.('.setnav-search-pop') || e.target.closest?.('.setnav-searchbox')) return;
    closeSettingsSearchPop();
  });
  window.addEventListener('resize', positionSettingsSearchPop);
}
let expiryLedgerCache = null;
let expiryLedgerOpen = false;
function expiryLedgerSection() {
  const details = el('details', { class: 'expiry-ledger-details' });
  const summary = el('summary', {}, '全部到期记录（历史台账）');
  const meta = el('div', { class: 'expiry-ledger-meta' }, el('span', {}, '展开后读取'));
  const list = el('div', { class: 'expiry-ledger-list' });
  const more = btn('显示更多', 'sm', () => drawMore());
  more.hidden = true;
  const refresh = btn('刷新', 'sm', () => load(true));
  const CHUNK = 200;
  let sorted = [], shown = 0;
  const fmt = n => n == null || !Number.isFinite(Number(n)) ? '—' : Number(n).toLocaleString('zh-CN', { maximumFractionDigits: 2 });
  const appName = rec => {
    if (String(rec.app_id || '').startsWith('plan:')) return rec.app || '订阅套餐';
    const apps = S.data?.apps || [];
    // 台账统一用 trae-cn；驾驶舱里的程序 id 是 traework-cn，显示名字按别名找
    const alias = rec.app_id === 'trae-cn' ? ['trae-cn', 'traework-cn'] : [rec.app_id];
    const hit = alias.map(id => apps.find(a => a.id === id)).find(Boolean);
    return hit?.name || rec.app || rec.app_id || '';
  };
  function row(rec) {
    const unit = rec.unit || '';
    const expired = rec.expired === true;
    const amount = rec.amount_kind === 'voided' ? `作废 ${fmt(rec.amount)} ${unit}`
      : expired ? `过期前剩余 ${fmt(rec.amount)} ${unit}` : `剩余 ${fmt(rec.amount)} ${unit}`;
    const what = [rec.type, rec.label && rec.label !== rec.type ? rec.label : ''].filter(Boolean).join(' · ');
    return el('div', { class: `expiry-ledger-row${expired ? ' is-expired' : ''}` },
      el('span', { class: 'expiry-ledger-when' }, `${rec.date || ''} ${rec.clock || ''}`.trim()),
      el('span', { class: 'expiry-ledger-who' }, el('b', {}, appName(rec)), rec.account ? ` / ${rec.account}` : ''),
      el('span', { class: 'expiry-ledger-what' }, what,
        rec.used != null && rec.total != null ? ` · 已用 ${fmt(rec.used)}/${fmt(rec.total)} ${unit}` : '',
        rec.gone ? ' · 厂商已不再返回' : ''),
      el('span', { class: 'expiry-ledger-amount' }, expired ? `已过期 · ${amount}` : amount));
  }
  function drawMore() {
    for (let i = 0; i < CHUNK && shown < sorted.length; i++, shown++) list.append(row(sorted[shown]));
    more.hidden = shown >= sorted.length;
    more.textContent = `显示更多（还有 ${sorted.length - shown} 条）`;
  }
  function render(data) {
    const live = [], backfill = [], liveBases = new Set();
    for (const rec of data.records || []) {
      const base = JSON.stringify([rec.app_id || '', rec.expires || '', rec.type || '', rec.label || '', rec.unit || '']);
      if (String(rec.key || '').startsWith('backfill:')) backfill.push([base, rec]);
      else { live.push(rec); liveBases.add(base); }
    }
    sorted = [...live, ...backfill.filter(([base]) => !liveBases.has(base)).map(([, rec]) => rec)]
      .sort((a, b) => (b.expires_time || 0) - (a.expires_time || 0));
    shown = 0; list.replaceChildren();
    meta.replaceChildren(el('span', {}, `共 ${sorted.length} 条`),
      el('code', { title: data.path || '' }, data.path || ''), refresh);
    drawMore();
  }
  async function load(force) {
    if (expiryLedgerCache && !force) { render(expiryLedgerCache); return; }
    meta.replaceChildren(el('span', {}, '正在读取…'), refresh);
    try {
      expiryLedgerCache = await invoke('expiry_ledger_read');
      render(expiryLedgerCache);
    } catch (error) {
      meta.replaceChildren(el('span', {}, `读取失败：${error}`), refresh);
    }
  }
  details.open = expiryLedgerOpen;
  details.addEventListener('toggle', () => {
    expiryLedgerOpen = details.open;
    if (details.open) load(false);
  });
  details.append(summary, meta, list, more);
  if (expiryLedgerOpen && expiryLedgerCache) render(expiryLedgerCache);
  return el('section', { class: 'panel expiry-ledger-panel' },
    el('h2', {}, '历史到期记录'),
    el('p', { class: 'settings-copy' }, '临期弹窗只按所选时间范围显示；这里保留从以前到以后所有见过的到期记录（已过期、已消失的都在），存在 expiry-ledger.json。'),
    details);
}
function settingsPageHeading(body) {
  const [, title, description] = SETTINGS_META[setSection];
  body.append(el('div', { class: 'settings-heading' }, el('h2', {}, title), el('p', {}, description)));
  if (setSection === 'quota') body.append(expiryLedgerSection());
}
let helpQuery = '';
const helpExpanded = new Set();
function renderHelpCenter(body, panel) {
  body.append(panel('开始使用', el('p', { class: 'settings-copy' }, '选择 Agent → 添加账号 → 完成登录 → 查看额度。跟随引导熟悉主界面，或查阅完整使用手册。'),
    el('div', { class: 'settings-actions' }, btn('开始新手引导', 'primary', () => { S.view = 'home'; render(); startTour(); }), settingsLink('使用手册', '/blob/HEAD/docs/USER_MANUAL.md'))));
  const input = el('input', { type: 'search', value: helpQuery, placeholder: '搜索问题，例如：换号、额度、数据…', aria: { label: '搜索帮助' }, class: 'help-search' });
  const list = el('div', { class: 'help-questions' });
  const draw = () => {
    clear(list);
    const matches = HELP.filter(item => (item.t + item.h.replace(/<[^>]*>/g, '')).toLowerCase().includes(helpQuery.toLowerCase().trim()));
    for (const item of matches) {
      const answer = el('div', { class: 'html settings-answer' });
      answer.innerHTML = item.h; // static, bundled help text only
      const details = el('details', { open: helpExpanded.has(item.t) || !!helpQuery.trim() }, el('summary', {}, item.t), answer);
      details.addEventListener('toggle', () => { if (details.open) helpExpanded.add(item.t); else helpExpanded.delete(item.t); });
      list.append(details);
    }
    if (!matches.length) list.append(el('p', { class: 'settings-copy', role: 'status' }, '没有找到相关问题。试试其他关键词，或查看使用手册。'));
  };
  input.addEventListener('input', () => { helpQuery = input.value; draw(); });
  draw();
  body.append(panel('常见问题', input, list));
  body.append(panel('排查与反馈', el('p', { class: 'settings-copy' }, '遇到异常时，先查看运行日志。提交反馈请说明版本、操作步骤与实际结果；截图和日志请先移除账号、密钥等个人信息。'),
    el('div', { class: 'settings-actions' }, btn('查看运行日志', '', () => settingsNavigate('logs')), settingsLink('反馈问题', '/issues/new'), btn('重新检测多开能力', '', () => run('reset_caps'), '清除检测记录，下次启动账号时重新判断'))));
}
function githubMark() {
  const svg = svgNode('svg', { viewBox: '0 0 24 24', fill: 'currentColor', 'aria-hidden': 'true' });
  svg.append(svgNode('path', { d: 'M12 .3a12 12 0 0 0-3.8 23.4c.6.1.8-.3.8-.6v-2.3c-3.3.7-4-1.4-4-1.4-.5-1.4-1.3-1.7-1.3-1.7-1.1-.8.1-.8.1-.8 1.2.1 1.8 1.2 1.8 1.2 1.1 1.8 2.8 1.3 3.5 1 .1-.8.4-1.3.8-1.6-2.7-.3-5.5-1.3-5.5-5.9 0-1.3.5-2.4 1.2-3.2-.1-.3-.5-1.5.1-3.2 0 0 1-.3 3.3 1.2a11.4 11.4 0 0 1 6 0C17.3 4.9 18.3 5.2 18.3 5.2c.6 1.7.2 2.9.1 3.2.8.8 1.2 1.9 1.2 3.2 0 4.6-2.8 5.6-5.5 5.9.4.4.8 1.1.8 2.2v3.4c0 .3.2.7.8.6A12 12 0 0 0 12 .3z' }));
  return svg;
}
function renderAboutSettings(body, panel) {
  const version = S.data.app_version;
  const repoLink = settingsLink('shen1950 / agent-cockpit', '', 'about-repo');
  repoLink.prepend(githubMark());
  body.append(el('section', { class: 'about-hero' }, el('img', { src: brandUrl(S.data.settings?.appearance), data: { 'brand-icon': '' }, alt: 'AgentCockpit 应用图标', width: 104, height: 104 }),
    el('h2', {}, 'AgentCockpit'), el('p', { class: 'about-name' }, 'Agent 驾驶舱'),
    el('span', { class: 'about-version' }, version ? `版本 ${version}` : '版本信息未提供'),
    el('p', { class: 'settings-copy' }, '让 AI 工具、账号与额度井井有条。'), repoLink,
    el('div', { class: 'settings-actions' }, settingsLink('查看最新版本', '/releases/latest', 'primary'), settingsLink('更新日志', '/releases')),
    el('p', { class: 'settings-copy about-note' }, '在 GitHub 发布页查看版本与下载文件。')));
  body.append(el('div', { class: 'about-resources' },
    panel('文档与支持', el('div', { class: 'settings-actions' }, btn('帮助中心', '', () => settingsNavigate('help')), settingsLink('使用手册', '/blob/HEAD/docs/USER_MANUAL.md'), settingsLink('问题反馈', '/issues'))),
    panel('许可与致谢', el('p', { class: 'settings-copy' }, 'MIT License · © 2026 shen1950'), el('p', { class: 'settings-copy' }, '基于 Tauri、Rust 与 WebView2 构建。感谢开源社区与所有参与反馈的用户。'), settingsLink('查看许可证', '/blob/HEAD/LICENSE'))));
  body.append(panel('本机信息', row('应用版本', '反馈问题时可复制此信息，不包含账号与密钥。', btn('复制版本信息', 'sm', () => copyText(`AgentCockpit\n版本：${version || '未知'}\n桌面框架：Tauri 2 / WebView2`))),
    row('数据目录', S.data.data_root || '~/.agent-cockpit/', btn('打开目录', 'sm', () => run('open_data_dir'))),
    row('数据与隐私', '账号配置保存在本机，凭据由加密保管箱保护。AI 识别与额度查询会连接你配置的服务。', btn('凭据安全', 'sm', () => settingsNavigate('security')))));
  body.append(panel('法律与免责',
    el('div', { class: 'legalabout' },
      ...LEGAL_POINTS.map(([title, text]) => el('div', { class: 'legalabout-item' }, el('b', {}, title), el('span', {}, text)))),
    el('p', { class: 'legal-fine' }, LEGAL_ONE_LINE),
    el('div', { class: 'settings-actions' },
      legalLink('完整免责条款', LEGAL_DOC_PATH),
      legalLink('反代风险说明', PROXY_DOC_PATH),
      btn('重新查看反代协议', 'sm', async () => {
        if (await ensureProxyConsent(true)) toast('已重新确认反代协议', true);
      }, '再看一遍启用反代前需要同意的条款'))));
}

function updateCardStatus(status) {
  if (!S.data || !status) return;
  S.data.card_status = status;
  if (!status.running) document.getElementById('task-wall')?.close();
  if (S.view === 'settings' && setSection === 'task_card') renderSettings();
}
async function cardCommand(op) {
  try { updateCardStatus(await invoke('task_card', {op})); }
  catch (error) { toast(String(error), false); }
}
function showTaskWall(port) {
  if (!Number.isInteger(port) || port < 1 || port > 65535) return;
  const old = document.getElementById('task-wall');
  if (old) { old.focus(); return; }
  const dialog = el('dialog', {id:'task-wall', aria:{label:'任务便签墙'}});
  const frame = el('iframe', {title:'任务便签墙', src:'http://127.0.0.1:' + port + '/'});
  frame.setAttribute('sandbox', 'allow-scripts allow-same-origin allow-modals');
  dialog.append(el('div', {}, el('strong', {}, '任务便签墙'), actBtn('关闭', () => dialog.close())), frame);
  document.body.append(dialog);
  dialog.addEventListener('close', () => dialog.remove(), {once:true});
  dialog.showModal();
}
