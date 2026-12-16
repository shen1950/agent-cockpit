/* WorkBuddy 成长计划新任务提醒（只读气泡）：
   后端在 checkin.state.growth_notices 里落新任务，4 秒一轮的 state 带回来。
   这里轮询 S.data 认新的 id 弹 toast，并用 localStorage 记住已弹过的 id——
   每条通知只弹一次，重启也不重复；窗口最小化/在托盘时不抢弹，恢复后再补上。 */
(() => {
  const SEEN_KEY = 'cockpit-growth-notices-seen';

  function readSeen(storage) {
    try {
      const raw = storage && storage.getItem(SEEN_KEY);
      const arr = raw ? JSON.parse(raw) : [];
      return Array.isArray(arr) ? arr.filter((x) => typeof x === 'string') : [];
    } catch {
      return [];
    }
  }

  function writeSeen(storage, ids) {
    if (!storage) return;
    try {
      storage.setItem(SEEN_KEY, JSON.stringify(ids.slice(-100)));
    } catch {
      /* 存不下就下次重弹，不影响本次提示 */
    }
  }

  /* dc = state 里的 checkin 那份；测试可传 storage / notify 替身 */
  function notify(dc, opts = {}) {
    const storage = opts.storage !== undefined
      ? opts.storage
      : (typeof localStorage !== 'undefined' ? localStorage : null);
    const show = opts.notify !== undefined
      ? opts.notify
      : (typeof toast === 'function' ? toast : null);
    const notices = ((dc && dc.state && dc.state.growth_notices) || [])
      .filter((n) => n && typeof n.id === 'string' && n.id);
    if (!notices.length) return [];
    const seen = readSeen(storage);
    const shown = [];
    for (const n of notices) {
      if (seen.includes(n.id)) continue;
      seen.push(n.id);
      shown.push(n);
      if (show) show(n.text || 'WorkBuddy 成长计划出现新任务', true, 12000);
    }
    if (shown.length) writeSeen(storage, seen);
    return shown;
  }

  function tick() {
    if (typeof document !== 'undefined' && document.hidden) return;
    if (typeof S === 'undefined' || !S || !S.data) return;
    notify(S.data.checkin || {});
  }

  globalThis.GrowthTasks = { SEEN_KEY, notify };
  if (typeof window !== 'undefined' && typeof setInterval === 'function') {
    setInterval(tick, 1000);
  }
})();
