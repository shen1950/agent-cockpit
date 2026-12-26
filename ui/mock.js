/* 浏览器预览用假桥接（Tauri 环境不会加载此文件）
 * 直接 `python -m http.server` 后打开 index.html 即可目检浅色/深色两套主题与窄窗布局。
 */
const now = Date.now() / 1000;
const inst = (app, app_name, name, kind, running, procs, q, extra = {}) => ({
  app, app_name, kind, name, running, procs,
  workdir: 'D:\\Projects\\Example',
  created: '2026-09-28',
  swapped: false,
  identity: running
    ? { state: 'logged', label: '有登录数据（3 项标记 · 共 1204 文件）', files: 1204, product: app }
    : (extra.idle === 'none'
      ? { state: 'none', label: '从未启动过 · 点「启动并登录」后在窗口里登录', files: 0, product: '' }
      : { state: 'init', label: '已写入 241 个文件，未见登录痕迹', files: 241, product: '' }),
  usage: extra.usage ?? null,
  usage_fetched_at: extra.usage_fetched_at ?? null,
  quota: { total: null, left: null, expires_on: '', days_left: null, has_token: false, quota_url: false, adapter: '', fetched_at: null, credits: [], groups: [], plan_name: '', source: '', stale: false, live_error: '', auth_from: '', detail_source: '', detail_at: null, detail_stale: false, web_error: '', trend: null, ...q },
  ...extra,
});

/* WorkBuddy 那种"一个大组底下几十笔各自到期"的形状（agenthub 从 free/paid-packages 拿回来的）。
   下面是**合成样例**，只保留形状，数值全部虚构。 */
/* WorkBuddy 按天消耗：合成 6 个采样日，够验"热力图/柱状/趋势"三种画法；
   不要放真实账号的用量序列。 */
function wbTrend() {
  const rows = [['2026-06-01', 120.5, 3], ['2026-06-15', 80.25, 2], ['2026-07-01', 200, 4], ['2026-07-20', 60.75, 2], ['2026-08-10', 320.5, 5], ['2026-09-05', 140, 3]];
  return {
    unit: 'credits',
    total: 922,
    peak: 320.5,
    peak_date: '2026-08-10',
    from: rows[0][0],
    to: rows[rows.length - 1][0],
    db: 'C:\\Users\\Example\\.workbuddy\\workbuddy.db',
    days: rows.map((r) => ({ date: r[0], credits: r[1], sessions: r[2] })),
  };
}

/* Qoder 官网热力图接口的**形状**（合成样例）：厂商把 371 天补零成连续序列、
   带 unit/total/levels 四档阈值，items[] 只有 date+value，**没有场次数**。
   数值虚构，只验"厂商分档"和"没有会话数时不许编"这两条。 */
function qoderTrend() {
  const pad = (x) => String(x).padStart(2, '0');
  const today = new Date();
  today.setHours(0, 0, 0, 0);
  const days = [];
  for (let i = 370; i >= 0; i--) {
    const dt = new Date(today);
    dt.setDate(dt.getDate() - i);
    days.push({ date: `${dt.getFullYear()}-${pad(dt.getMonth() + 1)}-${pad(dt.getDate())}`, credits: 0 });
  }
  const known = { '2026-10-05': 12.5, '2026-10-10': 88, '2026-10-11': 24 };
  for (const d of days) if (known[d.date] != null) d.credits = known[d.date];
  return {
    unit: 'credits', total: 260, peak: 88, peak_date: '2026-10-10',
    levels: [10, 24, 50, 88], from: days[0].date, to: days[days.length - 1].date,
    source: '官网热力图接口（合成样例）', days,
  };
}

function webGroups() {
  const at = (days, hh, mm) => {
    const d = new Date((now + days * 86400) * 1000);
    const z = (v) => String(v).padStart(2, '0');
    return `${d.getFullYear()}-${z(d.getMonth() + 1)}-${z(d.getDate())} ${z(hh)}:${z(mm)}`;
  };
  const bonus = [];
  for (let i = 0; i < 24; i++) {
    const used = i < 4 ? 100 : (i === 4 ? 49 : 0);
    bonus.push({
      label: '平台赠送', pool: '平台奖励积分', detail: 'RESOURCE_PACKAGE_SOURCE_BONUS',
      total: 100, used, left: 100 - used, unit: 'credits',
      expires_on: at(i - 3, 9 + (i % 9), (i * 7) % 60),
      days_left: i - 3, expired: i < 3,
    });
  }
  bonus.sort((a, b) => a.expires_on.localeCompare(b.expires_on));
  return [
    {
      name: '套餐基础积分', unit: 'credits', left: 0, total: 0, used: 0,
      live_count: 1, expired_count: 0, live_left: 0, expires: '', days_left: null,
      items: [{
        label: '套餐额度', pool: '套餐基础积分', detail: 'PLAN', total: 0, used: 0, left: 0,
        unit: 'credits', expires_on: '未给出', days_left: null, expired: false,
      }],
    },
    {
      name: '平台奖励积分', unit: 'credits', left: 1200, total: 2000, used: 800,
      live_count: 21, expired_count: 3, live_left: 1200,
      expires: bonus[3].expires_on, days_left: 0,
      items: bonus,
    },
  ];
}
function wbGroups() {
  const at = (days, hh, mm) => {
    const d = new Date((now + days * 86400) * 1000);
    const z = (v) => String(v).padStart(2, '0');
    return `${d.getFullYear()}-${z(d.getMonth() + 1)}-${z(d.getDate())} ${z(hh)}:${z(mm)}`;
  };
  const reward = [];
  for (let i = 0; i < 9; i++) {
    reward.push({
      label: 'CodeBuddy个人版国内运营裂变包', pool: '资源包 DEMO_PACK_A',
      detail: '官方活动发放', total: [10, 100, 50, 9, 100, 7, 100, 8, 26][i],
      used: [10, 100, 50, 9, 40, 0, 100, 0, 26][i],
      left: [0, 0, 0, 0, 60, 7, 0, 8, 0][i],
      unit: 'credits', expires_on: at(i - 2, 15, 31 + i),
      days_left: i - 2, expired: i < 2,
    });
  }
  reward.push({
    label: 'CodeBuddy个人版拉新权益包', pool: '资源包 DEMO_PACK_B',
    detail: '官方活动发放', total: 1000, used: 0, left: 1000, unit: 'credits',
    expires_on: at(51, 15, 12), days_left: 51, expired: false,
  });
  return [
    {
      name: '套餐基础积分', unit: 'credits', left: 500, total: 500, used: 0,
      live_count: 1, expired_count: 0, live_left: 500,
      expires: at(20, 23, 59), days_left: 20,
      items: [{
        label: 'CodeBuddy个人体验版', pool: '资源包 DEMO_PACK_C', detail: '',
        total: 500, used: 0, left: 500, unit: 'credits', expires_on: at(20, 23, 59),
        days_left: 20, expired: false,
      }],
    },
    {
      name: '平台奖励积分', unit: 'credits', left: 1200.5, total: 2000, used: 799.5,
      live_count: 8, expired_count: 2, live_left: 3694.84,
      expires: at(0, 15, 31), days_left: 0,
      items: reward,
    },
  ];
}

