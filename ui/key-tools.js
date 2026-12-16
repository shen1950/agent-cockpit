/* 密钥分组与单次检测。这里只传记录 id，不读取或展示密钥原文。 */
const fmtName = (format) => ({ openai: 'OpenAI Chat', 'openai-resp': 'OpenAI Responses', anthropic: 'Anthropic', dashscope: 'DashScope', other: '其他' }[format] || format);
const text = (value) => String(value || '').trim();
const groupOf = (key) => text(key?.group);
const splitModels = (value) => Array.isArray(value) ? value.map(text).filter(Boolean) : text(value).split(/[,，\s]+/).filter(Boolean);
const unique = (items) => [...new Set(items)];
const endpointSig = (base) => JSON.stringify([text(base?.url), text(base?.format) || 'openai']);
const categoryName = (category) => ({ auth: '鉴权', permission: '权限', balance: '额度', rate_limit: '限流', model_not_found: '模型',
  protocol: '协议', network: '网络', timeout: '超时', cancelled: '已停止等待', stale: '配置已变化' }[category] || '');

export function keyGroups(site) {
  const groups = new Map(unique(['', ...(site.key_groups || []).map(text)]).map((name) => [name, { name, keys: [] }]));
  for (const key of site.keys || []) {
    const name = groupOf(key);
    if (!groups.has(name)) groups.set(name, { name, keys: [] });
    groups.get(name).keys.push(key);
  }
  return [...groups.values()];
}

export function keyEndpoints(site, key) {
  const bases = (site.base_urls || []).filter((base) => text(base.url)).map((base) => ({ url: text(base.url), format: base.format || 'openai' }));
  if (text(key?.base_url)) {
    const url = text(key.base_url);
    const format = key.base_format || bases.find((base) => base.url === url)?.format
      || (/\/responses\/?$/.test(url) ? 'openai-resp' : bases[0]?.format || 'openai');
    return [{ url, format }];
  }
  return bases.filter((base, index) => bases.findIndex((other) => endpointSig(base) === endpointSig(other)) === index);
}

/* 这一条接入点可选的模型。
   目录是按「组＋密钥＋接入点＋协议」存的，但用户只关心"这个接入点有哪些模型"：
   同组里另一把密钥获取过的目录也要能选，否则换一个密钥检测就变成空下拉。
   命中范围因此是：同一接入点同一协议下，本密钥或同组密钥获取过的目录，
   再加上这条密钥自己登记的模型和站点汇总。 */
export function scopedModels(site, key, base) {
  const group = groupOf(key);
  const sameEndpoint = (site.group_model_catalogs || []).filter((catalog) => catalog.base === base?.url
    && catalog.format === base?.format && (catalog.key_id === key?.id || catalog.group === group));
  return unique([...sameEndpoint.flatMap((catalog) => splitModels(catalog.models)), ...splitModels(key?.models_list), ...splitModels(site.models_list)]);
}

