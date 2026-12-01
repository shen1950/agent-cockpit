/* Antigravity 账号：登录态整机一份（Windows 凭据管理器），切换只切凭据 + 重启客户端。 */
const ANTIGRAVITY_SECTIONS = [['info', '账号概览'], ['auth', '登录管理'], ['quota', '额度与用量'], ['l10n', '界面汉化'], ['danger', '移除账号']];
const ANTIGRAVITY_BUSY = new Set();

async function antigravityAction(action, name = '', extra = {}) {
  const key = ['antigravity_switch', 'antigravity_capture', 'kill'].includes(action) ? 'login-change' : `${action}:${name}`;
  if (ANTIGRAVITY_BUSY.has(key)) return { ok: false, busy: true };
  ANTIGRAVITY_BUSY.add(key);
  try {
    const payload = { action, app: 'antigravity', name, ...extra };
    let result = await invoke('action', { payload });
    if (result?.need_force) {
      if (!await askConfirm('此操作需要关闭 Antigravity。请先保存未完成的内容。',
        { title: '切换 Antigravity 账号', okText: '关闭并切换' })) {
        return { ok: false, cancelled: true };
      }
      result = await invoke('action', { payload: { ...payload, force: true } });
    }
    toast(result?.msg || (result?.ok ? '操作完成' : '操作失败'), !!result?.ok);
    if (result?.ok) await load();
    return result || { ok: false };
  } catch (error) {
    const msg = String(error?.message || error);
    toast(msg, false);
    return { ok: false, msg };
  } finally { ANTIGRAVITY_BUSY.delete(key); }
}

function antigravityOpenButton(instance) {
  const auth = instance.antigravity_auth || {};
  if (auth.current) return btn('打开窗口', 'primary sm', () => antigravityAction('launch', instance.name));
  if (auth.ready) return btn('切换并打开', 'primary sm', () => antigravityAction('antigravity_switch', instance.name));
  return btn('添加登录凭据', 'primary sm', () => openDetail('antigravity', instance.name, 'auth'));
}

function antigravityDetailPanel(instance, section) {
  const name = instance.name, auth = instance.antigravity_auth || {};
  const current = !!(auth.current || instance.logged_in);
  const info = (label, value, note) => chatgptInfoRow(label, value, note);
  const loginState = auth.auth_status === 'locked' ? '保管箱未解锁' : auth.ready ? '凭据已保存' : '需要登录';
  if (section === 'quota') return secPanel('额度与用量',
    el('div', { class: 'cpt-actions' }, btn('刷新额度', 'sm', () => refreshQuota('antigravity', name))),
    quotaPanel(instance));
  if (section === 'auth') return secPanel('登录管理', el('div', { class: 'cpt-settings' },
    info('登录账号', auth.account || name), info('凭据状态', loginState),
    el('div', { class: 'cpt-actions' },
      current || auth.ready ? antigravityOpenButton(instance) : null,
      btn('重新授权 / 导入', 'sm', () => openAntigravityAdd({ existingName: name })),
      current && auth.ready ? btn('移除凭据', 'danger sm', () => antigravityAction('antigravity_remove', name)) : null)));
  if (section === 'l10n') return antigravityL10nPanel();
  if (section === 'danger') return secPanel('移除账号', el('div', { class: 'cpt-settings' },
    el('p', {}, '仅移除卡片。登录凭据与本机数据保留。'),
    el('div', { class: 'cpt-actions' }, btn('移除账号', 'danger sm', async () => {
      if (await del('antigravity', name)) closeDetailNow();
    }))));
  return secPanel('账号概览', el('div', { class: 'cpt-settings' },
    el('div', { class: 'cpt-account-head' }, el('strong', {}, name),
      el('span', { class: `cpt-status${auth.ready ? ' is-ready' : ''}` }, current ? '当前账号' : loginState)),
    info('登录账号', auth.account || name),
    info('额度', 'Google AI Pro / Free 按套餐'),
    el('div', { class: 'cpt-actions' }, antigravityOpenButton(instance), btn('修改名称', 'sm', () => renameAccount('antigravity', name))),
    quotaPanel(instance)));
}