const DATA = {
  apps: [
    { id: 'qoder', name: 'Qoder', kind: 'electron', installed: true, swapped: '', swap_ok: true },
    { id: 'qoder-cn', name: 'Qoder CN', kind: 'electron', installed: true, swapped: '账号2', swap_ok: true,
      isolatable: false,
      local_quota: true, web_quota: true, auth_switch: true,
      machine: { known: true, refreshing: false, value: {
        ok: true, account: 'demo_account_b', user_id: '00000000-0000-4000-8000-000000000002',
        user_type: 'personal_standard', left: 1200, total: 2000, expires_on: '未给出',
        source: 'server', auth_from: 'C:\\Users\\Example\\AppData\\Roaming\\com.qodercn.app.stable\\auth.v1.dat',
        profile_dir: 'C:\\Users\\Example\\AppData\\Roaming\\com.qodercn.app.stable' } } },
    { id: 'qoder-cn-ide', name: 'Qoder CN IDE', kind: 'electron', installed: true, swapped: '', swap_ok: true },
    { id: 'workbuddy', name: 'WorkBuddy', kind: 'electron', installed: true, swapped: '', swap_ok: true },
    { id: 'traework-cn', name: 'TRAE CN', kind: 'electron', installed: true, swapped: '', swap_ok: true },
    { id: 'zcode', name: 'ZCode', kind: 'electron', installed: true, swapped: '', swap_ok: true },
    { id: 'codex', name: 'Codex CLI', kind: 'cli', installed: true, swapped: '', swap_ok: true },
    { id: 'claude', name: 'Claude Code CLI', kind: 'cli', installed: false, swapped: '', swap_ok: true },
    { id: 'auto-deepseekharness', name: 'DeepSeek Harness', kind: 'electron', installed: true, swapped: '', swap_ok: true, discovered: true, isolatable: true, short: 'DSH' },
    { id: 'auto-ollama', name: 'Ollama', kind: 'plain', installed: true, swapped: '', swap_ok: false, discovered: true, isolatable: false, short: 'OL' },
    // 启动工具：没有账号也没有额度，界面上摆的是程序本身的信息和运行状态
    { id: 'auto-magpie', name: 'Magpie', kind: 'plain', installed: true, swapped: '', swap_ok: false,
      discovered: true, isolatable: false, exe: 'C:\\Program Files\\Magpie\\magpie.exe',
      exe_size: 49434880, exe_modified: 1756000000, first_seen: 1755000000 },
    { id: 'auto-cockpittools', name: 'Cockpit Tools', kind: 'plain', installed: true, swapped: '', swap_ok: false,
      discovered: true, isolatable: false, exe: 'C:\\Program Files\\Cockpit Tools\\cockpit-tools.exe',
      exe_size: 129761280, exe_modified: 1757000000, first_seen: 1750000000 },
  ],
  instances: [
    // 演示"读到旧档案"这个失败态：现在正常情况会读到 0.4.x 新壳的
    // %APPDATA%\com.qoder.app.stable\auth.v1.dat（下面账号2 就是），
    // 只有当机器上只剩旧 VS Code 壳那份 8 月的 state.vscdb 时才会长成账号1 这样
    inst('qoder', 'Qoder', '账号1', 'electron', true, 12, {
      total: 500, left: 500, expires_on: '2026-08-28', days_left: -41,
      local_account: '示例账号〈demo@example.test〉',
      auth_from: 'C:\\Users\\Example\\AppData\\Roaming\\Qoder\\User\\globalStorage\\state.vscdb',
      source: 'local-cache', stale: true,
      live_error: 'HTTP 401 {"code": "TOKEN_EXPIRE", "message": "token is not active"}',
      fetched_at: now - 700,
      credits: [
        { label: '主额度', left: 0, total: 0, expires_on: '无限期', days_left: null, note: '' },
        { label: '资源包 act-20260826-990', left: 500, total: 500, expires_on: '2026-08-28', days_left: -41, note: '' },
      ],
    }),
    inst('qoder', 'Qoder', '账号2', 'electron', false, 0, {
      total: 1200, left: 1200, expires_on: '无限期', days_left: null,
      source: 'server',
      auth_from: 'C:\\Users\\Example\\AppData\\Roaming\\com.qoder.app.stable\\auth.v1.dat',
    }),
    // 演示"本机已经换成另一个号"：这张卡已让位，只留历史额度。
    // 明细是两小时前从官网读回来的 24 笔，本机那条接口只有两个汇总数——守卫让它只刷汇总数，
    // 不许把明细压回一行，所以这里就是修完之后卡片该长的样子（大字新、明细旧且自己说明）
    inst('qoder-cn', 'Qoder CN', '账号1', 'electron', false, 0, {
      total: 4100, left: 4000, expires_on: '2026-10-20', days_left: 9, quota_url: true, fetched_at: now - 5000,
      local_account: 'demo_account_a', user_id: '019e0000-0000-0000-0000-000000000001',
      bound_mismatch: true, source: 'server',
      groups: webGroups(), detail_source: 'web', detail_at: now - 2 * 3600, detail_stale: true,
    }, { released: true, released_to: 'demo_account_b', origin: 'adopt', app_running: true,
      auth_pack: {
        at: now - 7200, account: 'demo_account_a',
        user_id: '019e0000-0000-0000-0000-000000000001',
        dir: 'C:\\Users\\Example\\AppData\\Roaming\\com.qodercn.app.stable',
        files: [{ name: 'auth.v1.dat', bytes: 414 }],
      } }),
    // 演示官网逐资源包读数：三个大组 + 组内逐笔各带自己的到期时间
    // 共用一份档案的产品：整棵进程树记在"现在登着的那个号"头上，不是磁盘换号记录里那个
    inst('qoder-cn', 'Qoder CN', 'demo_account_b', 'electron', true, 8, {
      total: 2000, left: 1200, expires_on: '2026-10-24 21:13', days_left: 13,
      local_account: 'demo_account_b', user_id: '00000000-0000-4000-8000-000000000002',
      source: 'web', plan_name: '体验版', fetched_at: now - 60,
      groups: webGroups(), detail_source: 'web', detail_at: now - 60, trend: qoderTrend(),
    }),
    inst('qoder-cn', 'Qoder CN', '账号2', 'electron', false, 0, {}, { swapped: true }),
    inst('workbuddy', 'WorkBuddy', '账号1', 'electron', false, 0, {
      total: 4943, left: 4194.84000019, expires_on: '2026-10-19', days_left: 8,
      source: 'server', fetched_at: now - 900, plan_name: '体验版',
      local_account: 'demo_account_c',
      auth_from: 'C:\\Users\\Example\\AppData\\Local\\CodeBuddyExtension\\Data\\Public\\auth\\workbuddy-desktop.info',
      groups: wbGroups(), trend: wbTrend(),
    }),
    inst('traework-cn', 'TRAE CN', '账号1', 'electron', true, 6, { total: 800, left: 760, expires_on: '2026-11-02', days_left: 32 }),
    // 演示：这个账号的数据是"接管"进来的（对话与记忆都在里面）
    inst('zcode', 'ZCode', '账号1', 'electron', false, 0, {}, {
      origin: 'adopt',
      seeded_from: 'C:\\Users\\Example\\.zcode.cockpit-original',
    }),
    inst('codex', 'Codex CLI', '账号1', 'cli', true, 1, { total: 100, left: 63, expires_on: '2026-10-30', days_left: 29, has_token: true }, {
      usage: { input: 48_210_533, output: 3_102_884, cached: 39_551_200, reasoning: 1_830_117, total: 51_313_417, files: 63 },
      usage_fetched_at: now - 900,
    }),
  ],
  procs: [
    { app: 'Qoder', app_id: 'qoder', detail: '12 个进程（含渲染/GPU 子进程）', pids: '8400,11200,21276,24404,24500,29496', count: 12 },
    { app: 'Qoder CN', app_id: 'qoder-cn', detail: '8 个进程（含渲染/GPU 子进程）', pids: '3011,3020,3155,3400', count: 8 },
    { app: 'Codex CLI / 账号1', app_id: 'codex', detail: 'D:\\Projects\\Example', pids: '17820', count: 1 },
    { app: 'Magpie', app_id: 'auto-magpie', detail: '1 个窗口 · 3 个进程（含渲染/GPU 子进程）', windows: 1, pids: '24512,24560,24601', count: 3 },
  ],
  alerts: [
    // 旧缓存不产生"临期"提醒（后端 state.rs 里 quota_stale 会跳过），所以这里也不列 Qoder
    { app: 'TRAE CN', app_id: 'traework-cn', name: '账号1', days: 32, left: 760, level: 'warn' },
    { app: 'Codex CLI', app_id: 'codex', name: '账号1', days: 29, left: 63, level: 'warn' },
    { app: 'Qoder CN', app_id: 'qoder-cn', name: '账号1', days: 23, left: 120, level: 'warn' },
  ],
  stats: { instances: 8, running: 4, running_instances: 3, agents: 10, auto: 2 },
  scan: { auto: 2, at: '15:20' },
  proxy: {
    running: true, port: 8788, base_url: 'http://127.0.0.1:8788/v1',
    upstream: 'https://api.openai.com', strategy: 'round-robin',
    pool: ['主力池 · Qoder/账号1', '主力池 · Qoder/账号2', '备用池 · Key/Longcat/Pot'],
    /* Qoder 免费模型：账号状态 + 接入信息 */
    qproxy: {
      base_url: 'http://127.0.0.1:8788/v1', port: 8788,
      pool: { id: 'gp-1', name: 'Qoder 上游组' },
      dist: { id: 'dk-9', name: 'Qoder 接入', masked: 'ac-71b0••••4e2c', calls: 42 },
      models: [
        { app: 'qoder', fetched_at: Math.floor(now) - 3600, error: null, models: [
          { id: 'auto', name: 'Auto', price_factor: 1, free: false, reasoning: false, context: 180000, default: false },
          { id: 'qmodel_38max', name: 'Qwen3.8-Max', price_factor: 0.5, free: false, reasoning: true, context: 180000, default: true },
          { id: 'qfmodel', name: 'Qwen3.8-Flash', price_factor: 0.1, free: false, reasoning: true, context: 180000, default: false },
          { id: 'dmodel', name: 'DeepSeek-V4-Pro', price_factor: 0.8, free: false, reasoning: true, context: 1000000, default: false },
        ] },
        { app: 'qoder-cn', fetched_at: 0, error: '读不到 CN 客户端的模型缓存', models: [] },
      ],
      accounts: [
        {
          app: 'qoder', app_name: 'Qoder', name: '账号1', region: 'global', region_label: '国际版',
          state: 'ok', text: '可推理', detail: '', masked: 'dt-qL…3k4v',
          expires_at: '2026-11-17T03:13:34Z', days_left: 28, latency_ms: 812,
          checked: Math.floor(now) - 300, calls: 42, ok: 41, fail: 1,
          last_error: '', in_pool: true, usable: true,
        },
        {
          app: 'qoder-cn', app_name: 'Qoder CN', name: 'demo_account_a', region: 'cn', region_label: '国内版',
          state: 'signature_required', text: '要官方客户端签名（纯 HTTP 打不通）',
          detail: '{"code":"101","message":"Signature invalid"}', masked: 'dt-w9…0Acg',
          expires_at: '2026-11-18T13:35:43Z', days_left: 29, latency_ms: 161,
          checked: Math.floor(now) - 300, calls: 0, ok: 0, fail: 0,
          last_error: '', in_pool: false, usable: false,
        },
      ],
    },
    wbproxy: {
      base_url: 'http://127.0.0.1:8788/v1', port: 8788,
      secret: { present: true, fingerprint: 'mock' },
      pool_name: 'WorkBuddy 上游组', dist_name: 'WorkBuddy 接入',
      dist: { id: 'dk-wb', name: 'WorkBuddy 接入', masked: 'ac-b523••••4560', calls: 10 },
      accounts: [
        { app: 'workbuddy', app_name: 'WorkBuddy', name: 'demo_account_c', region: 'cn', region_label: '国内版', state: 'ok', masked: 'wb-du••••k3', user: 'demo_account_c', expires_days: 27, today_credit: 0, today_tokens: 78, today_calls: 6, calls: 6, ok: 6, fail: 0, in_pool: true },
        { app: 'workbuddy-intl', app_name: 'WorkBuddy AI', name: 'demo_account_b', region: 'global', region_label: '国际版', state: 'ok', masked: 'wb-sh••••9a', user: 'demo_account_b', expires_days: 362, today_credit: 0, today_tokens: 0, today_calls: 4, calls: 4, ok: 4, fail: 0, in_pool: true },
      ],
      models: [
        { app: 'workbuddy', region: 'cn', region_label: '国内版', allow_paid: false, fetched_at: Math.floor(now) - 3600, error: null,
          free: [
            { id: 'hy3', name: 'hy3', credits: 'x0.00', free: true, context: 128000, tools: true, reasoning: true },
            { id: 'step-5-preview', name: 'step-5-preview', credits: 'x0.00', free: true, context: 128000, tools: true, reasoning: true },
          ],
          all: [
            { id: 'hy3', name: 'hy3', credits: 'x0.00', free: true, context: 128000, tools: true, reasoning: true },
            { id: 'step-5-preview', name: 'step-5-preview', credits: 'x0.00', free: true, context: 128000, tools: true, reasoning: true },
            { id: 'deepseek-v4.1-flash', name: 'DeepSeek V4.1 Flash', credits: 'x0.11', free: false, context: 128000, tools: true, reasoning: true },
          ] },
        { app: 'workbuddy-intl', region: 'global', region_label: '国际版', allow_paid: false, fetched_at: Math.floor(now) - 3600, error: null,
          free: [{ id: 'hy3', name: 'hy3', credits: 'x0.00', free: true, context: 128000, tools: true, reasoning: true }],
          all: [
            { id: 'hy3', name: 'hy3', credits: 'x0.00', free: true, context: 128000, tools: true, reasoning: true },
            { id: 'hy4-preview-f', name: 'hy4-preview-f', credits: 'x0.00', free: true, context: 128000, tools: true, reasoning: true },
            { id: 'gpt-5.6-sol', name: 'GPT-5.6 Sol', credits: 'x1.20', free: false, context: 200000, tools: true, reasoning: true },
          ] },
      ],
      guardrails: { reserve_credit: 200, daily_credit_cap: 0, daily_token_cap: 0, allow_paid: false },
      logs: [],
    },
    traeproxy: {
      base_url: 'http://127.0.0.1:8788/v1', port: 8788,
      dist: { id: 'dk-trae', name: 'Trae 接入', masked: 'ac-8fc2••••1d3e', calls: 3 },
      accounts: [
        { app: 'traework-cn', app_name: 'TRAE CN', name: 'demo_account_b', ok: true, ready: true, token_tail: '…7f2a', user_id: '12345678', hours_left: 120 },
      ],
      models: [
        { id: 'glm-5.3-flash', channel: 'solo_agent' },
        { id: 'kimi-k3', channel: 'solo_agent' },
        { id: 'qwen3.8-max', channel: 'solo_agent' },
        { id: 'DeepSeek-V4-Pro-Official', channel: 'solo_agent' },
      ],
      models_ready: true, model_source_mtime: Date.now() - 86400000, egress_ip: '10.100.174.71',
    },
    /* 反代编制：供应商 → 接入密钥 */
    sources_off: [],
    pools: [
      {
        id: 'gp-1', name: '主力池', enabled: true, live: 2, labels: ['Qoder/账号1', 'Qoder/账号2'],
        members: [
          { src: 'instance:qoder/账号1', base_url: '', enabled: true },
          { src: 'instance:qoder/账号2', base_url: '', enabled: true },
          { src: 'instance:workbuddy/账号1', base_url: '', enabled: true },   // 没 Token → 不计入可用
        ],
      },
      {
        id: 'gp-2', name: '备用池', enabled: true, live: 1, labels: ['Key/Longcat/Pot'],
        members: [{ src: 'key:p-longcat/k-lc-1', base_url: '', enabled: true }],
      },
      {
        id: 'gp-3', name: '便宜中转（观察中）', enabled: false, live: 0, labels: [],
        members: [],
      },
    ],
    dist: [
      {
        id: 'dk-1', name: '给 Pot', masked: 'ac-3f2a••••9c41', pools: ['gp-1'], enabled: true,
        calls: 1284, last_used: Math.floor(now) - 96, last_account: 'Qoder/账号1',
      },
      {
        id: 'dk-2', name: '团队小王', masked: 'ac-88b1••••02de', pools: ['gp-1', 'gp-2'], enabled: true,
        calls: 37, last_used: Math.floor(now) - 9000, last_account: 'Key/Longcat/Pot',
      },
      {
        id: 'dk-3', name: '沉浸式翻译（已停用）', masked: 'ac-5c07••••7a13', pools: [], enabled: false,
        calls: 906, last_used: Math.floor(now) - 260000, last_account: 'Qoder/账号2',
      },
    ],
    members: {
      instances: [
        { src: 'instance:qoder/账号1', app: 'qoder', app_name: 'Qoder', instance: '账号1', has_token: true, proxy_base_url: '' },
        { src: 'instance:qoder/账号2', app: 'qoder', app_name: 'Qoder', instance: '账号2', has_token: true, proxy_base_url: '' },
        { src: 'instance:qoder-cn/账号1', app: 'qoder-cn', app_name: 'Qoder CN', instance: '账号1', has_token: false, availability_reason: '直连未验证，请使用已启动的本地桥', proxy_base_url: '' },
        { src: 'bridge:qoder-cn/账号1', app: 'qoder-cn', app_name: 'Qoder CN', instance: '账号1', has_token: true, bridge: true },
        { src: 'instance:qoder-cn/账号2', app: 'qoder-cn', app_name: 'Qoder CN', instance: '账号2', has_token: false, proxy_base_url: '' },
        { src: 'instance:workbuddy/账号1', app: 'workbuddy', app_name: 'WorkBuddy', instance: '账号1', has_token: false, proxy_base_url: '' },
        { src: 'instance:codex/账号1', app: 'codex', app_name: 'Codex CLI', instance: '账号1', has_token: false, supported: false, availability_reason: '尚无账号登录态反代适配，请配置兼容 API 地址与令牌', proxy_base_url: '' },
      ],
      keys: [
        { src: 'key:p-longcat/k-lc-1', site_id: 'p-longcat', site_name: 'Longcat', base_url: 'https://api.longcat.chat/openai/v1', label: 'Pot', masked: 'sk-lc-••••1111' },
        { src: 'key:p-longcat/k-lc-3', site_id: 'p-longcat', site_name: 'Longcat', base_url: 'https://api.longcat.chat/anthropic', label: 'Anthropic 格式接入', masked: 'sk-lc-••••3333' },
      ],
    },
    mockPolicies: {},
    logs: [
      { ts: '23:41:08', method: 'POST', path: '/v1/chat/completions', model: 'gpt-4o-mini', status: 200, account: 'Qoder/账号1', pool: '主力池', via: '给 Pot（主力池）' },
      { ts: '23:40:52', method: 'POST', path: '/v1/chat/completions', model: 'gpt-4o', status: 429, account: 'Codex CLI/账号1', pool: '主力池', via: '给 Pot（主力池）' },
      { ts: '23:39:14', method: 'GET', path: '/v1/models', model: '-', status: 200, account: 'Key/Longcat/Pot', pool: '备用池', via: '团队小王（主力池、备用池）' },
    ],
  },
  now: new Date().toLocaleTimeString('zh-CN', { hour12: false }),
};

