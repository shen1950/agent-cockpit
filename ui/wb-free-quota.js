/* WorkBuddy 账号详情浮窗「额度与用量」里的限免积分包行 + 卡片表面百分比行 + 明细弹窗。
   额度块里：每个限免模型直接生成原生 .qgroup（与「平台奖励积分」同级，无外层壳、无白卡），
   按模型自身窗口统计已用，写重置时间、X 天后重置、剩余% 与限免截止。
   数据来自 Tauri 命令 wb_free_quota_snapshot（本地只读，按账号 user_id 隔离）。 */
(() => {
  'use strict';

  const DAY = 86400000;
  const WB_APPS = ['workbuddy', 'workbuddy-intl'];

  function fmt2(x) {
    const n = Number(x);
    return Number.isFinite(n) ? n.toFixed(2) : '0.00';
  }
  function fmtShort(x) {
    const n = Number(x) || 0;
    if (n >= 100) return String(Math.round(n));
    if (n >= 10) return n.toFixed(1).replace(/\.0$/, '');
    return n.toFixed(1);
  }
  function fmtPct(x) {
    const n = Math.round((Number(x) || 0) * 100) / 100;
    if (n >= 100) return '100%';
    if (n <= 0) return '0%';
    return `${Math.min(99.99, n).toFixed(2).replace(/\.00$/, '').replace(/(\.\d)0$/, '$1')}%`;
  }
  function shortModel(name) {
    const s = String(name || '');
    if (/deepseek/i.test(s)) return 'DeepSeek';
    if (/kimi/i.test(s)) return 'Kimi';
    if (/hy4\.1/i.test(s)) return 'Hy4.1';
    if (/hy4/i.test(s)) return 'Hy4';
    return s;
  }
  function pad2(v) { return String(v).padStart(2, '0'); }
  function fmtTs(sec) {
    const n = Number(sec);
    if (!Number.isFinite(n) || n <= 0) return '';
    const d = new Date(n * 1000);
    return `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
  }
  function fullStart(w) {
    if (!w) return '';
    if (w.start_full) return w.start_full;
    if (w.start_ts) {
      const t = Number(w.start_ts);
      return fmtTs(t > 1e12 ? t / 1000 : t);
    }
    const s = String(w.start_text || '');
    if (!s) return '';
    if (/^\d{4}-/.test(s)) return s;
    const yr = w.reset_ts ? new Date(Number(w.reset_ts) * 1000).getFullYear() : new Date().getFullYear();
    return `${yr}-${s}`;
  }
  function fullReset(w) {
    if (!w) return '';
    return w.reset_iso || fmtTs(w.reset_ts) || (w.reset_full || '');
  }
  function daysUntil(resetSec, nowMs) {
    if (!resetSec) return null;
    const d = new Date(Number(resetSec) * 1000);
    const n = new Date(nowMs == null ? Date.now() : nowMs);
    const a = new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
    const b = new Date(n.getFullYear(), n.getMonth(), n.getDate()).getTime();
    return Math.round((a - b) / DAY);
  }
  function resetDaysText(days) {
    if (days == null) return '';
    return days < 0 ? '待刷新' : days === 0 ? '今天重置' : `${days} 天后重置`;
  }
  function resetPillClass(days) {
    if (days == null || days <= 7) return 'exp danger';
    if (days <= 30) return 'exp warn';
    return 'exp';
  }

  // ---------------- 纯视图模型（便于离线测试） ----------------

  function pkgRowView(m, nowMs) {
    const w = m?.win;
    const name = String(m?.name || m?.id || '');
    const promoText = m?.until_text ? `限免至 ${m.until_text.slice(5, 16)}` : '';
    if (!w) {
      return {
        title: `${name}▪限免额度`, name,
        whenText: '尚未开启额度窗口', pillText: '', pillCls: 'exp',
        statText: '未开启', usedText: '未开启', promoText,
        hasWin: false, barPct: 0, barTitle: '当前还没有进行中的免费额度窗口',
      };
    }
    const pct = Math.max(0, Math.min(100, Number(w.pct) || 0));
    const remainPct = Math.max(0, 100 - pct);
    const shortWin = String(w.window_hours_label || '限免额度').replace('小时', 'h');
    const usedOk = w.ocr_ok !== false && w.used != null;
    const total = w.total != null ? w.total : w.est_total;
    const usedTxt = usedOk && total != null
      ? `已用 ${fmt2(w.used)} / ${fmt2(total)} 积分`
      : (w.used != null ? `已用 ${fmt2(w.used)} 积分` : '已用 — 积分');
    const statText = `${usedTxt}　剩余 ${fmtPct(remainPct)}`;
    const days = daysUntil(w.reset_ts, nowMs);
    const pillText = resetDaysText(days);
    const resetIso = fullReset(w);
    const whenText = `重置时间 ${resetIso || '未给出'}`;
    const title = `${name}▪${shortWin}`;
    const barTitle = `${whenText}｜${usedTxt}（官方已用 ${pct}%，剩 ${remainPct}%）\n总额按官方已用比例估算，或窗口用光时取实测累计；剩余% 与重置时间来自官方 quota.percent / reset_at`;
    return {
      title, name, whenText,
      pillText, pillCls: resetPillClass(days),
      statText, usedText: usedTxt, promoText,
      hasWin: true, barPct: pct, barTitle,
    };
  }

  function cardRowView(m, nowMs) {
    const w = m?.win;
    const name = String(m?.name || m?.id || '');
    if (!w) {
      return {
        title: `${shortModel(name)} 模型·限免额度`,
        leftText: '未开启', pillText: '', pillCls: 'exp',
        usedText: '已用 — 积分', barPct: 0, hasWin: false,
      };
    }
    const pct = Math.max(0, Math.min(100, Number(w.pct) || 0));
    const remainPct = Math.max(0, 100 - pct);
    const shortWin = String(w.window_hours_label || '限免额度').replace('小时', 'h');
    const total = w.total != null ? w.total : w.est_total;
    let leftVal = w.est_rem != null ? Number(w.est_rem) : null;
    if (leftVal == null && total != null && w.used != null) leftVal = Math.max(0, Number(total) - Number(w.used));
    const leftText = leftVal != null
      ? `剩 ${String(Math.round(leftVal * 100) / 100)}（${fmtPct(remainPct)}）`
      : `剩 ${fmtPct(remainPct)}`;
    const usedTxt = w.ocr_ok !== false && w.used != null
      ? (total != null ? `已用 ${fmt2(w.used)} / ${fmt2(total)} 积分` : `已用 ${fmt2(w.used)} 积分`)
      : '已用 — 积分';
    const days = daysUntil(w.reset_ts, nowMs);
    return {
      title: `${name}▪${shortWin}`,
      leftText,
      pillText: resetDaysText(days), pillCls: resetPillClass(days),
      usedText: usedTxt, barPct: pct, hasWin: true,
    };
  }

  function detailTabs(m) {
    const live = [];
    if (m?.win) live.push({ kind: 'win', w: m.win, name: m.name });
    const dead = [];
    for (const w of (m?.past_windows || [])) dead.push({ kind: 'win', w, name: m.name });
    return { live, dead };
  }

  function pickNudge(summary, nowMs) {
    if (!summary) return { text: '', level: 'muted' };
    const models = Array.isArray(summary.models) ? summary.models : [];
    const soon = models
      .filter((m) => m.until_ts && m.until_ts > nowMs && m.until_ts - nowMs < 3 * DAY)
      .sort((a, b) => a.until_ts - b.until_ts)[0];
    if (soon) {
      const h = Math.max(1, Math.floor((soon.until_ts - nowMs) / 3600000));
      return { text: `${shortModel(soon.name)} 限免只剩 ${h} 小时，优先用免费模型`, level: 'warn' };
    }
    return { text: '', level: 'muted' };
  }

  // 下划线口径：只有「中位数」画虚线；计算出来的（A ➗ B%）和实测值一律画实线
  function totalStyleFor(w, isDead) {
    if (w && (w.est_basis === 'history_hit_median' || w.est_basis === 'median')) {
      return { kind: 'median', cls: 'wbf-tot wbf-tot-dash', title: '虚线下划线：分母取的是中位数' };
    }
    return { kind: 'solid', cls: 'wbf-tot wbf-tot-solid', title: '实线下划线：按 A ➗ B% 计算出的总额（或窗口实测值）' };
  }

  // 严格一行公式：不带解释段，代入真实 A、B%、C，保证算式与右侧显示的 C 一致
  function formulaLine(m, tab) {
    if (tab !== 'dead') {
      const w = m?.win;
      if (!w || w.used == null) return '本轮暂无窗口已用数据，总额度待估';
      const A = fmt2(w.used);
      const B = Math.max(0, Math.round(Number(w.pct) || 0));
      const total = w.total != null ? w.total : w.est_total;
      if (w.est_basis === 'history_hit_median' || w.est_basis === 'median') {
        return `本轮总额取历史中位数 C = ${total != null ? fmt2(total) : '—'} 积分`;
      }
      if (total != null && B >= 1) {
        const C = fmt2(total);
        return `已消耗${A}积分，据后台数据已消耗占比${B}%，故估算：本轮总额度 ${A} ➗ ${B}% = ${C}积分`;
      }
      return `已消耗${A}积分，后台已用占比${B}%，本轮总额度待估`;
    }
    const dead = m?.past_windows || [];
    if (!dead.length) return '还没有已过期的窗口记录';
    const w = dead[0];
    const A = w.used != null ? fmt2(w.used) : '—';
    const B = Math.max(0, Math.round(Number(w.max_pct) || 0));
    if (B >= 1 && (w.est_basis === 'median' || w.est_basis === 'history_hit_median')) return `本轮总额取历史中位数 C = ${fmt2(w.total)}积分`;
    if (B >= 1 && w.used != null) {
      const C = w.total != null ? fmt2(w.total) : '—';
      return `已消耗${A}积分，据后台数据已消耗占比${B}%，故估算：本轮总额度 ${A} ➗ ${B}% = ${C}积分`;
    }
    return `窗口已消耗 ${A} 积分（本地日志实读）`;
  }

  globalThis.WbFreeQuota = {
    fmt2, fmtPct, fmtShort, shortModel, resetDaysText, resetPillClass, daysUntil,
    totalStyleFor, formulaLine,
    pkgRowView, cardRowView, detailTabs, pickNudge,
  };
  if (typeof document === 'undefined') return;

  // ---------------- 状态 ----------------
  let snap = null;
  let inFlight = false;
  let lastAttemptAt = 0;
  let lastError = '';
  let detailState = null;
  let qmodalEl = null;
  const expandedCardKeys = new Set();

  function el(tag, cls, text) {
    const n = document.createElement(tag);
    if (cls && typeof cls === 'object') {
      for (const [k, v] of Object.entries(cls)) {
        if (v === undefined || v === null) continue;
        if (k === 'class') n.className = String(v);
        else if (k === 'style') n.style.cssText = String(v);
        else if (k === 'title') n.title = String(v);
        else n.setAttribute(k, String(v));
      }
    } else if (cls) n.className = cls;
    if (text !== undefined && text !== null) {
      if (typeof text === 'object' && text.nodeType) n.appendChild(text);
      else n.textContent = String(text);
    }
    return n;
  }
  function button(label, cls, onClick, title) {
    const b = el('button', cls, label);
    b.type = 'button';
    if (title) b.title = title;
    b.addEventListener('click', (e) => { e.stopPropagation(); onClick(b); });
    return b;
  }
  function bindStop(elx) {
    elx.addEventListener('click', (e) => { e.stopPropagation(); });
  }
  function makeBar(pct, title) {
    const bar = el('div', 'cbar');
    if (title) bar.title = title;
    const fill = el('b');
    fill.style.width = `${Math.max(0, Math.min(100, Number(pct) || 0))}%`;
    bar.appendChild(fill);
    return bar;
  }

  function summaryFor(app, uid) {
    if (!snap || !snap.apps) return null;
    const a = snap.apps[app];
    if (!a || !a.by_uid) return null;
    const key = String(uid || '');
    if (key && a.by_uid[key]) return { sum: a.by_uid[key], isFallbackUid: false };
    if (a.by_uid['']) return { sum: a.by_uid[''], isFallbackUid: true };
    if (a.current_uid && a.by_uid[a.current_uid]) return { sum: a.by_uid[a.current_uid], isFallbackUid: true };
    return null;
  }

  // ---------------- 额度块：与「平台奖励积分」同级的原生 .qgroup 行 ----------------
  function renderPkgGroups(box, app, name, uid) {
    const found = summaryFor(app, uid);
    const sum = found ? found.sum : null;
    const sig = JSON.stringify({
      s: sum, err: lastError ? 1 : 0, bucket: Math.floor(Date.now() / 60000),
      fb: !!(found && found.isFallbackUid),
    });
    if (box.dataset.sig === sig) return;
    box.dataset.sig = sig;
    box.replaceChildren();
    if (!sum) return;

    const models = Array.isArray(sum.models) ? sum.models : [];
    for (const m of models) {
      const rv = pkgRowView(m);
      const g = el('div', 'qgroup wb-free-group');
      bindStop(g);

      const head = el('div', 'qghead');
      head.appendChild(el('b', 'qgname', rv.title));
      const when = el('span', 'qgwhen', rv.whenText);
      if (rv.pillText) when.appendChild(el('em', rv.pillCls, rv.pillText));
      head.appendChild(when);
      head.appendChild(el('span', 'qgstat', rv.statText));
      g.appendChild(head);

      g.appendChild(makeBar(rv.barPct, rv.barTitle));

      const foot = el('div', 'qgfoot');
      foot.appendChild(el('span', 'qgcount', rv.promoText));
      foot.appendChild(button('查看明细 ›', 'btn sm', () => openWbDetail(app, name, uid, m.id),
        '查看这个限免模型的有效期内与已过期窗口明细'));
      g.appendChild(foot);
      box.appendChild(g);
    }
  }

  function mountQuotaPanel() {
    if (typeof S === 'undefined' || !S || !S.detail) return;
    const d = S.detail;
    if (!WB_APPS.includes(d.app) || d.sec !== 'quota') return;
    const modal = document.getElementById('imodal');
    if (!modal || modal.hidden) return;
    const panel = document.querySelector('#im-body > section.panel');
    if (!panel) return;
    const inst = (S.data?.instances || []).find((i) => i.app === d.app && i.name === d.name);
    if (!inst) return;
    const uid = String(inst.quota?.user_id || '').trim();

    const qpanel = panel.querySelector(':scope > .qpanel') || panel;
    const existing = [...panel.querySelectorAll('.wb-free-box')];
    let box = existing.find((n) => n.parentNode === qpanel) || null;
    for (const n of existing) if (n !== box && n.parentNode) n.parentNode.removeChild(n);
    if (!box) {
      box = el('div', 'wb-free-box');
      bindStop(box);
      const nativeGroups = [...qpanel.children].filter((c) => c.classList && c.classList.contains('qgroup') && !c.classList.contains('wb-free-group'));
      const anchor = nativeGroups.length ? nativeGroups[nativeGroups.length - 1] : null;
      const addBtn = qpanel.querySelector(':scope > .qgadd');
      if (anchor && anchor.parentNode === qpanel) {
        const kids = [...qpanel.children];
        const next = kids[kids.indexOf(anchor) + 1] || addBtn || null;
        qpanel.insertBefore(box, next);
      } else if (addBtn && addBtn.parentNode === qpanel) {
        qpanel.insertBefore(box, addBtn);
      } else qpanel.appendChild(box);
    }
    renderPkgGroups(box, d.app, d.name, uid);
    if (!snap && !inFlight && Date.now() - lastAttemptAt >= 1500) fetchSnap(false);
  }

  // ---------------- 卡片表面：百分比行 ----------------
  function renderCardRows(card, app, name, uid) {
    const found = summaryFor(app, uid);
    const sum = found ? found.sum : null;
    const key = `${app}|${name}`;
    const isOpen = expandedCardKeys.has(key);
    const sig = JSON.stringify({ s: sum, open: isOpen, bucket: Math.floor(Date.now() / 10000), fl: inFlight });
    // 卡片是 span 3 + subgrid（top/quota/acts 三个直接子元素），限免行放在第 2 轨道 .quota.jump 内 .stamp 前
    const qbox = card.querySelector(':scope > .quota.jump') || card.querySelector(':scope > .jump');
    if (!qbox || qbox.parentNode !== card) return;
    let box = qbox.querySelector(':scope > .wb-free-card');
    const stray = card.querySelector(':scope > .wb-free-card');
    if (stray && stray.parentNode) stray.parentNode.removeChild(stray);
    if (box && box.dataset.sig === sig) return;
    if (!box) {
      // 不在容器上拦截点击：冒泡给外层 .quota.jump 原生处理器，点卡片表面也能直接跳到「额度与用量」；
      // 「还有 N 个 ›」展开按钮自身在 button() 里 stopPropagation，不会误触发跳转。
      box = el('div', 'credits wb-free-card');
      const stamp = [...qbox.children].find((c) => c.classList && c.classList.contains('stamp'));
      if (stamp) qbox.insertBefore(box, stamp);
      else qbox.appendChild(box);
    } else if (!box.classList.contains('credits')) {
      box.classList.add('credits');
    }
    box.dataset.sig = sig;
    box.replaceChildren();
    if (!sum) return;
    const models = Array.isArray(sum.models) ? sum.models : [];
    if (!models.length) return;
    const active = models.filter((m) => m.win);
    const inactive = models.filter((m) => !m.win);
    const shown = isOpen ? models : active;
    for (const m of shown) {
      const rv = cardRowView(m);
      const item = el('div', 'credit');
      const r1 = el('div', 'row');
      r1.appendChild(el('span', { class: 'clab', title: rv.title }, rv.title));
      r1.appendChild(el('span', 'cleft', rv.leftText));
      if (rv.pillText) {
        r1.appendChild(el('span', { class: rv.pillCls, title: `重置时间 ${fullReset(m.win)}` }, rv.pillText));
      }
      item.appendChild(r1);
      const sub = el('div', 'row sub');
      sub.appendChild(el('span', 'cval', rv.usedText));
      item.appendChild(sub);
      item.appendChild(makeBar(rv.barPct, `${rv.usedText}｜${rv.leftText}`));
      box.appendChild(item);
    }
    if (inactive.length > 0) {
      box.appendChild(button(isOpen ? '收起' : `还有 ${inactive.length} 个 ›`, 'wbf-cmore', () => {
        if (expandedCardKeys.has(key)) expandedCardKeys.delete(key);
        else expandedCardKeys.add(key);
        box.dataset.sig = '';
        renderCardRows(card, app, name, uid);
      }, '展开/收起其余限免模型'));
    }
  }

  function mountCards() {
    if (typeof S === 'undefined' || !S || !Array.isArray(S.data?.instances)) return;
    const host = document.getElementById('cards');
    if (!host) return;
    const cards = host.querySelectorAll('.card[data-app="workbuddy"], .card[data-app="workbuddy-intl"]');
    for (const node of cards) {
      const app = node.getAttribute('data-app');
      const name = node.getAttribute('data-name');
      const inst = S.data.instances.find((i) => i.app === app && i.name === name);
      if (!inst) continue;
      renderCardRows(node, app, name, String(inst.quota?.user_id || '').trim());
    }
    if (cards.length && !snap && !inFlight && Date.now() - lastAttemptAt >= 1500) fetchSnap(false);
  }

  // ---------------- 「查看明细」弹窗（照原生 .qitem，有效期内/已过期同版式） ----------------
  function closeWbDetail() {
    if (qmodalEl && qmodalEl.parentNode) qmodalEl.parentNode.removeChild(qmodalEl);
    qmodalEl = null;
    detailState = null;
    if (typeof window !== 'undefined' && window.removeEventListener) {
      window.removeEventListener('keydown', onQmKey, true);
    }
  }

  function onQmKey(e) {
    if (!qmodalEl || e.key !== 'Escape') return;
    e.preventDefault();
    if (e.stopImmediatePropagation) e.stopImmediatePropagation();
    e.stopPropagation();
    closeWbDetail();
  }

  function buildDetailItem(item, isDead, nowMs) {
    const w = item.w;
    const total = w.total != null ? w.total : w.est_total;
    const usedOk = w.ocr_ok !== false && w.used != null;
    const usedTxt = usedOk && total != null
      ? `已用 ${fmt2(w.used)} / ${fmt2(total)} 积分`
      : (w.used != null ? `已用 ${fmt2(w.used)} 积分` : '已用 — 积分');

    const it = el('div', 'qitem');
    const top = el('div', 'qitop');
    top.appendChild(el('b', {}, `${item.name}·${w.window_hours_label || '限免额度'}`));
    const sFull = fullStart(w);
    const grant = el('span', 'qgrant');
    grant.appendChild(el('span', { class: 'qtag qtag-grant', title: '本窗口首次免费调用时间（额度周期起点）' }, sFull ? `${sFull} 使用` : '开始时间未给出'));
    top.appendChild(grant);
    it.appendChild(top);

    const mid = el('div', 'qimid');
    const exp = el('span', {
      class: 'qexp',
      style: 'display:inline-flex;flex-wrap:wrap;gap:2px 12px;white-space:normal',
      title: '重置时间＝本窗口官方重置时刻；耗尽时间＝窗口内官方已用首次达到 99% 的时刻',
    });
    exp.appendChild(el('span', { style: 'white-space:nowrap' }, `重置时间 ${fullReset(w) || '未给出'}`));
    if (w.depleted_full) exp.appendChild(el('span', { style: 'white-space:nowrap' }, `耗尽时间 ${w.depleted_full}`));
    mid.appendChild(exp);

    if (isDead) {
      mid.appendChild(el('span', 'exp danger', '已过期'));
    } else {
      const days = daysUntil(w.reset_ts, nowMs);
      mid.appendChild(el('span', resetPillClass(days), resetDaysText(days) || '待刷新'));
    }
    const qs = el('span', 'qistat');
    if (usedOk && total != null) {
      const st = totalStyleFor(w, isDead);
      qs.appendChild(document.createTextNode(`已用 ${fmt2(w.used)} / `));
      qs.appendChild(el('span', { class: st.cls, title: st.title }, fmt2(total)));
      qs.appendChild(document.createTextNode(' 积分'));
    } else {
      qs.textContent = usedTxt;
    }
    mid.appendChild(qs);
    it.appendChild(mid);

    const barPct = isDead
      ? (usedOk && total > 0 ? (Number(w.used) / Number(total)) * 100 : (Number(w.max_pct) || 0))
      : (Number(w.pct) || 0);
    it.appendChild(makeBar(barPct, usedTxt));
    return it;
  }

  function renderWbDetail() {
    if (!qmodalEl || !detailState) return;
    const { app, name, uid, modelId } = detailState;
    const found = summaryFor(app, uid);
    if (!found) return;
    const m = (found.sum.models || []).find((x) => x.id === modelId);
    if (!m) { closeWbDetail(); return; }
    const cardEl = qmodalEl.querySelector('.dialog');
    const oldBody = cardEl.querySelector(':scope > .wbf-qm-body');
    if (oldBody) cardEl.removeChild(oldBody);
    const body = el('div', 'wbf-qm-body');
    const nowMs = Date.now();

    const tabsData = detailTabs(m);
    const live = tabsData.live, dead = tabsData.dead;
    const tabs = el('div', 'qtabs');
    for (const [k, label, n] of [['live', '有效期内', live.length], ['dead', '已过期', dead.length]]) {
      const b = el('button', `qtab${detailState.tab === k ? ' on' : ''}`, `${label} ${n}`);
      b.type = 'button';
      b.addEventListener('click', (e) => { if (e && e.stopPropagation) e.stopPropagation(); detailState.tab = k; renderWbDetail(); });
      tabs.appendChild(b);
    }
    body.appendChild(tabs);

    const isLiveTab = detailState.tab === 'live';
    const shown = isLiveTab ? live : dead;
    const sumLine = el('p', 'qsumline');
    if (isLiveTab) {
      if (m.win) {
        const total = m.win.total != null ? m.win.total : m.win.est_total;
        const usedTxt = m.win.ocr_ok !== false && m.win.used != null ? `${fmt2(m.win.used)} 积分` : '原价未下发';
        const totalTxt = total != null ? `${fmt2(total)} 积分（${m.win.est_basis === 'hit_actual' ? '实测' : '估算'}）` : '待估';
        sumLine.textContent = `当前窗口 1 个 · 已用 ${usedTxt} · 总额 ${totalTxt} · 剩余 ${fmtPct(m.win.remain_pct)}`;
      } else {
        sumLine.textContent = '当前没有未重置的限免窗口';
      }
    } else {
      const pastUsed = dead.reduce((s, x) => s + (x.w.used != null ? Number(x.w.used) : 0), 0);
      const lastReset = dead.length ? fullReset(dead[0].w) : '';
      sumLine.textContent = `${dead.length} 个窗口 · 已记录用掉 ${fmt2(pastUsed)} 积分${lastReset ? ` · 最后重置 ${lastReset}` : ''}`;
    }
    const stamp = snap && snap.generated_at ? fmtTs(snap.generated_at / 1000) : fmtTs(nowMs / 1000);
    sumLine.appendChild(el('span', 'qscope', `逐笔明细：本地会话日志统计 · 截至 ${stamp}`));
    body.appendChild(sumLine);

    const list = el('div', 'qitems');
    for (const item of shown) list.appendChild(buildDetailItem(item, !isLiveTab, nowMs));
    if (!shown.length) list.appendChild(el('p', 'qempty', isLiveTab ? '当前没有进行中的限免窗口' : '还没有已过期的限免窗口'));
    body.appendChild(list);

    body.appendChild(el('div', 'wbf-formula', formulaLine(m, detailState.tab)));

    const footBox = el('div', 'wbf-qm-foot');
    footBox.appendChild(el('div', 'wbf-foot-title', '口径与来源'));
    const notes = [
      ['已用积分', '本机会话日志里该窗口免费调用的 original_credit 合计（原价口径，免费调用实付 0）。'],
      ['总额', '默认按 C = A ➗ B% 计算（A=本窗口已用原价积分，B=官方整数占比，≥1% 即算），画实线下划线，只有取中位数时才画虚线。'],
      ['剩余% 与重置时间', '来自官方每次响应里的 quota.percent 与 reset_at。'],
      ['耗尽时间', '该窗口内官方已用比例首次达到 99% 的时刻，没扣光的窗口不写这一项。'],
      ['窗口时长', '官方重置时间减去本窗口首次调用时间（实测值，如 5h / 24h）。'],
      ['数据存储', '保存在本机 ~/.agent-cockpit/wb-free-quota/ledger.db，自动累计，过期窗口不会丢。'],
    ];
    for (const [k, v] of notes) {
      const row = el('div', 'wbf-foot-row');
      row.appendChild(el('b', '', `${k}：`));
      row.appendChild(el('span', '', v));
      footBox.appendChild(row);
    }
    body.appendChild(footBox);
    cardEl.insertBefore(body, cardEl.querySelector('.dialogfoot'));
  }

  function openWbDetail(app, name, uid, modelId) {
    closeWbDetail();
    const found = summaryFor(app, uid);
    if (!found) return;
    const m = (found.sum.models || []).find((x) => x.id === modelId);
    if (!m) return;
    detailState = { app, name, uid, modelId, tab: m.win ? 'live' : 'dead' };
    const modal = el('div', 'modal blur wbf-qmodal');
    modal.setAttribute('role', 'dialog');
    modal.setAttribute('aria-modal', 'true');
    modal.addEventListener('click', (e) => { e.stopPropagation(); if (e.target === modal) closeWbDetail(); });
    const dlg = el('div', 'dialog wide');
    dlg.appendChild(el('h3', '', `${m.name} 限免明细`));
    dlg.appendChild(el('div', 'wbf-qm-body'));
    const foot = el('footer', 'dialogfoot');
    foot.appendChild(el('span', 'sp'));
    foot.appendChild(button('关闭', 'btn', closeWbDetail, '关闭明细'));
    dlg.appendChild(foot);
    modal.appendChild(dlg);
    document.body.appendChild(modal);
    qmodalEl = modal;
    if (typeof window !== 'undefined' && window.addEventListener) window.addEventListener('keydown', onQmKey, true);
    renderWbDetail();
  }

  // ---------------- 数据拉取与生命周期 ----------------
  async function fetchSnap(force) {
    if (inFlight) return;
    if (typeof invoke !== 'function') return;
    inFlight = true;
    lastAttemptAt = Date.now();
    refreshAll();
    try {
      const r = await invoke('wb_free_quota_snapshot', { force: !!force });
      if (r && r.ok) { snap = r; lastError = ''; } else { lastError = '返回数据异常'; }
    } catch (e) {
      lastError = String((e && (e.message || e)) || e).slice(0, 120);
    } finally {
      inFlight = false;
      refreshAll();
    }
  }

  function refreshAll() {
    try { mountQuotaPanel(); } catch (e) { /* 单处失败不影响其它 */ }
    try { mountCards(); } catch (e) { /* 同上 */ }
    if (qmodalEl) renderWbDetail();
  }

  function tick() {
    if (typeof document !== 'undefined' && document.hidden) return;
    refreshAll();
    if (!inFlight && Date.now() - lastAttemptAt >= 15000) fetchSnap(false);
  }

  try {
    if (typeof renderDetail === 'function') {
      const prevRenderDetail = renderDetail;
      renderDetail = function (...args) {
        try { return prevRenderDetail.apply(this, args); } finally { refreshAll(); }
      };
    }
  } catch (e) { /* 兜底 tick */ }
  try {
    if (typeof render === 'function') {
      const prevRender = render;
      render = function (...args) {
        try { return prevRender.apply(this, args); } finally { try { mountCards(); } catch (e) {} }
      };
    }
  } catch (e) { /* 兜底 tick */ }
  try {
    if (typeof closeDetailNow === 'function') {
      const prevClose = closeDetailNow;
      closeDetailNow = function (...args) {
        try { return prevClose.apply(this, args); } finally {
          if (qmodalEl) closeWbDetail();
          for (const stale of document.querySelectorAll('#im-body .wb-free-box')) {
            if (stale.parentNode) stale.parentNode.removeChild(stale);
          }
        }
      };
    }
  } catch (e) { /* 兜底 */ }

  for (const id of ['im-body', 'cards']) {
    const host = document.getElementById(id);
    if (host && typeof MutationObserver === 'function') {
      let deb = 0;
      new MutationObserver(() => { clearTimeout(deb); deb = setTimeout(refreshAll, 60); }).observe(host, { childList: true, subtree: false });
    }
  }

  if (typeof setInterval === 'function') setInterval(tick, 10000);
  if (typeof setTimeout === 'function') setTimeout(refreshAll, 300);

  globalThis.WbFreeQuota.mountQuotaPanel = () => mountQuotaPanel();
  globalThis.WbFreeQuota.mountCards = () => mountCards();
  globalThis.WbFreeQuota.openWbDetail = (...args) => openWbDetail(...args);
  globalThis.WbFreeQuota.closeWbDetail = () => closeWbDetail();
  globalThis.WbFreeQuota.refreshAll = () => refreshAll();
})();