/* —— 界面汉化：接入 Obsidian Prism 运行时宿主汉化（不修改 app.asar，无需强杀客户端）。 —— */
let antigravityInstalling = false;

function redrawAntigravityL10n(detail) {
  if (S.detail === detail && detail?.app === 'antigravity' && detail.sec === 'l10n') renderDetail();
}

async function readAntigravityL10n(detail) {
  if (detail.l10nLoading || antigravityInstalling) return;
  detail.l10nLoading = true;
  let timer;
  try {
    const timeout = new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error('读取汉化状态超时，请重试。')), 15000);
    });
    const result = await Promise.race([invoke('antigravity_l10n', { payload: { action: 'status' } }), timeout]);
    detail.l10n = result || { ok: false, msg: '未收到汉化状态，请重试。' };
  } catch (error) {
    detail.l10n = { ok: false, msg: String(error?.message || error) };
  } finally {
    clearTimeout(timer);
    detail.l10nLoading = false;
    redrawAntigravityL10n(detail);
  }
}

async function antigravityL10nAction(detail, action, extra = {}) {
  if (antigravityInstalling || S.detail !== detail || detail.sec !== 'l10n') return;
  antigravityInstalling = true;
  redrawAntigravityL10n(detail);
  try {
    const result = await invoke('antigravity_l10n', { payload: { action, ...extra } });
    if (!result?.ok) throw new Error(result?.msg || '未收到汉化操作结果，请刷新状态。');
    detail.l10n = result;
    if (result.msg) toast(result.msg, true);
  } catch (error) {
    detail.l10n = { ok: false, msg: String(error?.message || error) };
    toast(detail.l10n.msg, false);
  } finally {
    antigravityInstalling = false;
    const current = S.detail;
    if (current !== detail && current?.app === 'antigravity') current.l10n = null;
    if (current) redrawAntigravityL10n(current);
  }
}

function antigravityL10nPanel() {
  const detail = S.detail;
  const panel = (...children) => secPanel('界面汉化', ...children);
  const hint = text => el('p', { class: 'hintline', role: 'status' }, text);
  if (antigravityInstalling) return panel(hint('正在更新 Obsidian Prism 汉化配置…'));
  if (!detail.l10n && !detail.l10nLoading) void readAntigravityL10n(detail);
  if (detail.l10nLoading) return panel(hint('正在读取汉化状态…'));
  const refresh = btn('刷新状态', 'sm', () => {
    detail.l10n = null;
    redrawAntigravityL10n(detail);
  });
  const s = detail.l10n;
  if (!s?.ok) return panel(hint(s?.msg || '无法读取汉化状态'), refresh);
  if (!s.installed) {
    return panel(
      hint('未检测到 Obsidian Prism 插件（~/.gemini/config/plugins/obsidian-prism）。请先安装 Obsidian Prism 后刷新状态。'),
      refresh);
  }
  const langLabel = s.language === 'zh-TW' ? '繁體中文' : s.language === 'zh-CN' ? '简体中文' : s.language === 'auto' ? '跟随系统（auto）' : (s.language || '未知');
  const hostMode = s.host_localization === 'off' ? '已关闭' : s.host_localization === 'on' ? '已开启' : '自动（auto）';
  return panel(
    el('div', { class: 'cpt-settings' },
      chatgptInfoRow('汉化引擎', `Obsidian Prism${s.version ? ` v${s.version}` : ''}`),
      chatgptInfoRow('插件状态', s.enabled ? '已启用' : '未启用'),
      chatgptInfoRow('宿主汉化', `${hostMode} · ${langLabel}`),
      chatgptInfoRow('生效状态', s.localized ? '已汉化（运行时注入，无需改 app.asar）' : '未启用中文汉化')),
    el('div', { class: 'cpt-actions' },
      refresh,
      s.localized
        ? btn('关闭汉化', 'sm', () => antigravityL10nAction(detail, 'disable'))
        : btn('开启简体中文', 'primary sm', () => antigravityL10nAction(detail, 'enable', { language: 'zh-CN' })),
      s.localized && s.language !== 'zh-TW'
        ? btn('切换繁體中文', 'sm', () => antigravityL10nAction(detail, 'enable', { language: 'zh-TW' }))
        : null,
      s.localized && s.language !== 'zh-CN'
        ? btn('切换简体中文', 'sm', () => antigravityL10nAction(detail, 'enable', { language: 'zh-CN' }))
        : null));
}