DATA.apps.forEach((a) => {
  if (a.isolatable === undefined) a.isolatable = a.kind !== 'plain';
  // 后端 state.rs 的 shared_profile：账号全共用默认位置那一份档案，切号＝客户端里退出登录再登录
  if (a.shared_profile === undefined) a.shared_profile = a.kind === 'electron' && !a.isolatable;
  if (a.icon === undefined) a.icon = null;
  if (a.discovered === undefined) a.discovered = false;
  if (a.removed === undefined) a.removed = a.discovered && !a.installed;
  if (a.new === undefined) a.new = false;
  if (a.exe === undefined) a.exe = 'D:/apps/' + a.id + '/' + a.name + '.exe';
});
// state.rs 的 instances[].logged_in：卡上绑的 userId 就是本机当前登录那个
DATA.instances.forEach((x) => {
  const a = DATA.apps.find((y) => y.id === x.app) || {};
  const mv = (a.machine && a.machine.value) || {};
  if (x.logged_in === undefined) {
    x.logged_in = !!(mv.ok && mv.user_id && x.quota && x.quota.user_id === mv.user_id);
  }
});
DATA.hidden_apps = [{ id: 'auto-skinbox', name: '皮肤盒子', discovered: true, exe: 'C:/Apps/skinbox/skin.exe' }];

/* 两级结构：站点 → 该站下的多个 key（每个 key 有各自 base_url / 模型 / 用途标签） */
DATA.keys = [
  {
    id: 'p-longcat', name: 'Longcat', kind: 'official', homepage: 'https://longcat.chat',
    key_count: 3,
    left: 68.4, total: 100,   // 额度挂在站点上，key 行不再各显示一份
    keys: [
      { id: 'k-lc-1', label: 'Pot', key: 'sk-lc-aaaaaaaaaaaaaaa1111',
        masked: 'sk-lc-••••1111', base_url: 'https://api.longcat.chat/openai/v1',
        models_list: 'LongCat-2.0, LongCat-2.5-Preview', models: 2,
        left: 68.4, total: 100, expires_on: '2026-12-31', days_left: 86,
        last_status: 'ok', last_msg: '可用（列出 2 个模型）', last_check: '10-06 14:22',
        use_in_proxy: true, note: '主力', source: '官方申请' },
      { id: 'k-lc-2', label: 'WorkBuddy', key: 'sk-lc-bbbbbbbbbbbbbbb2222',
        masked: 'sk-lc-••••2222', base_url: 'https://api.longcat.chat/anthropic',
        models_list: 'LongCat-2.5-Preview', models: 1,
        left: 68.4, total: 100, expires_on: '2026-12-31', days_left: 86,
        last_status: 'ok', last_msg: '可用（列出 1 个模型）', last_check: '10-06 14:22',
        use_in_proxy: false, note: 'Anthropic 格式接入', source: '群里分享' },
      { id: 'k-lc-3', label: 'QoderCN', key: 'sk-lc-cccccccccccccc3333',
        masked: 'sk-lc-••••3333', base_url: 'https://api.longcat.chat/openai/v1',
        models_list: 'LongCat-2.0', models: 1,
        left: 12.0, total: 100, expires_on: '2026-10-12', days_left: 6,
        last_status: 'ok', last_msg: '可用（列出 1 个模型）', last_check: '10-06 14:20',
        use_in_proxy: false, note: '临时用过' },
    ],
  },
  {
    id: 'p-bailian', name: '阿里云百炼', kind: 'official',
    homepage: 'https://bailian.console.aliyun.com', key_count: 1,
    base_urls: [
      { format: 'openai', url: 'https://ws-rw0go8glwhz1cu9v.cn-beijing.maas.aliyuncs.com/compatible-mode/v1' },
      { format: 'anthropic', url: 'https://ws-rw0go8glwhz1cu9v.cn-beijing.maas.aliyuncs.com/apps/anthropic' },
      { format: 'other', url: 'https://ws-rw0go8glwhz1cu9v.cn-beijing.maas.aliyuncs.com/api/v1' },
    ],
    models_list: 'qwen3.8-flash, glm-5.3-flash, deepseek-v4-pro, kimi-k3',
    keys: [
      { id: 'k1', label: '主用', key: 'sk-ws9-demo-key-3fA2',
        masked: 'sk-ws9••••3fA2', base_url: 'https://dashscope.aliyuncs.com/compatible-mode/v1',
        models_list: 'qwen3-max, qwen-plus', models: 42,
        total: 1000000, left: 812000, expires_on: '2026-12-31', days_left: 86,
        last_status: 'ok', last_msg: '可用（列出 42 个模型）', last_check: '10-02 14:22',
        quota_adapter: 'openai', quota_url: '', quota_path: '', fetched_at: now - 1200,
        use_in_proxy: true, note: '主用 qwen3-max' },
    ],
  },
  {
    id: 'p-relay-a', name: '某中转站 A', kind: 'relay', key_count: 1,
    keys: [
      { id: 'k2', label: '备用', key: 'sk-rel-demo-9c1d',
        masked: 'sk-rel••••9c1d', base_url: 'https://api.relay-a.example/v1',
        models_list: 'gpt-5, claude-sonnet-4-5', models: 118,
        total: 50, left: 6.4, expires_on: '2026-10-12', days_left: 6,
        last_status: 'ok', last_msg: '可用（列出 118 个模型）', last_check: '10-02 09:11',
        use_in_proxy: true, note: '按量计费，别忘' },
    ],
  },
  {
    id: 'p-ollama', name: '本地 Ollama', kind: 'local', key_count: 1,
    keys: [
      { id: 'k3', label: '本地', key: 'ollama',
        masked: '••••', base_url: 'http://127.0.0.1:11434/v1',
        models_list: 'qwen3:8b', models: 3,
        total: null, left: null, expires_on: '', days_left: null,
        last_status: '', last_msg: '', last_check: '', use_in_proxy: false, note: '' },
    ],
  },
  {
    id: 'p-zhipu', name: '智谱 GLM', kind: 'official', key_count: 1,
    keys: [
      { id: 'k4', label: '赠送', key: 'sk-zp7-demo-41ba',
        masked: 'sk-zp7••••41ba', base_url: 'https://open.bigmodel.cn/api/paas/v4',
        models_list: 'glm-4.6', models: 0,
        total: 20, left: 0, expires_on: '2026-09-20', days_left: -16,
        last_status: 'fail', last_msg: 'HTTP 429', last_check: '10-01 22:40',
        use_in_proxy: false, note: '赠送已用尽' },
    ],
  },
];

