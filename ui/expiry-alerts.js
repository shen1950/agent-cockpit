(() => {
  const number = value => typeof value === 'number' && Number.isFinite(value) ? value : null;
  const pad = value => String(value).padStart(2, '0');
  const localDay = date => `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
  const dayNumber = date => Date.UTC(date.getFullYear(), date.getMonth(), date.getDate()) / 86400000;
  const units = { credits: '积分', credit: '积分', points: '积分', tokens: 'token', token: 'token' };
  const format = value => value.toLocaleString('zh-CN', { maximumFractionDigits: 2 });

  function expiry(value) {
    const match = /^(\d{4})-(\d{2})-(\d{2})(?:[ T](\d{2}):(\d{2})(?::(\d{2}))?)?$/.exec(String(value || '').trim());
    if (!match) return null;
    const [, year, month, day, hour, minute, second] = match;
    const dateOnly = hour === undefined;
    const h = dateOnly ? 23 : Number(hour);
    const m = dateOnly ? 59 : Number(minute);
    const s = dateOnly ? 59 : Number(second || 0);
    const date = new Date(Number(year), Number(month) - 1, Number(day), h, m, s);
    if (date.getFullYear() !== Number(year) || date.getMonth() !== Number(month) - 1
      || date.getDate() !== Number(day) || h > 23 || m > 59 || s > 59) return null;
    return { date, dateOnly, clock: `${pad(h)}:${pad(m)}:${pad(s)}` };
  }

  function localDateTime(value) {
    if (value == null || value === '') return '';
    const numeric = Number(value);
    const date = Number.isFinite(numeric) ? new Date(numeric < 1e12 ? numeric * 1000 : numeric) : new Date(value);
    if (Number.isNaN(date.getTime())) return '';
    return `${localDay(date)} ${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
  }

  function rowStatus(dayOffset, expired, resettable) {
    const verb = resettable ? '重置' : '过期';
    if (expired) return dayOffset === -1 ? `昨天已${verb}` : dayOffset === 0 ? `今天已${verb}` : `${-dayOffset} 天前已${verb}`;
    return dayOffset === 0 ? `今天将${verb}` : `${dayOffset} 天后${verb}`;
  }

  function expiryGroup(dayOffset, expired) {
    if (expired) return dayOffset < 0 ? 'yesterday' : 'expired-today';
    if (dayOffset === 0) return 'today';
    return dayOffset === 1 ? 'tomorrow' : 'later';
  }

  function collect(data, now = new Date(), options = {}) {
    const includeAll = options.all === true;
    const rows = [];
    const seen = new Set();
    const today = dayNumber(now);
    const warnDays = Math.max(1, Math.min(365, number(data.settings?.quota?.warn_days) ?? 30));
    const rangeFrom = options.range?.from ? expiry(options.range.from) : null;
    const rangeTo = options.range?.to ? expiry(options.range.to) : null;
    const inRange = dayOffset => {
      if (rangeFrom && today + dayOffset < dayNumber(rangeFrom.date)) return false;
      if (rangeTo && today + dayOffset > dayNumber(rangeTo.date)) return false;
      return true;
    };
    const names = new Map((data.apps || []).map(app => [app.id, app.name]));
    for (const instance of data.instances || []) {
      // 账号卡隐藏是总开关（她 2026-12-01：「实例卡片隐藏了其他都隐藏」）：藏掉一张账号卡，
      // 它的临期提醒也跟着藏。反过来不成立——在临期提醒里单独藏一笔，账号卡照旧摆着。
      if (instance.hidden === true) continue;
      const quota = instance.quota || {};
      const accountFresh = !quota.stale && !quota.bound_mismatch;
      const summaryEnd = quota.detail_stale && accountFresh
        ? expiry(quota.expires_on) : null;
      const summaryDay = summaryEnd && dayNumber(summaryEnd.date) - today;
      const useAccountSummary = summaryEnd != null && summaryDay >= -1 && summaryDay <= warnDays;
      const add = (item, type, groupId, { summary = false, accountSummary = false } = {}) => {
        if (item.spec) return;
        const end = expiry(item.expires_on);
        if (!end) return;
        // 同刻的旧汇总由新汇总代替。逐笔按到期窗口完整展示，包括余额已用尽的包。
        if (summary && !accountSummary && useAccountSummary && end.date.getTime() === summaryEnd.date.getTime()) return;
        const dayOffset = dayNumber(end.date) - today;
        if (!includeAll && ((rangeFrom || rangeTo) ? !inRange(dayOffset) : (dayOffset < -1 || dayOffset > warnDays))) return;
        const expired = end.date.getTime() <= now.getTime();
        const unit = item.unit || quota.unit || 'credits';
        const photon = unit === '光子';
        const left = photon && item.left_alloc ? null : number(item.left);
        const used = photon && item.left_alloc ? null : number(item.used);
        const voided = number(item.voided);
        // 缺少厂商 ID 时 iid 只是「档名:笔名」，多批同名奖励会共用它。
        const identity = item.resource_id || item.pid || [
          groupId, item.orig || item.label || '', item.pool || '', item.expires_on,
          item.granted_src === 'snapshot' ? '' : item.granted_on || '', number(item.total),
        ];
        const key = JSON.stringify([instance.app, quota.user_id || instance.name, identity]);
        // 绑定补上 user_id 后主键会变；另存一份按卡名的键，隐藏状态才不会因为换键而"复活"
        const altKey = quota.user_id ? JSON.stringify([instance.app, instance.name, identity]) : null;
        if (seen.has(key)) return;
        seen.add(key);
        const group = expiryGroup(dayOffset, expired);
        const recomputed = !photon && number(item.total) != null && used != null
          ? Math.max(0, number(item.total) - used) : null;
        const known = expired ? (voided ?? left ?? recomputed) : (left ?? recomputed);
        const amount = known;
        rows.push({
          key, altKey, appId: instance.app, app: names.get(instance.app) || instance.app,
          account: instance.name, type, label: item.label || '', resourceId: item.resource_id || '',
          group, dayOffset, expired, fresh: accountFresh && (accountSummary || !quota.detail_stale), summary,
          status: photon && dayOffset === 1 && end.clock === '00:00:00'
            ? '今晚到期' : rowStatus(dayOffset, expired, false),
          expires: String(item.expires_on), expiresTime: end.date.getTime(),
          date: localDay(end.date), clock: end.clock, dateOnly: end.dateOnly,
          used, total: number(item.total),
          usageEstimated: !!(item.used_est || item.used_derived),
          amount, amountKind: expired ? (voided != null ? 'voided' : left != null ? 'snapshot'
            : recomputed != null ? 'estimated' : 'unknown')
            : (left != null ? 'remaining' : recomputed != null ? 'estimated' : 'unknown'),
          snapshot: amount == null ? left : null, unit: units[unit] || unit,
          manual: !!item.expires_manual, estimated: !!item.expires_est,
        });
      };
      if (useAccountSummary) {
        add({ ...quota, unit: quota.unit || quota.groups?.[0]?.unit }, '账号汇总（逐笔明细待刷新）',
          'account-summary', { summary: true, accountSummary: true });
      }
      if (quota.groups?.length) {
        for (const group of quota.groups) {
          const type = group.name || '积分';
          const id = group.gid || group.orig || type;
          const manualEnd = expiry(group.manual_expires_on);
          if (manualEnd || !group.items?.length) {
            add({ ...group, expires_on: group.manual_expires_on || group.expires || group.expires_on,
              left: number(group.expires_left) ?? number(group.left) }, type, id,
              { summary: true });
          }
          for (const item of group.items || []) {
            add({ ...item, unit: item.unit || group.unit }, type, id);
          }
        }
      } else if (quota.credits?.length) {
        for (const item of quota.credits) {
          add(item, item.category || '积分', item.category || '积分');
        }
      } else if (!useAccountSummary) {
        add(quota, '积分', '积分', { summary: true });
      }
      // ChatGPT (codex-desktop) 把 5 小时 / 每周额度窗口存在 chatgpt_quota.windows，
      // 订阅截止日存在 chatgpt_auth.subscription_active_until，不走 instance.quota。
      const chatgptQuota = instance.chatgpt_quota || instance.chatgpt_auth?.quota;
      const chatgptAuth = instance.chatgpt_auth || {};
      const chatgptAccountId = chatgptAuth.account_id || quota.user_id || '';
      const chatgptFresh = chatgptQuota?.state === 'live';
      for (const win of chatgptQuota?.windows || []) {
        const expiresAt = localDateTime(win.reset_at);
        const end = expiry(expiresAt);
        if (!end) continue;
        const dayOffset = dayNumber(end.date) - today;
        if (!includeAll && ((rangeFrom || rangeTo) ? !inRange(dayOffset) : (dayOffset < -1 || dayOffset > warnDays))) continue;
        let used = number(win.used_percent);
        let remaining = number(win.remaining_percent);
        if (remaining == null && used != null) remaining = 100 - used;
        if (used == null && remaining != null) used = 100 - remaining;
        if (remaining == null) continue;
        remaining = Math.max(0, Math.min(100, remaining));
        used = Math.max(0, Math.min(100, used ?? (100 - remaining)));
        const type = win.label === '5 小时' ? '5 小时限额'
          : win.label === '每周' ? '每周限额'
          : (win.label || (win.id === 'weekly' ? '每周限额' : win.id === '5h' ? '5 小时限额' : '使用限额'));
        const identity = ['chatgpt-window', win.id || type, expiresAt];
        const key = JSON.stringify([instance.app, chatgptAccountId || instance.name, identity]);
        const altKey = chatgptAccountId ? JSON.stringify([instance.app, instance.name, identity]) : null;
        if (seen.has(key)) continue;
        seen.add(key);
        const expired = end.date.getTime() <= now.getTime();
        rows.push({
          key, altKey, appId: instance.app, app: names.get(instance.app) || instance.app,
          account: instance.name, type, label: type, resourceId: '',
          group: expiryGroup(dayOffset, expired), dayOffset, expired, fresh: chatgptFresh, summary: false,
          resettable: true,
          status: rowStatus(dayOffset, expired, true),
          expires: expiresAt, expiresTime: end.date.getTime(),
          date: localDay(end.date), clock: end.clock, dateOnly: false,
          used, total: 100, usageEstimated: false,
          amount: remaining, amountKind: 'remaining', snapshot: null, unit: '%',
          manual: false, estimated: false,
        });
      }
      if (chatgptAuth.mode === 'chatgpt' && chatgptAuth.has_auth && chatgptAuth.subscription_active_until) {
        const subExpires = localDateTime(chatgptAuth.subscription_active_until);
        const end = expiry(subExpires);
        if (end) {
          const dayOffset = dayNumber(end.date) - today;
          if (includeAll || ((rangeFrom || rangeTo) ? inRange(dayOffset) : (dayOffset >= -1 && dayOffset <= warnDays))) {
            const identity = ['chatgpt-subscription', subExpires];
            const key = JSON.stringify([instance.app, chatgptAccountId || instance.name, identity]);
            const altKey = chatgptAccountId ? JSON.stringify([instance.app, instance.name, identity]) : null;
            if (!seen.has(key)) {
              seen.add(key);
              const expired = end.date.getTime() <= now.getTime();
              rows.push({
                key, altKey, appId: instance.app, app: names.get(instance.app) || instance.app,
                account: instance.name, type: '本期订阅', label: '本期订阅', resourceId: '',
                group: expiryGroup(dayOffset, expired), dayOffset, expired, fresh: true, summary: false,
                subscription: true,
                status: rowStatus(dayOffset, expired, false),
                expires: subExpires, expiresTime: end.date.getTime(),
                date: localDay(end.date), clock: end.clock, dateOnly: false,
                used: null, total: null, usageEstimated: false,
                amount: null, amountKind: 'unknown', snapshot: null, unit: '',
                manual: false, estimated: false,
              });
            }
          }
        }
      }
    }
    // 订阅套餐（百炼 Token Plan / 龙猫 Token 资源包）：和账号额度一起进同一个徽章与弹窗。
    // 数据来自 state.plans（plans.rs），这里只负责摊成同一种行——
    // 不另写一套提醒通道，否则同一个到期日在两处会给出两个说法。
    for (const plan of data.plans?.plans || data.plans || []) {
      if (!plan || plan.stale) continue;
      const planUnit = plan.unit || 'tokens';
      const legacyCounts = new Map();
      const planName = [plan.product, plan.name].filter(Boolean).join(' · ') || '订阅套餐';
      for (const pack of plan.packs || []) {
        const end = expiry(pack.expires_on);
        if (!end) continue;
        const dayOffset = dayNumber(end.date) - today;
        if (!includeAll && ((rangeFrom || rangeTo) ? !inRange(dayOffset) : (dayOffset < -1 || dayOffset > warnDays))) continue;
        const expired = end.date.getTime() <= now.getTime();
        const left = number(pack.left);
        let key;
        if (pack.resource_id) {
          key = JSON.stringify(['plan', plan.id, pack.resource_id]);
        } else {
          const parts = ['plan', plan.id, pack.label || '', pack.expires_on, number(pack.total)];
          const original = JSON.stringify(parts);
          const ordinal = legacyCounts.get(original) || 0;
          legacyCounts.set(original, ordinal + 1);
          key = ordinal ? JSON.stringify([...parts, ordinal]) : original;
        }
        if (seen.has(key)) continue;
        seen.add(key);
        rows.push({
          key, appId: `plan:${plan.id}`, app: planName, account: plan.account || '',
          type: '订阅套餐', label: pack.label || '', resourceId: pack.resource_id || '',
          group: expiryGroup(dayOffset, expired),
          dayOffset, expired, fresh: true, summary: false,
          status: expired ? (dayOffset === -1 ? '昨天已过期' : '今天已过期')
            : dayOffset === 0 ? '今天将过期' : `${dayOffset} 天后过期`,
          expires: String(pack.expires_on), expiresTime: end.date.getTime(),
          date: localDay(end.date), clock: end.clock, dateOnly: end.dateOnly,
          used: number(pack.used), total: number(pack.total),
          usageEstimated: false,
          amount: left, amountKind: expired ? 'snapshot' : left != null ? 'remaining' : 'unknown',
          snapshot: null, unit: units[pack.unit || planUnit] || pack.unit || planUnit,
          manual: false, estimated: false,
          // 厂商把这笔从接口里删了（过期后连状态都不返回），本地留的是过期前最后一次读数
          gone: !!pack.gone,
        });
      }
    }
    return rows.sort((a, b) => a.expiresTime - b.expiresTime
      || a.app.localeCompare(b.app) || a.account.localeCompare(b.account) || a.key.localeCompare(b.key));
  }

  // 弹窗只显示 [-1, +warnDays] 窗口；全量台账把当前快照里所有到期项（更早的、30 天外的）
  // 都交后端按 key 并在 expiry-ledger.json 里，快照刷新后消失的旧记录仍留在文件里。
  function ledgerSnapshot(data, now = new Date()) {
    return collect(data, now, { all: true }).map(row => ({
      key: row.key, app_id: row.appId, app: row.app, account: row.account,
      type: row.type, label: row.label, resource_id: row.resourceId,
      expires: row.expires, expires_time: row.expiresTime, date: row.date, clock: row.clock, unit: row.unit,
      total: row.total, used: row.used, amount: row.amount, amount_kind: row.amountKind,
      fresh: row.fresh, expired: row.expired, summary: row.summary,
      subscription: !!row.subscription, manual: row.manual, estimated: row.estimated,
      gone: !!row.gone, resettable: !!row.resettable,
    }));
  }
  const LEDGER_INTERVAL = 60000;
  let ledgerAt = 0, ledgerSignature = '';
  function syncLedger(data) {
    const invoke = globalThis.__TAURI__?.core?.invoke;
    if (typeof invoke !== 'function') return;
    const now = Date.now();
    if (ledgerAt && now - ledgerAt < LEDGER_INTERVAL) return;
    let rows;
    try { rows = ledgerSnapshot(data); } catch { return; }
    const signature = JSON.stringify(rows.map(row => [row.key, row.amount, row.used, row.total, row.fresh, row.expired]));
    if (signature === ledgerSignature) return;
    ledgerAt = now; ledgerSignature = signature;
    Promise.resolve().then(() => invoke('expiry_ledger_sync', { rows })).catch(() => {
      ledgerSignature = ''; ledgerAt = 0;
    });
  }

  function countdownText(expiresTime, now = Date.now(), resettable = false) {
    const remaining = expiresTime - now;
    if (remaining <= 0 || remaining > 48 * 60 * 60 * 1000) return null;
    const seconds = Math.ceil(remaining / 1000);
    return `${Math.floor(seconds / 3600)}小时${Math.floor(seconds % 3600 / 60)}分${seconds % 60}秒后${resettable ? '重置' : '过期'}`;
  }

  function usageLine(row, el) {
    if (row.subscription) {
      return el('div', { class: 'expiry-usage' },
        el('span', { class: 'expiry-remaining' }, '订阅有效期截至'),
        el('time', { class: 'expiry-when', title: row.expires, dateTime: `${row.date}T${row.clock}` },
          `${row.date.slice(5)} ${row.clock}`));
    }
    const value = n => n == null ? '—' : format(n);
    const remaining = row.unit === '光子' && row.expired
      ? (row.amountKind === 'voided' ? '过期作废 ' : '过期前剩余 ') : '剩余 ';
    return el('div', { class: 'expiry-usage' },
      el('span', { class: 'expiry-used' }, '已使用 ',
        el('span', { class: 'expiry-usednum' }, value(row.used)),
        el('span', { class: 'expiry-total' }, `/${value(row.total)}`), ` ${row.unit}`),
      el('span', { class: 'expiry-remaining' }, remaining, el('strong', {}, value(row.amount)), ` ${row.unit}`),
      el('time', { class: 'expiry-when', title: row.dateOnly ? `${row.expires}（仅提供日期，按当日结束计算）` : row.expires,
        dateTime: `${row.date}T${row.clock}` }, `${row.date.slice(5)} ${row.clock}`));
  }

  function createHiddenStore(storage) {
    const storageKey = 'ac.expiry.hidden.v1';
    let keys = new Set();
    let error = null;
    try {
      const value = JSON.parse(storage.getItem(storageKey) || '[]');
      if (!Array.isArray(value) || value.some(key => typeof key !== 'string')) throw new Error('隐藏设置格式不正确');
      keys = new Set(value);
    } catch (e) { error = e; }
    const save = next => {
      storage.setItem(storageKey, JSON.stringify([...next]));
      keys = next;
      error = null;
    };
    return {
      has: key => keys.has(key),
      get size() { return keys.size; },
      get error() { return error; },
      hide(key) { save(new Set([...keys, key])); },
      restore(key) { const next = new Set(keys); next.delete(key); save(next); },
      clear() { save(new Set()); },
    };
  }

  const RANGE_KEY = 'ac.expiry.range.v1';
  function shiftDay(now, days) { return localDay(new Date(now.getFullYear(), now.getMonth(), now.getDate() + days)); }
  function loadRange(storage) {
    try {
      const saved = JSON.parse(storage.getItem(RANGE_KEY) || 'null');
      if (saved && /^\d{4}-\d{2}-\d{2}$/.test(saved.from) && /^\d{4}-\d{2}-\d{2}$/.test(saved.to)) return { from: saved.from, to: saved.to };
    } catch { /* 读取失败按默认范围 */ }
    return null;
  }

  function create({ el, storage, notify, onChange }) {
    const hidden = createHiddenStore(storage);
    let range = loadRange(storage);
    const rangeOptions = () => range ? { range } : undefined;
    const isHidden = row => hidden.has(row.key) || (row.altKey != null && hidden.has(row.altKey));
    const hideRow = row => { hidden.hide(row.key); if (row.altKey != null) hidden.hide(row.altKey); };
    const restoreRow = row => { hidden.restore(row.key); if (row.altKey != null) hidden.restore(row.altKey); };
    let rows = [];
    let showHidden = false;
    const folded = { expired: true, spent: true };
    let lastSignature = '';
    let returnFocus = null;
    let currentData = {};
    let renderedDay = localDay(new Date());
    let countdownTimer = null;
    let countdownNodes = [];
    const button = (label, className, onclick, title) => el('button', {
      type: 'button', class: className, onclick, title,
    }, label);
    const heading = el('h3', { id: 'expiry-title', tabIndex: -1 }, '⏳ 积分临期');
    const foldControls = [
      { key: 'expired', label: '已过期', matches: row => row.expired },
      { key: 'spent', label: '已用完', matches: row => !row.expired && row.amount != null && row.amount <= 0 },
    ].map(control => {
      const toggle = button(`折叠${control.label}`, `btn sm expiry-fold expiry-fold-${control.key}`, () => {
        folded[control.key] = !folded[control.key];
        body.scrollTop = 0;
        draw(true);
      });
      toggle.setAttribute('aria-controls', 'expiry-details');
      return { ...control, toggle };
    });
    const hiddenButton = button('查看已隐藏', 'expiry-hidden-toggle', () => {
      showHidden = !showHidden;
      draw(true);
    });
    hiddenButton.setAttribute('aria-pressed', 'false');
    const fromInput = el('input', { type: 'date', class: 'expiry-range-from', aria: { label: '到期开始日期' } });
    const toInput = el('input', { type: 'date', class: 'expiry-range-to', aria: { label: '到期结束日期' } });
    function syncRangeInputs(force = false) {
      const active = document.activeElement;
      if (!force && active && (active === fromInput || active === toInput)) return;
      const now = new Date();
      const warnDays = Math.max(1, Math.min(365, Number(currentData?.settings?.quota?.warn_days) || 30));
      const effective = range || { from: shiftDay(now, -1), to: shiftDay(now, warnDays) };
      if (fromInput.value !== effective.from) fromInput.value = effective.from;
      if (toInput.value !== effective.to) toInput.value = effective.to;
    }
    function applyRange() {
      let from = String(fromInput.value || '').trim(), to = String(toInput.value || '').trim();
      if (!/^\d{4}-\d{2}-\d{2}$/.test(from) || !/^\d{4}-\d{2}-\d{2}$/.test(to)) return;
      if (from > to) {
        if (document.activeElement === fromInput) to = from; else from = to;
        fromInput.value = from; toInput.value = to;
      }
      range = { from, to };
      try { storage.setItem(RANGE_KEY, JSON.stringify(range)); } catch { /* 存不下只在本机本次生效 */ }
      rows = collect(currentData, new Date(), rangeOptions());
      renderedDay = localDay(new Date());
      draw(true);
      onChange();
    }
    fromInput.addEventListener('change', applyRange);
    toInput.addEventListener('change', applyRange);
    const resetRange = button('重置范围', 'expiry-range-reset', () => {
      range = null;
      try { if (typeof storage.removeItem === 'function') storage.removeItem(RANGE_KEY); } catch { /* ignore */ }
      syncRangeInputs(true);
      rows = collect(currentData, new Date(), rangeOptions());
      renderedDay = localDay(new Date());
      draw(true);
      onChange();
    }, '恢复为昨天 ~ 默认提醒天数');
    const rangeBar = el('div', { class: 'expiry-range' },
      el('span', {}, '显示范围'), el('label', {}, '从', fromInput), el('label', {}, '到', toInput), resetRange);
    const restoreAll = button('全部恢复', 'expiry-restore-all', () => changeHidden(() => hidden.clear(), '已恢复全部提醒'));
    restoreAll.hidden = true;
    const status = el('span', { class: 'expiry-action-status', role: 'status', aria: { live: 'polite' } });
    const body = el('div', { id: 'expiry-details', class: 'expiry-scroll', tabIndex: 0, aria: { label: '到期积分明细' } });
    const recovery = el('div', { class: 'expiry-recovery', hidden: true }, hiddenButton, restoreAll);
    const dialog = el('div', { class: 'dialog expiry-dialog', role: 'dialog', aria: { modal: 'true', labelledby: 'expiry-title' } },
      el('header', { class: 'expiry-head' }, heading,
        el('div', { class: 'expiry-fold-controls' }, ...foldControls.map(({ toggle }) => toggle))),
      rangeBar, body, recovery, status);
    const modal = el('div', { class: 'modal', id: 'expiry-modal', hidden: true }, dialog);
    document.body.appendChild(modal);
    modal.addEventListener('click', event => { if (event.target === modal) close(); });
    document.addEventListener('keydown', event => {
      if (modal.hidden || !document.getElementById('ask')?.hidden) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopImmediatePropagation();
        close();
      } else if (event.key === 'Tab') {
        const focusable = [...dialog.querySelectorAll('button:not([hidden]):not([disabled]), [tabindex="0"]')]
          .filter(node => !node.closest('[hidden]'));
        const first = focusable[0], last = focusable[focusable.length - 1];
        if (event.shiftKey && (document.activeElement === first || document.activeElement === heading || !dialog.contains(document.activeElement))) {
          event.preventDefault(); last.focus();
        } else if (!event.shiftKey && (document.activeElement === last || !dialog.contains(document.activeElement))) {
          event.preventDefault(); first.focus();
        }
      }
    }, true);

    document.addEventListener('visibilitychange', () => {
      if (!document.hidden) tickCountdown();
    });

    function tickCountdown() {
      if (modal.hidden) return;
      const now = new Date();
      if (localDay(now) !== renderedDay || rows.some(row => !row.expired && row.expiresTime <= now.getTime())) {
        rows = collect(currentData, now, rangeOptions());
        renderedDay = localDay(now);
        draw(true);
        onChange();
        return;
      }
      for (const { row, node } of countdownNodes) {
        const label = countdownText(row.expiresTime, now.getTime(), row.resettable) ?? row.status;
        if (node.textContent !== label) node.textContent = label;
      }
    }

    function close() {
      modal.hidden = true;
      if (countdownTimer !== null) clearInterval(countdownTimer);
      countdownTimer = null;
      if (returnFocus?.isConnected) returnFocus.focus();
    }
    function changeHidden(change, message, focusIndex = 0) {
      try { change(); }
      catch { notify('隐藏设置保存失败，请重试。', false); return; }
      status.textContent = message;
      draw(true);
      onChange();
      const actions = body.querySelectorAll('.expiry-row-action');
      (actions[Math.min(focusIndex, actions.length - 1)] || hiddenButton).focus();
    }
    function draw(force = false) {
      const signature = JSON.stringify([rows, showHidden, folded, rows.map(row => isHidden(row))]);
      if (!force && signature === lastSignature) return;
      lastSignature = signature;
      countdownNodes = [];
      const now = Date.now();
      const scrollTop = body.scrollTop;
      const focusedKey = document.activeElement?.dataset?.expiryKey;
      const visible = rows.filter(row => !isHidden(row));
      const concealed = rows.filter(row => isHidden(row));
      const shown = showHidden ? concealed : visible.filter(row =>
        !foldControls.some(({ key, matches }) => folded[key] && matches(row)));
      heading.textContent = showHidden ? `⏳ ${concealed.length} 笔积分已隐藏` : `⏳ ${shown.length} 笔积分临期`;
      for (const { key, label, matches, toggle } of foldControls) {
        toggle.hidden = showHidden;
        const action = `${folded[key] ? '展开' : '折叠'}${label}`;
        toggle.textContent = folded[key] ? `${action}（${visible.filter(matches).length}）` : action;
        toggle.title = key === 'spent' ? `${action}（仍在有效期内）` : action;
        toggle.setAttribute('aria-expanded', String(!folded[key]));
      }
      hiddenButton.textContent = showHidden ? '返回临期提醒' : `查看已隐藏 ${concealed.length} 笔`;
      hiddenButton.setAttribute('aria-pressed', String(showHidden));
      recovery.hidden = !showHidden && concealed.length === 0;
      restoreAll.hidden = !showHidden || hidden.size === 0;
      if (!shown.length) {
        const allFolded = !showHidden && visible.length > 0;
        body.replaceChildren(el('div', { class: 'expiry-empty' },
          el('strong', {}, showHidden ? '没有已隐藏的提醒' : allFolded ? '积分均已过期或用完' : '当前没有需要显示的到期提醒'),
          el('p', {}, showHidden ? '在明细右侧点击「隐藏」，可以把不想关注的积分移到这里。'
            : allFolded ? '可用上方的展开按钮查看。' : concealed.length ? '你已隐藏全部提醒，可在「已隐藏」中恢复。' : '在所选时间范围内有到期记录时会显示在这里。')));
        return;
      }
      const list = el('div', { class: 'expiry-list', role: 'list' });
      shown.forEach((row, index) => {
        const action = button(showHidden ? '恢复' : '隐藏', 'expiry-row-action', () => {
          changeHidden(() => showHidden ? restoreRow(row) : hideRow(row),
            showHidden ? '已恢复这笔提醒' : '已隐藏，可在底部恢复', index);
        }, showHidden ? '恢复这笔到期提醒' : '只隐藏这笔积分，不影响后续新批次');
        action.dataset.expiryKey = row.key;
        action.setAttribute('aria-label', `${showHidden ? '恢复' : '隐藏'} ${row.app} ${row.account} ${row.expires} 的积分提醒`);
        const quantityNote = row.snapshot != null
          ? `${row.expired ? '过期前' : '上次'}记录剩余 ${format(row.snapshot)} ${row.unit}`
          : row.amountKind === 'snapshot' ? `过期前记录剩余 ${format(row.amount)} ${row.unit}`
          : row.amountKind === 'estimated' ? '剩余按总量减已用推算'
          : row.amount == null ? (row.expired ? '作废数量未提供' : '剩余数量未提供') : '';
        const dateNote = row.manual ? '手动日期' : row.estimated ? '推算日期' : '';
        const extra = [row.summary ? '汇总记录' : '', dateNote, row.usageEstimated ? '已用为推算值' : '', !row.fresh ? '数据待刷新' : '',
          row.gone ? '厂商已不再返回这一笔 · 数字是过期前最后一次读到的' : '',
          quantityNote, !row.subscription && row.used == null ? '已用未提供' : ''].filter(Boolean).join(' · ');
        const countdownLabel = countdownText(row.expiresTime, now, row.resettable);
        const countdown = el('span', { class: countdownLabel ? 'expiry-state expiry-countdown' : 'expiry-state', aria: { live: 'off' } },
          countdownLabel ?? row.status);
        countdownNodes.push({ row, node: countdown });
        list.appendChild(el('div', { class: `expiry-row expiry-${row.group}`, role: 'listitem', data: { key: row.key } },
          el('div', { class: 'expiry-row-top' },
            el('span', { class: 'expiry-who', title: `${row.app} / ${row.account}` },
              el('span', { class: 'expiry-app' }, row.app), el('span', { class: 'expiry-account' }, ` / ${row.account}`)), action),
          usageLine(row, el),
          el('div', { class: 'expiry-row-detail' },
            el('span', { class: 'expiry-type', title: row.label || row.type }, row.type), countdown),
          extra ? el('div', { class: 'expiry-extra' }, extra) : null));
      });
      body.replaceChildren(list);
      body.scrollTop = scrollTop;
      if (focusedKey) [...body.querySelectorAll('.expiry-row-action')]
        .find(action => action.dataset.expiryKey === focusedKey)?.focus({ preventScroll: true });
    }
    return {
      visible() { return rows.filter(row => !isHidden(row)); },
      update(data) {
        currentData = data;
        rows = collect(data, new Date(), rangeOptions());
        renderedDay = localDay(new Date());
        syncRangeInputs();
        syncLedger(data);
        if (!modal.hidden) draw();
        return { visible: rows.filter(row => !isHidden(row)), hiddenCount: rows.filter(row => isHidden(row)).length };
      },
      open() {
        returnFocus = document.activeElement;
        showHidden = false;
        modal.hidden = false;
        status.textContent = hidden.error ? '隐藏设置读取失败，可重新设置。' : '';
        syncRangeInputs(true);
        rows = collect(currentData, new Date(), rangeOptions());
        renderedDay = localDay(new Date());
        draw(true);
        if (countdownTimer === null) countdownTimer = setInterval(tickCountdown, 1000);
        heading.focus();
      },
      close,
    };
  }

  /* 「今天已经提醒过」不能只认浏览器存储：WebView2 那份 Local Storage 是个 LevelDB，
     进程被强杀（部署脚本的 Stop-Process）时最后一批写入只落半条，下次启动恢复时报
     "checksum mismatch" 把日志尾部整段丢掉——这条标记正好写在尾部，于是每次启动都被
     当成"今天还没提醒过"（2026-12-03 实测：一天写了 7 次、弹了 7 次）。
     跨启动的依据放后端设置（settings.general.expiry_warned_on），浏览器这份只当缓存：
     任一处说"今天提醒过"就不再弹。 */
  const WARN_KEY = 'ac.expiringWarnedOn';
  function warnedOn(settings, storage, today) {
    const saved = settings?.general?.expiry_warned_on;
    if (typeof saved === 'string' && saved === today) return true;
    try { return storage.getItem(WARN_KEY) === today; } catch { return false; }
  }

  function shouldNotify(row) {
    if (row.resettable && row.amount === 100) return false;
    return !row.expired && row.fresh && row.dayOffset <= 7 && row.amount !== 0;
  }

  globalThis.ExpiryAlerts = {
    expiry, shouldNotify, collect, countdownText, usageLine, createHiddenStore, create, localDay,
    warnedOn, WARN_KEY, ledgerSnapshot, syncLedger,
  };
})();