function renderAntigravityDetail(detail, instance) {
  $('im-save').hidden = true;
  if (!ANTIGRAVITY_SECTIONS.some(([id]) => id === detail.sec)) detail.sec = 'info';
  const nav = $('im-nav'); clear(nav);
  for (const [id, label] of ANTIGRAVITY_SECTIONS) {
    if (id === 'danger') nav.appendChild(el('li', { class: 'sep' }));
    const button = btn(label, id === 'danger' ? 'danger' : '', () => {
      if (id === 'l10n' && detail.sec !== id) detail.l10n = null;
      detail.sec = id; detail.scroll = 0; renderDetail();
    });
    button.setAttribute('aria-current', String(id === detail.sec));
    nav.appendChild(el('li', {}, button));
  }
  const body = $('im-body'); clear(body);
  body.appendChild(antigravityDetailPanel(instance, detail.sec));
  restoreScroll(body, detail.scroll || 0);
}

function openAntigravityAdd(options = {}) {
  const overlay = el('div', { class: 'cpt-overlay' });
  const status = el('div', { class: 'hintline', role: 'status', aria: { live: 'polite' } });
  const actions = el('div', { class: 'cpt-actions' });
  const waiting = el('div', { hidden: true });
  const title = options.existingName ? '更新 Antigravity 登录' : '添加 Antigravity 账号';
  const name = options.existingName || '';
  let phase = 'idle', closed = false, flow = '', timer;
  const call = (action, extra = {}) => invoke('action', { payload: { app: 'antigravity', name, action, ...extra } });
  const message = text => { status.textContent = text; status.hidden = !text; };
  const buttons = [];
  const setPhase = next => {
    phase = next;
    for (const button of buttons) button.disabled = next !== 'idle';
    waiting.hidden = next !== 'waiting';
    choices.hidden = next === 'waiting';
  };
  const close = () => {
    clearTimeout(timer);
    closed = true;
    overlay.remove();
    document.removeEventListener('keydown', onEscape, true);
  };
  const saved = async email => {
    close();
    S.cur = 'antigravity';
    if (options.existingName && S.detail) S.detail.sec = 'info';
    toast('已保存账号 ' + email, true);
    await load();
  };
  const cancel = async dismiss => {
    if (phase === 'cancelling') return;
    const id = flow;
    if (id) {
      setPhase('cancelling');
      clearTimeout(timer);
      try {
        const r = await call('antigravity_oauth_cancel', { flow_id: id });
        if (!r?.ok) throw new Error(r?.msg || '请重试');
        if (r.status === 'success') { await saved(r.detail); return; }
      } catch (_) {
        setPhase('waiting');
        message('暂时无法确认是否已取消。可以重试取消，或等待登录结果。');
        timer = setTimeout(() => poll(id), 1500);
        return;
      }
    }
    flow = '';
    if (dismiss) close();
    else { setPhase('idle'); message('已取消登录，可以重新选择账号。'); }
  };
  function onEscape(event) {
    if (event.key !== 'Escape') return;
    event.preventDefault(); event.stopImmediatePropagation();
    void cancel(true);
  }
  const poll = async id => {
    if (closed || flow !== id || phase !== 'waiting') return;
    try {
      const r = await call('antigravity_oauth_status', { flow_id: id });
      if (closed || flow !== id || phase !== 'waiting') return;
      if (!r?.ok) throw new Error();
      if (r.status === 'success') { flow = ''; await saved(r.detail); return; }
      if (r.status !== 'waiting') {
        flow = ''; setPhase('idle'); message(r.detail || '登录已结束，可以重试。'); return;
      }
    } catch (_) {
      if (closed || flow !== id || phase !== 'waiting') return;
      message('暂时没有收到登录结果，正在重新连接。');
    }
    timer = setTimeout(() => poll(id), 1500);
  };
  const link = el('input', { type: 'text', readOnly: true, aria: { label: 'Google 授权链接' } });
  const oauth = btn('使用 Google 登录', 'primary', async () => {
    if (phase !== 'idle') return;
    setPhase('starting'); message('正在打开默认浏览器…');
    try {
      const r = await call('antigravity_oauth_start');
      if (!r?.ok || !r.flow_id || !r.url) throw new Error(r?.msg || '无法创建登录链接，请重试。');
      if (closed) {
        const result = await call('antigravity_oauth_cancel', { flow_id: r.flow_id });
        if (result?.status === 'success') await saved(result.detail);
        return;
      }
      flow = r.flow_id; link.value = r.url;
      setPhase('waiting');
      message(r.opened ? '等待 Google 返回结果。关闭了浏览器？可以取消登录后重试。'
        : '系统未能打开浏览器。请复制链接，在常用浏览器中打开。');
      void poll(flow);
    } catch (error) {
      if (!closed) { setPhase('idle'); message(String(error.message || error)); }
    }
  });
  waiting.append(el('div', { class: 'cpt-settings' }, el('label', {}, '浏览器没打开？也可以复制登录链接。', link),
    el('div', { class: 'cpt-actions' }, btn('复制登录链接', '', async () => {
      try { await navigator.clipboard.writeText(link.value); message('链接已复制，请粘贴到浏览器地址栏。'); }
      catch (_) { link.focus(); link.select(); message('链接已选中，按 Ctrl+C 复制。'); }
    }), btn('取消这次登录', '', () => cancel(false)))));

  const performImport = async (action, extra) => {
    if (phase !== 'idle') return;
    setPhase('saving'); message('正在识别账号并保存…');
    try {
      const r = await call(action, extra);
      if (!r?.ok) throw new Error(r?.msg || '未能添加账号，请重试。');
      await saved(r.account);
    } catch (error) {
      if (!closed) { setPhase('idle'); message(String(error.message || error)); }
      else toast(String(error.message || error), false);
    }
  };
  const local = btn('添加本机已登录的账号', '', () => performImport('antigravity_capture'));
  actions.append(oauth, local);
  const input = el('textarea', { rows: 3, placeholder: '粘贴单个账号的 JSON 或 refresh_token', aria: { label: '账号备份内容' } });
  const file = el('input', { type: 'file', accept: '.json,application/json' });
  const readBackup = async () => {
    if (phase !== 'idle') return;
    try {
      let raw = input.value.trim();
      if (file.files?.length) {
        if (file.files[0].size > 1024 * 1024) throw new Error('文件过大，请选择单个账号的 JSON 备份。');
        raw = (await file.files[0].text()).trim();
      }
      if (!raw) throw new Error('请先选择备份文件，或粘贴备份内容。');
      let backup = raw;
      if (file.files?.length || (raw.startsWith('{') || raw.startsWith('['))) {
        try { backup = JSON.parse(raw); } catch (_) { throw new Error('无法读取 JSON，请选择完整的账号备份文件。'); }
        if (Array.isArray(backup) && backup.length === 1) [backup] = backup;
        if (!backup || Array.isArray(backup) || typeof backup !== 'object') throw new Error('请选择只包含一个账号的 JSON 备份。');
      }
      if (!closed) await performImport('antigravity_import', { backup });
    } catch (error) { message(String(error.message || error)); }
  };
  const restore = btn('从备份添加', '', readBackup);
  const advanced = el('details', {}, el('summary', {}, '已有账号备份？'),
    el('div', { class: 'cpt-settings' }, el('label', {}, '选择单个账号的 JSON 备份文件', file),
      el('label', {}, '或粘贴备份内容', input), el('div', { class: 'cpt-actions' }, restore)));
  const choices = el('div', {}, el('div', { class: 'cpt-settings' },
    el('p', {}, '选择要添加的 Google 账号。已在这台电脑的 Antigravity 登录过，可以直接添加当前账号。'),
    actions, advanced));
  buttons.push(oauth, local, restore, file, input);
  message('');
  const dialog = el('div', { class: 'cpt-add', role: 'dialog', aria: { modal: 'true', label: title } },
    el('h2', {}, title), choices, waiting, status,
    el('div', { class: 'cpt-actions' }, btn('关闭', '', () => cancel(true))));
  overlay.appendChild(dialog); document.body.appendChild(overlay);
  document.addEventListener('keydown', onEscape, true);
  oauth.focus();
  return overlay;
}