DATA.settings = {
  profile: { nickname: '', note: '' },
  general: { autostart: false, close_action: 'tray', notify_alerts: true, refresh_sec: 4, auto_scan: true },
  appearance: { theme: 'dark', density: 'comfortable', font_scale: 100, nav_w: 248, nav_h: 0, nav_collapsed: false,
    side_visible: [], side_menu: ['collab', 'keys', 'proxy', 'checkin', 'remote'], gear_menu: ['settings', 'appearance', 'logs', 'help'] },
  quota: { warn_days: 30, danger_days: 7, auto_fetch_min: 30 },
  proxy: { port: 8788, upstream: 'https://api.openai.com', log_keep: 100 },
  checkin: { enabled: false, window_start: 6, window_end: 12, window_minutes: [360, 720], auto: { workbuddy: true },
    remind: true, remind_at: '10:05', remind_mute: {} },
};
/* 六家今天的状态：**合成样例**，只保留返回形状，账号名与数值全部虚构 */
const CI_ITEMS = [
  { product: 'workbuddy', account: 'demo_account_c', supported: true, auto: true, activity_on: true,
    signed_today: true, claimable: false, streak: 3, reward: 100, today_credit: 100,
    total: 300, days_signed: 3, ends_on: '2026-12-31', unit: '积分',
    source: 'https://www.codebuddy.cn/v2/billing/meter/checkin-activity-status' },
  { product: 'workbuddy-activity', supported: true, auto: true, activity_on: true, mode: 'activity',
    signed_today: false, claimable: true, streak: 7, unit: '活跃',
    words: { done: '今天已打卡', go: '今天还没打卡', act: '发一句对话', done_act: '今天已领完' },
    note: '活跃地图要「完成一次对话」才记录当天（连登 14 天可兑换奖励）；这一条只管打卡，签到是上面 WorkBuddy 那条' },
  { product: 'workbuddy-travel', supported: true, auto: true, activity_on: true, mode: 'travel',
    signed_today: true, claimable: true, travel_state: 'arrived', next_action: 'claim',
    reward: 5, unit: '积分', arrive_at: '示例 20:23',
    words: { done: '今天已领取', go: '今天可派可领', depart: '派出', wait: '等待中',
      claim: '领取', wait_badge: '猫猫在路上', done_act: '今天已领完',
      arrive_badge: '猫猫到了，待领取', home_badge: '猫猫在家，可派出' },
    note: '1~4 小时一趟、每天一趟；先派、到点再领。今天已领过一趟（领的可能是昨晚那趟），眼前这趟照领不误' },
  { product: 'workbuddy-intl', account: 'demo_account_b', supported: true, auto: true, activity_on: true,
    mode: 'checkin', signed_today: false, claimable: true, streak: 1, reward: 25, today_credit: 25,
    total: 25, days_signed: 1, unit: '积分',
    words: { done: '今天已签', go: '今天可签到', act: '立刻签到', done_act: '今天已领完' },
    note: '每天签到领固定积分，当月累计签到满 3、7、14 天额外加赠；签到积分当月有效，次月 1 日清零。' },
  { product: 'trae-cn', account: 'demo_account_a', supported: true, auto: true, activity_on: true,
    signed_today: true, claimable: false, reward: 50, extra: 0, unit: '积分' },
  { product: 'minimax', supported: true, auto: true, activity_on: true, signed_today: true,
    claimable: false, streak: 2, reward: 100, unit: '积分' },
  // MiniMax 在这台机器上有两个号，但登录态整机一份——账号行只能是占位行（shared），
  // 这正是 2026-10-17 要求的"通用管理"：不是只有 Qoder CN 才展开
  { product: 'minimax', scope: 'account', parent: 'minimax', account: 'acct-A',
    supported: true, auto: false, activity_on: true, signed_today: null, claimable: false,
    shared: true, unit: '积分',
    note: '这个产品的登录态是整机一份，换号会覆盖前一个；签到状态要在切到该号之后才读得到' },
  { product: 'minimax', scope: 'account', parent: 'minimax', account: 'acct-B',
    supported: true, auto: false, activity_on: true, signed_today: null, claimable: false,
    shared: true, unit: '积分',
    note: '这个产品的登录态是整机一份，换号会覆盖前一个；签到状态要在切到该号之后才读得到' },
  { product: 'qoder-cn', supported: true, auto: false, activity_on: false, signed_today: false,
    claimable: false, streak: 0, reward: 100, unit: '积分', campaign: 'cn_daily_check_in_legacy' },
  // 账号级子行（`scope:"account"` + `parent`）：只有"每个号都留着自己那份登录态"的
  // 产品才有——现在 Qoder 系与 WorkBuddy 系。后端在 refresh 里按账号各查一次，
  // 前端把 scope!=="account" 的当产品行，其余挂到它 parent 底下。
  { product: 'qoder-cn', scope: 'account', parent: 'qoder-cn', account: 'demo_account_b',
    supported: true, auto: false, activity_on: true, signed_today: true, claimable: false,
    streak: 2, reward: 100, unit: '积分', ends_on: '2026-12-15 11:23' },
  { product: 'qoder-cn', scope: 'account', parent: 'qoder-cn', account: 'demo_account_a',
    supported: true, auto: true, activity_on: true, signed_today: false, claimable: true,
    streak: 1, reward: 100, unit: '积分', ends_on: '2026-12-14 11:32' },
  { product: 'qoder', supported: true, auto: false, activity_on: false, signed_today: null,
    claimable: false, unit: '积分',
    note: 'WorkBuddy AI 只有活动开关，领取在网页里点，程序不代点' },
];
/* 后端现在把显示名与本机时间一起带回来（提醒文案、卡片角标都读它），mock 照同一形状 */
const CI_LABEL = {
  workbuddy: 'WorkBuddy', 'workbuddy-intl': 'WorkBuddy AI', 'trae-cn': 'Trae CN',
  minimax: 'MiniMax Code', 'qoder-cn': 'Qoder CN', qoder: 'Qoder', astudio: 'AStudio',
  'workbuddy-activity': 'WorkBuddy 活跃地图', 'workbuddy-travel': 'WorkBuddy 旅行猫',
};
// store 名 → app id（真机上 Trae 两边叫 trae-cn / traework-cn，这里照同一张表写）
const CI_APP = {
  workbuddy: 'workbuddy', 'workbuddy-intl': 'workbuddy-intl',
  'workbuddy-activity': 'workbuddy', 'workbuddy-travel': 'workbuddy',
  'trae-cn': 'traework-cn', minimax: 'minimax', astudio: 'astudio',
  'qoder-cn': 'qoder-cn', qoder: 'qoder',
};
CI_ITEMS.forEach((x) => {
  // 账号行的标题是账号名（后端 refresh 里就是这么改的），别被产品名盖掉
  x.app = CI_APP[x.product] || x.product;
  x.name = x.scope === 'account' ? x.account : (CI_LABEL[x.product] || x.product);
  x.today = new Date().toISOString().slice(0, 10);
  x.hour = new Date().getHours();
  x.minute = new Date().getMinutes();
});
DATA.checkin = {
  ok: true, items: CI_ITEMS, fetched_at: Date.now() / 1000,
  state: { done: { workbuddy: CI_ITEMS[0].today }, reminded: '',
    // 正在等到账 + 已到账的提示：首页与签到页都要看这两段
    pending: {},
    arrived: [],
    // 领取日志：跨几天造几条，验证"今天 / 近 7 天 / 近 30 天 / 全部"这四档真能筛出不同条数
    log: (() => {
      const day = (n) => { const d = new Date(); d.setDate(d.getDate() - n);
        const p2 = (x) => String(x).padStart(2, '0');
        return `${d.getFullYear()}-${p2(d.getMonth() + 1)}-${p2(d.getDate())}`; };
      const rows = [];
      const push = (n, store, claimed, credit, account, extra) => rows.push({
        at: day(n), store, claimed, already: !claimed && extra === 'already',
        credit: claimed ? credit : null, account: account || '',
        message: claimed ? '已领到' : extra === 'already' ? '' : '',
        error: claimed || extra === 'already' ? null : '服务端回了「今天已签」，状态里没变',
        model: store === 'workbuddy-activity' ? 'step-5-preview' : null,
      });
      push(0, 'workbuddy', true, 100, 'demo_account_c');
      push(0, 'workbuddy-activity', true, null, '', '');
      push(0, 'minimax', false, null, '', 'already');
      push(1, 'qoder-cn', true, 100, 'demo_account_a');
      push(2, 'trae-cn', false, null, '', 'fail');
      push(4, 'qoder-cn', true, 100, 'demo_account_b');
      push(9, 'minimax', true, 400, '');
      push(21, 'workbuddy', true, 100, 'demo_account_c');
      push(45, 'astudio', true, 100, '');
      return rows;
    })() },
};
// 「一键刷新全部额度」的后台任务：mock 里先给一个跑完的，进度条与失败清单有得看
DATA.alljob = {
  running: false, done: 9, total: 9, current: '', ok: 8, fail: 1,
  started_at: Date.now() / 1000 - 120, finished_at: Date.now() / 1000 - 90,
  log: [{ app: 'Qoder CN', name: 'demo_account_a', ok: false,
    msg: '这个号的官网会话还没登录：先在驾驶舱打开的官网窗口里登录一次' }],
};
/* 真后端是按 app id 去缓存里查这家再挂到实例上（state.rs 的 checkin::for_app），
   mock 照同一份映射挂，卡片角标才有得显示 */
const APP_STORE = {
  workbuddy: 'workbuddy', 'workbuddy-intl': 'workbuddy-intl', 'traework-cn': 'trae-cn',
  minimax: 'minimax', 'qoder-cn': 'qoder-cn', qoder: 'qoder',
};
DATA.instances.forEach((i) => {
  const it = CI_ITEMS.find((x) => x.product === APP_STORE[i.app]);
  if (!it) return;
  i.checkin = {
    state: it.signed_today ? 'done' : it.claimable ? 'claimable' : it.activity_on === false ? 'off' : 'unknown',
    reward: it.reward, streak: it.streak, auto: it.auto, name: it.name,
  };
});
DATA.app_version = '2.0.0';