export function createKeyTools({ el, btn, getSite, invoke, toast, reload, onKeysChanged, storage = localStorage }) {
  let modal = null;
  let sequence = 0;
  const selections = new Map();
  const groupCache = new WeakMap();
  const cachedGroups = (site) => {
    // 本地改过分组后要立刻反映出来：缓存按 key_groups 的引用与长度判定，
    // 改了会换新数组，但同一个数组就地改（key_groups 不换引用）时也要重算。
    const names = (site.key_groups || []).join('\u0001');
    let entry = groupCache.get(site);
    if (!entry || entry.keys !== site.keys || entry.names !== names || entry.count !== (site.keys || []).length) {
      entry = { keys: site.keys, names, count: (site.keys || []).length, groups: keyGroups(site) };
      groupCache.set(site, entry);
    }
    return entry.groups;
  };
  const saved = (id) => {
    if (selections.has(id)) return selections.get(id);
    try { return JSON.parse(storage.getItem(`cockpit-key-tools:${id}`) || '{}'); } catch { return {}; }
  };
  const remember = (id, value) => {
    selections.set(id, value);
    try { storage.setItem(`cockpit-key-tools:${id}`, JSON.stringify(value)); } catch { /* 只影响下次默认值 */ }
  };
  const requestId = () => `keytool-${Date.now().toString(36)}-${++sequence}`;
  const call = (payload) => invoke('action', { payload });
  const cancel = (id) => { if (id) call({ action: 'key_probe_cancel', request_id: id }).catch(() => {}); };
  const currentSite = (site) => getSite(site.id) || site;
  const labelKey = (key) => [key.label || '未命名密钥', groupOf(key) || '未分组', key.masked].filter(Boolean).join(' · ');
  const labelBase = (base) => `${fmtName(base.format)} · ${base.url}`;

  function shell(title, className, onClose) {
    modal?.close();
    const previous = document.activeElement;
    const body = el('div', { class: `dialog key-tool-dialog ${className || ''}`, role: 'dialog', aria: { modal: 'true', label: title } });
    const host = el('div', { class: 'modal key-tool-modal' }, body);
    const close = () => {
      if (modal?.host !== host) return;
      onClose?.();
      document.removeEventListener('keydown', keyboard, true);
      host.remove();
      modal = null;
      if (previous?.isConnected) previous.focus();
    };
    const keyboard = (event) => {
      const ask = document.getElementById('ask');
      if (ask && !ask.hidden) return;
      if (event.key === 'Escape') { event.preventDefault(); event.stopImmediatePropagation(); close(); }
      if (event.key === 'Tab') {
        const focusable = [...body.querySelectorAll('button:not(:disabled), input:not(:disabled), select:not(:disabled), [tabindex="0"]')];
        const first = focusable[0], last = focusable[focusable.length - 1];
        if (event.shiftKey && document.activeElement === first && last) { event.preventDefault(); last.focus(); }
        else if (!event.shiftKey && document.activeElement === last && first) { event.preventDefault(); first.focus(); }
      }
    };
    document.addEventListener('keydown', keyboard, true);
    host.addEventListener('click', (event) => { if (event.target === host) close(); });
    body.appendChild(el('div', { class: 'key-tool-head' }, el('h3', {}, title), btn('关闭', 'plain sm', close)));
    document.body.appendChild(host);
    modal = { host, close };
    return { body, host, close, alive: () => modal?.host === host };
  }

  /* 分组操作落盘后立刻把界面改过来，别等整页刷新：
     整页刷新要重读全部账号状态，慢的时候会卡住半分钟，弹窗就"点确定没反应"。
     这里先本地改好再关窗，后端刷新在后面自己跟上。 */
  function applyGroupLocally(target, op, group, newGroup, result) {
    const names = unique([...(target.key_groups || []).map(text)]);
    if (op === 'create' && newGroup && !names.includes(newGroup)) names.push(newGroup);
    if (op === 'rename' && group && newGroup) {
      const renamed = names.map((name) => (name === group ? newGroup : name));
      target.key_groups = unique(renamed);
      for (const key of target.keys || []) if (groupOf(key) === group) key.group = newGroup;
      for (const catalog of target.group_model_catalogs || []) if (catalog.group === group) catalog.group = newGroup;
      if (group !== newGroup && Object.hasOwn(target.group_notes || {}, group)) {
        const note = target.group_notes[group];
        delete target.group_notes[group];
        target.group_notes = { ...target.group_notes, [newGroup]: note };
      }
      return;
    }
    if (op === 'delete' && group) {
      target.key_groups = names.filter((name) => name !== group);
      for (const key of target.keys || []) if (groupOf(key) === group) key.group = '';
      target.group_model_catalogs = (target.group_model_catalogs || []).filter((catalog) => text(catalog.group) !== group);
      if (target.group_notes) delete target.group_notes[group];
      target.models_list = result.models_list;
      return;
    }
    target.key_groups = names;
  }

  async function updateGroup(site, op, group, newGroup) {
    const result = await call({ action: 'key_group_update', site: site.id, op, group, new_group: newGroup });
    if (!result.ok) { toast(result.msg, false); return false; }
    applyGroupLocally(currentSite(site), op, group, newGroup, result);
    // 通知外层把密钥表重画一次（分组下拉立刻出现新组）。
    // 后台的整页刷新照旧会发生，但不再挡着界面。
    try { onKeysChanged?.(); } catch { /* 重画失败不影响已保存的结果 */ }
    return true;
  }

  function groupPicker(site, key, { inline = false, id } = {}) {
    const group = groupOf(key);
    const select = el('select', { class: inline ? 'key-group-select' : '', id, aria: { label: '密钥所属分组' }, title: group || '未分组' });
    for (const item of cachedGroups(site)) select.appendChild(el('option', { value: item.name }, item.name || '未分组'));
    const newValue = '__cockpit_create_group__';
    select.appendChild(el('option', { value: newValue }, '＋ 新建分组…'));
    select.value = group;
    let selected = group;
    select.addEventListener('change', async () => {
      if (select.value === newValue) {
        select.value = selected;
        openGroupEditor(site, '', async (name) => {
          if (inline) {
            // 在密钥行新建分组：建好就把它归到这一行，不用再选一次。
            const result = await call({ action: 'key_batch_update', ids: [{ site: site.id, id: key.id }], patch: { group: name } });
            if (!result.ok) { toast(result.msg, false); return; }
            key.group = name;
            selected = name;
            try { onKeysChanged?.(); } catch { /* 重画失败不影响已保存的结果 */ }
            return;
          }
          if (![...select.options].some((option) => option.value === name)) select.add(el('option', { value: name }, name));
          select.value = name;
          selected = name;
        });
        return;
      }
      if (!inline) { selected = select.value; return; }
      const wanted = select.value;
      select.disabled = true;
      try {
        const result = await call({ action: 'key_batch_update', ids: [{ site: site.id, id: key.id }], patch: { group: wanted } });
        if (!result.ok) { select.value = selected; toast(result.msg, false); return; }
        selected = wanted;
        select.title = wanted || '未分组';
        // 先把这行改过来，别等整页刷新（刷新很慢，会让人以为没生效）。
        key.group = wanted;
        try { onKeysChanged?.(); } catch { /* 重画失败不影响已保存的结果 */ }
      } catch (error) { select.value = selected; toast(`分组未保存：${error.message || error}`, false); }
      finally { select.disabled = false; }
    });
    return select;
  }

  function openGroupEditor(site, original = '', onSaved) {
    const view = shell(original ? '重命名分组' : '新建分组', 'key-group-editor');
    const input = el('input', { value: original, placeholder: '本站内的分组名称', maxLength: 80, aria: { label: '分组名称' } });
    const error = el('div', { class: 'key-tool-status', role: 'status' });
    let busy = false;
    const save = btn('保存', 'primary sm', async () => {
      if (busy) return;
      const name = input.value.trim();
      if (!name) { error.textContent = '请输入分组名称'; input.focus(); return; }
      busy = true;
      save.disabled = true;
      save.textContent = '保存中…';
      try {
        // 落盘成功就立刻关窗：整页刷新很慢，等它才关窗会让人以为"点了没反应"。
        if (await updateGroup(site, original ? 'rename' : 'create', original || name, name)) {
          view.close();
          onSaved?.(name);
        } else if (view.alive()) { error.textContent = '未保存，请重试'; }
      } catch (failure) { if (view.alive()) error.textContent = `未保存：${failure.message || failure}`; }
      finally { busy = false; save.disabled = false; save.textContent = '保存'; }
    });
    input.addEventListener('keydown', (event) => {
      if (event.key === 'Enter') { event.preventDefault(); event.stopPropagation(); save.click(); }
    });
    view.body.append(input, error, el('footer', { class: 'dialogfoot' }, save));
    input.focus();
  }

  function openProbe(siteInput, { key: fixedKey, base: inputBase, mode: modeOption } = {}) {
    const fixedBase = inputBase ? { url: text(inputBase.url), format: inputBase.format || 'openai' } : null;
    const site = currentSite(siteInput);
    // 两种入口：catalog 只读目录，chat 真发一次最小对话。
    // 结论不同（有的站 /models 谁问都给），所以要分开两个按钮（她 2026-11-21 要求）。
    const kind = modeOption === 'catalog' ? 'catalog' : 'chat';
    const catalogOnly = kind === 'catalog';
    let activeRequest = '';
    let revision = 0;
    const memoryId = `probe:${site.id}:${kind}:${fixedKey?.id || endpointSig(fixedBase)}`;
    const previous = saved(memoryId);
    const view = shell(catalogOnly
      ? (fixedKey ? '测试密钥 · 模型目录' : '测试接入点 · 模型目录')
      : (fixedKey ? '请求密钥' : '请求接入点'), 'key-probe-dialog', () => { revision += 1; cancel(activeRequest); });
    const target = fixedKey ? labelKey(fixedKey) : labelBase(fixedBase);
    view.body.appendChild(el('div', { class: 'key-tool-fixed', title: target }, target));
    const choices = fixedKey ? keyEndpoints(site, fixedKey) : (site.keys || []).filter((key) => keyEndpoints(site, key).some((base) => endpointSig(base) === endpointSig(fixedBase)));
    const select = el('select', { id: 'key-probe-choice', aria: { label: fixedKey ? '请求的接入点' : '尝试的密钥' } });
    choices.forEach((choice, index) => select.appendChild(el('option', { value: String(index) }, fixedKey ? labelBase(choice) : labelKey(choice))));
    const oldIndex = choices.findIndex((choice) => fixedKey ? endpointSig(choice) === previous.base : choice.id === previous.id);
    select.value = String(Math.max(0, oldIndex));
    // 模型用真正的下拉框，不用 datalist：原生提示框在 WebView2 里点开几乎看不到，
    // 用户反馈"获取过模型却没有下拉可选"。没有可用模型时才退到手输。
    const MANUAL = '__cockpit_manual_model__';
    const modelSelect = el('select', { id: 'key-probe-model', aria: { label: '检测的模型' } });
    const modelInput = el('input', { id: 'key-probe-model-text', autocomplete: 'off', spellcheck: false, placeholder: '手动输入模型名', aria: { label: '手动输入模型名' } });
    modelInput.hidden = true;
    const result = el('div', { class: 'key-tool-result', role: 'status', aria: { live: 'polite' } });
    const run = btn(catalogOnly ? '开始测试' : '开始请求', 'primary sm', submit);
    function selection() {
      const choice = choices[Number(select.value)];
      return { key: fixedKey || choice, base: fixedBase || choice };
    }
    function currentModel() {
      return modelSelect.value === MANUAL ? modelInput.value.trim() : modelSelect.value;
    }
    function refill() {
      const { key, base } = selection();
      const names = scopedModels(site, key, base);
      const remembered = previous.model || '';
      modelSelect.replaceChildren();
      for (const name of names) modelSelect.appendChild(el('option', { value: name }, name));
      modelSelect.appendChild(el('option', { value: MANUAL }, names.length ? '手动输入模型名…' : '暂无模型目录，手动输入'));
      const usable = names.includes(remembered);
      if (usable) { modelSelect.value = remembered; modelInput.hidden = true; }
      else if (remembered) { modelSelect.value = MANUAL; modelInput.hidden = false; modelInput.value = remembered; }
      else if (names.length) { modelSelect.value = names[0]; modelInput.hidden = true; }
      else { modelSelect.value = MANUAL; modelInput.hidden = false; modelInput.value = ''; }
      // 读目录不用点名模型：把这一格收起来，别让人以为必须选。
      modelSelect.parentElement?.classList.toggle('hidden', catalogOnly);
      run.disabled = !choices.length;
      result.textContent = choices.length ? '待检测' : (fixedKey ? '没有可用接入点，请先在站点中配置。' : '没有可用于此接入点的密钥，请先添加密钥。');
      delete result.dataset.state;
    }
    modelSelect.addEventListener('change', () => {
      modelInput.hidden = modelSelect.value !== MANUAL;
      if (modelInput.hidden) modelInput.value = '';
    });
    async function submit() {
      if (activeRequest || !choices.length) return;
      const chosen = catalogOnly ? '' : currentModel();
      if (!catalogOnly && !chosen) {
        if (modelSelect.value === MANUAL) modelInput.focus(); else modelSelect.focus();
        result.textContent = '请选择或输入模型名';
        return;
      }
      const { key, base } = selection();
      const selectedModel = chosen;
      const turn = ++revision;
      const request = activeRequest = requestId();
      remember(memoryId, { id: key.id, base: endpointSig(base), model: selectedModel });
      select.disabled = modelSelect.disabled = modelInput.disabled = run.disabled = true;
      run.textContent = catalogOnly ? '测试中…' : '请求中…';
      result.textContent = catalogOnly ? '正在读取模型目录…' : '正在发送一次最小请求…';
      try {
        const response = await call(catalogOnly
          ? { action: 'key_catalog_check', site: site.id, id: key.id, base: base.url, format: base.format, request_id: request }
          : { action: 'key_probe_once', site: site.id, id: key.id, base: base.url, format: base.format, model: selectedModel, request_id: request });
        if (!view.alive() || revision !== turn) return;
        result.dataset.state = response.ok ? 'ok' : 'fail';
        const message = text(response.msg) || (response.ok ? '已收到有效模型响应' : '未收到有效模型响应');
        const outcome = catalogOnly
          ? (response.ok ? '目录可读' : '目录未读到')
          : (response.ok ? '本次调用成功' : '本次调用未成功');
        result.replaceChildren(el('div', { class: 'key-tool-outcome' }, outcome),
          el('div', {}, message.length > 120 ? `${message.slice(0, 120)}…` : message),
          el('div', { class: 'key-tool-meta' }, [categoryName(response.category), Number.isFinite(response.elapsed_ms) ? `${Math.round(response.elapsed_ms)} ms` : '', response.http_status ? `HTTP ${response.http_status}` : ''].filter(Boolean).join(' · ')));
        const details = el('details', { class: 'key-tool-details' }, el('summary', {}, '本次请求'));
        details.appendChild(el('div', {}, `${labelKey(key)}\n${labelBase(base)}\n${selectedModel || '（只读模型目录）'}`));
        if (message.length > 120) details.appendChild(el('div', {}, message));
        result.appendChild(details);
      } catch (error) { if (view.alive() && turn === revision) { result.dataset.state = 'fail'; result.textContent = `检测未完成：${error.message || error}`; } }
      finally {
        if (activeRequest === request) activeRequest = '';
        if (view.alive() && turn === revision) { select.disabled = modelSelect.disabled = modelInput.disabled = run.disabled = false; run.textContent = catalogOnly ? '重新测试' : '重新请求'; }
      }
    }
    select.addEventListener('change', refill);
    refill();
    view.body.append(el('div', { class: 'fields key-tool-fields' },
      el('label', { htmlFor: select.id }, fixedKey ? '请求接入点' : '尝试的密钥'), select,
      el('label', { htmlFor: modelSelect.id }, '模型'), el('div', { class: 'key-tool-model' }, modelSelect, modelInput)),
      el('p', { class: 'key-tool-note' }, catalogOnly
        ? '只读一次模型目录，不发送对话。目录读得到不代表能调用，实际调用请用「请求」。'
        : '仅验证当前组合，可能产生少量调用费用。关闭后停止等待，已发出的请求可能仍会执行。'), result,
      el('footer', { class: 'dialogfoot' }, run));
    (choices.length ? select : view.body.querySelector('button'))?.focus();
  }

  function openModels(siteInput, preferredGroup) {
    let site = currentSite(siteInput);
    let group = preferredGroup ?? saved(`models:${site.id}`).group ?? keyGroups(site).find((item) => item.keys.length)?.name ?? '';
    let activeRequest = '';
    let revision = 0;
    /* 已拿到的目录单独存一份，不靠站点对象带着走。
       4 秒轮询会把站点换成新对象（get_state 每轮重新反序列化），刚写进旧对象的目录
       随之丢失——表现就是「第一次点获取模型没反应，等一会儿又回到没获取过，
       必须按第二次」（她 2026-12-06 实测）。这里按「组＋密钥＋接入点＋协议」存，
       换对象也不丢；下一轮轮询拿到真值再由它盖回来。 */
    const fetched = new Map();
    const catalogKey = (entry) => [text(entry.group), text(entry.key_id), text(entry.base), text(entry.format)].join('\u0001');
    const rememberCatalog = (entry) => { if (entry) fetched.set(catalogKey(entry), entry); };
    const mergeCatalogs = (base) => {
      const list = (base || []).filter(Boolean);
      const seen = new Set(list.map(catalogKey));
      for (const entry of fetched.values()) {
        if (!seen.has(catalogKey(entry))) { list.push(entry); seen.add(catalogKey(entry)); }
      }
      return list;
    };
    const view = shell(`模型目录 · ${site.name || '本站'}`, 'key-model-dialog', () => { revision += 1; cancel(activeRequest); });
    const navigation = el('div', { class: 'key-model-groups', role: 'navigation', aria: { label: '按分组查看模型' } });
    const detail = el('div', { class: 'key-model-detail' });
    const layout = el('div', { class: 'key-model-layout' }, navigation, detail);
    view.body.appendChild(layout);
    function refresh() {
      if (!view.alive()) return;
      const fresh = currentSite(site);
      // 轮询换来的新对象要先接住已有目录，再换过去（否则刚取到的目录当场蒸发）
      if (fresh && fresh !== site) {
        fresh.group_model_catalogs = mergeCatalogs(fresh.group_model_catalogs);
        for (const entry of fresh.group_model_catalogs || []) rememberCatalog(entry);
      }
      site = fresh || site;
      const groups = keyGroups(site);
      if (!groups.some((item) => item.name === group)) group = groups[0]?.name || '';
      navigation.replaceChildren();
      const filter = el('input', { type: 'search', placeholder: '搜索分组', aria: { label: '搜索分组' } });
      filter.addEventListener('input', () => {
        const query = filter.value.trim().toLowerCase();
        for (const row of navigation.querySelectorAll('.key-model-group')) row.hidden = !row.textContent.toLowerCase().includes(query);
      });
      navigation.appendChild(filter);
      for (const item of groups) {
        const ids = new Set(item.keys.map((key) => key.id));
        const count = unique(mergeCatalogs(site.group_model_catalogs).filter((catalog) => catalog.group === item.name && ids.has(catalog.key_id)
          && keyEndpoints(site, item.keys.find((key) => key.id === catalog.key_id)).some((base) => base.url === catalog.base && base.format === catalog.format)).flatMap((catalog) => catalog.models || [])).length;
        const pick = btn('', `key-model-group${item.name === group ? ' active' : ''}`, () => {
          revision += 1; cancel(activeRequest); activeRequest = ''; group = item.name; refresh();
        });
        pick.setAttribute('aria-current', item.name === group ? 'true' : 'false');
        pick.append(el('span', { class: 'key-model-group-name', title: item.name || '未分组' }, item.name || '未分组'), el('span', { class: 'key-model-group-count' }, `${item.keys.length} 把 · ${count} 模型`));
        navigation.appendChild(pick);
      }
      navigation.appendChild(btn('分组管理', 'plain sm', () => openGroupManager(currentSite(site), () => openModels(currentSite(site), group))));
      navigation.appendChild(btn('新建分组', 'plain sm', () => openGroupEditor(site, '', (name) => openModels(currentSite(site), name))));
      detail.replaceChildren();
      const keys = (site.keys || []).filter((key) => groupOf(key) === group);
      const memoryId = `models:${site.id}:${group}`;
      const memory = saved(memoryId);
      const keySelect = el('select', { aria: { label: '获取目录使用的密钥' }, title: '仅用所选密钥获取，不代表组内所有密钥的权限' });
      keys.forEach((key) => keySelect.appendChild(el('option', { value: key.id }, labelKey(key))));
      keySelect.value = keys.some((key) => key.id === memory.id) ? memory.id : keys[0]?.id || '';
      const baseSelect = el('select', { aria: { label: '获取目录使用的接入点' } });
      const status = el('div', { class: 'key-tool-status', role: 'status', aria: { live: 'polite' } });
      const list = el('div', { class: 'key-model-list' });
      const search = el('input', { type: 'search', placeholder: '搜索模型', aria: { label: '搜索模型目录' } });
      // 分组介绍：这个分组是干什么用的、给谁用。存在站点台账里，跟着分组走。
      const note = el('textarea', {
        class: 'key-model-note', rows: '2', maxLength: '500',
        placeholder: '分组介绍：这一组密钥用在哪、给谁用（可留空）',
        'aria-label': '分组介绍',
      });
      note.value = text(site.group_notes?.[group]);
      const saveNote = btn('保存介绍', 'plain sm', async () => {
        const value = note.value.trim();
        saveNote.disabled = true;
        try {
          const result = await call({ action: 'key_group_update', site: site.id, op: 'note', group, note: value });
          if (!result.ok) { toast(result.msg, false); return; }
          site.group_notes = site.group_notes || {};
          if (value) site.group_notes[group] = value; else delete site.group_notes[group];
          toast('分组介绍已保存', true);
        } catch (error) { toast(`介绍未保存：${error.message || error}`, false); }
        finally { saveNote.disabled = false; }
      });
      const fetch = btn('获取模型', 'primary sm', async () => {
        const key = keys.find((item) => item.id === keySelect.value);
        const base = keyEndpoints(site, key)[Number(baseSelect.value)];
        if (!key || !base || activeRequest) return;
        const turn = ++revision;
        const request = activeRequest = requestId();
        remember(memoryId, { id: key.id, base: endpointSig(base) });
        remember(`models:${site.id}`, { group });
        fetch.disabled = keySelect.disabled = baseSelect.disabled = true;
        fetch.textContent = '获取中…'; status.textContent = '正在获取所选密钥的模型目录…';
        try {
          const response = await call({ action: 'group_models', site: site.id, group, id: key.id, base: base.url, format: base.format, request_id: request });
          if (!view.alive() || turn !== revision) return;
          if (!response.ok) { status.textContent = `${response.msg || '未获取成功'}；保留上次成功目录。`; status.title = status.textContent; return; }
          // 目录已经落盘：就地写进本地这份站点数据再重画，
          // 不等整页刷新（刷新慢，会让人以为"获取了但列表没变"）。
          if (response.catalog) {
            rememberCatalog(response.catalog);
            const catalogs = site.group_model_catalogs || (site.group_model_catalogs = []);
            const scope = (entry) => entry.group === response.catalog.group && entry.key_id === response.catalog.key_id
              && entry.base === response.catalog.base && entry.format === response.catalog.format;
            const existing = catalogs.findIndex(scope);
            if (existing >= 0) catalogs[existing] = response.catalog; else catalogs.push(response.catalog);
          }
          if (view.alive() && turn === revision) { activeRequest = ''; refresh(); }
        } catch (error) { if (view.alive() && turn === revision) { status.textContent = `获取失败，保留上次目录：${error.message || error}`; status.title = status.textContent; } }
        finally {
          if (activeRequest === request) activeRequest = '';
          if (view.alive() && turn === revision) { fetch.disabled = keySelect.disabled = baseSelect.disabled = false; fetch.textContent = '获取模型'; }
        }
      });
      function showCatalog() {
        const key = keys.find((item) => item.id === keySelect.value);
        const base = keyEndpoints(site, key)[Number(baseSelect.value)];
        // 这一组的模型是**固定显示**的：获取一次就留在这儿，
        // 直到再点一次「获取模型」才刷新或增加（她 2026-11-21 明确要求）。
        // 目录取「站点那份＋本次会话已拿到的那份」：轮询换掉站点对象时刚取到的目录不丢。
        const groupCatalogs = mergeCatalogs(site.group_model_catalogs).filter((catalog) => catalog.group === group);
        const models = unique(groupCatalogs.flatMap((catalog) => splitModels(catalog.models)));
        const latest = groupCatalogs.map((catalog) => catalog.checked_at || '').sort().pop() || '';
        const query = search.value.trim().toLowerCase();
        list.replaceChildren();
        for (const model of models.filter((name) => name.toLowerCase().includes(query))) list.appendChild(el('span', { class: 'key-model-id', title: model }, model));
        if (!list.firstChild) list.appendChild(el('span', { class: 'muted' }, models.length ? '没有匹配模型' : '这一组还没获取过模型目录，点右上「获取模型」取一次'));
        status.textContent = models.length ? `${models.length} 个模型 · ${latest || '已缓存'}` : '点「获取模型」为这一组取一次模型目录';
        fetch.disabled = !key || !base;
        remember(memoryId, { id: key?.id || '', base: endpointSig(base) });
      }
      function refillBases() {
        const key = keys.find((item) => item.id === keySelect.value);
        const bases = keyEndpoints(site, key);
        const remembered = saved(memoryId);
        baseSelect.replaceChildren();
        bases.forEach((base, index) => baseSelect.appendChild(el('option', { value: String(index) }, labelBase(base))));
        baseSelect.value = String(Math.max(0, bases.findIndex((base) => endpointSig(base) === remembered.base)));
        showCatalog();
      }
      keySelect.addEventListener('change', refillBases);
      baseSelect.addEventListener('change', showCatalog);
      search.addEventListener('input', showCatalog);
      const groupActions = el('div', { class: 'key-model-toolbar' }, el('b', {}, group || '未分组'), el('span', { class: 'sp' }));
      if (group) {
        groupActions.appendChild(btn('改名', 'plain sm', () => openGroupEditor(site, group, (name) => openModels(currentSite(site), name))));
        groupActions.appendChild(btn('删除分组', 'plain sm', () => {
          const confirm = shell('删除分组', 'key-group-editor');
          const confirmButton = btn('确认删除分组', 'danger sm', async () => {
            confirmButton.disabled = true;
            try {
              // 删除成功后确认窗立刻关，别让它留在屏幕上装成"没删掉"。
              if (await updateGroup(site, 'delete', group)) { confirm.close(); openModels(currentSite(site), ''); }
              else confirmButton.disabled = false;
            } catch (error) { confirmButton.disabled = false; toast(`未删除：${error.message || error}`, false); }
          });
          confirm.body.append(el('p', { class: 'key-tool-note' }, `仅删除「${group}」的分组归属，${keys.length} 把密钥全部保留为“未分组”。`),
            confirmButton);
        }));
      }
      detail.append(groupActions,
        el('div', { class: 'key-model-source' }, keySelect, baseSelect, fetch),
        el('div', { class: 'key-tool-note' }, '目录来源于所选密钥，不代表组内所有密钥均有调用权限。'),
        el('div', { class: 'key-model-note-row' }, note, saveNote),
        search, status, list);
      refillBases();
      if (!keys.length) status.textContent = '此分组尚无密钥，请先在密钥行选择该分组。';
    }
    refresh();
    navigation.querySelector('button')?.focus();
  }

  /* 分组管理：站内的分组一览，改名、写介绍、删除都在这里。
     从「获取模型」弹窗的左下角也能进来（她 2026-11-21 要求的入口）。 */
  function openGroupManager(siteInput, onChanged) {
    const site = currentSite(siteInput);
    const view = shell(`分组管理 · ${site.name || '本站'}`, 'key-group-manager');
    const list = el('div', { class: 'key-group-manager-list' });
    view.body.appendChild(list);
    function refresh() {
      if (!view.alive()) return;
      list.replaceChildren();
      for (const item of keyGroups(site)) {
        const note = text(site.group_notes?.[item.name]);
        const row = el('div', { class: 'key-group-manager-row' },
          el('div', { class: 'key-group-manager-head' },
            el('b', {}, item.name || '未分组'),
            el('span', { class: 'muted' }, `${item.keys.length} 把密钥`)),
          el('div', { class: 'muted key-group-manager-note' }, note || '（还没有介绍）'));
        const actions = el('div', { class: 'key-group-manager-actions' });
        if (item.name) {
          actions.appendChild(btn('改名', 'plain sm', () => openGroupEditor(site, item.name, (name) => { refresh(); onChanged?.(name); })));
          actions.appendChild(btn('删除', 'plain sm', () => {
            const confirm = shell('删除分组', 'key-group-editor');
            const confirmButton = btn('确认删除分组', 'danger sm', async () => {
              confirmButton.disabled = true;
              try {
                if (await updateGroup(site, 'delete', item.name)) { confirm.close(); refresh(); onChanged?.(''); }
                else confirmButton.disabled = false;
              } catch (error) { confirmButton.disabled = false; toast(`未删除：${error.message || error}`, false); }
            });
            confirm.body.append(el('p', { class: 'key-tool-note' }, `仅删除「${item.name}」的分组归属，${item.keys.length} 把密钥全部保留为“未分组”。`),
              confirmButton);
          }));
        }
        row.appendChild(actions);
        list.appendChild(row);
      }
      list.appendChild(btn('新建分组', 'primary sm', () => openGroupEditor(site, '', (name) => { refresh(); onChanged?.(name); })));
    }
    refresh();
  }

  /* 「测试」一键化（2026-12-06 她的要求）：不弹窗、不选模型、不选接入点。
     接入点用这把密钥上次测试过的那个，没有就用第一个可用接入点；
     只读一次模型目录（跟请求不一样，不产生对话费用），结果写回密钥行的 chip。
     同一把密钥在途时再点直接忽略，不排队。 */
  const liveProbes = new Map(); // key.id → { running } | { ok, msg, base, format, elapsed, at }
  async function testNow(siteInput, keyInput) {
    const site = currentSite(siteInput);
    const key = (site.keys || []).find((entry) => entry.id === keyInput?.id) || keyInput;
    if (!key) return;
    if (liveProbes.get(key.id)?.running) return;
    const bases = keyEndpoints(site, key);
    if (!bases.length) {
      toast('这个站点还没有接入点——先点「修改站点」把 Base URL 填上', false);
      return;
    }
    const memoryId = `probe:${site.id}:catalog:${key.id}`;
    const memory = saved(memoryId);
    const base = bases.find((entry) => endpointSig(entry) === memory.base) || bases[0];
    remember(memoryId, { id: key.id, base: endpointSig(base) });
    const request = requestId();
    liveProbes.set(key.id, { running: true });
    try { onKeysChanged?.(); } catch { /* 重画失败不影响检测 */ }
    try {
      const response = await call({ action: 'key_catalog_check', site: site.id, id: key.id, base: base.url, format: base.format, request_id: request });
      const ok = response?.ok === true;
      liveProbes.set(key.id, {
        ok,
        msg: text(response?.msg),
        base: base.url,
        format: base.format,
        elapsed: Number.isFinite(response?.elapsed_ms) ? response.elapsed_ms : null,
        at: text(response?.checked_at),
      });
      toast(text(response?.msg) || (ok ? '目录可读' : '未读到模型目录'), ok);
    } catch (error) {
      liveProbes.set(key.id, { ok: false, msg: `检测未完成：${error.message || error}`, base: base.url, format: base.format });
      toast(`检测未完成：${error.message || error}`, false);
    } finally {
      try { onKeysChanged?.(); } catch { /* 同上 */ }
    }
  }

  function probeChip(key) {
    const live = liveProbes.get(key?.id);
    if (live?.running) return el('span', { class: 'chip', title: '正在读取模型目录…' }, '检测中…');
    if (live) {
      return el('span', {
        class: `chip ${live.ok ? 'ok' : 'fail'}`,
        title: [live.msg, live.base, fmtName(live.format), live.elapsed != null ? `${Math.round(live.elapsed)} ms` : '', live.at, '仅代表这一次读取目录'].filter(Boolean).join('\n'),
      }, live.ok ? '目录可读' : '未读到');
    }
    const probe = key.last_probe;
    if (!probe) return el('span', { class: 'chip', title: key.last_status ? '旧记录仅检查模型目录，不能证明实际调用成功' : '' }, key.last_status ? '旧目录记录' : '未检测');
    return el('span', { class: `chip ${probe.ok ? 'ok' : 'fail'}`, title: [probe.msg, probe.base, fmtName(probe.format), probe.model, probe.checked_at, '仅代表这一次请求'].filter(Boolean).join('\n') }, probe.ok ? '本次成功' : '本次未成功');
  }
  return { openProbe, openModels, openGroupManager, groupPicker, probeChip, testNow, openGroupEditor, close: () => modal?.close() };
}