if (new URLSearchParams(location.search).has('expiry-preview')) {
  const date = (offset, clock) => {
    const d = new Date();
    d.setDate(d.getDate() + offset);
    const pad = value => String(value).padStart(2, '0');
    return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${clock}`;
  };
  const rows = [
    ['past-a', 'workbuddy', '演示账号 A', '签到积分', -1, '09:58', 0, { used: 59, total: 100, voided: 41 }],
    ['past-b', 'qoder', '演示账号 B', '平台奖励积分', -1, '14:57', 0, { used: 0, total: 100, voided: 100 }],
    ['today-a', 'workbuddy', '常用账号', '平台奖励积分', 0, '00:00', 0, { used: 31.41, total: 100, voided: 68.59 }],
    ['today-b', 'qoder', '仅有历史记录', '签到积分', 0, '00:00', 45, { used: 55, total: 100, from_ledger: true }],
    ['soon-a', 'workbuddy', '长账号名称测试 abcdefghijklmnopqrstuv', '平台奖励积分', 0, '23:59:59', 41, { used: 59, total: 100 }],
    ['soon-b', 'qoder', '演示账号 B', '签到积分', 1, '00:00', 616.29, { used: 383.71, total: 1000 }],
    ['soon-c', 'zcode', '演示 token 账号', '平台奖励积分', 1, '09:00', 414062629, { used: 85937371, total: 500000000, unit: 'token' }],
    ['soon-d', 'workbuddy', '演示 WorkBuddy AI 账号', '平台奖励积分', 1, '09:58', 30, { used: 0, total: 30 }],
    ['soon-e', 'qoder', '演示账号 C', '平台奖励积分', 1, '14:57', 100, { used: 0, total: 100 }],
    ['later-a', 'qoder', '演示账号 D', '通用积分', 2, '15:06', 29, { used: 1, total: 30 }],
    ['later-b', 'qoder-cn', '演示账号 E', '平台奖励积分', 3, '13:20', 2, { used: 98, total: 100 }],
  ];
  DATA.instances = rows.map(([id, app, name, type, offset, clock, left, extra = {}]) => ({
    app, name, quota: { user_id: id, stale: false, detail_stale: false,
      groups: [{ name: type, gid: type, unit: 'credits', items: [{
        resource_id: id, label: type, expires_on: date(offset, clock), left,
        total: Math.max(left, 1000), unit: 'credits', ...extra,
      }] }],
    },
  }));
  DATA.settings.general.notify_alerts = false;
  DATA.settings.appearance.theme = new URLSearchParams(location.search).get('theme') === 'dark' ? 'dark' : 'light';
  DATA.settings.appearance.font_scale = 100;
  const timer = setInterval(() => {
    if (!document.getElementById('expiry-modal')) return;
    clearInterval(timer);
    if (!document.getElementById('tour').hidden) document.getElementById('tour-skip').click();
    document.getElementById('c-alerts').click();
  }, 100);
  setTimeout(() => clearInterval(timer), 10000);
}

DATA.backups = [
  { file: 'workbuddy__demo_account_c__20261002-160701.zip', app: 'workbuddy', account: 'demo_account_c', bytes: 184549376, mb: 176.0, at: '2026-10-02 16:07' },
  { file: 'traework-cn__账号1__20261002-155822.zip', app: 'traework-cn', account: '账号1', bytes: 21495808, mb: 20.5, at: '2026-10-02 15:58' },
];

function mockProviderRows() {
  const removed = DATA.proxy.providers_removed || [];
  const off = DATA.proxy.sources_off || [];
  const members = DATA.proxy.members || { instances: [], keys: [] };
  const registered = new Set((DATA.proxy.pools || []).flatMap(p => p.members.map(m => m.src)));
  return [...members.instances, ...members.keys].filter(m => !removed.includes(m.src) &&
    (registered.has(m.src) || off.includes(m.src) || DATA.proxy.provider_names?.[m.src])).map(m => ({
    id: 'pv-mock-' + encodeURIComponent(m.src), src: m.src,
    name: DATA.proxy.provider_names?.[m.src] || (m.label ? (m.site_name || m.app_name) + '/' + m.label
      : m.instance ? m.app_name + '/' + m.instance : m.site_name || m.app_name),
    kind: m.site_name ? 'key' : 'instance', app: m.app, app_name: m.app_name || m.site_name,
    site_name: m.site_name || '', label: m.label || '', masked: m.masked || '',
    has_token: m.has_token !== false, supported: m.supported !== false,
    availability_reason: m.availability_reason || '', off: off.includes(m.src), bridge: !!m.bridge,
  }));
}
function mockProviderFlag(field, src, enabled) {
  const entries = (DATA.proxy[field] || []).filter(value => value !== src);
  if (enabled) entries.push(src);
  DATA.proxy[field] = entries;
  const removed = DATA.proxy.providers_removed || [], off = DATA.proxy.sources_off || [];
  for (const row of [...DATA.proxy.members.instances, ...DATA.proxy.members.keys])
    row.off = off.includes(row.src) || removed.includes(row.src);
}
function mockProviderPool(row) {
  const pool = { id: row.id, name: '供应商 · ' + row.name, enabled: true,
    members: [{ src: row.src, base_url: '', enabled: true }] };
  const index = DATA.proxy.pools.findIndex(p => p.id === row.id);
  if (index >= 0) DATA.proxy.pools[index] = pool; else DATA.proxy.pools.push(pool);
}

const mockDiscovery = {
  ok: true, scanned_at: new Date().toISOString(),
  products: [{ id: 'chatgpt', name: 'ChatGPT', path: 'C:/Apps/ChatGPT.exe' },
    { id: 'workbuddy', name: 'WorkBuddy', path: 'D:/Apps/WorkBuddy.exe' }],
  report: { first_run: false, added: [{ name: 'ChatGPT' }], repaired: [{ name: 'WorkBuddy' }], missing: [{ name: '豆包' }] },
  candidates: [
    { id: 'demo-ai', name: 'Example AI', path: 'C:/Apps/ExampleAI.exe', sources: ['shortcut','registry'],
      executable: true, status: 'pending', suggested: true, reasons: ['名称含 AI 相关词'], publisher: 'Example' },
    { id: 'demo-app', name: 'Example Editor', path: 'C:/Apps/Editor.exe', sources: ['directory'],
      executable: true, status: 'pending', suggested: false },
  ],
};
window.__TAURI__ = {
  core: {
    invoke(cmd, args = {}) {
      if (cmd === 'get_proxy_details') {
        const { running, port, base_url, ...details } = DATA.proxy;
        return Promise.resolve(structuredClone({ ...details, providers: mockProviderRows() }));
      }
      if (cmd === 'startup_painted') return Promise.resolve();
      if (cmd === 'get_startup_catalog') return Promise.resolve(DATA.apps.map(app => ({
        ...app, accounts:DATA.instances.filter(row => row.app === app.id).map(row => row.name)
      })));
      if (cmd === 'get_state') {
        DATA.proxy.providers = mockProviderRows();
        const state = structuredClone(DATA);
        const { running, port, base_url } = state.proxy;
        if (args.homeOnly) state.proxy = { running, port, base_url };
        return Promise.resolve(state);
      }
      if (cmd === 'get_settings') return Promise.resolve(JSON.parse(JSON.stringify(DATA.settings)));
      if (cmd === 'wb_free_quota_snapshot') {
        if (window.__WB_FREE_QUOTA_MOCK__) return Promise.resolve(structuredClone(window.__WB_FREE_QUOTA_MOCK__));
        const now = Date.now();
        const mkAi = (todayTotal, kimiUsed, dsUsed, kimiPct, dsPct, kimiHit) => ({
          today_orig: todayTotal, today_orig_ok: true, today_free_steps: 270, today_paid_free: 0, today_paid_other: 0, today_turns: 9,
          yesterday: { day: '2026-12-24', orig: 129.73, orig_ok: true, turns: 7, limit_hits: 1, models: [] },
          models: [
            { id: 'kimi-k3.2-flash', name: 'Kimi-K3.2-Flash', is_free_now: true, until_ts: now + 2 * 86400e3, until_text: '2026-12-26 20:00', until_short: '12-26', hover: 'Kimi-K3.2-Flash 限时免费',
              limit: { n: 1, median: 90.57, min: 90.57, max: 90.57 }, days_counted: 2, total_orig: 129.73, total_windows: 2, today_orig: 0, today_orig_ok: true, today_turns: 0, today_windows: 0, today_limit_hits: 0, yesterday_orig: 129.73,
              win: { pct: kimiPct, remain_pct: 100 - kimiPct, reset_ts: Math.floor(now / 1000) + 4 * 3600, reset_hm: '01:36', reset_pill: '01:36 重置', reset_full: '12-25 01:36', start_text: '12-24 20:36', remain_ms: 4 * 3600e3, remain_text: '4小时', orig: kimiUsed, orig_text: kimiUsed.toFixed(2), used: kimiUsed, ocr_ok: true, est_total: kimiUsed, est_rem: 0, total: kimiUsed, window_hours: 5, window_hours_label: '5小时额度', turns: 2, paid: 0, is_hit: kimiHit, is_near: false },
              past_windows: [{ reset_ts: Math.floor(now / 1000) - 36000, reset_hm: '18:10', reset_pill: '12-24 18:10 重置', reset_full: '12-24 18:10', start_text: '12-24 13:10', end_text: '12-24 18:10', span: '13:10–18:10', day: '2026-12-24', orig: 39.16, orig_ok: true, used: 39.16, total: 64.2, est_total: 64.2, max_pct: 61, window_hours_label: '5小时额度', hit: false, turns: 7, steps: 92, is_current: false }],
              today_window_list: [] },
            { id: 'deepseek-v4.1-flash', name: 'DeepSeek-V4.1-Flash', is_free_now: true, until_ts: now + 7 * 86400e3, until_text: '2027-01-01 00:00', until_short: '01-01', hover: '',
              limit: { n: 5, median: 50.22, min: 44.07, max: 60.33 }, days_counted: 21, total_orig: 506.17, total_windows: 16, today_orig: 0, today_orig_ok: true, today_turns: 0, today_windows: 0, today_limit_hits: 0, yesterday_orig: 52.15,
              win: { pct: dsPct, remain_pct: 100 - dsPct, reset_ts: Math.floor(now / 1000) + 21 * 3600, reset_hm: '21:27', reset_pill: '21:27 重置', reset_full: '12-25 21:27', start_text: '12-24 21:27', remain_ms: 21 * 3600e3, remain_text: '21小时', orig: dsUsed, orig_text: dsUsed.toFixed(2), used: dsUsed, ocr_ok: true, est_total: Math.round(dsUsed * 100 / dsPct * 10) / 10, est_rem: Math.round(dsUsed * (100 - dsPct) / dsPct * 10) / 10, total: Math.round(dsUsed * 100 / dsPct * 10) / 10, window_hours: 24, window_hours_label: '24小时额度', turns: 2, paid: 0, is_hit: false, is_near: false },
              past_windows: [
                { reset_ts: Math.floor(now / 1000) - 50000, reset_hm: '21:13', reset_pill: '12-22 21:13 重置', reset_full: '12-22 21:13', start_text: '12-21 21:13', end_text: '12-22 21:13', span: '21:13–次日21:13', day: '2026-12-21', orig: 48.83, orig_ok: true, used: 48.83, total: 48.83, est_total: 48.83, max_pct: 100, window_hours_label: '24小时额度', hit: true, turns: 23, steps: 362, is_current: false },
                { reset_ts: Math.floor(now / 1000) - 150000, reset_hm: '19:01', reset_pill: '12-21 19:01 重置', reset_full: '12-21 19:01', start_text: '12-20 19:01', end_text: '12-21 19:01', span: '19:01–次日19:01', day: '2026-12-20', orig: 54.5, orig_ok: true, used: 54.5, total: 66.5, est_total: 66.5, max_pct: 82, window_hours_label: '24小时额度', hit: false, turns: 11, steps: 155, is_current: false },
              ],
              today_window_list: [] },
            { id: 'hy4.1-flash', name: 'Hy4.1 flash', is_free_now: true, until_ts: now + 38 * 86400e3, until_text: '2027-02-01 00:00', until_short: '02-01', hover: '', limit: null, days_counted: 0, total_orig: 0, total_windows: 0, today_orig: 0, today_orig_ok: true, today_turns: 0, today_windows: 0, today_limit_hits: 0, yesterday_orig: 0, win: null, past_windows: [], today_window_list: [] },
            { id: 'hy4flash-free', name: 'Hy4 flash', is_free_now: true, until_ts: now + 38 * 86400e3, until_text: '2027-02-01 00:00', until_short: '02-01', hover: '', limit: null, days_counted: 2, total_orig: 26.35, total_windows: 2, today_orig: 0, today_orig_ok: true, today_turns: 0, today_windows: 0, today_limit_hits: 0, yesterday_orig: 0, win: null, past_windows: [], today_window_list: [] },
          ],
          history_summary: { total_orig: 662.25, total_turns: 179, days_counted: 21, days_span: 21, first_day: '2026-12-01', last_day: '2026-12-25', truncated: false },
          history: [],
        });
        const mkCn = () => ({
          today_orig: 0, today_orig_ok: false, today_free_steps: 85, today_paid_free: 0, today_paid_other: 92.41, today_turns: 4,
          yesterday: { day: '2026-12-24', orig: 0, orig_ok: true, turns: 4, limit_hits: 0, models: [] },
          models: [{
            id: 'hy4.1-flash', name: 'Hy4.1 flash', is_free_now: true, until_ts: now + 38 * 86400e3, until_text: '2027-02-01 00:00', until_short: '02-01', hover: '12月1日–1月31日，每日赠送免费额度', limit: null, days_counted: 1, total_orig: 0, total_windows: 1, today_orig: 0, today_orig_ok: false, today_turns: 4, today_windows: 1, today_limit_hits: 0, yesterday_orig: 0,
            win: { pct: 16, remain_pct: 84, reset_ts: Math.floor(now / 1000) + 20 * 3600, reset_hm: '17:06', reset_pill: '17:06 重置', reset_full: '12-25 17:06', start_text: '12-24 17:06', remain_ms: 20 * 3600e3, remain_text: '20小时', orig: 0, orig_text: '—', used: null, ocr_ok: false, est_total: null, est_rem: null, total: null, window_hours: 24, window_hours_label: '24小时额度', turns: 4, paid: 0, is_hit: false, is_near: false },
            past_windows: [], today_window_list: [],
          }],
          history_summary: { total_orig: 0, total_turns: 4, days_counted: 1, days_span: 1, first_day: '2026-12-25', last_day: '2026-12-25', truncated: false },
          history: [],
        });
        const group = (appId, uid, fn) => {
          const uids = [...new Set(DATA.instances.filter(i => i.app === appId).map(i => i.quota?.user_id || uid))];
          const by = {};
          for (const u of uids) by[u] = fn(u);
          if (uids[0]) by[''] = by[uids[0]];
          return { current_uid: uids[0] || uid, by_uid: by };
        };
        return Promise.resolve({
          ok: true, generated_at: now, today: '2026-12-25', elapsed_ms: 25,
          apps: {
            'workbuddy-intl': group('workbuddy-intl', 'mock-ai-uid', (u) => (u === 'mock-ai-uid-2' ? mkAi(12.3, 10.0, 2.3, 20, 8, false) : mkAi(0, 52.15, 52.15, 100, 100, true))),
            'workbuddy': group('workbuddy', 'mock-cn-uid', mkCn),
          },
        });
      }
      if (cmd === 'set_settings') {
        const p = args.patch || {};
        for (const [sec, vals] of Object.entries(p)) {
          DATA.settings[sec] = { ...(DATA.settings[sec] || {}), ...vals };
        }
        return Promise.resolve(JSON.parse(JSON.stringify(DATA.settings)));
      }
      if (cmd === 'task_card') {
        DATA.card_status ||= {running:false};
        if (['show','close'].includes(args.op)) DATA.card_status.running = args.op === 'show';
        return Promise.resolve({...DATA.card_status});
      }
      if (cmd === 'set_autostart') {
        DATA.settings.general.autostart = args.enable;
        return Promise.resolve({ ok: true, msg: args.enable ? '已开启开机自启' : '已关闭开机自启' });
      }
      if (cmd === 'scan_inventory') {
        mockDiscovery.scanned_at = new Date().toISOString();
        return Promise.resolve({ ok: true, discovery: structuredClone(mockDiscovery) });
      }
      if (cmd === 'action' && args.payload?.action?.startsWith('discovery_')) {
        const { id, decision } = args.payload;
        const item = mockDiscovery.candidates.find(c => c.id === id);
        if (item) {
          item.decision = decision === 'reset' ? '' : decision;
          item.status = decision === 'include' ? 'recognized' : decision === 'exclude' ? 'excluded' : 'pending';
          mockDiscovery.products = mockDiscovery.products.filter(p => p.id !== id);
          if (decision === 'include') mockDiscovery.products.push(item);
        }
        return Promise.resolve(structuredClone(mockDiscovery));
      }
      if (cmd === 'get_key_plain') {
        for (const p of DATA.keys) {
          const k = (p.keys || []).find((x) => x.id === args.id);
          if (k) return Promise.resolve(k.key || '');
        }
        return Promise.resolve('');
      }
      if (cmd === 'get_meta') {
        return Promise.resolve({ token: 'sk-demo-xxxxxxxxxxxx', quota_url: '', quota_path: '', quota_headers: '{}', quota_adapter: 'openai' });
      }
      if (cmd === 'pick_exe') {
        return Promise.resolve({ ok: true, path: 'C:\\Apps\\Demo\\Demo.exe' });
      }
      if (cmd === 'add_app') {
        const exe = String(args.exe || '');
        const base = exe.split(/[\\/]/).pop() || '';
        const name = args.name || base.replace(/\.[^.]+$/, '');
        if (!base) return Promise.resolve({ ok: false, msg: `找不到这个文件：${exe}` });
        const id = `custom-${name.toLowerCase().replace(/\s/g, '')}`;
        if (!DATA.apps.some((a) => a.id === id)) {
          DATA.apps.push({ id, name, kind: 'electron', installed: true, swapped: '', swap_ok: true, custom: true });
        }
        return Promise.resolve({ ok: true, msg: `已加入「${name}」——识别为 Chromium 内核，可以多开隔离`, app: id });
      }
      if (cmd === 'remove_app') {
        if (!String(args.app).startsWith('custom-')) {
          return Promise.resolve({ ok: false, msg: '只有手动添加的程序能移除，自动发现的请用右键「隐藏此程序」' });
        }
        DATA.apps = DATA.apps.filter((a) => a.id !== args.app);
        return Promise.resolve({ ok: true, msg: '已从列表移除，账号目录原样保留' });
      }
      if (cmd === 'extensions_list') {
        // 形状照 extensions.rs 的 ExtItem：公共页只关心 common=true 的条目。
        // 技能造 12 条够验满页布局；插件/连接器/MCP 各一条，验标签页切换与空状态。
        const mk = (kind, name, extra = {}) => ({
          id: `common\u001f${kind}\u001f${name}`, host: 'common', hostName: '公共',
          hostKind: 'common', common: true, kind, name, version: '', source: '跨工具共享',
          enabled: true, quarantined: false, configBound: false, removable: false,
          installTime: Math.floor(now) - 86400, sizeBytes: 120000, hasBinaries: false,
          path: `D:\\AIHome\\.agents\\skills\\${name}`, detail: '', note: '', ...extra,
        });
        const items = [
          mk('skill', 'agent-sync', { detail: '多对话协同编译部署编排', sizeBytes: 35900 }),
          mk('skill', 'agent-cockpit-workflow', { detail: 'AgentCockpit 的开发与发布工作流' }),
          mk('skill', 'agent-collab', { detail: '跨 Agent 共享记忆与子 Agent 派工' }),
          mk('skill', 'unified-skill-management', { detail: '整理、归纳、汇总本机多个 Agent 的 Skill' }),
          mk('skill', 'workspace-hygiene', { detail: '一次性脚本与项目目录卫生' }),
          mk('skill', 'human-writing', { detail: '通用中文创作与改稿' }),
          mk('skill', 'easyunslop', { detail: '去除已有中英文文本中的 AI 味' }),
          mk('skill', 'gzh-design', { detail: '微信公众号文章排版引擎' }),
          mk('skill', 'deep-research', { detail: '13-agent 深度研究流水线' }),
          mk('skill', 'nature-figure', { detail: '投稿级科研配图', sizeBytes: 2_400_000 }),
          mk('skill', 'lark-base', { detail: '飞书多维表格操作' }),
          mk('skill', 'browser-act', { detail: '浏览器自动化 CLI' }),
          mk('plugin', 'shared-tools-demo', { source: '演示市场', version: '1.2.0' }),
          mk('connector', 'feishu-demo', { source: '演示市场', version: '0.9.1' }),
          mk('mcp', 'shared-mcp-demo', {
            path: 'D:\\AIHome\\.agents\\mcp.json', detail: 'http://127.0.0.1:3000/sse',
          }),
        ];
        return Promise.resolve({
          ok: true, items, hosts: ['公共'], scannedAt: Math.floor(now),
          warnings: [],
          hostKinds: {
            'antigravity': 'antigravity', 'antigravity-ide': 'antigravity',
            'claude': 'claude', 'codex': 'codex',
            'workbuddy': 'workbuddy', 'workbuddy-intl': 'workbuddy',
            'cursor': 'vscode', 'windsurf': 'vscode', 'zed': 'vscode', 'kiro': 'vscode',
          },
        });
      }
      if (cmd === 'extensions_action') {
        return Promise.resolve({ ok: true, msg: '演示模式：扩展操作未实际执行' });
      }
      if (cmd === 'action' && (args.payload || {}).action === 'refresh_all') {
        // 真后端是起后台任务 + 4 秒轮询进度；mock 里直接给一份"刚跑完"的，形状保持一致
        DATA.alljob = {
          running: false, done: DATA.instances.length, total: DATA.instances.length,
          current: '', ok: DATA.instances.length, fail: 0,
          started_at: Date.now() / 1000 - 40, finished_at: Date.now() / 1000,
          log: [],
        };
        return Promise.resolve({ ok: true, started: true, msg: '已经开始逐个读各账号的额度（演示数据）' });
      }
      if (cmd === 'action' && /^checkin_(view|refresh)$/.test((args.payload || {}).action || '')) {
        const today = new Date().toISOString().slice(0, 10);
        const items = JSON.parse(JSON.stringify(CI_ITEMS)).map((x) => {
          x.today = today; x.hour = new Date().getHours(); return x;
        });
        return Promise.resolve({
          ok: true, items, fetched_at: Date.now() / 1000,
          state: { done: { workbuddy: today },
            pending: DATA.checkin.state.pending, arrived: DATA.checkin.state.arrived,
            // 用同一份多天日志，别在这里再造一条——两处不一致的话筛出来的条数对不上
            log: DATA.checkin.state.log },
        });
      }
      if (cmd === 'action' && (args.payload || {}).action === 'checkin_claim') {
        return Promise.resolve({ ok: true, result: { claimed: true, already: false,
          credit: 100, message: '已领到（演示数据）', today: new Date().toISOString().slice(0, 10) } });
      }
      if (cmd === 'action' && (args.payload || {}).action === 'checkin_auto') {
        const p = args.payload || {};
        DATA.settings.checkin = { ...DATA.settings.checkin,
          ...(p.enabled === undefined ? {} : { enabled: p.enabled }),
          ...(p.auto ? { auto: p.auto } : {}),
          ...(p.window_minutes === undefined ? {} : { window_minutes: p.window_minutes }),
          ...(p.window_start === undefined ? {} : { window_start: p.window_start }),
          ...(p.window_end === undefined ? {} : { window_end: p.window_end }) };
        return Promise.resolve({ ok: true, msg: '已保存（演示数据）' });
      }
      if (cmd === 'action' && args.payload?.action === 'auth_switch') {
        const p = args.payload;
        const a = DATA.apps.find((x) => x.id === p.app) || {};
        const i = DATA.instances.find((x) => x.app === p.app && x.name === p.name);
        if (!i || !i.auth_pack) {
          return Promise.resolve({ ok: false, msg: `「${p.name}」还没存过登录态，切不过去。` });
        }
        const cur = DATA.instances.find((x) => x.app === p.app && x.logged_in);
        if (cur) { cur.logged_in = false; cur.running = false; cur.procs = 0; }
        i.logged_in = true;
        if (i.auth_pack) i.auth_pack.at = Date.now() / 1000;
        const mv = ((a.machine || {}).value) || {};
        mv.account = i.auth_pack.account; mv.user_id = i.auth_pack.user_id;
        return Promise.resolve({
          ok: true,
          msg: `已切到「${p.name}」：收下了「${cur ? cur.name : '当前号'}」的登录态 → 结束客户端（8 个进程）`
            + ` → 写回目标登录态 → 重新打开。\n原来那份备份在 ~/.agent-cockpit/backups/auth/${p.app}-1760000000，随时能切回来。`,
        });
      }
      if (cmd === 'action' && args.payload?.action === 'swap_set') {
        const p = args.payload;
        const a = DATA.apps.find((x) => x.id === p.app) || {};
        // 共用一份档案：后端把"这次什么都没换"如实说回来（noop），界面不许再去关程序
        if (a.shared_profile) {
          return Promise.resolve({
            ok: true, noop: true, need_force: false,
            msg: `${a.name} 的所有账号共用这一份档案，切到「${p.name}」在磁盘上没有东西要换。\n`
              + '真正的切换在客户端里做：退出登录，再登这个号。',
          });
        }
        if (p.force) return Promise.resolve({ ok: true, msg: `已换号：${a.name} → 「${p.name}」（演示）` });
        // 真被进程挡住时后端给结构化 need_force，前端据此摆「结束进程并换号」
        return Promise.resolve({
          ok: false, need_force: true,
          msg: 'C:\\Users\\x\\AppData\\Roaming\\com.qoder.app.stable 现在被这些进程占着：qoder.exe（PID 4108）。\n'
            + '它们没有窗口但在后台驻留（换号、改名都会被挡住）。确认后驾驶舱可以替你结束这些进程再换号。',
        });
      }
      if (cmd === 'action') {
        const p = args.payload || {};
        // 远程控制页（侧栏一级入口）预览用：开关、配对码、设备、审计都给一份假数据
        if (p.action === 'remote_view') {
          return Promise.resolve({ ok: true, view: {
            enabled: true, url: 'http://192.168.1.7:8790', port: 8790, idle_off_h: 2,
            pair: {
              url: 'http://192.168.1.7:8790/#t=884213', code: '884213', expires_in: 540,
              qr_svg: '<svg xmlns="http://www.w3.org/2000/svg" width="190" height="190">'
                + '<rect width="190" height="190" fill="#fff"/>'
                + '<rect x="14" y="14" width="44" height="44" fill="none" stroke="#333" stroke-width="6"/>'
                + '<rect x="132" y="14" width="44" height="44" fill="none" stroke="#333" stroke-width="6"/>'
                + '<rect x="14" y="132" width="44" height="44" fill="none" stroke="#333" stroke-width="6"/>'
                + '<text x="95" y="104" font-size="12" text-anchor="middle" fill="#999">QR 预览</text></svg>',
            },
            devices: [{ id: 'd1', name: 'Pixel 8', created_at: Date.now() / 1000 - 3600, last_seen_ago: 120 }],
            audit: [
              { t: '13:20:11', ev: 'pair', ip: '192.168.1.9', d: 'Pixel 8' },
              { t: '13:24:02', ev: 'quota', ip: '192.168.1.9', d: '' },
            ],
          } });
        }
        if (p.action === 'remote_enable' || p.action === 'remote_disable' || p.action === 'remote_code') {
          return Promise.resolve({ ok: true, msg: '预览模式：已更新（假数据）' });
        }
        if (p.action === 'remote_device_revoke') {
          return Promise.resolve({ ok: true, msg: '预览模式：已吊销（假数据）' });
        }
        if (p.action === 'qproxy_oneclick') {
          return Promise.resolve({ ok: true, msg: '1 个账号加入上游组，反代已启动 127.0.0.1:8788', result: { key: 'ac-6fb2190a555491fa4d88ab2d52908155' } });
        }
        if (p.action === 'wproxy_oneclick') {
          return Promise.resolve({ ok: true, msg: '2 个账号加入上游组，反代已启动 127.0.0.1:8788', result: { key: 'ac-b5231c9a4a9f7fce15a0792926f44560' } });
        }
        if (p.action === 'trae_oneclick') {
          return Promise.resolve({ ok: true, msg: '1 个账号加入上游组，反代已启动 127.0.0.1:8788', result: { key: 'ac-8fc2e2a75fbe491b9ee9d51b6f3a1d3e' } });
        }
        if (p.action === 'opencode_models') {
          return Promise.resolve({ ok: true, msg: '读到 3 个模型', result: {
            ok: true, base_url: 'http://127.0.0.1:8211/v1', count: 3,
            models: [{ id: 'glm-5.3-flash-free' }, { id: 'deepseek-v4.1-flash-free' }, { id: 'mimo-v2.6-flash-free' }],
          } });
        }
        if (p.action === 'opencode_test') {
          return Promise.resolve({ ok: true, msg: 'hi', result: { ok: true, ms: 123, model: p.model, content: 'hi', usage: { total_tokens: 12 } } });
        }
        if (p.action === 'qproxy_probe') {
          return Promise.resolve({ ok: true, msg: '可推理', result: { ok: true, latency_ms: 321, model_used: p.model, detail: '{"choices":[{"message":{"content":"hi"}}]}' } });
        }
        if (p.action === 'wproxy_test') {
          return Promise.resolve({ ok: true, msg: 'hi', result: { ok: true, ms: 456, model_used: p.model, content: 'hi', usage: { credit: 0 } } });
        }
        if (p.action === 'trae_probe') {
          return Promise.resolve({ ok: true, msg: 'ok', result: { ok: true, elapsed_ms: 222, provider: p.model } });
        }
        if (p.action === 'wproxy_allow_paid') {
          DATA.proxy.wbproxy.guardrails.allow_paid = !!p.value;
          (DATA.proxy.wbproxy.models || []).forEach((m) => { m.allow_paid = !!p.value; });
          return Promise.resolve({ ok: true, msg: '已保存' });
        }
        if (p.action === 'proxy_dist_reveal') {
          return Promise.resolve({ ok: true, msg: 'ac-3f2a1111222233334444555566669c41' });
        }
        if (p.action === 'proxy_source_toggle') {
          const off = DATA.proxy.sources_off || (DATA.proxy.sources_off = []);
          const i = off.indexOf(p.src);
          if (i >= 0) off.splice(i, 1); else off.push(p.src);
          for (const m of (DATA.proxy.members?.instances || [])) m.off = off.includes(m.src);
          for (const m of (DATA.proxy.members?.keys || [])) m.off = off.includes(m.src);
          return Promise.resolve({ ok: true, msg: i >= 0 ? '已启用来源' : '已停用来源' });
        }
        if (p.action === 'proxy_members') {
          return Promise.resolve({ ok: true, msg: JSON.stringify({ members: DATA.proxy.members }) });
        }
        if (p.action === 'proxy_providers') {
          return Promise.resolve({ ok: true, msg: JSON.stringify({ providers: mockProviderRows() }) });
        }
        if (p.action === 'proxy_provider_upsert') {
          const item = p.item || {};
          const member = [...DATA.proxy.members.instances, ...DATA.proxy.members.keys].find(m => m.src === item.src);
          if (!member || member.has_token === false || member.supported === false || !item.name?.trim())
            return Promise.resolve({ ok: false, msg: '请选择可用来源并填写供应商名称' });
          DATA.proxy.provider_names ||= {};
          DATA.proxy.provider_names[item.src] = item.name.trim();
          mockProviderFlag('providers_removed', item.src, false);
          mockProviderFlag('sources_off', item.src, false);
          mockProviderPool(mockProviderRows().find(row => row.src === item.src));
          return Promise.resolve({ ok: true, msg: '已添加供应商' });
        }
        if (p.action === 'proxy_provider_delete') {
          const row = mockProviderRows().find(row => row.id === p.id);
          if (!row) return Promise.resolve({ ok: false, msg: '没找到这个供应商' });
          mockProviderFlag('providers_removed', row.src, true);
          mockProviderFlag('sources_off', row.src, true);
          const pool = DATA.proxy.pools.find(pool => pool.id === p.id);
          if (pool) pool.enabled = false;
          return Promise.resolve({ ok: true, msg: '已删除供应商' });
        }
        if (['proxy_provider_set_enabled', 'proxy_provider_toggle'].includes(p.action)) {
          const row = mockProviderRows().find(row => row.id === p.id);
          if (!row) return Promise.resolve({ ok: false, msg: '没找到这个供应商' });
          const enabled = p.action === 'proxy_provider_toggle' ? row.off : p.enabled;
          if (enabled && (!row.has_token || !row.supported))
            return Promise.resolve({ ok: false, msg: row.availability_reason || '来源尚未就绪' });
          mockProviderFlag('sources_off', row.src, !enabled);
          if (enabled) mockProviderPool(row);
          return Promise.resolve({ ok: true, msg: enabled ? '已启用供应商' : '已停用供应商' });
        }
        if (p.action === 'proxy_provider_save') return Promise.resolve({ ok: true, msg: '已保存供应商' });
        if (p.action === 'proxy_dist_create') {
          const key = 'ac-' + Math.random().toString(16).slice(2).padEnd(32, '0').slice(0, 32);
          DATA.proxy.dist.push({ id: 'dk-' + Date.now(), name: p.item.name, masked: `${key.slice(0, 6)}••••${key.slice(-4)}`, pools: p.item.pools || [], enabled: true, calls: 0, last_used: 0 });
          return Promise.resolve({ ok: true, msg: `已生成接入密钥 ${key}` });
        }
        if (p.action === 'proxy_dist_update') {
          const row = DATA.proxy.dist.find(row => row.id === p.item.id);
          if (!row) return Promise.resolve({ ok: false, msg: '没找到接入密钥' });
          Object.assign(row, { name: p.item.name, enabled: p.item.enabled, pools: [...p.item.pools] });
          return Promise.resolve({ ok: true, msg: '已保存接入密钥' });
        }
        if (['proxy_dist_toggle', 'proxy_dist_delete', 'proxy_pool_upsert', 'proxy_pool_delete'].includes(p.action)) {
          return Promise.resolve({ ok: true, msg: '已保存' });
        }
      }
      if (cmd === 'action' && args.payload?.action === 'key_probe_models') {
        return Promise.resolve({ ok: true, msg: '拉到 7 个模型（演示数据）',
          models: ['gpt-5.5', 'gpt-5.5-mini', 'claude-opus-4-6', 'claude-sonnet-4-6',
            'deepseek-v4', 'glm-5', 'kimi-k3'] });
      }
      // 站点内批量管理（勾选 / 全选 / 改属性 / 移动 / 删除）——演示数据下也要能点通，
      // 否则前端那条路一改就没人验证得到（2026-10-17 加的）
      if (cmd === 'action' && args.payload?.action === 'key_dedup_scan') {
        const site = (DATA.keys || [])[0] || { id: 'p-longcat', name: 'LongCat' };
        const ks = (site.keys || []).slice(0, 4);
        const groups = ks.length >= 3 ? [{
          masked: ks[0].masked || 'sk-ws••••nBzS',
          site_name: site.name, count: ks.length,
          entries: ks.map((k, i) => ({
            site: site.id, site_name: site.name, id: k.id, label: k.label || `用途${i + 1}`,
            masked: k.masked, days_left: k.days_left, last_status: k.last_status,
            use_in_proxy: k.use_in_proxy,
          })),
        }] : [];
        return Promise.resolve({ ok: true, locked: false, groups });
      }
      if (cmd === 'action' && args.payload?.action === 'site_reorder') {
        // 演示数据下也真换顺序，load() 回来能看见
        const order = args.payload.order || [];
        const rest = (DATA.keys || []).slice();
        const out = [];
        for (const id of order) {
          const i = rest.findIndex((x) => x.id === id);
          if (i >= 0) out.push(rest.splice(i, 1)[0]);
        }
        DATA.keys = out.concat(rest);
        return Promise.resolve({ ok: true, msg: `已按新顺序保存 ${DATA.keys.length} 个站点（演示数据）` });
      }
      if (cmd === 'action' && args.payload?.action === 'key_reorder') {
        const p = (DATA.keys || []).find((x) => x.id === args.payload.site);
        if (!p) return Promise.resolve({ ok: false, msg: '没找到这个站点（演示数据）' });
        const order = args.payload.order || [];
        const rest = (p.keys || []).slice();
        const out = [];
        for (const id of order) {
          const i = rest.findIndex((x) => x.id === id);
          if (i >= 0) out.push(rest.splice(i, 1)[0]);
        }
        p.keys = out.concat(rest);
        return Promise.resolve({ ok: true, msg: `「${p.name || '站点'}」里 ${p.keys.length} 条密钥已按新顺序保存（演示数据）` });
      }
      if (cmd === 'action' && (args.payload?.action === 'key_batch_update'
        || args.payload?.action === 'key_batch_move'
        || args.payload?.action === 'key_delete_batch'
        || args.payload?.action === 'key_test')) {
        const p = args.payload || {};
        const n = (p.ids || []).length || 1;
        return Promise.resolve({
          ok: true,
          msg: p.action === 'key_batch_move' ? `已挪过去 ${n} 条（演示数据）`
            : p.action === 'key_batch_update' ? `已改 ${n} 条（演示数据）`
              : p.action === 'key_delete_batch' ? `已删除 ${n} 条（演示数据）`
                : '可用（演示数据）',
        });
      }
      if (cmd === 'action' && args.payload?.action === 'key_upsert') {
        // 真后端会回最终站点 id（同名/同站族会并站），界面靠它接着往下走
        return Promise.resolve({ ok: true, msg: '已保存站点与 key（演示数据）',
          site: 'p-demo' });
      }
      if (cmd === 'action' && args.payload?.action === 'seed_sources') {
        // 向导「数据来源」那一步：有哪些档案、分别是谁在用（只给路径和体积人认不出来）
        const id = args.payload.app;
        return Promise.resolve({
          ok: true, recommend: id === 'zcode' ? 'adopt' : 'copy',
          default_claimed_by: id === 'qoder-cn' ? 'demo_account_a' : '',
          recommend_from: id === 'zcode'
            ? 'C:\\Users\\Example\\.zcode.cockpit-original'
            : 'C:\\Users\\Example\\.agent-cockpit\\instances\\zcode\\账号1',
          sources: [
            { origin: 'adopt', kind: 'profile', title: '你一直在用的那份', label: '本机的原有档案',
              path: 'C:\\Users\\Example\\.zcode.cockpit-original',
              junction: false, has_data: true, mb: 268,
              facts: { who: 'demo_account_d', last_used: '2026-10-11 13:22', files: 1842, is_default: true, claimed_by: id === 'qoder-cn' ? 'demo_account_a' : '' },
              note: '程序现在打开的就是这一份' },
            { origin: 'copy', kind: 'instance', title: '账号「账号1」', label: '已有账号「账号1」', name: '账号1',
              path: 'C:\\Users\\Example\\.agent-cockpit\\instances\\zcode\\账号1',
              junction: false, has_data: true, mb: 12,
              facts: { who: '', last_used: '2026-10-06 21:04', files: 96, is_default: false, claimed_by: '账号1' },
              note: '复制一份过来：对话与记忆都带过来，它本身不动' },
          ],
        });
      }
      if (cmd === 'action' && args.payload?.action === 'machine_login') {
        return Promise.resolve({
          ok: true, account: 'demo_account_b', user_id: '00000000-0000-4000-8000-000000000002',
          user_type: 'personal_standard', left: 1200, total: 2000, expires_on: '未给出',
          source: 'server', stale: false, live_error: '',
          auth_from: 'C:\\Users\\Example\\AppData\\Roaming\\com.qodercn.app.stable\\auth.v1.dat',
          portions: [
            { label: '主额度', left: 0, total: 0, expires_on: '无限期', category: '套餐基础积分' },
            { label: '平台奖励积分·平台赠送', left: 1200, total: 2000, expires_on: '2026-10-24 21:13', category: '平台奖励积分' },
          ],
        });
      }
      if (cmd === 'action' && args.payload?.action === 'quota_refresh') {
        // 后端这一条自己挑层：官网逐包（唯一给得出每包各自到期的）→ 读不到才退服务端/本机。
        // 演两条路：qoder-cn 有这个号的官网会话，其它产品还没登过——要看的就是那句"缺了哪一层"
        if (args.payload.app === 'qoder-cn') {
          return Promise.resolve({
            ok: true, source: 'web',
            msg: '官网读数已刷新：剩 1200 / 共 2000 积分，已用 800 · 逐包 4 笔（最早 2026-10-22 09:30 作废）\n'
              + '套餐：体验版 · 每日消耗 371 天',
          });
        }
        return Promise.resolve({
          ok: true, source: 'server', need_login: true, detail_error: '这个号的官网会话还没登录',
          msg: '读到「demo_account_c」：剩 4194.84 / 4943 credits，到期 未给出\n\n'
            + '这一轮的逐包额度和各自的到期时间没读到：这个号的官网会话还没登录\n'
            + '点「去登录」，在弹出的窗口里登这个号的阿里云账号（只登一次），之后每次刷新都直接补齐。',
        });
      }
      if (cmd === 'action' && args.payload?.action === 'web_fetch') {
        // 官网 usage 接口的形状（合成样例，截两笔）
        return Promise.resolve({
          ok: true,
          data: {
            ok: true, user_id: '00000000-0000-4000-8000-000000000002', account: 'demo_account_b',
            plan: 'PLAN_TIER_FREE', plan_name: '体验版', plan_expire: '无限期',
            left: 1200, total: 2000, used: 800, quota_key: 'big_model_credits',
            page: 'https://qoder.com.cn/account/usage',
            groups: [
              { name: '套餐基础积分', unit: 'credits', left: 0, total: 0, used: 0, n: 1,
                items: [{ label: '套餐额度', pool: '套餐基础积分', detail: 'PLAN', left: 0, total: 0, used: 0, expires_on: '未给出', unit: 'credits', status: 'ACTIVE' }] },
              { name: '平台奖励积分', unit: 'credits', left: 1200, total: 1800, used: 600, n: 2,
                items: [
                  { label: '平台赠送', pool: '平台奖励积分', detail: 'RESOURCE_PACKAGE_SOURCE_BONUS', left: 51, total: 100, used: 49, expires_on: '2026-10-24 21:13', unit: 'credits', status: 'ACTIVE' },
                  { label: '平台赠送', pool: '平台奖励积分', detail: 'RESOURCE_PACKAGE_SOURCE_BONUS', left: 100, total: 100, used: 0, expires_on: '2026-11-10 13:13', unit: 'credits', status: 'ACTIVE' },
                ] },
              { name: '购买积分', unit: 'credits', left: 0, total: 200, used: 200, n: 1,
                items: [{ label: '购买', pool: '购买积分', detail: 'RESOURCE_PACKAGE_SOURCE_PURCHASE', left: 0, total: 200, used: 200, expires_on: '2026-10-22 09:30', unit: 'credits', status: 'ACTIVE' }] },
            ],
            portions: [
              { label: '套餐基础积分·套餐额度', left: 0, total: 0, used: 0, expires_on: '未给出', category: '套餐基础积分', unit: 'credits' },
              { label: '平台奖励积分·平台赠送', left: 51, total: 100, used: 49, expires_on: '2026-10-24 21:13', category: '平台奖励积分', unit: 'credits' },
              { label: '平台奖励积分·平台赠送', left: 100, total: 100, used: 0, expires_on: '2026-11-10 13:13', category: '平台奖励积分', unit: 'credits' },
              { label: '购买积分·购买', left: 0, total: 200, used: 200, expires_on: '2026-10-22 09:30', category: '购买积分', unit: 'credits' },
            ],
          },
        });
      }
      if (cmd === 'action' && args.payload?.action === 'web_login') {
        return Promise.resolve({ ok: true, msg: '已打开官网登录窗口（演示数据）' });
      }
      if (cmd === 'action' && args.payload?.action === 'new_instance') {
        return Promise.resolve({ ok: true, origin: args.payload.origin || 'auto',
          msg: `已新建 ${args.payload.app}「${args.payload.name}」。演示数据` });
      }
      if (cmd === 'action' && args.payload?.action === 'proxy_models_list') {
        // 形状照 proxy.rs::models_payload：id 一律带 Agent 前缀，逐模型实测挂在 calls/ok/fail 上
        const g = (owner, ids) => ({
          owner, count: ids.length,
          models: ids.map(([id, st]) => ({
            id: `${owner}/${id}`, object: 'model', owned_by: owner, name: id, context_window: 200000,
            tools: id.includes('pro') ? true : undefined,
            reasoning: id.includes('pro') ? true : undefined,
            credits: owner === 'workbuddy' ? 'x0.00' : undefined,
            ...(st ? st : {}),
          })),
        });
        const groups = [
          g('trae', [['glm-5.3-flash'], ['dmodel'], ['deepseek-v4-pro', { calls: 23, ok: 23, fail: 0 }]]),
          g('workbuddy', [['hy3', { calls: 8, ok: 8, fail: 0 }], ['glm-4.7-flash', { calls: 5, ok: 4, fail: 1 }]]),
          g('qoder', [['dfmodel'], ['qmodel_38max', { calls: 31, ok: 29, fail: 2 }]]),
          g('astudio', [['xopglm52', { calls: 4, ok: 4, fail: 0 }], ['spark-x2.6-4b']]),
        ];
        return Promise.resolve({
          ok: true,
          msg: JSON.stringify({ groups, count: groups.reduce((n, x) => n + x.count, 0) }),
        });
      }
      const msg = `${args.payload?.action ?? cmd} → ${args.payload?.name ?? args.payload?.app ?? ''}`;
      return Promise.resolve({ ok: true, msg });
    },
  },
  app: {
    getVersion() { return Promise.resolve('2.1.7'); },
  },
  window: {
    getCurrentWindow() {
      return {
        setTitle(t) { document.title = t; return Promise.resolve(); },
        hide() { return Promise.resolve(); },
        show() { return Promise.resolve(); },
        minimize() { return Promise.resolve(); },
        toggleMaximize() { return Promise.resolve(); },
        isMaximized() { return Promise.resolve(false); },
        onResized() { return Promise.resolve(() => {}); },
        setFocus() { return Promise.resolve(); },
        onCloseRequested() { return Promise.resolve(() => {}); },
      };
    },
  },
};

const baseInvoke = window.__TAURI__.core.invoke;
const gatewayInvoke = (cmd, args = {}) => {
  {
    const argsValue = args;
    if (cmd === 'client_gateway') {
      const op = args.op;
      const app = args.app;
      if (op === 'status') return Promise.resolve({ supported: app !== 'unsupported', managed: false, connected: false });
      if (op === 'models') {
        const details = [
          { id: 'mock/vision', owned_by: 'mock', native_vision: true, native_image_transport: true, context_window: 1000000, max_output_tokens: 64000 },
          { id: 'mock/text', owned_by: 'mock', native_vision: false, native_image_transport: false, vision_model: 'mock/vision' },
        ];
        return Promise.resolve({ models: details.map((row) => row.id), details, policies: DATA.proxy.mockPolicies || {} });
      }
      if (op === 'save_policy') {
        DATA.proxy.mockPolicies ||= {};
        DATA.proxy.mockPolicies[args.model] = args.policy || {};
        return Promise.resolve({ ok: true });
      }
      if (op === 'provider_info') return Promise.resolve({
        rule: { concurrency: 0, accounts: 0, rpm: 0, queue_limit: 0, queue_wait: 0, fallbacks: [], order: 'listed', multiplier: null, free: false, periods: [] },
        price: null, groups: [], effective: null,
        summary: { requests: 0, priced: 0, usd: 0, missing_usage: 0, missing_price: 0 },
      });
      if (op === 'save_provider') return Promise.resolve({ ok: true });
      return Promise.resolve({ ok: true });
    }
    return baseInvoke(cmd, args);
  }
};
window.__TAURI__.core.invoke = gatewayInvoke;
window.invoke = gatewayInvoke;
