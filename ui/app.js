/* Agent 驾驶舱 · 前端逻辑
 * 与 Rust 后端通过 Tauri invoke 通信；无内联脚本、无 innerHTML 注入（DOM 全用 el() 构建）。
 * 三个视图：账号库 / 密钥管理 / 帮助。添加账号走向导，多开能力由后端实测决定。
 */
const $ = (id) => document.getElementById(id);
let invoke = () => Promise.reject(new Error('bridge 未就绪'));
let win = { setTitle() {}, hide() {}, onCloseRequested: () => Promise.resolve() };
const S = {
  // 落地页是首页，不是"第一个 Agent"——一进来就先看清今天要处理什么
  data: null, cur: null, view: 'home', busy: false,
  wizard: null, tour: null, detail: null, keysSoonOnly: false,
  perkForm: null,
  keysOpen: {}, keyNavSite: '',
  checkinSeen: {},    // 已经弹过提示的"积分到账"通知 id（本会话内不重复弹）
  // 签到页「产品 → 账号」两级的折叠状态：product → true 表示这家收起来了（默认全展开）
  ciFold: {},
  // 已经点过「登录并领取」、正在等客户端登录的行（键 = 产品|账号）→ 点下去的时间戳。
  // 界面上这一行会变成「等待登录…」，后台每 5 秒回来看一眼、能领就领掉。
  ciWait: {},
  // API 页勾选中的 key（键 = 站点id|keyid）。站点内批量操作全靠它。
  keySel: null,
  // 签到页领取日志的时间范围：today / yesterday / d7 / d30 / all（默认只看今天）
  ciLogRange: 'today',
  // 领取日志的表头筛选（WPS 打勾清单那意思）：三个都是数组，[] = 不筛，
  // 勾几个筛几个（她 2026-11-08 要的多选）
  ciLogDay: [],    // 具体哪几天（表头「时间」列的筛选）
  ciLogKind: [],   // 日志类型：签到成功 / 积分到账 / 已签未到 / 没领成 …
  ciLogWho: [],    // Agent · 账号
  // 模型反代：每个 Agent 选中的模型 / 最近一次测试结果
  agentPx: {},
  // 最近一次从哪个 Agent 面板开启反代：顶栏「反代 :8788」点击时回到那一页。
  // 落在 localStorage：重启后「上次是谁开的」还在，别让顶栏跳转每次开机都失忆回总页。
  proxyApp: localStorage.getItem('cockpit-proxy-app') || '',
  // 模型反代全局页：OpenCode 本地桥的模型与测试结果
  proxyPage: { bridge: null, bridgeLoading: false, bridgeModel: '', bridgeTest: null, bridgeTesting: false,
    models: null, modelsLoading: false },
  // 一键接入向导：选 Agent → 登录 → 选模型 → 接通
  guide: { app: '', phase: '', userPicked: false, busy: false, result: null, error: '' },
};
let keyTools = null; // 独立的紧凑分组目录与单次检测，初始化时加载。
let discoveryReview = null; // 本机程序候选审核，不把未知软件静默过滤。
let expiryAlerts = null;

/* ---------------- 外观：主题/密度/字号都来自设置页，不再占顶栏 ---------------- */
const navDrag = { active: false };
// 侧栏正在被拖动的 Agent 的 id：非空时 renderNav 不重建列表（重建会把这次拖动掐断）
let appDrag = null;
const narrowNav = matchMedia('(max-width: 760px)');
/* 侧栏收成图标条：窗口窄是自动的，用户点过 «/» 之后就以手动为准（null = 还没手动决定） */
function railOn(a = {}) {
  const manual = a.nav_collapsed === true || a.nav_collapsed === false ? a.nav_collapsed : null;
  return manual ?? narrowNav.matches;
}
function applyRail(rail) {
  document.documentElement.classList.toggle('rail', rail);
  const b = $('btn-nav-toggle');
  if (!b) return;
  b.setAttribute('aria-expanded', String(!rail));
  b.setAttribute('aria-label', rail ? '展开导航栏' : '收起导航栏');
  b.title = rail ? '展开导航栏（Ctrl+B）' : '收起导航栏（Ctrl+B）';
}
function applyAppearance(a = {}) {
  const pref = a.theme || 'dark';
  const resolved = pref === 'system'
    ? (matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark')
    : pref;
  document.documentElement.dataset.theme = resolved;
  $('sessions-frame')?.contentWindow?.postMessage({type: 'cockpit-theme', theme: resolved}, '*');
  document.documentElement.dataset.density = a.density === 'compact' ? 'compact' : 'comfortable';
  document.body.style.zoom = String((a.font_scale || 100) / 100);
  if (!navDrag.active) {
    document.documentElement.style.setProperty('--nav-w-user', `${navWidth(a.nav_w)}px`);
  }
  applyRail(railOn(a));
  applyBrand(a);
}
const NAV_MIN = 170, NAV_MAX = 460, NAV_DEFAULT = 248;
function navWidth(v) {
  const n = Number(v);
  return Number.isFinite(n) ? Math.round(Math.min(NAV_MAX, Math.max(NAV_MIN, n))) : NAV_DEFAULT;
}
/* 左下角「管理」那一截现在是**固定高度**：正好装下它那 5 个菜单项，跟窗口多大没关系，
   也不再能拖（她 2026-10-18："不要可以上下滑动了，不管窗口多大都固定这个大小"）。
   原先那套「拖横线 + 把高度折成窗口比例存起来」整段删掉：它只有 5 条菜单，
   拖出来的高度除了空白没别的用处，而比例存法在最大化/还原时还会让这一截忽高忽低。
   现在高度只由内容决定（.side-fixed flex:0 0 auto，#viewlist 不限高），
   字号调大时它跟着变高——那是内容变了，不是窗口变了。 */
matchMedia('(prefers-color-scheme: light)').addEventListener('change', () => {
  if (S.data) applyAppearance(S.data.settings?.appearance);
});
narrowNav.addEventListener('change', () => {
  if (S.data) applyRail(railOn(S.data.settings?.appearance));
});

/* ---------------- DOM 助手 ---------------- */
function el(tag, attrs = {}, ...kids) {
  const n = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === null || v === undefined || v === false) continue;
    if (k === 'class') n.className = v;
    else if (k === 'aria') Object.entries(v).forEach(([a, b]) => n.setAttribute(`aria-${a}`, b));
    else if (typeof v === 'object') Object.entries(v).forEach(([a, b]) => n.setAttribute(`${k}-${a}`, b));
    else n[k] = v;
  }
  for (const kid of kids.flat()) {
    if (kid === null || kid === undefined || kid === false) continue;
    n.appendChild(typeof kid === 'object' ? kid : document.createTextNode(String(kid)));
  }
  return n;
}
function btn(label, cls, handler, title) {
  const b = el('button', { class: `btn ${cls || ''}`.trim(), title }, label);
  b.addEventListener('click', handler);
  return b;
}
/* 隐蔽提示：统一走设置里那套 ? 气泡（qhelp / #qtip），不再另造一层 */
function ihelp(tip) { return qhelp(tip); }
/* key 行的行内图标按钮（照 LongCat 的 API Keys 那种）：图标一眼认出，
   悬停有 tooltip 说清是什么；删除一直是红的。SVG 内联，不赌字体里有没有这个字形 */
const ACT_ICONS = {
  test: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.5 8h3l2-5.5 3 11 2-5.5h3"/></svg>',
  // 「请求」：纸飞机，比对话气泡更贴「发一条出去」
  chat: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M14.2 1.8 1.8 6.9l4.6 1.7 1.7 4.6 6.1-11.4z"/><path d="M6.4 8.6 14.2 1.8"/></svg>',
  edit: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M10.7 2.3a1.55 1.55 0 0 1 2.2 2.2L5.5 11.9l-3 .8.8-3 7.4-7.4z"/><path d="M2.5 14.4h5.2"/></svg>',
  copy: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="5.6" y="5.6" width="7.9" height="7.9" rx="1.6"/><path d="M10.4 3.6v-.1A1.9 1.9 0 0 0 8.5 1.6H3.7a1.9 1.9 0 0 0-1.9 1.9v4.8a1.9 1.9 0 0 0 1.9 1.9h.1"/></svg>',
  eye: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.5 8s2.4-4.5 6.5-4.5S14.5 8 14.5 8 12.1 12.5 8 12.5 1.5 8 1.5 8z"/><circle cx="8" cy="8" r="2"/></svg>',
  plug: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M6.7 9.3l2.6-2.6"/><path d="M7.7 4.2l1.1-1.1a2.55 2.55 0 0 1 3.6 3.6l-1.1 1.1"/><path d="M8.3 11.8l-1.1 1.1a2.55 2.55 0 0 1-3.6-3.6l1.1-1.1"/></svg>',
  trash: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.5 4.3h11"/><path d="M6.3 4.3V3.2a1.1 1.1 0 0 1 1.1-1.1h1.2a1.1 1.1 0 0 1 1.1 1.1v1.1"/><path d="M4.2 4.3l.6 8.3a1.2 1.2 0 0 0 1.2 1.1h4a1.2 1.2 0 0 0 1.2-1.1l.6-8.3"/></svg>',
};
/* 行内两个入口：测试看模型目录给不给看，请求才真发一次对话。
   两者结论不同（有的站 /models 谁问都给，坏 key 也显示"可用"），
   所以不能合成一个——她 2026-11-21 明确要求分开。
   「测试」2026-12-06 起是一键的：不弹窗、不选接入点/模型，直接问默认接入点。 */
function keyActTd(site, k) {
  return el('td', { class: 'acts', data: { kat: keySelSig(site.id, k.id) } },
    iconBtn('test', () => keyTools.testNow(site, k),
      '测试：直接向默认接入点读一次模型目录，结果写在行上'),
    iconBtn('chat', () => keyTools.openProbe(site, { key: k, mode: 'chat' }),
      '请求：固定这把密钥，真发一条最小对话（只回 1 个字），验证上游认不认它'),
    iconBtn('edit', () => openKeyModal(site, k),
      '编辑：名称、来源、密钥与截止日期'),
    iconBtn('copy', () => copyKey(site.id, k.id, k.label || site.name),
      '复制：把完整 Key 复制到剪贴板（列表里始终打码）'),
    iconBtn('plug', () => openInjectModal(site, k),
      '把这条密钥写进 Qoder / WorkBuddy 的自定义模型配置（写入前自动备份，可逐条撤掉）'),
    iconBtn('trash', async () => {
      if (await askConfirm(
        `删除这条密钥后，正在用它发请求的程序会失败，也无法再查看或修改这条密钥。\n同站点其它密钥不受影响。`,
        { danger: true, okText: '删除', title: `删除密钥${k.label ? ` · ${k.label}` : ''}` })) {
        run('key_delete_key', { site: site.id, id: k.id });
      }
    }, '删除：删掉这条密钥，同站点其它密钥不受影响'));
}
function iconBtn(act, handler, title) {
  const b = el('button', {
    class: `iconbtn${act === 'trash' ? ' danger' : ''}`,
    type: 'button', title, aria: { label: (title || '').split('：')[0] || act },
  });
  b.innerHTML = ACT_ICONS[act] || act;
  b.addEventListener('click', handler);
  return b;
}
function clear(node) { while (node.firstChild) node.removeChild(node.firstChild); }

/* ---------------- 整块重建的滚动护栏 ----------------
   推倒重建的老毛病：clear() 一执行 scrollHeight 当场塌掉，浏览器立刻把 scrollTop
   夹小，还会顺手把滚动锚定的锚点节点一起销毁——内容回来时没人放回原位，
   表现就是"点个按钮，整页往上错一截，得手动滚回去"。
   两道一起上：
     ① 重建完立刻按原 scrollTop 放回去；
     ② 下一帧再核一次——布局是在本任务结束后才算完，旧版 WebView2 会在这之后
        再夹一次，只设一次不够。
   fn 必须是同步的（里面有 await 就拆成两次调用，护栏不跨任务）。 */
function restoreScroll(box, top) {
  if (!box) return;
  const detail = box.id === 'im-body' ? S.detail : null;
  const section = detail?.sec;
  const revision = detail?._renderRevision;
  if (Math.abs(box.scrollTop - top) > 0.5) box.scrollTop = top;
  if (top > 0) {
    requestAnimationFrame(() => {
      // An old frame must not restore the scroll of a different account or tab.
      if (detail && (S.detail !== detail || detail.sec !== section || detail._renderRevision !== revision)) return;
      if (Math.abs(box.scrollTop - top) > 0.5) box.scrollTop = top;
    });
  }
}
function keepScroll(box, fn) {
  if (!box) return fn();
  const top = box.scrollTop;
  try {
    return fn();
  } finally {
    restoreScroll(box, top);
  }
}

/* 这一页真正在滚的容器。带 .setlayout 的页（密钥 / 反代 / 设置）把 .pagebody
   锁成 overflow-y:hidden，滚的是右栏 .setbody；账号库、首页滚的是 .pagebody。
   拿错容器等于保持了个 0——`rerenderProxy` 早先在「模型反代」页就是这么空转的。 */
function scrollerIn(view) {
  const root = $(`view-${view}`);
  if (!root) return null;
  for (const sel of ['.setbody', '.pagebody']) {
    const el0 = root.querySelector(sel);
    if (el0 && el0.scrollHeight > el0.clientHeight + 1) return el0;
  }
  return root.querySelector('.setbody') || root.querySelector('.pagebody');
}

/* ---------------- 内置品牌图标 ----------------
   CLI（Codex / Claude Code）与独立客户端（ChatGPT 桌面版）没有 exe 可供后端提取图标，
   按 id / 显示名命中后直接画 SVG：24×24 品牌色圆角底 + 白色符号，深浅主题对比度各自成立。
   花结符号用 simple-icons 的 openai 原始路径（Codex 与 ChatGPT 官方都是这一个标记）。 */
const OPENAI_KNOT = 'M22.2819 9.8211a5.9847 5.9847 0 0 0-.5157-4.9108 6.0462 6.0462 0 0 0-6.5098-2.9'
  + 'A6.0651 6.0651 0 0 0 4.9807 4.1818a5.9847 5.9847 0 0 0-3.9977 2.9 6.0462 6.0462 0 0 0 .7427 7.0966'
  + ' 5.98 5.98 0 0 0 .511 4.9107 6.051 6.051 0 0 0 6.5146 2.9001A5.9847 5.9847 0 0 0 13.2599 24a6.0557'
  + ' 6.0557 0 0 0 5.7718-4.2058 5.9894 5.9894 0 0 0 3.9977-2.9001 6.0557 6.0557 0 0 0-.7475-7.0729z'
  + 'm-9.022 12.6081a4.4755 4.4755 0 0 1-2.8764-1.0408l.1419-.0804 4.7783-2.7582a.7948.7948 0 0 0'
  + ' .3927-.6813v-6.7369l2.02 1.1686a.071.071 0 0 1 .038.052v5.5826a4.504 4.504 0 0 1-4.4945 4.4944z'
  + 'm-9.6607-4.1254a4.4708 4.4708 0 0 1-.5346-3.0137l.142.0852 4.783 2.7582a.7712.7712 0 0 0 .7806'
  + ' 0l5.8428-3.3685v2.3324a.0804.0804 0 0 1-.0332.0615L9.74 19.9502a4.4992 4.4992 0 0 1-6.1408-1.6464z'
  + 'M2.3408 7.8956a4.485 4.485 0 0 1 2.3655-1.9728V11.6a.7664.7664 0 0 0 .3879.6765l5.8144 3.3543'
  + '-2.0201 1.1685a.0757.0757 0 0 1-.071 0l-4.8303-2.7865A4.504 4.504 0 0 1 2.3408 7.872zm16.5963'
  + ' 3.8558L13.1038 8.364 15.1192 7.2a.0757.0757 0 0 1 .071 0l4.8303 2.7913a4.4944 4.4944 0 0 1-.6765'
  + ' 8.1042v-5.6772a.79.79 0 0 0-.407-.667zm2.0107-3.0231l-.142-.0852-4.7735-2.7818a.7759.7759 0 0 0'
  + '-.7854 0L9.409 9.2297V6.8974a.0662.0662 0 0 1 .0284-.0615l4.8303-2.7866a4.4992 4.4992 0 0 1 6.6802'
  + ' 4.66zM8.3065 12.863l-2.02-1.1638a.0804.0804 0 0 1-.038-.0567V6.0742a4.4992 4.4992 0 0 1 7.3757'
  + '-3.4537l-.142.0805L8.704 5.459a.7948.7948 0 0 0-.3927.6813zm1.0976-2.3654l2.602-1.4998 2.6069'
  + ' 1.4998v2.9994l-2.5974 1.4997-2.6067-1.4997Z';
/* 花结画在 24 格底板上：符号占 62% 居中，四周留出品牌色的边 */
const knotTile = (bg, edge) => `<svg viewBox="0 0 24 24"><rect width="24" height="24" rx="5.5" fill="${bg}"${edge}/>`
  + `<g transform="translate(4.56 4.56) scale(.62)" fill="#fff"><path d="${OPENAI_KNOT}"/></g></svg>`;
/* Claude 星芒：官方标记（simple-icons 的 claude 路径，CC0）。底板 24 格、路径本身占满 0..24，
   按 0.59 缩放居中——与官方 app 图标实测的墨迹占比（58.8%）对齐；画到 0.66 时那 12% 的放大会
   把这个标记自带的射线不等长放大成"看着歪"。 */
const CLAUDE_BURST = 'm4.7144 15.9555 4.7174-2.6471.079-.2307-.079-.1275h-.2307l-.7893-.0486-2.6956-.0729-2.3375-.0971-2.2646-.1214-.5707-.1215-.5343-.7042.0546-.3522.4797-.3218.686.0608 1.5179.1032 2.2767.1578 1.6514.0972 2.4468.255h.3886l.0546-.1579-.1336-.0971-.1032-.0972L6.973 9.8356l-2.55-1.6879-1.3356-.9714-.7225-.4918-.3643-.4614-.1578-1.0078.6557-.7225.8803.0607.2246.0607.8925.686 1.9064 1.4754 2.4893 1.8336.3643.3035.1457-.1032.0182-.0728-.164-.2733-1.3539-2.4467-1.445-2.4893-.6435-1.032-.17-.6194c-.0607-.255-.1032-.4674-.1032-.7285L6.287.1335 6.6997 0l.9957.1336.419.3642.6192 1.4147 1.0018 2.2282 1.5543 3.0296.4553.8985.2429.8318.091.255h.1579v-.1457l.1275-1.706.2368-2.0947.2307-2.6957.0789-.7589.3764-.9107.7468-.4918.5828.2793.4797.686-.0668.4433-.2853 1.8517-.5586 2.9021-.3643 1.9429h.2125l.2429-.2429.9835-1.3053 1.6514-2.0643.7286-.8196.85-.9046.5464-.4311h1.0321l.759 1.1293-.34 1.1657-1.0625 1.3478-.8804 1.1414-1.2628 1.7-.7893 1.36.0729.1093.1882-.0183 2.8535-.607 1.5421-.2794 1.8396-.3157.8318.3886.091.3946-.3278.8075-1.967.4857-2.3072.4614-3.4364.8136-.0425.0304.0486.0607 1.5482.1457.6618.0364h1.621l3.0175.2247.7892.522.4736.6376-.079.4857-1.2142.6193-1.6393-.3886-3.825-.9107-1.3113-.3279h-.1822v.1093l1.0929 1.0686 2.0035 1.8092 2.5075 2.3314.1275.5768-.3218.4554-.34-.0486-2.2039-1.6575-.85-.7468-1.9246-1.621h-.1275v.17l.4432.6496 2.3436 3.5214.1214 1.0807-.17.3521-.6071.2125-.6679-.1214-1.3721-1.9246L14.38 17.959l-1.1414-1.9428-.1397.079-.674 7.2552-.3156.3703-.7286.2793-.6071-.4614-.3218-.7468.3218-1.4753.3886-1.9246.3157-1.53.2853-1.9004.17-.6314-.0121-.0425-.1397.0182-1.4328 1.9672-2.1796 2.9446-1.7243 1.8456-.4128.164-.7164-.3704.0667-.6618.4008-.5889 2.386-3.0357 1.4389-1.882.929-1.0868-.0062-.1579h-.0546l-6.3385 4.1164-1.1293.1457-.4857-.4554.0608-.7467.2307-.2429 1.9064-1.3114Z';
const burstTile = (bg) => `<svg viewBox="0 0 24 24"><rect width="24" height="24" rx="5.5" fill="${bg}"/>`
  + `<g transform="translate(4.92 4.92) scale(.59)" fill="#F0EEE6"><path d="${CLAUDE_BURST}"/></g></svg>`;
const BUILTIN_ICONS = [
  // Codex CLI：OpenAI 绿底 + 白色花结
  [/codex/i, knotTile('#10A37F', '')],
  // Claude Code：赭橙底 + 白色星芒
  [/claude/i, burstTile('#D97757')],
  // ChatGPT / OpenAI：黑底 + 白色花结，深色主题下描一圈边免得和底融了
  [/chatgpt|chat gpt|openai/i, knotTile('#111', ' stroke="rgba(128,128,128,.45)"')],
];
/* ChatGPT 桌面版（id 是 codex-desktop，显示名 ChatGPT）单独走这一张。
   它不能靠 BUILTIN_ICONS 里那条通用规则：id 里带 codex，会先被 Codex 那条绿底规则吃掉，
   18px 缩下来就剩一个绿点（v2.1.7 就是为这个把它踢出内置 SVG 的）。
   **透明底、只画线稿**，与 OpenAI 官方包内图标一致（`assets/Square*.png` 全是
   透明底白/黑线稿，没有一个带色块底板）；颜色走 `currentColor`，
   浅色主题是深墨、深色主题是浅墨，两边都成立，不用两套图。
   画满 24 格（留 1 格呼吸边）：官方 targetsize-256 的墨迹包围盒占画布 99.2%，
   比 Codex 那种「62% 小符号 + 品牌色底」大得多——这才是 ChatGPT 该有的样子。 */
const CHATGPT_KNOT = `<svg viewBox="0 0 24 24"><g transform="translate(1 1) scale(.9167)" fill="currentColor"><path d="${OPENAI_KNOT}"/></g></svg>`;
function builtinIcon(a) {
  if (a.id === 'codex-desktop') return CHATGPT_KNOT;
  const key = `${a.id} ${a.name}`;
  for (const [re, svg] of BUILTIN_ICONS) if (re.test(key)) return svg;
  return '';
}

/* 程序图标节点：用户自己指定的图 > 内置品牌 SVG > 后端从 exe 提取的 PNG > 名字缩写占位。
   内置的排在后端 PNG 前面，是因为后端对没有图标的 exe 会拿到 Windows 那张"空白文档"默认图；
   用户手指定的图排最前，是因为那是明确的意思——放了 ~/.agent-cockpit/icons/custom/<id>.png
   就是要用自己那张，别被内置品牌盖掉。
   侧栏和首页卡片共用这一套，免得两边对同一个程序长成两个样子。 */
function appIconNode(a) {
  if (a.icon_custom && a.icon) return el('img', { class: 'fav', src: a.icon, alt: '', width: 18, height: 18 });
  const bisvg = builtinIcon(a);
  if (bisvg) {
    // tint：透明底线稿（ChatGPT），墨色由 CSS 跟着主题给；其余内置图是自带底色的完整方块
    const cls = a.id === 'codex-desktop' ? 'fav svg tint' : 'fav svg';
    const s = el('span', { class: cls, title: a.name });
    s.innerHTML = bisvg;
    return s;
  }
  if (a.icon) return el('img', { class: 'fav', src: a.icon, alt: '', width: 18, height: 18 });
  return el('span', { class: 'fav none' }, (a.short || a.name || '?').slice(0, 2));
}

/* 说明按需查看。远程控制页由另一项任务维护，保留其现有行内说明。 */
const DESC_INLINE_MAX = 120;
let qtipEl = null;
let qtipAnchor = null;        // 被单击钉住的那个问号；null = 当前只是悬停态
function qtipShow(anchor, text, pin) {
  qtipHide();
  if (pin) qtipAnchor = anchor;
  qtipEl = el('div', { id: 'qtip', role: 'tooltip' }, text);
  document.body.appendChild(qtipEl);
  const r = anchor.getBoundingClientRect();
  const w = qtipEl.offsetWidth;
  const h = qtipEl.offsetHeight;
  const x = Math.max(8, Math.min(r.left, window.innerWidth - w - 12));
  let y = r.bottom + 8;
  if (y + h > window.innerHeight - 8) y = Math.max(8, r.top - h - 8);
  qtipEl.style.left = `${x}px`;
  qtipEl.style.top = `${y}px`;
  if (pin) anchor.classList.add('on');
}
function qtipHide() {
  if (qtipAnchor) qtipAnchor.classList.remove('on');
  qtipAnchor = null;
  if (qtipEl) { qtipEl.remove(); qtipEl = null; }
}
function qhelp(text) {
  const s = el('button', { class: 'qhelp', type: 'button', aria: { label: `说明：${text}` } }, '?');
  s.addEventListener('mouseenter', () => { if (qtipAnchor !== s) qtipShow(s, text, false); });
  s.addEventListener('mouseleave', () => { if (!qtipAnchor) qtipHide(); });
  s.addEventListener('focus', () => { if (qtipAnchor !== s) qtipShow(s, text, false); });
  s.addEventListener('blur', () => { if (!qtipAnchor) qtipHide(); });
  s.addEventListener('click', (e) => {
    e.stopPropagation();
    if (qtipAnchor === s) qtipHide();
    else qtipShow(s, text, true);
  });
  return s;
}
// 钉住后：点别处 / Esc / 任意滚动（scroll 不冒泡，用捕获阶段）都收掉
document.addEventListener('click', (e) => {
  if (qtipAnchor && !qtipAnchor.contains(e.target)) qtipHide();
});
document.addEventListener('keydown', (e) => {
  if (e.key !== 'Escape') return;
  // 钉住的气泡开着时，Esc 只收气泡；否则会顺着冒泡把主窗口一起收掉
  if (qtipAnchor) e.stopPropagation();
  qtipHide();
}, true);
document.addEventListener('scroll', () => qtipHide(), true);
// index.html 里写死的 .ihelp[data-tip]（侧栏、协作页、密钥页那几个）换成同一套问号
document.querySelectorAll('.ihelp[data-tip]').forEach((s) => {
  s.replaceWith(qhelp(s.getAttribute('data-tip')));
});
function chip(text, cls) { return el('span', { class: `tag ${cls || ''}`.trim() }, text); }
function fmtTok(n) {
  n = Number(n);
  if (!Number.isFinite(n)) return '—';
  if (n >= 1e9) return (n / 1e9).toFixed(2) + 'B';
  if (n >= 1e6) return (n / 1e6).toFixed(2) + 'M';
  if (n >= 1e3) return (n / 1e3).toFixed(1) + 'K';
  return String(Math.round(n));
}

/* 积分数字：千分位 + 最多两位小数。
   接口给的是 2694.84000019 这种浮点尾巴，原样上界面就是"显示没改好"——先四舍五入到分，
   再借 toLocaleString 去掉无意义的 .00。 */
function nfmt(v) {
  const n = Number(v);
  if (v === null || v === undefined || v === '' || !Number.isFinite(n)) return '—';
  const r = Math.round(n * 100) / 100;
  return r.toLocaleString('en-US', { maximumFractionDigits: 2 });
}

/* 日期时间：全站只认这一套写法 YYYY-MM-DD HH:MM。
   原生 <input type=date> 在中文系统上渲染成 "yyyy/mm/日"（中英杂糅），一律不再用。 */
const EXP_NONE = '未给出';
function dtxt(s) {
  if (s === null || s === undefined || s === '') return '—';
  const t = String(s).trim();
  if (t === EXP_NONE || t === '无限期' || t === '—') return t;
  // "2026/10/11T15:31:36+08:00" / "2026-10-11 15:31:36" / epoch 秒 都收进来重排
  if (typeof t === 'string' && /^\d{9,11}$/.test(t)) return dtxt(new Date(Number(t) * 1000).toISOString());
  const m = t.match(/^(\d{4})-(\d{2})-(\d{2})[T ](\d{2}):(\d{2})/);
  if (m) return `${m[1]}-${m[2]}-${m[3]} ${m[4]}:${m[5]}`;
  const d = t.match(/^(\d{4})-(\d{2})-(\d{2})$/);
  if (d) return t;
  const p = Date.parse(t);
  if (!Number.isNaN(p)) {
    const x = new Date(p);
    const z = (v) => String(v).padStart(2, '0');
    return `${x.getFullYear()}-${z(x.getMonth() + 1)}-${z(x.getDate())} ${z(x.getHours())}:${z(x.getMinutes())}`;
  }
  return t;
}

/* 剩余额度对应的到期话术：套餐基础积分是"下次刷新"，赠送的那类是"最近到期" */
function expiryLabel(group) {
  return /基础|订阅|套餐/.test(group.name || '') && !/奖励|赠送/.test(group.name || '')
    ? '下次刷新' : '最近到期';
}

/* 一笔额度的两个时刻——全站（所有产品的逐笔明细）只认这一套写法，别各页各写一套：
     到期时间 = 厂商给的有效期截止，一定有；
     耗尽时间 = 这一笔被扣光的时刻，**厂商没给就不写这一列**。
   为什么两列不能合并：WorkBuddy 的 ExpiredTime 是「这一笔结束的时刻」，期内被用光时
   它写的就是用光那一刻。混成"到期时间"会让每一笔用光的积分都像提前作废
   （2026-11-21 实测 233 笔历史里 204 笔如此，差 0～17 天不等）。
   为什么不写「耗尽时间 ——」：目前只有 WorkBuddy 一家给得出，别的产品一屏全是破折号，
   像坏了（用户 2026-11-21 明确要求去掉）。 */
function expiryLine(it) {
  const exp = it && it.expires_on ? dtxt(it.expires_on) : EXP_NONE;
  const end = it && it.ended_on ? dtxt(it.ended_on) : '';
  const title = '到期时间＝厂商给的有效期截止；耗尽时间＝这一笔被扣光的时刻';
  if (!end) return el('span', { class: 'qexp', style: 'white-space:nowrap', title }, `到期时间 ${exp}`);
  // 两段各自 nowrap、之间可以换行：面板窄的时候「耗尽时间 …」整段掉到第二行，
  // 不会把日期断成两截（.qimid > span 的 nowrap 只作用在直接子级）
  const seg = (t) => el('span', { style: 'white-space:nowrap' }, t);
  return el('span', {
    class: 'qexp',
    style: 'display:inline-flex;flex-wrap:wrap;gap:2px 12px;white-space:normal',
    title,
  }, seg(`到期时间 ${exp}`), seg(`耗尽时间 ${end}`));
}

/* ---------------- 轻提示 ---------------- */
/* ms 可调：默认 5.2 秒够看「已保存」这种短话，但上游报错常常一整行，
   5 秒看不完就消失了——需要久一点的调用方自己传（如「请求」验活）。 */
function toast(msg, ok = true, ms = 5200) {
  const t = el('div', { class: ok ? '' : 'err' }, msg);
  $('toast').appendChild(t);
  setTimeout(() => t.remove(), ms);
}

/* 发布版没有 devtools：渲染出错要当场写在页面上，否则只剩一片空白让人猜 */
window.addEventListener('error', (e) => {
  S.uiError = `${e.message} @ ${(e.filename || '').split('/').pop()}:${e.lineno}`;
});

/* ---------------- 页面内确认框 ---------------- */
/* 绝不用原生 confirm/prompt：主窗口 decorations:false，WebView2 会把脚本对话框
   弹成另一个顶层窗口，鼠标点不动（实测只有 Enter/Esc 有效）。 */
/* 同一时刻只摆一个框，后来的排队。以前直接盖 `askCb`：第二句确认一到，第一句的
   Promise 就永远挂着（谁也没法 resolve 它），而且框里已经换成第二句的字——她看到的是
   "明明点过确定了，它又来问一遍"。妙手登录那一串连环弹窗（2026-12-04）就是踩在这里：
   前一个还在等、后一个已经把它顶掉了。
   带 key 的请求做去重：同一个确认（同一个号的登录框）已经在等她了，再来的那一次
   直接当"取消"收尾，不再叠一层。 */
let askCb = null;
let askCur = null;
const askQueue = [];
const askWaiting = new Map(); // key → 排队中/显示中的那一条
function askShow(item) {
  const { opts } = item;
  askCur = item;
  askCb = item.resolve;
  if (item.key) askWaiting.set(item.key, item);
  $('ask-title').textContent = opts.title;
  $('ask-body').textContent = opts.msg;
  $('ask').classList.toggle('danger', !!opts.danger);   // 危险操作：标题带红点、确定钮实心红
  const inp = $('ask-input');
  inp.hidden = opts.input === null;
  inp.value = opts.input === null ? '' : opts.input;
  const ok = $('ask-ok');
  ok.textContent = opts.okText;
  ok.className = `btn ${opts.danger ? 'danger' : 'primary'}`;
  $('ask').hidden = false;
  (inp.hidden ? ok : inp).focus();
  document.addEventListener('keydown', askKey, true);
}
function askNext() {
  if (askCb || !askQueue.length) return;
  const item = askQueue.shift();
  if (item.canceled) {   // 排着的时候已经被收掉了（比如登录已经成功）
    if (item.key && askWaiting.get(item.key) === item) askWaiting.delete(item.key);
    item.resolve(null);
    askNext();
    return;
  }
  askShow(item);
}
/* 这个确认已经没意义了：正在显示的替她收掉，还在队里的标记作废。
   例：登录窗口里登上了，"要登录一次"那个框不该还挂在那儿让她再点一遍。 */
function dismissAsk(key) {
  if (!key) return;
  if (askCur && askCur.key === key) { askDone(null); return; }
  for (const it of askQueue) if (it.key === key) it.canceled = true;
}
function askDone(val) {
  const m = $('ask');
  if (m.hidden) return;
  m.hidden = true;
  document.removeEventListener('keydown', askKey, true);
  const item = askCur;
  askCb = null;
  askCur = null;
  if (item && item.key && askWaiting.get(item.key) === item) askWaiting.delete(item.key);
  if (item) item.resolve(val);
  askNext();
}
function askSubmit() {
  const inp = $('ask-input');
  askDone(inp.hidden ? true : (inp.value.trim() || null));
}
function askKey(e) {
  if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); askDone(null); }
  else if (e.key === 'Enter') { e.preventDefault(); e.stopPropagation(); askSubmit(); }
}
// resolve: true / 输入框内容 / null（取消）
function ask({ msg = '', title = '请确认', okText = '确定', danger = false, input = null, key = null } = {}) {
  // 同一个确认已经在等她（或排在队里）：这一次不用再问，按"取消"收尾
  if (key && askWaiting.has(key)) return Promise.resolve(null);
  return new Promise((resolve) => {
    askQueue.push({ resolve, key, opts: { msg, title, okText, danger, input } });
    askNext();
  });
}
const askConfirm = (msg, opts = {}) => ask({ msg, ...opts }).then((v) => v !== null);
const askText = (msg, def = '', opts = {}) => ask({ msg, input: def, ...opts });

/* ---------------- 后端调用 ---------------- */
/* invoke 被拒绝（命令抛错 / 卡死超时后 IPC 断掉）时**必须出声**。
   以前这里直接 `await invoke(...)`，一旦后端返回 Err，异常就冒到按钮的 async 回调里没人接，
   按钮看起来就是"点了没反应"——2026-10-18 向导那两个按钮正是这么静默失败的
   （真因是 commands.rs 里 CMD_LOCK 重入死锁，已修）。现在统一兜成一条失败提示。 */
function scanAgents() {
  if (!discoveryReview) return toast('扫描模块还未加载完成', false);
  setSection = 'discovery';
  S.view = 'settings';
  render();
  $('set-body').scrollTop = 0;
  return discoveryReview.scan();
}

async function run(action, extra = {}) {
  // 第一次开反代要先过一次风险确认（勾选才放行，之后不再打扰）。
  // 拦在这里而不是各按钮里：一键反代、面板开关、向导最后一步都走这个出口。
  if (action === 'proxy_start' && !await ensureProxyConsent()) {
    return { ok: false, msg: '已取消：未确认反代风险' };
  }
  let r;
  try {
    r = await invoke('action', { payload: { action, ...extra } });
  } catch (e) {
    const msg = String((e && (e.message || e)) || e).slice(0, 200);
    toast(`这一步没跑通：${msg}`, false);
    return { ok: false, msg };
  }
  toast(r.msg, r.ok);
  load();
  return r;
}
/* 最近一次设置改动的发起时刻（setSetting 入口处打点）。比它早发起的 get_state 读到的
   settings 可能是写盘前的旧值——4 秒轮询正好在飞的那一趟会把旧值盖回 S.data，
   表现就是「点收缩→弹回展开，得再点一下」（2026-10-25 她每次都弹）。
   到达时用内存里那份盖回去：内存永远是"至少一样新"的（写盘前它已经先改了，
   写盘后它和磁盘一致）。容差 100ms 盖住"fetch 发起晚于点击、但读盘早于落盘"的窄缝。 */
let lastSettingsWrite = 0;
/* 同一招也用在密钥台账上（2026-12-06）：保存站点/密钥后本地立刻改好并重画，
   比保存落地还早发出的那趟 get_state 可能读到写盘前的旧账，到达时会把刚保存的
   条目盖没——表现是「存了，列表里一闪就没了，过几秒又出来」。
   快照晚于最后一次写入发起时保留内存里那份（它在保存成功时已经是最新的）。 */
let lastKeysWrite = 0;
/* 保存接口带回的打码站点对象 → 就地拼进本地台账。轮询下一拍会拿真值覆盖它。 */
function applySiteLocally(site) {
  if (!S.data || !site || !site.id) return;
  const list = S.data.keys || (S.data.keys = []);
  const at = list.findIndex((p) => p.id === site.id);
  if (at >= 0) list[at] = site; else list.push(site);
}

let proxyDetails = null;
let proxyRequest = null;
let proxyError = '';
let catalog = null;
let firstListPaint = false;

function noteFirstList() {
  if (firstListPaint || !$('applist').firstElementChild) return;
  firstListPaint = true;
  requestAnimationFrame(() => requestAnimationFrame(() => {
    invoke('startup_painted', { elapsedMs: Math.round(performance.now()) }).catch(() => {});
  }));
}

function renderStartupCatalog() {
  if (S.data || !catalog) return;
  const list = $('applist');
  clear(list);
  const instances = catalog.flatMap(row => row.accounts.map(name => ({ app: row.id, name })));
  for (const app of productEntries(catalog)) {
    const ids = app.runtimeIds || [app.id];
    const count = instances.filter(row => ids.includes(row.app)).length;
    list.appendChild(el('li', {}, el('button', {
      class: count ? 'nav-btn counted' : 'nav-btn', type: 'button', data: { app: app.id },
      aria: { current: S.view === 'agents' && ids.includes(S.cur) }, onclick: () => homeGo(app.id)
    }, el('span', { class: 'nav-main' }, el('span', { class: 'dot' }), appIconNode(app),
      el('span', { class: 'label' }, app.name)),
    count ? el('span', { class: 'badge count' }, count) : null)));
  }
  renderHome({ apps: catalog, instances, stats: { agents: catalog.length, instances: instances.length } }, true);
  const selected = S.view === 'agents' && catalog.find(app => app.id === S.cur);
  if (selected) $('home-sub').textContent = selected.name + ' · 正在读取账号状态…';
  noteFirstList();
}

function wantsProxyDetails() {
  return ['agents', 'proxy', 'keys', 'settings'].includes(S.view);
}

function loadProxyDetails() {
  if (!S.data || !wantsProxyDetails()) return Promise.resolve(true);
  if (proxyRequest) return proxyRequest;
  proxyRequest = invoke('get_proxy_details').then(details => {
    proxyDetails = details;
    Object.assign(S.data.proxy, details);
    if (wantsProxyDetails()) render();
    return true;
  }).catch(error => {
    proxyError = String(error);
    if (wantsProxyDetails()) toast('反代状态读取失败：' + error, false);
    return false;
  }).finally(() => { proxyRequest = null; });
  return proxyRequest;
}

let localRequest = null;

/* 程序图标是几十 KB 的 base64 PNG：后端不再每 4 秒跟着 state 发一遍
   （2026-12-07 实测，一份 state 2133 KB 里一半是这些图，V8 每拍解析一遍就是 8–10 MB 垃圾）。
   只在启动后第一次、以及出现没见过的程序时要一次，其余时候从这张内存表补回去，
   下游所有 `a.icon` 的读法都不用改。 */
const ICONS = new Map();
const iconsAsked = new Set();
let iconsLoaded = false;
function wantIcons() {
  if (!iconsLoaded) return true;
  return (S.data?.apps || []).some((a) => !ICONS.has(a.id) && !iconsAsked.has(a.id));
}
function mergeIcons(d) {
  if (!Array.isArray(d.apps)) return;
  const asking = wantIcons();
  if (asking) for (const a of d.apps) iconsAsked.add(a.id);
  for (const a of d.apps) {
    if (a.icon) { ICONS.set(a.id, a.icon); iconsAsked.add(a.id); }
    else if (ICONS.has(a.id)) a.icon = ICONS.get(a.id);
  }
  iconsLoaded = true;
}

async function load(explicit = true, fresh = false) {
  const previousProbe = explicit ? proxyRequest : null;
  // 点了刷新/刚改完东西：卡片指纹作废，这一拍一定重画（后台轮询不碰它）
  if (explicit) cardsSig = '';
  // fresh：先等在途那趟落地（它可能是改动前发出的旧快照），再发一趟新的。
  if (fresh && localRequest) { try { await localRequest; } catch {} }
  if (!localRequest) localRequest = loadLocalState().finally(() => { localRequest = null; });
  const ok = await localRequest;
  if (!ok || !wantsProxyDetails()) return ok;
  if (!explicit) { loadProxyDetails(); return true; }
  if (previousProbe) await previousProbe;
  return loadProxyDetails();
}

async function loadLocalState() {
  S.busy = true;
  try {
    const t0 = Date.now();
    const d = await invoke('get_state', { homeOnly: true, withIcons: wantIcons() });
    mergeIcons(d);
    if (proxyDetails) Object.assign(d.proxy, proxyDetails);
    proxyError = '';
    if (S.data?.settings && t0 <= lastSettingsWrite + 100) d.settings = S.data.settings;
    // 同 settings 的护栏：早于最后一次密钥写入发出的快照可能是旧账，别拿它盖掉刚保存的
    if (S.data?.keys && t0 <= lastKeysWrite + 100) d.keys = S.data.keys;
    const scanChanged = S.data && d.scan?.at && d.scan.at !== S.data.scan?.at;
    S.data = d;
    if (scanChanged && S.view === 'settings' && setSection === 'discovery') discoveryReview?.refresh();
    if (!S.cur || !S.data.apps.some((a) => a.id === S.cur)) S.cur = S.data.apps[0]?.id;
    render();
    noteFirstList();
    return true;
  } catch (e) {
    toast(`状态读取失败：${e}`, false);
    return false;
  } finally {
    S.busy = false;
  }
}

/* ---------------- 渲染总入口 ---------------- */
/* 光标停在输入框里就别重建那一块：4 秒轮询会把还没提交的输入抹回后端的值。
   在剪贴板里翻找一段文字回来，框里的东西没了——就是这么来的。 */
function editingIn(sel) {
  const a = document.activeElement;
  const host = document.querySelector(sel);
  return !!(a && host && host.contains(a) && /^(INPUT|TEXTAREA|SELECT)$/.test(a.tagName));
}

// 账号库整页重建会跳回页顶，记着"同一个产品"才把滚动位置还回去；
// 切到别的 Agent 再切回来也一样——每个 Agent 各记一份，只放在内存里，重启即清零
let agentsKey = '';
const agentScrolls = new Map();

/* 卡片"指纹"：数据没变就别整块重建。
   卡片页一拍要重建 48 张卡、上万节点，是 4 秒轮询里最贵的一步。2026-12-07 实测：
   渲染进程启动时 214 MB，之后约 8–10 MB / 4 秒往上涨，10 分钟顶到 ~1 GB 才停
   —— 涨的全是"刚被换掉、还没回收"的节点，不是真的还活着。
   所以先拼一份只覆盖"卡片上会变的东西"的指纹，没变就跳过；60 秒兜底重画一次，
   免得卡上的"上次同步 X 分钟前"停在原处。手动刷新（load(true)）会强制清指纹。 */
let cardsSig = '';
let cardsSigView = '';
let cardsPaintedAt = 0;
function cardsSignature(d) {
  return [
    S.cur, d.stats?.instances ?? '', (d.alerts || []).length,
    JSON.stringify(d.apps?.find(a => a.id === S.cur)?.adaptive),
    d.proxy?.running ? 1 : 0, JSON.stringify(d.instances || []),
    // 卡片上的邀请复制图标来自 perks：不加进指纹的话，刚加/删的邀请要等 60 秒兜底重画才生效
    JSON.stringify((d.perks || []).filter((p) => p.kind === 'invite')
      .map((p) => [p.app, p.name, p.url])),
  ].join('\u0001');
}
function cardsDirty(d) {
  if (S.view !== cardsSigView) { cardsSigView = S.view; cardsSig = ''; }
  const sig = cardsSignature(d);
  if (sig === cardsSig && Date.now() - cardsPaintedAt < 60000) return false;
  cardsSig = sig;
  cardsPaintedAt = Date.now();
  return true;
}

function render() {
  const d = S.data;
  if (!d) { renderStartupCatalog(); return; }
  if (!proxyDetails && !proxyError && wantsProxyDetails()) loadProxyDetails();
  applyAppearance(d.settings?.appearance);
  renderChips(d);
  renderAlerts(d);
  renderNav(d);
  renderViews();
  globalThis.UsageDashboard?.setVisible(S.view === 'usage', invoke);
  globalThis.GatewayRoutes?.setVisible(S.view === 'proxy' && !!proxyDetails, d);
  // 签到状态：整份缓存由 4 秒一轮的 state 带回来。这一页自己那份 S.checkin 只用来
  // 触发刷新，显示一律以 state 里更新鲜的那份为准——否则页面会停在进来那一刻的旧数上。
  const dc = d.checkin || {};
  if (dc.ok && (dc.fetched_at || 0) >= ((S.checkin || {}).fetched_at || 0)) S.checkin = dc;
  notifyArrivals(dc);
  // 设置 / API / 协作 是整窗页面：盖掉侧栏，页面自己带左菜单，右侧内容才有地方放。
  // 首页不盖侧栏——它就是"从左边挑一个 Agent"的入口。
  document.querySelector('.layout').classList.toggle('full', S.view !== 'agents' && S.view !== 'home');
  $('btn-settings').setAttribute('aria-current', String(S.view === 'settings'));
  if (S.view === 'home') { renderHome(d); renderPerks(d); renderProcs(d); }
  if (S.view === 'agents') {
    // 扩展清单不在 4 秒 state 里，第一次进这一页（或刚点过重新扫描）时自己拉一次
    ensureExtItems();
    // 卡片每轮都整块重建：清空的那一瞬间 scrollHeight 没了，浏览器把 scrollTop 夹回 0——
    // 看起来就是"点一下按钮，整个页面跳回最上面"（4 秒轮询同样会跳）
    // （「福利活动」「运行中的进程」已经搬到首页，不再跟着这一页重建）
    const pb = document.querySelector('#view-agents .pagebody');
    if (pb && agentsKey) agentScrolls.set(agentsKey, pb.scrollTop);
    agentsKey = `${S.view}|${S.cur}`;
    const restore = agentScrolls.get(agentsKey) || 0;
    renderToolbar(d);
    if (proxyDetails) gatewayClient.render(d);
    else $('gateway-client').hidden = true;
    // 卡片正在拖拽时别重建：整块 clear 会把被拖的卡和目标提示一起抹掉
    if (!cardDrag && cardsDirty(d)) renderCards(d);
    if (pb) restoreScroll(pb, restore);
  }
  // 反代页整页重建，4 秒轮询每拍都走一次：不套护栏就 4 秒跳一次
  if (S.view === 'proxy') {
    if (proxyDetails) keepScroll(scrollerIn('proxy'), () => renderProxyPage(d));
    else $('proxy-count').textContent = proxyError || '正在读取反代状态…';
  }
  // 远程控制同理：二维码和设备列表每拍都可能变
  if (S.view === 'remote') keepScroll(scrollerIn('remote'), () => renderRemotePage());
  // 扩展管理：这一页的数据不在 4 秒 state 里，切进来时自己扫一遍（见 extensions.js）
  tickExtView();
  // 密钥页批量条里有「挪到哪个站点」下拉，同一类问题：焦点在列表里就别整块重建；
  // 拖拽排序进行中更不能重建——整块 clear 会把被拖的行和落点线当场抹掉
  if (S.view === 'keys' && !editingIn('#keysites') && !S.keyDrag) renderKeys(d);
  // 订阅套餐：卡片不高也不会跳位置，但保持和其他页同一套护栏。
  // 手动刷新在飞、或指针正按在这一页时都跳过重建：清空重建的那一下会吃掉还没抬起的
  // 点击，而刷新结果返回时 refreshPlan 自己会取新快照重画，不缺这一趟。
  if (S.view === 'plans' && plansRenderable()) keepScroll(scrollerIn('plans'), () => renderPlans(d));
  if (S.view === 'checkin') { renderCheckin(); loadCheckin(false); }
  // 设置页 4 秒轮询整块重建；侧导菜单拖拽中绝不能重建——面板一换，
  // 落点线和被拖的行当场消失，用户看到的就是"拖到一半没反应"
  if (S.view === 'settings' && !editingIn('#set-body') && !seDrag && (!['help', 'about', 'discovery'].includes(setSection) || setLast !== setSection || !$('set-body').firstChild)) renderSettings();
  // 账号设置浮窗开着时跟着轮询刷新状态；有未保存改动或光标还在框里就不重绘
  if (S.detail && !S.detail.dirty && !editingIn('#im-body')) renderDetail();
  // 积分明细弹层：只在真的又读了一次数之后重绘。每 4 秒重建 60 多行会把滚动位置顶回顶部
  if (S.qdetail && !pendingQuota) {
    const x = (S.data.instances || []).find((y) => y.app === S.qdetail.app && y.name === S.qdetail.name);
    if (!x || x.quota.fetched_at !== S.qdetail.at) renderQuotaDetail();
  }
}

/* 顶栏「反代 :8788」点谁：最近一次接通的是哪个 Agent（向导接通时会记下）。
   不记得就回「模型反代」总页面——那里能看到所有上游组，猜一个 Agent 反而会骗人。 */
function rememberProxyApp(id) {
  S.proxyApp = id;
  localStorage.setItem('cockpit-proxy-app', id);
}
function forgetProxyApp() {
  S.proxyApp = '';
  localStorage.removeItem('cockpit-proxy-app');
}
function proxyJumpApp(d) {
  const ids = new Set((d.apps || []).filter(a => !isLaunchTool(a)).map(a => a.id));
  return S.proxyApp && ids.has(S.proxyApp) ? S.proxyApp : '';
}

function proxyChipGo() {
  const d = S.data;
  if (!d || !d.proxy) return;
  // 停止：去「模型反代」页自己开；运行中：回到最近接入的 Agent 页，定位到它的「接入本地网关」
  const app = d.proxy.running ? proxyJumpApp(d) : '';
  if (!app) { S.view = 'proxy'; render(); return; }
  S.view = 'agents';
  S.cur = app;
  render();
  const panel = $('gateway-client');
  if (panel) requestAnimationFrame(() => panel.scrollIntoView({ block: 'start' }));
}

/* 跳到页内某一块（不是只切页面）。
   target 可以直接给元素，也可以给选择器——后者在真正滚动的那一帧才去找，
   这样"先把视图切过去、目标要等这次 render 才画出来"的入口也能用。
   切换视图那一拍整页刚重建，布局要到下一帧才算完；首页还会在重建后用旧 scrollTop
   还原一次滚动（renderHome 里的 restoreScroll，也是 rAF）。所以这里排到两帧之后再滚，
   否则刚滚过去就被那条还原指令拽回原处——这就是"点了没反应"的来源。
   滚完再闪一下，眼睛才能立刻落到目标上。 */
function jumpToPanel(target) {
  if (!target) return;
  const pick = () => (typeof target === 'string' ? document.querySelector(target) : target);
  requestAnimationFrame(() => requestAnimationFrame(() => {
    const node = pick();
    if (!node || !node.isConnected) return;
    try { node.scrollIntoView({ block: 'start', behavior: 'smooth' }); }
    catch { node.scrollIntoView(); }
    node.classList.remove('jump');
    void node.offsetWidth;      // 强制重排，同一块连着点两次也要重放动画
    node.classList.add('jump');
    setTimeout(() => node.classList.remove('jump'), 1400);
  }));
}

/* 顶栏「运行中 N」：回首页并定位到「运行中的进程」那一块。
   进程表已经统一收到首页，这里必须滚到位置上——只切到首页，人还得自己往下翻。 */
function runChipGo() {
  S.view = 'home';
  render();
  jumpToPanel($('home-procs'));
}

function renderChips(d) {
  const ac = $('c-agents');
  ac.querySelector('span').textContent = '程序 ' + d.stats.agents;
  ac.title = '列表包含启动工具和保留的程序记录。可用 Agent 数量见「设置 → Agent 发现」。'
    + (d.scan?.at ? '上次扫描 ' + d.scan.at : '');
  $('c-inst').querySelector('span').textContent = `账号 ${d.stats.instances}`;
  const runChip = $('c-run');
  // 2026-12-10 口径：活着就算在跑（含托盘驻留）。tooltip 区分"有窗口"和"驻留"两种状态。
  const rv = d.stats.running_visible ?? d.stats.running;
  runChip.querySelector('span').textContent = `运行中 ${d.stats.running}`;
  runChip.title = `${d.stats.running} 个 Agent 程序活着（有窗口 ${rv} 个，托盘驻留 ${d.stats.running - rv} 个；其中 ${d.stats.running_instances} 个独立实例）`
    + '\n点击回首页，定位到「运行中的进程」';
  runChip.classList.toggle('on', d.stats.running > 0);
  const pc = $('c-proxy');
  pc.querySelector('span').textContent = d.proxy.running ? `反代 :${d.proxy.port}` : '反代 停止';
  pc.classList.toggle('on', d.proxy.running);
  if (d.proxy.running) {
    const ja = proxyJumpApp(d);
    const nm = ja ? ((d.apps.find((a) => a.id === ja) || {}).name || ja) : '';
    pc.title = nm
      ? `反代正在 127.0.0.1:${d.proxy.port} 服务\n点击回到「${nm}」的接入本地网关`
      : `反代正在 127.0.0.1:${d.proxy.port} 服务\n点击打开「模型反代」`;
  } else {
    pc.title = '反代没在跑\n点击打开「模型反代」';
  }
  $('c-fresh').textContent = d.now || '';
  // 顶栏签到角标：只在"今天还有得领"时才出现，全领完或一家都不支持时不占位
  const cc = $('c-checkin');
  const pend = (((d.checkin || {}).items) || []).filter((x) => x.claimable === true);
  cc.hidden = !pend.length;
  cc.classList.toggle('expiring', pend.length > 0);
  cc.querySelector('span').textContent = `签到 ${pend.length}`;
  cc.title = `今天还没领：${pend.map((x) => x.name || x.product).join('、')}\n点开「每日签到」看状态或直接领`;
}

// 临期提醒不再占窗口空间：顶栏只留一个小徽章，真正快过期时弹一次窗。
function renderAlerts(d) {
  const { visible, hiddenCount } = expiryAlerts.update(d);
  const chip = $('c-alerts');
  chip.hidden = !visible.length && !hiddenCount;
  const dangerDays = d.settings?.quota?.danger_days ?? 7;
  chip.classList.toggle('danger', visible.some(row => row.group === 'expired-today'
    || (!row.expired && row.dayOffset <= dangerDays)));
  chip.querySelector('span').textContent = visible.length ? `到期 ${visible.length}` : `已隐藏 ${hiddenCount}`;
  chip.title = `${visible.length} 笔到期提醒 · ${hiddenCount} 笔已隐藏`;
  win.setTitle(visible.length ? `(${visible.length} 笔到期提醒) Agent 驾驶舱` : 'Agent 驾驶舱');
  warnExpiring(visible);
}

let expWarnedOn = null;
// 「今天已经提醒过」写两处：后端设置是跨启动的依据，localStorage 只当缓存。
// 只认 localStorage 会每天弹好几次——WebView2 那份 Local Storage 是 LevelDB，
// 进程被强杀时最后一批写入只落半条，下次启动恢复丢掉日志尾部（"dropping N bytes;
// Corruption: checksum mismatch"），而这条标记正好在尾部。判据见 expiry-alerts.js。
function markExpiryWarned(today) {
  expWarnedOn = today;
  try { localStorage.setItem(globalThis.ExpiryAlerts.WARN_KEY, today); } catch { /* 存不下也不影响本次 */ }
  if (S.data?.settings?.general) S.data.settings.general.expiry_warned_on = today;
  // 走设置通道落盘（config.json），失败只影响下次启动会不会再弹一次，不打扰用户
  invoke('set_settings', { patch: { general: { expiry_warned_on: today } } })
    .then((r) => { if (r && typeof r === 'object' && S.data) S.data.settings = r; })
    .catch(() => {});
}
function warnExpiring(rows) {
  if (S.data?.settings?.general?.notify_alerts === false) return;
  if (!rows.some(globalThis.ExpiryAlerts.shouldNotify)) return;
  if (document.querySelector(".modal:not([hidden])")) return;
  const today = globalThis.ExpiryAlerts.localDay(new Date());
  if (expWarnedOn === today) return;
  if (globalThis.ExpiryAlerts.warnedOn(S.data?.settings, localStorage, today)) return;
  markExpiryWarned(today);
  expiryAlerts.open();
}

function showAlerts() {
  expiryAlerts.update(S.data || {});
  expiryAlerts.open();
}

function renderNav(d) {
  // 拖动排序进行中别重建列表：4 秒轮询正好撞在拖拽半路上会让这次拖动失效
  if (appDrag) return;
  const ul = $('applist');
  const box = ul.closest('.side-scroll');
  const keep = box ? box.scrollTop : 0;   // 重建列表会让滚动条弹回顶部，先记住
  clear(ul);
  for (const a of productEntries(d.apps)) {
    const ids = a.runtimeIds || [a.id];
    const accounts = !isLaunchTool(a) && (a.id !== 'claude-desktop' || !!a.runtimeIds);
    const n = accounts ? d.instances.filter(i => ids.includes(i.app) && i.hidden !== true).length : 0;
    // 只有"有窗口"才算这个程序开着：后台驻留的进程不该让侧栏亮绿灯
    const running = d.instances.some((i) => ids.includes(i.app) && i.running)
      || d.procs.some((p) => ids.includes(p.app_id) && (p.windows ?? 1) > 0)
      || a.independent_windows?.some(w => w.running)
      || a.adaptive?.profiles?.some(p => p.running) || !!a.adaptive?.windows?.length;
    const cap = capabilityLabel(a);
    // 「现在用的是哪个号」：共用一份档案的产品以客户端登录态为准（磁盘换号记录不随登录变化）；
    // 只有这个产品压根没有本机直读通道、登录态读不到时，才退回按档案认领关系标。
    const mv = (a.machine && a.machine.value) || {};
    const loggedName = a.shared_profile
      ? (d.instances.find((x) => x.app === a.id && x.logged_in)?.name
          || (mv.ok ? mv.account || '' : ''))
      : '';
    const cur = a.shared_profile
      ? (loggedName ? { name: loggedName, tag: '本机登录中' }
        : (!a.local_quota ? { name: a.swapped, tag: '当前账号' } : { name: '', tag: '' }))
      : { name: a.swapped, tag: '当前账号' };
    // 图标优先级：内置品牌 SVG > 后端从 exe 提取的 PNG > 名字缩写占位（见 appIconNode）
    const icon = appIconNode(a);
    const b = el('button', {
      class: `nav-btn${n ? ' counted' : ''}${running ? ' running' : ''}${a.installed ? '' : ' missing'}`,
      data: { app: a.id },
      aria: { current: S.view === 'agents' && ids.includes(S.cur) },
      title: `${a.name}\n`
        + `${a.installed ? '已安装' : (a.removed ? '暂未找到程序文件' : '未找到可执行文件')} · ${cap}`
        + (a.new ? '\n最近新收录' : '')
        + (cur.name ? `\n${cur.tag}：${cur.name}` : '')
        + '\n按住拖动可上下排位（右键也有 置顶/上移/下移）',
    },
      // 第一行只有圆点 + 图标 + 名字，宽窄变化都靠名字自己省略；账号数绝对定位钉在右边
      el('span', { class: 'nav-main' },
        el('span', { class: 'dot' }),
        icon,
        el('span', { class: 'label' }, a.name)),
      n ? el('span', { class: 'badge count' }, n) : null,
      // 第二行只保留能力标和账号名
      el('span', { class: 'nav-badges' },
        accounts && (cur.name || a.swap_orphan) ? el('span', {
          class: `badge swap${a.swap_orphan ? ' orphan' : ''}`,
          title: a.swap_orphan
            ? `档案目录还指向已删除的账号「${a.swapped}」，点进该程序用「还原默认档案」修好`
            : `${cur.tag}：${cur.name}`,
        }, `⇄${cur.name || a.swapped}`) : null,
        ...capabilityBadges(a, 'cap')));
    b.addEventListener('click', () => {
      if (dragMoved) { dragMoved = false; return; }   // 刚拖完别顺手选中这一项
      S.view = 'agents';
      S.cur = ids.includes(S.cur) ? S.cur : a.id;
      if (a.new) {
        // 点开看过一次就摘掉「新」：先就地改内存（立刻消失），再让后端记下
        a.new = false;
        invoke('action', { payload: { action: 'mark_seen', app: a.id } })
          .catch(() => { a.new = true; });
      }
      render();
    });
    bindNavSort(b, a.id);
    ul.appendChild(el('li', {}, b));
  }
  renderViewlist();   // 下半截 首页/更多/设置 也跟着 settings 每轮重画
  if (box) restoreScroll(box, keep);
}

/* 侧栏拖动排序：按住某一项往上/下拖，亮线表示"插在这一项上面/下面"，松手先就地重排
   （马上看得见），再把整份次序交给后端存进 settings.app_order。
   用 pointer 事件而不是 HTML5 draggable：本应用侧栏宽度分隔线就是这套、实测可靠，
   而 HTML5 拖拽经常 dragstart 根本不触发（合成输入、部分内核尤其明显）。 */
let dragMoved = false;
function bindNavSort(b, id) {
  // 图标是 <img>：不拦原生 dragstart 的话，按住图标拖动会变成"拖图片"，pointerup 就丢了
  b.addEventListener('dragstart', (e) => e.preventDefault());
  b.addEventListener('pointerdown', (e) => {
    if (e.button !== 0 || e.pointerType === 'touch') return;   // 触摸留给滚动
    const y0 = e.clientY;
    let on = false, hit = null;
    const mark = (t, after) => {
      document.querySelectorAll('#applist .nav-btn')
        .forEach((x) => { if (x !== t) x.classList.remove('drop-above', 'drop-below'); });
      if (!t) return;
      t.classList.toggle('drop-above', !after);
      t.classList.toggle('drop-below', after);
    };
    const move = (ev) => {
      if (!on) {
        if (Math.abs(ev.clientY - y0) < 5) return;   // 5px 以内算点击时的手抖
        on = true;
        appDrag = id;
        b.classList.add('dragging');
      }
      const under = document.elementFromPoint(ev.clientX, ev.clientY);
      const t = under && under.closest('#applist .nav-btn');
      if (!t || t === b) { hit = null; mark(null); return; }
      const r = t.getBoundingClientRect();
      const after = ev.clientY > r.top + r.height / 2;
      hit = { id: t.dataset.app, after };
      mark(t, after);
    };
    const up = () => {
      document.removeEventListener('pointermove', move, true);
      document.removeEventListener('pointerup', up, true);
      document.removeEventListener('pointercancel', up, true);
      b.classList.remove('dragging');
      mark(null);
      if (!on) return;
      dragMoved = true;          // 松手落在原处时别让 click 把它当成"选中"
      appDrag = null;            // 先解锁，否则 applyNavSort 里的 render() 会被 renderNav 跳过
      if (hit && hit.id && hit.id !== id) applyNavSort(id, hit.id, hit.after);
      else render();
    };
    document.addEventListener('pointermove', move, true);
    document.addEventListener('pointerup', up, true);
    document.addEventListener('pointercancel', up, true);
  });
}

function applyNavSort(fromId, toId, after) {
  const apps = ((S.data && S.data.apps) || []).slice();
  const i = apps.findIndex((a) => a.id === fromId);
  if (i < 0) return;
  const moved = apps.splice(i, 1)[0];
  const j = apps.findIndex((a) => a.id === toId);
  if (j < 0) return;
  apps.splice(after ? j + 1 : j, 0, moved);
  S.data.apps = apps;
  render();
  invoke('action', { payload: { action: 'app_reorder', app: fromId, ids: apps.map((a) => a.id) } })
    .then((r) => { if (!r.ok) { toast(r.msg, false); load(); } });
}

/* 视图切换只换右栏内容：每页自己分「左菜单 + 右内容」，标题栏固定不滚 */
function renderViews() {
  for (const v of ['home', 'agents', 'sessions', 'usage', 'collab', 'keys', 'plans', 'proxy', 'remote', 'checkin', 'ext', 'settings']) {
    $(`view-${v}`).hidden = S.view !== v;
  }
}

/* ---------------- 首页（落地页） ----------------
   一进来先回答三个问题：这台机器上有什么、今天要处理什么、现在能一键做什么。
   两个主操作是"一键刷新全部额度"和"一键签到"——以前它们散在各个页面里，
   要一家一家点。 */
function homeGo(appId) {
  S.view = 'agents';
  if (appId) S.cur = appId;
  render();
}

/* 到账提示：后台把"待观察"的那几家读回来，到账了就写进 checkin.arrived。
   这里认新的 id 弹一条——她说的"下方操作提示区"就是这排 toast。 */
function notifyArrivals(dc) {
  for (const n of (dc && dc.arrived) || []) {
    const id = n.id || '';
    if (!id || S.checkinSeen[id]) continue;
    S.checkinSeen[id] = true;
    toast(n.text || '有积分到账了', true);
  }
}

function homeStat(label, value, sub, cls) {
  return el('div', { class: `hstat${cls ? ` ${cls}` : ''}` },
    el('span', { class: 'hstat-l' }, label),
    el('b', { class: 'hstat-v' }, value),
    sub ? el('span', { class: 'hstat-s' }, sub) : null);
}

/* 本地时钟文本（HH:MM:SS，24 小时制）：首页标题右边那个时间用它逐秒走。
   别改回后端 d.now——那是快照时刻，只跟轮询跳格。 */
function clockText() {
  const n = new Date();
  const p = (v) => String(v).padStart(2, '0');
  return `${p(n.getHours())}:${p(n.getMinutes())}:${p(n.getSeconds())}`;
}
let homeClockTimer = null;
/* 一秒一次只改 #home-clock 的文字，不触发 render()：
   整页重建会把滚动位置和正在输入的框一起带走 */
function startHomeClock() {
  if (homeClockTimer) return;
  homeClockTimer = setInterval(() => {
    const n = document.getElementById('home-clock');
    if (n) n.textContent = clockText();
  }, 1000);
}

function renderHome(d, loading = false) {
  const host = $('home-body');
  if (!host) return;
  const pb = host.closest('.pagebody');
  const keep = pb ? pb.scrollTop : 0;
  clear(host);
  // 标题右边那串时间原来是后端 d.now——那是"生成这份快照的时刻"（state.rs 的 build_state），
  // 只在轮询那一拍（默认 4 秒）才换一次，秒数一次跳好几格，看着就不像钟。
  // 数据仍按轮询刷，但这一格改成前端逐秒走的真时钟，只换文字、不重画整页。
  const sub = $('home-sub');
  sub.textContent = `${d.stats.agents} 个程序 · ${d.stats.instances} 个账号`;
  if (d.now) sub.append(' · ', el('span', { id: 'home-clock' }, clockText()));

  const chk = d.checkin || {};
  const items = chk.items || [];
  const claimable = items.filter((x) => x.claimable === true && !x.error);
  const signed = items.filter((x) => x.signed_today === true);
  const alerts = loading ? [] : expiryAlerts.visible().filter(row => !row.expired && row.fresh).map(row => ({
    app_id: row.appId, app: row.app, name: row.account, label: row.type,
    days: row.dayOffset, expires: row.expires, left: row.amount, unit: row.unit,
  }));
  const urgent = alerts.filter((a) => (a.days ?? 999) <= 7);
  const job = d.alljob || null;
  const running = job && job.running;

  // ① 今天的待办 + 两个主操作
  const todo = [];
  if (chk.placeholder) todo.push('签到状态正在读（列表已经先摆出来了，状态一两秒内补上）');
  if (claimable.length) todo.push(`${claimable.length} 家今天还能领：${claimable.map((x) => x.name || x.product).join('、')}`);
  else if (!chk.placeholder && items.length) todo.push('今天的签到都领完了');
  if (urgent.length) todo.push(`${urgent.length} 笔积分 7 天内到期`);
  if (d.stats.running) todo.push(`${d.stats.running} 个程序正在跑`);

  const hero = el('div', { class: 'hhero' },
    el('div', { class: 'hhero-t' },
      el('h2', {}, '今日待办'),
      el('p', { class: 'hhero-sub' }, loading ? '正在读取运行状态…' : todo.length ? todo.join(' · ') : '暂无待办')),
    el('div', { class: 'hhero-b' },
      btn(running ? '↻ 正在刷新…' : '↻ 一键刷新全部额度', 'primary lg', () => refreshAllQuota(),
        '把每个账号的额度读一遍：能走官网读逐包明细，读不到退本机/服务端汇总。'
        + '这一轮在后台跑，进度就在按钮下面。'),
      // 都领完了就别再摆"一键签到"：点了只会摊出一张空清单。状态还没读到（placeholder）、
      // 一家都没读到（items 空）或还有可领的，才给签到按钮；确认领完换成进签到页看明细——
      // 这两个按钮的位置要的是"现在能干什么"（2026-10-25 她圈的：都领完了还挂着一键签到）
      ...(chk.placeholder || claimable.length || !items.length
        ? [btn('✓ 一键签到', 'primary lg', () => claimAllCheckin(),
            '把今天能领的一次领掉：先摊清单给你确认，领走的当日名额退不回来。')]
        : [btn('✓ 今日已领完 · 看明细', 'lg', () => { S.view = 'checkin'; render(); },
            `${signed.length}/${items.length} 家今天都领完了；去每日签到页看明细和领取记录。`)])));
  if (loading) hero.querySelectorAll('button').forEach(button => { button.disabled = true; });
  if (job) {
    const pct = job.total ? Math.round((job.done / job.total) * 100) : 0;
    hero.appendChild(el('div', { class: 'hjob' },
      el('span', { class: 'hjob-t' },
        running
          ? `正在读 ${job.done}/${job.total}${job.current ? `：${job.current}` : ''}`
          : `上次刷新：${job.total} 个账号，成功 ${job.ok} / 失败 ${job.fail}`
            + (job.finished_at ? ` · ${stampTime(job.finished_at)}` : '')),
      running ? el('div', { class: 'hbar' }, el('i', { style: `width:${pct}%` })) : null,
      !running && job.log && job.log.length
        ? el('div', { class: 'hjoblog' }, ...job.log.filter((x) => !x.ok).slice(0, 4)
            .map((x) => el('div', { class: 'hjobbad' }, `${x.app} / ${x.name}：${x.msg || '没读到'}`)))
        : null));
  }
  host.appendChild(hero);

  // ② 统计磁贴
  host.appendChild(el('div', { class: 'hstats' },
    homeStat('已列出程序', String(d.stats.agents), loading ? null : `${d.stats.auto} 个是自动发现的`),
    homeStat('账号', String(d.stats.instances), loading ? null : `${d.stats.running} 个程序正在跑`),
    homeStat('临期积分', loading ? '—' : String(alerts.length), loading ? null : urgent.length ? `其中 ${urgent.length} 笔 7 天内到期` : '30 天内到期的笔数',
      alerts.length ? 'warn' : ''),
    homeStat('今日签到', loading ? '—' : `${signed.length}/${items.length || '—'}`,
      loading ? null : chk.placeholder ? '正在读状态' : (claimable.length ? `${claimable.length} 家还能领` : '都领完了'),
      claimable.length ? 'go' : '')));

  // ③ 两栏：临期积分 / 今日待领取。
  //    容器在 #home-body **外面**（index.html 里 #home-cols），夹在「福利活动」和「运行中的进程」
  //    之间——她 11-05 晚定的首页顺序：今日待办 → 统计磁贴 → 我的 Agent → 福利活动 →
  //    临期/待领取 → 运行中的进程。所以这里只往容器里填，不再 append 到 home-body 末尾。
  const cols = $('home-cols');
  const acard = el('section', { class: 'panel' },
    el('header', { class: 'panelhead' }, el('h2', {}, '临期积分'),
      loading || alerts.length ? null : el('span', { class: 'sub' }, '30 天内无到期额度')),
    el('div', { class: 'hlist' },
      ...(alerts.length
        ? alerts.slice(0, 8).map((a) => el('button', {
            class: `hrow${(a.days ?? 999) <= 7 ? ' urgent' : ''}`, type: 'button',
            onclick: () => homeGo(a.app_id),
          },
            el('span', { class: 'hrow-l' }, `${a.app} · ${a.name}${a.label ? ` · ${a.label}` : ''}`),
            el('span', { class: 'hrow-r' }, `剩 ${nfmt(a.left)}${a.unit ? ` ${utxt(a.unit)}` : ''}`),
            el('span', { class: `hrow-x ${expCls(a.days, false)}` }, expText(a.days, a.unit, a.expires))))
        : [el('p', { class: 'qempty' }, loading ? '正在读取…' : '没有临期的积分。')])));
  const ccard = el('section', { class: 'panel' },
    el('header', { class: 'panelhead' }, el('h2', {}, '今日待领取'),
      el('span', { class: 'sub' }, chk.fetched_at ? `状态查于 ${stampTime(chk.fetched_at)}` : '还没查到')),
    el('div', { class: 'hlist' },
      ...(claimable.length
        ? claimable.map((x) => el('button', {
            class: 'hrow', type: 'button',
            onclick: () => { S.view = 'checkin'; render(); },
          },
            el('span', { class: 'hrow-l' }, x.name || x.product),
            el('span', { class: 'hrow-r' }, x.reward != null ? `${x.reward} ${x.unit || '积分'}` : '—'),
            el('span', { class: 'hrow-x go' }, ciActionWord(x))))
        : [el('p', { class: 'qempty' }, loading ? '正在读取…' : chk.placeholder ? '正在问各家今天的状态…' : '今天没有可领的了。')])));
  if (cols) {
    clear(cols);
    cols.appendChild(acard);
    cols.appendChild(ccard);
  }

  // ④ 我的 Agent：平铺成一片紧凑卡片，一块矩形＝一个程序，不留空。
  //    左边图标 + 名字（第二行是能力标和当前账号），右边三列「运行 / 账号 / 签到」挤成一行。
  //    档案、临期不再占卡面（她 11-05："档案和临期可以省略了"），要看的都在悬停提示里；
  //    临期只在真有的时候多挂一个小角标，没有就一个字都不占。
  //    开没开同时用两处说：名字前的圆点（同侧栏那套绿点/灰点）+ 整块边框的流光绿
  //    （CSS .hacard.on），扫一眼就知道谁开着。
  // 卡面用的短词：那一格只有 44px，"活动未开""状态未知"会顶到隔壁的「账号」列。
  // 完整说法留给悬停提示（signTip 用的是这张表之外的原文）。
  const ciWord = { done: '已签', claimable: '可领', off: '未开', error: '读不到' };
  const apps = productEntries(d.apps || []);
  let runningApps = 0;
  let residentApps = 0;
  const cards = apps.map((a) => {
    const ids = a.runtimeIds || [a.id];
    const tool = isLaunchTool(a);
    const insts = tool ? [] : (d.instances || []).filter(i => ids.includes(i.app));
    const visInsts = insts.filter(i => i.hidden !== true);
    const mv = (a.machine && a.machine.value) || {};
    const logged = a.shared_profile
      ? (insts.find((x) => x.logged_in)?.name || (mv.ok ? mv.account || '' : ''))
      : (a.swapped || '');
    // 2026-12-10 口径：活着就算在跑。窗口开着的亮绿流光；只在托盘驻留的亮"驻留"态，
    // 不再出现"Agent 明明活着、卡片却是灰的"（她圈过的豆包/WorkBuddy AI 全是这种）。
    const procRow = (d.procs || []).find((p) => ids.includes(p.app_id) && (p.count ?? 0) > 0);
    const instRunning = insts.some((i) => i.running);
    const run = instRunning || !!procRow;
    // 纯驻留：程序有进程、但这张卡没有任何实例窗口开着、程序也没有可见窗口
    const residentOnly = !!procRow && !instRunning && (procRow.resident === true);
    if (run) runningApps += 1;
    if (residentOnly) residentApps += 1;
    const aAlerts = alerts.filter((x) => x.app_id === a.id).length;
    const ci = insts.map((i) => i.checkin).find((c) => c && c.state);
    // 桌面客户端不是"多开/换号"那套，单独说一句（跟账号页 topbar 上的能力标一致）
    const desktop = !a.runtimeIds && a.id === 'claude-desktop';
    const cap = loading ? '' : capabilityLabel(a);
    // 档案不占卡面（她 11-05："档案和临期可以省略了"）：这一列拿掉之后，
    // 名字能多分到 ~85px，长名字（DeepSeek Harness / Claude Code CLI）才不用截断。
    const archive = desktop ? '桌面客户端' : !visInsts.length ? '没有账号' : a.shared_profile ? '共用一份档案' : '各自独立档案';
    // 签到：卡上只放状态，每日额度挂在悬停提示里（那一格只有 ~30px 宽）
    const sign = ci ? (ciWord[ci.state] || '未知') : '—';
    const signTip = ci && ci.reward != null ? `${sign} · 每日 ${ci.reward}` : sign;
    // 卡面第二行：能力标在左、账号数/签到在右，一行挤满——她 11-06：
    // "列宽砍一半，两列变四列都绰绰有余"。右侧那两列竖排标签在 170px 卡宽里塞不下。
    const meta = el('span', { class: 'hacard-meta' },
      el('span', { class: 'hm' }, visInsts.length ? `${visInsts.length} 账号` : '没账号'),
      sign === '—' ? null : el('span', {
        class: `hm${ci.state === 'claimable' ? ' go' : ''}`, title: signTip,
      }, sign));
    const glow = run ? el('span', { class: 'hacard-glow', 'aria-hidden': 'true' }) : null;
    if (glow) {
      glow.innerHTML = '<svg><rect pathLength="100"/><rect class="comet" pathLength="100"/></svg>';
    }
    const stateTip = !run ? '没在跑'
      : residentOnly ? '托盘驻留中（进程活着，窗口收进托盘）'
      : '有窗口在跑';
    return el('button', {
      class: `hacard${run ? (residentOnly ? ' resident' : ' on') : ''}${a.installed ? '' : ' missing'}`,
      type: 'button',
      onclick: () => homeGo(a.id),
      title: loading ? a.name : `${a.name}\n${stateTip}`
        + ` · ${cap}`
        + (desktop || tool ? '' : `\n${insts.length} 个账号 · ${archive}`)
        + (logged ? `\n当前登录：${logged}` : '')
        + (aAlerts ? `\n${aAlerts} 笔临期` : '')
        + (a.installed ? '' : '\n可执行文件已不存在'),
    },
      // 运行中的流光：一圈绿边 + 一颗沿边框匀速跑的亮点。
      // 用 SVG 的 stroke-dashoffset 而不是"转一块锥形渐变"——锥形渐变在宽扁的矩形上
      // 沿长边飞快、沿短边几乎停住，就是她说的"一会加速一会减速"。
      // pathLength="100" 把整条周长归一化成 100，dasharray 6 94 就是"6% 亮、94% 暗"，
      // 动画位移 -100 正好一圈接上，不管卡片多宽多高，速度都是每秒 100/2.6 ≈ 38% 周长。
      glow,
      el('span', { class: 'hacard-l' },
        appIconNode(a),
        el('span', { class: 'hacard-id' },
          el('span', { class: 'hacard-n' },
            el('i', { class: 'hacard-dot', 'aria-hidden': 'true' }),
            el('span', { class: 'hacard-nm', title: a.name }, a.name),
            aAlerts ? el('i', { class: 'hacard-alert', title: `${aAlerts} 笔临期` }, String(aAlerts)) : null),
          el('span', { class: 'hacard-sub' },
            cap ? el('span', { class: 'hacard-cap' }, cap) : null,
            desktop || tool ? null : meta))));
  });
  host.appendChild(el('section', { class: 'panel' },
    el('header', { class: 'panelhead' },
      el('h2', {}, '我的 Agent'),
      apps.length ? el('span', { class: 'sub' },
        loading ? `共 ${apps.length} 个程序`
          : residentApps
            ? `${runningApps} 个在跑（${residentApps} 个在托盘） · 共 ${apps.length} 个程序`
            : `${runningApps} 个在跑 · 共 ${apps.length} 个程序`) : null),
    el('div', { class: 'hagents' },
      ...(cards.length ? cards : [el('p', { class: 'qempty' }, '还没有收录任何程序。')]))));

  if (pb) restoreScroll(pb, keep);
}

/* 一键刷新全部额度：后端起后台任务，这里只管点火 + 提示，进度靠 4 秒轮询自己长出来 */
async function refreshAllQuota() {
  const r = await invoke('action', { payload: { action: 'refresh_all' } })
    .catch((e) => ({ ok: false, msg: String(e) }));
  toast((r && r.msg) || '没起起来', !!(r && r.ok));
  load();
}

/* 一键签到：先把今天能领的摊出来让她点头，再一家一家领。
   领是写操作，所以即使叫"一键"也必须有这一下确认。 */
/* 一键签到：把今天能做的全做一遍。
   2026-10-17 改两件事：
   ① 只走**产品行**——按账号展开之后，账号行也会带 claimable，照它们再领一次
      会把同一家的当日名额重复消耗；
   ② 确认清单逐家写清"这一步到底做什么"（领积分 / 发一句对话 / 派出），
      不再笼统说"领今天的签到积分"——活跃地图和旅行猫根本不是"领"。
   她问"领完当日名额就用掉了，撤回不了"是什么意思：那就是一句"领了退不回来"的告警，
   现在换成白话，并且说清结果会记进日志。 */
async function claimAllCheckin() {
  const pick = (d) => ((d && d.items) || []).filter(
    // 隐藏的账号、以及"名下账号全隐藏"的产品行都不在一键范围内——她藏起来就是为了不再领
    (x) => x.claimable === true && !x.error && x.scope !== 'account'
      && x.hidden !== true && x.all_hidden !== true
      // 只能手动领的（小浣熊）不进一键：它点了也不会领，列进来只是骗她一次确认
      && x.manual_claim !== true);
  let items = pick(S.checkin);
  if (!items.length) {
    // 手上这份可能是旧的，也可能刚开机还没查回来。刷新现在是**后台跑**（立刻回快照），
    // 所以不能像以前那样"调一次就拿到新结果"：先让它去刷，再等几秒轮着看。
    // 最长等 6 秒——查一圈本来就要几秒，等不到就老实说"还没查回来"，别硬领。
    await invoke('action', { payload: { action: 'checkin_refresh' } }).catch(() => null);
    for (let i = 0; i < 8 && !items.length; i++) {
      await new Promise((r) => setTimeout(r, 800));
      const v = await invoke('action', { payload: { action: 'checkin_view' } }).catch(() => null);
      if (v && v.ok) { S.checkin = v; items = pick(v); }
      if (v && v.ok && !v.refreshing) break;
    }
  }
  if (!items.length) { toast('今天没有可领的（或者各家状态还没查回来，稍等一下再点）', true); load(); return; }
  const lines = items.map((x) => {
    const name = x.name || CI_NAMES[x.product] || x.product;
    const what = x.mode === 'travel' ? '派出猫猫（到点了再回来领）'
      : x.mode === 'activity' ? '发一句对话打卡'
        : `领 ${x.reward != null ? `${x.reward} ${x.unit || '积分'}` : '今天的积分'}`;
    return `· ${name} —— ${what}`;
  });
  const yes = await askConfirm(
    `今天有 ${items.length} 家可以处理，逐家这样做：\n\n${lines.join('\n')}\n\n`
    + '这些都是"当天一次"的操作：做过就用掉了，不能撤销、也不能重来。'
    + '逐条结果会记进下面的「领取日志」。',
    { title: '一键签到', okText: `开始这 ${items.length} 家` });
  if (!yes) return;
  let ok = 0, no = 0;
  const bad = [];
  for (const x of items) {
    const r = await invoke('action', { payload: { action: 'checkin_claim', app: '', store: x.product } })
      .catch((e) => ({ ok: false, msg: String(e) }));
    const y = (r && r.result) || {};
    if (y.claimed || y.already || y.settling) ok += 1;
    else { no += 1; bad.push(`${x.name || x.product}：${y.message || y.error || (r && r.msg) || '没领成'}`); }
  }
  toast(`一键签到：${ok} 家已处理${no ? `，${no} 家没成` : ''}`, no === 0);
  if (bad.length) for (const b of bad.slice(0, 3)) toast(b, false);
  await invoke('action', { payload: { action: 'checkin_refresh' } }).catch(() => null);
  load();
}

/* ---------------- 每日签到 ---------------- */
/* agenthub 那套 store 名与驾驶舱的程序 id 不完全一样（Trae 两边就不同名），
   名字在这张表里给全，别去 S.data.apps 里猜——猜错的表现是这一行显示成空白产品名 */
const CI_NAMES = {
  workbuddy: 'WorkBuddy', 'workbuddy-intl': 'WorkBuddy AI',
  'workbuddy-activity': 'WorkBuddy 活跃地图', 'workbuddy-travel': 'WorkBuddy 旅行猫',
  'trae-cn': 'Trae CN', minimax: 'MiniMax Code', astudio: 'AStudio',
  'qoder-cn': 'Qoder CN', qoder: 'Qoder', raccoon: '商汤小浣熊', doubao: '豆包',
};
/* 每家的计量单位：豆包发的是「额度」、玻尔是「光子」，其余签到产品是「积分」；
   活跃地图是打卡型活动，单位写「活跃」。后端 store_unit 是同一套口径——
   新日志自带 unit，老日志没有这一栏时按这张表回落，别一律写死「积分」。 */
const CI_UNITS = { doubao: '额度', bohrium: '光子', 'workbuddy-activity': '活跃' };
function ciUnit(x) {
  return utxt(x.unit || CI_UNITS[x.store] || '积分');
}
let ciLoading = false;

/* 进页面 / 点刷新 / 领完才真去问一次，4 秒轮询绝不重打。
   `checkin_view` 现在**立刻返回**（缓存，或上次落盘的那一份）+ 后台去刷，所以这里
   不会再有"进一次等半天"；真正刷出来的那份由 4 秒一轮的 state 带回来
   （见 render() 里同步 S.checkin 的那两行）。「刷新状态」按钮走 checkin_refresh，
   那一下是同步的——她明确点了要等结果，那就等。 */
async function loadCheckin(force) {
  if (ciLoading) return;
  const cur = S.checkin;
  if (!force && cur && cur.ok && (Date.now() / 1000 - (cur.fetched_at || 0)) < 120) return;
  ciLoading = true;
  if (force) toast('正在问各家今天的状态…', true);
  const r = await invoke('action', { payload: { action: force ? 'checkin_refresh' : 'checkin_view' } })
    .catch((e) => ({ ok: false, msg: String(e) }));
  ciLoading = false;
  // 「刷新状态」现在立刻返回：它只是把后台那轮叫起来，结果由 4 秒一轮的 state 带回来。
  // 所以提示要改口——不能再说"状态已更新"，那是同步时代的话。
  const started = !!(r && r.ok && r.refreshing);
  if (r && r.ok) {
    // 别用旧的把新的盖回去：后台刷出来的那份可能比这次返回的还新
    if ((r.fetched_at || 0) >= ((S.checkin || {}).fetched_at || 0)) S.checkin = r;
  } else if (!cur) {
    S.checkin = r || { ok: false, msg: '没读到' };
  }
  if (force) {
    toast(started ? '已开始刷新，结果几秒后自己更新'
      : (r && r.ok ? '状态已更新' : `读不到：${(r && r.msg) || '未知'}`), !!(r && r.ok));
  }
  renderCheckin();
}

/* 状态列说什么：词和样式分开给，首页概览要的是同一句话。
   `pending` 是"这次还没读到"——列表已经画出来了，状态正在补，不该写成"状态未知"。 */
function ciState(it) {
  const w = it.words || {};
  // 藏起来的号没有状态可言：它不是"没读到"，是我们有意不问
  if (it.hidden === true) return { cls: 'off', word: '已隐藏' };
  if (it.pending) return { cls: 'pending', word: '查询中…' };
  // 这次没读到（服务端回空列表，或者没拿到客户端设备令牌）：要写成"没读到"，
  // 不能落到最底下那句"状态未知"——那句等于把"我们没问出来"和"厂商没给"混成一件事
  if (it.unreadable) return { cls: 'bad', word: '这次没读到' };
  // 共用一份登录态的行：这个号自己读不到状态，别写"状态未知"（那像出错）
  if (it.shared) return { cls: 'off', word: '共用登录态' };
  if (it.error) return { cls: 'bad', word: '读不到' };
  // 旅行猫是状态机不是签到：在路上要说"猫猫在路上"，写成"状态未知"等于什么都没说
  if (it.mode === 'travel') {
    if (it.next_action === 'wait') return { cls: 'wait', word: w.wait_badge || '猫猫在路上' };
    // 到达未领必须先于"今天已领取"判：跨天领（昨晚那趟今天领）时 signed_today 也是 true，
    // 先判 done 会把眼前这趟没领的盖成"今天已领取"（2026-10-25 漏领 5 积分那次）
    if (it.next_action === 'claim') return { cls: 'go', word: w.arrive_badge || '猫猫到了' };
    if (it.next_action === 'depart') return { cls: 'go', word: w.home_badge || '猫猫在家' };
  }
  if (it.signed_today === true) return { cls: 'done', word: w.done || '今天已签' };
  // 补满式签到：今天没领，但**也没得领**（每日额度已经补满，用掉一些才能再领）。
  // 必须和「已签」「可领」都分开——老师 2026-12-15：「如果今天已经满了，
  // 就显示『余额已满』」，而不是显示可领然后点一次注定失败的请求。
  if (it.is_full === true) return { cls: 'off', word: w.full || '余额已满' };
  if (it.claimable === true) return { cls: 'go', word: w.go || '今天可领' };
  // 这台机器上压根没登过那个号：直接写「未登录」，别写成"状态未知"或"没读到"
  if (it.not_logged_in) return { cls: 'off', word: '未登录' };
  // 接口两条都正常返回、只是今天还没到账：那是"还没登录过"，不许画成红色"读不到"
  if (it.need_login) return { cls: 'wait', word: w.wait || '今天还没登录' };
  // 活动是开着的、今天也确实没有可领项：这是一个**确定**的答案，不是"未知"
  // 中转站站方暂停签到（enabled=false）：照站内说法说「签到暂停」，别混进「活动未开」
  if (it.kind === 'relay' && it.activity_on === false) return { cls: 'off', word: w.off || '签到暂停' };
  if (it.activity_on === true) return { cls: 'off', word: '没有可领活动' };
  if (it.activity_on === false) return { cls: 'off', word: '活动未开' };
  return { cls: 'off', word: '状态未知' };
}

/* 操作列该写哪个词——**这一列讲的是"现在这一步要做什么"**，不是状态复读：
   已领完 ≠ 不用领 ≠ 可领；旅行猫还有 派出 / 等待 / 领取 三个真动作。
   （她 2026-10-15 圈出来："不用领和已领完完全是两个概念"） */
function ciActionWord(it) {
  const w = it.words || {};
  if (it.error) return '';
  if (it.unreadable) return '没读到';
  if (it.shared) return '切到该号';
  if (it.mode === 'travel') {
    if (it.next_action === 'depart') return w.depart || '派出';
    if (it.next_action === 'wait') return w.wait || '等待中';
    if (it.next_action === 'claim') return w.claim || '领取';
    return w.done_act || '今天已领完';
  }
  // 只能手动领的（商汤小浣熊 2026-12-09 起上了人机验证）：这一列讲"现在要做什么"，
  // 那就是"去客户端点一下"，不写"立刻签到"——写了等于骗她点一个不会发生的事。
  if (it.manual_claim) {
    return it.signed_today === true
      ? (w.done_act || '今天已领完')
      : (w.act || '打开客户端领取');
  }
  if (it.signed_today === true) return w.done_act || '今天已领完';
  // 补满式：满了就直说「余额已满」，不写「立刻签到」——
  // 写了等于骗她点一个注定失败的按钮（按钮本身也是灰的）。
  if (it.is_full === true) return w.full || '余额已满';
  if (it.claimable === true) return w.act || (it.mode === 'activity' ? '发一句对话' : '立刻签到');
  return '今天不用领';
}

/* 产品行的「已签」汇总里，这一条账号行该不该进分母。
   进：今天有可签的事或已经签过（已签 / 可领 / 待登录），以及状态没问出来的（查询中 / 没读到 / 出错）——
       这些不能替它判「不用领」，否则会把没读到写成「全部已领完」。
   不进：明确「今天没事」的（活动未开、余额已满，或活动开着但服务端没挂可领项）。
   活动状态整个不知道（activity_on 既不是 true 也不是 false）→ 保守起见照旧进分母。 */
function ciAggCounts(k) {
  if (k.signed_today === true || k.claimable === true || k.need_login === true) return true;
  if (k.pending === true || k.unreadable === true || !!k.error) return true;
  if (k.is_full === true || k.activity_on === false || k.activity_on === true) return false;
  return true;
}

function ciBadge(it) {
  const s = ciState(it);
  return el('span', { class: `ci-badge ${s.cls}` }, s.word);
}

/* 已完成 / 无需领取的那一格：跟「今天已领完」同一颗按钮，只是禁用。
   WorkBuddy AI 原先用 <span class="ci-used"> 单独画，字号一样但对不上按钮的内边距（3px 8px vs 5px 11px）、
   圆角（6px vs 7px）、没有边框，同一列里一眼就看得出两套东西。
   2026-12-02 在 fix/checkin-completed-control 分支上修过一次（41a392d），但那条分支一直没合进主线，
   界面就退回原样了——所以这里直接内建，不再让调用方自己拼 class。 */
function ciCompletedAction(label, title) {
  return el('button', { type: 'button', class: 'btn sm ci-complete', disabled: true, title }, label);
}

/* 一行一个按钮，写的是"这一步到底要做什么"。写操作（领取 / 发对话 / 派出）都要先确认。
   2026-10-17 改：登录那一步不再叫"打开客户端登一次"（她原话"太难听了，一点也不书面化"），
   也不再要求她登完回来点第二次——按钮自己会等、会领。 */
function ciAction(it, name) {
  // 隐藏的号：这一列只留一个「恢复」。它不查、不领，摆个领取按钮等于骗她点
  if (it.hidden === true) {
    return btn('恢复', 'sm ci-ext', () => toggleAccountHidden(it, false),
      '把这个号放回签到列表：下一轮刷新会读回它自己的状态，之后照常能签');
  }
  // 名下账号卡全被藏起来的产品行：它签的是"本机现在登着的那个号"，而那个号正是被藏的一个。
  // 按钮不能装成还能点——先让她把要签的号恢复出来。
  if (it.all_hidden === true) {
    return btn('名下账号已隐藏', 'sm', () => {},
      '这家的账号卡都隐藏了：先点下面「显示」把那几行摆出来，再逐个「恢复」，否则这一行签的是被藏起来的号');
  }
  if (it.pending) {
    return btn('查询中…', 'sm', () => {}, '状态正在读，马上就有');
  }
  // 中转站：没有客户端可拉，令牌在保管箱里，能做的就是「签到」和「重读状态」。
  // 和其它行分开判断，避免走到下面那套"拉起客户端登录"的逻辑里（它没有 app）。
  if (it.kind === 'relay') {
    if (it.error) {
      return btn('读不到', 'sm', () => loadCheckin(true), it.error);
    }
    if (it.signed_today === true) {
      return ciCompletedAction('今天已签', `${it.note || '今天这份已经到手了'}，明天再来`);
    }
    if (it.activity_on === false) {
      return ciCompletedAction((it.words || {}).off || '签到未开', it.note || '这个站没开签到');
    }
    // ⚠ **余额已满就不能再给「签到」按钮**（2026-12-16 老师：
    // 「既然余额已满，那签到按钮就可以先用白色先写一个『暂时无需补充』…
    //  非显示着签到按钮做什么，这么不懂得变通」）。
    //
    // 补满式签到是「补到目标额为止」：额度满了就没有可领的，点了也是白点一次
    // POST。给一个注定失败的按钮比不给更糟——用户会以为哪里坏了。
    // 建成白色禁用按钮（和「今天已签」同一套视觉），文案说清是「满了」不是「坏了」。
    if (it.is_full === true) {
      const w = it.words || {};
      return ciCompletedAction(
        w.full || '暂时无需补充',
        w.full_hint || '今天的每日额度已经补满；用掉一些之后才能再领');
    }
    // 别的「今天没得领」也一样：不给注定失败的按钮
    if (it.claimable !== true) {
      return ciCompletedAction('暂时无需补充',
        it.note || '现在没有可领的；点了也是白点');
    }
    return btn('签到', 'sm primary', async () => {
      const r = await invoke('action', { payload: { action: 'relay_claim', id: (it.product || '').replace(/^relay:/, '') } });
      const x = (r && r.result) || r || {};
      toast(x.ok ? (x.message || '已签到') : (x.error || '签到失败'), !!x.ok);
      loadCheckin(true);
    }, '立刻在这个中转站签一次到；领完会回读确认');
  }
  const key = ciKey(it);
  // 共用一份登录态的行（Trae CN / MiniMax / AStudio 这类）：这一行读不到它自己的状态，
  // 能做的是"切到该号"——切过去之后整机登录态就是它，产品级那一行会跟着变。
  if (it.shared) {
    const has = !!it.app && !!it.account;
    const b = btn('切到该号', 'sm', async () => {
      const yes = await askConfirm(
        `把「${name}」切成这台机器当前使用的账号？\n\n`
        + `「${it.name || it.product}」的登录态是整机一份，切过去会把现在这个号换下来；`
        + '驾驶舱存过它的话随时能切回来。',
        { title: '切换账号' });
      if (!yes) return;
      const r = await invoke('action', { payload: { action: 'auth_switch', app: it.app, name: it.account } })
        .catch((e) => ({ ok: false, msg: String(e) }));
      toast((r && (r.msg || r.error)) || '已切换', !!(r && r.ok));
      setTimeout(() => loadCheckin(true), 2000);
    }, has ? (it.note || '这个号自己读不到签到状态，切过去再看') : '这个号还没存过登录态，先在客户端登它一次');
    if (!has) b.disabled = true;
    return b;
  }
  // 只能手动领的那档（商汤小浣熊）：驾驶舱不代领，只把客户端拉到前台。
  // 后端 ci_raccoon 已经不发任何写请求，这里点下去也不该假装在领——
  // 文案写清"打开客户端"，剩下那张「今日积分待领取」卡片由她本人点（要过人机验证）。
  if (it.manual_claim) {
    if (it.signed_today === true) {
      return ciCompletedAction('今天已领完', it.note || '今天这份已经到手了，明天再来');
    }
    return btn('打开客户端领取', 'sm primary',
      () => openClient(it.app || 'raccoon', it.name || '商汤小浣熊'),
      it.note || '每日积分要本人在客户端点「领取积分」（带人机验证），脚本代领会被风控');
  }
  if (it.need_login) {
    // 已经点过、正在等它登录：不再让她点第二下
    if ((S.ciWait || {})[key]) {
      return btn('等待登录…', 'sm', () => {}, '客户端已经拉起来了：登进去之后我会自动把今天这份领掉');
    }
    const b = btn('登录并领取', 'sm primary', async () => {
      if (b.disabled) return;
      b.disabled = true;
      // app 必须显式带上：store 名与 app id 不是一回事（Trae 两边叫 trae-cn / traework-cn）
      const r = await invoke('action', {
        payload: { action: 'checkin_login_claim', app: it.app || '', store: it.product, account: it.account || '' },
      }).catch((e) => ({ ok: false, msg: String(e) }));
      b.disabled = false;
      if (!r || !r.ok) {
        toast((r && (r.msg || r.error)) || '拉不起来客户端', false);
        return;
      }
      S.ciWait = S.ciWait || {};
      S.ciWait[key] = Date.now();
      toast(r.msg || '已开始等登录', true);
      renderCheckin();
    }, '一条龙：拉起客户端 → 你登进去 → 自动把今天这份领掉，不用回来点第二次');
    return b;
  }
  const w = it.words || {};
  const travel = it.mode === 'travel';
  const act = it.mode === 'activity';      // 活跃地图那种"当天用过就送"的打卡，不是签到
  // 旅行猫三个真动作；到了才能领、领过就不能再派
  const step = travel ? (it.next_action || 'wait') : '';
  const doable = travel
    ? (step === 'depart' || step === 'claim')
    : (it.claimable === true);
  const label = ciActionWord(it);
  const title = it.unreadable
    ? '这次没读到这一家的活动列表——点这一行最右边的 ↻ 重试，或者到客户端里点「领取」'
    : !doable
    ? (travel
      ? (step === 'wait'
        ? `猫猫还在路上${it.arrive_at ? `，约 ${it.arrive_at} 到` : ''}，到点了这一格会变成「领取」`
        : '今天这一趟已经领过了，明天再来')
      : (it.signed_today === true
        ? (act ? '今天这个号已经发过对话了，明天再来（积分次日到账）' : '今天这份已经到手了，明天再来')
        : '现在没有可领的，点了也是白点'))
    : (travel
      ? (step === 'depart' ? '派猫猫出门旅行（写操作）：每天只能派一次，1~4 小时后到，到点了再回来点「领取」'
        : '领取这一趟的旅行奖励（写操作）')
      : (act ? '发一句对话（写操作）' : '发一次领取请求（写操作）'));
  // 不可点的那两档直接建成禁用按钮：先建再改 disabled 会漏掉按钮自己的 hover/opacity 语义
  if (!doable) {
    if (it.signed_today && (!travel || step === 'done')) return ciCompletedAction(label, title);
    return el('button', { type: 'button', class: 'btn sm ci-idle', disabled: true, title }, label);
  }
  const b = btn(label, 'sm primary', async () => {
    const yes = await askConfirm(
      travel
        ? (step === 'depart'
          ? `要派「${name}」的猫猫出门旅行吗？\n\n每天只能派一次，1~4 小时后到；到点了这一格会变成「领取」。`
          : `要领取「${name}」这一趟的旅行奖励吗？\n\n${it.reward != null ? `${it.reward} 积分，` : ''}领完今天就不能再派了。`)
        : act
          ? `要给「${name}」发一句对话，让服务端认定今天用过吗？\n\n这一档不是签到，是当天用过就送的基础权益，会真起一次命令行会话。`
          : `要给「${name}」领今天的签到积分吗？\n\n领完这一家的当日名额就用掉了，撤回不了。`,
      { title: travel ? (step === 'depart' ? '确认派出' : '确认领取') : (act ? '确认发对话' : '确认领取') });
    if (!yes) return;
    // 只有账号级那行才带 account：产品行的 account 是"本机现在登着的那个号"，
    // 顺手带过去会让后端去铺一个根本不存在的登录包（AStudio 那次就是这么失败的）
    const r = await invoke('action', {
      payload: {
        action: 'checkin_claim', app: '', store: it.product,
        account: it.scope === 'account' ? (it.account || '') : '',
      },
    });
    const x = (r && r.result) || {};
    // claimed 只在 agenthub 回读状态确认过之后才为真——厂商回一句 200 不算领到。
    // already 是今天已经签过（含自己在客户端签的）；settling 是写操作做完了、服务端还没结算。
    toast(x.claimed ? `已领到 ${x.credit != null ? `${x.credit} ${x.unit || CI_UNITS[it.product] || '积分'}` : ''} ${x.message || ''}`.trim()
      : x.already ? (x.message || '今天已经签过了')
        : x.settling ? (x.message || '已经发出去了，等它到账')
          : `没领成：${x.message || x.error || (r && r.msg) || '未知原因'}`,
      !!(x.claimed || x.already || x.settling));
    loadCheckin(true);
  }, title);
  return b;
}

/* 一行的唯一键：产品 + 账号（产品行没有账号） */
function ciKey(it) {
  return `${it.product}|${it.account || ''}`;
}

/* 只重查这一行：她 2026-10-17 要的"只签到了一个的时候自己点一次刷新，
   不会影响其他 Agent，不会询问太长时间"。
   后端 refresh_one 只跑这一家（账号级只跑这一个号），并把它并进缓存。 */
function ciRefreshBtn(it) {
  const b = el('button', {
    class: 'ci-refresh', type: 'button',
    title: `只重查「${it.name || it.product}」这一行，不动其它行`,
    'aria-label': '刷新这一行',
  }, '↻');
  b.addEventListener('click', async () => {
    if (b.dataset.busy) return;
    b.dataset.busy = '1';
    b.classList.add('spin');
    const r = await invoke('action', {
      payload: {
        action: 'checkin_refresh_one', store: it.product,
        account: it.scope === 'account' ? (it.account || '') : '',
        app: it.app || '',
      },
    }).catch((e) => ({ ok: false, msg: String(e) }));
    delete b.dataset.busy;
    b.classList.remove('spin');
    if (!r || !r.ok) { toast(`刷新失败：${(r && (r.msg || r.error)) || '未知原因'}`, false); return; }
    // 把这一条并进手上的那份，别的行一个像素都不动
    const items = ((S.checkin && S.checkin.items) || []).slice();
    const i = items.findIndex((x) => ciKey(x) === ciKey(it)
      && (x.scope || 'product') === (it.scope || 'product'));
    if (i >= 0) items[i] = r.item; else items.push(r.item);
    S.checkin = { ...(S.checkin || {}), items };
    if (S.ciWait) delete S.ciWait[ciKey(it)];
    renderCheckin();
    const st = ciState(r.item);
    toast(`「${it.name || it.product}」已刷新 · ${st.word}`, st.cls !== 'bad');
  });
  return b;
}

/* 「补记」：她自己在官方客户端里签的（或 WorkBuddy AI 当天在客户端里用过），驾驶舱
   日志里没有这一笔。点一下补一条日志并把今天记成完成，
   免得自动领再发一次。旅行猫的派出/领取两步都由驾驶舱管，不在此列。
   2026-12-10：从操作列里挪进行尾那颗「⋯」菜单——它一个月也用不上一次，
   跟主按钮竖着堆在一起会把每一行撑成三行高、上下全是空白。 */
function ciExternalItem(it, name) {
  // 隐藏的号不补记：它今天本来就不签，补一笔只会把"今天已完成"写进账里
  if (it.pending || it.unreadable || it.error || it.shared || it.hidden === true) return null;
  if (it.mode === 'travel') return null;
  if ((it.scope || 'product') !== 'account' && (S.checkin || {}).items) {
    // 按账号各记各的产品，产品行上补记说不清是哪个号——只在这家的账号行上给
    const hasKids = S.checkin.items.some((x) => x.scope === 'account' && x.parent === it.product);
    if (hasKids) return null;
  }
  return {
    label: '补记外部签到',
    run: async () => {
      const yes = await askConfirm(
        `补记「${name}」今天在官方客户端手动签过吗？\n\n`
        + '日志会写一条「官方客户端手动签到」，并把今天标记为已完成，'
        + '驾驶舱不会再替这个号重复领。',
        { title: '补记外部签到' });
      if (!yes) return;
      const r = await invoke('action', { payload: {
        action: 'checkin_external', store: it.product,
        account: it.scope === 'account' ? (it.account || '') : '',
      } }).catch((e) => ({ ok: false, msg: String(e) }));
      if (!r || !r.ok) {
        toast(`没记上：${(r && (r.msg || r.error)) || '未知原因'}`, false);
        return;
      }
      toast(r.already ? '今天已经记过了' : (r.message || '已补记'), true);
      loadCheckin(true);
    },
  };
}

/* 行尾那颗「⋯」：点开是一小片菜单，装的是低频动作（补记 / 隐藏）。
   复用全局 #ctx 浮层（右键菜单那套），点到外面或按 Esc 自己收起。
   items 为空就不画——没有可做的动作时摆一颗点了没反应的点点是噪音。 */
function ciMoreBtn(items) {
  if (!items || !items.length) return null;
  const b = el('button', {
    type: 'button', class: 'ci-more',
    title: `更多操作：${items.map((m) => m.label).join(' / ')}`,
    aria: { label: '更多操作', haspopup: 'menu' },
  }, '⋯');
  b.addEventListener('click', (e) => {
    // 别让这次点击冒到 document：那里有一句"点到 #ctx 外面就收起"，会把刚开的菜单立刻关掉
    e.stopPropagation();
    const r = b.getBoundingClientRect();
    showCtx(Math.max(8, r.right - 176), r.bottom + 4, items.map((m) => ctxItem(m.label, '', m.run)));
  });
  return b;
}

/* 卡片上的签到角标。状态是只读的、信息量小，放得下；动作（去领）留在「每日签到」页，
   点角标直接跳那一页。缓存里没这家（不支持签到）就什么都不画——摆个"未查"是噪音 */
function checkinMark(i) {
  const c = i.checkin;
  if (!c || !c.state) return null;
  const txt = { done: '已签', claimable: '可领', off: '签到未开', unreadable: '没读到', unlogged: '未登录', unknown: '状态未知', error: '读不到' }[c.state];
  if (!txt) return null;
  const tip = `${c.name || '每日签到'} · ${txt}`
    + (c.streak != null ? ` · 连签 ${c.streak} 天` : '')
    + (c.reward != null ? ` · 每日 ${c.reward}` : '')
    + (c.msg ? `\n${c.msg}` : '\n点一下去看状态或直接领');
  const b = el('span', { class: `cimark ${c.state}`, title: tip }, txt);
  b.addEventListener('click', (e) => { e.stopPropagation(); S.view = 'checkin'; render(); });
  return b;
}

/* 提醒是只读的，跟"能不能自动领"两回事：领取要验证码的那几家，照样该到点提醒我去点 */
async function saveCheckinMute(store, muted) {
  const mute = { ...(S.checkinMute || {}) };
  // 同 saveCheckinAuto：取消静音也要发显式 false，删键在深合并下不生效
  mute[store] = muted;
  S.checkinMute = mute;
  await run('checkin_auto', { remind_mute: mute });
}

/* 一行九格，全部塞进同一个 grid 容器（父级 display:grid、这里 display:contents），
   列宽只在 .citab 里定义一次，所以"每日多少积分""今天不用领"这些同类内容必然落在同一列。
   以前每行自己 flex 排，一家少个字段整行就错位——你圈出来的就是这个。
   2026-12-10 删掉「活动截止」：那一列九行有七行是「—」，而它承载的信息（活动什么时候结束）
   一年看两次，改成产品名后面那颗问号里的备注（她原话：以后类似问题都当备注显示）。 */
const CI_COLS = ['产品', '状态', '连签', '每日', '累计', '操作', '自动领', '提醒', '刷新'];
const CI_PAST_SHOWN = 10;

function ciRule(grid) { grid.appendChild(el('div', { class: 'ci-rule' })); }

/* 产品名/账号名被列宽截断时（邮箱尤其长），悬停给出完整内容。
   只在真的溢出时才弹——没截断的行不该一碰就冒气泡；气泡复用问号那一套 #qtip，
   比原生 title 好看、也不用等那一秒。 */
function ciNameEl(text) {
  const s = el('span', { class: 'ci-nm', aria: { label: text } }, text);
  s.addEventListener('mouseenter', () => {
    if (qtipAnchor || s.scrollWidth <= s.clientWidth + 1) return;
    qtipShow(s, text, false);
  });
  s.addEventListener('mouseleave', () => { if (!qtipAnchor) qtipHide(); });
  // 点一下也能看全（触屏/鼠标不好停的时候），再点一次收掉
  s.addEventListener('click', () => {
    if (qtipAnchor === s) { qtipHide(); return; }
    if (s.scrollWidth <= s.clientWidth + 1) return;
    qtipShow(s, text, true);
  });
  return s;
}

/* 隐藏 / 恢复一个账号（她 2026-11-12：某个号暂时不想用了、也签不了到，先让它灰掉）。
   只写驾驶舱自己的账号卡记录——档案目录、登录包、换号记录一概不动，所以随时能原地恢复。
   手上这份 items 先改掉，界面立刻按新状态画；后台缓存也同步改了，4 秒轮询不会把它变回来。 */
async function toggleAccountHidden(it, hide) {
  const name = it.account || '';
  if (!name) { toast('这一行没有账号名，改不了', false); return; }
  const r = await invoke('action', {
    payload: { action: hide ? 'hide_account' : 'unhide_account', app: it.app || '', name, store: it.product },
  }).catch((e) => ({ ok: false, msg: String(e) }));
  if (!r || !r.ok) { toast(`没改成：${(r && r.msg) || '未知原因'}`, false); return; }
  toast(r.msg || (hide ? '已隐藏' : '已恢复'), true);
  for (const x of (S.checkin && S.checkin.items) || []) {
    if (x.scope !== 'account' || x.product !== it.product || x.account !== name) continue;
    if (hide) {
      x.hidden = true; x.pending = false; x.signed_today = null; x.claimable = false;
    } else {
      delete x.hidden; x.pending = true; x.note = '已恢复：下一轮刷新会读回这个号自己的状态';
    }
  }
  S.ciRenderSig = null;
  renderCheckin();
  // 恢复出来要真读一次它的状态；隐藏不用——它本来就不再查
  if (!hide) loadCheckin(true);
}

/* 账号卡页的隐藏 / 恢复（她 2026-12-01：「实例卡片隐藏了其他都隐藏，其他的不会影响实例卡片」）。
   藏的是这张账号卡，并且**单向联动**：它的签到行与临期提醒跟着藏，恢复时一起放回来。
   反过来不成立——在签到页单独藏号、在临期提醒里单独藏一笔，账号库页的卡片照旧摆着。
   档案目录、登录包、换号记录一概不动，所以随时能原地恢复。 */
async function toggleCardHidden(i, hide) {
  const name = i.name || '';
  if (!name) { toast('这张卡片没有账号名，改不了', false); return; }
  const r = await invoke('action', {
    payload: { action: hide ? 'hide_card' : 'unhide_card', app: i.app || '', name },
  }).catch((e) => ({ ok: false, msg: String(e) }));
  if (!r || !r.ok) { toast(`没改成：${(r && r.msg) || '未知原因'}`, false); return; }
  toast(r.msg || (hide ? '已隐藏' : '已恢复'), true);
  // 手上这份数据先改掉，界面立刻按新状态画；后台那几份也改了，4 秒轮询不会把它变回来
  for (const x of (S.data && S.data.instances) || []) {
    if (x.app === i.app && x.name === name) { if (hide) x.hidden = true; else delete x.hidden; }
  }
  // 联动签到：同一份隐藏也要落在签到页那一行上（后端已同步，这里只让当前这屏立刻跟上）
  for (const x of (S.checkin && S.checkin.items) || []) {
    if (x.scope !== 'account' || x.app !== i.app || x.account !== name) continue;
    if (hide) {
      x.hidden = true; x.pending = false; x.signed_today = null; x.claimable = false;
    } else {
      delete x.hidden; x.pending = true; x.note = '已恢复：下一轮刷新会读回这个号自己的状态';
    }
  }
  S.ciRenderSig = null;
  renderCheckin();
  renderCards(S.data);
  if (!hide) loadCheckin(true);
}

function ciStreak(it, log) {
  if (it.streak != null) {
    const title = it.product === 'workbuddy-intl'
      ? '本月累计签到天数（断签不清零；满 3/7/14 天加赠积分）'
      : '官方连签天数';
    return el('span', { class: 'ci-num', title }, `${it.streak} 天`);
  }
  if (it.hidden || it.all_hidden || it.shared || it.pending || it.not_logged_in || it.unreadable) {
    return el('span', { class: 'ci-num' }, '—');
  }
  const owner = it.ledger_account || it.account || '';
  const days = new Set();
  for (const row of log) {
    if (row.store !== it.product || (row.account || '') !== owner || row.error || row.arrived) continue;
    // WorkBuddy AI 旧账中 settling 既有已发对话，也有后续到账。历史到账行有时只有文字标记。
    const used = it.product === 'workbuddy-intl' && ciLogKind(row) === 'pending';
    if (row.claimed || row.already || row.source === 'external' || used) days.add(row.at);
  }
  if (it.signed_today && it.today) days.add(it.today);
  let offset = days.has(localDay()) ? 0 : 1;
  let count = 0;
  while (days.has(localDay(offset++))) count++;
  const hint = '按本机可核实的连续日期统计；今天尚未完成时从昨天倒数。';
  return el('span', { class: 'ci-num', title: hint },
    `${count} 天`, el('small', { class: 'ci-local' }, '本机'));
}

/* 「累计」这一列：这家到现在一共拿到过多少积分。
   三级口径，按可信度取用：
     ① 厂商自己给了累计字段（WorkBuddy 的 total_credits、豆包的 progress.total_amount）——
        直接摆，那是官方口径；
     ② **积分包台账**（`quota-ledger.json`，额度页每轮刷新时落的逐笔发放记录）：
        把这家发过的包按「签到类 / 其他来源」加起来。这是覆盖面最广的一条——
        台账从 2026-10 就在记，而驾驶舱自己的日志只记它代领的那几笔。
     ③ 台账里没有这家的包（额度页还没读过），退回驾驶舱日志累加，数字带虚线下划线。
   2026-12-10 用户指出「直接查逐包额度也能统计」——对，②就是那条路。 */
function ciEarned(it, log) {
  // total 是 0 不算数：0 不是"累计为 0"，而是"这家没有这个口径"，落到下面的积分包台账才对。
  // WorkBuddy AI 的 total_credits 是当月签到累计（次月 1 日清零），第一次签到后就大于 0。
  if (it.total != null && it.total !== '' && Number(it.total) > 0) {
    const title = it.product === 'workbuddy-intl'
      ? `本月签到累计获得（当月有效，次月 1 日清零）`
        + (it.days_signed ? `；本月已签 ${it.days_signed} 天` : '')
      : '厂商口径的累计获得（活动期内全量）'
        + (it.days_signed ? `；本季签了 ${it.days_signed} 天` : '');
    return el('span', { class: 'ci-num', title }, `${it.total}`);
  }
  // 隐藏的号不摆累计（它不查不领，摆个数只会让人以为还有事可做）；
  // 但「名下账号全隐藏」的产品行照常显示历史累计——那是已经到手的账，不是今天还能领的
  if (it.hidden || it.shared || it.pending || it.unreadable || it.error) {
    return el('span', { class: 'ci-num' }, '—');
  }
  const e = it.earned;
  if (e && (Number(e.signin) > 0 || Number(e.all) > 0)) {
    const signin = Number(e.signin) || 0;
    const all = Number(e.all) || 0;
    // 主数字优先用「签到类」；这家一个签到包都没有（WorkBuddy 那种签到分不走包）才退回全部
    const main = signin > 0 ? signin : all;
    const tip = [`积分包台账：${e.packs} 笔发放记录，自 ${e.from || '最早一笔'} 起累加`
      + '（额度页读回来的逐包明细，过期包也留着）'];
    if (signin > 0) tip.push(`签到类 ${e.signin_packs} 笔，合计 ${signin}`);
    // 非签到来源不报金额：裂变包按 5 分、邀请奖励按 9 分发，数字天然带零头，
    // 摆出来只会让人以为签到分算错了（2026-12-10 用户就是这么发现小浣熊那笔 1243 的）
    if (all > signin) {
      tip.push(`另有 ${Math.max(e.packs - e.signin_packs, 0)} 笔非签到来源（裂变包、邀请奖励等）未计入`);
    }
    if (signin === 0) tip.push('这家没有单独的签到包，上面这个数是全部发放');
    return el('span', { class: 'ci-num', title: tip.join('\n') }, `${main}`);
  }
  const isAcc = (it.scope || 'product') === 'account';
  let sum = 0, n = 0, from = '';
  for (const row of log) {
    if (row.store !== it.product) continue;
    // 账号行只算自己那份；产品行算这家的全部号（它就是这家的合计）
    if (isAcc && (row.account || '') !== (it.account || '')) continue;
    if (row.error || row.arrived || !row.claimed) continue;
    const c = Number(row.credit);
    if (!Number.isFinite(c) || c <= 0) continue;
    sum += c; n += 1;
    const at = String(row.at || '');
    if (at && (!from || at < from)) from = at;
  }
  if (!n) {
    const noPoint = it.mode === 'activity' && it.reward == null;
    return el('span', {
      class: 'ci-num',
      title: noPoint ? '这家是打卡型活动：只记「今天有没有发过对话」，本身不发积分'
        : '这家的积分包还没被额度页读过，驾驶舱也没记到过带积分数额的领取',
    }, '—');
  }
  const txt = Number.isInteger(sum) ? String(sum) : String(Math.round(sum * 100) / 100);
  return el('span', {
    class: 'ci-num ci-earned-local',
    title: `驾驶舱台账：${n} 笔带积分数额的领取，自 ${from} 起累加；`
      + '额度页还没读到这家的积分包，所以只有驾驶舱代领过的那几笔',
  }, txt);
}

function ciCells(grid, it, autoOn, opts) {
  const o = opts || {};
  const isHidden = it.hidden === true;
  const name = it.name || CI_NAMES[it.product] || it.product;
  // 产品行的标题格：有账号子行时左边挂一个折叠箭头（▾ 展开 / ▸ 收起）。
  // 账号行缩进一格，左边画一条竖线，一眼看出它属于上面那家。
  const nameCell = el('div', { class: `ci-name${o.account ? ' acc' : ''}` });
  // 箭头和名字必须**同一行**：.ci-name 是 column flex，箭头单独放进去会独占一行
  const nmRow = el('div', { class: 'ci-nmrow' });
  if (o.kids) {
    const f = el('button', {
      class: 'ci-fold', type: 'button',
      title: o.folded ? `展开 ${o.kids} 个账号` : `收起 ${o.kids} 个账号`,
    }, o.folded ? '▸' : '▾');
    f.addEventListener('click', () => {
      S.ciFold = S.ciFold || {};
      S.ciFold[it.product] = !o.folded;
      renderCheckin();
    });
    nmRow.appendChild(f);
  } else if (!o.account) {
    // 没有折叠箭头的产品行：把箭头那一格空出来，名字才能和上面有箭头的行左对齐。
    // 以前不占位，多个小三角就整行右移一格（她 2026-12-12 圈出来的）。
    nmRow.appendChild(el('span', { class: 'ci-fold-ph', aria: { hidden: 'true' } }));
  }
  nmRow.appendChild(ciNameEl(name));
  if (isHidden) nmRow.appendChild(el('span', { class: 'ci-off' }, '已隐藏'));
  // 「活动截止」那一列 2026-12-10 删了：九行里七行是「—」，而它一年看两次。
  // 这类一次性信息统一收进名字后面这颗问号，跟后端给的 note 合成一段（她原话：
  // 以后有类似问题的可以直接当做备注显示）。
  const tips = [];
  if (it.ends_on) tips.push(`活动截止 ${it.ends_on}`);
  if (it.note) tips.push(it.note);
  if (tips.length) nmRow.appendChild(ihelp(tips.join('\n')));
  if (o.kids) {
    nmRow.appendChild(el('span', { class: 'ci-kids' },
      `${o.kids} 个账号${o.hiddenCount ? ` · ${o.hiddenCount} 个已隐藏` : ''}`));
  }
  nameCell.appendChild(nmRow);
  grid.appendChild(nameCell);
  // 有账号子行时，产品行的状态列换成**汇总**：「1/2 已签」。
  // 不然那一格写的是"这台机器现在登着的那个号"的状态，跟底下两行并排看着就像自相矛盾。
  if (o.agg) {
    const all = o.agg.total > 0 && o.agg.done === o.agg.total;
    grid.appendChild(el('span', {
      class: `ci-badge ${all ? 'done' : 'go'}`,
      title: `名下 ${o.agg.total} 个今天有签到事项的账号里已有 ${o.agg.done} 个领到（今天没活动、余额已满的不计）；各自的详细状态看下面那几行`,
    }, `${o.agg.done}/${o.agg.total} 已签`));
  } else if (it.all_hidden === true && it.not_logged_in !== true) {
    // 名下的号全藏起来了：这一格不能再写"今天可领"——那一份签的是被藏起来的号
    grid.appendChild(el('span', {
      class: 'ci-badge off',
      title: '名下的账号卡都被隐藏了：这一行不查、不自动签；点下面「显示」可以逐个恢复',
    }, '名下账号已隐藏'));
  } else {
    grid.appendChild(ciBadge(it));
  }
  if (it.error) {
    // .ci-err 自己 grid-column: 3 / -1 已经占满剩下的列，再补六个空格会把它们
    // 挤进下一条隐式行——那也是一段对不上的线
    grid.appendChild(el('div', { class: 'ci-err', title: it.error }, it.error));
    return;
  }
  const u = it.unit || '积分';
  const log = S.checkin?.state?.log || [];
  grid.appendChild(ciStreak(it, log));
  grid.appendChild(el('span', { class: 'ci-num' }, it.reward != null ? `${it.reward} ${u}` : '—'));
  grid.appendChild(ciEarned(it, log));
  // 「名下账号都领完了」= 这一行也领完了。像 Trae CN 这种整机共用登录态、多卡时产品行
  // 只是标题（后端 guard_trae_status 给的 signed_today:null / claimable:false），
  // 不按汇总覆盖操作列就会掉到 ciActionWord 的最底一句「今天不用领」，
  // 跟下面三行「今天已领完」并排自相矛盾（老师 2026-12-22 圈出来的）。
  const aggAllDone = !!(o.agg && o.agg.total > 0 && o.agg.done === o.agg.total);
  const actNode = aggAllDone && it.all_hidden !== true
    ? ciCompletedAction((it.words && it.words.done_act) || '今天已领完',
      `名下今天有签到事项的 ${o.agg.total} 个账号都已领到，明天再来`)
    : ciAction(it, name);
  const actCell = el('div', { class: 'ci-act' }, actNode);
  // 补记 / 隐藏 是低频动作，统一收进这一格右侧的「⋯」菜单，不跟主按钮抢位置。
  // 以前它们竖着堆在主按钮下面，一行被撑成三行高（她 2026-12-10 圈出来的空白）。
  // 隐藏只给账号行：那一家要不要停靠的是账号，产品行本身没有"哪一个号"可言；
  // `shared` 那几行（整机一份登录态的产品）也不给——它们只是"切到该号"的入口，
  // 藏掉等于把换号的入口一起藏了，签到本身并不会因此少领一份。
  const moreItems = [];
  const extItem = ciExternalItem(it, name);
  if (extItem) moreItems.push(extItem);
  if (o.account && !isHidden && !it.shared) {
    moreItems.push({
      label: '隐藏此账号',
      run: () => toggleAccountHidden(it, true),
    });
  }
  const moreBtn = ciMoreBtn(moreItems);
  if (moreBtn) actCell.appendChild(moreBtn);
  grid.appendChild(actCell);
  // 「自动领」「提醒」是**按产品**设的开关，账号行不重复摆——同一个产品摆两排同样的勾，
  // 勾哪一个生效就说不清了。这里写清楚它跟着上面那行走。
  if (o.account) {
    const tip = '自动领 / 提醒是**按产品**设的开关，在上面那一行（' + (CI_NAMES[it.product] || it.product) + '）上勾';
    grid.appendChild(el('span', { class: 'cick no', title: tip }, '同上'));
    grid.appendChild(el('span', { class: 'cick no', title: tip }, '同上'));
    grid.appendChild(el('div', { class: 'ci-ref' },
      isHidden
        ? el('span', { class: 'cick no', title: '隐藏的号不查询状态；恢复之后这一格才会有 ↻' }, '—')
        : ciRefreshBtn(it)));
    return;
  }
  // 只有厂商给了独立状态接口、领取又不需要验证码的，才允许交给程序自动跑
  if (it.pending) {
    // 状态还没读到，这一格先空着——写「不可」是在替一家还没问过的产品下结论
    grid.appendChild(el('span', { class: 'cick no', title: '状态还没读到，等一下就知道了' }, '—'));
  } else if (it.auto === true) {
    const cb = el('input', { type: 'checkbox', class: 'ciauto' });
    cb.checked = !!autoOn;
    cb.title = '到时间窗里让驾驶舱自己领一次（一天最多一次）；不勾就等你自己点';
    cb.addEventListener('change', () => saveCheckinAuto(it.product, cb.checked));
    grid.appendChild(el('label', { class: 'cick' }, cb));
  } else {
    // 只有真正不能交给程序自动跑的才写「不可」。中转站有接口、不用验证码、
    // 程序本来就能领——它们现在 `auto: true`，走上面那个分支，不会落到这里。
    grid.appendChild(el('span', { class: 'cick no', title: '这家没有独立状态接口，或领取要过验证码/要在网页里点，不交给程序自动跑' }, '不可'));
  }
  const rb = el('input', { type: 'checkbox', class: 'ciwarn' });
  rb.checked = !(S.checkinMute || {})[it.product];
  rb.title = '到点提醒我今天去领（只读提醒，不会替我领）';
  rb.addEventListener('change', () => saveCheckinMute(it.product, !rb.checked));
  grid.appendChild(el('label', { class: 'cick' }, rb));
  // 每行一个单独的 ↻：只重查这一家，不动别的行（2026-10-17 她要的）
  grid.appendChild(el('div', { class: 'ci-ref' }, ciRefreshBtn(it)));
}

async function saveCheckinAuto(store, on) {
  const auto = {};
  for (const it of (S.checkin && S.checkin.items) || []) {
    if (it.auto === true) auto[it.product] = !!(S.checkinAuto || {})[it.product];
  }
  // 关掉必须提交显式 false：设置是深合并落盘的，"从表里删掉这个键"从来不会真的把
  // 磁盘上那条抹掉，下次开机它又活着——Trae CN 取消勾选后反复复活就是这么来的。
  auto[store] = on;
  S.checkinAuto = auto;
  // 整张 auto 表一次发回去：后端是"给了就整段替换"，一条条发会把别的家顶掉
  const r = await run('checkin_auto', { enabled: !!S.checkinEnabled, auto });
  return r;
}

function renderCheckin() {
  const host = $('checkin-body');
  if (!host) return;
  const d = S.checkin;
  const st = (S.data && S.data.settings && S.data.settings.checkin) || {};
  S.checkinAuto = S.checkinAuto || st.auto || {};
  S.checkinMute = S.checkinMute || st.remind_mute || {};
  S.checkinEnabled = st.enabled;
  // 4 秒一轮的状态报文内容没变就别整页重建：日志列表（.cilogrows）自己有滚动条，
  // 每次重建都是新元素，scrollTop 归零——往下翻日志时整页每 4 秒闪回一次顶部，
  // 下面的部分永远翻不到（2026-11-04）。内容真的变了才重建。
  const sig = JSON.stringify([d && d.items, d && d.state, d && d.placeholder, d && d.agenthub_error,
    // ciLoading 不进签名：它只是状态栏的"正在刷新…"字样，跳过重建时那行
    // 文字会单独更新；进签名会让每次点补记/刷新都白重建一遍
    d && d.refreshing, st, localDay(), S.ciLogRange, S.ciFold, S.ciWait,
    // 表头筛选状态必须进签名：她 2026-11-08 选了筛选值页面纹丝不动——
    // 签名没算它，renderCheckin 以为"内容没变"直接跳过重建，筛选落不到列表上
    S.ciLogDay, S.ciLogKind, S.ciLogWho, S.checkinAuto, S.checkinMute]);
  // 「显示已隐藏」不进签名：它只切类名做高度过渡，不重建整页。进了签名反而会让
  // 下一轮刷新把整页重建一次，动画当场被打回最终态（2026-12-02）。
  if (sig === S.ciRenderSig && host.firstChild) {
    const span = host.querySelector('.ci-status');
    if (span) span.textContent = ciStatusText(d);
    return;
  }
  S.ciRenderSig = sig;
  // 重建会让内容瞬间塌高，外层 pagebody 的 scrollTop 被浏览器夹回 0，先记住再还回去
  const pb = host.closest('.pagebody');
  const keep = pb ? pb.scrollTop : 0;
  // 日志列表自己的滚动位置同理：重建后按原位放回去。换时间范围由按钮显式清零。
  const prevLog = host.querySelector('.cilogrows');
  const logTop = S.ciLogKeep != null ? S.ciLogKeep : (prevLog ? prevLog.scrollTop : 0);
  S.ciLogKeep = null;
  // 重建会把点开「⋯」的那颗按钮一起换掉，菜单再浮着就指不到任何东西了
  if ($('ctx')) hideCtx();
  clear(host);
  const bar = el('div', { class: 'cibar' },
    el('label', { class: 'cisw' }, (() => {
      const cb = el('input', { type: 'checkbox' });
      cb.checked = !!st.enabled;
      cb.addEventListener('change', async () => {
        S.checkinEnabled = cb.checked;
        await run('checkin_auto', { enabled: cb.checked, auto: S.checkinAuto || {} });
      });
      return cb;
    })(), '允许自动签到'));
  const bounds = st.window_minutes || [];
  const clockField = (minute, label) => el('input', { type: 'text', class: 'cinum', maxLength: 5,
    placeholder: 'HH:MM', aria: { label }, title: label,
    value: Number.isInteger(minute) ? `${String(Math.floor(minute / 60)).padStart(2, '0')}:${String(minute % 60).padStart(2, '0')}` : '' });
  const from = clockField(bounds[0], '自动领取开始时间');
  const to = clockField(bounds[1], '自动领取截止时间');
  bar.appendChild(el('span', { class: 'cilab', title: '在时间窗内的下一轮后台检查时领取' }, '自动领取'));
  bar.appendChild(from);
  bar.appendChild(el('span', { class: 'cilab' }, '至'));
  bar.appendChild(to);
  // 提醒：默认开。到点把"今天还有几家没领"报一次，一天只报一次
  const warn = el('input', { type: 'checkbox' });
  warn.checked = st.remind !== false;
  warn.addEventListener('change', async () => {
    await run('checkin_auto', { remind: warn.checked });
  });
  bar.appendChild(el('label', { class: 'cisw' }, warn, '到点提醒'));
  const at = el('input', { type: 'text', value: st.remind_at || '10:05', class: 'cinum wide', title: '每天几点提醒（HH:MM，按本机时间）' });
  bar.appendChild(at);
  bar.appendChild(btn('保存', 'sm', async () => {
    const parseTime = (value) => {
      const match = /^(\d{1,2}):([0-5]\d)$/.exec(value.trim());
      return match ? Number(match[1]) * 60 + Number(match[2]) : NaN;
    };
    const start = parseTime(from.value), end = parseTime(to.value);
    if (!(start < end && end <= 1440)) {
      toast('请填写有效的开始和截止时间，例如 15:30 至 24:00', false);
      return;
    }
    await run('checkin_auto', {
      enabled: !!S.checkinEnabled, auto: S.checkinAuto || {},
      window_minutes: [start, end],
      remind_at: /^\d{1,2}:\d{2}$/.test(at.value.trim()) ? at.value.trim() : '10:05',
    });
  }));
  bar.appendChild(el('span', { class: 'cilab ci-status' }, ciStatusText(d)));
  host.appendChild(bar);
  if (d && d.ok && d.agenthub_error) {
    host.appendChild(el('div', { class: 'qempty' }, `签到后端不可用：${d.agenthub_error}`));
  }
  if (!d || !d.ok) {
    host.appendChild(el('div', { class: 'qempty' }, `读不到签到状态：${(d && d.msg) || '没数据'}`));
    return;
  }
  const items = d.items || [];
  // 等登录的那些行：状态一不再是"还没登录"就清掉——后台已经替她领掉了
  if (S.ciWait && Object.keys(S.ciWait).length) {
    for (const it of items) {
      const k = ciKey(it);
      if (!S.ciWait[k]) continue;
      if (!it.need_login || Date.now() - S.ciWait[k] > 1800000) delete S.ciWait[k];
    }
  }
  // 两级：产品行 + 它名下的账号行（`scope:"account"`，`parent` 指着产品）。
  // 账号行只有"这台机器上每个号都留着自己那份登录态"的产品才有（现在 Qoder 系与 WorkBuddy 系）——
  // 其余几家整机一份登录态，硬拆只会给出串号的假答案，所以只有产品行。
  // 行序跟随**主页的 Agent 顺序 + 账号页的卡片顺序**，不另存第三份（她 2026-12-11：
  // 「或者你就直接根据主页里 Agent 的顺序以及每个 Agent 页面实例卡片的先后顺序来排也行」）。
  // 以前这里就是 CATALOG 常量写死的顺序，想调没处调；现在在主页把 Agent 拖到想要的位置，
  // 签到页跟着变，账号行也按账号页卡片的先后排——一处调整、处处一致，不用维护两份顺序。
  const appOrder = (S.data && S.data.settings && S.data.settings.app_order) || [];
  // 活跃地图 / 旅行猫挂在 WorkBuddy 名下，app 字段却是它们自己的 store 名，
  // 直接查 app_order 查不到，会被甩到表格最后、跟 WorkBuddy 分家——按 workbuddy 的位次排。
  const appRank = (id) => {
    const k = (id === 'workbuddy-activity' || id === 'workbuddy-travel') ? 'workbuddy' : id;
    const i = appOrder.indexOf(k);
    return i < 0 ? 1e6 : i;
  };
  const prods = items.filter((x) => x.scope !== 'account')
    .sort((a, b) => appRank(a.app || a.product) - appRank(b.app || b.product));
  const today = (items[0] && items[0].today) || '';
  const go = prods.filter((x) => x.claimable === true && !x.error && x.all_hidden !== true);
  // 隐藏的账号不计数：它们不查、不领、不催，摆进"另有 N 个账号单独看着"只会让人以为还有事要做
  const allAcc = items.filter((x) => x.scope === 'account');
  const hiddenAcc = allAcc.filter((x) => x.hidden === true);
  const nAcc = allAcc.filter((x) => x.hidden !== true).length;
  const showHidden = !!S.ciShowHidden;
  $('checkin-count').textContent = d.placeholder
    ? '正在读各家状态…'
    : `${prods.filter((x) => x.signed_today === true && x.all_hidden !== true).length} 家已签 · ${go.length} 家可领`
      + (nAcc ? ` · 另有 ${nAcc} 个账号单独看着` : '');
  if (!items.length) {
    host.appendChild(el('div', { class: 'qempty' },
      '本机没有可签到的产品：先在侧栏收进一个 Agent，或点「扫描 Agent」。'));
  }
  // 表头 + 所有行共用这一个 grid：列宽定义一次，同类内容不可能错位。
  // **列表本身是纯 UI，不等任何接口**：一次都没查到时后端会先给一份占位行（状态列写"查询中"），
  // 查过的直接把上次那份摆出来——以前这里要等六家接口全回来才画第一行。
  const grid = el('div', { class: 'citab' });
  for (const c of CI_COLS) {
    const h = el('div', { class: `ci-h${c === '产品' ? ' l' : ''}` }, c);
    // 「累计」这一列有两种口径，表头直接说清，别让人对着两个数猜
    if (c === '累计') {
      h.appendChild(ihelp('这一列是「到现在一共拿到过多少积分」。\n'
        + '① 厂商自己给累计字段的（WorkBuddy、豆包）直接显示官方口径；\n'
        + '② 其余按积分包台账算：额度页读回来的逐笔发放记录，一笔一行加起来，'
        + '签到类和非签到来源分开记，悬停能看到笔数与起算日；\n'
        + '③ 额度页还没读到这家的，退回驾驶舱自己代领的日志（淡色带虚线，只有它代领的那几笔）。'));
    }
    grid.appendChild(h);
  }
  // 分隔线一格一条，落点就跟着每格自己的高度跑（带 align-self:center 的那几格只有内容高），
  // 一行里会出现两三种不同的 y——就是"线不对齐"。改成一行一条、跨满整行。
  S.ciFold = S.ciFold || {};
  const hidWrapIds = [];
  for (const it of prods) {
    // 账号行按账号页那张卡的先后顺序排（cardOrder 是账号页拖拽落的那份，见 renderCards）
    const order = cardOrder(it.app || it.product);
    const kidRank = (n) => { const i = order.indexOf(n); return i < 0 ? 1e6 : i; };
    const kidsAll = items.filter((x) => x.scope === 'account' && x.parent === it.product)
      .sort((a, b) => kidRank(a.account || a.name) - kidRank(b.account || b.name));
    // 隐藏的号：默认不摆（她已经说了暂时不用），点底部「显示」才以灰色行回来。
    // 合计只算看得见的那些，不然藏起来的号还会把「1/2 已签」写得像差一份没领。
    const kids = kidsAll.filter((x) => x.hidden !== true);
    const hidKids = kidsAll.filter((x) => x.hidden === true);
    const folded = !!S.ciFold[it.product];
  // 「今天真有事」的账号才进汇总：已签 / 可领 / 待登录 / 没读到 / 还在查都算；
  // 明确「活动未开」「余额已满」的不进分母——它今天本来就没事，
  // 塞进分母会把「0/1 已签」画成一枚棕色的待办徽章，跟操作列的「今天不用领」打架
  // （Qoder 国际版 2026-12-25：唯一可见账号活动未开，左边写 0/1 已签、右边写今天不用领）。
  const todo = kids.filter(ciAggCounts);
  const agg = todo.length
    ? { done: todo.filter((x) => x.signed_today === true).length, total: todo.length }
    : null;
  ciCells(grid, it, !!(S.checkinAuto || {})[it.product],
      { kids: kidsAll.length, folded, agg, hiddenCount: hidKids.length });
    ciRule(grid);
    if (folded) continue;
    for (const k of kids) { ciCells(grid, k, false, { account: true }); ciRule(grid); }
    if (hidKids.length) {
      // 隐藏行始终留在 DOM 里，外面包一层可折叠容器：收起时 0fr、展开时 1fr，
      // 高度交给 CSS 过渡（height:auto 不可插值）。散着当 grid 单元格没法整块做高度动画。
      // 容器跨满整行，里面再开一个同列宽的 .citab，灰色行仍与上面的列严格对齐。
      const wrap = el('div', { class: `ci-hidwrap${showHidden ? ' open' : ''}` });
      wrap.id = `ci-hidwrap-${it.product}`;
      const inner = el('div', { class: 'ci-hidwrap-in' });
      inner.toggleAttribute('inert', !showHidden);
      const sub = el('div', { class: 'citab' });
      for (const k of hidKids) {
        const from = sub.children.length;
        ciCells(sub, k, false, { account: true });
        // 灰色只染这一行自己的格子：ciCells 只往后追加
        for (let i = from; i < sub.children.length; i++) sub.children[i].classList.add('ci-ghost');
        ciRule(sub);
      }
      inner.appendChild(sub);
      wrap.appendChild(inner);
      grid.appendChild(wrap);
      hidWrapIds.push(wrap.id);
    }
  }
  host.appendChild(grid);
  // 「已隐藏 N 个账号」这一条常驻在表下面：藏了哪些、怎么拿回来，全在这
  if (hiddenAcc.length) {
    const who = [...new Set(hiddenAcc.map((x) => CI_NAMES[x.product] || x.product))].join('、');
    const hbtn = btn(showHidden ? '收起' : '显示', 'sm ci-ext', () => {
      S.ciShowHidden = !S.ciShowHidden;
      // 只切类名让容器自己过渡，不重建整页：重建会让高度和滚动位置同时跳变，
      // 就是"点一下整页闪到某个位置"的来源（2026-12-02）。
      for (const w of host.querySelectorAll('.ci-hidwrap')) {
        w.classList.toggle('open', S.ciShowHidden);
        w.querySelector('.ci-hidwrap-in')?.toggleAttribute('inert', !S.ciShowHidden);
      }
      hbtn.textContent = S.ciShowHidden ? '收起' : '显示';
      hbtn.title = S.ciShowHidden ? '把灰色行收起来' : '把隐藏的账号按灰色行摆出来，好逐个恢复';
      hbtn.setAttribute('aria-expanded', String(S.ciShowHidden));
    }, showHidden ? '把灰色行收起来' : '把隐藏的账号按灰色行摆出来，好逐个恢复');
    hbtn.setAttribute('aria-expanded', String(showHidden));
    if (hidWrapIds.length) hbtn.setAttribute('aria-controls', hidWrapIds.join(' '));
    host.appendChild(el('div', { class: 'cihid' },
      el('span', {}, `已隐藏 ${hiddenAcc.length} 个账号（${who}）`,
        ihelp('隐藏的号不查状态、不自动签到、也不计入统计；它们仍在账号列表里，登录态和档案一概没动。'
          + '点右边「显示」把它们按灰色行摆出来，每行最右边就是「恢复」。')),
      hbtn));
  }
  // 还在等它到账的那几家：写明白"在等什么、等了多久"，别让她以为忘了
  // 等得最久的排最前
  const pend = Object.values((d.state && d.state.pending) || {})
    .sort((a, b) => String(a.today || '').localeCompare(String(b.today || '')));
  if (pend.length) {
    host.appendChild(el('div', { class: 'cipend' },
      el('b', {}, '正在等到账',
        ihelp('服务端按天批量发放、时刻不固定；驾驶舱每几分钟替你查一次，到账会在这里提示。')),
      ...pend.map((p) => el('span', { class: 'cihit' }, ciPendText(p)))));
  }
  // 到期没等来的那几笔：厂商第 3 天才发是常事，不能因为停止回读就连"欠过哪天"都不留话
  // （2026-11-06 她定的这条）。这一段只陈述事实，不画成出错。
  const past = ((d.state && d.state.expired) || [])
    .slice().sort((a, b) => (b.dropped_at || 0) - (a.dropped_at || 0));
  if (past.length) {
    const show = past.slice(0, CI_PAST_SHOWN);
    host.appendChild(el('div', { class: 'cipend past' },
      el('b', {}, '已停止追踪',
        ihelp('超过等待上限驾驶舱就不再每几分钟回读这一笔。厂商晚发照样会进账，'
          + '只是到账提示不再弹；这里留着的是它欠的是哪一天、什么时候收的手。')),
      ...show.map((p) => el('span', { class: 'cihit' }, ciPastText(p))),
      ...(past.length > show.length
        ? [el('span', { class: 'cihit' }, `另有 ${past.length - show.length} 条更早的`)] : [])));
  }
  // 领取日志：默认只看今天，可切近 7 / 30 天 / 全部，也能导出。
  // 她 2026-10-17："这部分可以直接改成日志，有时候我要查看很多天前的记录，能帮我保留吗，
  // 平时可以只显示近一天的，但是我要可以选择近几天的"。
  // 所以后端保留 2000 条（每天十来条，够一年），界面按天筛——不再压成"最近 6 条"。
  host.appendChild(ciLogPanel(d));
  if (logTop > 0) {
    const nl = host.querySelector('.cilogrows');
    if (nl) nl.scrollTop = logTop;
  }
  if (today) host.appendChild(el('div', { class: 'cihint' }, `厂商侧的「今天」按本机日期算：${today}`));
  if (pb) restoreScroll(pb, keep);
}

function ciStatusText(d) {
  return d && d.placeholder ? '正在问各家…'
    : d && d.fetched_at
      ? `状态查于 ${stampTime(d.fetched_at)}${d.refreshing || ciLoading ? ' · 正在刷新…' : ''}`
      : '还没查过';
}

/* 本地日期串 YYYY-MM-DD：和后端 agenthub 报的 `today` / 日志里的 `at` 同一格式，
   直接按字符串比大小就能筛天，不用管时区 */
function localDay(offset = 0) {
  const d = new Date();
  d.setDate(d.getDate() - offset);
  const p = (n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}

/* 活跃日念成"今天/昨天/前天"，再往前直接报日期 */
function ciDayWord(dateStr) {
  if (!dateStr) return '';
  if (dateStr === localDay(0)) return '今天';
  if (dateStr === localDay(1)) return '昨天';
  if (dateStr === localDay(2)) return '前天';
  return `${Number(dateStr.slice(5, 7))}月${Number(dateStr.slice(8, 10))}日`;
}

/* 「正在等到账」那一行。expect 是厂商给的相对说法（"今天这份积分"），照抄的话
   同一个号欠着两天就长成两行一模一样的字，看不出到底在等哪天（2026-11-06 她圈的这两条）。
   日期一律按 pending.today 现算，expect 只保留日期词后面那截（"这份积分""这 30 积分"）。 */
const CI_REL_DAY_WORDS = ['今天', '今日', '昨天', '昨日', '前天'];
function ciExpectPhrase(p, day) {
  const exp = p.expect || '这份积分';
  const hit = CI_REL_DAY_WORDS.find((w) => exp.startsWith(w));
  return `${day}${hit ? '' : '的'}${hit ? exp.slice(hit.length) : exp}`;
}
function ciPendText(p) {
  const label = p.label || p.today || '';
  const day = ciDayWord(p.today);
  if (!day) return `${label}：${p.expect || '这份积分'}还没到账`;
  return `${label}：${ciExpectPhrase(p, day)}还没到账`;
}

/* 到期没等来的那一行：不再占着「正在等」那一段，但欠的是哪天、盯到什么时候收手要留着 */
function ciPastText(p) {
  const label = p.label || p.today || '';
  const day = ciDayWord(p.today);
  const phrase = day ? ciExpectPhrase(p, day) : (p.expect || '这份积分');
  const until = p.deadline ? `（盯到 ${stampTime(p.deadline).slice(5)}）` : '';
  return `${label}：${phrase}至今未到账${until}`;
}

/* 老日志里可能还带着「（驾驶舱读状态时检测到，非驾驶舱领取）」这类旁注；
   展示与导出时统一剥掉，新日志从源头就不再写。 */
function ciLogClean(msg) {
  return String(msg || '')
    .replace(/（驾驶舱读状态时检测到，非驾驶舱领取）/g, '')
    .replace(/（驾驶舱读状态时检测到，非驾驶舱派出）/g, '')
    .replace(/（非驾驶舱领取）/g, '');
}

/* 领取日志一行属于哪一类。三档颜色之外还要分「积分到账」和「已签未到」——
   两者都是 settling，老条目只能按消息文案认（到账了/到账的 = 到账），
   新条目带 arrived 标记（check_arrivals 写的），筛类型和配色共用这一个判据。 */
function ciLogKind(x) {
  if (x.source === 'external') return 'ext';
  if (x.source === 'auto-stop') return 'stop';
  if (x.claimed === true) return 'ok';
  if (x.settling === true) {
    if (x.arrived === true || /到账了|到账的/.test(x.message || '')) return 'arrived';
    return 'pending';
  }
  if (x.already === true) return 'already';
  return 'bad';
}
/* 筛选下拉里的类型清单，顺序就是常用度 */
const CI_LOG_KINDS = [
  ['ok', '签到成功（领到）'],
  ['arrived', '积分到账'],
  ['pending', '已签未到（等到账）'],
  ['bad', '没领成'],
  ['ext', '官方客户端签到'],
  ['already', '已领过'],
  ['stop', '自动签到停止重试'],
];

/* 领取日志一行该说什么、什么颜色。三档，不是两档：
   旅行猫那种「这一步做成了、奖励要等猫回来」的 settling，画成红色「没领成」
   等于把一次成功的派出说成事故（她 2026-10-23 圈的正是这条）。
   签到页日志、导出 CSV 两处共用这一个判据（首页那块「最近领过的」已按她 11-05 的要求撤掉）。 */
function ciLogTone(x) {
  const tone = ciLogResult(x);
  const source = { auto: '自动领取', manual: '手动领取' }[x.source];
  return source ? { ...tone, word: `${source} · ${tone.word}` } : tone;
}

function ciLogResult(x) {
  const k = ciLogKind(x);
  const u = ciUnit(x);
  // 这一条本次获得多少：credit 是实际到账，reward 是日/趟奖励（已领过、派出这类
  // 还没到手时拿它）。数字带千分位，单位跟着产品口径走（豆包=额度、玻尔=光子）。
  const got = (v) => (v == null ? '' : `${nfmt(v)} ${u}`);
  const amount = x.credit != null ? got(x.credit) : (x.reward != null ? got(x.reward) : '');
  // 文案里已经写了这个金额（如「跟踪这一天的 30 积分」）就别再叠一遍
  const mentions = (msg, v) => v != null && new RegExp(`${v}\\s*${u}`).test(String(msg || ''));
  // 外部签到：她在官方客户端自己签的（或自动检测到的），不是驾驶舱领的，
  // 单独一个颜色，跟"领到"的绿、"没领成"的红都分开
  if (k === 'ext') {
    const msg = ciLogClean(x.message) || '官方客户端签到';
    const v = x.credit != null ? x.credit : x.reward;
    if (v != null) {
      return { cls: 'ext', word: mentions(msg, v) ? msg : `${msg} · 本次获得 ${got(v)}` };
    }
    // 活跃地图是打卡型活动：不发积分，别硬凑一个数出来
    if (u === '活跃' || x.store === 'workbuddy-activity') {
      return { cls: 'ext', word: `${msg} · 打卡型活动，不发积分` };
    }
    return { cls: 'ext', word: `${msg} · 本次获得 — ${u}` };
  }
  if (k === 'stop') {
    return { cls: 'mid', word: x.message || '自动签到已停止重试' };
  }
  if (k === 'ok') {
    const head = amount ? `领到 ${amount}` : (u === '活跃' ? '已打卡' : '领到');
    return { cls: 'ok', word: `${head}${x.message ? ` · ${x.message}` : ''}` };
  }
  if (k === 'arrived' || k === 'pending') {
    const msg = x.message || '已经推进了一步，等它到账';
    const v = x.credit != null ? x.credit : x.reward;
    if (v == null || mentions(msg, v)) return { cls: 'mid', word: msg };
    return { cls: 'mid', word: `${msg} · ${k === 'arrived' ? '到账' : '本趟'} ${got(v)}` };
  }
  if (k === 'already') {
    return { cls: 'mid', word: amount ? `今天已领过 · ${amount}` : '今天已领过' };
  }
  const why = x.error || x.message;
  return { cls: 'bad', word: `没领成${why ? `：${why}` : ''}` };
}

/* 中转站行的 store 是 `relay:<套餐 id>`（后端 `checkin::relay_store` 定的），
   直接显示就是一串英文 id（老师 2026-12-20 圈出来的正是这三行）。
   套餐台账里存着人起的中文名（「AI福利站」「星驰API公益站」…），拿它换掉。
   台账还没加载、或这份套餐刚被删掉时返回空串，让调用方回落到原 store 名——
   宁可显示 id 也不能显示空白。

   `typeof S` 这层保护不是多余的：日志渲染会被单测和几个子页面在
   「全局 S 还没建好」的时机调到（plans-session 那组测试就是），
   直接写 `S.data` 会抛 ReferenceError 把整个页面渲染带崩。 */
function ciRelayName(store) {
  const id = String(store || '').replace(/^relay:/, '');
  if (!id || id === store) return '';
  const plans = (typeof S !== 'undefined' && S && S.data && S.data.plans
    && Array.isArray(S.data.plans.plans)) ? S.data.plans.plans : [];
  const p = plans.find((x) => x && x.id === id);
  return (p && (p.product || p.name)) || '';
}

/* 这一行的「Agent · 账号」称呼，筛选下拉和行显示共用一个写法 */
function ciLogWho(x) {
  const name = CI_NAMES[x.store] || ciRelayName(x.store) || x.store || '—';
  return x.account ? `${name} · ${x.account}` : name;
}

/* 表头筛选的弹层：挂在 body 上用 fixed 定位——日志框 overflow:hidden 会裁掉
   绝对定位的子元素。WPS 式打勾清单：点一行勾一行、菜单**不关**，表格在背后跟着变；
   「全部」一勾 = 这一列不筛。点别处收起。
   她 2026-11-08 报的两条都在这修：类别要能多选；菜单自己的滚动条一滚菜单就没了——
   那是关菜单的滚动监听连菜单内部的滚动也当成"外面滚了"，现在分清楚：滚在菜单里不动。 */
let ciLogMenuFor = null;   // 当前开着菜单的列（day / kind / who），没有就 null
function ciLogMenuPop(anchor, menuId, title, items, getSel, onPick) {
  document.querySelectorAll('.cilogmenu').forEach((p) => p.remove());
  ciLogMenuFor = menuId;
  const paint = () => {
    const sel = getSel();
    for (const b of pop.querySelectorAll('button')) {
      const on = b.dataset.v === '' ? sel.length === 0 : sel.includes(b.dataset.v);
      b.classList.toggle('on', on);
      b.querySelector('.cm-mark').textContent = on ? '✓' : '';
    }
  };
  const pop = el('div', { class: 'cilogmenu' },
    el('div', { class: 'cm-title' }, title),
    ...items.map(([v, label, n]) => el('button', {
      type: 'button', class: '', data: { v },
    },
      el('span', { class: 'cm-mark' }, ''),
      el('span', { class: 'cm-label' }, label),
      el('span', { class: 'cm-n' }, n == null ? '' : String(n)))));
  document.body.appendChild(pop);
  paint();
  // 贴着表头单元格拉开；贴边放不下就往回收
  const r = anchor.getBoundingClientRect();
  pop.style.left = `${Math.max(8, Math.min(r.left, window.innerWidth - pop.offsetWidth - 8))}px`;
  pop.style.top = `${Math.max(8, Math.min(r.bottom + 4, window.innerHeight - pop.offsetHeight - 8))}px`;
  const close = () => {
    if (!pop.isConnected) return;
    pop.remove();
    document.removeEventListener('click', onDoc, true);
    window.removeEventListener('scroll', onScroll, true);
    ciLogMenuFor = null;
  };
  const onDoc = (e) => {
    if (pop.contains(e.target)) return;
    if (e.target && e.target.closest && e.target.closest('.cl-h')) return;
    close();
  };
  const onScroll = (e) => {
    if (pop.contains(e.target)) return;   // 菜单里滚：就是在翻清单，不动
    // 日志列表自己的滚动也不关：表头和弹层都不在滚动区里，位置不会错，
    // 她要边筛边对着底下的行看
    if (e.target && e.target.classList && e.target.classList.contains('cilogrows')) return;
    close();
  };
  pop.addEventListener('click', (e) => {
    const b = e.target.closest('button');
    if (!b) return;
    e.stopPropagation();
    const sel = new Set(getSel());
    if (b.dataset.v === '') {
      sel.clear();                        // 「全部」= 这一列不筛
    } else if (sel.has(b.dataset.v)) {
      sel.delete(b.dataset.v);
    } else {
      sel.add(b.dataset.v);
    }
    paint();
    onPick([...sel]);
  });
  setTimeout(() => document.addEventListener('click', onDoc, true), 0);
  window.addEventListener('scroll', onScroll, true);
}

/* 表头单元格：列名（筛着的时候后面跟选中的值）+ 小三角。点了弹打勾清单 */
function ciLogColHead(label, active, menuId, tip, items, getSel, onPick) {
  const cell = el('span', { class: `cl-h${active ? ' on' : ''}`, title: tip },
    el('span', { class: 'cl-h-l' }, active ? `${label} · ${active}` : label),
    el('span', { class: 'cl-h-c' }, '▾'));
  cell.addEventListener('click', (e) => {
    e.stopPropagation();
    if (ciLogMenuFor === menuId) {
      ciLogMenuFor = null;
      document.querySelectorAll('.cilogmenu').forEach((p) => p.remove());
      return;
    }
    ciLogMenuPop(cell, menuId, `按${label}筛（可多选，点了立刻生效）`, items, getSel, onPick);
  });
  return cell;
}

/* 领取日志面板：今天 / 近 7 天 / 近 30 天 / 全部 + 按类型/按 Agent 筛选 + 导出 CSV */
const CI_LOG_RANGES = [
  ['today', '今天', 0],
  ['yesterday', '昨天', 1],
  ['d7', '近 7 天', 6],
  ['d30', '近 30 天', 29],
  ['all', '全部', null],
];
function ciLogPanel(d) {
  // 新的在前。按「日期 + 时刻」排而不是只 reverse：日志是按写入顺序追加的，
  // 同一里天的 at_time 可能前后不单调（补记、回填、手工改账），只按日期排会把 00:52 排在 00:35 后面。
  const logStamp = (x) => `${x.at || ''} ${x.at_time || ''}`.trim();
  const all = (((d.state || {}).log) || [])
    .map((x, i) => ({ x, i }))
    .sort((a, b) => logStamp(b.x).localeCompare(logStamp(a.x)) || (b.i - a.i))
    .map((v) => v.x);
  const range = S.ciLogRange || 'today';
  const def = CI_LOG_RANGES.find((x) => x[0] === range) || CI_LOG_RANGES[0];
  const from = def[2] == null ? '' : localDay(def[2]);
  const singleDay = range === 'today' || range === 'yesterday';
  const ranged = from ? all.filter((x) => singleDay ? x.at === from : (x.at || '') >= from) : all;
  // 表头筛选（她 2026-11-08 要的 WPS 表格那意思）：三列表头各带小三角——
  // 时间筛具体某天、Agent·账号筛号、结果筛类型；各列计数互不管对方筛到哪
  const dayCount = new Map();
  const kindCount = new Map();
  const whoCount = new Map();
  for (const x of ranged) {
    const d0 = x.at || '';
    dayCount.set(d0, (dayCount.get(d0) || 0) + 1);
    const k = ciLogKind(x);
    kindCount.set(k, (kindCount.get(k) || 0) + 1);
    const w = ciLogWho(x);
    whoCount.set(w, (whoCount.get(w) || 0) + 1);
  }
  // 存着的筛选值在这批记录里已经没有对应项时（比如切回了「今天」）就地清掉，
  // 别让表头亮着、列表却筛着个看不见的值。三个都是数组：[] = 不筛
  if (S.ciLogDay.length) S.ciLogDay = S.ciLogDay.filter((d0) => dayCount.has(d0));
  if (S.ciLogKind.length) S.ciLogKind = S.ciLogKind.filter((k) => kindCount.has(k));
  if (S.ciLogWho.length) S.ciLogWho = S.ciLogWho.filter((w) => whoCount.has(w));
  const rows = ranged.filter((x) =>
    (!S.ciLogDay.length || S.ciLogDay.includes(x.at || ''))
    && (!S.ciLogKind.length || S.ciLogKind.includes(ciLogKind(x)))
    && (!S.ciLogWho.length || S.ciLogWho.includes(ciLogWho(x))));

  const box = el('section', { class: 'cilogbox' });
  const head = el('div', { class: 'ciloghead' },
    el('b', {}, '领取日志'),
    el('span', { class: 'kv' }, rows.length
      ? `${rows.length} 条${(S.ciLogDay.length || S.ciLogKind.length || S.ciLogWho.length) ? `（筛自 ${ranged.length}）` : from ? `（${from}${singleDay ? '' : ' 起'}）` : ''}`
      : (ranged.length ? '这几个筛选条件下没有记录' : '这段时间没有记录')));
  head.appendChild(el('span', { class: 'sp' }));
  for (const [id, label] of CI_LOG_RANGES) {
    head.appendChild(el('button', {
      class: `ci-chip${range === id ? ' on' : ''}`, type: 'button',
      title: id === 'all' ? '台账里保留的全部记录（后端留最近 2000 条）' : `只看${label}`,
    }, label)).addEventListener('click', () => {
      S.ciLogRange = id;
      // 换了时间范围，旧列表的滚动位置对新列表没意义，从头看
      S.ciLogKeep = 0;
      renderCheckin();
    });
  }
  head.appendChild(btn('导出', 'sm', () => ciLogExport(rows), '把当前这几天的记录导成 CSV（Excel 能直接开），存哪了会写明白'));
  box.appendChild(head);

  // 表头行：三列各带一个小三角，点了弹值清单——她要的"在原来的表头每一项上加下拉"，
  // 列宽跟下面的数据行用同一套 class，对得齐
  if (all.length) {
    const dayItems = [['', '全部', ranged.length],
      ...[...dayCount.keys()].sort((a, b) => b.localeCompare(a))
        .map((d0) => [d0, ciDayWord(d0), dayCount.get(d0)])];
    const kindItems = [['', '全部', ranged.length],
      ...CI_LOG_KINDS.filter(([k]) => kindCount.has(k))
        .map(([k, label]) => [k, label, kindCount.get(k)])];
    const whoItems = [['', '全部', ranged.length],
      ...[...whoCount.keys()].sort((a, b) => a.localeCompare(b, 'zh'))
        .map((w) => [w, w, whoCount.get(w)])];
    const kindLabel = (k) => (CI_LOG_KINDS.find(([x]) => x === k) || [k, k])[1];
    // 表头上亮着的摘要：选一个显示它自己，选多个显示「已选 N 项」
    const sum = (arr, one) => (arr.length === 0 ? ''
      : arr.length === 1 ? one(arr[0]) : `已选 ${arr.length} 项`);
    const cols = el('div', { class: 'cilogcols' },
      el('span', { class: 'cl-t' }, ciLogColHead('时间',
        sum(S.ciLogDay, ciDayWord), 'day',
        '按具体某一天筛，可多选（上面的「今天 / 近 7 天…」管范围）',
        dayItems, () => S.ciLogDay,
        (vals) => { S.ciLogDay = vals; S.ciLogKeep = 0; renderCheckin(); })),
      el('span', { class: 'cl-who' }, ciLogColHead('Agent · 账号',
        sum(S.ciLogWho, (w) => w), 'who',
        '按 Agent（账号）筛，可多选；选项后面是条数',
        whoItems, () => S.ciLogWho,
        (vals) => { S.ciLogWho = vals; S.ciLogKeep = 0; renderCheckin(); })),
      el('span', { class: 'cl-r' }, ciLogColHead('结果',
        sum(S.ciLogKind, kindLabel), 'kind',
        '按结果类型筛，可多选：签到成功 / 积分到账 / 没领成…',
        kindItems, () => S.ciLogKind,
        (vals) => { S.ciLogKind = vals; S.ciLogKeep = 0; renderCheckin(); })));
    box.appendChild(cols);
  }

  if (!rows.length) {
    box.appendChild(el('div', { class: 'qempty' }, ranged.length
      ? '筛选条件下一条都没有：点表头的小三角换一个值，或选「全部」。'
      : all.length
        ? '这几天没有领取记录，换个时间段看看（或点「全部」）。'
        : '还没有领取记录：领过一次之后这里会逐条记下来。'));
    return box;
  }
  const list = el('div', { class: 'cilogrows' });
  for (const x of rows) {
    const who = ciLogWho(x);
    const t = ciLogTone(x);
    // 老条目没有 at_time（只有日期），新条目精确到秒——有就一起显示
    const when = x.at_time ? `${x.at || ''} ${x.at_time}`.trim() : (x.at || '—');
    list.appendChild(el('div', { class: 'cilogrow' },
      el('span', { class: 'cl-t' }, when),
      el('span', { class: 'cl-who', title: who }, who),
      el('span', { class: `cl-r ${t.cls}`, title: t.word }, t.word)));
  }
  box.appendChild(list);
  return box;
}

/* 导出领取日志。以前走 WebView2 的匿名下载（blob + a.click），文件落进系统下载
   目录，界面只说"已导出 82 条"——她根本不知道文件在哪（2026-11-08 她报的第 2 条）。
   现在交给后端写：存进「下载」文件夹、把完整路径报回来标清楚，还能一键打开所在文件夹。
   CSV 在这里拼（含转义），BOM 由后端补——Excel 打开中文不乱码。 */
async function ciLogExport(rows) {
  if (!rows.length) { toast('这段时间没有记录', false); return; }
  const esc = (v) => `"${String(v == null ? '' : v).replace(/"/g, '""')}"`;
  // 金额和单位分两列：单位跟着产品口径走（豆包=额度、玻尔=光子、其余=积分）
  const lines = ['日期,时间,产品,账号,结果,数量,单位,说明'];
  for (const x of rows) {
    lines.push([
      x.at || '', x.at_time || '', CI_NAMES[x.store] || ciRelayName(x.store) || x.store || '', x.account || '',
      x.source === 'external' ? '官方客户端签到'
        : x.source === 'auto-stop' ? '自动签到停止重试'
        : x.claimed ? '领到' : x.settling ? '已推进（等到账）' : x.already ? '已领过' : '没领成',
      x.credit != null ? x.credit : (x.reward != null ? x.reward : ''),
      ciUnit(x),
      (x.error || ciLogClean(x.message) || '').replace(/[\r\n]+/g, ' '),
    ].map(esc).join(','));
  }
  let r;
  try {
    r = await invoke('action', { payload: { action: 'checkin_export', csv: lines.join('\r\n') } });
  } catch (e) {
    toast(`导出没跑通：${String((e && (e.message || e)) || e).slice(0, 160)}`, false);
    return;
  }
  if (!r || r.ok !== true) { toast((r && r.msg) || '导出没跑通', false); return; }
  // 路径要挂得住：15 秒的 toast 之外再给一个不自动消失的框，能一键打开文件夹
  toast(r.msg, true, 15000);
  if (await askConfirm(`CSV 存到了：\n${r.path}\n\n同名文件按天覆盖：今天再导几次都是这一份。`,
    { title: '已导出领取日志', okText: '打开所在文件夹' })) {
    invoke('action', { payload: { action: 'reveal_dir', dir: r.dir } }).catch(() => null);
  }
}

/* ---------------- 协作（AgentHub 工作流看板 iframe） ---------------- */
const AGENTHUB_UI = 'http://127.0.0.1:8766/';
let collabState = '';            // '' 未探测 · 'up' 已连接 · 'down' 未启动
let collabTab = '';              // 协作页左侧入口：'' 看板 · channel / acceptance / spaces
let collabTimer = null;

function collabSrc() { return AGENTHUB_UI + (collabTab ? '#' + collabTab : ''); }

document.addEventListener('click', (e) => {
  const b = e.target.closest('[data-collab-tab]');
  if (!b) return;
  collabTab = b.dataset.collabTab || '';
  document.querySelectorAll('[data-collab-tab]').forEach(x => x.classList.toggle('primary', x === b));
  const fr = $('collab-frame');
  if (collabState === 'up' && fr) fr.setAttribute('src', collabSrc());
  else ensureCollab(true);
});

async function probeCollab() {
  try {
    await fetch(AGENTHUB_UI + 'api/overview', { mode: 'no-cors', cache: 'no-store' });
    return true;                 // opaque 响应也算通：只验证端口活着
  } catch { return false; }
}

async function ensureCollab(force) {
  const st = $('collab-status');
  const off = $('collab-off');
  const fr = $('collab-frame');
  const hint = $('collab-hint');
  if (!fr || !off) return;
  if (force) collabState = '';
  if (collabState === '') {
    st.textContent = '探测 AgentHub 看板…';
    collabState = (await probeCollab()) ? 'up' : 'down';
  }
  if (collabState === 'up') {
    if (fr.getAttribute('src') !== collabSrc()) fr.setAttribute('src', collabSrc());
    fr.hidden = false; off.hidden = true; hint.hidden = true;
    st.textContent = '已连接 ' + AGENTHUB_UI.replace(/\/$/, '');
  } else {
    fr.removeAttribute('src');
    fr.hidden = true; off.hidden = false;
    hint.hidden = false;
    hint.textContent = '未探测到看板服务（127.0.0.1:8766）；启动后每 5 秒自动重试。';
    st.textContent = '看板未启动';
    if (!collabTimer) {
      collabTimer = setTimeout(() => {
        collabTimer = null;
        if (S.view === 'collab') ensureCollab(true);
      }, 5000);
    }
  }
}


/* ---------------- 账号库 ---------------- */
function renderToolbar(d) {
  const app = d.apps.find((a) => a.id === S.cur);
  renderClaudeRuntime(app, d.apps);
  // 这个 Agent 自己装了什么扩展（插件/连接器/MCP/技能分开列），在账号卡片上方
  renderAgentExtensions(app);
  const tool = isLaunchTool(app);
  const direct = tool || app?.id === 'claude-desktop';
  $('cur-title').textContent = isClaudeRuntime(app) ? 'Claude' : app?.name || '程序';
  for (const id of ['btn-hide', 'btn-reload', 'btn-agent-sessions']) $(id).hidden = tool || !app;
  const nb = $('btn-new');
  nb.hidden = !app;
  nb.textContent = direct ? '启动程序' : '添加账号';
  nb.title = direct ? '启动已安装的程序' : '创建账号档案';
  nb.disabled = !app?.installed;
  const list = d.instances.filter((i) => i.app === S.cur);
  // 隐藏的号不计进「N 个账号」：它们这会儿不在列表里，摆出来只会让人以为还有事要做
  const visCount = list.filter((i) => i.hidden !== true).length;
  const hidCount = list.length - visCount;
  $('cur-count').textContent = !direct && list.length
    ? `${visCount} 个账号${hidCount ? ` · ${hidCount} 个已隐藏` : ''}` : '';
  const cap = $('cur-cap');
  const hint = $('cur-hint');
  clear(cap); clear(hint);
  if (!app) { cap.hidden = true; hint.hidden = true; return; }
  cap.hidden = false;
  cap.className = 'capabilities';
  cap.title = '';
  cap.append(...capabilityBadges(app, 'pill'));
  hint.hidden = false;
  const forget = $('btn-forget');
  if (forget) forget.hidden = tool || !app.removed;
  if (tool) {
    if (!app.installed) hint.append('未找到可执行文件。');
    hint.hidden = !hint.childNodes.length;
    return;
  }
  if (!app.installed) {
    hint.append(app.removed
      ? '可执行文件已不存在；记录保留，可点右上「清理记录」移除。'
      : '未找到程序文件。可以扫描 Agent 或手动指定新位置。');
  } else if (app.id === 'claude-desktop') {
    cap.title = 'Cowork 与 Code 的登录和会话由 Claude 管理。';
  } else if (Array.isArray(app.independent_windows)) {
    cap.title = '添加账号后，在账号卡上点「启动」可打开该账号的实例。';
  } else if (app.isolatable) {
    // 「可多开」徽章已经说清了，不再摆整段说明
  } else if (app.id === 'zcode') {
    cap.title = 'BigModel 与 Z.ai 独立保存凭据，共用本机对话。切换需重启 ZCode。';
  } else if (app.id === 'antigravity') {
    cap.title = 'Google 账号授权后凭据写入系统凭据库，共用本机对话。切换需重启 Antigravity。';
  } else if (app.shared_profile) {
    // 徽章自己写着「账号共用一份档案」，这里不再补一句废话；细节收进徽章的悬停
    cap.title = app.auth_switch
      ? '不能同时多开：几个账号共用一份档案。已存过登录态的号可一键切过去（客户端会重启一次）；没存过的先在程序里登一次。'
      : '不能同时多开：几个账号共用一份档案，切换在客户端里做（退出登录 → 登另一个号）。';
  } else {
    cap.title = '不能同时多开，用「设为当前」换号：默认档案指向该账号目录，一次一个号；换号前先关掉程序窗口。';
  }
  // 换号记录指向一个已被删掉的账号：档案目录还挂着 junction，程序会读到一个不存在的档案。
  // 不给个还原入口，用户只能看着侧栏那个失效的 ⇄ 标记发愁（ZCode 就卡在这）
  if (app.swap_orphan) {
    hint.append(el('span', { class: 'orphan' },
      `档案目录还被换号接管着，但账号「${app.swapped}」已经不存在了。`,
      btn('还原默认档案', 'danger sm', () => run('swap_clear', { app: app.id }),
        '删掉那个失效的目录链接，把你原来的档案目录改回原名（零风险，不会动数据）')));
  }
  // 「这台机器现在登的是谁」——产品级的一份真值，必须摆在卡片之外说。
  // 不摆出来，卡片停在旧号就会被当成"刷新没用"，而实际是本机已经换成另一个号了。
  if (app.identity_only) {
    const cached = app.machine?.value || {};
    const line = el('span', { class: 'orphan' }, cached.ok
      ? `本机缓存身份：${cached.account}（未验证在线会话）`
      : `本机缓存身份：${cached.msg || '尚未读取'}`);
    line.append(btn('重读身份', 'sm', async () => {
      const result = await run('machine_login', { app: app.id, refresh: true });
      if (result?.ok) toast(`缓存身份：${result.account}；未联网验证会话`, true);
    }));
    hint.appendChild(line);
  }
  if (app.local_quota) {
    const mv = (app.machine && app.machine.value) || {};
    const ml = el('span', { class: 'orphan' });
    if (mv.ok) {
      // 单位跟着读数走：DSH 是元、Marvis 是 token，接口没给单位就只写数字，不硬套"积分"
      const mu = mv.unit ? ` ${utxt(mv.unit)}` : '';
      ml.append(`本机登录：${mv.account}${mv.user_type ? `（${mv.user_type}）` : ''}`
        + ` · 剩 ${nfmt(mv.left)}${mu}`
        + `${mv.total != null ? ` / 共 ${nfmt(mv.total)}${mu}` : ''}`);
      // 来源与读取路径收进悬停，需要排查"读错档案"时再展开
      ml.title = `来源 ${mv.source || '?'}${mv.auth_from ? ` · 读的 ${mv.auth_from}` : ''}`
        + `${mv.total == null ? ' · 接口没给总额' : ''}`;
    } else if (mv.unsupported) {
      ml.append('本机登录：没有直读通道，读不到当前账号');
    } else if (app.machine && app.machine.refreshing) {
      ml.append('正在读本机登录账号…');
    } else {
      ml.append(`本机登录：读不到（${mv.err || mv.msg || '未知'}）`);
    }
    ml.append(btn('重读', 'sm', async () => {
      const r = await invoke('action', { payload: { action: 'machine_login', app: app.id, refresh: true } });
      toast(r && r.ok ? `本机现在登的是「${r.account}」` : `读不到：${(r && (r.err || r.msg)) || '未知'}`,
        !!(r && r.ok));
      load();
    }, '解一次本机当前默认档案里的登录态（约 1 秒）'));
    hint.appendChild(ml);
  }
  const legacy = legacyWindows(app);
  if (legacy) hint.append(legacy);
  hint.hidden = !hint.childNodes.length;
}

// 服务端读不成、只剩客户端旧缓存时（典型：Qoder 登录令牌过期，本地只剩 8 月的快照）：
// 把"这不是实时余额"直接写在卡片里，别让用户拿旧数做判断
function staleNote(q) {
  // account_only 的 live_error 是"厂商没有余额接口"的解释，不是"服务端没读成"的警告：
  // 对它弹"下面是旧缓存"等于对着一个没有数字的画面说缓存
  if (!q.stale || q.account_only) return null;
  const expired = /TOKEN_EXPIRE|UNAUTHORIZED|401/i.test(q.live_error || '');
  return el('div', { class: 'stale-note', title: q.live_error || '' },
    el('b', {}, expired ? '⚠ 登录令牌已过期 · 下面是旧缓存' : '⚠ 读不到服务端 · 下面是旧缓存'),
    el('span', {}, expired
      ? '打开一次该产品让它自动续期，或重新登录后再点一次卡片上的「刷新额度」'
      : '这份数是客户端上次联网时留下的，可能已经过期'));
}

/* 只读客户端缓存的产品（超级小爱）的"这份数有点旧了"提示。
   和上面那条 staleNote 是两回事：这条说的是"打开一次客户端才会变新"，数本身照样可用；
   所以它带一颗能点的按钮，而不是只挂一句警告。 */
function syncNote(i) {
  const q = i.quota || {};
  if (!q.sync_hint || !i.identity_only) return null;
  const age = Number(q.cached_age) || 0;
  const when = q.fetched_at ? stampTime(q.fetched_at) : '时间未知';
  const box = el('div', { class: 'stale-note sync' },
    el('b', {}, '客户端缓存有一阵没更新了'),
    el('span', {}, ` 上次联网 ${when}${age > 0 ? `（${remoteAgo(age)}）` : ''}；`
      + '打开一次超级小爱让它同步，数就会变新。'));
  box.appendChild(btn('打开客户端并同步', 'sm', () => launchAndSync(i.app, i.name),
    '打开超级小爱客户端并等它联网取数（最多等 90 秒）。已经开着就不会重复开。'));
  return box;
}

/* ================= 额度显示层：档名 / 单位 / scope 一律跟着各产品自己的口径走 =================
   数据层（agenthub + local_quota/state）给什么档名、什么单位、有没有 scope，界面就照那样画：
   不套 WorkBuddy 那三个固定名字，也不把接口没给的数当成 0。 */

/* 单位：接口给的 unit 是厂商原话（credits / 积分 / token / 元 / 次…）。
   只把英文 credits 归一成中文「积分」，其余照原样显示——
   写死成「积分」会把 DSH 的 6.24 元和 Marvis 的 98,557,013 token 说成假话。 */
const UNIT_CN = { credits: '积分', credit: '积分', point: '积分', points: '积分', cny: '元', rmb: '元' };
function utxt(u) {
  const k = String(u == null ? '' : u).trim();
  if (!k) return '积分';
  return UNIT_CN[k.toLowerCase()] || k;
}

/* 接口没给的数就是 null，不许在这一步悄悄变成 0 */
function numv(v) {
  if (v === null || v === undefined || v === '') return null;
  const n = Number(v);
  return Number.isFinite(n) ? n : null;
}

/* 一个产品底下几档的单位：一致就统一显示；
   不一致时大字行按第一档的单位标，小字里把出现的几种单位都说出来，不假装它们是同一种数 */
function unitPlan(groups) {
  const seen = [];
  for (const g of groups) {
    const u = utxt(g.unit);
    if (!seen.includes(u)) seen.push(u);
  }
  return { main: seen[0] || '积分', all: seen, mixed: seen.length > 1 };
}

/* scope（这一档能花在什么上）→ 档名后面那枚小徽章。
   只有"这一档只能花在特定模型上"才值得钉徽章——用户点名要把讯飞星火那档标出来。
   其余 scope 是说明句（"按 token 计数"、"不到期"、"长期有效钱包"），钉成「专属」
   是错的；完整句子在明细面板里整行写出来，这里只留 title 悬浮。
   scope 普遍是一长句，从中间截半句会读成病句，所以短到能独立成词才用原文。 */
const SCOPE_EXCLUSIVE = /(仅|只)[^，,。；;]{0,8}用|专属|不含|限[^，,。；;]{0,8}模型/;
function scopeTag(g) {
  const s = String((g && g.scope) || '').trim();
  if (!s || !SCOPE_EXCLUSIVE.test(s)) return null;
  const short = s.length <= 8 && !/[，,。.；;：:、（）()【】\s]/.test(s);
  return el('span', { class: 'scopeb', title: `这一档只用于：${s}` }, short ? s : '专属');
}

/* 一档里 total、left、逐笔全是空或 0：这一行没话可说，不占地方 */
function quotaHasData(g) {
  // 自己加的包哪怕只填了名字也该显示：她登记的就是"有这一份额度"，把它滤掉等于白登记
  if (g.custom) return true;
  return !!((g.total != null && g.total !== 0) || (g.left != null && g.left !== 0)
    || (g.items || []).length || (g.live_count || 0) || (g.expired_count || 0));
}
/* 渲染层统一的取数入口：归一化 + 丢掉空档 */
function quotaRows(i) {
  return quotaGroups(i).filter(quotaHasData);
}

/* 一档都没有：一句话说清，原因留在 title 里，不摆 0、也不摆一整段 */
function quotaMiss(q) {
  const reason = String(q.stale_hint || q.live_error || '').trim();
  // 只给累计口径的产品（豆包）：有数就报数，别一句"额度读不到"把有数说成没数
  if (q.granted_total) return `累计获得 ${nfmt(q.granted_total)} ${utxt(q.unit || '额度')} · 厂商不给剩余`;
  if (!q.fetched_at && !q.stale && !reason) return '还没读到额度 · 点「↻ 刷新额度」';
  if (q.account_only && !q.stale) return '只读到登录账号，额度没读到';
  return q.stale ? '额度读不到，缓存里也没有' : '额度读不到';
}

/* 积分归一化：agenthub 给的分组优先；老数据或没有分组的产品，把逐桶当成一组。
   界面只认这一种形状，不再各处自己拼。
   null 的语义要保住：接口没给 total / used / items[].left 时是 null，不是 0。
   这里一个 null 都不许落成 0，也不许在 left 缺失时拿 total-left 反推 used——
   AStudio「国庆每日登录星火积分赠送」那种「获得明细」表本来就没有逐笔剩余列，
   反推出来的 5,000 会被画成「已使用 5,000 / 5,000」，等于宣称这一笔已经用完（假话）。 */
/* 「最近到期」指的是**还有余额**的那一笔里最早到期的日期，
   不是"还没作废的那一笔里最早到期"——两者差得很实在：AStudio 通用积分 11-02 那包
   已经被扣光，它到不到期都不影响任何余额，真正要盯的是 11-09 还剩 43 的那包。
   后端分组那层是这个口径，界面这行必须照抄它，别自己按到期时间再取一遍最早。 */
function nextUsableExpiry(items) {
  const dated = (items || []).filter((it) => it.expires_on
    && it.expires_on !== EXP_NONE && it.expires_on !== '无限期');
  // 一笔都没给逐笔剩余时（厂商的「获得明细」只给获得数）判不出"用没用完"，退回最早到期
  if (!dated.some((it) => numv(it.left) != null)) {
    return dated.map((it) => it.expires_on).sort()[0] || '';
  }
  const alive = dated.filter((it) => (numv(it.left) || 0) > 0);
  return alive.length ? alive.map((it) => it.expires_on).sort()[0] : '';
}

/* 这一笔到底该算「已过期」还是「有效期内」——**到分钟**判，不是只看日期。
   后端（quota.rs 的 expiry）已经是这套口径，这里是为老数据、远程实例、
   以及只有日期没有时刻的自填日期兜底：只写日期的按当天 23:59 算，
   当天还能用，不算过期。到期时刻已过去 → 过期；缺/未给出/无限期 → 不算过期。 */
function expiredOf(it) {
  if (it && it.expired === true) return true;
  const s = String((it && it.expires_on) || '').trim();
  if (!s || s === EXP_NONE || s === '无限期' || s === '—') return false;
  const d = dtxt(s);
  const m = d.match(/^(\d{4})-(\d{2})-(\d{2})(?:[ T](\d{2}):(\d{2}))?/);
  if (!m) return !!(it && it.days_left != null && it.days_left < 0);
  const end = new Date(+m[1], +m[2] - 1, +m[3], m[4] == null ? 23 : +m[4], m[5] == null ? 59 : +m[5], 59);
  if (Number.isNaN(end.getTime())) return !!(it && it.days_left != null && it.days_left < 0);
  return end.getTime() < Date.now();
}

function quotaGroups(i) {
  const q = i.quota || {};
  const num = numv;
  const diff = (total, left) => (total != null && left != null ? Math.max(0, total - left) : null);
  const norm = (g) => {
    const items = (g.items || []).map((it) => {
      const left = num(it.left), total = num(it.total), used = num(it.used);
      // 玻尔的过期、旧版摊分及未核差额都不能转成消费。
      const photon = (it.unit || g.unit) === '光子';
      if (photon && it.left_alloc) return { ...it, left: null, total, used: null, detail: '旧读数待刷新' };
      // 千问过期钱包会清零，只有过期流水能确认其中多少是作废。
      const unsettled = i.app === 'qwenwork' && it.expired;
      return { ...it, left, total, used: used ?? (photon || unsettled ? null : diff(total, left)) };
    });
    const left = num(g.left), total = num(g.total), used = num(g.used);
    // 厂商没给「已用」时（used_known=false）不许拿 total−left 反推：
    // 那是两个不同口径相减，算出来的数只会让人算不平。
    // 小浣熊就是这种：官网那一栏显示的是**当前余额**，不是发放总额。
    const known = g.used_known !== false && used != null
      && !(g.unit === '光子' && items.some((it) => it.left_alloc));
    return {
      ...g, items, left, total, unit: g.unit || 'credits', scope: String(g.scope || '').trim(),
      used: known ? used : null,
      used_known: known,
    };
  };
  if (Array.isArray(q.groups) && q.groups.length) return q.groups.map(norm);
  const cr = Array.isArray(q.credits) ? q.credits : [];
  if (!cr.length) {
    // 只有一个笼统的剩余/总额（接口抓取或老数据）：也当一档画，否则卡片会显示"没读到额度"。
    // "未给出"/"无限期" 不算有到期信息——Xiaomi MiMo 只读得到登录账号，
    // 三个数全空时合成一档会画出「总剩余 —」+ 一句"官方没给总额，只有剩余"的病句。
    const left = num(q.left), total = num(q.total);
    const hasExp = q.expires_on && q.expires_on !== EXP_NONE && q.expires_on !== '无限期';
    if (left == null && total == null && !hasExp) return [];
    return [norm({
      name: '积分', orig: '积分', gid: 'g:积分', unit: q.unit || 'credits',
      left, total, used: diff(total, left),
      live_count: 1, expired_count: 0, expires: hasExp ? q.expires_on : EXP_NONE,
      days_left: q.days_left, items: [],
    })];
  }
  // 逐桶有 category 就按 category 分，没有就一组"积分"
  const by = new Map();
  for (const c of cr) {
    const name = c.category || '积分';
    if (!by.has(name)) by.set(name, { name, unit: c.unit || 'credits', items: [] });
    by.get(name).items.push({
      label: c.label || '未命名', pool: c.label || '', detail: c.note || '',
      left: c.left, total: c.total,
      used: c.used != null ? c.used : (c.total != null && c.left != null ? Math.max(0, c.total - c.left) : null),
      unit: c.unit || 'credits', expires_on: c.expires_on || '', days_left: c.days_left,
      // 这个日期是不是自己填的：没有这一位，明细里就分不出"厂商给的"和"我记的"
      expires_manual: !!c.expires_manual,
      // 分堆只认后端给的 expired 标记得太脆：老数据、远程实例、自己填的日期都可能没有它。
      // 这里兜一层——到期时刻【已经过去】就直接进「已过期」，日期是今天但还没到点
      // 才留在有效期内（同一套口径，见 quota.rs 的 expiry）。2026-12-14 用户报的
      // 「今天就作废的还挂在有效期内，标签却写今天到期」就是只按天算留下的病。
      expired: expiredOf(c),
    });
  }
  return [...by.values()].map((g) => {
    // 逐笔里缺的数就让它缺：只有给了数的笔参与合计，一笔都没给就整档 null（不许当 0）
    const sum = (k) => {
      const vals = g.items.map((it) => num(it[k])).filter((v) => v != null);
      return vals.length ? vals.reduce((s, v) => s + v, 0) : null;
    };
    const live = g.items.filter((it) => !it.expired);
    const exp = nextUsableExpiry(live);
    // 剩余天数必须跟着同一个日期取：各取各的会画出「最近到期 11-09 · 还剩 0 天」
    // 这种自相矛盾的话（0 天来自 11-02 那笔已经扣光的）
    const expDay = live.find((it) => it.expires_on === exp);
    return norm({
      ...g, orig: g.name, gid: `g:${g.name}`,
      left: sum('left'), total: sum('total'), used: sum('used'),
      live_count: live.length, expired_count: g.items.length - live.length,
      live_left: sum('left'),
      expires: exp, days_left: expDay ? expDay.days_left ?? null : null,
    });
  });
}

/* 百分比只在真的给了分母时才算：total 为 null / 0 一律返回 null，
   调用方据此同时关掉进度条和"已用 X / Y"副行 */
function quotaPct(total, left) {
  if (!total || left == null) return null;
  return Math.max(0, Math.min(100, (left / total) * 100));
}

/* 额度条画的是「用掉了多少」：深色从左往右长，满格＝这笔已经用完。
   以前画的是剩余比例，于是旁边写着「已用 150 / 150」、条子却是一条空槽，读起来正好反了。 */
function usedPct(total, used) {
  if (!total || used == null) return null;
  return Math.max(0, Math.min(100, (used / total) * 100));
}

// 玻尔有累计发放和官方余额，即使过期流水无法归包，仍可显示整档扣减进度。
// 只用于分类展示，保留原始 used 供总览和逐笔消费统计使用。
function quotaGroupProgress(g) {
  const reduced = g.official_pool && g.unit === '光子' && g.total > 0
    && g.left != null && g.left >= 0 && g.left <= g.total
    && (g.used == null || g.used + g.left !== g.total);
  const value = reduced ? g.total - g.left : g.used;
  const pct = usedPct(g.total, value);
  const text = `${reduced ? '已扣减' : '已用'} ${nfmt(value)} / ${nfmt(g.total)} ${utxt(g.unit)}${reduced ? '（含过期）' : ''}`;
  const bar = pct == null ? null : el('div', { class: 'cbar', title: `${text}（剩 ${nfmt(g.left)}）` },
    el('b', { style: `width:${pct}%` }));
  return { text, bar };
}

/* 百分比保留两位，只有完全没动或完全耗尽才显示 100% / 0%。
   妙手 2170.5 / 2200 为 98.66%，不能取整成 99%。 */
function pctTxt(gp) {
  if (gp == null) return '';
  if (gp >= 100) return '100%';
  if (gp <= 0) return '0%';
  return `${Math.min(99.99, Math.max(0.01, gp)).toFixed(2).replace(/\.00$/, '')}%`;
}

/* 汇总口径：单位不一致时 left/total 只加第一档那种单位的档——把 6.24 元和 1,500 积分加成
   "总剩余 1,506.24 元" 是假账。其它单位的档另由 otherLefts/otherLeftNodes 单列成
   `· 39.63 元`，两个数并排摆着，不合并。 */
function quotaAgg(groups) {
  const up = unitPlan(groups);
  const same = up.mixed ? groups.filter((g) => utxt(g.unit) === up.main) : groups;
  const other = up.mixed ? groups.filter((g) => utxt(g.unit) !== up.main) : [];
  const kl = same.filter((g) => g.left != null);
  const kt = same.filter((g) => g.total != null);
  // 百分比额度的店（Antigravity 的 Gemini / Claude·GPT × 5 小时 / 每周 四档）：
  // 四档各 100%，加起来的 400% 是假账——大字只报最紧的那一档，那才是真正卡住人的窗口
  const pctMode = same.length > 0 && same.every((g) => String(g.unit) === '%');
  return {
    up, same, other, pctMode,
    left: pctMode
      ? Math.min(...kl.map((g) => g.left))
      : (kl.length ? kl.reduce((s, g) => s + g.left, 0) : null),
    total: pctMode ? 100 : (kt.length ? kt.reduce((s, g) => s + g.total, 0) : null),
    missLeft: same.length - kl.length,
    missTotal: same.length - kt.length,
  };
}

/* 单位不一致时，非主单位那几档的剩余按单位各自合计（元 / 积分各算各的）。
   单位不同不能并进大字——6.24 元 + 1,500 积分 加成「总剩余 1,506.24 元」是假账；
   但「还剩多少元」必须直接摆出来：只说"另 1 档不计入"等于没告诉人还剩多少钱。 */
function otherLefts(a) {
  const by = new Map();
  for (const g of (a.other || [])) {
    if (String(g.unit) === '%') continue;
    const u = utxt(g.unit);
    if (!by.has(u)) by.set(u, { unit: u, left: null, n: 0, miss: 0 });
    const o = by.get(u);
    o.n += 1;
    if (numv(g.left) != null) o.left = (o.left || 0) + numv(g.left);
    else o.miss += 1;
  }
  return [...by.values()];
}

/* 非主单位那些档，直接按「数字 + 单位」并排写在大字后面：`1,300 积分 · 39.63 元`。
   不加"另有"这类虚词——她要的就是多少元、多少积分两个数都摆出来（2026-12-11）。
   没给剩余的档只留一小句话说明，不摆 0，也不摆破折号。 */
function otherLeftNodes(a, valCls, unitCls) {
  const out = [];
  for (const o of otherLefts(a)) {
    if (o.left == null) {
      out.push(el('span', { class: 'unitnote' }, `${o.n} 档${o.unit}没给剩余`));
      continue;
    }
    out.push(el('span', { class: 'qsep' }, '·'));
    out.push(el('span', { class: valCls }, nfmt(o.left)));
    out.push(el('span', { class: unitCls }, o.unit));
  }
  return out;
}

/* 缺数说明那一小句：谁没给总额、谁没给剩余、单位是不是好几种 */
function quotaCaveat(a, groups) {
  const n = [];
  const one = groups.length === 1;
  if (a.missTotal && a.missLeft && a.missTotal === a.missLeft) {
    // 两个数都没给：分开念会变成"官方没给总额，只有剩余　官方没给剩余"这种自相矛盾的病句
    n.push(one ? '厂商没给积分数' : `${a.missTotal} 档厂商没给积分数`);
  } else {
    if (a.missTotal) n.push(one ? '官方没给总额，只有剩余' : `${a.missTotal} 档官方没给总额，比例先不算`);
    if (a.missLeft) n.push(one ? '官方没给剩余' : `${a.missLeft} 档官方没给剩余`);
  }
  if (a.up.mixed) {
    // 单位不同的数各写各的（`1,300 积分 · 39.63 元`），绝不并成一个和
    n.push(`单位有 ${a.up.all.join(' / ')} 两种，各自分列、不做合计`);
  }
  return n.join('　');
}

/* 排序用的到期键：各种写法都收敛成 dtxt 的 "YYYY-MM-DD HH:MM"（可直接字典序比较），
   没给日期和"无限期"归到最末，别让它们顶到"最早作废"的位置上 */
function expKey(v) {
  const s = String(v == null ? '' : v).trim();
  if (!s || s === EXP_NONE || s === '无限期' || s === '—') return '9999-12-31 23:59';
  return dtxt(s);
}

function expCls(days, stale) {
  if (stale || days == null) return 'exp';
  if (days < 0 || days <= 7) return 'exp danger';
  if (days <= 30) return 'exp warn';
  return 'exp';
}
function quotaPendingText(g) {
  const photon = g.unit === '光子';
  const missing = (g.items || []).filter((it) => it.left == null && (!photon || (!it.expired && !it.spec)));
  if (!missing.length) return '';
  return ` · ${missing.length} 笔${photon ? '余额待核' : '官方只给了获得数'}`;
}

function expText(days, unit, expires) {
  if (days == null) return '';
  if (unit === '光子' && days === 1 && /[ T]00:00(?::00)?$/.test(expires)) return '今晚到期';
  return days < 0 ? '已过期' : days === 0 ? '今天到期' : `${days} 天后过期`;
}
/* 百分比额度（Antigravity）用的是周期重置时刻，不是"过期作废"：
   - 卡片分档行：紧凑显示「HH:MM 重置」（当天）或「MM-DD HH:MM 重置」（跨天），完整日期放 title；
   - 详情页 & 顶部总览：显示具体重置时间 +「今天重置 / X 天后重置」。 */
function groupResetExp(g) {
  if (!g) return '';
  if (g.expires && g.expires !== '—' && g.expires !== EXP_NONE && g.expires !== '无限期') return g.expires;
  const it = (g.items || []).find((x) => x.expires_on && x.expires_on !== '—' && x.expires_on !== EXP_NONE && x.expires_on !== '无限期');
  return it ? it.expires_on : '';
}
function groupResetDays(g) {
  if (!g) return null;
  if (g.days_left != null) return g.days_left;
  const it = (g.items || []).find((x) => x.days_left != null);
  return it ? it.days_left : null;
}
function resetDaysText(days) {
  if (days == null) return '';
  return days < 0 ? '待刷新' : days === 0 ? '今天重置' : `${days} 天后重置`;
}
function pctResetShort(exp, days) {
  const s = exp ? dtxt(exp) : '';
  const m = s.match(/^\d{4}-(\d{2}-\d{2}) (\d{2}:\d{2})/);
  if (m) return days === 0 ? `${m[2]} 重置` : `${m[1]} ${m[2]} 重置`;
  const d = s.match(/^\d{4}-(\d{2}-\d{2})$/);
  if (d) return days === 0 ? '今天重置' : `${d[1]} 重置`;
  return resetDaysText(days);
}

/* 读数来源的话术。三个来源能给出的东西完全不一样：官网逐包才有每个资源包各自的
   到期日，服务端/本机只有「主额度 + 附加包」两个汇总数。
   这一句是用户判断"明细为什么只剩一笔"的唯一线索，不许省。 */
function srcTxt(s) {
  // partial = 余额读到了、只是逐笔/逐包那一块不完整。它不是"读不到"，
  // 所以既不能落到空字符串（卡片上「数据来源」那行会整句消失），
  // 也不能说成"客户端缓存"（那是另一回事，由 stale 那套话术管）。
  return { 'raccoon-book': '本地收支台账', 'raccoon-checked': '人工核对', web: '官网逐包', server: '服务端实时', partial: '服务端实时（明细不全）', 'local-cache': '客户端缓存' }[s] || '';
}

/* 明细那一份读数的来源与截至时间。汇总数每半小时被本机读数刷一次，而逐笔明细
   只有官网给得回来、粗读数不许覆盖它（local_quota 的守卫），所以两者可能差好几个小时，
   必须单独说出来，不然用户看到的就是"数字对不上"或"明细蜷成一团"。 */
function detailStamp(q) {
  const s = srcTxt(q.detail_source);
  const at = q.detail_at ? stampTime(q.detail_at) : '';
  if (!s && !at) return '';
  return `逐笔明细：${s || '来源未记'}${at ? ` · 截至 ${at}` : ''}${q.detail_stale ? '（比汇总旧）' : ''}`;
}

// 官网那次读数没成：逐包额度和各自的到期时间只有官网给，卡上必须留一句
// "为什么没补上、下一步点哪儿"——后端只在真读成时才清空它，所以这句会一直跟着这张卡，
// 直到她把明细补回来。不写这句，卡片就只剩"明细是某天读的"，看起来像读数坏了。
function webNote(q) {
  const e = String(q.web_error || '').trim();
  if (!e || q.stale) return null; // 已经整块标成旧缓存了，不再叠第二句
  return el('div', { class: 'stale-note', title: e },
    el('b', {}, '⚠ 官网逐包明细没读成'),
    el('span', {}, ' · 点「↻ 刷新额度」补上'));
}

function quotaBox(i) {
  const q = i.quota;
  const box = el('div', { class: `quota${q.stale ? ' stale' : ''}` });
  if (i.app === 'raccoon' && q.source === 'partial')
    box.appendChild(el('div', { class: 'stamp warn' }, '待对账 · ' + (q.live_error || '请核对各包剩余')));
  const note = staleNote(q);
  if (note) box.appendChild(note);
  // 只读客户端缓存的产品（小爱）：数不旧就不出现，一旧就带一颗能点的同步按钮。
  // 放在 staleNote 之后：真被判成"不可信"时以那条为准，不叠第二句。
  const sn = syncNote(i);
  if (sn) box.appendChild(sn);
  const wn = webNote(q);
  if (wn) box.appendChild(wn);
  const groups = quotaRows(i);
  if (!groups.length) {
    if (q.local_used) {
      // 只读得到"累计已用"的产品：不冒充余额
      // 数字是按这个账号自己的档案目录读的，不是全机共享
      box.appendChild(el('div', { class: 'row' },
        el('span', { class: 'cap' }, '该档案累计已用'),
        el('span', { class: 'val' }, nfmt(q.local_used)),
        el('span', { class: 'unit' }, utxt(q.unit || 'credits'))));
      box.appendChild(el('div', { class: 'stamp' }, '剩余额度要官网接口，本地读不到'));
      if (q.fetched_at) box.appendChild(el('div', { class: 'stamp' }, `上次读取 ${stampTime(q.fetched_at)}`));
      return box;
    }
    if (q.granted_total) {
      // 厂商只给"累计获得"、没有剩余接口的产品（豆包签到活动）：
      // 有数就要摆出来，但口径必须说死——这是"一共发过多少"，不是"还剩多少"。
      box.appendChild(el('div', { class: 'row' },
        el('span', { class: 'cap' }, '累计获得'),
        el('span', { class: 'val' }, nfmt(q.granted_total)),
        el('span', { class: 'unit' }, utxt(q.unit || '额度'))));
      box.appendChild(el('div', { class: 'stamp' }, '厂商没有剩余额度接口，这里只能看到累计发放'));
      if (q.fetched_at) box.appendChild(el('div', { class: 'stamp' }, `上次读取 ${stampTime(q.fetched_at)}`));
      return box;
    }
    // 一档都没有（MiMo 那种只有登录账号的）：说"读不到"，不许摆一个 0 出来
    box.appendChild(el('div', { class: 'none', title: String(q.live_error || '').trim() }, quotaMiss(q)));
    return box;
  }
  // 整档逐笔都已过期的（TraeCode 邀请好友奖励、积分返还这类）：余额已作废、对总数没有贡献，
  // 在卡片表面逐行铺开太占地方。卡片只列还有效期内的档，这些档点进额度页后照样一档一行、
  // 还能逐笔看明细；汇总口径仍用全部档，和详情页保持同一份数。
  const deadGroups = groups.filter((g) => g.all_expired);
  const liveGroups = groups.filter((g) => !g.all_expired);
  const badgeGroups = liveGroups.length ? liveGroups : groups;
  // 汇总口径：只加给了数的档；单位不一致时只加第一档那种单位的档（小字里说清楚）
  const a = quotaAgg(groups);
  const up = a.up;
  // 「剩余」和「共多少」**必须同源**，否则算出来的「已用」就是假账。
  // 2026-12-14 实测踩到过：后端顶层 left 已经只加积分（500），而这里 aTotal 却用分组
  // 求和把席位 ¥40 也加进来（540），于是卡片写出「已用 40 / 540 积分」——40 元被当成积分。
  // 现在的规则：
  //   · 单位一致、且后端 left/total 两个都有 → 两个都用后端（服务端权威、同源）；
  //   · 其余情况（单位混合 / 后端缺一个 / 百分比额度）→ 两个都用前端分组求和（同源）。
  const bLeft = numv(q.left);
  const bTotal = numv(q.total);
  const useBackend = !up.mixed && bLeft != null && bTotal != null;
  const left = a.pctMode ? a.left : (useBackend ? bLeft : a.left);
  const aTotal = a.pctMode ? 100 : (useBackend ? bTotal : a.total);
  // 「已用」只有在**总额与剩余同源**时才算得出来。
  // 小浣熊这类：厂商给的总额就是当前余额（官网那一栏显示的也是它），
  // 拿它减剩余必然得 0 ——「已用 0 / 15,878」是凭空来的数。
  // 有档位明确说「厂商没给已用」时，这一行就不摆已用与共多少。
  const usedKnown = groups.length > 0 && groups.every((g) => g.used_known !== false);
  const used = usedKnown && left != null && aTotal != null
    ? (i.app === 'bohrium' ? a.same.reduce((n, g) => n + g.used, 0) : Math.max(0, aTotal - left)) : null;
  const pct = quotaPct(aTotal, left);
  const uPct = usedPct(aTotal, used);
  const dl = badgeGroups.map((g) => g.days_left).find((x) => x != null);
  const tightG = a.pctMode ? (badgeGroups.find((g) => g.left === left) || badgeGroups.find((g) => groupResetExp(g))) : null;
  const tightExp = a.pctMode ? (groupResetExp(tightG) || q.expires_on || '') : '';
  const topDays = q.days_left != null ? q.days_left : (tightG ? groupResetDays(tightG) : dl);
  const topBadge = a.pctMode
    ? ((tightExp || topDays != null)
      ? el('span', {
        class: 'exp',
        title: tightExp ? `最紧一档重置时间 ${dtxt(tightExp)}` : '',
      }, pctResetShort(tightExp, topDays))
      : null)
    : (q.days_left != null || dl != null
      ? el('span', { class: expCls(q.stale ? null : (q.days_left != null ? q.days_left : dl), q.stale) },
        expText(topDays, up.main, q.expires_on || badgeGroups.find((g) => g.days_left === topDays)?.expires)) : null);
  // 单位不止一种时，非主单位那几档的剩余直接并排写在大字这一行（`1,300 积分 · 39.63 元`）：
  // 只说"另 1 档不计入"她看不到到底还剩多少元
  const otherNodes = up.mixed && !a.pctMode ? otherLeftNodes(a, 'val', 'unit') : [];
  box.appendChild(el('div', { class: 'row' },
    el('span', { class: 'cap' }, a.pctMode ? '最紧一档' : '总剩余'),
    el('span', { class: 'val' }, a.pctMode ? `${nfmt(left)}%` : nfmt(left)),
    el('span', { class: 'unit' }, a.pctMode ? '' : up.main),
    ...otherNodes,
    topBadge));
  const srow = [
    // 百分比额度不摆"共 100 %/已用 0"：分母是 100% 这件事没信息量，各档自己那行已经写清楚了
    !a.pctMode && pct != null && used != null && usedKnown
      ? el('span', { class: 'used' },
        `已用 ${nfmt(used)} / ${nfmt(aTotal)} ${up.main}`) : null,
    !a.pctMode && pct != null && used != null && usedKnown
      ? el('span', {}, `剩 ${pctTxt(pct)}`) : null,
    // 缺数说明（谁没给总额 / 谁没给剩余 / 单位是不是好几种）由 quotaCaveat 一处说完，不重复
    el('span', { class: 'unitnote' }, quotaCaveat(a, groups)),
  ].filter((x) => x && String(x.textContent || '').trim());
  if (srow.length) box.appendChild(el('div', { class: 'row sub' }, srow));
  if (uPct != null) box.appendChild(el('div', { class: `bar${uPct > 85 ? ' low' : ''}` },
    el('i', { style: `width:${uPct}%` })));
  // 每一档一行：厂商自己的档名 + scope 徽章 + 剩/总 + 到期。
  // 只有一个笼统"积分"档、又没有逐笔可看时不重复列——那一行和上面的大字是同一份数
  const list = el('div', { class: 'credits' });
  const showList = liveGroups.filter((g) => !(liveGroups.length === 1 && !g.items.length && !g.scope
    && /^(积分|额度)$/.test(g.name)));
  for (const g of showList) {
    // 官方没给总额时不许拿它算比例：比例落成 0 会画成"剩 128,456（0%）"+ 一条 0% 的条子，
    // 看着像这笔一分没动，实际只是这一档压根没有分母
    const gp = quotaPct(g.total, g.left);
    const progress = quotaGroupProgress(g);
    const gu = utxt(g.unit);
    const pctG = String(g.unit) === '%';
    const resetExp = pctG ? groupResetExp(g) : '';
    const resetDays = pctG ? groupResetDays(g) : null;
    // 厂商没给「已用」时（used_known=false），g.total 是**当前余额**不是发放总额，
    // 拿它当分母算「已用 X / Y」会算出 0/余额 —— 看着像一分没动，实际是厂商没这个数。
    // 这时改说厂商给的「累计发放」（granted_total），并在标题里说清是哪个口径。
    const granted = g.granted_total != null ? numv(g.granted_total) : null;
    const sub = [
      gp != null && progress.bar && !pctG
        ? el('span', { class: 'cval' }, progress.text) : null,
      // 厂商不给已用但给了累计发放：把「发过多少」摆出来，别让人以为余额就是总量
      gp != null && g.used == null && !pctG && granted != null && granted > 0
        ? el('span', { class: 'cval faint', title: '厂商只给当前余额与累计发放，没给「已用」' },
          `累计发放 ${nfmt(granted)} ${gu}`) : null,
      g.live_count > 1 && !(g.unit === '光子' && g.left === 0)
        ? el('span', { class: 'cval' }, `${g.live_count} 笔在效期`) : null,
      // 只看**效期内**的笔：已过期的那些厂商本来就不给剩余（剩余已作废），
      // 拿它们触发这句话，会把「效期内每一笔都有数」的情况也说成没数（2026-12-07）。
      (g.items || []).length && g.items.some((it) => !it.expired && it.left == null)
        ? el('span', { class: 'cval faint' }, g.unit === '光子' ? '部分余额待核' : '逐笔只给了获得数') : null,
      gp == null && g.left == null ? el('span', { class: 'cval faint' }, '这一档没给出数值') : null,
    ].filter(Boolean);
    list.appendChild(el('div', { class: 'credit' },
      el('div', { class: 'row' },
        el('span', { class: 'clab', title: g.name }, g.name),
        scopeTag(g),
        el('span', { class: 'cleft' }, g.all_expired
          ? `已全部过期${g.expired_count ? ` · ${g.expired_count} 笔` : ''}`
          : g.left == null
            ? '剩余未给出'
            : (String(g.unit) === '%'
              ? `剩 ${nfmt(g.left)}%`
              : `剩 ${nfmt(g.left)}${up.mixed ? ` ${gu}` : ''}${gp != null ? `（${pctTxt(gp)}）` : ''}`)),
        pctG
          ? ((resetExp || resetDays != null)
            ? el('span', {
              class: 'exp',
              title: resetExp ? `重置时间 ${dtxt(resetExp)}` : '',
            }, pctResetShort(resetExp, resetDays))
            : null)
          : (g.days_left != null || g.expires)
            ? el('span', {
              class: expCls(g.days_left, q.stale),
              title: `${g.expires === EXP_NONE || g.expires === '无限期' ? '到期时间' : expiryLabel(g)} ${dtxt(g.expires)}${g.expired_count ? ` · 另有 ${g.expired_count} 笔已过期` : ''}`,
            }, g.expires === EXP_NONE || g.expires === '无限期'
              ? g.expires : expText(g.days_left, gu, g.expires) || dtxt(g.expires))
            : null),
      sub.length ? el('div', { class: 'row sub' }, sub) : null,
      progress.bar));
  }
  if (showList.length) box.appendChild(list);
  if (deadGroups.length) {
    const deadPacks = deadGroups.reduce((n, g) => n + (Number(g.expired_count) || (g.items || []).length || 0), 0);
    box.appendChild(el('div', {
      class: 'stamp deadhint',
      title: '这些档的逐笔资源包都已过期、余额已作废，不在卡片上铺开；点开这张卡的额度页可以逐档逐笔查看',
    }, `${liveGroups.length ? '另有 ' : ''}${deadGroups.length} 档已全部过期${deadPacks ? ` · ${deadPacks} 笔` : ''} · 点开查看`));
  }
  if (q.local_used) {
    box.appendChild(el('div', { class: 'stamp' },
      `该档案累计已用 ${nfmt(q.local_used)} ${utxt(groups[0].unit)}`));
  }
  // 数据来源：服务端实时 / 官网逐包 / 客户端旧缓存。用户得能一眼分清这三者
  // （旧缓存已在卡片顶部那条提示里说明，这里就不再重复，只给"实时"一个正面确认）
  const src = q.stale ? '' : (srcTxt(q.source) ? `数据来源 ${srcTxt(q.source)}` : '');
  const meta = [q.fetched_at ? `上次读取 ${stampTime(q.fetched_at)}` : '', src].filter(Boolean).join(' · ');
  if (meta) box.appendChild(el('div', { class: 'stamp' }, meta));
  // 明细比汇总数旧（本机读数只有汇总数、盖不动官网那份逐包明细）：单独一行说清它是几点、哪来的
  if (q.detail_stale) {
    const d = detailStamp(q);
    box.appendChild(el('div', { class: 'stamp warn', title: '比上面的汇总数旧，点卡片上的「刷新额度」补最新的' },
      d || '逐笔明细比汇总数旧'));
  }
  // 登录态是从哪个档案读的：Qoder 0.4.x 换壳后，读到旧档案就会是一份几个月前的旧账，
  // 把路径露出来，出问题时一眼能看出是"读错地方"还是"真没额度"
  return box;
}

function stampTime(sec) {
  const d = new Date(Number(sec) * 1000);
  const z = (v) => String(v).padStart(2, '0');
  return `${d.getFullYear()}-${z(d.getMonth() + 1)}-${z(d.getDate())} ${z(d.getHours())}:${z(d.getMinutes())}`;
}

/* 按天消耗的两张图：波形图（近期走势）+ 热力图（近一年分布）。
   数据源两路：① WorkBuddy 系的本地库逐会话记了各资源包扣掉多少 credits；
   ② Codex / Claude Code 的本机会话日志逐条带了时间戳与 token 用量（usage.rs 聚合）。
   别的产品官方只给余额和逐笔到账时刻，没有逐笔消耗时刻，所以读不到就整块不出现：
   摆一张空图占位等于骗人（同"官方没给总额不许当 0"那是一条判据）。 */
const TREND_RANGES = [30, 90, 365];

function svgNode(tag, attrs) {
  const n = document.createElementNS('http://www.w3.org/2000/svg', tag);
  for (const k in attrs) n.setAttribute(k, attrs[k]);
  return n;
}

/* 稀疏的"有数的那几天"要补成连续日序再画：热力图按列=周对齐，
   波形图若不补零，三天没开机会被画成"消耗骤降"，那是把缺数据说成省着用。 */
function trendSeries(t) {
  if (!t || !Array.isArray(t.days) || !t.days.length) return null;
  const sum = new Map();
  for (const d of t.days) {
    const k = String(d.date || '').slice(0, 10);
    if (!k) continue;
    const cur = sum.get(k) || { v: 0, n: 0 };
    cur.v += numv(d.credits) || 0;
    cur.n += numv(d.sessions) || 0;
    sum.set(k, cur);
  }
  const pad = (x) => String(x).padStart(2, '0');
  const today = new Date();
  today.setHours(0, 0, 0, 0);
  const start = new Date(today);
  start.setDate(start.getDate() - 364);
  start.setDate(start.getDate() - start.getDay());
  const cells = [];
  for (const dt = new Date(start); dt <= today; dt.setDate(dt.getDate() + 1)) {
    const k = `${dt.getFullYear()}-${pad(dt.getMonth() + 1)}-${pad(dt.getDate())}`;
    const hit = sum.get(k);
    cells.push({ date: k, v: hit ? hit.v : 0, n: hit ? hit.n : 0 });
  }
  const nz = cells.map((c) => c.v).filter((x) => x > 0).sort((a, b) => a - b);
  const cut = (p) => (nz.length ? nz[Math.min(nz.length - 1, Math.floor(nz.length * p))] : 0);
  // 厂商自己给了分档阈值（Qoder 那条热力图接口就带 levels 四档）就照它的分，
  // 没给才按我们自己的分位数切——同一份数在官网和驾驶舱分色不同会被当成读数不一致
  const given = Array.isArray(t.levels) ? t.levels.filter((x) => typeof x === 'number') : [];
  return {
    cells, unit: t.unit || 'credits', total: numv(t.total),
    peak: numv(t.peak), peakDate: String(t.peak_date || ''),
    counted: nz.length, from: t.from || cells[0].date, to: t.to || cells[cells.length - 1].date,
    // 这份序列带不带"场会话"：Qoder 那条只有积分数，硬凑一句"0 场会话"就是假话
    hasSessions: t.days.some((d) => (numv(d.sessions) || 0) > 0),
    srcNote: String(t.source || ''),
    levels: given.length === 4 ? given : [cut(0.2), cut(0.4), cut(0.6), cut(0.8)],
    levelsFromVendor: given.length === 4,
  };
}

function heatLevel(v, lv) {
  if (!v || v <= 0) return 0;
  for (let i = 0; i < lv.length; i++) if (v <= lv[i]) return i + 1;
  return 5;
}

function trendWave(s, range) {
  const pts = s.cells.slice(-Math.min(range, s.cells.length));
  const W = 1000, H = 150, TOP = 12, BOT = 16;
  const max = Math.max(...pts.map((p) => p.v), 1);
  const dx = pts.length > 1 ? W / (pts.length - 1) : 0;
  const xy = pts.map((p, i) => [i * dx, H - BOT - (p.v / max) * (H - TOP - BOT)]);
  const clamp = (v, lo, hi) => Math.max(lo, Math.min(hi, v));
  // Catmull-Rom 转三次贝塞尔；控制点的 y 按相邻两点夹住，否则低谷会被冲过 0 变成负数
  let d = `M${xy[0][0].toFixed(2)},${xy[0][1].toFixed(2)}`;
  for (let i = 0; i < xy.length - 1; i++) {
    const p0 = xy[i - 1] || xy[i], p1 = xy[i], p2 = xy[i + 1], p3 = xy[i + 2] || p2;
    const lo = Math.min(p1[1], p2[1]), hi = Math.max(p1[1], p2[1]);
    const c1 = clamp(p1[1] + (p2[1] - p0[1]) / 6, lo, hi);
    const c2 = clamp(p2[1] - (p3[1] - p1[1]) / 6, lo, hi);
    d += ` C${(p1[0] + dx / 3).toFixed(2)},${c1.toFixed(2)}`
      + ` ${(p2[0] - dx / 3).toFixed(2)},${c2.toFixed(2)}`
      + ` ${p2[0].toFixed(2)},${p2[1].toFixed(2)}`;
  }
  const svg = svgNode('svg', {
    class: 'wave', viewBox: `0 0 ${W} ${H}`, preserveAspectRatio: 'none',
  });
  svg.appendChild(svgNode('path', {
    class: 'wfill', d: `${d} L${W},${H - BOT} L0,${H - BOT} Z`,
  }));
  svg.appendChild(svgNode('line', {
    class: 'wbase', x1: 0, y1: H - BOT, x2: W, y2: H - BOT,
  }));
  svg.appendChild(svgNode('path', {
    class: 'wline', d, 'vector-effect': 'non-scaling-stroke',
  }));
  const sel = S.trendSel || '';
  pts.forEach((p, i) => {
    const r = svgNode('rect', {
      class: `whit${p.date === sel ? ' on' : ''}`,
      x: (xy[i][0] - dx / 2).toFixed(2), y: 0,
      width: Math.max(dx, 2).toFixed(2), height: H,
    });
    const tip = svgNode('title', {});
    tip.textContent = `${p.date}　${nfmt(p.v)} ${utxt(s.unit)}`
      + (p.n ? ` · ${p.n} 场会话` : '');
    r.appendChild(tip);
    r.addEventListener('click', () => pickTrend(p));
    svg.appendChild(r);
  });
  // 选中那天钉一条竖导引线。不用 circle：preserveAspectRatio="none" 会把它拉成椭圆，
  // 而带 non-scaling-stroke 的竖线不管窗口多宽都是 1px
  const si = pts.findIndex((p) => p.date === sel);
  if (si >= 0) {
    svg.appendChild(svgNode('line', {
      class: 'wguide', x1: xy[si][0].toFixed(2), y1: TOP - 7,
      x2: xy[si][0].toFixed(2), y2: H - BOT, 'vector-effect': 'non-scaling-stroke',
    }));
  }
  const box = el('div', { class: 'wavewrap' },
    el('div', { class: 'wavey' },
      el('span', { style: `top:${TOP}px` }, nfmt(max)),
      // 大数取半档要取整：1,498,222,653 的半档写成 "276,721,718.5" 是噪声不是精度
      el('span', { style: `top:${(H - BOT) / 2}px` }, nfmt(max >= 1000 ? Math.round(max / 2) : max / 2)),
      el('span', { style: `top:${H - BOT}px` }, '0')),
    el('div', { class: 'wavec' }, svg),
    el('div', { class: 'wavex' },
      // 近一年这个窗口横跨两个日历年，只写 MM-DD 两头会看不出隔了多久
      el('span', {}, pts[0].date),
      el('span', {}, pts[pts.length - 1].date)));
  return box;
}

/* 点任意一天就把那天钉住：波形图与热力图共用一个选中态，两边同时高亮，
   数就常驻在图下面那行里。原来只有悬停 tooltip，鼠标一移开数就没了——
   她要的是能照着抄进笔记的值，不是划过才闪现的提示。 */
function pickTrend(p) {
  S.trendSel = S.trendSel === p.date ? '' : p.date;
  renderDetail();
}

function trendHeat(s) {
  const sel = S.trendSel || '';
  const weeks = [];
  for (let i = 0; i < s.cells.length; i += 7) weeks.push(s.cells.slice(i, i + 7));
  const grid = el('div', { class: 'heat' });
  const mons = el('div', { class: 'hmonths' });
  let lastMon = -1;
  weeks.forEach((wk, wi) => {
    const head = wk[0];
    const m = Number(String(head.date).slice(5, 7));
    // 只在月份第一次出现的那一列打标签，跟官网那种"每月一个刻度"一个画法
    if (m !== lastMon) {
      lastMon = m;
      mons.appendChild(el('span', { style: `left:${wi * 14}px` }, `${m}月`));
    }
    for (let r = 0; r < 7; r++) {
      const c = wk[r];
      // 最后一周不满七天：缺的那几格是"还没到的日子"，画成 0 消耗等于谎报，
      // 但也不能不占位——grid 是按列铺的，少一格后面整列都会错位
      if (!c) {
        grid.appendChild(el('i', { class: 'hc void' }));
        continue;
      }
      const cell = el('i', {
        class: `hc l${heatLevel(c.v, s.levels)}${c.date === sel ? ' sel' : ''}`,
        title: `${c.date}　${nfmt(c.v)} ${utxt(s.unit)}${c.n ? ` · ${c.n} 场会话` : ''}`,
      });
      cell.addEventListener('click', () => pickTrend(c));
      grid.appendChild(cell);
    }
  });
  return el('div', { class: 'heatwrap' }, el('div', { class: 'heatbox' }, mons, grid));
}
/* 热力图一年宽 739px、面板只有 500px 宽，默认停在最左等于先给她看一整片空格子。
   渲染完滚到最右，进来先看见的就是最近这一个月。
   一次 rAF 不够：浮窗重绘时这个元素可能还没接进文档，scrollWidth 量出来是 0，
   所以按帧重试到真能量出可滚的宽度为止（最多 8 帧，之后就不管了）。 */
function heatScrollToRecent(box, tries = 0, preferred = null) {
  const w = box.isConnected ? box.querySelector('.heatwrap') : null;
  const max = w ? w.scrollWidth - w.clientWidth : 0;
  if (max > 0) {
    w.scrollLeft = preferred == null ? max : Math.min(max, Math.max(0, preferred));
    return;
  }
  if (tries < 8) requestAnimationFrame(() => heatScrollToRecent(box, tries + 1, preferred));
}

function trendCharts(q) {
  const t = q && q.trend;
  if (!t) return null;
  if (t.error) {
    return el('div', { class: 'qnote' }, `按天消耗读不到：${t.error}`);
  }
  const s = trendSeries(t);
  if (!s) return null;
  const range = S.trendRange || 90;
  const chips = TREND_RANGES.map((r) => {
    const b = el('button', { type: 'button', class: `tchip${r === range ? ' on' : ''}` },
      r === 365 ? '近一年' : `近 ${r} 天`);
    b.addEventListener('click', () => { S.trendRange = r; renderDetail(); });
    return b;
  });
  const box = el('div', { class: 'trend' });
  const estimated = t.days.reduce((sum, day) => sum + Math.max(0, Number(day.estimated_tokens) || 0), 0);
  if (estimated > 0) box.appendChild(el('p', { class: 'qnote' },
    `含 ${fmtTok(estimated)} 估算 Token。${t.estimate_method || t.estimation_method || '估算仅覆盖可见文本，未包含隐藏上下文。'}`));
  if (typeof t.coverage === 'string' && t.coverage) box.appendChild(el('p', { class: 'qnote' }, t.coverage));
  box.appendChild(el('div', { class: 'trhead' },
    el('b', {}, '消耗趋势'),
    el('span', { class: 'trsum' },
      `近一年合计 ${nfmt(s.total)} ${utxt(s.unit)} · ${s.counted} 天有消耗`
      + (s.peak ? ` · 峰值 ${s.peakDate} ${nfmt(s.peak)}` : '')),
    el('span', { class: 'trrange' }, ...chips)));
  const picked = s.cells.find((c) => c.date === (S.trendSel || ''));
  const pick = el('div', { class: 'trpick' },
    picked
      ? el('span', {}, `${picked.date.slice(0, 4)}年${Number(picked.date.slice(5, 7))}月${Number(picked.date.slice(8, 10))}日　`
        + `${nfmt(picked.v)} ${utxt(s.unit)}`
        + (picked.v <= 0 ? ' · 那天没有消耗记录'
          : s.hasSessions && picked.n ? ` · ${picked.n} 场会话` : ''))
      : qhelp('选择日期查看当日消耗。'));
  if (picked) {
    const cl = el('button', { type: 'button', class: 'tchip' }, '清除');
    cl.addEventListener('click', () => { S.trendSel = ''; renderDetail(); });
    pick.appendChild(cl);
  }
  box.appendChild(pick);
  box.appendChild(trendWave(s, range));
  box.appendChild(trendHeat(s));
  // 滚到最右要等元素真的进了文档、有了布局再做，这里建好还没插入，scrollWidth 是 0
  const heatLeft = S.detail?.trendHeatScroll ?? null;
  requestAnimationFrame(() => heatScrollToRecent(box, 0, heatLeft));
  const how = s.srcNote
    ? `按天分桶来自 ${s.srcNote}`
    : '归日按会话最后活动时间（跨天的会话整笔算到最后那天，不是逐笔流水）';
  const lv = s.levelsFromVendor
    ? '颜色分五档，阈值照厂商给的那份'
    : '颜色按这一年内有消耗的那些天分五档';
  box.appendChild(el('div', { class: 'trfoot' },
    el('span', {}, '一格一天', qhelp(`${lv}。\n${how}。`)),
    el('span', { class: 'trlg' }, '少',
      ...[1, 2, 3, 4, 5].map((k) => el('i', { class: `hc l${k}` })), '多')));
  return box;
}

// One shared component for every account detail, including products with no quota adapter.
// A missing source is explained explicitly; it is not turned into a zero-valued chart.
function usageTrendPanel(instance) {
  const quota = instance.quota || {};
  // Preserve both the native account quota history and local token history.
  // They may differ in unit and attribution, so never add them together.
  const available = trend => trend && Array.isArray(trend.days) && trend.days.length > 0;
  const local = available(quota.local_trend) ? quota.local_trend : null;
  const vendor = available(quota.vendor_trend) ? quota.vendor_trend : null;
  const distinct = local && vendor && JSON.stringify(local) !== JSON.stringify(vendor);
  const wanted = S.detail?.trendSource;
  const selected = wanted === 'vendor' && vendor ? 'vendor' : local ? 'local' : vendor ? 'vendor' : '';
  const chosen = selected === 'vendor' ? vendor : selected === 'local' ? local : null;
  const result = trendCharts(chosen ? { ...quota, trend: chosen } : quota);
  const toggle = distinct ? el('div', { class: 'ctlrow trend-source-switch', role: 'group', aria: { label: '用量数据来源' } },
    ...[['local', '本机会话记录'], ['vendor', '额度历史']].map(([id, label]) =>
      btn(label, `sm${selected === id ? ' primary' : ''}`, () => {
        if (!S.detail) return;
        S.detail.trendSource = id;
        S.trendSel = '';
        renderDetail();
      }, id === 'local' ? '来自本机模型会话，可能是多个账号共用的历史' : '来自该账号保存的额度或厂商用量历史，单位以来源为准')))
    : null;
  const sourceNote = selected === 'local'
    ? (local.scope === 'device' ? '本机模型会话记录；共用历史无法按账号准确拆分。' : '本机模型会话记录；仅反映此数据目录可读取的内容。')
    : selected === 'vendor' ? '已保存的额度历史，单位和范围以来源记录为准。' : '';
  const reasonByApp = {
    'codex-desktop': '尚未读到这个账号的本机会话用量；共享历史可能无法按登录账号拆分。',
    'traework-cn': '尚未找到可读取的逐次用量或完整对话记录，当前无法生成趋势。',
    'opencode': '尚未从该档案读到带时间的模型用量记录。',
    'antigravity': '尚未找到可读取的逐次用量记录；套餐剩余额度不能直接换算成每日 Token。',
    'catpaw': '尚未找到可读取的逐次用量或完整对话记录，当前无法生成趋势。',
  };
  const reason = quota.trend_reason || quota.trend?.reason || quota.trend?.error
    || reasonByApp[instance.app] || '尚未读到带日期的用量记录；没有记录不能表示当天没有消耗。';
  const open = btn('查看用量统计', 'sm', async () => {
    await closeDetail();
    if (S.detail) return;
    S.view = 'usage'; render(); globalThis.UsageDashboard?.selectApp(instance.app);
  }, '打开统计页并筛选当前 Agent');
  return el('div', { class: 'usage-trend-panel' },
    el('h3', { class: 'subsec' }, '用量统计'),
    toggle,
    sourceNote ? el('p', { class: 'qnote' }, sourceNote) : null,
    quota.local_trend_error ? el('p', { class: 'qnote warn', role: 'status' }, `本地记录读取失败：${quota.local_trend_error}`) : null,
    result || el('p', { class: 'qnote', role: 'status' }, `暂无法展示用量趋势：${reason}`),
    el('div', { class: 'ctlrow' }, open));
}

/* ---------------- 积分包编辑（改名 / 截止日期 / 备注，以及手工加一个包） ----------------
   厂商给的档名不一定认得（Qoder 官网把一类资源包统称「其他」），也不总给到期日。
   这两件事只有本人知道，所以每档右上角挂一个铅笔：弹窗照「编辑密钥」那样只列字段
   （名称 / 截止日期 / 备注；自己加的包再加总额与剩余），点保存才落盘。
   写 ~/.agent-cockpit/expiry.json，只在本机生效，厂商那份读数一个字节不动。 */
function expiryHas(s) {
  return !!s && s !== EXP_NONE && s !== '无限期' && s !== '—';
}
/* 弹窗状态：`kind` 有三种
     group  —— 改厂商给的**外层**档（只能改名 / 备注；外层到期日是逐笔算出来的，手填没意义）
     item   —— 改**内层**某一笔（改名 / 截止日期 / 备注，这才是她真需要的那层）
     custom —— 自己加的包（三项 + 总额 + 剩余，可删）
   `key` 是写回用的稳定键：g:<原档名> / i:<pid> / c:<id>。 */
let qpEditing = null;
function qpDateOnly(s) {
  const m = String(s || '').match(/\d{4}-\d{2}-\d{2}/);
  return m ? m[0] : '';
}
/* 外层档的编辑：只有名称与备注。到期日是逐笔算出来的汇总，改它等于改一个派生值——
   真要改日期，去「查看明细」里改那一笔（每一笔各自有日期，那才是有意义的那个）。 */
// 小浣熊的核对只读本地快照。保存用版本号防止打开窗口期间发生的采样被覆盖。
if (typeof SETTINGS_ITEM_ROWS !== 'undefined') {
  SETTINGS_ITEM_ROWS.push(['quota', '小浣熊积分同步', '商汤 签到 到账 消耗 定时读取 逐包 台账 人工对账']);
}

async function openRaccoonAudit(inst) {
  if ($('raccoon-audit')) return;
  const dialog = el('dialog', { id: 'raccoon-audit', class: 'dialog',
    aria: { label: '小浣熊积分对账' },
    style: 'width:min(790px,96vw);margin:auto;padding:0;color:var(--text);font-size:13px;line-height:1.6' });
  const msg = el('div', { role: 'status', style: 'flex:1;overflow-wrap:anywhere' }, '正在读取本地台账…');
  const body = el('div', { style: 'padding:16px 20px;overflow:auto;min-height:60px' });
  const close = btn('关闭', 'sm', () => dialog.close());
  const save = btn('确认并保存', 'primary sm', commit);
  save.disabled = true;
  const bar = 'display:flex;align-items:center;gap:12px;flex-wrap:wrap;padding:12px 20px;background:var(--bg-sunken)';
  dialog.append(el('div', { style: 'display:flex;flex-direction:column;max-height:88vh' },
    el('header', { style: bar }, el('strong', { style: 'font-size:16px' }, '积分对账'),
      el('span', { style: 'overflow-wrap:anywhere' }, inst.name)),
    body, el('footer', { style: bar }, msg, close, save)));
  document.body.append(dialog);
  dialog.onclose = () => dialog.remove();
  dialog.oncancel = e => { if (close.disabled) e.preventDefault(); };
  dialog.showModal();
  const request = extra => invoke('action', { payload: {
    action: 'raccoon_audit', app: 'raccoon', name: inst.name, ...extra,
  } });
  let data, busy = false;
  const fields = [], closed = [];
  const hint = text => el('div', { style: 'font-size:12px;color:var(--text-muted);overflow-wrap:anywhere' }, text);
  function input(type, title, value, width) {
    const n = el('input', { type, value: String(value), title, aria: { label: title },
      style: 'width:' + width + ';min-width:0;max-width:100%;padding:6px;color:var(--text);background:var(--bg);border:1px solid var(--line-strong);border-radius:6px' });
    if (type === 'number') { n.min = '0'; n.step = '1'; }
    n.oninput = validate;
    return n;
  }
  function validate() {
    let ok = true;
    const gaps = [];
    for (const [group, balance] of Object.entries(data.balances)) {
      let total = 0;
      for (const f of fields.filter(x => x.group === group)) {
        const n = f.left.valueAsNumber;
        const amount = f.p ? f.p.total : f.amount.valueAsNumber;
        if (!Number.isSafeInteger(n) || !Number.isSafeInteger(amount) || n < 0 || n > amount ||
            !f.end.value || (!f.p && (!amount || !f.name.value.trim() || !f.start.value))) ok = false;
        total += n || 0;
      }
      if (balance !== total) gaps.push(group + (balance > total ? ' 缺 ' : ' 多 ') + Math.abs(balance - total));
    }
    for (const {p, used} of closed) {
      if (!Number.isSafeInteger(used.valueAsNumber) || used.valueAsNumber < 0 || used.valueAsNumber > p.total) ok = false;
    }
    save.disabled = busy || !ok || !!gaps.length;
    msg.style.color = save.disabled ? 'var(--warn)' : 'var(--ok)';
    msg.textContent = !ok ? '请核对名称、日期、发放额和剩余' : gaps.length ? gaps.join(' · ') : '各档合计一致，请核对每包剩余';
  }
  function addRow(list, group, p) {
    const row = el('div', { style: 'display:flex;gap:10px;align-items:center;flex-wrap:wrap;padding:9px 0;border-bottom:1px solid var(--line)' });
    const f = { group, p, left: input('number', '剩余积分', p?.left ?? 0, '85px'),
      end: input('datetime-local', '到期时间', (p?.expires_on || '').slice(0,16).replace(' ', 'T'), '200px') };
    fields.push(f);
    if (p) {
      row.append(el('div', { style: 'flex:1 1 170px;overflow-wrap:anywhere' },
        p.label + ' · ' + p.total + ' 分', hint(p.origin + ' · ' + p.granted_on)));
    } else {
      f.name = input('text', '名称', '', '145px');
      f.start = input('datetime-local', '到账时间', data.at.slice(0,16).replace(' ', 'T'), '200px');
      f.amount = input('number', '发放额', '', '85px');
      row.append(el('label', {}, '名称 ', f.name), el('label', {}, '到账 ', f.start),
        el('label', {}, '发放 ', f.amount), btn('移除', 'sm', () => {
          fields.splice(fields.indexOf(f), 1); row.remove(); validate();
        }));
    }
    row.append(el('label', {}, '到期 ', f.end), el('label', {}, '剩余 ', f.left));
    list.append(row);
    if (!p) { validate(); f.name.focus(); }
  }
  async function commit() {
    if (busy || save.disabled) return;
    const edits = [];
    for (const f of fields) {
      const left = f.left.valueAsNumber, end = f.end.value.replace('T', ' ');
      if (f.p) {
        const sameDate = f.p.expires_on.slice(0,16) === end;
        if (!sameDate || left !== f.p.left)
          edits.push({ pid: f.p.pid, left, expires_on: sameDate ? f.p.expires_on : end });
      } else edits.push({ group: f.group, label: f.name.value, total: f.amount.valueAsNumber,
        granted_on: f.start.value, expires_on: end, left });
    }
    for (const {p, used} of closed) {
      if (used.valueAsNumber !== p.used) edits.push({ pid: p.pid, used: used.valueAsNumber });
    }
    busy = close.disabled = save.disabled = true;
    body.inert = true;
    msg.textContent = '保存中…';
    try {
      const r = await request({ rev: data.rev, snapshot: data.snapshot, edits });
      if (!r.ok) throw Error(r.msg || '保存失败');
      dialog.close();
      toast('已保存本地对账，后续按本次剩余继续扣减', true);
      await load();
    } catch (e) {
      body.inert = false;
      busy = close.disabled = save.disabled = false;
      msg.style.color = 'var(--warn)';
      msg.textContent = String(e.message || e);
    }
  }
  try {
    data = await request({});
    if (!data.ok) throw Error(data.msg || '请先刷新一次额度');
    if (!dialog.open) return;
    body.append(el('strong', {}, '余额快照 · ' + data.at + '（北京时间）'),
      hint('请对照小浣熊客户端同一时刻的数值。仅校正本地记录，不改官方积分。关闭可放弃未保存的更改。'),
      hint('按每日、月度、活动、充值顺序记账，同档先扣最早到期的包。缺少到账时可补录。'));
    if (data.checked) body.append(hint('上次人工核对的快照 · ' + data.checked));
    if (data.warnings.length) body.append(el('div', { style: 'color:var(--warn);margin:8px 0' }, data.warnings.join(' · ')));
    const history = el('details', { style: 'margin-top:12px;padding:10px;background:var(--bg-sunken);border-radius:8px' },
      el('summary', { style: 'cursor:pointer' }, '收支与校正记录 · 最近 100 次采样或核对'));
    for (const rec of data.history) {
      history.append(el('strong', {}, rec.at + ' · ' + rec.kind));
      if (!rec.entries.length) history.append(hint('已核对，无调整'));
      for (const x of rec.entries) history.append(hint(rec.kind === '人工核对'
        ? x.after.label + (x.after.expired ? ' · 已用 ' + x.before.used + ' → ' + x.after.used
          : ' · ' + (x.before?.left ?? '补录') + ' → ' + x.after.left)
        : x.group + ' · ' + (x.before ?? '期初') + ' → ' + x.after + '　到账 +' + x.income +
          '　消耗 ' + x.spent + '　作废 ' + x.void + (x.gap ? '　差额 ' + x.gap : '') +
          (x.unassigned ? '　未归属减少 ' + x.unassigned : '')));
    }
    if (!data.history.length) history.append(hint('近期没有变动'));
    body.append(history);
    if (data.closed?.length) {
      const expired = el('details', { style: 'padding:10px;background:var(--bg-sunken)' },
        el('summary', { style: 'cursor:pointer' }, '最近到期 · 核对已用与作废（' + data.closed.length + ' 笔）'),
        hint('作废额等于发放额减已用。调整过期包只修正历史，不改变当前余额。'));
      for (const p of data.closed) {
        const used = input('number', '过期前已用', p.used, '90px');
        closed.push({ p, used });
        expired.append(el('div', { style: 'margin:8px 0' },
          p.label + ' · ' + p.expires_on + ' 到期 · 共 ' + p.total + ' 分　已用 ', used));
      }
      body.append(expired);
    }
    for (const [group, balance] of Object.entries(data.balances)) {
      const list = el('div');
      const add = btn('补录到账', 'sm', () => addRow(list, group));
      body.append(el('div', { style: 'display:flex;align-items:center;justify-content:space-between;gap:8px;margin-top:16px' },
        el('strong', {}, group + ' · 官方余额 ' + balance), add), list);
      data.packs.filter(p => p.group === group).sort((a,b) => a.expires_on.localeCompare(b.expires_on))
        .forEach(p => addRow(list, group, p));
    }
    validate();
  } catch (e) {
    msg.textContent = String(e.message || e);
    msg.style.color = 'var(--warn)';
    body.append(hint('关闭后可从账号卡片刷新额度，再打开积分对账。'));
  }
}

function openPackModal(inst, g) {
  const custom = !!g.custom;
  // 外层档没有逐笔（厂商只给汇总数）时，它自己就是唯一那一笔，日期必须能填；
  // 有逐笔的档则不给填——那个日期是逐笔算出来的汇总，手填只会把"最近到期"顶掉。
  const hasItems = !custom && (g.items || []).length > 0;
  qpEditing = {
    inst,
    kind: custom ? 'custom' : 'group',
    key: g.gid || `g:${g.orig || g.name}`,
    customId: g.custom_id || '',
    orig: g.orig || g.name,
    dateable: !hasItems,
  };
  $('qp-title').textContent = custom ? '编辑自己加的积分包' : `编辑积分档 · ${g.orig || g.name}`;
  $('qp-name').value = g.name || '';
  $('qp-date').value = expiryHas(g.expires) ? String(g.expires).slice(0, 16) : '';
  $('qp-note').value = g.note || '';
  $('qp-total').value = custom && numv(g.total) != null ? String(g.total) : '';
  $('qp-left').value = custom && numv(g.left) != null ? String(g.left) : '';
  const dateOn = custom || !hasItems;
  // 隐藏时连标签一起收掉：只藏输入框会留下一个空着的「截止日期」格子，看着像坏了
  $('qp-date').hidden = !dateOn;
  $('qp-date-pick').hidden = !dateOn;
  $('qp-date-label').hidden = !dateOn;
  $('qp-date-row').hidden = !dateOn;
  for (const id of ['qp-total', 'qp-left', 'qp-total-label', 'qp-left-label']) {
    $(id).hidden = !custom;
  }
  $('qp-del').hidden = !custom;
  $('qp-hint').textContent = custom
    ? '总额与剩余按你填的算，留空则只显示名字。'
    : hasItems
      ? `这一档有 ${(g.items || []).length} 笔，各自的截止日期到「查看明细」里改。`
      : '这一档厂商只给了汇总数。';
  $('qpmodal').hidden = false;
  $('qp-name').focus();
}
/* 内层某一笔的编辑：名称 / 截止日期 / 备注三样全给（这一层才是她真正要改的东西）。
   `it.pid` 是这一笔的身份键——同一档里 30 多笔全叫「平台赠送」，只能靠它认人。 */
function openItemModal(inst, group, it) {
  qpEditing = {
    inst, kind: 'item',
    key: it.iid || (it.pid ? `i:${it.pid}` : `i:${group.orig || group.name}:${it.orig || it.label}`),
    customId: '',
    orig: it.orig || it.label,
    group: group.name,
  };
  $('qp-title').textContent = `编辑积分包 · ${it.label || ''}`;
  $('qp-name').value = it.label || '';
  // 推算出来的到期日（厂商没给）不回填进输入框：一回填，改个名字保存就把它固化成
  // 「自填」，日期从此不再跟到账时刻走。留空即保持推算值（后端三项全空就不写覆盖）。
  const estDate = !it.expires_manual && it.expires_est;
  $('qp-date').value = estDate ? '' : (expiryHas(it.expires_on) ? String(it.expires_on).slice(0, 16) : '');
  $('qp-note').value = it.detail || '';
  $('qp-total').value = '';
  $('qp-left').value = '';
  // 这一笔的数（剩多少 / 共多少）是厂商口径，不给手改；只有自己加的包才手填
  for (const id of ['qp-total', 'qp-left', 'qp-total-label', 'qp-left-label']) {
    $(id).hidden = true;
  }
  $('qp-date').hidden = false;
  $('qp-date-pick').hidden = false;
  $('qp-date-label').hidden = false;
  $('qp-date-row').hidden = false;
  $('qp-del').hidden = true;
  const vendor = expiryHas(it.expires_vendor) ? String(it.expires_vendor).slice(0, 16) : '';
  $('qp-hint').textContent = estDate
    ? `这个到期日是推算的（厂商没给日期，按公告「活动奖励自到账起 1 年」用到账时刻 +1 年），留空即保持推算。`
    : (vendor ? `厂商原给的到期日 ${vendor}，留空即回到它。` : '');
  $('qpmodal').hidden = false;
  $('qp-name').focus();
}
function closePackModal() {
  qpEditing = null;
  $('qpmodal').hidden = true;
}
/* 表单值 → 一条覆盖。三项都空 = 恢复成厂商原样（后端 upsert 会删掉这条）。 */
async function savePackModal() {
  const e = qpEditing;
  if (!e) return;
  const label = $('qp-name').value.trim();
  const date = $('qp-date').value.trim();
  const note = $('qp-note').value.trim();
  if (e.kind === 'custom') {
    if (!label) { toast('名称不能为空', false); $('qp-name').focus(); return; }
    const r = await invoke('action', {
      payload: {
        action: 'quota_pack_custom', app: e.inst.app, name: e.inst.name,
        id: e.customId, label, total: $('qp-total').value.trim(),
        left: $('qp-left').value.trim(), date, note,
      },
    }).catch((x) => ({ ok: false, msg: String(x) }));
    toast((r && (r.msg || r.err)) || '没存上', !!(r && r.ok));
    if (!r || !r.ok) return;
  } else {
    // 外层档与内层笔走同一条动作：`key` 已经说明改的是谁（g:<原档名> / i:<pid>）。
    // 外层档的 date 恒为空——它的到期日是逐笔汇总出来的，手填一个只会把汇总顶掉。
    const r = await invoke('action', {
      payload: {
        action: 'quota_pack_save', app: e.inst.app, name: e.inst.name,
        key: e.key, label, date: e.kind === 'item' || e.dateable ? date : '', note,
      },
    }).catch((x) => ({ ok: false, msg: String(x) }));
    toast((r && (r.msg || r.err)) || '没存上', !!(r && r.ok));
    if (!r || !r.ok) return;
  }
  closePackModal();
  await load();
  // 明细弹层开着的时候改了名：那一层是按"档名"找组的，不同步过去会当场找不到组、
  // 弹窗自己关掉——她只是改个名字，不该把正在看的明细也关掉
  if (S.qdetail) {
    if (e.kind === 'group' && (S.qdetail.group === e.orig || S.qdetail.group === e.key)) {
      S.qdetail.group = label || e.orig;
    }
    renderQuotaDetail();
  }
}
async function deletePackModal() {
  const e = qpEditing;
  if (!e || e.kind !== 'custom') return;
  if (!await askConfirm(`删除自己加的「${$('qp-name').value.trim() || '这个包'}」？\n厂商报的积分不受影响。`,
    { danger: true, okText: '删除', title: '删除积分包' })) return;
  const r = await invoke('action', {
    payload: { action: 'quota_pack_custom', app: e.inst.app, name: e.inst.name, id: e.customId, delete: true },
  }).catch((x) => ({ ok: false, msg: String(x) }));
  toast((r && (r.msg || r.err)) || '没删成', !!(r && r.ok));
  if (!r || !r.ok) return;
  closePackModal();
  await load();
  if (S.qdetail) renderQuotaDetail();
}
/// 「选日期」：借隐藏的原生 datetime-local 弹日历+时间（和密钥弹窗同一套做法）。
/// 回填的是 `YYYY-MM-DDTHH:MM` 里的那两段拼成 `YYYY-MM-DD HH:MM`——后端只认这种写法。
/// 选日期时原生控件默认给 00:00，而积分是"当天整天还能用"，所以时刻留空更准；
/// 她要在日历里挑具体时刻，就把那个时刻原样带上去。
function bindPackDatePicker() {
  const native = $('qp-native');
  const text = $('qp-date');
  const pick = $('qp-date-pick');
  if (!native || !text || !pick) return;
  pick.addEventListener('click', () => {
    const d = qpDateOnly(text.value);
    const t = String(text.value || '').match(/\d{1,2}:\d{2}/);
    if (d) native.value = t ? `${d}T${t[0].padStart(5, '0')}` : `${d}T00:00`;
    try { native.showPicker(); } catch { native.focus(); }
  });
  native.addEventListener('change', () => {
    if (!native.value) return;
    const [d, t] = native.value.split('T');
    // 只挑了日期（时刻是默认 00:00）→ 写成纯日期，和后端"到日即当天 23:59 作废"同一口径
    text.value = !t || t === '00:00' ? d : `${d} ${t}`;
  });
}

/* 账号设置里的「积分明细」整块：总览 + 每档一行 + 查看明细。版式照 WorkBuddy 官方。 */
function quotaPanel(i) {
  const q = i.quota || {};
  const groups = quotaRows(i);
  const wrap = el('div', { class: 'qpanel' });
  const plan = subscriptionLabel(i);
  wrap.appendChild(el('div', { class: 'qplan' }, el('span', {}, '订阅类型'), el('b', {}, plan || '未提供')));
  if (!groups.length) {
    // 一档都没有：明说读不到（带后端给的原因），不摆 0
    wrap.appendChild(el('div', { class: 'qempty', title: String(q.live_error || '').trim() }, quotaMiss(q)));
    wrap.appendChild(el('div', { class: 'qgadd' },
      btn('＋ 添加积分包', 'sm', () => openPackModal(i, { custom: true, custom_id: '', name: '', gid: 'c:' }),
        '这个产品读不到任何额度：可以自己登记一条（名称、总额、剩余与截止日期）')));
    wrap.appendChild(usageTrendPanel(i));
    return wrap;
  }
  const a = quotaAgg(groups);
  const up = a.up;
  // 同 quotaBox：剩余与总额必须同源（详见 quotaBox 那段注释）。
  // 2026-12-14 的「已用 40 / 540 积分」就是这里混源混出来的：left 取后端（只含积分）、
  // aTotal 取分组求和（把席位 ¥40 也算进去）。
  const bLeft = numv(q.left);
  const bTotal = numv(q.total);
  const useBackend = !up.mixed && bLeft != null && bTotal != null;
  const left = a.pctMode ? a.left : (useBackend ? bLeft : a.left);
  const aTotal = a.pctMode ? 100 : (useBackend ? bTotal : a.total);
  // 同 quotaBox：厂商没给「已用」时不算已用（总额与剩余不同源，相减是假账）
  const usedKnown = groups.length > 0 && groups.every((g) => g.used_known !== false);
  const used = usedKnown && left != null && aTotal != null
    ? (i.app === 'bohrium' ? a.same.reduce((n, g) => n + g.used, 0) : Math.max(0, aTotal - left)) : null;
  const pct = quotaPct(aTotal, left);
  const uPct = usedPct(aTotal, used);
  const notes = quotaCaveat(a, groups);
  // ① 顶部总览：大字总剩余（单位跟着这一档自己的 unit），右边按档列余额
  wrap.appendChild(el('div', { class: 'qsum' },
    el('div', { class: 'qbig' },
      el('span', { class: 'qcap' }, a.pctMode ? '最紧一档' : '总剩余'),
      el('b', {}, a.pctMode ? `${nfmt(left)}%` : nfmt(left)),
      el('span', { class: 'qunit' }, a.pctMode ? '' : up.main),
      // 同 quotaBox：其它单位的余额直接写出来，不加"另有"
      ...(up.mixed && !a.pctMode ? otherLeftNodes(a, 'qval', 'qunit') : [])),
    el('div', { class: 'qcats' },
      ...groups.map((g) => el('div', { class: 'qcat' },
        el('span', { class: 'qcname', title: g.scope ? `${g.name}：${g.scope}` : g.name },
          el('span', { class: 'qcnm' }, g.name), scopeTag(g)),
        el('b', {}, g.left == null ? '未给出'
          : (String(g.unit) === '%' ? `${nfmt(g.left)}%` : `${nfmt(g.left)} ${utxt(g.unit)}`))))),
    // 有档没给总额时不摆比例：`已用 0 / 0　剩 0%` 和一条 0% 的条子都是凭空的数
    // 百分比额度也不摆：分母就是 100%，"已用 0 / 100 %"没信息量
    // 厂商没给「已用」时也不摆：总额与剩余不同源，相减出来的是假账
    !a.pctMode && pct != null && used != null && usedKnown
      ? el('div', { class: 'qused' },
        `已用 ${nfmt(used)} / ${nfmt(aTotal)} ${up.main}　剩 ${pctTxt(pct)}`) : null,
    uPct != null ? el('div', { class: 'bar' }, el('i', { style: `width:${uPct}%` })) : null,
    notes ? el('div', { class: 'qnote' }, notes) : null));
  // 明细这一层是从哪读的、几点读的：不写这一句，用户看到的就是"21 个包蜷成一行、
  // 到期时间未给出"，而完全不知道是被哪一份粗读数盖掉的、该点哪个按钮补回来
  const dq = detailStamp(q);
  if (dq) wrap.appendChild(el('div', { class: q.detail_stale ? 'qnote warn' : 'qnote' }, dq));
  if (String(q.web_error || '').trim()) {
    wrap.appendChild(el('div', { class: 'qnote warn' },
      `官网那次读数没成：${q.web_error}。逐笔到期只有官网给，`
      + '点「打开官网登录窗口」重新登一次，登上的话驾驶舱会自己把明细补回来。'));
  }
  // ② 每一档一行，能点进逐笔明细
  for (const g of groups) {
    const gp = quotaPct(g.total, g.left);
    const progress = quotaGroupProgress(g);
    const gu = utxt(g.unit);
    // 百分比额度（Antigravity）：没有"笔"这个概念，但要显示每一档具体的重置时间
    const pctG = String(g.unit) === '%';
    // 到期话术：只有真给了日期才说"最近到期 / 下次刷新"，无限期和没给的说成"到期时间 …"
    const noEnd = !g.expires || g.expires === '—' || g.expires === EXP_NONE || g.expires === '无限期';
    const resetExp = pctG ? groupResetExp(g) : '';
    const resetDays = pctG ? groupResetDays(g) : null;
    const when = pctG
      ? (resetExp
        ? el('span', { class: 'qgwhen' }, `重置时间 ${dtxt(resetExp)}`,
          resetDays != null ? el('em', { class: 'exp' }, resetDaysText(resetDays)) : null)
        : el('span', { class: 'qgwhen' }, `重置时间 ${EXP_NONE}`))
      : (!noEnd
        ? el('span', { class: 'qgwhen' }, `${expiryLabel(g)} ${dtxt(g.expires)}`,
          g.days_left != null ? el('em', { class: expCls(g.days_left, q.stale) }, expText(g.days_left, gu, g.expires)) : null)
        : el('span', { class: 'qgwhen' }, `到期时间 ${g.expires || EXP_NONE}`));
    const foot = el('div', { class: 'qgfoot' },
      el('span', { class: 'qgcount' },
        `有效期内 ${g.live_count || 0} 笔`
        // 「已过期 0 笔」也写出来：不写的话卡片上只有"有效期内 N 笔"，
        // 看着像根本没在留档。这一句是"到期不会被平台删掉"的凭据。
        + (g.expired_count ? ` · 已过期 ${g.expired_count} 笔`
          : ' · 已过期 0 笔 · 到期后自动留档')
        + quotaPendingText(g)),
      (g.items || []).length
        ? btn('查看明细 ›', 'sm', () => openQuotaDetail(i, g),
          '这一档里的每一笔资源包，各自什么时候到期、用了多少')
        : el('span', { class: 'qgcount' },
          g.custom ? '自己加的包，没有逐笔明细' : '官方接口只给汇总数，没有逐笔'));
    wrap.appendChild(el('div', { class: 'qgroup' },
      el('div', { class: 'qghead' },
        el('b', { class: 'qgname' }, g.name, scopeTag(g),
          // 改过名 / 自己加的包要标出来：不标就分不清哪句是厂商口径、哪句是自己记的
          g.renamed ? el('em', { class: 'qtag', title: `厂商原名「${g.orig || ''}」，显示名是你改的` }, '改名') : null,
          g.custom ? el('em', { class: 'qtag', title: '这一档是你自己加的，厂商读数里没有它' }, '自建') : null),
        when,
        g.expires_manual ? el('em', { class: 'qmanual-tag', title: '这个截止日期是你自己填的，不是厂商接口给的' }, '自填') : null,
        // 编辑入口：照密钥列表那样一枚铅笔，别在行内再铺一排字
        pctG ? null : iconBtn('edit', () => openPackModal(i, g),
          '编辑：名称、截止日期与备注（自己加的包还能改总额与剩余）'),
        el('span', { class: 'qgstat' }, g.all_expired
          // 整档都过期的（ZCode 套餐结束、Qoder 那几档被平台收走）：
          // 摆「剩 0（没给总额）」会被读成"额度读错了"，直接说"已全部过期"
          ? `已全部过期${g.expired_count ? ` · ${g.expired_count} 笔` : ''}`
          : gp != null
            ? (pctG ? `剩余 ${pctTxt(gp)}`
              : !progress.bar ? `剩 ${nfmt(g.left)} / ${nfmt(g.total)} ${gu}`
              : `${progress.text}　剩余 ${pctTxt(gp)}`)
            : g.left != null ? `剩 ${nfmt(g.left)} ${gu}（没给总额）` : '没给出数值')),
      progress.bar,
      g.scope ? el('div', { class: 'qgscope' }, `这一档只用于：${g.scope}`) : null,
      // 档位说明只留给**真需要交代**的（厂商口径变了、有冲销这类）。
      // 逐笔明细的来源（摊分/按到期先后）在「查看明细」里说，不在卡片上铺三行。
      g.note ? el('div', { class: 'qgscope' }, g.note) : null,
      pctG ? null : foot));
  }
  // 「＋ 添加积分包」：厂商不报的那份额度自己登记一条（名字、总额、剩余、截止日）
  wrap.appendChild(el('div', { class: 'qgadd' },
    btn('＋ 添加积分包', 'sm', () => openPackModal(i, { custom: true, custom_id: '', name: '', gid: 'c:' }),
      '厂商不报的额度自己登记一条：名称、总额、剩余与截止日期，和厂商那几档一起显示、一起提醒')));
  wrap.appendChild(usageTrendPanel(i));
  return wrap;
}
/* 查看明细：照官方那层「平台奖励积分明细」——有效期内 / 已过期 两个页签 + 逐笔列表。
   数据是刚读进来的那份，界面只负责按到期时间分堆。 */
let qdetail = null;
function openQuotaDetail(inst, group) {
  qdetail = {
    app: inst.app, name: inst.name, group: group.name,
    // 整档都已过期的（ZCode 套餐结束、Qoder 被平台收走的档）默认落在「已过期」，
    // 否则点进去先看到一句"这一档已经没有在效期内的积分了"，还得再点一下
    tab: (group.live_count || 0) > 0 ? 'live' : 'dead',
    at: (inst.quota || {}).fetched_at,
  };
  S.qdetail = qdetail;
  pendingQuota = null;
  $('qm-save').hidden = true;
  $('qmodal').hidden = false;
  renderQuotaDetail();
}
function closeQuotaDetail() {
  qdetail = null; S.qdetail = null;
  pendingQuota = null;
  $('qmodal').hidden = true;
  $('qm-save').hidden = true;
}
function renderQuotaDetail() {
  if (!qdetail) return;
  const inst = (S.data.instances || []).find((x) => x.app === qdetail.app && x.name === qdetail.name);
  if (!inst) { closeQuotaDetail(); return; }
  const g = quotaGroups(inst).find((x) => x.name === qdetail.group);
  if (!g) { closeQuotaDetail(); return; }
  const gu = utxt(g.unit);
  const stale = (inst.quota || {}).stale;
  const photon = gu === '光子';
  const qwen = inst.app === 'qwenwork';
  $('qm-title').textContent = `${g.name}明细`;
  // 按到期时间升序：最早要作废的那一笔排最上面（没给日期 / 无限期的沉底）
  const byExp = (a, b) => expKey(a.expires_on).localeCompare(expKey(b.expires_on));
  // 有效期内：最近到期的在最上（先看会先作废的）。
  // 已过期：**最新过期的最上**（今天作废的排第一，往下翻越来越旧）——
  // 2026-11-17 用户明确要求：「最新的在最上面，往下翻是时间越来越旧的」。
  // 早先两栏都正序，过期那栏就把 7 月的老账顶在最前面，今天的沉在底部。
  const live = (g.items || []).filter((it) => !it.expired).sort(byExp);
  const dead = (g.items || []).filter((it) => it.expired).sort((a, b) => byExp(b, a));
  const tabs = $('qm-tabs');
  clear(tabs);
  for (const [k, label, n] of [['live', '有效期内', live.length], ['dead', '已过期', dead.length]]) {
    const b = el('button', { class: `qtab${qdetail.tab === k ? ' on' : ''}` }, `${label} ${n}`);
    b.addEventListener('click', () => { qdetail.tab = k; renderQuotaDetail(); });
    tabs.appendChild(b);
  }
  const shown = qdetail.tab === 'live' ? live : dead;
  // 合计只加给了数的笔：厂商「获得明细」那种表没有逐笔剩余列，缺的笔不能当 0 加进来。
  // spec 的笔（妙手「每期 200 Credits」那种规格）不是已到账，也不进合计。
  const summable = shown.filter((it) => !it.spec);
  const lefts = summable.map((it) => it.left).filter((v) => v != null);
  const totals = summable.map((it) => it.total).filter((v) => v != null);
  const useds = summable.map((it) => it.used).filter((v) => v != null);
  const sumOf = (a) => (a.length ? a.reduce((s, v) => s + v, 0) : null);
  const sumLeft = sumOf(lefts);
  const sumTotal = sumOf(totals);
  const sumUsed = sumOf(useds);
  const settlements = summable.map((it) => it.voided ?? (it.from_ledger || photon || qwen ? null : it.left)).filter((v) => v != null);
  const sumVoided = sumOf(settlements);
  const snapshots = summable.filter((it) => it.from_ledger && it.voided == null);
  const deadTab = qdetail.tab === 'dead';
  const sum = $('qm-sum');
  clear(sum);
  if (shown.length) {
    const exps = shown.map((it) => it.expires_on).filter((x) => x && x !== EXP_NONE && x !== '无限期').sort();
    // 「最近到期」照抄卡片那一行（g.expires，已经是"还有余额的笔里最早到期"那个口径）。
    // 早先是这里自己按到期时间取最早一笔，于是已经扣光、正等着作废的包被报成"最近到期"——
    // 卡片说 11-09、弹窗说 11-02，同一个数两个出处就是这么来的。
    // 光子历史累计发放额包含已过期的包，当前页只合计所列发放。
    const official = g.official_pool && !deadTab;
    const granted = official && !photon && g.total != null ? g.total : sumTotal;
    const remaining = official && g.left != null ? g.left : sumLeft;
    const partialLeft = lefts.length < summable.length;
    const partialUsed = useds.length < summable.length;
    const estimated = photon && !deadTab && summable.some((it) => it.used_est);
    const nearest = qdetail.tab === 'live'
      ? (g.expires && g.expires !== EXP_NONE && g.expires !== '—' && g.expires !== '无限期' ? g.expires : '')
      : exps[exps.length - 1];
    // 已过期那一堆：剩余已经没有意义（官方作废了），要说的是"用掉多少、剩多少作废"
    sum.append([
      `${shown.length} 笔`,
      granted != null ? `${qwen && totals.length < summable.length ? '已核实发放' : '共获得'} ${nfmt(granted)} ${gu}` : '',
      photon && partialUsed ? `用掉 — ${gu}`
        : estimated ? `估计用掉 ${nfmt(sumUsed)} ${gu}`
        : official && !photon && g.used != null ? `用掉 ${nfmt(g.used)} ${gu}`
          : sumUsed != null ? `${partialUsed || (deadTab && snapshots.length) ? '已记录用量' : '用掉'} ${nfmt(sumUsed)} ${gu}` : '',
      sumVoided != null && deadTab ? `${settlements.length < summable.length ? '已知作废' : '过期作废'} ${nfmt(sumVoided)} ${gu}` : '',
      deadTab && snapshots.length ? `${snapshots.length} 笔仅有过期前记录` : '',
      official && !photon && g.left != null ? `官方余额 ${nfmt(g.left)} ${gu}${partialLeft ? `（${summable.length - lefts.length} 笔剩余待核）` : ''}`
        : estimated && official && g.left != null ? `官方余额 ${nfmt(g.left)} ${gu}`
        : remaining != null && !deadTab ? `${partialLeft && !(official && g.left != null) ? '已知剩余' : '合计剩'} ${nfmt(remaining)} ${gu}` : '',
      // 逐笔全都没有剩余时说什么，要分两种：
      //   · 这一档**有**官方余额（AStudio 这种，厂商只给发放额、剩余要摊派，
      //     摊派对不上账时逐笔一律不给）→ 说清"逐笔不给、看上面那个官方数"，
      //     别写成"没有一笔给出剩余"——卡片上明明写着「剩 849」，两句话打架。
      //   · 这一档也没有官方余额 → 才是真的没数。
      sumLeft == null && !deadTab && !(official && g.left != null)
        ? (g.left != null
          ? `逐笔剩余未给出（厂商只给发放额，这一档按官方余额 ${nfmt(g.left)} ${gu} 显示）`
          : '这一堆没有一笔给出剩余')
        : '',
      // 上一句已经把"官方只给获得数"说清楚了，这里不再重复数一遍笔数
      sumLeft == null && g.left == null && lefts.length < shown.length && !deadTab
        ? `其中 ${shown.length - lefts.length} 笔官方只给了获得数` : '',
      nearest ? `${qdetail.tab === 'live' ? '最近到期' : '最后到期'} ${dtxt(nearest)}` : '',
      // 逐笔剩余是**按官方余额摊派**出来的（厂商的消耗流水不带积分包 ID，
      // 反代那条通道的消耗连流水都不写，只能拿官方余额倒推）——
      // 来源写在这里说清，逐笔行保持干净，不在每个数字后面挂字。
      (shown.some((it) => it.used_derived) && !deadTab)
        ? '逐笔剩余按官方余额摊派' : '',
      // 逐笔剩余是"按到期先后摊分整档余额"得来的：这一句必须在明面上，
      // 不能只藏在悬停里——否则「剩 0」会被读成"这一笔真的花光了"
      (g.unit !== '光子' && shown.some((it) => it.left_alloc) && !deadTab)
        ? '逐笔剩余按到期先后摊分（厂商只给整档剩余）' : '',
    ].filter(Boolean).join(' · '));
  } else {
    sum.textContent = qdetail.tab === 'live'
      ? (g.official_pool && g.left > 0 ? `官方余额 ${nfmt(g.left)} ${gu}，未读到有效期内的逐笔明细` : '这一档已经没有在效期内的积分了')
      // 空态要把"以后会留"说清楚：Qoder 的包过期即从官网消失，用户看到
      // "还没有过期的笔"会以为驾驶舱也不留，其实台账从装上起每笔都记着。
      : '还没有过期的笔。台账已经在记这一档的每一笔，到期后不会随厂商删除而消失';
  }
  // scope 完整句子在明细层直接写出来：这一档到底只能花在什么上，别让人猜
  if (!photon && g.scope) sum.appendChild(el('span', { class: 'qscope' }, `这一档只用于：${g.scope}`));
  // 档位级的长说明（摊分口径 / 退还冲销这类）只在弹窗里说，卡片上那句短的已够。
  if (!photon && g.detail) sum.appendChild(el('span', { class: 'qscope' }, g.detail));
  // 这份逐笔是从哪一层读来的、几点读的：只有官网逐包才给得出每一笔自己的到期日，
  // 本机那条接口给的是「主额度 + 附加包」两个汇总数——点开明细先看这一句就知道差在哪
  const dsrc = detailStamp(inst.quota || {});
  if (dsrc) sum.appendChild(el('span', { class: 'qscope' }, dsrc));
  const list = $('qm-list');
  clear(list);
  for (const it of shown) {
    // 缺数分三种说法：只给获得数（left 为 null）、只给剩余（total 为 null）、两个都没给。
    // 把 left 当 0 会写成「剩 0」，拿 total-left 反推会把刚到账的一笔说成已用完——都是假话
    const t = it.total, l = it.left, u = it.used;
    const iu = utxt(it.unit || g.unit);
    // 逐笔的进度槽：只要知道**发放额**就画一条槽，用量有就按比例填、没有就是空槽。
    // 不能因为 used 为 null 就整条不画——厂商不给逐笔用量（AStudio 的「获得明细」
    // 只有发放额一列）时，空槽配右边那句「获得 100 积分」本来就是自洽的；
    // 整条消失才让人以为功能坏了（2026-11-26）。
    // 进度槽按用量填；摊分笔的 used 就是"已摊掉的量"，满槽/空槽与数字自洽。
    const p = usedPct(t, qwen ? u : (u ?? 0));
    // 到账时刻：厂商给到秒就显示到秒，只给日期就只显示日期。
    // 统一放**右上角**（固定位置，扫一眼就能沿着同一列往下比先后），
    // 不跟名字挤在一行——名字长短不一，标签位置会左右乱跳。
    const gtag = String(it.granted_on || '').trim().replace('T', ' ');
    const gdate = gtag ? gtag.slice(0, 19) : '';
    // 到账时间分三种来源，说法不能混：厂商给的才是「到账」；规则推算的标「约」；
    // 台账首次见到的时刻只是「首次记录」——把早已有的包写成刚到账就是撒谎。
    const gsrc = it.granted_src || '';
    const gtxt = gsrc === 'first_seen' ? `${gdate} 首次记录`
      : gsrc === 'effective' ? `${gdate} 生效`
      : gsrc === 'snapshot' ? `${gdate} 记录`
      : (gsrc === 'estimate' || (!gsrc && it.granted_est)) ? `约 ${gdate} 到账`
      : `${gdate} 到账`;
    const gtitle = gsrc === 'first_seen'
      ? `${gdate} 首次记录（厂商没给发放时间，这是驾驶舱第一次读到它的时刻，不是到账时刻）`
      : (gsrc === 'estimate' || (!gsrc && it.granted_est))
        ? `约 ${gdate} 到账（厂商没给发放时间，按有效期规则推算，不是厂商给的时刻）`
        : gtxt;
    list.appendChild(el('div', { class: 'qitem' },
      el('div', { class: 'qitop' },
        el('b', {}, it.label || g.name),
        // 改过名的笔标出来：这一笔厂商原名叫什么，悬停就能看到
        it.renamed ? el('em', { class: 'qtag', title: `厂商原名「${it.orig || ''}」，显示名是你改的` }, '改名') : null,
        it.detail && (!photon || (deadTab && it.detail.includes('推算'))) ? el('span', { class: 'qtag' }, it.detail) : null,
        it.from_ledger ? el('em', {
          class: 'qtag',
          title: `厂商接口已经不再返回这一笔（Qoder 过期即消失、ZCode 套餐结束连桶都不给）。`
            + `这条是台账留下的${it.last_seen ? `，最后一次见到 ${it.last_seen}` : ''}。`
            + `「已用」是**最后一次读到**的数——包过期后厂商不再给，`
            + `最终用量以厂商结算为准。`,
        }, '台账') : null,
        it.pool && it.pool !== it.label ? el('span', { class: 'qtag', title: it.pool }, it.pool.replace(/^资源包\s*/, '')) : null,
        // 右上角那一列：到账时刻 + 铅笔。`margin-left:auto` 把它们一起推到右侧，
        // 每一条都对齐同一列，纵向扫下来就是时间顺序
        el('span', { class: 'qgrant' },
          el('span', { class: 'qtag qtag-grant', title: gdate ? gtitle : '' }, gdate ? gtxt : '到账时间未给出')),
        // 这一笔自己的铅笔：内层每一笔的名字与截止日期都在这儿改
        iconBtn('edit', () => openItemModal(inst, g, it),
          '编辑这一笔：名称、截止日期与备注')),
      el('div', { class: 'qimid' },
        expiryLine(it),
        it.days_left != null ? el('span', { class: expCls(it.days_left, stale) },
          it.expired ? '已过期' : expText(it.days_left, iu, it.expires_on)) : null,
        it.expires_manual ? el('em', {
          class: 'qmanual-tag',
          title: it.expires_vendor ? `你自己改的（厂商原给 ${it.expires_vendor}）` : '这个截止日期是你自己填的',
        }, '自填') : (it.expires_est ? el('em', {
          class: 'qmanual-tag',
          // 小浣熊的活动奖励：流水只给到账时刻、不给 expire_at，公告写「自到账起 1 年」。
          // 这个日期是**按官方公告算出来的**，不是猜的——所以写「公告」不写「推算」
          // （2026-12-26 老师指出「推算」这个词把真实数据说成了估算）。
          title: '厂商流水不提供这一笔的到期日；按官方公告「活动奖励自到账起 1 年内有效」由到账时刻 +1 年算出',
        }, '公告') : null),
        el('span', { class: 'qistat', title: photon ? it.detail : null },
          qwen && t != null && u == null ? `共 ${nfmt(t)} ${iu} · 用量待核`
          : qwen && p != null ? `已用 ${nfmt(u)} / ${nfmt(t)} ${iu} · ${nfmt(p)}%`
          : qwen && t == null && l != null ? (it.expired ? '发放额待核' : `剩 ${nfmt(l)} ${iu} · 发放额待核`)
          : l == null && t == null ? '官方没给出数值'
          // 规格（妙手「每期 200 Credits」）：不是已到账，别写成「获得 200」
          : it.spec ? `规格 ${nfmt(t)} ${iu} / 期`
            : l == null && !photon ? `获得 ${nfmt(t)} ${iu}`
              : t == null ? `剩 ${nfmt(l)} ${iu}（没给总额）`
                // 厂商的逐笔消耗流水齐全时，这里的已用是逐笔扣出来的实数。
                // 反代那条通道只扣余额、不写消耗明细（2026-12-07 实测：25 次付费请求
                // 扣了 33 分，DEBIT 一条没加），这时逐笔是**按官方余额摊派**出来的。
                // 逐笔行不再挂任何后缀（数字本身就是摊派结果，加个「估」字反而
                // 让人以为不可信）；来源统一写在明细顶部的汇总行里。
                // 与其它档位同一个说法：能算出用量的就写「已用 X / Y」。
                // 摊分笔的 X 是"按到期先后摊掉的量"，来源写在明细顶部那行说明里，
                // 不在每一行重复（否则 16 行全挂着"摊分"两个字，反而看不清）。
                : u != null || photon ? `已用 ${nfmt(u)} / ${nfmt(t)} ${iu}` : `剩 ${nfmt(l)} / ${nfmt(t)} ${iu}`,
          ),
        // 过期包里"没用完的那部分"被官方作废了：写出来，别让进度条满格冒充用完
        it.voided ? el('span', { class: 'qistat faint' }, `过期作废 ${nfmt(it.voided)} ${iu}`) : null),
      p != null ? el('div', {
        class: 'cbar',
        role: u == null ? 'img' : 'progressbar',
        aria: u == null ? { label: `共 ${nfmt(t)} ${iu}，用量待核` }
          : { label: `已用 ${nfmt(u)} / ${nfmt(t)} ${iu}`, valuemin: 0, valuemax: t, valuenow: u },
        // used 为 null = 厂商没给这一笔用了多少，空槽只表示"没有已用数据"，
        // 不是"一分没用"——title 里必须这么说，否则悬停看到的「已用 0」是假话
        title: u == null
          ? (it.left_alloc
            // 摊分笔：厂商不给逐包扣减，这里的用量/剩余是按到期日先后摊出来的——
            // 悬停说清来源，避免被当成厂商口径
            ? `共 ${nfmt(t)} ${iu}（厂商只给整档剩余，这一笔的用量与剩余按到期先后摊分${l != null ? `：剩 ${nfmt(l)}` : ''}）`
            : `共 ${nfmt(t)} ${iu}（这一笔的用量官方没给）${l != null ? `，剩 ${nfmt(l)}` : ''}`)
          : `${photon && it.used_est ? '按流水推算，' : ''}已用 ${nfmt(u)} / 共 ${nfmt(t)} ${iu}${l != null && !(qwen && it.expired) ? `（剩 ${nfmt(l)}）` : ''}${it.voided ? `，过期作废 ${nfmt(it.voided)}` : ''}`,
      }, el('b', { style: `width:${p}%` })) : null));
  }
  if (!shown.length) list.appendChild(el('p', { class: 'qempty' }, '这一堆没有笔。'));
}

function identLine(i) {
  if (i.identity_only) {
    return el('div', { class: 'ident init', title: i.identity_note || '' },
      i.identity_match ? '与本机缓存身份一致 · 未验证在线会话' : '仅身份登记 · 请在客户端内确认当前账号');
  }
  if (i.app === 'zcode') {
    const auth = i.zcode_auth || {};
    const state = auth.auth_status === 'locked' ? '保管箱未解锁' : auth.has_auth ? '登录已保存' : '需要登录';
    return el('div', { class: `ident ${auth.has_auth ? 'logged' : 'none'}` },
      `${zcodeProvider(auth.provider)} · ${auth.account || i.name} · ${state}`);
  }
  if (i.app === 'antigravity') {
    const auth = i.antigravity_auth || {};
    const state = auth.auth_status === 'locked' ? '保管箱未解锁' : auth.ready ? '登录已保存' : '需要登录';
    return el('div', { class: `ident ${auth.ready ? 'logged' : 'none'}` },
      `${auth.account || i.name} · ${state}`);
  }
  if (i.app === 'codex-desktop' && i.chatgpt_auth) {
    const auth = i.chatgpt_auth;
    const label = auth.has_auth
      ? auth.mode === 'apikey'
        // 协议一眼可见：这张卡到底是以 Codex 原生 Responses 还是 Chat 兼容口在跑
        ? `API Key 登录${auth.base_url ? ' · ' + auth.base_url : ''}${auth.wire_api === 'chat' ? ' · Chat 协议' : ' · Responses 协议'}`
        : `ChatGPT 登录${auth.account ? ' · ' + auth.account : ''}`
      : '尚未保存这个账号的登录凭据';
    return el('div', { class: `ident ${auth.has_auth ? 'logged' : 'none'}` }, label);
  }
  const id = i.identity || { state: 'none', label: '' };
  // elsewhere：登录态不在档案目录里的产品（WorkBuddy 存在系统凭据位置）。
  // 这种卡没有"没登录"这回事，颜色跟 init 一样走中性，话术后端已经写清楚了。
  return el('div', { class: `ident ${id.state === 'elsewhere' ? 'init' : id.state}` }, profileStatus(i));
}
// 「现在用的是哪个号」这一枚标记：能多开/靠 junction 换目录的产品看磁盘（⇄当前账号），
// 几个账号共用一份档案的产品看客户端登录态（⇄本机登录中）——磁盘记录不会随登录变化。
// 只有这个产品压根没有本机直读通道、登录态读不到时，才退回按档案认领关系标，并说明我们不知道登的是谁。
function accountMark(i, app, shared) {
  if (i.identity_only) return i.identity_match ? el('span', { class: 'swapmark' }, '缓存身份一致') : null;
  if (!shared) return i.swapped ? el('span', { class: 'swapmark' }, '⇄ 当前账号') : null;
  if (i.logged_in) return el('span', { class: 'swapmark' }, '⇄ 本机登录中');
  const mv = (app && app.machine && app.machine.value) || {};
  if (app && app.local_quota && !mv.unsupported) return null;
  return i.swapped
    ? el('span', {
      class: 'swapmark',
      title: '这个程序没有本机直读通道，读不到现在登的是谁，只能按档案认领关系标出来',
    }, '⇄ 当前账号') : null;
}
/* 订阅类型：优先厂商给的可读套餐名 plan_name；原始 plan 只认明确的档位值
   （Free / 无套餐 / PLAN_TIER_* / Antigravity 的 tier）；credits、产品名、账号类型
   这类原始值不当套餐名。ChatGPT 的套餐在 chatgpt_quota.plan / chatgpt_auth.plan。 */
function subscriptionLabel(i) {
  if (!i) return '';
  if (i.app === 'codex-desktop') {
    const mode = (i.chatgpt_quota && i.chatgpt_quota.mode) || (i.chatgpt_auth && i.chatgpt_auth.mode);
    if (mode === 'apikey') return 'API Key';
    const raw = (i.chatgpt_quota && i.chatgpt_quota.plan) || (i.chatgpt_auth && i.chatgpt_auth.plan) || '';
    return typeof chatgptPlanName === 'function' ? chatgptPlanName(raw) : String(raw || '');
  }
  const q = i.quota || {};
  const name = String(q.plan_name || '').trim();
  if (name) return name;
  const raw = String(q.plan || '').trim();
  if (!raw) return '';
  if (raw === '无套餐') return raw;
  if (/^(free|plus|pro|team|business|enterprise|edu|go|trial)$/i.test(raw)) {
    return raw[0].toUpperCase() + raw.slice(1).toLowerCase();
  }
  const tier = /^PLAN_TIER_(.+)$/i.exec(raw);
  if (tier) {
    const key = tier[1].toUpperCase();
    return key === 'FREE' ? '体验版' : key.replace(/_/g, ' ').toLowerCase().replace(/\b\w/g, (c) => c.toUpperCase());
  }
  if (i.app === 'antigravity') return raw;
  return '';
}
function isPaidPlanLabel(label) {
  if (!label || /免费|Free|Trial|试用|体验/i.test(label)) return false;
  return /^(plus|pro|team|business|enterprise|edu|go)\b/i.test(label) || /专业版|付费|团队版|旗舰版|企业版/.test(label);
}
function planMark(i) {
  const label = subscriptionLabel(i);
  const paid = isPaidPlanLabel(label);
  return el('span', {
    class: `planmark${label ? '' : ' unknown'}${paid ? ' paid' : ''}`,
    title: label ? `订阅类型：${label}` : '订阅类型：厂商未提供套餐信息',
  }, label || '未提供');
}
// 卡片上的数属于谁 ≠ 本机现在登的是谁。以前不一致时后端直接把新读数挡回去，
// 界面就永远停在旧号身上，看起来像"刷新坏了"。现在把这件事写在卡片上并给出动作。
function mismatchLine(i, app) {
  if (i.app === 'zcode' || i.app === 'antigravity') return null;
  const q = i.quota || {};
  if (!q.bound_mismatch) return null;
  const mv = (app && app.machine && app.machine.value) || {};
  if (i.released) {
    return el('div', { class: 'ident' },
      `历史号 · 现登「${mv.account || '另一个号'}」`,
      qhelp(`这张卡留着看它当时的额度${i.released_to ? `；档案已让位给「${i.released_to}」` : ''}。`));
  }
  const n = el('div', { class: 'ident mismatch' },
    `本机登的是「${mv.account || '另一个号'}」，卡上是「${q.local_account || '?'}」`,
    qhelp(`这个号的读数是${q.fetched_at ? `${stampTime(q.fetched_at)} 取的` : '早先取的'}，`
      + '和本机现在登的不是同一个号；点「改绑到当前登录」可以对齐。'));
  n.append(btn('改绑到当前登录', 'sm', async () => {
    const r = await invoke('action', { payload: { action: 'rebind_instance', app: i.app, name: i.name } })
      .catch((e) => ({ ok: false, msg: String(e) }));
    toast(r.msg || (r.ok ? '已改绑' : '改绑失败'), !!r.ok);
    if (r.ok) load();
  }, '把这张卡的名字与绑定的 userId 换成机器上现在登录的那个号，并按当前读数重写额度'));
  n.append(btn(app && app.shared_profile ? '启动客户端' : '切换到此账号', 'sm',
    () => swapSetAndLaunch(i.app, i.name),
    app && app.shared_profile
      ? '打开这个程序，在里面退出登录再登这张卡的号。'
      : '先把默认档案换回这个账号，再打开程序——换过来之后读到的就是它的真数'));
  return n;
}

/* 卡片顺序：每个产品一份，存在本机（localStorage）。
   后端给的 instances 顺序是"扫描出来的顺序"，不该被界面的手工排序污染；
   这份表只记名字，认不出来的名字自动忽略（账号删了不会留坑）。 */
function cardOrder(app) {
  try {
    const m = JSON.parse(localStorage.getItem('cockpit-card-order') || '{}');
    return Array.isArray(m[app]) ? m[app] : [];
  } catch (_) { return []; }
}
function saveCardOrder(app, names) {
  try {
    const m = JSON.parse(localStorage.getItem('cockpit-card-order') || '{}');
    m[app] = names;
    localStorage.setItem('cockpit-card-order', JSON.stringify(m));
  } catch (_) {}
}

/* 套餐左侧目录的顺序（2026-12-16 老师：「除了第一个全部套餐概览，把他们都改成可拖动改变顺序的」）。
   存在 localStorage：这是**偏好**不是数据——丢了只是顺序回默认，不影响任何额度数字的正确性，
   也不会像「临期提醒已弹过」那种标记那样丢了就重复弹（那是硬规则 27 的场景）。
   和账号页 cardOrder 同一套做法，保持一致。 */
const PLAN_ORDER_KEY = 'cockpit-plan-order';
function savedPlanOrder() {
  try {
    const a = JSON.parse(localStorage.getItem(PLAN_ORDER_KEY) || '[]');
    return Array.isArray(a) ? a.filter(x => typeof x === 'string') : [];
  } catch (_) { return []; }
}
function savePlanOrder(ids) {
  try { localStorage.setItem(PLAN_ORDER_KEY, JSON.stringify(ids)); } catch (_) {}
}
/* 按存下来的顺序排：存过的在前（保持那个相对顺序），没存过的新套餐按原顺序接在后面。 */
function planOrder(ids) {
  const saved = savedPlanOrder();
  const known = saved.filter(id => ids.includes(id));
  const fresh = ids.filter(id => !known.includes(id));
  return [...known, ...fresh];
}
let planDragId = null;

function renderCards(d) {
  const app = d.apps.find((a) => a.id === S.cur);
  const wrap = $('cards');
  clear(wrap);
  if (!app) return;
  // 启动工具没有账号卡，但页面上要摆它能读到的信息，不能留一片空白
  if (isLaunchTool(app)) {
    wrap.appendChild(launchToolPanel(app, d));
    return;
  }
  // 启动体检：换号记录和磁盘对不上、默认档案入口成断链这类，程序自己修了什么必须当场说出来。
  // 不按当前选中的产品过滤——修的是别的程序的话，更应该让你看见。
  for (const msg of (d.selfcheck || [])) {
    wrap.appendChild(el('div', { class: 'hintline' }, '启动体检 · ' + msg));
  }
  if (app?.id === 'claude-desktop') {
    wrap.appendChild(claudeDesktopPanel(app));
    return;
  }
  const list = d.instances.filter((i) => i.app === S.cur);
  if (!list.length) {
    wrap.appendChild(el('div', { class: 'empty' },
      '暂无已登记的账号。'));
    return;
  }
  // 按存下来的手工顺序排；不在表里的（新加的账号）排最后，保持后端给的先后
  const order = cardOrder(S.cur);
  if (order.length) {
    const pos = new Map(order.map((n, k) => [n, k]));
    const at = (n) => (pos.has(n) ? pos.get(n) : 1e9);
    list.sort((a, b) => at(a.name) - at(b.name));
  }
  // 隐藏的号默认不摆（她 2026-12-01）：底部一条「已隐藏 N 个账号」，点「显示」才按灰色卡
  // 出来，每张带「恢复」。和签到页一个路子——藏起来就是不想看见，但要能找得回来。
  const shown = list.filter((i) => i.hidden !== true);
  const hiddenList = list.filter((i) => i.hidden === true);
  const dragNames = shown.map((i) => i.name);
  for (const i of shown) {
    const node = card(i, app);
    startCardDrag(node, i, dragNames);
    wrap.appendChild(node);
  }
  if (hiddenList.length) {
    const showMap = S.cardShowHidden || (S.cardShowHidden = {});
    const show = !!showMap[S.cur];
    wrap.appendChild(el('div', { class: 'cihid' },
      el('span', {}, `已隐藏 ${hiddenList.length} 个账号`,
        ihelp('账号卡隐藏是总开关：藏起来的号，账号库页不摆它的卡片，它的签到行与临期提醒也一并隐藏。'
          + '反过来不成立——在签到页或临期提醒里单独藏，账号卡不受影响。档案目录、登录包和换号记录一概没动。'
          + '点右边「显示」把它们按灰色卡摆出来，每张卡上就是「恢复」。')),
      el('span', { class: 'sp' }),
      btn(show ? '收起' : '显示', 'sm ci-ext', () => {
        showMap[S.cur] = !show;
        renderCards(S.data);
      }, show ? '把灰色卡收起来' : '把隐藏的账号按灰色卡摆出来，好逐个恢复')));
    if (show) {
      for (const i of hiddenList) {
        const node = card(i, app);
        node.classList.add('card-hidden');
        wrap.appendChild(node);
      }
    }
  }
}

function claudeDesktopPanel(app) {
  const path = String(app.native_data_dir || '');
  const open = btn('打开目录', 'sm', () => run('claude_desktop_open_data', { app: app.id }));
  open.disabled = !path;
  return el('section', { class: 'panel', data: { product: 'claude-desktop' } },
    el('div', { class: 'panelhead' }, el('h2', {}, '客户端资料')),
    el('div', { class: 'cpt-location' },
      el('h3', {}, '资料位置'),
      path ? el('code', { class: 'cpt-path' }, path) : el('span', {}, '未找到资料位置'),
      el('div', { class: 'cpt-actions' }, open)));
}

/* 卡片拖拽排序：按住卡片空白处拖动（按在按钮/输入框/额度块上不算），
   鼠标在目标卡左半区就插到它前面、右半区插到它后面，松手落盘。
   和侧导菜单那套一样：拖的时候挂一个跟手的幽灵标签，目标位画一条竖线。
   拖拽期间 render() 不重建卡片（否则卡片当场消失），落盘后自己重建一次。 */
let cardDrag = null;        // 拖拽中 = 被拖的账号名
let cardDragEndAt = 0;      // 刚松手的那一下别再被当成点击打开账号设置

function startCardDrag(node, inst, names) {
  node.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    if (e.target.closest('button, input, select, textarea, a, .jump')) return;
    // 按下就占住：4 秒轮询正好撞上按下到第一次移动之间时，会整块重建卡片，
    // 之后 dragging 就加在一个已经脱离文档的旧节点上——看着像"没在拖"
    cardDrag = inst.name;
    const sx = e.clientX, sy = e.clientY;
    let live = false;
    let target = null;
    let ghost = null;
    const clearMarks = () => {
      $('cards')?.querySelectorAll('.card').forEach((c) =>
        c.classList.remove('drop-before', 'drop-after'));
    };
    const move = (ev) => {
      if (!live) {
        if (Math.hypot(ev.clientX - sx, ev.clientY - sy) < 6) return;   // 还在点，不是在拖
        live = true;
        node.classList.add('dragging');
        document.body.classList.add('card-dragging');
        ghost = el('div', { class: 'se-ghost' }, el('span', {}, inst.name));
        document.body.appendChild(ghost);
      }
      ev.preventDefault();
      ghost.style.left = `${ev.clientX + 16}px`;
      ghost.style.top = `${ev.clientY - 34}px`;
      clearMarks();
      target = null;
      const under = document.elementFromPoint(ev.clientX, ev.clientY);
      const over = under && under.closest && under.closest('.card');
      if (!over || over === node) return;
      const r = over.getBoundingClientRect();
      const after = ev.clientX > r.left + r.width / 2;
      over.classList.add(after ? 'drop-after' : 'drop-before');
      target = { name: over.dataset.name, after };
    };
    const up = () => {
      document.removeEventListener('pointermove', move, true);
      document.removeEventListener('pointerup', up, true);
      document.removeEventListener('pointercancel', up, true);
      clearMarks();
      if (ghost) ghost.remove();
      node.classList.remove('dragging');
      document.body.classList.remove('card-dragging');
      cardDrag = null;
      if (!live) return;                 // 没动过：交给原来的 click 打开账号设置
      cardDragEndAt = Date.now();
      if (!target) { renderCards(S.data); return; }
      const next = names.filter((n) => n !== inst.name);
      let to = next.indexOf(target.name);
      if (to < 0) to = next.length;
      if (target.after) to += 1;
      next.splice(to, 0, inst.name);
      saveCardOrder(inst.app, next);
      renderCards(S.data);
    };
    document.addEventListener('pointermove', move, true);
    document.addEventListener('pointerup', up, true);
    document.addEventListener('pointercancel', up, true);
  });
}

// 数据来源标签：这个账号打开时会不会带着你原来的对话与记忆
const ORIGIN_LABEL = {
  adopt: '沿用本机原有档案',
  copy: '继承已有账号',
  fresh: '全新（无历史）',
};
function originText(i) {
  if (i.app === 'codex-desktop' && i.chatgpt_auth) {
    const auth = i.chatgpt_auth, history = auth.history_snapshot;
    if (auth.native) return '沿用本机原有档案';
    if (history?.threads > 0) return `已保留 ${history.threads} 条对话索引${history.projects ? '、' + history.projects + ' 个项目' : ''}${history.missing_archived_rollouts ? ' · ' + history.missing_archived_rollouts + ' 条归档的原文件已缺失' : ''}`;
    if (history?.preserved_existing) return '保留这个账号已有历史';
    if (auth.history_mode === 'copy') return '已复制已有对话和项目快照';
    return '独立账号，空白历史';
  }
  if (!i.origin) return '';
  const t = ORIGIN_LABEL[i.origin] || i.origin;
  const from = i.seeded_from
    ? i.seeded_from.replace(/[\\/]+$/, '').split(/[\\/]/).slice(-2)[0]
    : '';
  return i.origin === 'copy' && from ? `${t} · 来自 ${from}` : t;
}

function kindLabel(kind) {
  // Codex 是 CLI 起家，但按客户端管（每个账号一个 CODEX_HOME，可多开可切换）；
  // ChatGPT 桌面版是 Chromium PWA 壳。卡片上都不写"命令行"
  if (kind === 'cli') return '命令行';
  if (kind === 'pwa') return '桌面客户端';
  return kind === 'plain' ? '桌面端（不可隔离）' : '桌面端';
}

function card(i, app) {
  const canIso = !!(app && app.isolatable);
  const savedSwitch = !!(app?.auth_switch && i.auth_pack && !i.logged_in && !i.pack_foreign);
  const manualSwitch = app && capabilityLabels(app).includes('客户端内换号');
  // 共用一份档案的产品：所有账号的数据都在默认位置那一份里，切换账号是客户端里的
  // 退出登录/重新登录，磁盘上没有东西可换——这种卡一律不许走 swap_set
  const shared = !!(app && app.shared_profile);
  // 主按钮 = 这个账号「现在能不能开、怎么开」。只有一个，避免"点了不知道会发生什么"
  // 「窗口都关了、进程还挂着」不算开着：Electron 的主进程被结束后，崩溃上报那类子进程
  // 还会在进程表里赖上一分钟左右，那期间把主按钮留在「■ 结束」上，看着就像按钮卡住了。
  const windows = accountWindowActions(i, app);
  let primary;
  if (windows) {
    primary = windows.start;
  } else if (app?.identity_only) {
    primary = btn('打开小爱客户端', 'primary sm', () => run('launch_app', { app: i.app, name: i.name }),
      '打开的是本机共享客户端，不会切到这张卡的账号。请在官方客户端内手动换号。');
  } else if (i.app === 'codex-desktop') {
    primary = btn(i.running || i.resident ? '打开窗口' : '启动', 'primary sm',
      () => run('chatgpt_show_window', { app: i.app, name: i.name }),
      '打开这张卡片对应的账号窗口。窗口隐藏或关闭后也可恢复，不影响其他账号。');
  } else if (i.app === 'zcode') {
    primary = zcodeOpenButton(i);
  } else if (i.app === 'antigravity') {
    primary = antigravityOpenButton(i);
  } else if (i.running && i.kind !== 'cli') {
    primary = btn('打开窗口', 'primary sm', () => run('focus_window', { app: i.app, name: i.name }),
      '把正在运行的窗口唤到最前面');
  } else if (i.running) {
    primary = btn('结束运行', 'sm', () => run('kill', { app: i.app, name: i.name }),
      canIso
        ? '只结束这个账号自己的窗口，不影响同程序其它实例；未保存的内容会被强制中断'
        : '该程序不能多开，这会结束整个程序的窗口；未保存的内容会被强制中断');
  } else if (canIso) {
    primary = btn('启动', 'primary sm', () => run('launch', { app: i.app, name: i.name }),
      '用这个账号自己的数据目录开一个新窗口，可以和其它账号同时开着');
  } else if (savedSwitch) {
    primary = btn('切换账号', 'primary sm', () => authSwitch(i.app, i.name),
      '使用这张卡保存的登录，重开原客户端，继续使用原来的档案。');
  } else if (manualSwitch && !i.logged_in && !i.pack_foreign) {
    primary = btn('在客户端换号', 'primary sm', () => openClient(i.app, i.name),
      '打开原客户端，在里面退出并重新登录，继续使用同一份档案。');
  } else if (shared) {
    // 共用一份档案的产品：切号＝把那个号存过的登录态放回档案位置。
    // 没存过的号只能先去登一次（登进来驾驶舱会自动收下那份登录态），我们绝不替她猜密码。
    if (i.logged_in) {
      primary = btn('打开客户端', 'primary sm', () => openClient(i.app, i.name),
        `这份档案现在登的就是「${i.name}」，打开就是它。不用换号，也不会动任何进程。`);
    } else if (i.pack_foreign) {
      // 这张卡存的其实是另一个号的登录态：切过去只会把别人再登一次，得先找回它自己的
      primary = btn('恢复登录凭据', 'primary sm', () => recoverAuthPack(i.app, i.name),
        `这张卡里存的是「${(i.quota && i.quota.pack_account) || i.pack_account}」的登录态，不是「${i.name}」。\n`
        + '从换号前的自动备份里把它自己的登录态找回来；找不到就只能在客户端里登它一次。');
    } else {
      primary = btn('启动客户端', 'primary sm', () => openClient(i.app, i.name),
        `打开 ${i.app_name}，在里面退出登录、再登「${i.name}」。\n`
        + (app.auth_switch
          ? '登进来后驾驶舱自动收下这个号的登录态（约 45 秒）。'
          : '所有账号共用一份档案，切换在客户端里完成。'));
    }
  } else if (i.swapped) {
    primary = btn('启动', 'primary sm', () => run('launch_app', { app: i.app, name: i.name }),
      `默认入口现在挂的就是「${i.name}」，打开就是它`);
  } else if (!app?.swap_ok) {
    primary = btn('启动程序', 'primary sm', () => openClient(i.app, i.name));
  } else {
    // 不能多开的产品，"打开这个账号"必须先换号——合成一个动作，省掉"先点设为当前再点启动"两步
    primary = btn('切换并启动', 'primary sm', () => swapSetAndLaunch(i.app, i.name),
      `先把默认档案切到「${i.name}」，再打开该程序（换号前先关掉程序窗口）。`
      + (i.app_running ? '\n注意：该程序有窗口在跑，需要先关掉——换号会提示你。' : ''));
  }
  // 次按钮：只有"现在是当前账号"才需要"还原默认"；可多开的产品才留「设为当前」。
  // 原地账号本来就是这台机器的默认档案，磁盘上没有让位备份可还原——摆这颗按钮只会骗人
  const swapBtn = i.app === 'zcode' || !app || !app.swap_ok || i.in_place ? null
    : i.swapped
      ? btn('恢复默认档案', 'danger sm', () => run('swap_clear', { app: i.app }),
        '默认入口换回你的原档案（需先关掉程序窗口）；账号目录保留，可随时再切回来')
      : (canIso && !windows && !savedSwitch && !shared
        ? btn('切换账号并打开', 'sm', () => swapSetAndLaunch(i.app, i.name),
          '把默认入口切到这个账号的档案，然后打开程序。')
        : null);
  // 一颗按钮读全部：能走官网就走官网（只有那里给得出每个积分包各自的到期时间），
  // 读不到才退回本机/服务端汇总。以前两条路各摆一颗按钮，她的预期是"点一次就都该有"
  // 只读客户端缓存的产品（小爱）缓存旧时，读多少次都是同一个旧快照——直接走同步，
  // 不再让她看着"点了没变化"。数还新就照常先读一次（快，不必起客户端）。
  const pull = app && (app.local_quota || app.quota_local_read || app.web_quota)
    ? btn(i.quota?.sync_hint ? '↻ 打开客户端同步' : '↻ 刷新额度', 'sm',
      () => (i.identity_only && i.quota?.sync_hint)
        ? launchAndSync(i.app, i.name)
        : refreshQuota(i.app, i.name),
      i.identity_only
        ? '这份数只能由超级小爱客户端自己联网来更新：打开客户端并等它同步（最多 90 秒）。'
        : i.app === 'raccoon' ? '读取余额、签到和订单。逐包按本地收支台账扣减，疑问请点积分对账。'
        : isQoderAccount(i.app) ? '读取这张卡官网会话中的逐包余额和到期日。' : '一次读全这个号的额度：每个积分包各剩多少、各自什么时候作废、已用多少、每日消耗。\n'
      + '读这个号自己的官网会话（只需登一次）；官网读不到时退回本机/服务端汇总。')
    : null;
  const jumpBtn = windows ? windows.change : !['zcode', 'antigravity'].includes(i.app) && savedSwitch && (canIso || i.running)    ? btn('切换账号并打开', 'sm', () => authSwitch(i.app, i.name), '使用已保存的登录切换原客户端。')
    : manualSwitch && !i.logged_in && !i.pack_foreign && (canIso || i.running)
      ? btn('在客户端换号', 'sm', () => openClient(i.app, i.name), '在原客户端内退出并重新登录。')
      : null;
  // Trae 的「多开窗口」：与「切换账号」并列的第二种开法，由 accountWindowActions 给出
  const multiBtn = windows ? windows.extra : null;
  // 残留进程只在真有残留的那一瞬出现：平时不占卡片位置，出现时正好是需要它的时刻
  const reap = i.app === 'zcode'
    ? (i.resident && i.zcode_auth?.current ? btn('结束后台', 'sm', () => zcodeAction('kill', i.name)) : null)
    : i.app === 'antigravity'
    ? (i.running || i.resident ? btn(i.resident ? '结束后台' : '结束运行', 'sm', () => antigravityAction('kill', i.name), '结束 Antigravity 进程。请先保存尚未完成的内容。') : null)
    : i.app === 'codex-desktop'
    ? (i.running || i.resident ? btn(i.resident ? '结束后台' : '结束运行', 'sm',
      () => run('kill', { app: i.app, name: i.name }), '结束这个账号的进程。请先保存尚未完成的内容。') : null)
    : windows && i.running
    ? btn('结束运行', 'sm', () => run('kill', { app: i.app, name: i.name }), '结束原客户端的运行。')
    : i.running && i.kind !== 'cli'
    ? btn('结束运行', 'sm', () => run('kill', { app: i.app, name: i.name }),
      canIso
        ? '只结束这个账号自己的窗口，不影响同程序其它实例；未保存的内容会被强制中断'
        : '该程序不能多开，这会结束整个程序的窗口；未保存的内容会被强制中断')
    : i.resident
    ? btn('结束后台进程', 'sm', () => run('kill', { app: i.app, name: i.name }), '结束此实例的后台进程。')
    : null;
  const detail = btn('账号设置', 'sm', () => openDetail(i.app, i.name), i.app === 'codex-desktop'
    ? '概览 / 额度与用量 / 运行管理 / 对话与项目 / 文件位置 / 登录管理'
    : '账号信息 / 额度与用量 / 运行与换号 / 目录与数据 / 凭据与反代 / 删除账号');
  // 邀请链接只在这个账号登记过才出现——没登记就完全不占卡片位置。
  // 只复制、不做登记：登记要选程序选账号，是面板里那一次的事。
  const invP = inviteOf(i.app, i.name);
  const invBtn = invP ? iconBtn('copy', () => copyText(invP.url), '复制这个账号的邀请链接') : null;
  const usageDetail = btn('用量趋势', 'sm', () => openDetail(i.app, i.name, 'quota'),
    '查看这个实例可读取的用量趋势；没有记录时会说明原因');
  // 额度那一块单独可点：它讲的是"还剩多少、什么时候作废"，点它就该直接落到额度页，
  // 不用先落在设置首页再去左边找分组
  const qbox = i.app === 'codex-desktop' ? chatgptQuotaPanel(i, { compact: true, planBadge: true })
    : i.app === 'zcode' ? zcodeQuotaPanel(i, { compact: true }) : quotaBox(i);
  qbox.classList.add('jump');
  qbox.setAttribute('title', i.app === 'codex-desktop' ? '查看这个账号的额度与用量' : '看每一档额度的逐笔到期明细');
  qbox.addEventListener('click', (e) => {
    e.stopPropagation();
    if (!e.target.closest('button')) openDetail(i.app, i.name, 'quota');
  });
  const highlight = S.chatgptReveal?.app === i.app && S.chatgptReveal.name === i.name && S.chatgptReveal.until > Date.now();
  // 隐藏 / 恢复（她 2026-12-01）：账号卡隐藏是总开关，连带签到行与临期提醒一起藏。
  // 反过来不成立——在签到页或临期提醒里单独藏，账号库页的卡片不受影响。
  const hideBtn = i.hidden === true
    ? btn('恢复', 'sm', () => toggleCardHidden(i, false),
      '把账号卡、它的签到行与临期提醒都放回来；档案和登录态一概没动')
    : btn('隐藏', 'sm', () => toggleCardHidden(i, true),
      '这个号暂时不用了：账号库页不再摆这张卡片，它的签到行与临期提醒也跟着藏；档案目录、登录包和换号记录一概不动，随时能恢复');
  const node = el('div', { class: `card${windows?.running || i.running ? ' running' : (i.resident ? ' resident' : '')}${highlight ? ' cpt-just-added' : ''}${i.hidden === true ? ' card-hidden' : ''}`, tabindex: 0, role: 'button', data: { app: i.app, name: i.name },
    aria: { label: `${i.name} 账号设置` } },
    el('div', { class: 'top' },
      el('div', {},
        el('div', { class: 'nm' }, i.name.includes('@') ? el('span', { class: 'account-email' }, i.name) : i.name,
          planMark(i),
          accountMark(i, app, shared),
          checkinMark(i),
          i.app !== 'zcode' && i.app !== 'antigravity' && i.released && !i.logged_in ? el('span', { class: 'swapmark off' }, '已让位') : null,
          i.hidden === true ? el('span', { class: 'swapmark off' }, '已隐藏') : null),
        identLine(i),
        mismatchLine(i, app),
        i.usage && i.usage.total != null
          ? el('div', { class: 'usage', title: `从本地会话日志汇总 · 入 ${fmtTok(i.usage.input)} / 出 ${fmtTok(i.usage.output)} / 缓存 ${fmtTok(i.usage.cached)} / 推理 ${fmtTok(i.usage.reasoning)}` },
              `用量 ${fmtTok(i.usage.total)} tokens`)
          : null),
        // CLI 产品（Codex）：卡片上直接标登录方式，未登录的点进设置就能登
        i.cli_auth && i.app === 'codex'
          ? el('div', { class: `cli-auth${i.cli_auth.has_auth ? '' : ' off'}` },
              i.cli_auth.has_auth ? cliAuthLabel(i.cli_auth) : '未登录')
          : null,
      el('div', { class: 'status', title: windows?.running ? '这个账号的独立窗口正在运行' : i.running
        ? `该账号有 ${i.procs} 个进程在跑，窗口开着`
        : (i.resident
          ? `窗口都关了，但还有 ${i.procs} 个进程驻留在后台：不算开着，会挡住换号和改名`
          : (i.app_running
            ? (shared
              ? '该程序有窗口在跑，登的是别的号——点「启动客户端」，在里面退出登录再登这个号'
              : '该程序有窗口在跑，但登的不是这个账号——要切过来先点「切到本账号并打开」')
            : '该账号当前没有窗口在运行')) },
        el('span', { class: i.resident ? 'dot idle' : 'dot' }),
        windows?.running ? '独立窗口运行中' : i.running ? (i.kind === 'cli' ? '运行中' : `运行中 ×${i.procs}`)
          : (i.resident ? `后台驻留 ×${i.procs}` : '未运行'))),
    qbox,
    el('div', { class: 'acts' },
      el('div', { class: 'acts-main' }, primary, jumpBtn, multiBtn, swapBtn, reap, i.app === 'codex-desktop' ? chatgptQuotaRefreshButton(i) : pull,
        i.app === 'raccoon' ? btn('积分对账', 'sm', () => openRaccoonAudit(i),
          '查看到账、扣减、到期作废和未核对差额，校正本地逐包剩余') : null,
        usageDetail, detail, hideBtn, invBtn)));
  // 卡片表头/空白处 = 账号设置首页；只有额度那块跳到额度页。
  // 刚拖完卡片的那一下不算点击——否则拖到一半松手就弹开账号设置
  node.addEventListener('click', (e) => {
    if (e.target.closest('button')) return;
    if (Date.now() - cardDragEndAt < 300) return;
    openDetail(i.app, i.name);
  });
  node.addEventListener('keydown', (e) => {
    if (e.target !== node && e.target.closest('button,input,select,textarea')) return;
    if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); openDetail(i.app, i.name); }
  });
  return node;
}

async function restoreConfirm(app, name) {
  if (await askConfirm(`用最近一次备份覆盖「${name}」的当前数据？\n备份之后新产生的改动会丢失，且需先关闭该账号窗口。`,
    { danger: true, okText: '覆盖恢复' })) {
    run('restore', { app, name });
  }
}
async function renameAccount(app, name) {
  const to = await askText(`把账号「${name}」改名为：`, name, { title: '改账号名', okText: '改名' });
  if (!to || to.trim() === name) return;
  const r = await run('rename_instance', { app, name, to: to.trim() });
  if (r.ok) {
    S.cur = app;
    if (S.detail && S.detail.app === app && S.detail.name === name) S.detail.name = to.trim();
  }
}

/* ---------------- 福利活动 + 邀请链接 ----------------
   两类都是「官方没接口、只能手动记一条」的同构东西，所以共用一个面板、一份 perks.json：
   - kind=perk　＝限时免费 / 每日赠送，有到期日，过期收进「已过期的记录」
   - kind=invite＝邀请链接，按账号存（链接里带各自的推荐码），没有到期概念，长期有效
   邀请是账号级的，因此账号卡上另给一颗只读的快捷复制按钮；登记仍然只在面板做。 */
function inviteOf(app, name) {
  if (!app || !name) return null;
  const hit = (S.data?.perks || []).filter((p) => p.kind === 'invite'
    && p.app === app && p.name === name && p.url);
  // 同一账号正常只该有一条；真有多条时取最后登记的那条（数组顺序＝写入顺序）
  return hit.length ? hit[hit.length - 1] : null;
}

function perkFormKind(form) {
  return form?.kind || form?.item?.kind || 'perk';
}

/* 填写浮窗：以前表单 append 在列表最底部，点「＋ 添加邀请」时它在屏幕外，看着像"点了没反应"
   （2026-12-16 反馈）。现在添加 / 编辑都在这一层浮窗里，表单不再混进 #perks-list。 */
function perkFormOpen() {
  const modal = $('perk-modal');
  const f = S.perkForm;
  if (!modal) return;
  if (!f) { perkFormClose(); return; }
  const kind = perkFormKind(f);
  $('perk-modal-title').textContent = `${f.item ? '编辑' : '添加'}${kind === 'invite' ? '邀请' : '福利'}`;
  const body = $('perk-modal-body');
  clear(body);
  body.append(perkForm(f.prefill || f.item, f.kind));
  modal.hidden = false;
  // 打开就把焦点放到第一个字段，键盘能直接填
  const first = body.querySelector('select, input:not([type="checkbox"])');
  if (first) first.focus();
}
function perkFormClose() {
  S.perkForm = null;
  const modal = $('perk-modal');
  if (modal) modal.hidden = true;
  const body = $('perk-modal-body');
  if (body) clear(body);
}
// Esc 关掉这层浮窗。确认框（#ask）的 Esc 在捕获阶段 stopPropagation，不会连带关它。
document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape' && $('perk-modal') && !$('perk-modal').hidden) {
    e.preventDefault();
    perkFormClose();
  }
});

function perkForm(item, kind) {
  const d = S.data;
  kind = kind || (item && item.kind) || 'perk';
  const f = { ...(item || { app: S.cur || '', name: '', title: '', detail: '', url: '', ends_on: '', daily: false }), kind };
  const opts = [{ id: '', name: kind === 'invite' ? '（选程序）' : '（不绑定某个程序）' },
    ...d.apps.map((a) => ({ id: a.id, name: a.name }))];
  const sel = el('select', {}, ...opts.map((o) => el('option', { value: o.id }, o.name)));
  // 绑的程序被隐藏/移除后不在 d.apps 里：补一个占位选项，别让下拉空白、看不出原来绑的是谁
  if (f.app && !opts.some((o) => o.id === f.app)) {
    sel.append(el('option', { value: f.app }, `（已移除）${f.app}`));
  }
  sel.value = f.app || '';
  sel.addEventListener('change', () => { f.app = sel.value; f.name = ''; fillAccs(); });
  // 账号下拉跟着程序走：换程序就清空已选账号，选项只列这个程序的账号卡。
  // 只重建这一个 select 的选项、不重绘整个表单——否则刚输了一半的标题就没了。
  const accSel = el('select', {});
  const fillAccs = () => {
    clear(accSel);
    const list = (d.instances || []).filter((x) => x.app === f.app);
    accSel.append(el('option', { value: '' }, list.length ? '（选账号）' : '（这个程序还没有账号卡）'));
    for (const x of list) accSel.append(el('option', { value: x.name }, x.name));
    // 账号改名/删除后 f.name 不在账号卡列表里：补占位选项，否则 select 被浏览器清成空白（f.name 本身还在）
    if (f.name && !list.some((x) => x.name === f.name)) {
      accSel.append(el('option', { value: f.name }, `（账号已不存在）${f.name}`));
    }
    accSel.value = f.name || '';
  };
  accSel.addEventListener('change', () => { f.name = accSel.value; });
  fillAccs();
  const inp = (key, ph, type) => {
    const i = el('input', { type: type || 'text', placeholder: ph || '', value: f[key] ?? '' });
    i.addEventListener('input', () => { f[key] = i.value; });
    return i;
  };
  const save = async (event) => {
    if (kind === 'invite') {
      if (!f.app || !f.name) { toast('请先选程序和账号', false); return; }
      if (!f.url.trim()) { toast('邀请链接不能为空', false); return; }
      f.title = f.name;
    } else if (!f.title.trim()) { toast('标题不能为空', false); return; }
    const editing = S.perkForm;
    const button = event.currentTarget;
    button.disabled = true;
    try {
      const result = await run('perk_save', { perk: f });
      if (result.ok && S.perkForm === editing) {
        // 关掉浮窗，让 run() 里 load() 回来那次 render 画新列表；
        // 这里手动画用的还是旧 S.data，会先闪一遍旧列表
        perkFormClose();
      }
    } finally {
      button.disabled = false;
    }
  };
  const cancel = () => perkFormClose();
  const form = el('div', { class: 'perkform' });
  if (kind === 'invite') {
    form.append(
      el('div', { class: 'prow' }, el('label', {}, '程序'), sel, el('label', {}, '账号'), accSel),
      el('div', { class: 'prow' }, el('label', {}, '链接'), inp('url', 'https://… 好友点开后你我各得的奖励')),
      el('div', { class: 'prow' }, el('label', {}, '备注'), inp('detail', '可选，如：两人各得 3 天会员')),
      el('div', { class: 'prow' }, btn('保存', 'primary sm', save), btn('取消', 'sm', cancel)));
    return form;
  }
  const daily = el('input', { type: 'checkbox' });
  daily.checked = !!f.daily;
  daily.addEventListener('change', () => { f.daily = daily.checked; });
  const endsInp = inp('ends_on', '2026-10-19', 'text');
  endsInp.title = '这条福利的截止日期；勾了「每天重复」可以不填，列表里直接显示「每天」';
  form.append(
    el('div', { class: 'prow' }, el('label', {}, '程序'), sel, el('label', {}, '标题'),
      inp('title', '如：每天免费用 Qwen3.8-Max-Preview')),
    el('div', { class: 'prow' }, el('label', {}, '内容'),
      inp('detail', '如：0 倍率 · 每天 00:05 重置额度'),
      el('label', {}, '到期日'), endsInp,
      el('label', { class: 'chk', title: '勾上＝这条福利每天都可用（如每日赠送额度），列表里显示「每天」；不勾就按到期日算还剩几天，过期自动收起' },
        daily, '每天重复'),
      el('label', {}, '出处'), inp('url', 'https://… 可选')),
    el('div', { class: 'prow' },
      el('span', { class: 'kv' }, '截图识别：这个表单开着时按 Ctrl+V 贴截图'),
      pasteHint('perk'),
      btn('保存', 'primary sm', save),
      btn('取消', 'sm', cancel)));
  return form;
}

function inviteLink(url) {
  let href;
  try {
    const parsed = new URL(url);
    if (parsed.protocol === 'https:' || parsed.protocol === 'http:') href = parsed.href;
  } catch { /* 旧记录中可能只有邀请码，保留文字供复制。 */ }
  if (!href) return el('span', { class: 'plink', title: '请编辑为完整的网页地址后再打开' }, url);
  const link = el('a', { class: 'plink', href, target: '_blank', rel: 'noopener noreferrer',
    title: '在默认浏览器中打开邀请链接' }, url);
  link.addEventListener('click', async (event) => {
    if (!window.__TAURI_INTERNALS__) return;
    event.preventDefault();
    try {
      const r = await invoke('action', { payload: { action: 'open_invite_link', url: href } });
      if (!r.ok) toast(r.msg, false);
    } catch (error) { toast(`打开邀请链接失败：${error}`, false); }
  });
  return link;
}

function renderPerks(d) {
  const host = $('perks-list');
  if (!host) return;
  // 表单已经搬到浮窗（#perk-modal）里，不在这个节点下面——4 秒轮询重绘列表不会碰它，
  // 这里也就不需要"正在填表时别重绘"的护栏了。
  clear(host);
  const all = d.perks || [];
  const inv = all.filter((p) => p.kind === 'invite');
  const perks = all.filter((p) => p.kind !== 'invite');
  const live = perks.filter((p) => p.live);
  const dead = perks.filter((p) => !p.live);
  const rank = (p) => (p.app === S.cur ? 0 : 1);
  live.sort((a, b) => rank(a) - rank(b) || (a.days_left ?? 9e9) - (b.days_left ?? 9e9));
  // 邀请不看"还剩几天"：当前在看的程序排最前，其余稳定按账号名
  inv.sort((a, b) => rank(a) - rank(b) || String(a.name || '').localeCompare(String(b.name || '')));
  // 每条福利两行：第一行「徽章 + 黑色标题 …… 还剩多久 + 编辑/删除」，
  // 第二行是内容（原「备注」），左边和标题对齐、占满整行宽度，随便换行。
  // 右段整块 flex:none——窗口再窄也不许把"还剩 4 天"压成竖排。
  const expText = (p) => (!p.live
    ? '已过期'
    : p.daily ? '每天' : p.days_left != null ? `还剩 ${p.days_left} 天` : (p.ends_on ? dtxt(p.ends_on) : '长期'));
  const expTip = (p) => {
    const bits = [];
    if (!p.live) bits.push('已过期，自动收起');
    if (p.daily) bits.push('每天重复');
    if (p.ends_on) bits.push(`到期日 ${dtxt(p.ends_on)}`);
    if (p.live && p.days_left != null) bits.push(`还剩 ${p.days_left} 天`);
    return bits.join(' · ') || '没登记到期日';
  };
  const line = (p, dim) => {
    // 没有内容也没有出处就不占第二行，行高跟只有标题时一样
    const body = (p.detail || p.url)
      ? el('div', { class: 'pbody' },
        p.detail ? el('span', { class: 'pd', title: p.detail }, p.detail) : null,
        p.url ? el('a', { href: p.url, target: '_blank', rel: 'noreferrer', title: p.url }, '出处') : null)
      : null;
    return el('div', { class: `perk${dim ? ' dim' : ''}` },
      el('div', { class: 'pmain' },
        el('span', { class: 'pag' }, p.app_name || '通用'),
        el('b', { title: p.title }, p.title),
        body),
      el('div', { class: 'pright' },
        el('span', { class: dim ? 'exp danger' : 'exp', title: expTip(p) }, expText(p)),
        btn('编辑', 'sm', () => { S.perkForm = { item: p }; perkFormOpen(); }),
        btn('删除', 'sm', async () => {
          if (!await askConfirm(`删掉这条福利「${p.title}」？`, { danger: true, okText: '删除' })) return;
          run('perk_delete', { id: p.id });
        })));
  };
  // 邀请行：主操作是复制，链接整条显示。账号改名/删除后条目还在（链接通常仍有效），
  // 但要看得出来——灰字标一句，不静默装成正常。
  const invLine = (p) => {
    const gone = p.name && !(d.instances || []).some((x) => x.app === p.app && x.name === p.name);
    return el('div', { class: 'perk inv' },
      el('div', { class: 'pmain' },
        el('span', { class: 'pag' }, p.app_name || '通用'),
        el('b', { title: p.name }, p.name),
        (p.url || p.detail || gone) ? el('div', { class: 'pbody' },
          p.url ? inviteLink(p.url) : null,
          p.detail ? el('span', { class: 'pd', title: p.detail }, p.detail) : null,
          gone ? el('span', { class: 'pd', title: '这个账号已经改名或删除了。链接本身通常还能用，可以在这里改绑账号或者直接删掉。' }, '账号已不存在') : null)
        : null),
      el('div', { class: 'pright' },
        el('span', { class: 'exp' }, '长期'),
        btn('复制', 'sm', () => copyText(p.url), '复制这个账号的邀请链接'),
        btn('编辑', 'sm', () => { S.perkForm = { item: p, kind: 'invite' }; perkFormOpen(); }),
        btn('删除', 'sm', async () => {
          if (!await askConfirm(`删掉「${p.name}」的邀请链接？`, { danger: true, okText: '删除' })) return;
          run('perk_delete', { id: p.id });
        })));
  };
  const groupHead = (title, n, label, k) => el('div', { class: 'perkhead' },
    el('span', {}, `${title} ${n} 条`),
    btn(label, 'sm', () => { S.perkForm = { item: null, kind: k }; perkFormOpen(); }));
  const emptyNote = (t) => el('div', { class: 'perk-empty' }, el('p', {}, t));

  host.append(groupHead('我的邀请链接', inv.length, '＋ 添加邀请', 'invite'));
  if (inv.length) inv.forEach((p) => host.append(invLine(p)));
  else host.append(emptyNote('还没登记邀请链接——填一次，账号卡上就能一键复制'));
  host.append(groupHead('福利活动', live.length, '＋ 添加福利', 'perk'));
  if (live.length) live.forEach((p) => host.append(line(p, false)));
  else host.append(emptyNote('没有进行中的福利'));
  if (dead.length) {
    host.append(el('h3', { class: 'subsec' }, '已过期的记录'));
    dead.forEach((p) => host.append(line(p, true)));
  }
}

function renderProcs(d) {
  const tb = $('procs');
  clear(tb);
  if (!d.procs.length) {
    tb.appendChild(el('tr', { class: 'none' }, el('td', { colSpan: 4 }, '当前没有运行中的 Agent 进程')));
    return;
  }
  for (const p of d.procs) {
    const pids = p.pids.split(',').map(Number).filter(Boolean);
    tb.appendChild(el('tr', {},
      el('td', { class: 't', title: p.app }, p.app),
      el('td', { class: 't', title: p.detail }, p.detail),
      el('td', { title: p.pids }, p.pids),
      el('td', {}, btn('结束全部', 'danger sm', () => killAll(pids, p.app),
        '结束该程序的整个进程树，包含你正在使用的窗口；只想关一个账号请用卡片上的「■ 结束」'))));
  }
}

/* ================= 模型反代：Agent 内面板 + 全局管理页 =================
   术语：上游组（原来叫池子）、接入密钥（原来叫分发 Key）。
   每个 Agent 的面板只显示自己的账号、模型、测试和接入信息；全局页只管
   上游组、接入密钥、本地桥和日志。 */

function proxyBase(d) {
  return d?.proxy?.base_url || `http://127.0.0.1:${d?.proxy?.port || 8788}/v1`;
}
function proxyKind(appId) {
  if (appId === 'qoder' || appId === 'qoder-cn') return 'q';
  if (appId === 'traework-cn') return 't';
  if (appId === 'workbuddy' || appId === 'workbuddy-intl') return 'w';
  if (appId === 'opencode') return 'oc';
  if (appId === 'astudio') return 'a';
  if (appId === 'minimax') return 'mm';
  if (appId === 'qwenwork') return 'qw';
  if (appId === 'catpaw') return 'paw';
  if (appId === 'doubao') return 'db';
  if (appId === 'zcode') return 'zc';
  return '';
}
function pxState(appId) {
  if (!S.agentPx[appId]) S.agentPx[appId] = { model: '', test: null, testing: false };
  return S.agentPx[appId];
}
function pxHead(title, hint, actions, foldKey) {
  return el('div', { class: `px-head${foldKey && pxFolded(foldKey) ? ' folded' : ''}` },
    el('div', { class: 'px-title' },
      el('b', {}, title),
      hint ? el('span', { class: 'px-hint' }, hint) : null),
    el('span', { class: 'sp' }),
    ...(actions || []),
    foldKey ? pxFoldBtn(foldKey) : null);
}
function pxEmpty(text) { return el('div', { class: 'px-empty' }, text); }
function pxNote(text, bad) { return el('div', { class: `px-note${bad ? ' bad' : ''}` }, text); }

/* ---------------- 反代总页的收起 / 展开 ----------------
   密钥与模型动辄几十条，整页往下拖太占地方。三块（反代全景 / 上游组 / 接入密钥）
   和反代全景里的每个 Agent 分组各给一个按钮，状态只记「哪几块被收起了」，
   存 localStorage（`cockpit-proxy-fold`），重开驾驶舱还是上次的样子；默认全展开。 */
const PX_FOLD_KEY = 'cockpit-proxy-fold';
function pxFoldMap() {
  const st = S.proxyPage;
  if (st.foldMap) return st.foldMap;
  let m = {};
  try { m = JSON.parse(localStorage.getItem(PX_FOLD_KEY) || '{}') || {}; } catch (e) { m = {}; }
  if (!m || typeof m !== 'object') m = {};
  st.foldMap = m;
  return m;
}
function pxFolded(key) { return pxFoldMap()[key] === true; }
function pxSetFold(key, folded) {
  const m = pxFoldMap();
  if (folded) m[key] = true; else delete m[key];
  try { localStorage.setItem(PX_FOLD_KEY, JSON.stringify(m)); } catch (e) { /* 隐私模式下写不进去就只在本会话生效 */ }
}
/* 只记账、不重绘：给「左栏点小节 → 自动展开再滚过去」用 */
function pxUnfold(key) { pxSetFold(key, false); }
function pxFoldBtn(key, openText = '展开', foldText = '收起') {
  const folded = pxFolded(key);
  return btn(folded ? openText : foldText, 'sm', () => {
    pxSetFold(key, !folded);
    rerenderProxy();
  }, folded ? '展开这一块' : '收起这一块，少占地方（会记住）');
}
/* 折叠体：收起时整块不占高度；展开提示写在标题行里，免得收起来后不知道里面是什么 */
function pxFoldBody(key) {
  const box = el('div', { class: 'px-foldbody' });
  box.hidden = pxFolded(key);
  return box;
}
function pxFoldHint(key, hint) {
  return pxFolded(key) ? `${hint} · 已收起` : hint;
}

function pxRow(label, value, actions) {
  return el('div', { class: 'px-row' },
    el('span', { class: 'px-k' }, label),
    el('div', { class: 'px-v' }, typeof value === 'string' ? el('code', { class: 'mono' }, value) : value),
    el('div', { class: 'px-a' }, actions || []));
}
function pxAccountTable(cols, rows) {
  const t = el('table', { class: 'tbl px-accts' });
  t.appendChild(el('thead', {}, el('tr', {}, ...cols.map((c) => el('th', {}, c)))));
  t.appendChild(el('tbody', {}, ...rows));
  return el('div', { class: 'tablewrap' }, t);
}
function pxModelLabel(m) {
  return `${m.name && m.name !== m.id ? `${m.name} · ` : ''}${m.id}`;
}
/* ---------------- 每个 Agent 面板里的「获取模型ID」 ----------------
   全局「可用模型」列的是所有上游组，这个只列当前这一路。两处共用同一次
   proxy_models_list 结果按 owned_by 过滤——各拉一份就会出现"全局有、面板里没有"。
   面板上的模型下拉框来自各家客户端缓存（没验证过能不能调），这里列的是
   本机反代实际给得出的 ID，接客户端要复制的是这份。 */
const PX_OWNER = { 'traework-cn': 'trae' };
function pxIdsOwner(appId) { return PX_OWNER[appId] || appId; }

async function loadAgentModelIds(appId) {
  const st = pxState(appId);
  if (st.idsLoading) return;
  // 千问办公不向反代要清单：桥自己就有 /v1/models，反代没开也能列
  if (appId === 'qwenwork') {
    st.idsLoading = true;
    replacePxIds(appId);
    try {
      const r = await invoke('action', { payload: { action: 'qwbridge_model_ids' } });
      st.ids = r.ok
        ? { models: r.models || [], count: r.count || 0 }
        : { models: [], count: 0, note: r.msg || '桥没在跑，列不出模型' };
    } catch (e) {
      st.ids = { models: [], count: 0, error: String(e) };
    }
    st.idsLoading = false;
    replacePxIds(appId);
    return;
  }
  // 妙手同理：桥的 /v1/models 就是权威清单（管道通、闸门开才列得出来）
  if (appId === 'catpaw') {
    st.idsLoading = true;
    replacePxIds(appId);
    try {
      const r = await invoke('action', { payload: { action: 'pawbridge_model_ids' } });
      st.ids = r.ok
        ? { models: r.models || [], count: r.count || 0 }
        : { models: [], count: 0, note: r.msg || '桥没在跑，列不出模型' };
    } catch (e) {
      st.ids = { models: [], count: 0, error: String(e) };
    }
    st.idsLoading = false;
    replacePxIds(appId);
    return;
  }
  // 豆包：清单是本地固定的两个模式，直接问后端要（顺便验证模块已接进包）
  if (appId === 'doubao') {
    st.idsLoading = true;
    replacePxIds(appId);
    try {
      const r = await invoke('action', { payload: { action: 'doubao_model_ids' } });
      st.ids = r.ok
        ? { models: r.models || [], count: r.count || 0 }
        : { models: [], count: 0, note: r.msg || '豆包模型清单没读到' };
    } catch (e) {
      st.ids = { models: [], count: 0, error: String(e) };
    }
    st.idsLoading = false;
    replacePxIds(appId);
    return;
  }
  // OpenCode 同理：桥的 /v1/models 就是权威清单，不绕反代
  if (appId === 'opencode') {
    st.idsLoading = true;
    replacePxIds(appId);
    try {
      if (!S.proxyPage.bridge) await loadOpenCodeModels(false);
      const b = S.proxyPage.bridge || {};
      st.ids = b.ok
        ? { models: b.models || [], count: b.count || 0 }
        : { models: [], count: 0, note: '本地桥没通：先启动 opencode-bridge' };
    } catch (e) {
      st.ids = { models: [], count: 0, error: String(e) };
    }
    st.idsLoading = false;
    replacePxIds(appId);
    return;
  }
  st.idsLoading = true;
  replacePxIds(appId);
  try {
    const r = await invoke('action', { payload: { action: 'proxy_models_list' } });
    const v = typeof r.msg === 'string' ? JSON.parse(r.msg) : (r || {});
    const g = (v.groups || []).find((x) => x.owner === pxIdsOwner(appId));
    st.ids = { models: g ? g.models || [] : [], count: g ? g.count || 0 : 0 };
    if (!st.ids.count) {
      st.ids.note = (v.groups || []).length
        ? `清单里没有 ${pxIdsOwner(appId)} 这一路：它的账号还没探测过，或者没进任何上游组。`
        : '还没有任何模型清单：建好上游组（把账号勾进去）再拉。';
    }
  } catch (e) {
    st.ids = { models: [], count: 0, error: String(e) };
  }
  st.idsLoading = false;
  replacePxIds(appId);
}

function pxIdsRow(appId) {
  const st = pxState(appId);
  // data-pxids 给 replacePxIds 定点换节点用（只换这一块、不重建整个面板）
  const box = el('div', { class: 'px-ids', data: { pxids: appId } });
  const head = el('div', { class: 'px-ids-head' },
    el('span', { class: 'px-k' }, '模型 ID'),
    btn(st.idsLoading ? '读取中…' : (st.ids ? '刷新' : '获取模型ID'), 'sm',
      () => loadAgentModelIds(appId), '列出这一路现在真能调的 Model ID，逐条可复制'));
  if (st.ids && st.ids.count) {
    head.appendChild(btn('复制全部', 'sm',
      () => copyText(st.ids.models.map((m) => m.id).join('\n')), '一次复制这一路所有 Model ID'));
    if (st.ids.count > 1) {
      const open = !!st.idsOpen;
      head.appendChild(btn(open ? '收起' : `展开全部 ${st.ids.count} 个`, 'sm', () => {
        st.idsOpen = !open;
        replacePxIds(appId);
      }, open ? '只留当前选中的那一行' : `展开全部 ${st.ids.count} 个 Model ID`));
    }
  }
  box.appendChild(head);
  if (!st.ids) {
    box.appendChild(el('div', { class: 'px-ids-hint' },
      '点「获取模型ID」向本机反代要一次清单；Model ID 带 Agent 前缀（如 trae/glm-5.3-flash），客户端填这个前缀名，指向就固定在这一家。'));
    return box;
  }
  if (st.ids.error) { box.appendChild(pxNote(`读取失败：${st.ids.error}`, true)); return box; }
  if (!st.ids.count) { box.appendChild(pxNote(st.ids.note || '这一路没有可用模型。', true)); return box; }
  const t = el('table', { class: 'tbl px-ids-tbl' });
  // 操作列故意不叫 .acts：那是个全局 flex 容器类（styles.css 里 .acts{display:flex}），
  // 套到 td 上就把表格布局打散——上游组/接入密钥那两张表对不齐是同一个根因。
  t.appendChild(el('thead', {}, el('tr', {},
    el('th', {}, 'Model ID'), el('th', {}, '名称'), el('th', {}, '上下文'), el('th', { class: 'ops' }, '操作'))));
  const tb = el('tbody');
  const bareOf = (id) => (id.includes('/') ? id.split('/').pop() : id);
  // 默认收起：只留当前选中的那条（没选中就第一条）。清单动辄几十条，
  // 全量摊开会把下面的账号表顶出屏幕；要全量点「展开全部」。
  const rows = st.idsOpen
    ? st.ids.models
    : [st.ids.models.find((m) => m.id === st.model || bareOf(m.id) === st.model) || st.ids.models[0]];
  for (const m of rows) {
    tb.appendChild(el('tr', {},
      el('td', {}, el('code', { class: 'mono' }, m.id)),
      el('td', { class: 'muted' }, m.name && m.name !== bareOf(m.id) ? m.name : bareOf(m.id)),
      el('td', { class: 'mono muted' }, m.context_window ? String(m.context_window) : '—'),
      el('td', { class: 'ops' }, btn('复制', 'sm', () => copyText(m.id), '复制这条 Model ID（带 Agent 前缀）'))));
  }
  t.appendChild(tb);
  box.appendChild(t);
  return box;
}

function pxTestLine(st) {
  if (st.testing) return el('div', { class: 'px-testresult muted' }, '正在发一次极小请求…');
  if (!st.test) return el('div', { class: 'px-testresult muted' }, '选一个模型，点「测试所选模型」发一次极小请求。');
  const t = st.test;
  const ok = !!t.ok;
  const ms = t.ms ?? t.latency_ms ?? t.elapsed_ms;
  const bits = [];
  if (ms != null) bits.push(`${ms} ms`);
  if (t.model_used) bits.push(`实际 ${t.model_used}`);
  if (t.provider) bits.push(`provider ${t.provider}`);
  const u = t.usage || {};
  if (u.credit != null) bits.push(`${Number(u.credit).toFixed(2)} 积分`);
  const detail = t.error || t.model_note || t.detail || t.msg || '';
  return el('div', { class: `px-testresult ${ok ? 'ok' : 'bad'}` },
    chip(ok ? '测试通过' : '测试失败', ok ? 'swap' : 'expired'),
    el('span', { class: 'px-testbits' }, bits.join(' · ') || (detail || '没有返回详情')),
    detail ? el('div', { class: 'px-testdetail', title: String(detail) }, String(detail).slice(0, 320)) : null);
}
async function pxTestQoder(appId, accts, st) {
  const a = accts.find((x) => x.usable) || accts[0];
  if (!a) { toast('没有可测的账号', false); return; }
  st.testing = true;
  rerenderProxy();
  try {
    const r = await invoke('action', { payload: {
      action: 'qproxy_probe', app: a.app, name: a.name, infer: true, deep: false, model: st.model,
    } });
    st.test = r.result || { ok: false, error: r.msg };
  } catch (e) {
    st.test = { ok: false, error: String(e) };
  }
  st.testing = false;
  rerenderProxy();
}
async function pxTestWb(appId, accts, st) {
  const a = accts.find((x) => x.state === 'ok') || accts[0];
  if (!a) { toast('没有可测的账号', false); return; }
  st.testing = true;
  rerenderProxy();
  try {
    const r = await invoke('action', { payload: { action: 'wproxy_test', app: a.app, name: a.name, model: st.model } });
    st.test = r.result || { ok: false, error: r.msg };
  } catch (e) {
    st.test = { ok: false, error: String(e) };
  }
  st.testing = false;
  rerenderProxy();
}
async function pxTestTrae(accts, st) {
  const a = accts.find((x) => x.ok) || accts[0];
  if (!a) { toast('没有可测的账号', false); return; }
  st.testing = true;
  rerenderProxy();
  try {
    const r = await invoke('action', { payload: { action: 'trae_probe', app: a.app, name: a.name, model: st.model } });
    st.test = r.result || { ok: false, error: r.msg };
  } catch (e) {
    st.test = { ok: false, error: String(e) };
  }
  st.testing = false;
  rerenderProxy();
}

function rerenderProxy() {
  // 她的老毛病（二·续十三在 renderKeys 修过一轮）：面板整体重建会改页面总长度，
  // 清空的一瞬间 scrollHeight 塌掉、scrollTop 被浏览器夹回去，内容回来后没人放回原位——
  // 表现就是点「获取模型ID / 展开全部」之后页面莫名往上错，得重新滚回来。
  // 容器要挑对：「模型反代」页的 .pagebody 被 overflow-y:hidden 锁着（CSS 1317），
  // 真正在滚的是右栏 .setbody——早先这里拿 .pagebody，等于保持了个 0。
  if (S.view !== 'proxy') return;
  keepScroll(scrollerIn('proxy'), () => renderProxyPage(S.data));
}

/* 「获取模型ID / 展开全部」这类只动「模型 ID」一块的状态，走定点替换：
   整板 clear+重建会把浏览器滚动锚定的锚点节点一起销毁——她视口上方加了内容时
   锚定失效、页面往上错一截（2.10 的 二·续十三 同类）。只换 .px-ids 一个节点，
   面板里下面的账号表活下来，锚定自动补偿，她的位置一动不动。 */
function replacePxIds(appId) {
  const old = document.querySelector(`#view-proxy .px-ids[data-pxids="${appId}"]`);
  if (!old) { rerenderProxy(); return; }
  old.replaceWith(pxIdsRow(appId));
}

function pxTestOpenCode(st) {
  const model = st.bridgeModel;
  if (!model) { toast('先获取模型列表', false); return; }
  st.bridgeTesting = true;
  rerenderProxy();
  invoke('action', { payload: { action: 'opencode_test', model } })
    .then((r) => {
      const x = r.result || {};
      st.bridgeTest = { ok: !!r.ok, ms: x.ms, model_used: x.model, usage: x.usage, content: x.content, error: x.error };
    })
    .catch((e) => { st.bridgeTest = { ok: false, error: String(e) }; })
    .finally(() => { st.bridgeTesting = false; rerenderProxy(); });
}
async function loadOpenCodeModels(force) {
  const st = S.proxyPage;
  if (st.bridgeLoading) return;
  if (st.bridge && !force) return;
  st.bridgeLoading = true;
  rerenderProxy();
  try {
    const r = await invoke('action', { payload: { action: 'opencode_models' } });
    st.bridge = r.result || { ok: false, error: r.msg };
    if (st.bridge.ok) {
      const ids = (st.bridge.models || []).map((m) => m.id);
      if (!ids.includes(st.bridgeModel)) st.bridgeModel = ids[0] || '';
    }
  } catch (e) {
    st.bridge = { ok: false, error: String(e) };
  }
  st.bridgeLoading = false;
  rerenderProxy();
}

/* 「反代全景」的数据：一次拉全所有上游组的模型（带 Agent 前缀）+ 逐模型实测。 */
async function loadProxyModels() {
  const st = S.proxyPage;
  if (st.modelsLoading) return;
  st.modelsLoading = true;
  rerenderProxy();
  try {
    const r = await invoke('action', { payload: { action: 'proxy_models_list' } });
    const v = typeof r.msg === 'string' ? JSON.parse(r.msg) : r;
    st.models = v && v.groups ? v : { groups: [], count: 0 };
  } catch (e) {
    st.models = { groups: [], count: 0, error: String(e) };
  }
  st.modelsLoading = false;
  rerenderProxy();
}

/* 「反代全景」：一张图看清——哪个 Agent 的哪些账号在反代里、能调哪些模型、
   实测质量如何（成功率/次数来自反代自己的逐模型计数，规格来自各家目录）。
   每个模型 ID 带 Agent 前缀，复制给客户端就固定指向这一家。 */
const PX_OWNER_NAME = {
  zcode: 'ZCode Start Plan',
  workbuddy: 'WorkBuddy', 'workbuddy-intl': 'WorkBuddy AI', trae: 'Trae CN',
  qoder: 'Qoder', 'qoder-cn': 'Qoder CN', opencode: 'OpenCode', astudio: 'AStudio',
};

function pxOwnerAccounts(d, owner) {
  if (owner === 'zcode') return (d.proxy.zcode?.accounts || [])
    .map(a => ({ name: a.name, good: a.usable, text: a.text }));
  if (owner === 'workbuddy' || owner === 'workbuddy-intl') {
    return (d.proxy.wbproxy?.accounts || []).filter((a) => a.app === owner)
      .map((a) => ({ name: a.name, good: a.state === 'ok', text: wStateText(a.state) }));
  }
  if (owner === 'qoder' || owner === 'qoder-cn') {
    return (d.proxy.qproxy?.accounts || []).filter((a) => a.app === owner)
      .map((a) => ({ name: a.name, good: !!a.usable, text: a.cn?.bridge_running ? '走本地桥' : (a.text || a.state || '') }));
  }
  if (owner === 'trae') {
    return (d.proxy.traeproxy?.accounts || [])
      .map((a) => ({ name: a.name, good: !!a.ok, text: a.ok ? '令牌可读' : (a.ready ? '读不到' : '未刷新') }));
  }
  if (owner === 'astudio') {
    return (d.proxy.astudio?.accounts || [])
      .map((a) => ({ name: a.name, good: !!a.usable, text: String(a.state || '') }));
  }
  if (owner === 'opencode') {
    return [{ name: '本地桥', good: !!(S.proxyPage.bridge && S.proxyPage.bridge.ok), text: '127.0.0.1:8211' }];
  }
  return [];
}

function pxQualityLine(m) {
  if (m.calls == null) return { text: '暂无实测', cls: '' };
  const rate = m.calls ? Math.round(((m.ok || 0) / m.calls) * 100) : 0;
  const cls = rate >= 95 ? 'ok' : (rate >= 80 ? 'warn' : 'bad');
  return { text: `实测 ${m.calls} 次 · 成功率 ${rate}%`, cls };
}

const pxModelTests = new Map();

async function pxTestModelCard(m, owner) {
  if (pxModelTests.get(m.id)?.testing) return;
  const st = { testing: true, test: null };
  pxModelTests.set(m.id, st);
  rerenderProxy();
  const started = Date.now();
  try {
    const prefix = `${owner}/`;
    const model = m.id.startsWith(prefix) ? m.id.slice(prefix.length) : m.id;
    const actions = {
      astudio: 'astudio_test', minimax: 'minimax_test', opencode: 'opencode_test',
      qwenwork: 'qwbridge_test', catpaw: 'pawbridge_test', zcode: 'zcproxy_test',
      doubao: 'doubao_test',
      qoder: 'qproxy_probe', 'qoder-cn': 'qproxy_probe',
      workbuddy: 'wproxy_test', 'workbuddy-intl': 'wproxy_test', trae: 'trae_probe',
    };
    const action = actions[owner];
    if (!action) throw new Error('该提供方暂不支持模型测试');
    const payload = { action, model };
    if (['zcode', 'qoder', 'qoder-cn', 'workbuddy', 'workbuddy-intl', 'trae'].includes(owner)) {
      const accounts = pxOwnerAccounts(S.data, owner);
      const account = accounts.find((a) => a.good) || accounts[0];
      if (!account) throw new Error('没有可测的账号，请先配置账号');
      payload.name = account.name;
      payload.app = owner === 'trae' ? 'traework-cn' : owner;
      if (action === 'qproxy_probe') Object.assign(payload, { infer: true, deep: false });
    }
    const r = await invoke('action', { payload });
    st.test = r.result || { ok: false, error: r.msg || '没有返回测试结果' };
    if (!st.test.ok && !st.test.error) st.test.error = r.msg || st.test.text || '模型测试失败';
    if (st.test.ms == null) st.test.ms = Date.now() - started;
  } catch (e) {
    st.test = { ok: false, error: String(e), ms: Date.now() - started };
  } finally {
    st.testing = false;
    rerenderProxy();
    // 这次测试也要出现在「实测 N 次 · 成功率 X%」里。后端把结果记进同一份
    // proxymodel.json，所以重拉一次全景才有新计数；先本地 +1 兜住网络慢的那几秒。
    bumpModelStatLocal(m.id, !!(st.test && st.test.ok));
    refreshModelStats();
  }
}

/* 本地先记一笔：只影响这一屏，后端回包后由 refreshModelStats 用它做为准 */
function bumpModelStatLocal(id, ok) {
  const groups = (S.proxyPage.models && S.proxyPage.models.groups) || [];
  for (const g of groups) {
    for (const m of g.models || []) {
      if (m.id !== id) continue;
      m.calls = (m.calls || 0) + 1;
      m.ok = (m.ok || 0) + (ok ? 1 : 0);
      m.fail = m.calls - m.ok;
    }
  }
}

/* 悄悄重读一次「反代全景」（不动 modelsLoading、不闪「正在汇总」），把实测计数换成后端真值 */
async function refreshModelStats() {
  const st = S.proxyPage;
  if (!st.models || st.modelsLoading) return;
  try {
    const r = await invoke('action', { payload: { action: 'proxy_models_list' } });
    const v = typeof r.msg === 'string' ? JSON.parse(r.msg) : r;
    if (!v || !v.groups) return;
    st.models = v;
    rerenderProxy();
  } catch (e) { /* 计数没刷上不影响这次测试结果的展示 */ }
}

function pxModelCard(m, owner) {
  const bits = [];
  if (m.context_window) bits.push(ctxLabel(m.context_window));
  if (m.tools) bits.push('工具');
  if (m.images) bits.push('图片');
  if (m.reasoning) bits.push('推理');
  if (m.credits) bits.push(m.credits);
  else if (m.multiplier) bits.push(m.multiplier);
  if (m.channel) bits.push(`通道 ${m.channel}`);
  const q = pxQualityLine(m);
  const st = pxModelTests.get(m.id);
  const testBtn = btn(st?.testing ? '测试中…' : '测试', 'sm',
    () => pxTestModelCard(m, owner), '向这个模型发一次极小请求，验证是否可用');
  testBtn.disabled = !!st?.testing;
  return el('div', { class: 'px-mcard' },
    el('div', { class: 'px-mcard-top' },
      el('code', { class: 'mono', title: m.id }, m.id),
      el('span', { class: 'sp' }),
      btn('复制', 'sm', () => copyText(m.id), '复制这个模型 ID（带 Agent 前缀）')),
    bits.length ? el('div', { class: 'px-mcard-specs' }, bits.join(' · ')) : null,
    el('div', { class: 'px-mcard-bottom' },
      el('div', { class: `px-mcard-q ${q.cls}` }, q.text), testBtn),
    st ? pxTestLine(st) : null);
}

function renderProxyModels(host, d) {
  const st = S.proxyPage;
  const secs = [
    btn(st.modelsLoading ? '读取中…' : (st.models ? '刷新全景' : '获取全景'), 'sm',
      () => loadProxyModels(), '把所有上游组当前能调的模型与账号状态列出来'),
  ];
  secs.push(pxRunBtn(d));
  host.appendChild(pxHead('反代全景',
    pxFoldHint('models', '谁在反代里 · 能调哪些模型 · 实测跑得怎么样（模型 ID 带 Agent 前缀，指向固定）'),
    secs, 'models'));
  host.classList.toggle('px-folded', pxFolded('models'));
  host.appendChild(pxRow('接入地址 / Base URL', proxyBase(d),
    [btn('复制', 'sm', () => copyText(proxyBase(d)), '复制反代地址')]));
  if (st.modelsLoading) {
    host.appendChild(pxNote('正在汇总各上游组的模型清单与实测数据…'));
    return;
  }
  if (!st.models) {
    host.appendChild(pxNote('还没读取。点「获取全景」拉一次清单。'));
    return;
  }
  if (st.models.error) {
    host.appendChild(pxNote(`读取失败：${st.models.error}`, true));
    return;
  }
  const groups = st.models.groups || [];
  if (!groups.length) {
    host.appendChild(pxNote('没有列出任何模型：先建上游组并把账号勾进去（探测过的账号才有模型目录）。', true));
    return;
  }
  const wrap = el('div', { class: 'px-modellist' });
  let allIds = [];
  for (const g of groups) {
    const models = g.models || [];
    allIds.push(...models.map((m) => m.id));
    const accts = pxOwnerAccounts(d, g.owner);
    const gkey = `g:${g.owner}`;
    const head = el('div', { class: 'px-modelgroup-head' },
      el('b', {}, PX_OWNER_NAME[g.owner] || g.owner),
      el('span', { class: 'muted' }, `${models.length} 个模型${pxFolded(gkey) ? ' · 已收起' : ''}`),
      ...(accts.length
        ? accts.map((a) => chip(`${a.name}${a.text ? ` · ${a.text}` : ''}`, a.good ? 'swap' : 'expired'))
        : []),
      el('span', { class: 'sp' }),
      btn('复制本组', 'sm', () => copyText(models.map((m) => m.id).join('\n')), '复制这组全部模型 ID（带 Agent 前缀）'),
      pxFoldBtn(gkey));
    wrap.appendChild(head);
    const grid = el('div', { class: 'px-mgrid' });
    grid.hidden = pxFolded(gkey);
    for (const m of models) grid.appendChild(pxModelCard(m, g.owner));
    wrap.appendChild(grid);
  }
  host.appendChild(wrap);
  host.appendChild(el('div', { class: 'px-actions' },
    btn(`复制全部 ${allIds.length} 个模型 ID`, 'primary sm',
      () => copyText(allIds.join('\n')), '一行一个，直接粘到客户端'),
    btn('生成接入密钥', 'sm', () => openDistModal(null), '生成一把 key 给客户端用')));
}

function ctxLabel(n) {
  const v = Number(n) || 0;
  if (v >= 1000) return `${Math.round(v / 1000)}K 上下文`;
  return `${v} 上下文`;
}

function renderOpenCodeBridge(host, d, compact) {
  const st = S.proxyPage;
  const distRec = ((d && d.proxy ? d.proxy.dist : (S.data && S.data.proxy.dist)) || [])
    .find((x) => x.id === 'dk_ocbridge');
  const pools = (d && d.proxy ? d.proxy.pools : (S.data && S.data.proxy.pools)) || [];
  const g = pools.find((x) => x.id === 'gp_ocbridge');
  const inPool = !!(g && g.enabled !== false && distRec);
  host.appendChild(pxHead('OpenCode 模型', '本机 8211 端口 · 免费层走会话接口', [
    el('span', {
      class: `tag ${inPool ? 'swap' : ''}`.trim(),
      title: inPool
        ? '已在上游组里：反代一开，带接入密钥的客户端就能调它'
        : '还没进上游组：到「上游组」把「OpenCode 本地桥」勾进去',
    }, inPool ? '已配置' : '未配置'),
    btn('刷新', 'sm', () => load(), '重读一次反代与上游状态'),
    btn(st.bridgeLoading ? '读取中…' : '重新探测', 'primary sm', () => loadOpenCodeModels(true),
      '向本机桥要一次模型清单，确认 8211 通不通'),
  ]));
  if (st.bridgeLoading) {
    const b0 = host.querySelector('button.primary');
    if (b0) b0.disabled = true;
  }

  const base = (st.bridge && st.bridge.base_url) || 'http://127.0.0.1:8211/v1';
  const modelId = st.bridgeModel || ((st.bridge && (st.bridge.models || [])[0]) || {}).id || '';
  host.appendChild(pxRow('接入地址 / Base URL', proxyBase(d),
    [btn('复制', 'sm', () => copyText(proxyBase(d)), '复制统一反代地址')]));
  host.appendChild(pxRow('推荐模型', modelId || '—',
    modelId ? [btn('复制', 'sm', () => copyText(modelId), '复制这个 Model ID')] : []));
  host.appendChild(pxRow('接入密钥', distRec?.masked || '还没有：到「接入密钥」表生成一把', [
    distRec ? btn('显示', 'sm', async () => {
      const r = await invoke('action', { payload: { action: 'proxy_dist_reveal', id: 'dk_ocbridge' } });
      if (r.ok) { copyText(r.msg); toast('接入密钥已复制', true); } else toast(r.msg || '读不到', false);
    }, '显示完整接入密钥并复制') : null,
  ].filter(Boolean)));
  host.appendChild(el('div', { class: 'px-modelrow' },
    el('span', { class: 'px-k' }, ''),
    btn('复制接入配置', 'primary sm', async () => {
      let key = '';
      if (distRec) {
        const r = await invoke('action', { payload: { action: 'proxy_dist_reveal', id: 'dk_ocbridge' } });
        key = r.ok ? r.msg : '';
      }
      copyText(`Base URL: ${proxyBase(d)}\nModel: ${modelId || ''}\nAPI Key: ${key || '(未生成)'}`);
    }, '地址、模型、接入密钥一次复制完')));

  const b = st.bridge;
  if (!b) {
    host.appendChild(pxNote('还没读到本地桥。点「重新探测」检查 8211 端口。'));
  } else if (!b.ok) {
    host.appendChild(pxNote(`本地桥没通：${b.error || '连接失败'}。先启动 opencode-bridge（一键接入.cmd）。`, true));
  } else {
    const models = b.models || [];
    if (models.length) {
      const sel = el('select', { class: 'px-select' });
      for (const m of models) sel.appendChild(el('option', { value: m.id }, m.id));
      if (!models.some((m) => m.id === st.bridgeModel)) st.bridgeModel = models[0].id;
      sel.value = st.bridgeModel;
      sel.addEventListener('change', () => { st.bridgeModel = sel.value; rerenderProxy(); });
      const testBtn = btn(st.bridgeTesting ? '测试中…' : '测试所选模型', 'primary sm', () => pxTestOpenCode(st),
        '发一次极小请求，验证本地桥和模型');
      if (st.bridgeTesting) testBtn.disabled = true;
      host.appendChild(el('div', { class: 'px-modelrow' }, el('span', { class: 'px-k' }, '模型'), sel, testBtn));
      host.appendChild(pxTestLine({ test: st.bridgeTest, testing: st.bridgeTesting }));
    }
  }

  host.appendChild(pxIdsRow('opencode'));
  host.appendChild(pxNote('统一入口用本机反代地址 + 接入密钥；OpenCode 那一把在「模型反代」页的接入密钥表里。'));
}

/* ================= 一键接入向导 =================
   自动列出本机可反代的 Agent 和账号数；主流程四步，账号不通时只显示登录引导。
   高级的账号表、上游组、接入密钥、日志仍留在页面下半部分。 */

function guideAccounts(d, sel) {
  if (!sel) return [];
  if (sel.kind === 'zc') return d.proxy.zcode?.accounts || [];
  if (sel.kind === 'q') {
    return (d.proxy.qproxy?.accounts || [])
      .filter((a) => a.app === sel.app)
      .map((a) => ({ name: a.name, usable: !!a.usable, text: a.text || a.state || '' }));
  }
  if (sel.kind === 'w') {
    return (d.proxy.wbproxy?.accounts || [])
      .filter((a) => a.app === sel.app)
      .map((a) => ({ name: a.name, usable: a.state === 'ok', text: wStateText(a.state) }));
  }
  if (sel.kind === 't') {
    return (d.proxy.traeproxy?.accounts || [])
      .map((a) => ({ name: a.name, usable: !!a.ok, text: a.ok ? '令牌可读' : (a.ready ? '需要刷新' : '需要登录') }));
  }
  return [];
}

/* Qoder 的上游推理接口只认这两个模型名（qproxy.rs 的 QODER_MODELS）。客户端
   模型目录里那些 qmodel_38max / dfmodel 是 Qoder 自己的显示别名，转发时会自动
   收敛到 auto——把它们列成可选项，用户选了也只会得到一个假的"测试失败"。 */
const QODER_UPSTREAM = [
  { id: 'auto', name: 'Auto（Qoder 自己选）', free: false, default: true },
  { id: 'gpt-5', name: 'GPT-5', free: false },
];

function guideModels(d, appId) {
  const kind = proxyKind(appId);
  if (kind === 'zc') {
    const models = [...new Map((d.proxy.zcode?.accounts || []).flatMap(a => a.models || []).map(m => [m.id, m])).values()];
    return { models, error: models.length ? '' : 'ZCode 本机没有 Start Plan 模型，请打开客户端确认套餐后刷新' };
  }
  if (kind === 'q') {
    const row = (d.proxy.qproxy?.models || []).find((x) => x.app === appId) || {};
    return { models: QODER_UPSTREAM, all: QODER_UPSTREAM, aliases: row.models || [], error: '' };
  }
  if (kind === 'w') {
    const row = (d.proxy.wbproxy?.models || []).find((x) => x.app === appId) || {};
    const all = row.all || row.free || [];
    return {
      models: all,
      all,
      error: row.error || (all.length ? '' : 'WorkBuddy 模型目录还没读到，开一次客户端再刷新'),
    };
  }
  if (kind === 't') {
    const t = d.proxy.traeproxy || {};
    return { models: t.models || [], error: t.models_ready ? '' : 'Trae 模型目录还没加载，点刷新' };
  }
  if (kind === 'oc') {
    const b = S.proxyPage.bridge;
    return {
      models: b && b.ok ? (b.models || []) : [],
      error: b && b.ok ? '' : (b && b.error ? b.error : '本地桥还没通，先启动并登录 OpenCode'),
    };
  }
  // 豆包只有"默认/深度思考"两个模式（不是模型），清单是本地固定的，不用联网
  if (kind === 'db') {
    return {
      models: [
        { id: 'doubao', name: '豆包', free: true, default: true },
        { id: 'doubao-think', name: '豆包·深度思考', free: true },
      ],
      error: '',
    };
  }
  return { models: [], error: '' };
}

function guideSelectedModel(sel, mm) {
  if (!sel) return '';
  if (sel.kind === 'oc') {
    const ids = (mm.models || []).map((m) => m.id);
    if (!ids.includes(S.proxyPage.bridgeModel)) {
      S.proxyPage.bridgeModel = mm.models.find((m) => m.free)?.id || mm.models[0]?.id || '';
    }
    return S.proxyPage.bridgeModel;
  }
  const st = pxState(sel.app);
  const ids = (mm.models || []).map((m) => m.id);
  if (!ids.includes(st.model)) {
    const preferred = sel.kind === 't'
      ? mm.models.find((m) => m.id === 'glm-5.3-flash')
      : (mm.models.find((m) => m.free) || mm.models.find((m) => m.default));
    st.model = preferred?.id || mm.models[0]?.id || '';
  }
  return st.model;
}

function guideModelText(sel, model) {
  if (!sel || !model) return '还没选';
  const mm = guideModels(S.data, sel.app);
  const m = (mm.all || mm.models || []).find((x) => x.id === model) || mm.models.find((x) => x.id === model);
  if (!m) return model;
  return m.name && m.name !== m.id ? `${m.name} · ${m.id}` : m.id;
}

function guideAgents(d) {
  const out = [];
  for (const a of (d.apps || [])) {
    if (a.installed === false) continue;
    const kind = proxyKind(a.id);
    if (!kind || kind === 'oc') continue;
    if (kind === 'q') {
      const accts = (d.proxy.qproxy?.accounts || []).filter((x) => x.app === a.id);
      const usable = accts.filter((x) => x.usable).length;
      const blocked = a.id === 'qoder-cn' && usable === 0 && accts.length > 0;
      out.push({
        app: a.id, name: a.name, kind, count: accts.length, usable, blocked,
        detail: blocked ? '要官方客户端签名' : (usable ? `${usable} 个可用` : (accts.length ? '需要登录' : '还没有账号')),
      });
    } else if (kind === 'w') {
      const accts = (d.proxy.wbproxy?.accounts || []).filter((x) => x.app === a.id);
      const usable = accts.filter((x) => x.state === 'ok').length;
      out.push({
        app: a.id, name: a.name, kind, count: accts.length, usable, blocked: false,
        detail: usable ? `${usable} 个可用` : (accts.length ? '需要登录' : '还没有账号'),
      });
    } else if (kind === 'zc') {
      const accts = d.proxy.zcode?.accounts || [];
      const usable = accts.filter(a => a.usable).length;
      out.push({ app: a.id, name: a.name, kind, count: accts.length, usable, blocked: false,
        detail: d.proxy.zcode?.installed ? (usable ? `${usable} 个登录已保存，待实测` : '需要保存登录') : '需要安装本地组件' });
    } else if (kind === 't') {
      const accts = d.proxy.traeproxy?.accounts || [];
      const usable = accts.filter((x) => x.ok).length;
      out.push({
        app: a.id, name: a.name, kind, count: accts.length, usable, blocked: false,
        detail: usable ? `${usable} 个可用` : (accts.length ? '需要刷新/登录' : '还没有账号'),
      });
    } else if (kind === 'db') {
      // 豆包：一条上游就够（进程内直连，不按账号分支）。凭据读没读到决定能不能选。
      const ready = !!d.proxy.doubao?.ready;
      out.push({
        app: a.id, name: a.name, kind, count: 1, usable: ready ? 1 : 0, blocked: false,
        detail: ready ? '直连可用（客户端不用开）' : '需要先在豆包里登录一次',
      });
    }
  }
  const ocApp = (d.apps || []).find((a) => a.id === 'opencode' && a.installed !== false);
  const ocPool = (d.proxy.pools || []).some((g) => g.id === 'gp_ocbridge' || g.name === 'OpenCode 上游组');
  if (ocApp || ocPool) {
    const b = S.proxyPage.bridge;
    out.push({
      app: 'opencode', name: ocApp?.name || 'OpenCode', kind: 'oc', count: 1,
      usable: b && b.ok ? 1 : 0, blocked: false,
      detail: b === null ? '检测中…' : (b && b.ok ? `${b.count || 0} 个模型` : '本地桥未启动/未登录'),
    });
  }
  return out;
}

function guidePickApp(appId) {
  const sel = guideAgents(S.data).find((a) => a.app === appId);
  if (!sel) return;
  S.guide.app = appId;
  S.guide.userPicked = true;
  S.guide.result = null;
  S.guide.error = '';
  S.guide.phase = sel.usable > 0 ? 'model' : 'login';
  if (appId === 'opencode' && !S.proxyPage.bridge && !S.proxyPage.bridgeLoading) loadOpenCodeModels(false);
  renderProxyPage(S.data);
}

function guideSync(sel) {
  if (!sel) { S.guide.phase = 'agent'; return; }
  if (!S.guide.phase) S.guide.phase = sel.usable > 0 ? 'model' : 'login';
  if (S.guide.result) return;
  if (S.guide.phase === 'login' && sel.usable > 0) S.guide.phase = 'model';
  if ((S.guide.phase === 'model' || S.guide.phase === 'connect') && sel.usable === 0) S.guide.phase = 'login';
  if (S.guide.phase === 'connect' && !guideSelectedModel(sel, guideModels(S.data, sel.app))) S.guide.phase = 'model';
}

function guideGoLogin(appId) {
  S.cur = appId;
  S.view = 'agents';
  render();
  toast('登录完成后回到「模型反代」，向导会自动检测账号', true);
}

async function guideRecheck(sel) {
  if (!sel) { load(); return; }
  // 「重新检测」要真的去读，不能只 load() 一遍缓存——load 读的是后端快照，
  // 令牌/模型目录得按各家自己的刷新动作重读，否则点一万次也不会出新东西。
  if (sel.kind === 'oc') {
    await loadOpenCodeModels(true);
    load();
    toast('已重新检测', true);
    return;
  }
  if (sel.kind === 't') { await run('trae_refresh'); return; }
  if (sel.kind === 'w') {
    const accts = guideAccounts(S.data, sel).filter((a) => a.usable);
    if (!accts.length) { if (await load()) toast('已重新检测', true); return; }
    for (const a of accts) await run('wproxy_probe', { app: sel.app, name: a.name });
    return;
  }
  if (sel.kind === 'q') {
    const accts = guideAccounts(S.data, sel).filter((a) => a.usable);
    if (!accts.length) { if (await load()) toast('已重新检测', true); return; }
    for (const a of accts) await run('qproxy_probe', { app: sel.app, name: a.name, infer: true, deep: false, model: 'auto' });
    return;
  }
  if (await load()) toast('已重新检测', true);
}

function guideTest(sel) {
  if (!sel) return;
  if (sel.kind === 'zc') {
    const st = pxState('zcode');
    st.account = guideAccounts(S.data, sel).find(a => a.usable && (a.models || []).some(m => m.id === st.model))?.name || '';
    zcodeProxyAction('zcproxy_test', st); return;
  }
  if (sel.kind === 'q') {
    const accts = (S.data.proxy.qproxy?.accounts || []).filter((a) => a.app === sel.app);
    pxTestQoder(sel.app, accts, pxState(sel.app));
  } else if (sel.kind === 'w') {
    const accts = (S.data.proxy.wbproxy?.accounts || []).filter((a) => a.app === sel.app);
    pxTestWb(sel.app, accts, pxState(sel.app));
  } else if (sel.kind === 't') {
    pxTestTrae(S.data.proxy.traeproxy?.accounts || [], pxState(sel.app));
  } else {
    pxTestOpenCode(S.proxyPage);
  }
}

async function guideConnectOpenCode(d) {
  const b = S.proxyPage.bridge;
  if (!b || !b.ok) return { ok: false, msg: '本地桥还没通，先启动 opencode-bridge 并登录' };
  const pool = (d.proxy.pools || []).find((g) => g.id === 'gp_ocbridge' || g.name === 'OpenCode 上游组');
  const key = (d.proxy.dist || []).find((k) => (k.pools || []).includes(pool?.id));
  if (!key) return { ok: false, msg: 'OpenCode 还没接入驾驶舱，先运行 opencode-bridge/一键接入.cmd' };
  if (!d.proxy.running) {
    const s = await invoke('action', { payload: {
      action: 'proxy_start', upstream: d.proxy.upstream || 'https://api.openai.com',
      strategy: d.proxy.strategy || 'round-robin',
    } });
    if (!s.ok) return { ok: false, msg: s.msg || '反代启动失败' };
  }
  const rev = await invoke('action', { payload: { action: 'proxy_dist_reveal', id: key.id } });
  return { ok: true, key: rev.ok ? rev.msg : '', msg: 'OpenCode 已接通' };
}

async function guideConnect() {
  if (S.guide.busy) return;
  const d = S.data;
  const sel = guideAgents(d).find((a) => a.app === S.guide.app);
  if (!sel) { S.guide.error = '没有选中 Agent'; renderProxyPage(d); return; }
  const mm = guideModels(d, sel.app);
  const model = guideSelectedModel(sel, mm);
  if (!model) { S.guide.error = '先选一个模型'; S.guide.phase = 'model'; renderProxyPage(d); return; }
  S.guide.busy = true;
  S.guide.error = '';
  S.guide.result = null;
  renderProxyPage(d);
  let r;
  try {
    if (sel.kind === 'q') r = await invoke('action', { payload: { action: 'qproxy_oneclick', infer: true } });
    else if (sel.kind === 'w') r = await invoke('action', { payload: { action: 'wproxy_oneclick' } });
    else if (sel.kind === 't') r = await invoke('action', { payload: { action: 'trae_oneclick', model } });
    else if (sel.kind === 'zc') {
      if (!d.proxy.zcode?.installed) {
        const setup = await invoke('action', { payload: { action: 'zcproxy_setup', app: 'zcode' } });
        if (!setup.ok) throw new Error(setup.msg || 'ZCode 组件安装失败');
      }
      const name = guideAccounts(d, sel).find(a => a.usable && (a.models || []).some(m => m.id === model))?.name;
      if (!name) throw new Error('所选模型没有对应的已保存账号');
      r = await invoke('action', { payload: { action: 'zcproxy_oneclick', app: 'zcode', name } });
    }
    else r = await guideConnectOpenCode(d);
  } catch (e) {
    r = { ok: false, msg: String(e) };
  }
  if (!r || !r.ok) {
    S.guide.busy = false;
    S.guide.error = (r && r.msg) || '接通失败';
    S.guide.needSecret = !!(r && r.need === 'secret');
    renderProxyPage(S.data);
    return;
  }
  const key = (r.result && r.result.key) || r.key || '';
  const poolName = r.result && r.result.pool && r.result.pool.name;
  const distName = r.result && r.result.dist && r.result.dist.name;
  S.guide.busy = false;
  S.guide.error = '';
  S.guide.needSecret = false;
  rememberProxyApp(sel.app);
  S.guide.result = {
    app: sel.app, name: sel.name, model,
    modelName: guideModelText(sel, model),
    key, pool: poolName, dist: distName,
    msg: (r.result && r.result.msg) || r.msg || '',
  };
  await load();
  renderProxyPage(S.data);
}

function guideClientInfo(d, sel, r) {
  const base = proxyBase(d);
  const key = r.key || '';
  // 给客户端的 Model 带 Agent 前缀（OpenCode 直连桥除外）：指向固定在这一家的上游
  const clientModel = sel?.kind === 'oc' ? r.model : `${r.app}/${r.model}`;
  if (sel && sel.kind === 'w') {
    const path = r.app === 'workbuddy'
      ? '%USERPROFILE%\\.workbuddy\\models.json'
      : '%USERPROFILE%\\.workbuddy-ai\\models.json';
    const obj = {
      id: clientModel, name: clientModel, vendor: 'Custom', url: base, apiKey: key,
      supportsToolCall: true, supportsImages: true, supportsReasoning: true,
      useCustomProtocol: false,
    };
    const json = JSON.stringify(obj, null, 2);
    return el('div', { class: 'guide-clientbody' },
      el('div', {}, `打开 ${path}，把这段加到数组里（已有同 id 就替换）：`),
      el('pre', { class: 'guide-pre' }, json),
      el('div', { class: 'guide-actions' },
        btn('复制 JSON', 'primary sm', () => copyText(json), '复制 WorkBuddy models.json 片段')));
  }
  const cfg = `Base URL: ${base}\nModel: ${clientModel}\nAPI Key: ${key || '(到接入密钥表查看)'}`;
  const hint = sel?.kind === 't'
    ? '在 Trae 的自定义模型/提供商里填这三项。'
    : sel?.kind === 'q'
      ? '在 Qoder 的自定义模型/提供商里填这三项，不要填到官方登录处。'
      : sel?.kind === 'oc'
        ? '统一入口用本机反代地址；直连桥是 http://127.0.0.1:8211/v1，key 用「OpenCode 接入」。'
        : '把这三项填到客户端的 OpenAI 兼容接入位置。';
  return el('div', { class: 'guide-clientbody' },
    el('pre', { class: 'guide-pre' }, cfg),
    el('div', { class: 'guide-note' }, hint),
    el('div', { class: 'guide-actions' },
      btn('复制配置', 'primary sm', () => copyText(cfg), '复制这三行')));
}

function guideReset() {
  S.guide = { app: '', phase: '', userPicked: false, busy: false, result: null, error: '' };
  renderProxyPage(S.data);
}

function renderGuide(d) {
  const host = $('proxy-guide');
  if (!host) return;
  clear(host);
  const agents = guideAgents(d);
  let sel = agents.find((a) => a.app === S.guide.app);
  if (!sel) {
    sel = agents.find((a) => a.usable > 0) || agents.find((a) => a.count > 0) || agents[0] || null;
    if (sel) S.guide.app = sel.app;
  }
  guideSync(sel);
  const phase = S.guide.result ? 'done' : (S.guide.phase || 'agent');
  if (sel?.kind === 'oc' && !S.proxyPage.bridge && !S.proxyPage.bridgeLoading && phase !== 'agent') {
    loadOpenCodeModels(false);
  }
  const stepNo = phase === 'done' ? 5 : ({ agent: 1, login: 2, model: 3, connect: 4 }[phase] || 1);
  const base = proxyBase(d);
  const card = el('section', { class: 'panel guide-card' });
  const head = el('div', { class: 'guide-head' },
    el('div', { class: 'guide-title' },
      el('b', {}, '一键接入'),
      el('span', { class: 'guide-sub' },
        `${agents.length} 个可接入 Agent`)),
    chip(d.proxy.running ? '反代运行中' : '反代未启动', d.proxy.running ? 'swap' : 'expired'),
    pxRunBtn(d),
    el('code', { class: 'mono guide-base', title: base }, base));
  const headActions = el('div', { class: 'guide-actions' },
    btn('复制', 'sm', () => copyText(base), '复制当前机器的反代地址'));
  head.append(el('span', { class: 'sp' }), headActions);
  card.appendChild(head);

  const steps = [['1', '选 Agent'], ['2', '确认账号'], ['3', '选模型'], ['4', '一键接通']];
  const prog = el('div', { class: 'guide-progress' });
  steps.forEach(([n, label], idx) => {
    const num = idx + 1;
    const done = stepNo > num || (num === 2 && sel?.usable > 0 && stepNo > 2);
    const active = stepNo === num;
    const item = el('button', {
      class: `guide-step${active ? ' active' : ''}${done ? ' done' : ''}`,
      type: 'button', title: `第 ${num} 步：${label}`,
    }, el('span', { class: 'guide-dot' }, done ? '✓' : n), el('span', { class: 'guide-label' }, label));
    item.addEventListener('click', () => {
      if (num === 1) { S.guide.phase = 'agent'; S.guide.result = null; S.guide.error = ''; }
      else if (num === 2 && sel) S.guide.phase = 'login';
      else if (num === 3 && sel) S.guide.phase = 'model';
      else if (num === 4 && sel) S.guide.phase = 'connect';
      renderProxyPage(S.data);
    });
    prog.appendChild(item);
  });
  card.appendChild(prog);

  const body = el('div', { class: 'guide-body' });
  if (!agents.length) {
    body.appendChild(pxEmpty('本机没检测到可反代的 Agent。先安装/扫描一个，或在账号页添加账号。'));
    body.appendChild(el('div', { class: 'guide-actions' },
      btn('扫描 Agent', 'sm', scanAgents, '查找本机 Agent')));
    card.appendChild(body);
    host.appendChild(card);
    return;
  }

  if (sel && phase !== 'agent') {
    const acctNames = guideAccounts(d, sel).filter((a) => a.usable).map((a) => a.name);
    body.appendChild(el('div', { class: 'guide-agentline' },
      el('span', { class: 'muted' }, '当前 Agent'),
      el('b', {}, sel.name),
      chip(sel.detail, sel.usable ? 'swap' : (sel.blocked ? 'expired' : '')),
      acctNames.length ? el('span', { class: 'muted' }, acctNames.join('、')) : null,
      el('span', { class: 'sp' }),
      btn('换一个', 'sm', () => {
        S.guide.phase = 'agent'; S.guide.result = null; S.guide.error = '';
        renderProxyPage(S.data);
      }, '重新选择 Agent')));
  }

  if (phase === 'done') {
    const r = S.guide.result;
    const cur = agents.find((a) => a.app === r.app) || sel;
    const key = r.key || '';
    body.appendChild(el('div', { class: 'guide-donehead' },
      chip(cur && cur.usable > 0 ? '反代已启动' : '反代已启动 · 账号未探通',
        cur && cur.usable > 0 ? 'swap' : 'expired'),
      el('b', {}, `${r.name} · ${r.modelName || r.model}`),
      el('span', { class: 'sp' }),
      btn('再接入一个', 'sm', guideReset, '重新选一个 Agent')));
    body.appendChild(pxRow('接入地址', base, [btn('复制', 'sm', () => copyText(base))]));
    body.appendChild(pxRow('模型', r.modelName || r.model, [btn('复制', 'sm', () => copyText(r.model))]));
    body.appendChild(pxRow('给客户端的 Key', key || '到「接入密钥」表点「显示」',
      key ? [btn('复制', 'sm', () => copyText(key), '复制完整 Key')] : []));
    body.appendChild(pxNote(key
      ? `账号已归入「${r.pool || '上游组'}」，密钥已生成（「${r.dist || '接入密钥'}」）。把上面三行填进客户端即可。`
      : '账号已归入上游组。到「接入密钥」表点「显示」拿明文 Key，填进客户端即可。'));
    if (r.msg) body.appendChild(el('div', { class: 'guide-note' }, r.msg));
    body.appendChild(el('div', { class: 'guide-actions' },
      btn('复制接入配置', 'primary sm', () => {
        const cfg = `Base URL: ${base}\nModel: ${r.model}\nAPI Key: ${key || '(到接入密钥表查看)'}`;
        copyText(cfg);
      }, '把地址、模型和 Key 一次复制'),
      btn('测试一下', 'sm', () => guideTest(cur), '发一次极小请求'),
      btn('查看高级', 'sm', () => document.querySelector('#proxy-suppliers')?.scrollIntoView({ block: 'start' }),
        '查看供应商、请求日志和高级设置')));
    const doneTest = cur?.kind === 'oc'
      ? { test: S.proxyPage.bridgeTest, testing: S.proxyPage.bridgeTesting }
      : pxState(r.app);
    if (doneTest.test || doneTest.testing) body.appendChild(pxTestLine(doneTest));
    else body.appendChild(pxNote('还没测试，点「测试一下」验证这条接入。'));
    body.appendChild(el('div', { class: 'guide-note' },
      '地址按本机当前端口自动生成；换机器或改端口后，回到这里重新复制即可。'));
    const det = el('details', { class: 'guide-client' },
      el('summary', {}, `粘贴到 ${r.name} 客户端`));
    det.appendChild(guideClientInfo(d, cur, r));
    body.appendChild(det);
    card.appendChild(body);
    host.appendChild(card);
    return;
  }

  if (phase === 'agent' || !sel) {
    const grid = el('div', { class: 'guide-agents' });
    for (const a of agents) {
      const item = el('button', {
        class: `guide-agent${a.app === S.guide.app ? ' sel' : ''}${a.blocked ? ' off' : ''}`,
        type: 'button',
      },
        el('div', { class: 'guide-agenthead' },
          el('b', {}, a.name),
          a.blocked ? chip('不可用', 'expired') : (a.usable ? chip('可用', 'swap') : chip(a.count ? '待登录' : '无账号', ''))),
        el('div', { class: 'guide-agentmeta' }, `${a.count || 0} 个账号${a.usable ? ` · ${a.usable} 可用` : ''}`),
        el('div', { class: 'guide-agentdetail' }, a.detail));
      item.addEventListener('click', () => guidePickApp(a.app));
      grid.appendChild(item);
    }
    body.appendChild(grid);
    body.appendChild(el('div', { class: 'guide-actions' },
      btn('扫描 Agent', 'sm', scanAgents, '查找本机 Agent')));
  } else if (phase === 'login') {
    const accts = guideAccounts(d, sel);
    const usable = accts.filter((a) => a.usable);
    if (sel.blocked) {
      body.appendChild(pxNote('Qoder CN 的推理网关要官方客户端签名，纯 HTTP 打不通。请换 Qoder 国际版；或者直接在 Qoder CN 客户端里用。', true));
      body.appendChild(el('div', { class: 'guide-actions' },
        btn('换一个 Agent', 'primary sm', () => {
          S.guide.phase = 'agent'; S.guide.result = null; S.guide.error = '';
          renderProxyPage(S.data);
        }),
        btn('去 Qoder CN 客户端', 'sm', () => guideGoLogin(sel.app), '打开账号页/客户端')));
    } else if (usable.length) {
      body.appendChild(pxNote(`已登录：${usable.map((a) => a.name).join('、')}`));
      body.appendChild(el('div', { class: 'guide-actions' },
        btn('下一步：选模型', 'primary sm', () => {
          S.guide.phase = 'model'; renderProxyPage(S.data);
        })));
    } else {
      body.appendChild(pxNote(`这个 Agent 还没有可用账号。${accts.length ? '已有账号，但登录态没读到。' : '先添加账号并登录。'}`, true));
      if (accts.length) {
        body.appendChild(pxRow('账号', accts.map((a) => `${a.name}（${a.text}）`).join('、'), []));
      }
      if (sel.kind === 'oc') {
        body.appendChild(pxRow('登录命令', 'opencode auth login opencode --method device',
          [btn('复制', 'sm', () => copyText('opencode auth login opencode --method device'), '复制登录命令')]));
        body.appendChild(pxNote('如果你用本工作区的桥，双击 opencode-bridge\\登录OpenCode.cmd。登录完成后点「重新检测」。'));
      } else {
        body.appendChild(pxNote('在客户端里完成登录后回到这里，向导会自动检测账号。'));
      }
      const actions = el('div', { class: 'guide-actions' });
      if (sel.kind !== 'oc') {
        actions.appendChild(btn('去登录', 'primary sm', () => guideGoLogin(sel.app), '打开账号页/客户端登录'));
      }
      actions.appendChild(btn('重新检测', 'sm', () => guideRecheck(sel), '重新读账号状态'));
      actions.appendChild(btn('换一个 Agent', 'sm', () => {
        S.guide.phase = 'agent'; S.guide.result = null; S.guide.error = '';
        renderProxyPage(S.data);
      }));
      body.appendChild(actions);
    }
  } else if (phase === 'model') {
    const mm = guideModels(d, sel.app);
    if (sel.kind === 'oc' && !S.proxyPage.bridge) {
      body.appendChild(pxNote(S.proxyPage.bridgeLoading ? '正在读取本地桥模型…' : '本地桥模型还没读到。', !S.proxyPage.bridgeLoading));
      body.appendChild(el('div', { class: 'guide-actions' },
        btn('刷新', 'sm', () => guideRecheck(sel), '重新读取本地桥模型')));
    } else if (!mm.models.length) {
      body.appendChild(pxNote(mm.error || '没有可用模型。', true));
      body.appendChild(el('div', { class: 'guide-actions' },
        btn('刷新', 'sm', () => guideRecheck(sel), '重新读取模型目录'),
        btn('换一个 Agent', 'sm', () => {
          S.guide.phase = 'agent'; S.guide.result = null; S.guide.error = '';
          renderProxyPage(S.data);
        })));
    } else {
      const model = guideSelectedModel(sel, mm);
      const st = sel.kind === 'oc' ? S.proxyPage : pxState(sel.app);
      const select = el('select', { class: 'px-select' });
      for (const m of mm.models) {
        const label = sel.kind === 'oc'
          ? m.id
          : (sel.kind === 't' ? `${m.id} · ${m.channel || ''}` : pxModelLabel(m));
        select.appendChild(el('option', { value: m.id }, label));
      }
      select.value = model;
      select.addEventListener('change', () => {
        if (sel.kind === 'oc') S.proxyPage.bridgeModel = select.value;
        else pxState(sel.app).model = select.value;
        rerenderProxy();
      });
      const testing = sel.kind === 'oc' ? S.proxyPage.bridgeTesting : !!pxState(sel.app).testing;
      const testBtn = btn(testing ? '测试中…' : '测试所选模型', 'sm', () => guideTest(sel), '发一次极小请求');
      if (testing) testBtn.disabled = true;
      body.appendChild(el('div', { class: 'px-modelrow' },
        el('span', { class: 'px-k' }, '模型'), select, testBtn));
      body.appendChild(pxTestLine(sel.kind === 'oc'
        ? { test: S.proxyPage.bridgeTest, testing: S.proxyPage.bridgeTesting }
        : pxState(sel.app)));
      if (mm.error) body.appendChild(pxNote(mm.error, true));
      if (mm.aliases && mm.aliases.length) {
        const names = mm.aliases.slice(0, 3).map((m) => m.name || m.id).join('、');
        body.appendChild(el('div', { class: 'guide-note' },
          `这里只列 Qoder 上游真正认的名字。你在客户端里看到的 ${names}${mm.aliases.length > 3 ? ' 等' : ''} 是 Qoder 自己的显示名，转发时会自动收敛到 auto，不影响使用。`));
      }
      body.appendChild(el('div', { class: 'guide-actions' },
        btn('下一步：接通', 'primary sm', () => {
          S.guide.phase = 'connect'; S.guide.error = '';
          renderProxyPage(S.data);
        }, '进入接通步骤')));
    }
  } else if (phase === 'connect') {
    const mm = guideModels(d, sel.app);
    const model = guideSelectedModel(sel, mm);
    const accts = guideAccounts(d, sel);
    const usable = accts.filter((a) => a.usable);
    body.appendChild(el('div', { class: 'guide-summary' },
      el('div', {}, `Agent：${sel.name}`),
      el('div', {}, `账号：${usable.map((a) => a.name).join('、') || '—'}`),
      el('div', {}, `模型：${model ? guideModelText(sel, model) : '未选'}`),
      el('div', {}, `接入地址：${base}`)));
    const btnConnect = btn(S.guide.busy ? '正在接通…' : '一键接通', 'primary sm', () => guideConnect(),
      '检测账号 → 启动反代；归组和选 key 在下面「上游组」「接入密钥」表里做');
    if (S.guide.busy) btnConnect.disabled = true;
    body.appendChild(el('div', { class: 'guide-actions' },
      btnConnect,
      btn('上一步', 'sm', () => { S.guide.phase = 'model'; renderProxyPage(S.data); }, '回到模型选择')));
    if (S.guide.busy) body.appendChild(pxNote('正在检测账号、启动反代…'));
    if (S.guide.error) body.appendChild(pxNote(S.guide.error, true));
    if (S.guide.needSecret) {
      body.appendChild(el('div', { class: 'guide-actions' },
        btn('设置 WorkBuddy 解码密钥', 'primary sm', wImportSecret,
          '输入本机解密密钥，仅保存到 Windows DPAPI 保护的保管箱')));
    }
  }

  card.appendChild(body);
  host.appendChild(card);
}

/* ---------------- 全局“模型反代”页 ---------------- */
function renderProxyPage(d) {
  if (!d || !$('view-proxy')) return;
  const p = d.proxy || {};
  const dist = p.dist || [];
  if ($('proxy-count')) $('proxy-count').textContent = `${(p.providers || []).length} 个供应商 · ${dist.length} 把接入密钥`;
  // 一键接入 / 模型列表 / 本地桥三块里都有模型下拉：下拉弹层开着时重建对应块
  // 会把它闪没。焦点停在哪一块就只跳过那一拍，组表、密钥表、请求日志照常刷新。
  if (!editingIn('#proxy-guide')) renderGuide(d);
  const mh = $('proxy-models');
  if (mh && !editingIn('#proxy-models')) { clear(mh); renderProxyModels(mh, d); }
  if ($('proxy-suppliers') && !editingIn('#proxy-suppliers')) {
    window.supplierPage ??= gatewaySuppliers.create($('proxy-suppliers'), { id: S.cur, data: d });
    window.supplierPage.load();
  }
  const bh = $('proxy-bridge');
  if (bh && !editingIn('#proxy-bridge')) { clear(bh); renderOpenCodeBridge(bh, d, false); }
  if (!S.proxyPage.bridge && !S.proxyPage.bridgeLoading) loadOpenCodeModels(false);
  renderProxyLogs(d);
  renderProxyAdvanced(d);
}


function pxShortTime(sec) {
  const d = new Date(Number(sec) * 1000);
  if (!Number.isFinite(d.getTime())) return '—';
  const p = (n) => String(n).padStart(2, '0');
  return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

function renderProxyLogs(d) {
  const host = $('proxy-logs-body');
  if (!host) return;
  clear(host);
  const logs = d.proxy.logs || [];
  if (!logs.length) { host.appendChild(pxEmpty('暂无请求记录')); return; }
  const t = el('table', { class: 'tbl px-logs-tbl' });
  t.appendChild(el('thead', {}, el('tr', {},
    ...['时间', '方法', '路径', '模型', '状态', '账号', '上游组', '接入密钥'].map((h) => el('th', {}, h)))));
  const tb = el('tbody');
  for (const l of logs) {
    tb.appendChild(el('tr', {},
      el('td', {}, l.ts), el('td', {}, l.method),
      el('td', { title: l.path }, l.path), el('td', { title: l.model }, l.model),
      el('td', { class: `s${String(l.status)[0]}` }, l.status),
      el('td', { class: 't', title: l.account }, l.account),
      el('td', { class: 't', title: l.pool || '' }, l.pool || '—'),
      el('td', { class: 't', title: l.via || '未识别的 Key' }, l.via || '—')));
  }
  t.appendChild(tb);
  host.appendChild(el('div', { class: 'tablewrap' }, t));
}

function renderProxyAdvanced(d) {
  const p = d.proxy;
  const canEdit = !editingIn('#proxy-advanced-body');
  if (canEdit && $('p-up')) $('p-up').value = p.upstream || '';
  if (canEdit && $('p-st')) $('p-st').value = p.strategy || 'round-robin';
  /* 端口与日志条数：随「设置 → 模型反代」分组一起搬到这里。
     必须读 settings.proxy（配置真值）——`d.proxy.port` 是**正在监听**的那个端口，
     反代没起时它回的是常量默认值，拿它回填输入框就等于显示了一个没在用的数；
     而 `log_keep` 压根不在 d.proxy 里，读出来永远是 undefined。 */
  const sp = ((S.data || {}).settings || {}).proxy || {};
  if (canEdit && $('p-port')) $('p-port').value = sp.port || 8788;
  if (canEdit && $('p-logkeep')) $('p-logkeep').value = sp.log_keep || 100;
  const b = $('p-btn');
  if (b) {
    clear(b);
    b.append(p.running ? '停止反代' : '启动反代');
    b.className = `btn ${p.running ? 'danger' : 'primary'}`;
  }
  const pool = $('p-pool');
  if (pool) {
    pool.querySelector('span').textContent =
      `可用账号 ${(p.pool || []).length}：${(p.pool || []).join('、') || '空'}`;
  }
}

/* ---------------- WorkBuddy 国内版 / WorkBuddy AI 模型反代 ----------------
   登录态是两个 .info 里的 $wbEncrypted（wbproxy.rs 解），反代直连官方的
   /v2/chat/completions。与 Qoder 国内版不同，这里两区都通、没有签名墙。
   状态分三维：请求形状错（换号没用）/ 账号级（换号是唯一出路）/ 模型容量。
   界面上要把这三类分开说，混了会让人白折腾。 */
function wStateText(s) {
  return {
    ok: '可用',
    no_credential: '登录态读不到',
    mismatch: '账号对不上',
    request_shape: '请求形状错',
    account_blocked: '账号被拦',
    account_unauthorized: '令牌失效',
    unknown: '状态未知',
  }[s] || (s || '—');
}

async function wImportSecret() {
  const value = await askText('粘贴 WorkBuddy 本机解密密钥（base64，44 个字符）。密钥只保存在本机保管箱。',
    '', { title: '设置 WorkBuddy 解码密钥', okText: '保存' });
  if (!value) return;
  const r = await invoke('action', { payload: { action: 'wproxy_set_secret', value: value.trim() } });
  toast(r.msg || (r.ok ? '已保存到本机保管箱' : '保存失败'), !!r.ok);
  if (r.ok) load();
}

/* ---------------- 模型反代的接入密钥与上游组 ----------------
   来源（某个 Agent 的某个账号 / 台账里的某个 Key）→ 上游组 → 接入密钥。
   请求带着接入密钥进来，反代只在它被授权的上游组里挑上游，并把 Authorization 换成该上游自己的凭据。 */
async function revealDist(k) {
  const node = document.getElementById(`gwkey-${k.id}`);
  if (!node) return;
  if (node.dataset.shown === '1') {           // 再点一次收起
    node.textContent = k.masked || '—';
    node.dataset.shown = '0';
    return;
  }
  const r = await invoke('action', { payload: { action: 'proxy_dist_reveal', id: k.id } });
  if (!r.ok) { toast(r.msg, false); return; }
  node.textContent = r.msg;
  node.dataset.shown = '1';
}

async function copyDist(k) {
  const r = await invoke('action', { payload: { action: 'proxy_dist_reveal', id: k.id } });
  if (!r.ok) { toast(r.msg, false); return; }
  try {
    await navigator.clipboard.writeText(r.msg);
    toast(`已复制「${k.name || '接入密钥'}」到剪贴板`);
  } catch (e) {
    toast(`复制失败：${e}`, false);
  }
}

/* 某个账号被归进了哪些上游组（账号设置里提示反代归属用） */
function poolsOfInstance(app, name) {
  const src = `instance:${app}/${name}`;
  return (S.data?.proxy?.pools || [])
    .filter((g) => (g.members || []).some((m) => m.src === src))
    .map((g) => g.name);
}

/* 面板上的「已配置」判据：这个账号（含 Qoder CN 的本地桥）在启用的上游组里吗。
   反代跑不跑是全局状态（顶栏开关），不进这个判据——组还在、反代停了，配置还在。 */
function inEnabledPool(app, name) {
  const srcs = [`instance:${app}/${name}`, `bridge:${app}/${name}`];
  return (S.data?.proxy?.pools || []).some(
    (g) => g.enabled !== false && (g.members || []).some((m) => srcs.includes(m.src)));
}

/* ---- 接入密钥编辑弹窗 ---- */
let distEditing = null;
let distSaving = false;
function openDistModal(k) {
  const defaultPools = k ? (k.pools || []) : [];
  distEditing = { id: k?.id || '', name: k?.name || '', enabled: k?.enabled !== false, pools: [...defaultPools] };
  $('gd-title').textContent = k ? `编辑接入密钥 · ${k.name || '未命名'}` : '生成接入密钥';
  $('gd-name').value = distEditing.name;
  $('gd-en').value = distEditing.enabled ? '1' : '0';
  $('gd-out').hidden = true;
  clear($('gd-out'));
  renderDistPools();
  $('gdmodal').hidden = false;
  $('gd-name').focus();
}
function closeDistModal() { $('gdmodal').hidden = true; distEditing = null; }

function renderDistPools() {
  const host = $('gd-pools');
  clear(host);
  const proxy = S.data?.proxy || {};
  const providers = proxy.providers || [];
  const selected = new Set(distEditing.pools || []);
  const rows = [];
  for (const provider of providers) {
    const wasSelected = selected.has(provider.id) || selected.has(provider.src);
    if (provider.off || provider.has_token === false || provider.supported === false) continue;
    rows.push({ id: provider.id, name: provider.name, checked: wasSelected, oldId: provider.src });
    selected.delete(provider.id);
    selected.delete(provider.src);
  }
  // An existing grant can point at a shared pool, a removed provider or an old src string.
  // Keep it explicitly selected: an empty grant means every enabled provider.
  for (const id of selected) {
    const oldProvider = providers.find(p => p.id === id || p.src === id);
    const oldPool = (proxy.pools || []).find(p => p.id === id);
    rows.push({ id, name: oldProvider?.name || oldPool?.name || '已移除的来源', checked: true, legacy: true });
  }
  if (!rows.length) {
    host.appendChild(el('div', { class: 'gwempty' }, '没有可选供应商。先添加并启用一个可用来源。'));
    return;
  }
  host.appendChild(el('div', { class: 'gpg' }, '允许走哪些供应商（一个都不勾 = 全部启用的供应商）'));
  for (const row of rows) {
    const cb = el('input', { type: 'checkbox', class: 'gpmem-cb', checked: row.checked });
    cb.onchange = () => {
      distEditing.pools = distEditing.pools.filter(id => id !== row.id && id !== row.oldId);
      if (cb.checked) distEditing.pools.push(row.id);
    };
    host.appendChild(el('label', { class: 'gpmem' }, cb, el('span', { class: 'gpmem-name' }, row.name),
      row.legacy ? el('span', { class: 'tag' }, '已有授权') : null));
  }
}

async function saveDistModal() {
  if (distSaving) return;
  if (!distEditing) { closeDistModal(); return; } // 生成完成后 distEditing 已清空，再点保存不重复生成
  const item = {
    id: distEditing.id || '',
    name: $('gd-name').value.trim(),
    enabled: $('gd-en').value === '1',
    pools: distEditing.pools || [],
  };
  if (!item.name) { toast('给它起个名字（谁在用），日后好停用', false); return; }
  const isNew = !item.id;
  if (isNew && (S.data?.proxy?.dist || []).some((x) => (x.name || '').trim() === item.name)) {
    toast('已有同名接入密钥，换一个名字，避免生成重复的密钥', false);
    return;
  }
  // 生成分发 Key = 把额度使用权交出去一张，首次先确认风险（与启动反代共用同一次确认）
  if (isNew && !await ensureProxyConsent()) return;
  distSaving = true;
  const save = $('gd-save');
  const oldText = save.textContent;
  save.disabled = true;
  save.textContent = isNew ? '生成中…' : '保存中…';
  try {
    const r = await invoke('action', { payload: { action: isNew ? 'proxy_dist_create' : 'proxy_dist_update', item } });
    if (!r.ok) { toast(r.msg, false); return; }
    if (isNew) {
      const key = (r.msg.match(/ac-[0-9a-f]{32}/) || [''])[0];
      // 生成完不直接关窗：把完整 key 摆在窗里，自动复制一次，等她确认后再关。
      // 关掉后这把 key 就收进「接入密钥」表，随时能再复制。
      const out = $('gd-out');
      clear(out);
      out.hidden = false;
      out.appendChild(el('div', { class: 'gd-outkey' },
        el('code', { class: 'mono' }, key || r.msg)));
      out.appendChild(el('div', { class: 'muted', style: 'margin-top:4px' },
        '已自动复制到剪贴板。这把密钥已保存进「接入密钥」表，关窗后随时能再复制。'));
      const acts = el('div', { class: 'px-actions', style: 'margin-top:8px' });
      if (key) {
        acts.appendChild(btn('复制并关闭', 'primary sm', async () => {
          try { await navigator.clipboard.writeText(key); } catch (e) { /* 已经复制过一次，失败不拦 */ }
          closeDistModal();
          toast('已保存进接入密钥表');
          load();
        }, '再复制一次完整密钥并关闭窗口'));
      }
      acts.appendChild(btn('完成', key ? '' : 'primary sm', () => {
        closeDistModal();
        load();
      }, '关闭窗口，密钥已在列表里'));
      out.appendChild(acts);
      if (key) {
        try {
          await navigator.clipboard.writeText(key);
        } catch (e) {
          toast('自动复制失败，点「复制并关闭」再试', false);
        }
      }
      distEditing = null; // 防止再点「保存」重复生成
      load();
    } else {
      closeDistModal();
      toast('已保存接入密钥');
      load();
    }
  } finally {
    distSaving = false;
    save.disabled = false;
    save.textContent = oldText;
  }
}

/* ---------------- 密钥管理：站点 → 多个 key 两级结构 ---------------- */
function kindChip(kind) {
  return chip(kind === 'relay' ? '中转' : kind === 'local' ? '本地' : '官网', kind || 'official');
}
function expChip(k) {
  if (k.days_left == null) return chip('未填', '');
  if (k.days_left < 0) return chip('已过期', 'expired');
  return chip(`${k.days_left} 天`, k.days_left <= 30 ? 'soon' : '');
}
/* 站点额度的一句话：剩 X / 共 Y；只填了一半就只显示那一半 */
function siteQuotaTxt(p) {
  const l = p.left, t = p.total;
  if (l == null && t == null) return '';
  if (l == null) return `共 ${nfmt(t)}`;
  if (t == null) return `剩 ${nfmt(l)}`;
  return `剩 ${nfmt(l)} / 共 ${nfmt(t)}`;
}

/* 整张列表每次都是推倒重建：clear() 一执行，滚动容器的 scrollHeight 当场塌掉，
   scrollTop 被浏览器夹回 0——点开下面那张卡就跳回页顶，轮询一次也跳一次。
   所以重建前记住位置，重建后原样放回去（侧栏 renderNav 同一套做法）。 */
/* ---------------- 站点内批量管理（2026-10-17） ----------------
   她原话："我不仅要批量删除，我更需要的是在每一个站点内部的批量修改，
   这个批量修改包括批量删除和其他操作，类似于淘宝管理购物车……
   可以批量勾选，可以一键全选，可以删除，可以移动，可以进行单个 key 可以进行的一切操作。"

   所以这里不是又开一个弹窗，而是直接在站点表格上加勾选列：
   表头一个全选框（只管这个站点），勾上之后页面顶部浮一条操作条，
   单个 key 能做的（修改用途 / 改截止日 / 批量测试 / 复制 / 删除）在这里都能对一批做，
   另外多一个「移到其他站点」——那是单个 key 做不到的。 */
function keySel() {
  if (!S.keySel) S.keySel = new Set();
  return S.keySel;
}
function keySelSig(siteId, keyId) { return `${siteId}|${keyId}`; }
function keySelIds() {
  return [...keySel()].map((x) => {
    const i = x.indexOf('|');
    return { site: x.slice(0, i), id: x.slice(i + 1) };
  });
}
function keySelToggle(sig, on) {
  const sel = keySel();
  if (on) sel.add(sig); else sel.delete(sig);
  // 勾一条会多出/少掉顶部那条批量操作条，整表高度会变——必须走 renderKeys 的护栏，
  // 直接 renderKeyList 是裸奔（就是"勾一下复选框整页往上错"的来路）
  renderKeys(S.data);
}
function keySelClear() { keySel().clear(); renderKeys(S.data); }

/* 站点内批量操作条：勾了东西才出现，钉在内容区顶部（滚动时也看得见） */
function keySelBar(sites) {
  const ids = keySelIds();
  if (!ids.length) return null;
  const inOneSite = new Set(ids.map((x) => x.site)).size === 1;
  const selSite = inOneSite ? ids[0].site : '';
  const others = (sites || []).filter((p) => p.id !== selSite);
  const bar = el('div', { class: 'kselbar' });
  bar.appendChild(el('span', { class: 'ksel-n' }, `已选 ${ids.length} 条`));
  bar.appendChild(el('span', { class: 'sp' }));

  // 表格里勾好的这批直接带进「批量编辑」弹窗：勾选动作不该因为换了入口就白做
  bar.appendChild(btn('批量编辑', 'sm', () => openKeyEdit([...keySel()]),
    '把勾选的这几条一起带进批量编辑（一屏改多项，不用一项点一次）'));

  bar.appendChild(btn('修改名称', 'sm', async () => {
    const v = await askText('给勾选的这些密钥统一设一个名称（列表里就按这个名字认人）。留空则清掉名称。',
      '', { title: `批量修改名称 · ${ids.length} 条`, okText: '应用' });
    if (v === null) return;
    const r = await invoke('action', { payload: { action: 'key_batch_update', ids, patch: { label: v } } });
    toast(r.msg, r.ok);
    if (r.ok) { keySelClear(); await load(); }
  }, '统一改「名称」这一列（单个密钥的编辑框里那一项）'));

  bar.appendChild(btn('修改来源', 'sm', async () => {
    const v = await askText('给勾选的这些密钥统一设一个来源（如 官方申请 / 群里分享）。留空则清掉来源。',
      '', { title: `批量修改来源 · ${ids.length} 条`, okText: '应用' });
    if (v === null) return;
    const r = await invoke('action', { payload: { action: 'key_batch_update', ids, patch: { source: v } } });
    toast(r.msg, r.ok);
    if (r.ok) { keySelClear(); await load(); }
  }, '统一改「来源」这一列'));

  bar.appendChild(btn('修改截止日期', 'sm', async () => {
    const v = await askText('统一设截止日期，格式 2026-12-31。留空表示未填。',
      '', { title: `批量修改截止日期 · ${ids.length} 条`, okText: '应用' });
    if (v === null) return;
    if (v && !/^\d{4}-\d{2}-\d{2}$/.test(v.trim())) { toast('格式不对，要 2026-12-31 这样', false); return; }
    const r = await invoke('action', { payload: { action: 'key_batch_update', ids, patch: { expires_on: v.trim() } } });
    toast(r.msg, r.ok);
    if (r.ok) { keySelClear(); await load(); }
  }, '统一改截止日期（临期提醒按它算）'));

  const testBtn = btn('检查目录', 'sm', async () => {
    // 站点不通时一条要等 10 秒：期间把按钮变成进度条，别让人以为又卡死了
    testBtn.disabled = true;
    let okN = 0, badN = 0;
    for (let i = 0; i < ids.length; i++) {
      testBtn.textContent = `测试 ${i + 1}/${ids.length}`;
      const r = await invoke('action', { payload: { action: 'key_test', site: ids[i].site, id: ids[i].id } })
        .catch(() => ({ ok: false }));
      if (r && r.ok) okN += 1; else badN += 1;
    }
    testBtn.textContent = '检查目录';
    testBtn.disabled = false;
    toast(`目录检查：${okN} 条可读取${badN ? `，${badN} 条未读到` : ''}（不代表实际调用成功）`, badN === 0);
    keySelClear();
    await load();
  }, '仅检查所选密钥能否读取模型目录，不作为连通检测或可调用结论');
  bar.appendChild(testBtn);

  bar.appendChild(btn('复制', 'sm', async () => {
    const lines = [];
    for (const x of ids) {
      const full = await invoke('get_key_plain', { site: x.site, id: x.id }).catch(() => '');
      if (full) lines.push(full);
    }
    if (!lines.length) { toast('一条原文都没读到', false); return; }
    try {
      await navigator.clipboard.writeText(lines.join('\n'));
      toast(`已复制 ${lines.length} 条 Key 原文（一行一条）`);
    } catch (e) { toast(`复制失败：${e}`, false); }
  }, '把勾选的 Key 原文按行复制到剪贴板'));

  // 移动：目标站下拉。只对"同一个站点里的勾选"给这个入口——
  // 跨站混选时目标站本身就没意义，不如先让她在站内挪。
  if (inOneSite && others.length) {
    const sel = el('select', { class: 'ksel-target', title: '要挪到哪个站点' });
    sel.appendChild(el('option', { value: '' }, '选择站点'));
    for (const p of others) sel.appendChild(el('option', { value: p.id }, p.name || '未命名站点'));
    bar.appendChild(sel);
    bar.appendChild(btn('移动', 'sm', async () => {
      if (!sel.value) { toast('先在下拉里选目标站点', false); return; }
      const target = others.find((p) => p.id === sel.value);
      const yes = await askConfirm(
        `把勾选的 ${ids.length} 条密钥从「${sites.find((p) => p.id === selSite)?.name || '当前站点'}」`
        + `挪到「${target?.name || '目标站点'}」？\n\n`
        + '原站点里会删掉这几条，目标站点里按原 id 追加（反代与接入记的账不断）。',
        { title: '批量移动 key' });
      if (!yes) return;
      const r = await invoke('action', { payload: { action: 'key_batch_move', ids, target: sel.value } });
      toast(r.msg, r.ok);
      if (r.ok) { keySelClear(); await load(); }
    }, '挪到另一个站点（单个密钥做不到的那件事）'));
  }

  bar.appendChild(btn('删除', 'danger sm', async () => {
    const yes = await askConfirm(
      `删除勾选的 ${ids.length} 条密钥。\n正在用这些密钥的程序会立刻失败，删除后无法恢复。`,
      { danger: true, okText: '删除', title: `批量删除 · ${ids.length} 条` });
    if (!yes) return;
    const r = await invoke('action', { payload: { action: 'key_delete_batch', ids } });
    toast(r.msg, r.ok);
    if (r.ok) { keySelClear(); await load(); }
  }, '删掉勾选的这几条'));

  bar.appendChild(btn('取消', 'sm', () => keySelClear(), '取消勾选'));
  return bar;
}

/* ---------------- 拖拽排序（照侧导菜单那套 pointer 拖拽，2026-10-29 重做） ----------------
   ⠿ 手柄 pointerdown 抓起 → 幽灵标签跟手 + 落点上下沿画 accent 线 → 松手
   **先改本地数组立刻重绘**（拖过去就呆在那，不回原位等接口回包），
   再后台落盘 site_reorder / key_reorder（失败才提示并回读真数据）。
   早先的 HTML5 拖拽在 WebView 里跟手性差：松手后原元素要等一轮 IPC 才挪窝。 */
function dragDot(title) {
  // 六点 SVG（同侧导菜单手柄）：别用 ⠿ 盲文文字——表格列是等宽字体，
  // 缺这个字形会退化成"…"，而且字形在悬停高亮框里是偏的
  const d = el('span', { class: 'dragdot', title: title || '按住拖动排序' });
  d.innerHTML = MENU_ICONS.dots;
  return d;
}

/* item 是被拖容器（站点卡 / key 行），ghostText 是跟手幽灵标签上的字。
   hitTest(落点元素, 事件) 返回 {el, before} 或 null（无效落点）；
   applyDrop(落点) 里自己改数据 + 立即重绘 + 后台落盘。 */
function startSortDrag(e, item, ghostText, hitTest, applyDrop) {
  if (e.button !== 0) return;
  e.preventDefault();
  e.stopPropagation();
  S.keyDrag = true;   // 拖拽中掐掉 4 秒轮询重建，不然表整块被 clear，拖到一半就没了
  item.classList.add('dragging');
  const ghost = el('div', { class: 'se-ghost' }, ghostText);
  document.body.appendChild(ghost);
  const clear = () => {
    document.querySelectorAll('#keysites .drop-before, #keysites .drop-after')
      .forEach((n) => n.classList.remove('drop-before', 'drop-after'));
  };
  let target = null;
  const move = (ev) => {
    ghost.style.left = `${ev.clientX + 16}px`;
    ghost.style.top = `${ev.clientY - 30}px`;
    clear();
    target = null;
    // elementsFromPoint（复数）：页面可能有引导遮罩之类的覆盖层压在最上面，
    // 单数的 elementFromPoint 会被它挡住，落点判定全废——从整摞元素里找落点容器
    const stack = document.elementsFromPoint(ev.clientX, ev.clientY);
    const hit = stack.map((n) => (n.closest ? n.closest('[data-sdgt]') : null)).find(Boolean) || null;
    if (!hit) return;
    const t = hitTest(hit, ev);
    if (!t) return;
    target = t;
    t.el.classList.toggle('drop-before', t.before);
    t.el.classList.toggle('drop-after', !t.before);
  };
  const up = () => {
    document.removeEventListener('pointermove', move, true);
    document.removeEventListener('pointerup', up, true);
    document.removeEventListener('pointercancel', up, true);
    clear();
    ghost.remove();
    item.classList.remove('dragging');
    S.keyDrag = false;
    if (target) applyDrop(target);
  };
  document.addEventListener('pointermove', move, true);
  document.addEventListener('pointerup', up, true);
  document.addEventListener('pointercancel', up, true);
}

/* ---------------- 订阅套餐（coding plan） ----------------
   百炼 Token Plan / 龙猫 Token 资源包 / 云知声 U Plan：
   左栏目录切换 + 右栏详情，进度条统一按「剩余比例」展示，支持自动同步与临期提醒。 */
let planEditing = null;   // 正在编辑的那份（null = 新建）
let planSel = '';         // 当前选中：'' = 自动选第一份，'all' = 全部概览，其余为 plan.id
let planAutoSyncLock = false;
const planLastAutoTry = new Map();
/* 正在手动刷新的套餐 id：刷新期间①按钮变「读取中…」并禁用（连点不再各走一遍），
   ②整页轮询跳过这一页的重建——否则 4 秒一次的清空重建会把按下与抬起之间的那次
   点击吃掉（和向导页 2026-11 修过的是同一个坑）。 */
const planBusy = new Set();
/* 指针正按在套餐页里时也不重建：4 秒轮询的清空重建若落在 mousedown 与 mouseup 之间，
   click 根本不会派发到按钮上——那一下 planBusy 还没置位，光靠它拦不住（2026-12-01 评审）。 */
let planPress = false;
document.addEventListener('pointerdown', (e) => {
  planPress = !!e.target?.closest?.('#view-plans');
}, true);
for (const ev of ['pointerup', 'pointercancel', 'blur']) {
  window.addEventListener(ev, () => { planPress = false; }, true);
}
/* 套餐页这会儿能不能重建：手动刷新在飞、或指针正按着，都先别动 DOM。 */
function plansRenderable() { return !planBusy.size && !planPress; }

/* 手动刷新一份套餐：互斥 + 读取中态 + 看门狗 + 完成后取新快照。
   看门狗：后端最坏 8 秒连接 + 20 秒请求，但 DNS 没有 deadline（httpclient.rs 自述），
   invoke 理论上可能永不返回；到点先放行按钮与页面，别让整页卡死在「读取中」。 */
const PLAN_FETCH_WATCHDOG_MS = 35000;
async function refreshPlan(p, refreshBtn) {
  if (planBusy.has(p.id)) return;
  planBusy.add(p.id);
  // 手动刷过就登记时刻：自动同步别紧接着再抓同一份，两路并发会有一路被快照校验丢成假失败
  planLastAutoTry.set(p.id, Date.now());
  const setLabel = (t) => { if (refreshBtn?.lastChild) refreshBtn.lastChild.nodeValue = t; };
  const release = () => {
    planBusy.delete(p.id);
    if (refreshBtn) refreshBtn.disabled = false;
    setLabel('刷新额度');
  };
  if (refreshBtn) refreshBtn.disabled = true;
  setLabel('读取中…');
  const watchdog = setTimeout(release, PLAN_FETCH_WATCHDOG_MS);
  try {
    await run('plan_fetch', { id: p.id });
  } finally {
    clearTimeout(watchdog);
    release();
    // run() 里的 load() 可能复用了刷新前发出的在途请求（去重），拿到旧快照；
    // 等它落地后再强制取一趟新的，保证成功后界面一定是新数。
    await load(true, true);
  }
}

const planUnitText = (u) => (u === 'tokens' ? 'Token' : u === 'credits' ? '积分' : (u || ''));
/* token 用「万」：826.73 万 比 8,267,300 直观 */
function planAmount(v, unit) {
  const n = Number(v);
  if (v === null || v === undefined || v === '' || !Number.isFinite(n)) return '—';
  if (unit === 'tokens' && Math.abs(n) >= 10000) {
    return `${(n / 10000).toFixed(2).replace(/\.?0+$/, '')} 万`;
  }
  return nfmt(n);
}
function planLeftText(expires) {
  const ms = globalThis.ExpiryAlerts.expiry(expires)?.date.getTime();
  if (!Number.isFinite(ms)) return '';
  const left = ms - Date.now();
  if (left <= 0) return '已到期';
  const mins = Math.floor(left / 60000);
  if (mins < 60) return '剩不到 1 小时';
  const h = Math.floor(left / 3600000);
  const d = Math.floor(h / 24);
  return d >= 1 ? `剩 ${d} 天 ${h % 24} 小时` : `剩 ${h} 小时`;
}

/* 模型名太长，拆两行显示：主名（LongCat-2.6）+ 版本标记（Flash-Preview）。
   规则：按最后一个 '-' 切。没有 '-' 或切完主名为空就整串当主名，不拆。 */
function modelMain(id) {
  const s = String(id || '');
  const i = s.lastIndexOf('-');
  return i > 0 ? s.slice(0, i) : s;
}
function modelSuffix(id) {
  const s = String(id || '');
  const i = s.lastIndexOf('-');
  return i > 0 ? s.slice(i + 1) : '';
}

function planCard(p) {
  const ICONS = {
    brand: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="2.2" y="3" width="11.6" height="10" rx="2"/><path d="M5 7h6M5 9.8h3.6"/></svg>',
    refresh: '<svg class="btn-ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M13.5 8a5.5 5.5 0 1 1-1.4-3.7"/><path d="M13.5 2.5v2.8h-2.8"/></svg>',
    edit: '<svg class="btn-ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M11.2 2.8l2 2-7.4 7.4H3.8v-2l7.4-7.4Z"/></svg>',
    trash: '<svg class="btn-ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 4.5h10M6 4.5V3h4v1.5M5 4.5l.6 8.2h4.8l.6-8.2"/></svg>',
    packs: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 2.2 13.4 5 8 7.8 2.6 5 8 2.2Z"/><path d="M2.6 8 8 10.8 13.4 8"/><path d="M2.6 11 8 13.8 13.4 11"/></svg>',
    clock: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="5.6"/><path d="M8 4.8v3.4l2.2 1.4"/></svg>',
    calendar: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="2.4" y="3.2" width="11.2" height="10.4" rx="1.8"/><path d="M2.4 6.5h11.2M5.5 2v2.2M10.5 2v2.2"/></svg>',
    gift: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="2.6" y="6.8" width="10.8" height="6.8" rx="1.2"/><path d="M2 5h12v1.8H2zM8 5v8.6"/></svg>',
  };
  const svgBox = (cls, name) => {
    const s = el('span', { class: cls, 'aria-hidden': 'true' });
    s.innerHTML = ICONS[name] || '';
    return s;
  };
  const iconBtn = (iconName, label, cls, onClick, tip) => {
    const b = btn(label, cls, onClick, tip);
    if (b && typeof b.prepend === 'function' && ICONS[iconName]) {
      const ico = el('span', { 'aria-hidden': 'true' });
      ico.innerHTML = ICONS[iconName];
      if (ico.firstChild) b.prepend(ico.firstChild);
    }
    return b;
  };
  const packLabel = (raw) => {
    const map = { FREE_PACK: '免费资源包', PAID_PACK: '付费资源包', GIFT_PACK: '赠送资源包' };
    return map[raw] || raw || '资源包';
  };
  const tierLabel = (raw) => {
    const k = String(raw || '').trim().toUpperCase();
    const map = { FREE: '免费版', 'U-FREE': '免费版', PRO: '专业版', PLUS: '增强版', TEAM: '团队版' };
    return map[k] || raw || '';
  };

  const unit = p.unit || 'tokens';
  const pctUsed = p.pct_used;
  const hasPct = Number.isFinite(pctUsed);
  const pctLeft = hasPct ? Math.max(0, Math.min(100, 100 - pctUsed)) : null;
  const src = p.source || {};
  const stale = p.stale === true;
  const windows = p.uplan;
  const weekly = !!windows || src.url === 'https://maas.unisound.com/manager/u-plan/subscription/current';

  const tierTxt = tierLabel(windows?.tier);
  const isRelay = src.kind === 'relay';
  const fwLabel = (S.data?.plans?.frameworks || []).find((f) => f.id === src.framework)?.label || '';
  const statusBadge = src.last_error
    ? el('span', { class: 'plan-badge danger', title: src.last_error }, '同步失败')
    : stale
      ? el('span', { class: 'plan-badge warn' }, '待同步')
      : isRelay
        // 中转站不叫「自动同步」：它没有定时额度接口，只有每天一次的签到
        ? el('span', { class: 'plan-badge ok' }, fwLabel || '中转站')
        : src.kind === 'web'
          ? el('span', { class: 'plan-badge ok' }, '自动同步')
          : el('span', { class: 'plan-badge' }, '手工登记');

  // 中转站没有令牌时，按钮显示「登录」：取到令牌并读数成功才算已登录
  // 「是否已登录」：光有令牌指针不算——令牌可能早就过期了（短期令牌）。
  // 以「上次读数成功」为准：读过且没报错，才算真的连上了。
  // `has_token` 是后端 stats 白名单里新加的布尔（`token_ref` 本身不外传）。
  // 之前写 `!!src.token_ref` 永远是 false —— 卡片因此永远显示「登录」。
  const relayReady = isRelay && !!src.has_token && !src.last_error && (src.last_ok || 0) > 0;
  // 站方暂停签到（OmniAi 2026-12-24 实测：status.data.enabled=false，页面当天写「签到暂时关闭」）。
  // 旧笔记没有 checkin_enabled 字段时退回看 checkin_note 的开头，兼容升级前的台账。
  const relayPaused = relayReady && src.checkin_signed_today !== true
    && (src.checkin_enabled === false || /^签到暂时关闭/.test(src.checkin_note || ''));
  // 点击后当场给反馈：按钮禁用 + 文字变「读取中…」，互斥与看门狗都在 refreshPlan 里。
  const refreshBtn = (src.kind === 'web' || isRelay)
    ? iconBtn('refresh', planBusy.has(p.id) ? '读取中…' : '刷新额度', 'sm',
        () => refreshPlan(p, refreshBtn),
        isRelay ? '重新读一次这个中转站的签到状态与余额' : '立即按已保存的接口与 Cookie 同步一次')
    : null;
  // 正在刷新的那份：重建后也要保持禁用，否则她能在同一个请求在飞时再点一次
  if (refreshBtn && planBusy.has(p.id)) refreshBtn.disabled = true;
  // 中转站签到：领完回读，领到才报成功
  const relayClaimBtn = isRelay
    ? btn(
        // 三个状态各说各的：等登录 → 给了明确入口；已登录 → 签到；未登录 → 登录
        relayWaiting(src.url || '') ? '我已登录，继续' : (relayReady ? '签到' : '登录'),
        relayWaiting(src.url || '') ? 'sm primary' : 'sm',
        async (ev) => {
        if (!relayReady) {
          // 未登录：走统一的页面级流程（轮询不依赖弹窗，关了弹窗也照样自动完成）
          const base = src.url || '';
          if (!base) { toast('这份套餐没填站点地址，先编辑一下', false); return; }
          // 「我已登录，继续」= 立刻推进一次，不等轮询那一拍
          // 「登录」= 允许导航登录窗（manual=true）；
          // 「我已登录，继续」= 她已经登完了，只需要**读**，别再抢窗口（manual=false）。
          await relayAdvance(base, p.id, { manual: !relayWaiting(base) });
          return;
        }
        const b = ev.currentTarget;
        b.disabled = true;
        const r = await invoke('action', { payload: { action: 'relay_claim', id: p.id } });
        b.disabled = false;
        toast(r.ok ? (r.message || '已签到') : (r.error || '签到失败'), !!r.ok);
        await load();
      },
        relayReady ? '立刻在这个中转站签一次到' : '在登录窗口里登录该站点后，点这里继续'
      )
    : null;
  // 站方暂停签到：禁用按钮说「签到暂停」，点不出那个注定被拒的请求；恢复后自动回到「签到」。
  if (relayClaimBtn && relayPaused) {
    relayClaimBtn.textContent = '签到暂停';
    relayClaimBtn.disabled = true;
    relayClaimBtn.classList.remove('primary');
    relayClaimBtn.title = '站方暂时关闭了签到（站内显示「签到暂时关闭」），恢复后再来签；现在不会发领取请求';
  }
  // 中转站：「打开窗口」——她想直接看官网页面时不用去别处找
  // （2026-12-14 原话：「既然都已经在订阅套餐这显示了，那至少也应该有一个打开窗口」）
  const relayOpenBtn = isRelay
    ? btn('打开窗口', 'sm', async () => {
        const r = await invoke('action', { payload: { action: 'relay_login_open', id: p.id } })
          .catch((e) => ({ ok: false, msg: String(e) }));
        if (!r.ok) toast(r.msg || r.error || '打不开窗口', false);
      }, '在共享会话窗里打开这个中转站（已登录直接进站点页）')
    : null;

  const acts = el('div', { class: 'planacts' },
    relayOpenBtn,
    refreshBtn,
    relayClaimBtn,
    // 共享会话罐入口：登录一次留在驾驶舱自己的会话里，刷新自动带 cookie，不再手抄
    src.kind === 'web'
      ? btn('登录会话', 'sm', () => run('plans_login_open', { id: p.id }),
        '在驾驶舱自己的共享会话窗里登录一次；之后刷新自动带会话，不用手抄 Cookie')
      : null,
    // 中转站已登录：留一个「重新登录」入口（令牌过期、换了账号时用）
    isRelay && relayReady
      ? btn('重新登录', 'sm', () => relayAdvance(src.url || '', p.id, { manual: true }),
          '重新在这个站登录一次，登录状态与访问令牌都会自动更新')
      : null,
    iconBtn('edit', '编辑', 'sm', () => openPlanModal(p), '编辑套餐信息与同步设置'),
    iconBtn('trash', '删除', 'sm danger', async () => {
      if (await askConfirm(`删除「${p.product || '套餐'}」后，这份额度不再参与临期提醒。\n账号与密钥都不受影响。`,
        { danger: true, okText: '删除', title: '删除套餐' })) {
        run('plan_delete', { id: p.id });
      }
    }, '只删这一份套餐记录'));

  const head = el('div', { class: 'planhead' },
    svgBox('plan-brand-ico', 'brand'),
    el('div', { class: 'planhead-title' },
      el('b', {}, p.product || '套餐'),
      p.name ? el('span', { class: 'kv' }, `· ${p.name}`) : null,
      tierTxt ? el('span', { class: 'plan-badge' }, tierTxt) : null,
      p.account ? el('span', { class: 'plan-badge' }, p.account) : null,
      statusBadge),
    acts);

  const pctCls = pctLeft == null ? '' : pctLeft <= 15 ? ' low' : pctLeft <= 35 ? ' warn' : ' ok';
  const big = el('div', { class: 'planbig' },
    el('div', { class: 'planbig-main' },
      el('span', { class: 'kv' }, weekly ? '本周剩余' : '当前剩余'),
      el('span', { class: 'planleft' }, planAmount(p.left, unit)),
      el('span', { class: 'planunit' }, planUnitText(unit)),
      p.total != null ? el('span', { class: 'kv' }, `/ 共 ${planAmount(p.total, unit)}`) : null),
    pctLeft != null ? el('span', { class: `planbig-pct${pctCls}` }, `剩余 ${pctTxt(pctLeft)}`) : null);

  const bar = pctLeft != null && !weekly
    ? el('div', { class: `bar${pctCls}`, role: 'meter',
        aria: { label: '剩余额度比例', valuemin: 0, valuemax: 100, valuenow: pctLeft },
        title: `剩余 ${pctTxt(pctLeft)} · 已用 ${planAmount(p.used, unit)} / 共 ${planAmount(p.total, unit)}` },
        el('i', { style: `width:${pctLeft}%` }))
    : null;

  const meta = [];
  if (windows) {
    if (windows.points_available === false || ['BANNED', 'EXPIRED'].includes(windows.status)) {
      meta.push('积分当前不可用');
    }
    if (windows.status === 'RETRYING') meta.push('续费重试中');
  }
  // 当前这一期：resource_id 是 'uplan-weekly'（历史留档的笔在 archived_packs 里，不算在内）。
  const weekPack = weekly && p.packs?.find(pk => pk.resource_id === 'uplan-weekly');
  const expiry = p.expires_on || weekPack?.expires_on;
  if (expiry) meta.push(`有效期至 ${expiry}`);
  const cd = expiry ? planLeftText(expiry) : '';
  if (cd) meta.push(cd);
  if (p.voided) meta.push(`已作废 ${planAmount(p.voided, unit)}`);
  if (src.kind === 'web') meta.push(src.last_ok
    ? `上次同步 ${new Date(src.last_ok * 1000).toLocaleString()}` : '尚未同步');
  // 中转站：签到是**独立信息**，不该混进余额里当"剩余/总共"
  // （318/2086 那种写法用户看不懂，2026-12-14）。这里单独一句话说清。
  // 签到没读到时 checkin_note 是报错文本（「签到状态未读到：…」），不能混进
  // 灰色的普通 meta 里当附注；单独抽出来用红色提示（2026-12-22 老师：怎么是灰色）。
  const checkinFailed = isRelay && (!!src.checkin_error || /^签到状态未读到/.test(src.checkin_note || ''));
  const checkinErrText = checkinFailed
    ? (src.checkin_note || `签到状态未读到：${src.checkin_error}`) : '';
  if (isRelay) {
    if (src.checkin_note && !checkinFailed) meta.push(src.checkin_note);
    if (src.last_ok) meta.push(`上次同步 ${new Date(src.last_ok * 1000).toLocaleString()}`);
  }

  const hero = el('div', { class: 'plan-hero' },
    big, bar,
    el('div', { class: 'planmeta' },
      checkinErrText ? el('span', { class: 'planmeta-err' }, checkinErrText) : null,
      meta.length ? el('span', {}, meta.join(' · ')) : null,
      src.last_error ? el('span', { class: 'planmeta-err' }, `同步失败：${src.last_error}`) : null));

  // 厂商已不再返回、留了档的那几笔（多半是用光被删的）：单独一块，
  // 不混进「资源包明细」——那一栏的语义是"厂商这一轮给的包"。
  const archivedPacks = p.archived_packs || [];
  const packsList = (p.packs || []).filter(pk => pk !== weekPack);
  let packsSec = null;
  if (packsList.length) {
    const packs = el('div', { class: 'planpacks' });
    for (const pk of packsList) {
      const left = pk.expired ? `剩 ${planAmount(pk.left, unit)}（已作废）` : `剩 ${planAmount(pk.left, unit)}`;
      packs.appendChild(el('div', { class: `planpack${pk.expired ? ' dead' : ''}` },
        el('span', { class: 'ppname', title: pk.label || '' }, packLabel(pk.label)),
        el('span', { class: 'ppnum' }, `${left} ${planUnitText(unit)} / 共 ${planAmount(pk.total, unit)}`),
        el('span', { class: 'ppexp' }, pk.expires_on ? `到期 ${pk.expires_on}` : '到期 未给出')));
    }
    packsSec = el('div', { class: 'plan-section' },
      el('div', { class: 'plan-sec-head' }, svgBox('', 'packs'), el('span', {}, `资源包明细（${packsList.length} 笔）`)),
      packs);
  }

  // 历史留档：厂商不再返回的那些笔。写清楚是"历史记录"，
  // 别让它跟"已作废"混为一谈——用户要知道自己那笔额度去哪了。
  const archivedSec = archivedPacks.length
    ? el('div', { class: 'plan-section' },
        el('div', { class: 'plan-sec-head' }, svgBox('', 'clock'),
          el('span', {}, `历史留档（${archivedPacks.length} 笔）`),
          el('span', { class: 'kv', style: 'margin-left:auto' }, '厂商已不再返回，数字是最后一次读到的')),
        el('div', { class: 'planpacks' }, ...archivedPacks.map(pk => {
          const left = pk.left > 0 ? `剩 ${planAmount(pk.left, unit)}` : '已用完';
          return el('div', { class: 'planpack archived',
              title: pk.note || '厂商不再返回这一笔；数字是最后一次从厂商读到的' },
            el('span', { class: 'ppname', title: pk.label || '' }, packLabel(pk.label)),
            el('span', { class: 'ppnum' }, `${left} ${planUnitText(unit)} / 共 ${planAmount(pk.total, unit)}`),
            el('span', { class: 'ppexp' }, pk.expires_on ? `周期截至 ${pk.expires_on}` : '周期 未给出'));
        })))
    : null;

  // ── 补满式签到的额度面板 ────────────────────────────────────────
  // 站方页面（openminds /claim/）把额度拆成三段：每日额度剩余 / 今天可领 / 永久额度。
  // 这里照那个样子自己画（2026-12-16 老师：「这么大空间呢，自己画一个类似的不行吗」）。
  // 只有 `source.topup` 存在（即 claim-page 框架）才画，别的中转站是固定发放、没有目标额。
  const topup = src.topup;
  let topupSec = null;
  if (topup && typeof topup === 'object') {
    const num = (v, d = 2) => (Number.isFinite(Number(v)) ? Number(v).toLocaleString('zh-CN', { maximumFractionDigits: d }) : '—');
    const target = Number(topup.target_usd) || 0;
    const avail = Number(topup.available) || 0;
    const balance = Number(topup.balance) || 0;
    const bonus = Number(topup.bonus_left) || 0;
    const usedToday = Number(topup.used_today) || 0;
    // 每日额度这一段：**当前持有的**每日额度 = 目标额 − 今天还能领的。
    //   （站方是"补满制"：昨天剩多少就领到多少，今天可领 = 目标 − 已持有。）
    // ⚠ 别写成 `target - (target - avail)`——那等于 avail，把「还剩多少」说成了「还能领多少」。
    //   2026-12-20 实测：目标 200 / 可领 0（已满）/ 已用 0，
    //   错误写法显示「每日额度剩余 0」，而同一块下面写着「总余额 400 = 每日额度 200」——自相矛盾。
    const dailyLeft = Math.max(0, target - avail);
    const pct = (v, t) => (t > 0 ? Math.max(0, Math.min(100, (100 * v) / t)) : 0);
    const isFull = topup.is_full === true;
    const signedToday = src.checkin_signed_today === true;

    const seg = (label, value, hint, cls) => el('div', { class: `tp-seg${cls ? ' ' + cls : ''}` },
      el('div', { class: 'tp-label' }, label),
      el('div', { class: 'tp-value' }, value),
      hint ? el('div', { class: 'tp-hint' }, hint) : null);

    const stateLine = signedToday
      ? `今天已领 ${num(topup.claimed_amount)} · 昨天剩 ${num(topup.prev_amount)}`
      : isFull
        ? '余额已满：用掉一些之后才能再领'
        : `今天可补 ${num(avail)}`;

    topupSec = el('div', { class: 'plan-section topup' },
      el('div', { class: 'plan-sec-head' }, svgBox('', 'gift'),
        el('span', {}, '每日额度（补满式）'),
        el('span', { class: 'kv', style: 'margin-left:auto' }, stateLine)),
      el('div', { class: 'tp-grid' },
        seg('每日额度剩余', num(dailyLeft),
          `目标 ${num(target)} · 今天已用 ${num(usedToday)}`),
        seg('今天可领', num(avail),
          signedToday ? '今天这份已到手' : (isFull ? '已满，不能再领' : '补到目标额为止'),
          isFull ? 'full' : (signedToday ? 'done' : 'go')),
        seg('永久额度', num(bonus),
          bonus > 0 ? '邀请/福利码所得，不过期' : '暂无（邀请或用福利码可得）')),
      // 每日额度进度条：已补上多少
      // 直接复用套餐主条那套 .bar 组件（同一份 CSS、同样的分档色），
      // 不再另立一个 .tp-bar —— 两条并存时必须是**同一条**进度条，不能是"长得像的另一条"。
      // 分档跟 .bar 一致：越接近补满越绿，差得远就降级成琥珀 / 红。
      (() => {
        const filled = pct(target - avail, target);
        const cls = filled <= 15 ? ' low' : filled <= 35 ? ' warn' : ' ok';
        return el('div', { class: 'tp-bar-wrap' },
          el('div', { class: `bar${cls}`, role: 'meter',
            aria: { label: '每日额度已补比例', valuemin: 0, valuemax: 100, valuenow: Math.round(filled) },
            title: `已补 ${num(target - avail)} / 目标 ${num(target)}` },
            el('i', { style: `width:${filled}%` })),
          el('div', { class: 'tp-bar-txt' },
            el('span', { class: `planbig-pct${cls.trim() ? ' ' + cls.trim() : ''}` }, `已补 ${pctTxt(filled)}`),
            el('span', {},
              `总余额 ${num(balance)} = 每日额度 ${num(target - avail)} + 永久额度 ${num(bonus)}`
              + (Number(topup.next_usd) > 0 ? ` · 下次目标 ${num(topup.next_usd)}` : ''))));
      })(),
      // 邀请奖励：站方页面上也在同一块，顺手带上
      (Number(topup.rewards && topup.rewards.usd) > 0 || topup.invite_enabled)
        ? el('div', { class: 'tp-extra' },
            Number(topup.rewards && topup.rewards.usd) > 0
              ? el('span', {}, `邀请奖励待领 ${num(topup.rewards.usd)}（${num(topup.rewards.count, 0)} 位）`)
              : null,
            topup.invite_enabled ? el('span', {}, `邀请返利 ${num(topup.invite_usd)} / 位`) : null)
        : null);
  }

  // ── 免费模型每日额度（龙猫 LongCat-2.6-Flash-Preview 活动）───────────
  // 官网「用量管理」页上这是和 Token 资源包并排的另一块账：按模型给、每日 0 点重置、
  // 不结转、没有到期日。所以**不混进资源包明细**，也不参与上面的余额合计——
  // 那块说的是"买了/送了多少、还剩多少"，这块说的是"今天还能用多少"。
  const freeModel = p.free_model;
  let freeSec = null;
  if (freeModel && typeof freeModel === 'object') {
    const models = Array.isArray(freeModel.models) ? freeModel.models : [];
    const granted = freeModel.granted === true;
    const err = (freeModel.error || '').trim();
    const isStale = freeModel.stale === true;
    const rows = [];
    for (const m of models) {
      const total = Number(m.total);
      const left = Number(m.left);
      const used = Number(m.used);
      const pct = Number.isFinite(total) && total > 0 && Number.isFinite(left)
        ? Math.max(0, Math.min(100, (100 * left) / total)) : null;
      const cls = pct == null ? ' ok' : pct <= 15 ? ' low' : pct <= 35 ? ' warn' : ' ok';
      const exhausted = Number.isFinite(left) && left <= 0;
      rows.push(el('div', { class: 'fm-row' },
        el('div', { class: 'fm-head' },
          // 模型名拆成「主名」+「版本后缀」两段：LongCat-2.6-Flash-Preview 整串有 24 个字符，
          // 单行在 240px 里必然被截成「LongCat-2.6-Flash-Pr…」——那样等于没显示。
          // 主名一行、后缀一行（后缀本来就是这个模型的版本标记，单独一行也读得通）。
          el('b', { class: 'fm-model', title: m.id || '' },
            el('span', { class: 'fm-model-main' }, modelMain(m.id)),
            modelSuffix(m.id) ? el('span', { class: 'fm-model-tag' }, modelSuffix(m.id)) : null),
          // badge 只放百分比数字：模型名本来就长，
          // 再挂「剩余 」两个字就必然把名字挤成省略号
          el('span', { class: `plan-badge${exhausted ? ' danger' : ' ok'}`, title: exhausted ? '今日已用尽' : '今日剩余' },
            exhausted ? '已用尽' : (pct != null ? pctTxt(pct) : '已开通'))),
        el('div', { class: 'fm-main' },
          el('span', { class: 'kv' }, '今日剩余'),
          el('span', { class: 'planleft' }, planAmount(m.left, unit)),
          el('span', { class: 'planunit' }, planUnitText(unit)),
          el('span', { class: 'fm-total' }, `/ 共 ${planAmount(m.total, unit)}`)),
        pct != null
          ? el('div', { class: `bar${cls}`, role: 'meter',
              aria: { label: '免费模型今日剩余比例', valuemin: 0, valuemax: 100, valuenow: Math.round(pct) },
              title: `今日剩余 ${pctTxt(pct)} · 已用 ${planAmount(m.used, unit)} / 共 ${planAmount(m.total, unit)}` },
              el('i', { style: `width:${pct}%` }))
          : null,
        el('div', { class: 'fm-hint', title: '每天 0 点重置，用不完当天清零，不结转到第二天' },
          exhausted
            ? '今天这 500 万已用完，明天 0 点重新发放'
            : `已消耗 ${planAmount(m.used, unit)} ${planUnitText(unit)} · 用不完当天清零`)));
    }
    // 状态行：正常情况下讲清"每天重置"，读不到时讲清"这是上次的数"。
    // 用短句（「每日 0 点重置」）而不是站方那句「每日北京时间 00:00 重置」——
    // 后者在这个宽度下会被省略成「每日北京时间 …」，等于没说。完整说法进 tooltip。
    const resetFull = freeModel.reset || '每日北京时间 00:00 重置';
    const stateLine = err
      ? (isStale ? '读不到，下面是上次读到的' : '暂时读不到')
      : !granted
        ? (freeModel.note || '该账号未开通免费模型额度')
        : '每日 0 点重置';
    freeSec = el('div', { class: 'plan-section free-model' },
      el('div', { class: 'plan-sec-head' }, svgBox('', 'gift'),
        el('span', { class: 'fm-title' }, '免费模型每日额度'),
        el('span', { class: 'fm-reset', title: err || resetFull }, stateLine)),
      rows.length
        ? el('div', { class: 'fm-list' }, ...rows)
        : el('span', { class: 'kv' }, err ? `读取失败：${err}` : '接口未返回免费模型额度'));
  }

  return el('div', { class: 'panel plan' },
    head, hero,
    topupSec,
    freeSec,
    weekly ? uPlanDetails(p, weekPack, { svgBox }) : null,
    packsSec,
    archivedSec);
}

function uPlanDetails(plan, weekPack, helpers = {}) {
  const svgBox = helpers.svgBox || ((cls) => el('span', { class: cls }));
  const data = plan.uplan || {};
  // 「已到期」只认**当前这一期**：周期重置后 status 可能还留着上期的 EXPIRED，
  // 但接口给的 periodEnd 已经是新的一期了——那就不是到期，是换了周期。
  const expired = !!weekPack?.expired
    || (data.status === 'EXPIRED' && !weekPack?.archived && !weekPack?.gone);
  const count = value => Number.isFinite(value)
    ? value.toLocaleString('zh-CN', { maximumFractionDigits: 2 }) : '—';
  const ratio = (left, total) => Number.isFinite(left) && Number.isFinite(total) && total > 0
    ? Math.max(0, Math.min(100, 100 * left / total)) : null;
  function usageMeter(remainingPercent) {
    if (remainingPercent == null) return null;
    const cls = remainingPercent <= 15 ? ' low' : remainingPercent <= 35 ? ' warn' : ' ok';
    return el('div', { class: `bar uplan-meter${cls}`, title: `剩余 ${pctTxt(remainingPercent)}`,
      role: 'meter', aria: { label: '剩余额度', valuemin: 0, valuemax: 100, valuenow: remainingPercent } },
      el('i', { style: `width:${remainingPercent}%` }));
  }
  function windowRow(iconName, title, left, total, reset, inactive) {
    const percent = inactive ? 100 : ratio(left, total);
    const resetText = reset === '即将重置' ? '读取时即将重置' : `距重置 ${reset}`;
    return el('div', { class: 'uplan-window' },
      el('div', { class: 'uplan-rowhead' },
        el('b', {}, svgBox('', iconName), el('span', {}, title)),
        el('span', {}, percent == null ? '比例未知' : `剩余 ${pctTxt(percent)}`)),
      usageMeter(percent),
      el('div', { class: 'kv' }, inactive ? '5 小时窗口尚未开启，下次调用时开启' :
        [`${count(left)} / ${count(total)} 积分`, reset ? resetText : ''].filter(Boolean).join(' · ')));
  }
  const windowsBox = el('div', { class: 'uplan-windows' },
    windowRow('clock', '5 小时限额', data.five_hour_left, data.five_hour_limit, data.five_hour_reset,
      data.five_hour_inactive || data.five_hour_unlimited),
    windowRow('calendar', '每周限额', weekPack?.left ?? plan.left, weekPack?.total ?? plan.total, data.weekly_reset, false));

  const giftsSec = el('div', { class: 'plan-section' },
    el('div', { class: 'plan-sec-head' }, svgBox('', 'gift'), el('span', {}, '赠送模型额度')));

  if (!Array.isArray(data.gifts) || !data.gifts.length) {
    giftsSec.appendChild(el('span', { class: 'kv' }, !Object.hasOwn(data, 'gifts')
      ? '点「刷新额度」更新模型额度' : data.gifts === null ? '接口未返回模型额度' : '本次订阅未列出赠送额度'));
  } else {
    const types = { 'u2-radimed': '医疗行业模型', 'u2-asr': '语音识别模型', 'u2-tts': '语音合成模型',
      'u2-ocr': '通用视觉理解', 'u2-ocr-med': '医疗视觉理解' };
    const order = Object.keys(types);
    const rank = model => { const i = order.indexOf(model.toLowerCase()); return i < 0 ? order.length : i; };
    const rows = [...data.gifts].sort((a, b) => rank(a.model) - rank(b.model));
    const body = el('tbody', {});
    for (const gift of rows) {
      const left = gift.display_left || count(gift.left);
      const amount = `剩 ${left} ${gift.unit} / 共 ${count(gift.total)} ${gift.unit}`;
      body.appendChild(el('tr', {},
        el('th', { scope: 'row' }, el('span', { class: 'uplan-model-id' }, gift.model)),
        el('td', {}, types[gift.model.toLowerCase()] || '其他模型'),
        el('td', {}, amount, usageMeter(ratio(gift.left, gift.total)))));
    }
    giftsSec.appendChild(el('table', { class: 'uplan-gifts' }, el('thead', {}, el('tr', {},
      ...['模型标识', '模型类型', '剩余额度'].map(label => el('th', { scope: 'col' }, label)))), body));
  }

  // 历史周期留档：U Plan 的积分按周期重置，接口只给当前这一期。
  // 用户明确要求保留历史（2026-12-01），所以上一期/上上期都留在这儿可查。
  const history = plan.archived_packs || [];
  const historySec = history.length
    ? el('div', { class: 'plan-section' },
        el('div', { class: 'plan-sec-head' }, svgBox('', 'clock'), el('span', {}, `历史周期（${history.length} 笔）`)),
        el('div', { class: 'planpacks' }, ...history.map(pk => el('div', {
            class: 'planpack archived',
            title: pk.note || '这一期的数已经无法从接口读到，这里留的是最后一次读到的值',
          },
          el('span', { class: 'ppname' }, '上一周期积分'),
          el('span', { class: 'ppnum' },
            `共 ${count(pk.total)} 积分${Number.isFinite(pk.used) ? ` · 已用 ${count(pk.used)}` : ''}`),
          el('span', { class: 'ppexp' }, pk.expires_on ? `周期截至 ${pk.expires_on}` : '周期 未给出')))))
    : null;

  return el('div', { class: 'uplan-details' },
    expired ? el('b', { class: 'planmeta-err' }, '订阅已到期 · 以下为上次同步的历史额度') : null,
    windowsBox,
    giftsSec,
    historySec);
}

async function autoSyncPlans(plans) {
  if (planAutoSyncLock) return;
  const now = Date.now();
  const due = (plans || []).filter((p) => {
    if (p.source?.kind !== 'web') return false;
    if (planBusy.has(p.id)) return false;   // 正在手动刷新的别再抓一遍，免得并发假失败
    const lastOkMs = (p.source?.last_ok || 0) * 1000;
    const lastTryMs = planLastAutoTry.get(p.id) || 0;
    // 超过 2 分钟没读过，且本次会话 90 秒内没尝试过，进入页面时自动刷新
    return (now - lastOkMs > 120000) && (now - lastTryMs > 90000);
  });
  if (!due.length) return;
  planAutoSyncLock = true;
  const pill = $('plans-sync-state');
  const t0 = Date.now();
  if (pill) { pill.textContent = `自动同步中 (${due.length})…`; pill.hidden = false; }
  try {
    // 并行发起，不要一个接一个等：单份套餐实测只要 0.2~0.4 秒，
    // 串行两趟就是两倍等待，看着像"卡住不动"（2026-12-01 实测）。
    await Promise.all(due.map(async (p) => {
      planLastAutoTry.set(p.id, Date.now());
      try { await invoke('action', { payload: { action: 'plan_fetch', id: p.id } }); } catch {}
    }));
    await load();
  } finally {
    planAutoSyncLock = false;
    if (pill) pill.hidden = true;
    const secs = ((Date.now() - t0) / 1000).toFixed(1);
    if (secs >= 1) console.info(`[plans] 自动同步 ${due.length} 份，用了 ${secs} 秒`);
  }
}

function renderPlans(d) {
  const host = $('plans-body');
  const nav = $('plans-nav');
  const foot = $('plans-nav-foot');
  if (!host) return;
  const view = (d && d.plans) || {};
  const plans = view.plans || [];
  $('plans-count').textContent = plans.length ? `${plans.length} 份` : '';
  syncPlanPresets(view.presets || []);

  if (nav) {
    nav.textContent = '';
    const makeNavItem = (id, title, sub, dotCls, icoHtml, draggable) => {
      const b = el('button', { type: 'button', class: 'plans-nav-item',
        'aria-current': planSel === id ? 'true' : 'false' });
      const ico = el('span', { class: 'plans-nav-ico', 'aria-hidden': 'true' });
      ico.innerHTML = icoHtml;
      const txt = el('span', { class: 'plans-nav-txt' },
        el('span', { class: 'plans-nav-title' }, title),
        el('span', { class: 'plans-nav-sub' }, sub));
      // append(null) 会把字符串 "null" 当真插进按钮——左侧每一项右侧无故多一个
      // 「null」（2026-12-01 截图实测）。有圆点才追加，没有就什么都不加。
      b.append(ico, txt);
      if (dotCls) b.append(el('span', { class: `plans-nav-dot ${dotCls}` }));
      // ⚠ 这里不能只判 `plansRenderable()`：它把 `planBusy` 也算进去了，
      // 于是任何一份在刷新（按钮变「读取中…」）的 35 秒里，**点左侧任何一项都没反应**
      // （2026-12-14 用户实测：「刷新额度的过程中不能随意切换到其他站，点左侧目录没有反应」）。
      // 刷新在飞不该妨碍她切页：`planPress` 才是在防那个真问题（4 秒重建吃掉未抬起的点击）。
      b.addEventListener('click', () => { planSel = id; if (!planPress) renderPlans(S.data); });
      const li = el('li', {}, b);
      if (draggable) {
        // 「全部套餐概览」是固定的第一项，不可拖；其余套餐项可拖动改顺序
        // （2026-12-16 老师：「除了第一个全部套餐概览，把他们都改成可拖动改变顺序的」）。
        li.draggable = true;
        li.classList.add('drag');
        li.title = '按住拖动可调整顺序';
        li.addEventListener('dragstart', (ev) => {
          planDragId = id;
          li.classList.add('dragging');
          if (ev.dataTransfer) {
            ev.dataTransfer.effectAllowed = 'move';
            ev.dataTransfer.setData('text/plain', id);
          }
        });
        li.addEventListener('dragend', () => {
          planDragId = null;
          li.classList.remove('dragging');
          nav.querySelectorAll('li.drag').forEach(x => x.classList.remove('over-above', 'over-below'));
        });
        li.addEventListener('dragover', (ev) => {
          if (!planDragId || planDragId === id) return;
          ev.preventDefault();
          if (ev.dataTransfer) ev.dataTransfer.dropEffect = 'move';
          const r = li.getBoundingClientRect();
          const above = ev.clientY < r.top + r.height / 2;
          li.classList.toggle('over-above', above);
          li.classList.toggle('over-below', !above);
        });
        li.addEventListener('dragleave', () => li.classList.remove('over-above', 'over-below'));
        li.addEventListener('drop', (ev) => {
          ev.preventDefault();
          const from = planDragId;
          const above = li.classList.contains('over-above');
          li.classList.remove('over-above', 'over-below');
          if (!from || from === id) return;
          const ids = plans.map(p => p.id);
          const cur = planOrder(ids);
          const rest = cur.filter(x => x !== from);
          const at = rest.indexOf(id);
          rest.splice(above ? at : at + 1, 0, from);
          savePlanOrder(rest);
          renderPlans(S.data);
        });
      }
      return li;
    };
    const ICO_ALL = '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5"><rect x="2.2" y="2.2" width="4.8" height="4.8" rx="1"/><rect x="9" y="2.2" width="4.8" height="4.8" rx="1"/><rect x="2.2" y="9" width="4.8" height="4.8" rx="1"/><rect x="9" y="9" width="4.8" height="4.8" rx="1"/></svg>';
    const ICO_PLAN = '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"><rect x="2.2" y="3" width="11.6" height="10" rx="2"/><path d="M5 7h6M5 9.8h3.6"/></svg>';

    if (!planSel || (planSel !== 'all' && !plans.some(p => p.id === planSel))) {
      planSel = plans.length ? plans[0].id : 'all';
    }
    if (plans.length > 1) {
      // 概览项固定第一、不可拖（draggable=false）
      nav.appendChild(makeNavItem('all', '全部套餐概览', `共 ${plans.length} 份订阅`, '', ICO_ALL, false));
    }
    // 按用户拖出来的顺序渲染；没存过就按原来的顺序
    const byId = new Map(plans.map(p => [p.id, p]));
    for (const id of planOrder(plans.map(p => p.id))) {
      const p = byId.get(id);
      if (!p) continue;
      const unit = p.unit || 'tokens';
      const sub = `${planAmount(p.left, unit)} ${planUnitText(unit)}`;
      const dot = p.source?.last_error ? 'err' : p.stale ? 'warn' : p.source?.kind === 'web' ? '' : 'muted';
      nav.appendChild(makeNavItem(p.id, p.product || '套餐', sub, dot, ICO_PLAN, true));
    }
  }
  if (foot) {
    const mins = d?.settings?.quota?.auto_fetch_min ?? 30;
    const webCount = plans.filter(p => p.source?.kind === 'web').length;
    foot.textContent = '';
    foot.append(
      el('b', {}, webCount ? `自动同步已开启（${webCount} 份）` : '暂无联网同步套餐'),
      el('span', {}, webCount ? `进入页面自动刷新，后台每 ${mins} 分钟检查一次` : '可在「编辑 → 自动同步设置」中配置'));
  }

  host.textContent = '';
  if (!plans.length) {
    host.className = 'plans single';
    host.appendChild(el('div', { class: 'panel' },
      el('p', {}, '还没有登记任何套餐。'),
      el('p', { class: 'kv' }, '支持阿里云百炼 Token Plan、LongCat 龙猫、云知声 U Plan 等账号级订阅额度，自动同步并参与临期提醒。'),
      el('div', { class: 'ctlrow', style: 'margin-top:8px' },
        btn('＋ 登记套餐', 'primary sm', () => openPlanModal(null)))));
    return;
  }

  // 概览页用紧凑卡片（一行两个、单击跳转）；单个套餐页用完整卡片。
  // 原来两种情况都铺 `planCard`——概览和详情一样大、一样多，等于没有概览。
  if (planSel === 'all') {
    host.className = 'plans overview';
    // 顺序跟左侧目录一致（用户拖过的话）
    const byId = new Map(plans.map(p => [p.id, p]));
    for (const id of planOrder(plans.map(p => p.id))) {
      const p = byId.get(id);
      if (p) host.appendChild(planTile(p));
    }
  } else {
    const shown = plans.filter(p => p.id === planSel);
    host.className = shown.length === 1 ? 'plans single' : 'plans';
    for (const p of shown) host.appendChild(planCard(p));
  }
  autoSyncPlans(plans);
}

function syncPlanPresets(presets) {
  const sel = $('p-preset');
  if (sel && sel.dataset.ready !== '1') {
    for (const pre of presets) {
      sel.appendChild(el('option', { value: pre.id }, pre.product || pre.id));
    }
    sel.dataset.ready = '1';
  }
  // 中转站站点类型：默认「自动识别」——她不该需要知道 Sub2API 和 New API 的区别。
  // 列表是给「自动认不出」时的人工出口，所以要全（取自后端 relay::FRAMEWORKS）。
  const fsel = $('p-framework');
  if (fsel && fsel.dataset.ready !== '1') {
    const fws = S.data?.plans?.frameworks || [];
    for (const fw of fws) {
      fsel.appendChild(el('option', { value: fw.id, title: fw.note || '' }, fw.label || fw.id));
    }
    fsel.dataset.ready = '1';
  }
}

/* 概览页的紧凑卡片（2026-12-16 老师：「概览页既然都叫概览了，就应该显示的简略一些，
   信息密度大一些啊…应该像 Agent 页面的实例卡片一样，一行两个卡片，只显示一部分必要内容，
   单击卡片跳转对应套餐页面」）。

   原来概览是把每个 `planCard(p)` 原样铺一遍——和详情页一样大、一样多，那就没有概览的意义了。
   这里只留：产品名 / 类型 / 剩余额度 / 进度条 / 一行状态，单击整张卡片进详情页。
   详情页（`planCard`）一个字没动。 */
function planTile(p) {
  const unit = p.unit || 'tokens';
  const src = p.source || {};
  const stale = p.stale === true;
  const isRelay = src.kind === 'relay';
  const hasPct = Number.isFinite(p.pct_used);
  const pctLeft = hasPct ? Math.max(0, Math.min(100, 100 - p.pct_used)) : null;
  const pctCls = pctLeft == null ? '' : pctLeft <= 15 ? ' low' : pctLeft <= 35 ? ' warn' : ' ok';

  const fwLabel = (S.data?.plans?.frameworks || []).find((f) => f.id === src.framework)?.label || '';
  const kindTxt = src.last_error
    ? '同步失败'
    : stale
      ? '待同步'
      : isRelay
        ? (fwLabel || '中转站')
        : src.kind === 'web'
          ? '自动同步'
          : '手工登记';
  const kindCls = src.last_error ? 'danger' : stale ? 'warn' : (isRelay || src.kind === 'web') ? 'ok' : '';

  // 一行状态：只讲最要紧的那一句
  const bits = [];
  if (src.last_error) {
    bits.push(el('span', { class: 'pt-err', title: src.last_error }, '读不到'));
  } else if (src.last_ok) {
    bits.push(el('span', {}, `同步于 ${new Date(src.last_ok * 1000).toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit' })}`));
  } else {
    bits.push(el('span', {}, '尚未同步'));
  }
  const packs = Array.isArray(p.packs) ? p.packs.length : 0;
  if (packs) bits.push(el('span', {}, `${packs} 笔包`));
  // 补满式：概览里也要能一眼看出「满了」还是「还能领」
  if (src.topup && typeof src.topup === 'object') {
    bits.push(el('span', { class: src.topup.is_full ? 'pt-full' : 'pt-go' },
      src.topup.is_full ? '余额已满' : `可补 ${planAmount(src.topup.available, 'usd')}`));
  }

  const tile = el('button', {
    type: 'button', class: `plan-tile${src.last_error ? ' err' : ''}`,
    title: `打开「${p.product || '套餐'}」详情`,
  },
    el('div', { class: 'pt-head' },
      el('span', { class: 'pt-name' }, p.product || '套餐'),
      el('span', { class: `plan-badge ${kindCls}` }, kindTxt)),
    el('div', { class: 'pt-main' },
      el('span', { class: 'pt-left' }, planAmount(p.left, unit)),
      el('span', { class: 'pt-unit' }, planUnitText(unit)),
      p.total != null ? el('span', { class: 'pt-total' }, `/ ${planAmount(p.total, unit)}`) : null,
      pctLeft != null ? el('span', { class: `pt-pct${pctCls}` }, `${Math.round(pctLeft)}%`) : null),
    pctLeft != null
      ? el('div', { class: `bar${pctCls}`, role: 'meter',
          aria: { label: '剩余额度比例', valuemin: 0, valuemax: 100, valuenow: Math.round(pctLeft) } },
          el('i', { style: `width:${pctLeft}%` }))
      : null,
    el('div', { class: 'pt-meta' }, ...bits));

  // 单击整张卡片 → 跳到对应套餐页（和点左侧目录同一套）
  tile.addEventListener('click', () => { planSel = p.id; if (!planPress) renderPlans(S.data); });
  return tile;
}

function planPackRow(pk = {}) {
  const row = el('div', { class: 'pkrow' });
  row.dataset.resourceId = pk.resource_id || '';
  const fmtNum = (v) => {
    if (v == null || v === '') return '';
    const n = Number(v);
    if (!Number.isFinite(n)) return String(v);
    return Number.isInteger(n) ? String(n) : String(Math.round(n * 100) / 100);
  };
  const field = (cls, key, ph, value) => {
    const inp = el('input', { class: cls, placeholder: ph, autocomplete: 'off', spellcheck: 'false' });
    inp.value = value == null ? '' : String(value);
    inp.dataset.k = key;
    return inp;
  };
  row.append(
    field('pk-name', 'label', '名称（如 赠送 500 万）', pk.label),
    field('num', 'total', '总额', fmtNum(pk.total)),
    field('num', 'used', '已用', fmtNum(pk.used)),
    field('num', 'left', '自动', fmtNum(pk.left)),
    field('pk-exp', 'expires_on', '2026-12-01 23:59', pk.expires_on));
  row.appendChild(btn('×', 'sm', () => row.remove(), '删掉这一笔'));
  return row;
}

function collectPlanPacks() {
  return [...$('p-packs').querySelectorAll('.pkrow')].map((row) => {
    const get = (k) => row.querySelector(`[data-k="${k}"]`)?.value.trim() || '';
    const numOf = (k) => {
      const v = get(k);
      if (v === '') return null;
      const n = Number(v.replace(/,/g, ''));
      return Number.isFinite(n) ? n : null;
    };
    return { resource_id: row.dataset.resourceId || null, label: get('label'), total: numOf('total'), used: numOf('used'),
      left: numOf('left'), expires_on: get('expires_on') };
  }).filter((p) => p.label || p.total != null || p.left != null);
}

function setPlanModalTab(tab) {
  const basic = tab !== 'sync';
  $('pm-tab-basic')?.setAttribute('aria-selected', basic ? 'true' : 'false');
  $('pm-tab-sync')?.setAttribute('aria-selected', basic ? 'false' : 'true');
  if ($('pm-pane-basic')) $('pm-pane-basic').hidden = !basic;
  if ($('pm-pane-sync')) $('pm-pane-sync').hidden = basic;
}

function openPlanModal(p) {
  planEditing = p || null;
  $('pm-title').textContent = p ? `编辑套餐 · ${p.product || ''}${p.name ? ' / ' + p.name : ''}` : '登记套餐';
  $('p-product').value = p?.product || '';
  $('p-account').value = p?.account || '';
  $('p-name').value = p?.name || '';
  $('p-unit').value = p?.unit || 'tokens';
  $('p-note').value = p?.note || '';
  const src = p?.source || {};
  $('p-kind').value = src.kind === 'web' ? 'web' : (src.kind === 'relay' ? 'relay' : 'manual');
  $('p-url').value = src.url || '';
  // 中转站：地址回填到 p-base，框架回选到 p-framework
  if ($('p-base')) $('p-base').value = src.kind === 'relay' ? (src.url || '') : '';
  if ($('p-framework')) {
    // 已登录的站把识别出的框架回填（便于核对）；未登录的留空 = 自动识别
    const fw = src.framework || '';
    $('p-framework').value = fw;
  }
  if ($('p-relay-adv-box')) $('p-relay-adv-box').hidden = true;
  if ($('p-token')) {
    $('p-token').value = '';
    $('p-token').placeholder = src.has_token ? '已保存（留空表示不改）' : '登录后点「取令牌」自动填';
  }
  planSyncKind();
  $('p-method').value = src.method === 'post' ? 'post' : 'get';
  $('p-body').value = src.body || '';
  $('p-cookie').value = '';
  $('p-cookie').placeholder = src.has_cookie ? '已保存（留空表示不改）' : '只存本机加密保管箱';
  $('p-headers').value = typeof src.headers === 'string' ? src.headers : JSON.stringify(src.headers || '', null, 0).replace(/^""$/, '');
  $('p-map').value = src.map && Object.keys(src.map).length ? JSON.stringify(src.map, null, 2) : '';
  const host = $('p-packs');
  host.textContent = '';
  const packs = (p?.packs || []).length ? p.packs : [{}];
  for (const pk of packs) host.appendChild(planPackRow(pk));
  setPlanModalTab('basic');
  $('pmodal').hidden = false;
  $('p-product').focus();
  planSyncKind();
}
function closePlanModal() {
  $('pmodal').hidden = true;
  planEditing = null;
}
/* 手工登记那条路不需要接口、Cookie、映射：选手工就把它们灰掉，省得以为没填全 */
/* ─── 中转站登录：页面级轮询 ─────────────────────────────────────────
 *
 * 为什么放在模块级而不是弹窗里：用户点「登录」后要去**另一个窗口**登录，
 * 驾驶舱那个弹窗她很可能关掉（或者被登录窗挡住）。轮询要是跟着弹窗走，
 * 一关就死，登录完回来什么都不发生 —— 这就是 2026-12-13 她说的
 * 「登进去了根本没有什么点继续的地方」。
 *
 * 所以轮询挂在这里，只看「还有哪些站在等登录」，跟弹窗开关无关；
 * 登录完成就自动跑完后面几步并刷新页面数据。
 */
// 只有一个站能处于「等待登录」：三个站共用同一个登录窗，
// 同时等三个必然互相把窗口抢走（用户看到的就是窗口在站点间反复跳）。
let relayWait = null;        // { base, planId } 或 null
let relayPollTimer = null;
let relayPollTicks = 0;      // 连续推进次数，到上限就停
let relayPollBusy = false;   // 上一拍还没回来就别再起一拍（请求最长 20 秒，4 秒轮询会重叠）
let relayLastToast = { msg: '', at: 0 };

const RELAY_POLL_MS = 4000;
const RELAY_POLL_MAX = 45;   // 45 × 4s = 3 分钟，够她慢慢登录

function relayWaiting(base) {
  return !!relayWait && relayWait.base === base;
}

function relayStopWait() {
  relayWait = null;
  relayPollTicks = 0;
  if (relayPollTimer) {
    clearInterval(relayPollTimer);
    relayPollTimer = null;
  }
}

/* 同一条提示 8 秒内只弹一次：轮询出错时否则会几秒一条，把屏幕糊满
   （用户 2026-12-14：「一直在弹这个…没完没了了」）。
   成功类的提示（ok=true）不去重，那是她需要看见的结果。 */
function relayToast(msg, ok) {
  if (!msg) return;
  if (!ok) {
    const now = Date.now();
    if (relayLastToast.msg === msg && now - relayLastToast.at < 8000) return;
    relayLastToast = { msg, at: now };
  }
  toast(msg, ok);
}

/**
 * 推进一步。
 * opts.manual=true 只在「用户亲手点了登录」时传：那是**唯一**允许导航登录窗的路径。
 * 轮询永远 manual=false，只读取、不抢窗口。
 */
async function relayAdvance(base, planId, opts = {}) {
  const manual = !!opts.manual;
  const r = await invoke('action', {
    payload: { action: 'relay_setup', id: planId || '', base, manual },
  }).catch((e) => ({ ok: false, error: String(e) }));

  const p = r.progress || {};
  const msg = r.ok ? (p.message || '') : (r.error || r.msg || '登录失败');

  if (r.ok && r.need_login) {
    // 挂进等待表（顶掉之前那个站）。重画让按钮变成「我已登录，继续」。
    const changed = !relayWaiting(base);
    relayWait = { base, planId: planId || '' };
    ensureRelayPoller();
    if (changed) setTimeout(() => render(), 0);
  } else {
    relayStopWait();
    // 完成/失败都要把按钮刷回正常态
    setTimeout(() => render(), 0);
  }

  if (!opts.silent) {
    relayHint(msg);
    // 手动点的时候，即使 need_login 也要说一句"窗口开了"
    relayToast(msg || (r.ok ? '登录成功' : '登录失败'), !!r.ok);
  }

  if (r.ok && !r.need_login) {
    await load();
    if (planId) {
      const fresh = (S.data?.plans?.plans || []).find((x) => x.id === planId);
      if (fresh) planEditing = fresh;
    }
    render();
  }
  return r;
}

function ensureRelayPoller() {
  if (relayPollTimer || !relayWait) return;
  relayPollTicks = 0;
  relayPollTimer = setInterval(async () => {
    if (!relayWait) { relayStopWait(); return; }
    if (relayPollBusy) return;
    if (++relayPollTicks > RELAY_POLL_MAX) {
      // 等太久了：停手，别再每 4 秒戳一次。她可以随时点「我已登录，继续」重来。
      relayStopWait();
      relayToast('登录等待已超时：请点卡片上的「登录」重新试一次', false);
      render();
      return;
    }
    const { base, planId } = relayWait;
    relayPollBusy = true;
    let r = null;
    try {
      r = await relayAdvance(base, planId, { silent: true });
    } catch { r = null; } finally { relayPollBusy = false; }
    if (!r || !r.ok || !r.need_login) {
      // 成功或被判定失败：都从这里退出，不再空转
      if (r && r.ok && !r.need_login) {
        relayToast(r.progress?.message || '登录成功', true);
      }
      relayStopWait();
      render();
    }
  }, RELAY_POLL_MS);
}

function relayHint(text) {
  const n = $('p-relay-hint');
  if (n && text) n.textContent = text;
}

function planSyncKind() {
  const kind = $('p-kind').value;
  const web = kind === 'web';
  const relay = kind === 'relay';
  for (const id of ['p-url', 'p-method', 'p-body', 'p-cookie', 'p-headers', 'p-map', 'p-map-sample']) {
    const n = $(id);
    if (n) n.disabled = !web;
  }
  // web 的字段块与 relay 的字段块互斥：中转站只有一个「站点根地址」，没有
  // 「接口 URL / Cookie / 字段映射」那套手抄配置，混着显示只会让人两头填。
  const webBox = $('p-web-only');
  if (webBox) webBox.hidden = !web;
  const relayBox = $('p-relay-only');
  if (relayBox) relayBox.hidden = !relay;
  // 手动出口那块自己是一套 .fields，切换同步方式时要跟着收起来
  const advBox = $('p-relay-adv-box');
  if (advBox && !relay) {
    advBox.hidden = true;
    const b = $('p-relay-adv');
    if (b) { b.setAttribute('aria-expanded', 'false'); b.textContent = '登录不上？展开手动配置'; }
  }
  $('pm-fetch').disabled = !web && !relay;
}
function planItemFromForm() {
  const mapText = $('p-map').value.trim();
  let map = {};
  if (mapText) {
    try { map = JSON.parse(mapText); } catch { toast('字段映射不是合法 JSON', false); return null; }
  }
  const item = {
    id: planEditing?.id || '',
    base_updated: planEditing?.updated ?? null,
    product: $('p-product').value.trim(),
    account: $('p-account').value.trim(),
    name: $('p-name').value.trim(),
    unit: $('p-unit').value,
    note: $('p-note').value.trim(),
    owner: planEditing?.owner || { kind: '', id: '' },
    packs: collectPlanPacks(),
    source: {
      kind: $('p-kind').value,
      url: $('p-kind').value === 'relay' ? $('p-base').value.trim() : $('p-url').value.trim(),
      method: $('p-method').value,
      body: $('p-body').value.trim(),
      headers: $('p-headers').value.trim(),
      cookie_file: planEditing?.source?.cookie_file || '',
      map,
      period_end: planEditing?.source?.period_end || '',
    },
  };
  // 中转站：框架定死签到路径，令牌单独走保管箱（不放 cookie 栏）
  if (item.source.kind === 'relay') {
    // 站点类型可以留空 = 自动识别（默认）。留空也让存得进去：
    // 登录流程会自动识别框架，用户不必先了解这些。
    const fw = $('p-framework').value || '';
    item.source.framework = fw;
    const uid = planEditing?.source?.checkin_user_id || planEditing?.source?.checkin?.user_id || '';
    item.source.checkin = { enabled: true, framework: fw, user_id: uid };
    const tok = $('p-token').value.trim();
    if (tok) item.token = tok;
  }
  const cookie = $('p-cookie').value.trim();
  if (cookie) item.cookie = cookie;
  return item;
}
async function savePlan(fetchAfter) {
  const item = planItemFromForm();
  if (!item) return;
  const r = await invoke('action', { payload: { action: 'plan_save', item } });
  if (!r.ok) { toast(r.msg, false); return; }
  toast(r.msg, true);
  closePlanModal();
  await load();
  if (fetchAfter && r.id) await run('plan_fetch', { id: r.id });
}

/* 下一次 renderKeys 之后要落到哪个位置（元素 id，null 表示回页顶）。
   有明确目标时不能走 keepScroll——护栏会在下一帧把旧 scrollTop 还原，
   表现成"点了左菜单有时候跳、有时候弹回原处"（和她 2026-12-03 描述的一致）。
   所以跳转意图优先：先重建、再按目标对齐。 */
let keyJumpTo = null;

function renderKeys(d) {
  // 右栏自己滚（左菜单另算）。整表重建统一走护栏：先钉高度、再还位置
  const box = $('keysites')?.closest('.setbody');
  if (keyJumpTo !== null) {
    const target = keyJumpTo;
    keyJumpTo = null;
    renderKeyList(d);
    scrollKeyTo(target);
    return;
  }
  keepScroll(box, () => renderKeyList(d));
}

/* 只动右栏的 scrollTop。不用 scrollIntoView：它会把所有可滚动祖先一起滚，
   而且对 .setbody 的 padding 处理不一致，站点一多就偏一截。 */
function scrollKeyTo(id) {
  const box = $('keysites')?.closest('.setbody') || $('key-nav')?.closest('.setbody');
  if (!box) return;
  const t = id ? $(id) : null;
  if (!t) { box.scrollTop = 0; return; }
  const top = Math.max(0,
    t.getBoundingClientRect().top - box.getBoundingClientRect().top + box.scrollTop - 8);
  box.scrollTop = top;
  // 老版 WebView2 会在本任务结束后再夹一次滚动位置，下一帧复核
  requestAnimationFrame(() => {
    if (Math.abs(box.scrollTop - top) > 0.5) box.scrollTop = top;
  });
}

function renderKeyList(d) {
  const host = $('keysites');
  clear(host);
  let sites = d.keys || [];
  const totalKeys = sites.reduce((s, p) => s + (p.keys?.length || 0), 0);
  $('keys-count').textContent = sites.length
    ? `${sites.length} 个站点 · ${totalKeys} 个密钥`
    : '';
  if (S.keysSoonOnly) {
    sites = sites.map((p) => ({
      ...p,
      keys: (p.keys || []).filter((k) => k.days_left != null && k.days_left <= 30),
    })).filter((p) => p.keys.length);
  }
  if (!sites.length) {
    host.appendChild(el('div', { class: 'empty' },
      S.keysSoonOnly ? '没有 30 天内过期的 key'
        : '还没有站点。用「快速登记」把那段信息贴进来（截图也行）；想一条条填就点「＋ 添加站点」。'));
    renderKeyNav(d);
    return;
  }

  for (const p of sites) {
    const keys = p.keys || [];
    const box = el('section', {
      class: `panel site${S.keysOpen[p.id] ? ' open' : ''}`,
      id: `site-${p.id}`,          // 左菜单点站点名要能滚到它
      data: { sdgt: 'site', sid: p.id },   // 拖拽落点标记 + 落盘时要认这条卡是哪个站点
    });

    const flip = () => { S.keysOpen[p.id] = !S.keysOpen[p.id]; renderKeys(S.data); };
    const toggle = el('button', {
      class: 'sitetoggle', type: 'button',
      title: S.keysOpen[p.id] ? '收起' : '展开',
      aria: { expanded: String(!!S.keysOpen[p.id]) },
    }, el('span', { class: 'caret' }, S.keysOpen[p.id] ? '▾' : '▸'));
    // 只有这个箭头钮管展开/收起。整行可点曾经害得箭头点了没反应（被 head 的
    // closest('button') 拦掉），现在反过来：点名字要能选中复制，所以别处一律不接管。
    toggle.addEventListener('click', (e) => { e.stopPropagation(); flip(); });

    // 站点头：名字、类型、key 数、额度（额度挂在站点上，不是每个 key 一份）、操作
    // 最前面那个 ⠿ 是排序手柄：按住上下拖，松手落盘（site_reorder）
    const siteDot = dragDot('按住拖动，给站点排序');
    siteDot.addEventListener('pointerdown', (e) => {
      startSortDrag(e, box, p.name || '未命名站点',
        (hit, ev) => {
          if (hit === box || hit.dataset.sdgt !== 'site') return null;
          const rc = hit.getBoundingClientRect();
          return { el: hit, before: ev.clientY < rc.top + rc.height / 2 };
        },
        (t) => {
          const tid = t.el.dataset.sid;
          const sites = S.data.keys.slice();
          const from = sites.findIndex((x) => x.id === p.id);
          const to = sites.findIndex((x) => x.id === tid);
          if (from < 0 || to < 0 || from === to) return;
          const [moved] = sites.splice(from, 1);
          let at = sites.findIndex((x) => x.id === tid);
          if (!t.before) at += 1;
          sites.splice(at, 0, moved);
          S.data.keys = sites;
          renderKeys(S.data);   // 拖过去就呆在那，不回原位等接口
          invoke('action', { payload: { action: 'site_reorder', order: sites.map((x) => x.id) } })
            .then((r) => { if (!r.ok) { toast(r.msg, false); load(); } })
            .catch(() => { toast('保存顺序失败', false); load(); });
        });
    });
    const head = el('div', { class: 'sitehead' },
      siteDot,
      toggle,
      el('div', { class: 'sitename' },
        el('b', {}, p.name || '未命名站点'),
        kindChip(p.kind),
        el('span', { class: 'sitecount', title: '该站点下登记的密钥数量' }, `${keys.length} 个密钥`),
        (p.left != null || p.total != null)
          ? el('span', { class: 'sitecount', title: '站点额度（剩余 / 总额），在「修改站点」里填' }, siteQuotaTxt(p))
          : null,
        p.homepage ? el('a', { class: 'sitehome', href: p.homepage, target: '_blank', rel: 'noreferrer', title: p.homepage }, '主页') : null),
      el('span', { class: 'sp' }),
      btn('添加密钥', 'sm', () => openKeyModal(p, null),
        '再加一个密钥：名称、来源与截止日期各自一份；接入点用站点上的'),
      btn('修改站点', 'sm', () => openSiteModal(p), '修改站点名、类型、接入点（Base URL）与可用模型'),
      btn('删除', 'danger sm', async () => {
        if (await askConfirm(
          `删除站点「${p.name}」连同它下面 ${keys.length} 个密钥。\n删除后无法再查看或修改，正在用这些密钥的程序会失败。`,
          { danger: true, okText: '删除站点', title: '删除站点' })) {
          run('key_delete', { site: p.id });
        }
      }, '删除整个站点（含它下面所有 key）'));
    box.appendChild(head);

    // 双击标头空白处也能展开/收起（她 2026-10-29 要的）。按钮/主页链接/拖拽手柄/
    // 站点名文字除外：前几个是动作，名字留着单击选中复制
    head.addEventListener('dblclick', (e) => {
      if (e.target.closest('button, a, input, select, .dragdot, .sitename')) return;
      flip();
    });

    // 站点下的：接入点 + 模型清单 + key 表
    if (S.keysOpen[p.id]) {
      const info = siteInfo(p);
      if (info) box.appendChild(info);
      const tb = el('tbody');
      for (const k of keys) {
        tb.appendChild(keyRow(p, k));
      }
      box.appendChild(el('div', { class: 'tablewrap' },
        el('table', { class: 'tbl keys' },
          el('thead', {}, el('tr', {},
            el('th', { class: 'k-sel' }, (() => {
              // 表头全选：只管**这个站点**。混选跨站没有意义，也会让「移动」不知道往哪挪
              const all = keys.length > 0 && keys.every((k) => keySel().has(keySelSig(p.id, k.id)));
              const some = keys.some((k) => keySel().has(keySelSig(p.id, k.id)));
              const cb = el('input', { type: 'checkbox', class: 'ksel-cb' });
              cb.checked = all;
              cb.indeterminate = !all && some;
              cb.title = all ? '取消全选这个站点' : `全选这个站点的 ${keys.length} 条`;
              cb.addEventListener('change', () => {
                for (const k of keys) keySelToggle(keySelSig(p.id, k.id), cb.checked);
              });
              return cb;
            })()),
            el('th', { class: 'k-label' }, '名称'),
            el('th', { class: 'k-src' }, '来源'),
            el('th', { class: 'k-group' }, '分组'),
            el('th', { class: 'k-key' }, '密钥'),
            el('th', { class: 'k-exp' }, '截止日期'),
            el('th', { class: 'k-st' }, '测试'),
            el('th', { class: 'k-act' }, '操作'))),
          keys.length ? tb : null)));
      if (!keys.length) {
        box.appendChild(el('div', { class: 'empty' },
          '暂无密钥'));
      }
    }
    host.appendChild(box);
  }
  // 勾了 key 就把操作条钉在最上面（滚动时也看得见）。它必须在站点列表之后插，
  // 否则每次重绘都会把它挤到列表下面去。
  const bar = keySelBar(sites);
  if (bar) host.insertBefore(bar, host.firstChild);
  renderKeyNav(d);   // 左菜单的站点计数跟着列表一起更新
}

/* 站点的主要信息：接入点 + 可用模型。这两样挂在站点上（一个站常有
   OpenAI / Anthropic / DashScope 三种口，模型清单是全站共用的），
   key 表里就不再各占一列，免得六列挤成横向滚动。
   两样都没有时整块不渲染——空提示把卡片撑成一坨灰底，比没有还碍事。 */
function siteInfo(p) {
  const bases = (p.base_urls || []).filter((b) => String(b.url || '').trim());
  const models = String(p.models_list || '').split(/[,，\s]+/).filter(Boolean);
  if (!bases.length && !models.length && !(p.keys || []).length && !(p.key_groups || []).length) return null;

  const rows = el('div', { class: 'sibases' });
  for (const b of bases) {
    const fmt = b.format || 'openai';
    const label = (BASE_FMT.find((x) => x[0] === fmt) || [, fmt])[1] || fmt;
    rows.appendChild(el('div', { class: 'sirow' },
      // 格式 chip + 地址作为一组在剩余空间里居中（她 2026-10-28 点名往中间挪）
      el('span', { class: 'simain' },
        chip(label, 'fmt'),
        el('span', { class: 'url', title: b.url }, b.url)),
      btn('复制', 'plain sm', () => copyText(b.url), '复制这个接入点'),
      btn('连通检测', 'plain sm', () => keyTools.openProbe(p, { base: b }),
        '固定这个接入点，只选一把密钥和一个模型检测')));
  }

  const chips = el('div', { class: 'sichips' });
  // 模型清单默认收起只露 12 个：拉一次「获取模型」就 150+ 个 chip，撑得整卡一屏都看不下
  // （她 2026-10-28 要个收起按钮）。展开/收起记在 S.modelsOpen，会话内记忆，不落盘。
  const MODEL_PREVIEW = 12;
  if (!S.modelsOpen) S.modelsOpen = {};
  const showAll = !!S.modelsOpen[p.id];
  const visible = showAll ? models : models.slice(0, MODEL_PREVIEW);
  for (const m of visible) {
    const c = el('button', { type: 'button', class: 'chip', title: '点击复制模型名' }, m);
    c.addEventListener('click', () => copyText(m));
    chips.appendChild(c);
  }
  if (models.length > MODEL_PREVIEW) {
    if (!showAll) chips.appendChild(el('span', { class: 'muted' }, `+${models.length - MODEL_PREVIEW}`));
    chips.appendChild(btn(showAll ? '收起' : `展开全部 ${models.length}`, 'plain sm', () => {
      S.modelsOpen[p.id] = !showAll;
      renderKeys(S.data);   // 走护栏重绘，滚动位置不丢
    }, showAll ? '把模型清单收回去' : '展开这个站点的全部模型'));
  }

  return el('div', { class: 'siteinfo' },
    bases.length ? rows : null,
    el('div', { class: 'sigroup' },
      models.length
        ? el('span', { class: 'silab', title: '站点汇总目录，不代表每把密钥都有调用权限' }, `模型 ${models.length}`)
        : null,
      chips,
      // 「获取模型」跟在模型清单这一行的最右侧（她 2026-11-21 要求），
      // 不再单独占一整行，否则上方留一条空带。
      btn('分组管理', 'plain sm', () => keyTools.openGroupManager(p), '管理本站的分组：改名、写介绍、删除'),
      btn('获取模型', 'plain sm', () => keyTools.openModels(p), '选择分组中的一把密钥获取模型目录')));
}

/* 「只看临期」开关的唯一入口：状态和按钮高亮必须一起改，否则按钮亮着但列表是全量 */
function setKeysSoonOnly(on) {
  S.keysSoonOnly = !!on;
  $('btn-keys-expiring')?.classList.toggle('primary', S.keysSoonOnly);
}

/* API 页左菜单：站点一多，光靠滚动找太累。
   点了只负责「跳过去 + 换高亮」，不碰展开/收起——原来开着就开着，
   原来收着就收着（她 2026-12-03 明确要求；此前这里强写 S.keysOpen[p.id]=true，
   顺手把站点展开，跳转位置也跟着被撑开的内容带歪）。 */
function renderKeyNav(d) {
  const nav = $('key-nav');
  if (!nav) return;
  // 左菜单自己就是滚动容器：clear() 那一瞬间 scrollHeight 塌掉，浏览器把 scrollTop 夹回 0
  // （右栏早就为同一件事套了护栏）。不还回去，点站点时右侧跳到位、左侧目录却弹回最上面。
  const top = nav.scrollTop;
  clear(nav);
  const sites = d.keys || [];
  const item = (label, on, fn, title) => {
    const b = el('button', { type: 'button', title }, label);
    if (on) b.setAttribute('aria-current', 'true');
    b.addEventListener('click', fn);
    return el('li', {}, b);
  };
  nav.appendChild(item('快速登记', false, () => {
    scrollKeyTo('key-intake');
    const box = $('k-intake');
    if (box) box.focus();
  }, '跳到页顶的登记框'));
  nav.appendChild(item(`全部站点 ${sites.length}`, !S.keyNavSite, () => {
    S.keyNavSite = '';
    scrollKeyTo(null);
    renderKeyNav(d);
  }, '回到列表开头'));
  for (const p of sites) {
    const n = (p.keys || []).length;
    nav.appendChild(item(`${p.name} ${n}`, S.keyNavSite === p.id, () => {
      S.keyNavSite = p.id;
      const target = `site-${p.id}`;
      // 「只看临期」会把没有临期 key 的站点整卡滤掉，目标不存在时先退出过滤再跳
      if (!$(target) && S.keysSoonOnly) {
        setKeysSoonOnly(false);
        keyJumpTo = target;       // 让这次重建直接落到目标，不要还原旧位置
        renderKeys(d);            // 它内部会把左栏高亮一起刷
        return;
      }
      renderKeyNav(d);            // 只刷新左栏高亮，右侧列表不重建
      scrollKeyTo(target);
    }, `跳到「${p.name}」（不改收起/展开）`));
  }
  restoreScroll(nav, top);
}

/* ---------------- 找密钥：手上这把 key 是谁的、还在不在台账里 ----------------
   起因是「有些 key 不知道是哪的，也不知道保存没有」——这不是查重（查重找重复），
   而是拿一把 key 反查归属。所以匹配分三档展示，档次越靠前越可信：
     ① 原文全等：就是这一把，确定；
     ② 打码全等：用户只见过 `sk-abc••••wxyz` 这种形式；
     ③ 片段命中：只记得头尾，给候选。
   命中的每条都要说清「在哪个站点、哪个站点里的第几条」，不然还是等于没查到。
   key 原文只在本机比对，不发到任何地方。 */
const keyFind = { busy: false, res: null, q: '' };

/** 把一条命中渲染成一行：站点名 + 名称 + 掩码 + 位置说明 */
function keyFindRow(e, tier) {
  const row = el('div', { class: `kfrow ${tier}` });
  const tierTxt = { exact: '完全一致', masked: '打码一致', partial: '片段匹配' }[tier] || tier;
  row.appendChild(el('div', { class: 'kfrow-h' },
    el('span', { class: 'kftier' }, tierTxt),
    el('strong', {}, e.site_name || '（未命名站点）'),
    kindChip(e.site_kind),
    e.label ? el('span', { class: 'kflabel' }, e.label) : el('span', { class: 'muted' }, '未命名密钥'),
    el('span', { class: 'sp' }),
    el('span', { class: 'mono kfmask' }, e.masked || '—')));
  const where = [];
  if (e.base_url) where.push(e.base_url);
  else if (e.homepage) where.push(e.homepage);
  if (e.source) where.push(`来源：${e.source}`);
  if (e.note) where.push(e.note);
  if (e.expires_on) where.push(`截止：${e.expires_on}`);
  row.appendChild(el('div', { class: 'kfrow-m' },
    el('span', { class: 'muted' }, '位置：'),
    el('span', {}, `${e.site_name || '站点'} → ${e.label || '未命名密钥'}`),
    where.length ? el('span', { class: 'muted' }, `　${where.join('　·　')}`) : null));
  // 跳过去：展开那个站点、把它滚到眼前、并把那条密钥高亮出来
  row.appendChild(el('div', { class: 'kfrow-a' },
    btn('在台账里定位', 'sm', () => {
      S.keysOpen[e.site] = true;
      S.keyNavSite = e.site;
      keyJumpTo = `site-${e.site}`;   // 交给 renderKeys 落位，别让 keepScroll 弹回去
      renderKeys(S.data);
      const kid = String(e.id || '');
      document.querySelectorAll('.kfrow.hit').forEach((x) => x.classList.remove('hit'));
      const tr = document.querySelector(`tr[data-kid="${CSS.escape(kid)}"]`);
      if (tr) tr.classList.add('hit');
    }, '展开这个站点并滚到那条密钥'),
    e.use_in_proxy ? chip('进反代', 'swap') : null));
  return row;
}

function renderKeyFind() {
  const out = $('k-find-out');
  if (!out) return;
  clear(out);
  const info = $('k-find-info');
  const r = keyFind.res;
  if (!keyFind.q) {
    if (info) info.textContent = '不会把 key 发到任何地方，只在本机台账里比对';
    return;
  }
  if (keyFind.busy) {
    if (info) info.textContent = '正在比对…';
    return;
  }
  if (!r) {
    if (info) info.textContent = '不会把 key 发到任何地方，只在本机台账里比对';
    return;
  }
  const groups = [
    ['exact', r.exact || []],
    ['masked', r.masked || []],
    ['partial', r.partial || []],
  ];
  const total = groups.reduce((s, [, a]) => s + a.length, 0);
  if (total === 0) {
    if (info) {
      info.textContent = r.locked
        ? '台账里没有这把 key。注意：保管箱锁着，只能按打码串与片段比对，完整原文比对没生效。'
        : '台账里没有这把 key —— 它没被登记过（也可能早就删了）。';
    }
    out.appendChild(el('div', { class: 'empty' },
      r.locked
        ? '没找到。保管箱锁着时只能按打码串和片段比对，先到「设置 → 凭据安全」解锁再找一次。'
        : '没找到。台账里确实没有这把 key。'));
    return;
  }
  if (info) {
    info.textContent = r.locked
      ? `找到 ${total} 条（保管箱锁着，只能按打码串与片段比对）`
      : `找到 ${total} 条`;
  }
  for (const [tier, arr] of groups) {
    if (!arr.length) continue;
    out.appendChild(el('div', { class: 'kfgroup' },
      el('h3', {}, { exact: '完全一致', masked: '打码一致', partial: '片段匹配（不确定）' }[tier],
        el('span', { class: 'muted' }, `　${arr.length} 条`)),
      ...arr.map((e) => keyFindRow(e, tier))));
  }
}

async function doKeyFind() {
  const box = $('k-find-q');
  if (!box) return;
  const q = box.value.trim();
  keyFind.q = q;
  if (!q) {
    keyFind.res = null;
    renderKeyFind();
    return;
  }
  keyFind.busy = true;
  renderKeyFind();
  try {
    const r = await invoke('action', { payload: { action: 'key_search', query: q } });
    keyFind.res = r;
  } catch (e) {
    keyFind.res = null;
    toast('查找失败：' + (e && e.message ? e.message : e), false);
  } finally {
    keyFind.busy = false;
    renderKeyFind();
  }
}

/* key 行只留五列：接入点和模型清单挂在站点上，额度也挂在站点上（见 siteQuotaTxt）。
   操作列照 LongCat 的 API Keys 那样用图标，悬停 tooltip 说明；顺序按她点名的：
   测试 / 编辑 / 复制 / 接入 / 删除 */
/// 列表里那一小撮宽度只够放域名：完整路径留给悬停，别让人为了看走哪个地址去点编辑
function keyBaseHost(u) {
  const s = String(u || '').trim();
  try { return new URL(s).host || s; } catch { return s; }
}

function keyRow(site, k) {
  const sig = keySelSig(site.id, k.id);
  const cb = el('input', { type: 'checkbox', class: 'ksel-cb' });
  cb.checked = keySel().has(sig);
  cb.title = '勾上之后到页面顶部那条操作条里批量处理';
  cb.addEventListener('change', () => keySelToggle(sig, cb.checked));
  // 排序手柄保留在行尾；连通检测在弹窗中进行，不再替换这行操作格。
  const rowDot = dragDot('按住拖动，调整这条密钥在站点内的顺序');
  const actTd = keyActTd(site, k);
  actTd.appendChild(rowDot);
  const tr = el('tr', { class: keySel().has(sig) ? 'sel' : '', data: { sdgt: 'key', kid: k.id } },
    el('td', { class: 'k-sel' }, cb),
    // 名称列放不下时靠省略号收尾（.tbl td 统一规则），悬停必须给全名——
    // 以前 title 只挂备注，有备注的反而看不到全名，等于截断了还查不到
    el('td', { class: 't', title: [k.label, k.note].filter(Boolean).join('\n') },
      k.label || el('span', { class: 'muted' }, '未命名')),
    el('td', { class: 't', title: k.source || '' }, k.source || el('span', { class: 'muted' }, '—')),
    el('td', { class: 'k-group' }, keyTools.groupPicker(site, k, { inline: true })),
    el('td', { class: 'k-key', title: '点「复制」取全文' },
      el('span', { class: 'mono' }, k.masked || '—'),
      k.use_in_proxy ? chip('进反代', 'swap') : null,
      // 站点没配 base url 也能测通的就是这种：key 自带接入点（base_for 优先用它），
      // 标签上直接露出域名，别让人对着「可用」猜是哪个地址在通；全路径仍在悬停里
      k.base_url ? el('span', {
        class: 'tag', title: `这条密钥自己带接入点：${k.base_url}\n它优先于站点里配的地址，测试和调用都走它`,
      }, `自带 · ${keyBaseHost(k.base_url)}`) : null),
    el('td', {}, expChip(k)),
    el('td', { class: 'k-probe' }, keyTools.probeChip(k)),
    actTd);
  wireKeyDrag(rowDot, tr, site, k);
  return tr;
}

/* key 行拖拽接线：pointer 抓起，松手先改本地数组立即重绘（拖过去就呆在那），
   再后台落盘。单独成函数是因为操作列会被 patchKeyAct 定点替换、手柄跟着重建，
   重挂要走这里。 */
function wireKeyDrag(dot, tr, site, k) {
  dot.addEventListener('pointerdown', (e) => {
    startSortDrag(e, tr, `${k.label || '未命名密钥'}（${site.name}）`,
      (hit, ev) => {
        if (hit === tr || hit.dataset.sdgt !== 'key') return null;   // 只认同站点的 key 行
        if (hit.closest('.site') !== tr.closest('.site')) return null;
        const rc = hit.getBoundingClientRect();
        return { el: hit, before: ev.clientY < rc.top + rc.height / 2 };
      },
      (t) => {
        const tid = t.el.dataset.kid;
        const p2 = (S.data.keys || []).find((x) => x.id === site.id);
        const ks = ((p2 && p2.keys) || []).slice();
        const from = ks.findIndex((x) => x.id === k.id);
        const to = ks.findIndex((x) => x.id === tid);
        if (from < 0 || to < 0 || from === to) return;
        const [moved] = ks.splice(from, 1);
        let at = ks.findIndex((x) => x.id === tid);
        if (!t.before) at += 1;
        ks.splice(at, 0, moved);
        if (p2) p2.keys = ks;
        renderKeys(S.data);   // 拖过去就呆在那，不回原位等接口
        invoke('action', { payload: { action: 'key_reorder', site: site.id, order: ks.map((x) => x.id) } })
          .then((r) => { if (!r.ok) { toast(r.msg, false); load(); } })
          .catch(() => { toast('保存顺序失败', false); load(); });
      });
  });
}

/* ---------------- 接入 Agent：把台账里这条 key 写进程序的自定义模型配置 ----------------
   动的是她正在用的程序的配置文件，所以三道闸：程序在跑就不给勾、写之前整份备份、
   只按台账记下的条目 id 撤自己写的那几条（不去猜哪条像驾驶舱加的）。 */
const inj = { site: null, key: null, list: [], sel: new Set(), busy: true, msg: '' };
async function openInjectModal(site, k) {
  inj.site = site; inj.key = k; inj.list = []; inj.busy = true; inj.msg = '';
  inj.sel = new Set();
  $('inj-title').textContent = `接入到哪些程序 · ${site.name}${k.label ? ` / ${k.label}` : ''}`;
  clear($('inj-list'));
  $('injmodal').hidden = false;
  renderInject();
  const r = await invoke('action', { payload: { action: 'inject_targets', site: site.id, id: k.id } });
  inj.busy = false;
  if (!r.ok) { inj.msg = r.msg; toast(r.msg, false); renderInject(); return; }
  let d = {};
  try { d = JSON.parse(r.msg); } catch { /* 后端没给合法 JSON 就按空处理 */ }
  inj.list = d.targets || [];
  const n = String(k.models_list || '').split(/[,，\s]+/).filter(Boolean).length;
  inj.msg = d.vault_locked
    ? '保管箱锁着，拿不到 Key 原文：先到 设置 → 凭据安全 解锁再回来。'
    : `会把这条密钥的 ${n || '（还没勾模型清单，0）'} 个模型写进你勾选的程序。写之前原文件整份备份，之后能逐条撤掉。`;
  renderInject();
}
function renderInject() {
  const box = $('inj-list');
  clear(box);
  const sub = $('inj-sub');
  sub.textContent = inj.busy ? '正在看本机哪些程序能接…' : (inj.msg || '');
  sub.classList.toggle('bad', !inj.busy && !inj.list.length);
  if (inj.busy || !inj.list.length) return;
  for (const t of inj.list) {
    const on = inj.sel.has(t.app);
    const cells = [];
    const cb = el('input', { type: 'checkbox' });
    cb.checked = on;
    cb.disabled = !t.config_exists || t.running;
    cb.addEventListener('change', () => {
      if (cb.checked) inj.sel.add(t.app); else inj.sel.delete(t.app);
      renderInject();
    });
    cells.push(el('td', { class: 't' }, cb));
    cells.push(el('td', { class: 't' },
      el('b', {}, t.label),
      el('div', { class: 'stamp', title: t.file }, t.file)));
    cells.push(el('td', {},
      t.running ? chip('在运行·先关掉', 'expired')
        : !t.config_exists ? chip('还没有配置文件', '')
        : t.injected.length ? chip(`已写入 ${t.injected.length} 条`, 'swap')
        : chip('可写入', 'ok')));
    cells.push(el('td', {}, el('span', { class: 'muted', title: t.note }, t.note)));
    cells.push(el('td', { class: 'acts' }, t.injected.length
      ? btn('撤掉', 'danger sm', async () => {
        if (!await askConfirm(`撤掉驾驶舱往「${t.label}」写过的 ${t.injected.length} 条模型？\n你自己手工加的那些不动。`,
          { danger: true, okText: '撤掉' })) return;
        const r = await invoke('action', { payload: { action: 'inject_revert', site: inj.site.id, id: inj.key.id, app: t.app } });
        toast(r.msg, r.ok);
        if (r.ok) openInjectModal(inj.site, inj.key);
      }, '只删驾驶舱记过账的那几条')
      : null));
    box.appendChild(el('table', { class: 'tbl' }, el('tbody', {}, el('tr', {}, ...cells))));
  }
}
async function injectApply() {
  const apps = [...inj.sel];
  if (!apps.length) { toast('先勾一个程序', false); return; }
  const go = $('inj-go');
  go.disabled = true;
  const r = await invoke('action', { payload: { action: 'inject_apply', site: inj.site.id, id: inj.key.id, apps } });
  go.disabled = false;
  toast(r.msg, r.ok);
  if (r.ok) openInjectModal(inj.site, inj.key);
  load();
}

async function copyKey(siteId, keyId, name) {
  const full = await invoke('get_key_plain', { site: siteId, id: keyId });
  if (!full) { toast('没有读到 Key 原文', false); return; }
  try {
    await navigator.clipboard.writeText(full);
    toast(`已复制「${name}」的 Key 到剪贴板`);
  } catch (e) {
    toast(`复制失败：${e}`, false);
  }
}

/* ---------------- key 查重 & 批量删除 ----------------
   重复主要来自两处：以前识别慢、连点会跑出好几份（现在后端挡住了，历史重复还在）；
   同一段信息也常被先后贴进两个站。查重把同一条 key 原文的所有条目摆到一起，
   每组默认保留一条、其余勾好，确认就删；批量删则是全台账按站摆开自己勾。
   两种模式共用这个弹窗和同一把「删除所选」。 */
const bd = { mode: 'dedup', groups: [], sel: new Set() };

async function openKeyBatch(mode) {
  bd.mode = mode;
  bd.sel = new Set();
  bd.groups = [];
  $('bd-title').textContent = mode === 'dedup' ? '密钥查重 · 保留一条删其余' : '批量删除密钥';
  $('bd-sub').textContent = mode === 'dedup' ? '正在按密钥原文扫台账…' : '';
  $('bd-count').textContent = '';
  $('bd-go').disabled = true;
  clear($('bd-list'));
  $('bdmodal').hidden = false;
  if (mode === 'dedup') {
    const r = await invoke('action', { payload: { action: 'key_dedup_scan' } });
    if (!r.ok) { $('bd-sub').textContent = r.msg; return; }
    bd.groups = r.groups || [];
    $('bd-sub').textContent = bd.groups.length
      ? (r.locked
        ? '每组默认保留第一条，勾着的确认后删除。'
        : '同一条密钥的多条登记。每组默认保留第一条，勾着的确认后删除。')
      : '没有重复：每条密钥原文在台账里只出现一次。';
  } else {
    bd.groups = (S.data.keys || [])
      .map((p) => ({
        masked: '',
        site_name: p.name,
        count: (p.keys || []).length,
        entries: (p.keys || []).map((k) => ({
          site: p.id, site_name: p.name, id: k.id, label: k.label, masked: k.masked,
          left: k.left, days_left: k.days_left, last_status: k.last_status,
          use_in_proxy: k.use_in_proxy,
        })),
      }))
      .filter((g) => g.count);
    $('bd-sub').textContent = '按站点列出全部 key，勾上哪些删哪些；删单个还是列表行里的「删除」更顺手。';
  }
  renderBd();
}

/* 勾选数 → 底部按钮与计数一起同步。抽出来是因为"全选"也要走同一套，
   以前这段写在 change 里，一加全选就会出现"计数对了按钮还灰着" */
function syncBd() {
  $('bd-go').disabled = !bd.sel.size;
  $('bd-count').textContent = bd.sel.size ? `已勾选 ${bd.sel.size} 条，删除后无法恢复` : '';
}

function renderBd() {
  const box = $('bd-list');
  clear(box);
  // 一键全选：查重那 12 条重复、或者一个站 40 多条 key，一条条点太折磨
  // （她 2026-10-17："你应该加一个一键选中的功能，现在这样我还得一个一个选"）。
  // 查重模式下"每组保留第一条"不许勾，全选也跳过它们。
  const pickable = [];
  for (const g of bd.groups) {
    g.entries.forEach((k, i) => {
      if (bd.mode === 'dedup' && i === 0) return;
      pickable.push(`${k.site}|${k.id}`);
    });
  }
  const tools = el('div', { class: 'bdtools' },
    btn(`全选可删的（${pickable.length}）`, 'sm', () => {
      bd.sel = new Set(pickable);
      renderBd();
    }, bd.mode === 'dedup' ? '每组保留的那一条不会勾上' : '把这个列表里的全部勾上'),
    btn('清空', 'sm', () => { bd.sel = new Set(); renderBd(); }, '一条都不勾'),
    el('span', { class: 'kv' }, bd.sel.size ? `当前已勾 ${bd.sel.size} 条` : ''));
  box.appendChild(tools);
  for (const g of bd.groups) {
    const gSigs = g.entries
      .map((k, i) => (bd.mode === 'dedup' && i === 0 ? '' : `${k.site}|${k.id}`))
      .filter(Boolean);
    const allOn = gSigs.length > 0 && gSigs.every((x) => bd.sel.has(x));
    box.appendChild(el('div', { class: 'bdgroup' },
      el('div', { class: 'bdghead' },
        g.masked ? el('span', { class: 'mono' }, g.masked) : el('b', {}, g.site_name),
        el('span', { class: 'kv' }, g.masked ? `${g.count} 条重复` : `${g.count} 个密钥`),
        el('span', { class: 'sp' }),
        gSigs.length
          ? btn(allOn ? '取消本组' : `全选本组（${gSigs.length}）`, 'sm', () => {
            if (allOn) gSigs.forEach((x) => bd.sel.delete(x));
            else gSigs.forEach((x) => bd.sel.add(x));
            renderBd();
          }, '只勾这一组')
          : null)));
    g.entries.forEach((k, i) => {
      const sig = `${k.site}|${k.id}`;
      const keepHere = bd.mode === 'dedup' && i === 0;
      const cb = el('input', { type: 'checkbox' });
      cb.checked = bd.sel.has(sig);
      cb.disabled = keepHere;
      cb.addEventListener('change', () => {
        if (cb.checked) bd.sel.add(sig); else bd.sel.delete(sig);
        syncBd();
      });
      box.appendChild(el('label', { class: 'bdrow' }, cb,
        keepHere ? chip('保留', 'ok') : null,
        el('b', {}, k.label || '未命名'),
        el('span', { class: 'muted' }, k.site_name),
        k.masked ? el('span', { class: 'mono' }, k.masked) : null,
        k.last_status ? chip(k.last_status === 'ok' ? '旧目录可读' : '旧目录未读到', '') : null,
        k.use_in_proxy ? chip('进反代', 'swap') : null,
        k.left != null ? el('span', { class: 'kv' }, `剩 ${nfmt(Number(k.left))}`) : null,
        k.days_left != null ? el('span', { class: 'kv' }, `${k.days_left} 天后过期`) : null));
    });
  }
  if (!bd.groups.length) {
    box.appendChild(el('div', { class: 'empty' },
      bd.mode === 'dedup' ? '台账里没有重复的 key。' : '台账里还没有 key。'));
  }
  syncBd();
}

/* ---------------- key 批量编辑（2026-11-11） ----------------
   她原话："得选中几个才能出现，你就不能在批量删除那加上一个批量编辑吗"。
   批量删除是「勾一批 → 一次删掉」；批量编辑是同一个勾选手感，只是最后不是删，
   而是**挑几项统一改**：勾了哪项改哪项，没勾的一项都不动。
   为什么要单独开一个弹窗而不是复用站点表格顶那条操作条：
   那条操作条一次只能改一个属性（改名称 → 弹一次框 → 再点改来源 → 再弹一次），
   勾了 20 条要改三样就得点三遍、填三遍。这里一屏填完一次提交。
   key 原文（key 字段）**不在可改之列**：把一批原文改成同一个不是功能，是事故；
   后端 update_keys_batch 的白名单里也没有它。 */
const bem = { sel: new Set(), groups: [] };

/* 可统一改的项：勾上才算「要改」，值取自同行的输入控件。
   kind: text 普通文本 / date 截止日期（存前归一化）/ bool 三态下拉 */
const BE_FIELDS = [
  {
    f: 'label', label: '名称', kind: 'text', ph: '统一改「名称」这一列，如 Pot',
    hint: '列表里就按这个名字认人；留空 = 把这批的名称清掉',
  },
  {
    f: 'source', label: '来源', kind: 'text', ph: '如 官方申请 / 群里分享',
    hint: '留空 = 把这批的来源清掉',
  },
  {
    f: 'expires_on', label: '截止日期', kind: 'date', ph: '如 2026-12-31',
    hint: '临期提醒按它算；留空 = 把这批的截止日期清成未填',
  },
  {
    f: 'note', label: '备注', kind: 'text', ph: '如 备用号，月底再测',
    hint: '悬停在名称上能看到；留空 = 清掉备注',
  },
  {
    f: 'base_url', label: '接入点', kind: 'text', ph: '留空 = 跟随站点',
    hint: '填了就覆盖成同一个地址；留空 = 清掉自带接入点、改回跟随站点',
  },
  {
    f: 'use_in_proxy', label: '进反代', kind: 'bool',
    hint: '这批密钥要不要被本机反代拿来分发',
  },
  {
    f: 'group', label: '分组', kind: 'text', ph: '已有或新分组名称',
    hint: '同站点内一个分组可包含任意多把密钥；留空 = 未分组',
  },
];

function openKeyEdit(preselect) {
  bem.sel = new Set(preselect || []);
  bem.groups = (S.data.keys || [])
    .map((p) => ({
      site: p.id,
      site_name: p.name,
      entries: (p.keys || []).map((k) => ({
        site: p.id, site_name: p.name, id: k.id, label: k.label, masked: k.masked,
        source: k.source, group: k.group || '', expires_on: k.expires_on, note: k.note,
        base_url: k.base_url, use_in_proxy: k.use_in_proxy,
        last_status: k.last_status, days_left: k.days_left,
      })),
    }))
    .filter((g) => g.entries.length);
  // 表单每次打开都重新画：上一次填过的值留在这里，下次一开就"看起来像要改"，
  // 而她可能只是来改名称的——留着就是埋一个误改别的字段的坑
  clear($('be-form'));
  $('bemodal').hidden = false;
  renderBe();
}

function renderBe() {
  const box = $('be-list');
  clear(box);
  const all = [];
  for (const g of bem.groups) for (const k of g.entries) all.push(`${k.site}|${k.id}`);
  box.appendChild(el('div', { class: 'bdtools' },
    btn(`全选（${all.length}）`, 'sm', () => {
      bem.sel = new Set(all);
      renderBe();
    }, '把台账里全部密钥勾上'),
    btn('清空', 'sm', () => { bem.sel = new Set(); renderBe(); }, '一条都不勾'),
    el('span', { class: 'kv' }, bem.sel.size ? `已勾 ${bem.sel.size} 条` : '还没勾密钥')));
  for (const g of bem.groups) {
    const sigs = g.entries.map((k) => `${k.site}|${k.id}`);
    const allOn = sigs.every((x) => bem.sel.has(x));
    box.appendChild(el('div', { class: 'bdgroup' },
      el('div', { class: 'bdghead' },
        el('b', {}, g.site_name || '未命名站点'),
        el('span', { class: 'kv' }, `${g.entries.length} 个密钥`),
        el('span', { class: 'sp' }),
        btn(allOn ? '取消本站' : `全选本站（${sigs.length}）`, 'sm', () => {
          if (allOn) sigs.forEach((x) => bem.sel.delete(x));
          else sigs.forEach((x) => bem.sel.add(x));
          renderBe();
        }, '只勾这个站点里的密钥'))));
    for (const k of g.entries) {
      const sig = `${k.site}|${k.id}`;
      const cb = el('input', { type: 'checkbox' });
      cb.checked = bem.sel.has(sig);
      cb.addEventListener('change', () => {
        if (cb.checked) bem.sel.add(sig); else bem.sel.delete(sig);
        syncBe();
      });
      box.appendChild(el('label', { class: 'bdrow' }, cb,
        el('b', {}, k.label || '未命名'),
        k.masked ? el('span', { class: 'mono' }, k.masked) : null,
        k.expires_on ? el('span', { class: 'kv' }, dtxt(k.expires_on)) : null,
        k.last_status ? chip(k.last_status === 'ok' ? '旧目录可读' : '旧目录未读到', '') : null,
        k.use_in_proxy ? chip('进反代', 'swap') : null));
    }
  }
  if (!bem.groups.length) {
    box.appendChild(el('div', { class: 'empty' }, '台账里还没有密钥。'));
  }
  renderBeForm();
  syncBe();
}

/* 表单只画一次：重画会把已经填好的值清掉（勾/取消一条不该丢输入） */
function renderBeForm() {
  const host = $('be-form');
  if (host.childElementCount) return;
  host.appendChild(el('div', { class: 'behint' },
    '勾左边一列表示要改这项，右边填统一的值。没勾的项一律不动。'));
  for (const spec of BE_FIELDS) {
    const on = el('input', { type: 'checkbox', class: 'be-on' });
    on.addEventListener('change', () => syncBe());
    let ctl;
    if (spec.kind === 'bool') {
      ctl = el('select', { class: 'be-val' },
        el('option', { value: '1' }, '进反代'),
        el('option', { value: '0' }, '不进反代'));
      ctl.disabled = true;
      on.addEventListener('change', () => { ctl.disabled = !on.checked; });
    } else if (spec.kind === 'date') {
      const inp = el('input', { class: 'be-val', placeholder: spec.ph, autocomplete: 'off' });
      const pick = btn('选日期', 'sm', () => {
        const hit = String(inp.value || '').match(/\d{4}-\d{2}-\d{2}/);
        if (hit) native.value = hit[0];
        try { native.showPicker(); } catch { native.focus(); }
      }, '从日历里选一个日期');
      const native = el('input', { type: 'date', class: 'be-date-native', tabIndex: -1, aria: { hidden: 'true' } });
      native.addEventListener('change', () => { if (native.value) inp.value = native.value; });
      inp.disabled = true;
      pick.disabled = true;
      on.addEventListener('change', () => { inp.disabled = !on.checked; pick.disabled = !on.checked; });
      ctl = el('span', { class: 'fieldexp' }, inp, pick, native);
    } else {
      ctl = el('input', { class: 'be-val', placeholder: spec.ph, autocomplete: 'off', spellcheck: 'false' });
      ctl.disabled = true;
      on.addEventListener('change', () => { ctl.disabled = !on.checked; });
    }
    host.appendChild(el('div', { class: 'berow' },
      el('label', { class: 'behead', title: spec.hint },
        on, el('b', {}, spec.label), el('span', { class: 'kv' }, spec.hint)),
      el('div', { class: 'bectl' }, ctl)));
  }
}

/* 勾选数 → 底部计数与「应用」按钮一起同步（和查重那边同一个道理：
   以前写在 change 里，一加全选就出现「计数对了按钮还灰着」） */
function syncBe() {
  const n = bem.sel.size;
  const onN = [...document.querySelectorAll('#be-form .be-on')].filter((x) => x.checked).length;
  $('be-go').disabled = !n || !onN;
  $('be-count').textContent = !n
    ? '先在上面勾要改的密钥'
    : (onN ? `将改 ${n} 条密钥的 ${onN} 项` : '再勾要改哪几项（右边那列）');
}

async function beApply() {
  if (!bem.sel.size) return;
  const ids = [...bem.sel].map((s) => {
    const i = s.indexOf('|');
    return { site: s.slice(0, i), id: s.slice(i + 1) };
  });
  const patch = {};
  const rows = [...document.querySelectorAll('#be-form .berow')];
  for (let i = 0; i < BE_FIELDS.length; i++) {
    const spec = BE_FIELDS[i];
    const row = rows[i];
    if (!row || !row.querySelector('.be-on').checked) continue;
    const ctl = row.querySelector('.be-val');
    if (spec.kind === 'bool') {
      patch[spec.f] = ctl.value === '1';
    } else if (spec.kind === 'date') {
      const raw = String(ctl.value || '').trim();
      if (!raw) { patch[spec.f] = ''; continue; }
      const v = normExpDate(raw);
      if (!/^\d{4}-\d{2}-\d{2}/.test(v)) {
        toast(`截止日期没认出来：留空，或按 ${spec.ph} 填`, false);
        return;
      }
      patch[spec.f] = v;
    } else {
      patch[spec.f] = String(ctl.value || '').trim();
    }
  }
  if (!Object.keys(patch).length) { toast('没勾要改哪一项', false); return; }
  const r = await invoke('action', { payload: { action: 'key_batch_update', ids, patch } });
  toast(r.msg, r.ok);
  if (!r.ok) return;
  $('bemodal').hidden = true;
  bem.sel = new Set();
  keySel().clear();      // 改完了，表格里那批勾选也一并收掉
  await load();
  renderKeys(S.data);
}

async function bdDelete() {
  if (!bd.sel.size) return;
  const ids = [...bd.sel].map((s) => {
    const [site, id] = s.split('|');
    return { site, id };
  });
  if (!await askConfirm(
    `删除勾选的 ${ids.length} 条密钥。\n正在用这些密钥的程序会立刻失败，删除后无法恢复。`,
    { danger: true, okText: '删除', title: '批量删除 key' })) return;
  const r = await invoke('action', { payload: { action: 'key_delete_batch', ids } });
  toast(r.msg, r.ok);
  if (r.ok) {
    $('bdmodal').hidden = true;
    await load();
    renderKeys(S.data);
  } else {
    openKeyBatch(bd.mode);   // 勾选里有已经不存在的，重扫一遍
  }
}

/* ---------------- 账号内部设置：一项一行，行下小字解释含义 ----------------
   分组顺序按一个人接手陌生账号时的提问顺序：这是谁的号 → 还剩多少额度 →
   怎么开它/换它 → 数据放在哪 → 接口令牌 → 收尾才是删号。 */
/* 账号设置的左菜单。按标准菜单的形式定：前五项是**名词短语**（这块在讲什么），
   最后一项是不可撤销的动作，单独一档、红字、前面有分隔线——菜单里"改设置"和
   "删东西"永远不该长得一样。每一项底下的内容也按同一节奏排：小标题 → 说明 → 一行一项。 */
const IN_SECTIONS = [
  ['info', '账号概览'], ['run', '运行与切换'], ['quota', '额度与用量'],
  ['auth', '凭据与接口'], ['data', '存储与备份'], ['danger', '删除账号'],
];

/* CLI 产品（Codex）的登录方式区：API Key / ChatGPT 账号(OAuth) / 设备码，全走官方
   `codex login`。登录态落在**这个账号自己的 CODEX_HOME** 里——换号即换目录，
   多开的每个号各登各的，互不覆盖。 */
function cliAuthLabel(a) {
  if (!a || !a.has_auth) return '未登录';
  if (a.mode === 'chatgpt') return 'ChatGPT 账号';
  if (a.mode === 'apikey') return `API Key ${a.key || ''}`.trim();
  return a.mode || '已登录';
}
function cliLoginRows(app, name, i) {
  const a = i.cli_auth || {};
  const cur = el('span', { class: 'kv' }, S.cliStatus || cliAuthLabel(a));
  return [
    el('h3', { class: 'subsec' }, 'Codex 登录方式'),
    row('当前登录', '读取 Codex 报告的登录状态。',
      el('div', { class: 'ctlrow' }, cur,
        btn('刷新状态', 'sm', async () => {
          const r = await run('codex_status', { app: app.id, name });
          if (r && r.ok) { S.cliStatus = (r.status.text || '').replace(/^WARNING.*\n?/gm, '').trim() || cliAuthLabel(a); renderDetail(); }
        }),
        a.has_auth
          ? btn('退出登录', 'sm danger', async () => {
              if (!await askConfirm('删掉这个账号目录里的 Codex 登录态？之后要重新登录。', { title: '退出 Codex 登录' })) return;
              const r = await run('codex_logout', { app: app.id, name });
              S.cliStatus = '';
              toast(r && r.ok ? '已退出登录' : `没退出：${(r && r.msg) || '未知'}`, !!r && !!r.ok);
              load();
            })
          : null)),
    row('ChatGPT 账号', '开一个终端跑 codex login，在浏览器里授权',
      btn('登录', 'sm', () => run('codex_login', { app: app.id, name, mode: 'chatgpt' }).then((r) => {
        if (r && r.ok) ask({ msg: '已打开登录终端。\n在里面的浏览器完成授权后，回这里点「刷新状态」。', title: 'ChatGPT 账号登录', okText: '知道了' });
      }))),
    row('设备码', '没有浏览器时用',
      btn('登录', 'sm', () => run('codex_login', { app: app.id, name, mode: 'device' }).then((r) => {
        if (r && r.ok) ask({ msg: '已打开登录终端。\n按终端里的地址输入设备码，完成后回这里点「刷新状态」。', title: '设备码登录', okText: '知道了' });
      }))),
    row('API Key', '从输入框读，走 stdin，不出现在命令行里',
      btn('使用密钥登录', 'sm', async () => {
        const k = await askText('OpenAI API Key', '', { title: 'API Key 登录', okText: '登录' });
        if (!k || !k.trim()) return;
        const r = await run('codex_login', { app: app.id, name, mode: 'apikey', key: k.trim() });
        S.cliStatus = '';
        toast(r && r.ok ? '已用 API Key 登录' : `登录失败：${(r && r.msg) || '未知'}`, !!r && !!r.ok);
        load();
      })),
  ];
}

async function openDetail(app, name, sec = 'info') {
  const d = S.detail = { app, name, sec, dirty: false, meta: {}, f: {}, size: null, scroll: 0 };
  // 上一张卡读回来的官方登录话术不许带到下一张卡上
  S.cliStatus = '';
  // 换一张卡就把选中的天清掉：上一张卡选中的日期在这张卡的序列里可能根本没有，
  // 留着会出现"高亮在热力图上、数值行却写着另一天"
  S.trendSel = '';
  $('imodal').hidden = false;
  renderDetail();
  try { d.meta = await invoke('get_meta', { app, name }) || {}; }
  catch { /* Only explicitly edited fields are saved. */ }
  if (S.detail === d && !editingIn('#im-body')) renderDetail();
}
async function closeDetail() {
  if (S.detail?.dirty
    && !await askConfirm('有未保存的改动。\n\n放弃并关闭？', { danger: true, okText: '放弃改动' })) return;
  S.detail = null;
  $('imodal').hidden = true;
}

/* ---------------- 添加本机程序 ---------------- */
function openAddApp() {
  $('am-exe').value = '';
  $('am-name').value = '';
  $('amodal').hidden = false;
  $('am-exe').focus();
}
async function pickExePath() {
  const cur = $('am-exe').value.trim().replace(/^"|"$/g, '');
  const r = await invoke('pick_exe', { current: cur || null })
    .catch((e) => ({ ok: false, msg: String(e) }));
  if (r && r.ok && r.path) {
    $('am-exe').value = r.path;
    if (!$('am-name').value.trim()) {
      const base = r.path.split(/[\\/]/).pop() || '';
      $('am-name').value = base.replace(/\.[^.]+$/, '');
    }
  } else if (r && r.msg && r.msg !== '已取消') {
    toast(r.msg, false);
  }
}
async function doAddApp() {
  const exe = $('am-exe').value.replace(/^"|"$/g, '').trim();
  if (!exe) { toast('先选择或填入程序路径', false); $('am-exe').focus(); return; }
  const r = await invoke('add_app', { exe, name: $('am-name').value.trim() || null });
  toast(r.msg, r.ok);
  if (r.ok) {
    $('amodal').hidden = true;
    if (S.view === 'settings' && setSection === 'discovery') renderSettings();
    load(true, true);
  }
}

function markDetailChange(key, value) {
  S.detail.f[key] = value;
  S.detail.dirty = true;
  $('im-save').hidden = false;
}

function dField(key, value, attrs = {}) {
  const f = S.detail.f;
  const v = key in f ? f[key] : (value ?? '');
  const inp = el('input', { value: v, ...attrs });
  inp.addEventListener('input', () => markDetailChange(key, inp.value));
  return inp;
}

/* 选目录按钮：路径手打容易错，弹一个和资源管理器同款的对话框回填 */
function browseBtn(get, set, title) {
  return btn('浏览…', 'sm', async () => {
    const r = await invoke('pick_folder', { current: get() || null });
    if (r && r.ok && r.path) set(r.path);
    else if (r && r.msg && r.msg !== '已取消') toast(r.msg, false);
  }, title || '选一个文件夹，不用手打路径');
}

function renderDetail() {
  const d = S.detail;
  const body = $('im-body');
  // The same tab retains its position for chart clicks and background refreshes.
  // A new detail object or a changed tab starts at the top.
  if (d._renderedSection === d.sec) {
    d.scroll = body.scrollTop;
    const heat = body.querySelector('.heatwrap');
    if (heat) d.trendHeatScroll = heat.scrollLeft;
  } else {
    d.scroll = 0;
    d.trendHeatScroll = null;
  }
  d._renderedSection = d.sec;
  d._renderRevision = (d._renderRevision || 0) + 1;
  const { app, name, meta } = d;
  $('im-save').hidden = !d.dirty;
  const i = S.data.instances.find((x) => x.app === app && x.name === name);
  if (!i) { closeDetailNow(); return; }
  const a = S.data.apps.find((x) => x.id === app) || {};
  d.f = d.f || {};
  const q = i.quota || {};

  const title = $('im-title');
  clear(title);
  title.append(`${i.app_name} / `, name.includes('@') ? el('span', { class: 'account-email' }, name) : name);
  $('im-sub').textContent =
    `${kindLabel(i.kind)}`
    + ` · ${i.created} · ${i.running ? '运行中' : i.resident ? '后台运行' : '未运行'}`
    + (a.shared_profile ? (i.logged_in ? ' · 本机登录中' : '') : (i.swapped ? ' · 当前默认账号' : ''));
  $('im-body').classList.toggle('cpt-detail-body', ['codex-desktop', 'zcode'].includes(app));
  $('im-nav').classList.toggle('cpt-detail-nav', ['codex-desktop', 'zcode'].includes(app));
  if (app === 'codex-desktop') { renderChatgptDetail(d, i); return; }
  if (app === 'zcode') { renderZcodeDetail(d, i); return; }
  if (app === 'antigravity') { renderAntigravityDetail(d, i); return; }

  /* ---- 各分组的行 ---- */
  const secs = {};
  // 组内小标题：把"配置 / 数值 / 动作"分开，别一路平铺到分不清主次；
  // 说明收进标题旁的问号，版面不再被一段灰字顶出一整块
  const sub = (t, note) => [el('h3', { class: 'subsec' }, t, note ? qhelp(note) : null)];

  const shared = !!a.shared_profile;
  const value = text => el('span', { class: 'kv' }, text);
  const runRows = [
    row('运行方式', '', value(capabilityLabel(a))),
    row('运行状态', '', value(i.running ? '运行中' : i.resident ? '后台运行' : '未运行')),
    row('实例操作', i.running ? '结束运行前请保存当前工作。' : '',
      i.running && i.kind !== 'cli'
        ? el('div', { class: 'ctlrow wrap' },
            btn('打开窗口', 'primary sm', () => run('focus_window', { app, name })),
            btn('结束运行', 'danger sm', () => run('kill', { app, name })))
        : btn(i.running ? '结束运行' : a.isolatable ? '启动实例' : '启动程序',
            i.running ? 'danger sm' : 'primary sm',
            () => run(i.running ? 'kill' : a.isolatable ? 'launch' : 'launch_app', { app, name }))),
  ];
  if (shared) {
    const pack = i.auth_pack;
    const foreign = i.pack_foreign || q.pack_foreign;
    const active = a.machine?.value;
    runRows.push(...sub('账号切换'),
      row('当前登录账号', '', value(active?.ok && active.account || (i.logged_in ? name : '未确认'))),
      row('实例凭据', '', value(foreign ? '凭据与账号不匹配' : pack ? '已保存' : '未保存')));
    if (!i.logged_in) {
      const action = foreign ? btn('恢复登录凭据', 'sm', () => recoverAuthPack(app, name))
        : a.auth_switch && pack ? btn('切换账号', 'primary sm', () => authSwitch(app, name))
        : btn('打开客户端登录', 'sm', () => openClient(app, name));
      runRows.push(row('切换至本账号', a.auth_switch && pack && !foreign
        ? '保存当前登录凭据后重启客户端，并载入所选账号。' : '在客户端完成身份验证。', action));
    }
    const others = (S.data.instances || []).filter(m => m.app === app && m.name !== name);
    if (others.length) {
      const list = el('div', { class: 'ctlrow wrap' });
      for (const m of others) {
        const foreign = m.pack_foreign || m.quota?.pack_foreign;
        const button = btn(m.name, 'sm', () => foreign ? recoverAuthPack(app, m.name)
          : a.auth_switch && m.auth_pack ? authSwitch(app, m.name) : openClient(app, m.name),
          foreign ? '恢复登录凭据' : a.auth_switch && m.auth_pack ? '切换账号并重启客户端' : '打开客户端登录');
        button.disabled = !!m.logged_in;
        list.append(button);
      }
      runRows.push(row('其他账号', '选择账号后载入其凭据，未保存凭据的账号需在客户端登录。', list));
    }
  } else if (a.swap_ok && !i.in_place) {
    runRows.push(row('默认启动账号', '更改系统默认入口前，请关闭客户端。',
      i.swapped ? btn('恢复默认档案', 'sm', () => run('swap_clear', { app }))
        : btn('设为默认', 'sm', () => swapSet(app, name))));
  }
  // 本地会话用量是"用了多少"，归到额度那一组去。按天序列（波形图/热力图）
  // 也在这里一起刷：Codex / Claude Code 的本机日志带了时间戳，聚得出"哪天用了多少"
  const usageRow = row('本地会话用量', '按本机记录统计；实测与估算在用量统计页分开显示。共用记录可能包含这个程序曾登录的多个账号。',
      el('div', { class: 'ctlrow' },
        el('span', { class: 'kv' }, i.usage
          ? `入 ${fmtTok(i.usage.input)} / 出 ${fmtTok(i.usage.output)} / 共 ${fmtTok(i.usage.total)}`
          : '未统计'),
        btn('查看统计', 'sm', async () => {
          await closeDetail(); if (S.detail) return;
          S.view = 'usage'; render(); globalThis.UsageDashboard?.selectApp(app);
        })));
  secs.info = () => secPanel('账号概览',
    row('账号名称', '', el('div', { class: 'ctlrow' }, value(name),
      btn('重命名', 'sm', () => renameAccount(app, name)))),
    row('所属程序', '', value(i.app_name)),
    row('登记日期', '', value(i.created || '未记录')),
    ...sub('身份与档案'),
    row('登录状态', '', value(a.identity_only ? (i.identity_match ? '与本机缓存一致；在线状态未验证' : '仅登记身份；请在客户端确认') : i.logged_in ? '本机当前登录' : i.cli_auth
      ? cliAuthLabel(i.cli_auth) : i.auth_pack ? '凭据已保存' : '未确认')),
    ...(shared || q.local_account || meta.quota_account ? [
      row('关联账号', '', value(q.local_account || meta.quota_account || '未读取')),
      ...(a.machine?.value?.ok ? [row(a.identity_only ? '本机缓存账号' : '本机登录账号', '', value(a.machine.value.account || '未读取'))] : []),
    ] : []),
    row('档案状态', '', value(a.identity_only ? '未接管共享档案' : profileStatus(i))),
    row('档案来源', '', value(a.identity_only ? '只保存身份卡元数据，无独立登录档案' : originText(i) || '未登记')));

  secs.run = () => secPanel('运行与切换', ...runRows);

  secs.quota = () => {
    const rows = [
      // ① 额度明细：读进来什么样就照那样画——档名、单位、使用范围都用厂商自己的口径
      quotaPanel(i),
      usageRow,
      ...sub('额度更新'),
      ...(a.local_quota || a.web_quota ? [row(isQoderAccount(app) ? 'Qoder 账号' : a.web_quota ? '官网账号' : '本机客户端',
        isQoderAccount(app) ? '在这张卡的专用官网窗口登录一次，刷新即可读取每个资源包的余额与到期日。' : a.web_quota
          ? '每个号一份独立会话（数据根 webprofile/<产品>/<账号>/），读出来的就是这个号的真数，跟本机客户端登的是谁无关；登一次即可。'
          : '直接解本机客户端自己存的积分（不联网、不改产品文件）；首次读绑定 userId 并校验，号不符就拒绝写入。',
        el('div', { class: 'ctlrow' },
          el('span', { class: 'kv' }, meta.quota_account ? `已绑定 ${meta.quota_account}` : '未绑定'),
          btn('↻ 刷新额度', 'sm', () => refreshQuota(app, name)),
          ...(isQoderAccount(app) ? [
            btn('登录官网', 'sm', () => qoderLogin(app,name)),
            btn('取消本次登录', 'sm', () => cancelQoderLogin(app,name)),
            ...(meta.quota_user_id && S.data.instances.some(c => c.app===app && c.name!==name && c.quota?.user_id===meta.quota_user_id)
              ? [btn('修复重复绑定','sm',async () => {
                  if (await askConfirm('请选择这张卡实际所属的账号。确认新身份后会清除这张卡原有的额度缓存，保留档案目录。')) await qoderLogin(app,name,null,true);
                })] : [])
          ] : a.web_quota ? [btn('登录官网', 'sm', () => webLogin(app, name),
            '只开这个号自己的官网窗口；登一次，之后刷新额度就带着这份会话去读')] : [])))] : []),
      row('截图识别', '官网才显示数的产品：截图识别成逐笔积分，核对后保存。浮窗开着时 Ctrl+V 直接贴，或用右边的「选图片…」',
        pasteHint('quota')),
      row('接口查询', '向上面配置的接口查一次剩余额度并回填',
        btn('查询额度', 'sm', () => run('fetch_quota', { app, name }),
          q.quota_url || q.adapter ? '' : '需先选择额度来源或填写额度接口')),
      row('上次查询', q.fetched_at ? '后台每轮自动抓取后会更新这里' : '还没抓过',
        el('span', { class: 'kv' }, q.fetched_at ? stampTime(q.fetched_at) : '—')),
    ].filter(Boolean);
    return secPanel('额度与用量', ...rows);
  };

  secs.data = () => secPanel('存储与备份',
    ...sub('目录位置'),
    (() => {
      const wd = dField('workdir', meta.workdir ?? i.workdir, { placeholder: 'D:\\Projects\\…', spellcheck: 'false' });
      return row('工作目录', '启动时默认打开的项目文件夹，不影响登录',
        el('div', { class: 'ctlrow browse' }, wd,
          browseBtn(() => wd.value, (v) => { wd.value = v; markDetailChange('workdir', v); })));
    })(),
    row('数据目录', i.in_place
      ? '本机默认档案本身，数据在程序正常位置，驾驶舱没有搬动。在资源管理器里打开'
      : '这个账号的独立档案（登录态、设置、缓存）实际存放位置，在资源管理器里打开',
      btn('打开目录', 'sm', () => run('open_dir', { app, name }))),
    ...(i.rehome_to ? [row('还原档案位置',
      `早先「接管原有档案」把这个账号的档案搬进了驾驶舱数据根（${meta.data_dir || ''}），`
      + `而 ${i.rehome_to} 才是这个程序自己一直在读的位置。归位＝同盘改名搬回去，不复制；`
      + '搬完它就是原地账号，换号只在同级改名让位。需先关闭该程序窗口',
      btn('还原位置', 'sm', () => rehomeAccount(app, name)))] : []),
    ...sub('磁盘空间'),
    row('磁盘占用', '这个账号目录实际占用',
      el('div', { class: 'ctlrow' },
        el('span', { class: 'kv' }, d.size ?? '未统计'),
        btn('重新统计', 'sm', async () => {
          const r = await run('calc_size', { app, name });
          if (S.detail && r) { S.detail.size = r.msg; renderDetail(); }
        }))),
    row('清理缓存', '删除可再生缓存文件，登录状态和设置保留',
      btn('清理', 'sm', () => cleanCache(app, name))),
    ...sub('备份与恢复', '备份打包成 zip 存到数据根 backups/ 下，会占磁盘（自动跳过缓存）。'),
    row('立即备份', '备份整个账号目录',
      el('div', { class: 'ctlrow' },
        el('span', { class: 'kv' }, latestBackupLabel(app, name)),
        btn('备份', 'sm', () => run('backup', { app, name })))),
    row('从备份恢复', '用最近一次备份覆盖当前账号目录，备份之后新产生的改动会丢失；需先关闭该账号窗口',
      btn('恢复', 'sm', () => restoreConfirm(app, name))));

  secs.auth = () => secPanel('凭据与接口',
    ...(app === 'codex' ? cliLoginRows(a, name, i) : []),
    ...sub('接口凭据'),
    row('API Token', 'OpenAI billing 抓额度、反代上游替换 Authorization，都用它',
      dField('token', meta.token, { type: 'password', placeholder: 'sk-…', autocomplete: 'off' })),
    (() => {
      const inPools = poolsOfInstance(i.app, i.name);
      const state = !i.quota.has_token ? 'none' : (inPools.length ? 'in' : 'idle');
      const desc = state === 'none'
        ? '先在上面填 API Token，它才能在反代里作为上游使用'
        : (state === 'in'
          ? `已加入上游组：${inPools.join('、')} —— 要调整去「模型反代」页的上游组`
          : '填了 Token 就能用；要让它参与分流，去「模型反代」页把它勾进一个上游组');
      const tag = state === 'none' ? '无 Token' : (state === 'in' ? '已加入' : '未加入');
      return row('网关上游状态', desc, chip(tag, state === 'none' ? 'expired' : (state === 'in' ? 'official' : 'soon')));
    })(),
    ...sub('额度接口'),
    row('数据来源', '', (() => {
      const select = el('select', {}, el('option', { value: '' }, '自定义或未配置'),
        el('option', { value: 'openai' }, 'OpenAI Billing'));
      select.value = d.f.quota_adapter ?? meta.quota_adapter ?? '';
      select.onchange = () => markDetailChange('quota_adapter', select.value);
      return select;
    })()),
    row('接口地址', '按额度提醒设置中的间隔更新。', dField('quota_url', meta.quota_url, { placeholder: 'https://…/quota' })),
    row('数值字段', 'JSON 响应中的字段路径。留空时自动识别。', dField('quota_path', meta.quota_path, { placeholder: 'data.remaining' })));

  // 「隐藏整个程序」是程序级动作、内容区右上本来就有那颗按钮，不放进"这个账号"的设置里；
  // 改名已挪到「账号信息」，这一组只剩不可回退的那一件事，所以留在最后
  secs.danger = () => secPanel('删除账号',
    el('p', {}, '此操作将删除账号档案及其数据目录，包括登录凭据。请先备份需要保留的数据。'),
    btn('删除账号', 'danger sm', async () => { if (await del(app, name)) closeDetailNow(); }));

  /* ---- 左侧分组导航 + 当前分组内容 ---- */
  const nav = $('im-nav');
  clear(nav);
  for (const [id, label] of IN_SECTIONS) {
    if (id === 'danger') nav.appendChild(el('li', { class: 'sep', 'aria-hidden': 'true' }));
    const b = el('button', { type: 'button', class: id === 'danger' ? 'danger' : '' }, app === 'codex-desktop' && id === 'danger' ? '移除登记' : label);
    b.dataset.sec = id;
    b.setAttribute('aria-current', String(d.sec === id));
    b.addEventListener('click', () => { d.sec = id; d.scroll = 0; renderDetail(); });
    nav.appendChild(el('li', {}, b));
  }
  clear(body);
  body.appendChild((secs[d.sec] || secs.info)());
  restoreScroll(body, d.scroll);
}
function closeDetailNow() { S.detail = null; $('imodal').hidden = true; }
function secPanel(title, ...rows) {
  return el('section', { class: 'panel' }, el('h2', {}, title), ...rows);
}

function latestBackupLabel(app, name) {
  const bs = (S.data.backups || []).filter((b) => b.app === app && b.account === name);
  if (!bs.length) return '还没有备份';
  const b = bs[0];
  return `最近 ${b.at} · ${b.mb} MB`;
}

async function saveDetail() {
  const d = S.detail;
  if (!d?.dirty || d.saving) return;
  const changes = { ...d.f };
  d.saving = true;
  try {
    const result = await run('save_meta', { app: d.app, name: d.name, ...changes });
    if (!result?.ok || S.detail !== d) return;
    Object.assign(d.meta, changes);
    for (const [key, val] of Object.entries(changes)) {
      if (d.f[key] === val) delete d.f[key];
    }
    d.dirty = Object.keys(d.f).length > 0;
    renderDetail();
  } finally { d.saving = false; }
}


/* ---------------- 站点编辑弹窗 ---------------- */
let siteEditing = null;
// 接入点挂在站点上：一个站常常同时给 OpenAI / Anthropic / DashScope 三种口
/* 兼容格式：前四种是站点弹窗的默认行，other 供自定义行兜底。
   名称按她 2026-10-28 点名的写法（别再写「OpenAI 兼容格式」）；
   openai-resp 是 OpenAI 的 Responses API（/v1/responses），和 chat completions 分开记。 */
const BASE_FMT = [
  ['openai', 'OpenAI Chat Completions'],
  ['openai-resp', 'OpenAI Responses'],
  ['anthropic', 'Anthropic Messages'],
  ['gemini', 'Google Gemini'],
  ['other', '其他'],
];

/* ---------------- Base URL → POST 自动补全（2026-12-06 她照 Magpie 要的） ----------------
   一个问题：各家“Base URL 该填到哪一层”全不一样——有的填裸域名、有的到 /v1、
   有的直接把 /v1/chat/completions 整条贴进来。这里统一先剥回“API 根”，
   再从根推出三条 POST；Anthropic 固定挂回域名根下的 /anthropic（各家事实约定，
   见 LongCat /anthropic/v1/messages、XiaomiMiMO /anthropic、智谱 /api/anthropic，
   没有一条通用规则能靠前缀猜对，所以推错的那条允许删掉或改掉）。
   Gemini 只在她手加时才有：后端目前没有 Gemini 的检测实现，自动推一条进去
   点“测试”会失败，不如不推。 */
const ACTION_SUFFIXES = ['/chat/completions', '/responses', '/messages', '/completions', '/embeddings'];

function stripActionSuffix(url) {
  let u = String(url || '').trim().replace(/\/+$/, '');
  let hit = true;
  while (hit) {
    hit = false;
    for (const suffix of ACTION_SUFFIXES) {
      if (u.toLowerCase().endsWith(suffix)) {
        u = u.slice(0, -suffix.length).replace(/\/+$/, '');
        hit = true;
        break;
      }
    }
  }
  return u;
}

function isVersionSegment(seg) {
  return /^v\d+$/i.test(seg) || /^v\d*beta\d*$/i.test(seg);
}

/// 一条 POST 地址 → 它属于哪个 Base URL 行（用于编辑已有站点时回推显示）
function baseRootOfPost(post) {
  const url = stripActionSuffix(post?.url);
  const format = post?.format || 'openai';
  // Anthropic 口整条保留到 /anthropic 为止（它下面挂 /v1/messages 是各家自己的拼法）
  const m = url.match(/^(.*?\/anthropic)(?:\/v\d+)?$/i);
  if (format === 'anthropic' && m) return m[1];
  if (format === 'gemini') return url.replace(/\/models$/i, '');
  return url;
}

/// Base URL + 协议 → 完整 POST 地址（后端 probe 前会再剥后缀，所以这里给完整地址是安全的）
function postUrlFromRoot(root, format) {
  const r = stripActionSuffix(root);
  if (!r) return '';
  const hosted = /^https?:\/\//i.test(r);
  if (!hosted) return '';
  let origin;
  try { origin = new URL(r).origin; } catch { return ''; }
  // 填的本来就是 anthropic 口（…/anthropic、…/anthropic/v1、智谱 …/api/anthropic）：
  // Anthropic 那条原地保留，OpenAI 的两条从它前面的那段推（不是从 /anthropic 底下推）。
  const hit = r.match(/^(.*?)(\/anthropic)(?:\/v\d+)?$/i);
  const anthRoot = hit ? `${hit[1]}${hit[2]}` : `${origin}/anthropic`;
  if (format === 'anthropic') return anthRoot;
  const aiRoot = hit ? (hit[1] || origin) : r;
  const pathPart = aiRoot.replace(/^https?:\/\/[^/]+/i, '');
  const tail = pathPart.split('/').filter(Boolean);
  const hasVersion = tail.length > 0 && isVersionSegment(tail[tail.length - 1]);
  const base = hasVersion ? aiRoot : `${aiRoot}/v1`;
  if (format === 'openai') return `${base}/chat/completions`;
  if (format === 'openai-resp') return `${base}/responses`;
  return `${base}/messages`;
}

const DERIVE_FORMATS = ['openai', 'openai-resp', 'anthropic'];

/// 一行 Base URL 推出三条 POST（顺序固定，便于测试钉住）
function derivePostsFromBase(input) {
  const root = String(input || '').trim();
  if (!/^https?:\/\//i.test(root)) return [];
  return DERIVE_FORMATS
    .map((format) => ({ format, url: postUrlFromRoot(root, format) }))
    .filter((post) => !!post.url);
}

/// 把推导结果并进现有 POST 列表：按「协议+地址」去重，已有的条目原地不动
function mergeDerivedPosts(existing, derived) {
  const out = (existing || []).map((p) => ({ format: p.format || 'openai', url: String(p.url || '').trim() }))
    .filter((p) => !!p.url);
  const sig = (p) => `${p.format}|${String(p.url || '').replace(/\/+$/, '')}`;
  const known = new Set(out.map(sig));
  for (const post of derived || []) {
    if (!post.url || known.has(sig(post))) continue;
    out.push({ format: post.format, url: post.url });
    known.add(sig(post));
  }
  return out;
}
function spostSig(p) {
  return `${p.format || 'openai'}|${String(p.url || '').trim().replace(/\/+$/, '')}`;
}

/// 读当前 POST 列表（空地址的草稿行不算）
function collectPosts() {
  return [...document.querySelectorAll('#s-posts .spost-row')].map((row) => ({
    format: row.querySelector('.spost-fmt').value,
    url: row.querySelector('.spost-url').value.trim(),
  })).filter((p) => p.url);
}

function spostRow(fmt, url) {
  const sel = el('select', { class: 'spost-fmt', title: '这条地址按哪种协议调用' });
  for (const [f, label] of BASE_FMT) sel.appendChild(el('option', { value: f }, label));
  sel.value = BASE_FMT.some((x) => x[0] === fmt) ? fmt : 'other';
  const inp = el('input', {
    class: 'spost-url', placeholder: 'https://…（完整的请求地址，可改可删）',
    autocomplete: 'off', spellcheck: 'false',
  });
  inp.value = url || '';
  const del = el('button', { class: 'sbase-del', type: 'button', title: '删掉这一条 POST' }, '×');
  del.addEventListener('click', () => sel.closest('.spost-row').remove());
  return el('div', { class: 'spost-row' }, sel, inp, del);
}

function renderPosts(posts) {
  const host = $('s-posts');
  clear(host);
  const seen = new Set();
  for (const p of posts || []) {
    if (!p.url || seen.has(spostSig(p))) continue;
    seen.add(spostSig(p));
    host.appendChild(spostRow(p.format || 'openai', p.url));
  }
}

/* Base URL 行：默认一行，行尾加号可以再加（不同 WorkSpace 常有不同的前缀）。
   回车或离开输入框时，把这一行推出来的 POST 并进下面的列表——
   只加不改：已有的条目按「协议+地址」去重后原地不动，推错的那条到下面删掉或改掉。
   她 2026-12-06 照 Magpie 要的：一个 Base URL 随便填到哪一层，四（三）种兼容格式自动补全。 */
function sbaseRow(url) {
  const inp = el('input', {
    class: 'sbase-url', placeholder: 'https://…（裸域名、/v1 或完整地址都行）',
    autocomplete: 'off', spellcheck: 'false',
  });
  inp.value = url || '';
  const derive = () => {
    const derived = derivePostsFromBase(inp.value);
    if (!derived.length) return;
    renderPosts(mergeDerivedPosts(collectPosts(), derived));
  };
  inp.addEventListener('change', derive);
  inp.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') { e.preventDefault(); derive(); }
  });
  const add = el('button', { class: 'sbase-add', type: 'button', title: '再加一行 Base URL（例如另一个 WorkSpace）' }, '+');
  add.addEventListener('click', () => {
    const row = sbaseRow('');
    inp.closest('.sbase-row').after(row);
    row.querySelector('.sbase-url').focus();
  });
  const del = el('button', { class: 'sbase-del', type: 'button', title: '删掉这一行 Base URL' }, '×');
  del.addEventListener('click', () => {
    if (document.querySelectorAll('#s-bases .sbase-row').length <= 1) { inp.value = ''; return; }
    inp.closest('.sbase-row').remove();
  });
  return el('div', { class: 'sbase-row' }, inp, add, del);
}

/* 装载：编辑已有站点时，Base URL 行由已存的接入点回推（去重），POST 行原样铺开——
   旧数据一条不丢、也不会被自动补全覆盖；新建就给一行空的 Base URL，推什么由她填。 */
function sbaseLoad(p) {
  const host = $('s-bases');
  clear(host);
  const saved = ((p && p.base_urls) || []).filter((b) => String(b.url || '').trim());
  const roots = [];
  for (const b of saved) {
    const root = baseRootOfPost(b);
    if (root && !roots.includes(root)) roots.push(root);
  }
  if (!roots.length) roots.push('');
  for (const root of roots) host.appendChild(sbaseRow(root));
  renderPosts(saved);
}

function openSiteModal(p) {
  siteEditing = p || { id: '', kind: 'relay' };
  $('sm-title').textContent = p ? `编辑站点 · ${p.name}` : '添加站点';
  $('s-name').value = p?.name || '';
  $('s-kind').value = p?.kind || 'relay';
  sbaseLoad(p);
  $('s-home').value = p?.homepage || '';
  $('s-note').value = p?.note || '';
  siteSaving = false;
  $('sm-save').disabled = false;
  $('sm-save').textContent = '保存站点';
  $('smodal').hidden = false;
  $('s-name').focus();
}
function closeSiteModal() { $('smodal').hidden = true; siteEditing = null; }
/* 保存站点的三条规矩（2026-12-06 她报「点完半天没动静、连点建出重复站」）：
   ① 点下就变灰写「保存中…」，连点直接被挡；
   ② 落盘成功马上关窗、就地重画，不再等整页状态刷新；
   ③ 刷新放后台跑。 */
let siteSaving = false;
async function saveSiteModal() {
  if (siteSaving) return;
  const item = {
    // 新站点留空 id：后端按归一化站点名 / 接入点同族自动并入已有站点，不会重复建
    id: siteEditing.id || '',
    name: $('s-name').value.trim(),
    kind: $('s-kind').value,
    base_urls: collectPosts(),
    homepage: $('s-home').value.trim(),
    note: $('s-note').value.trim(),
  };
  if (!item.name) { toast('站点名不能为空', false); return; }
  siteSaving = true;
  const save = $('sm-save');
  save.disabled = true;
  save.textContent = '保存中…';
  try {
    const r = await invoke('action', { payload: { action: 'key_upsert', item } });
    if (!r.ok) { toast(r.msg, false); return; }
    lastKeysWrite = Date.now();
    const site = r.site_obj
      || { id: r.site, name: item.name, kind: item.kind, base_urls: item.base_urls, homepage: item.homepage, note: item.note, keys: [] };
    closeSiteModal();
    applySiteLocally(site);
    S.keysOpen[site.id] = true;
    renderKeys(S.data);
    toast(r.msg, true);
    // 已经有 key 的站（编辑接入点）不用再催她登记一条；新建站才直接进 key 表单
    if (!(site.keys || []).length) openKeyModal(site, null);
    load();   // 后台刷新，不挡关窗
  } catch (error) {
    toast(`这一步没跑通：${error.message || error}`, false);
  } finally {
    siteSaving = false;
    save.disabled = false;
    save.textContent = '保存站点';
  }
}

/* ---------------- 密钥编辑弹窗（站点下的一个密钥） ---------------- */
let keyEditing = null;
function openKeyModal(site, k) {
  keyEditing = { site, key: k || { id: '', use_in_proxy: false } };
  $('km-title').textContent = k
    ? `编辑密钥 · ${site.name}${k.label ? ` / ${k.label}` : ''}`
    : `为「${site.name}」添加密钥`;
  $('k-label').value = k?.label || '';
  $('k-source').value = k?.source || '';
  $('k-group')?.remove();
  $('k-group-label')?.remove();
  $('k-source').previousElementSibling.before(
    el('label', { id: 'k-group-label', htmlFor: 'k-group' }, '分组'),
    keyTools.groupPicker(site, k || {}, { id: 'k-group' }));
  $('km-test').textContent = '保存并检测';
  $('k-key').value = '';
  // 截止日期是文本框：能直接敲（含 2026-10-20 21:00 这种带时间的写法），
  // 也能点旁边的「选日期」从日历里挑。存的时候统一归一化。
  $('k-exp').value = k?.expires_on || '';
  $('k-note').value = k?.note || '';
  // 接入点：站点默认那个当地灰提示，这条 key 自己要覆盖才填进来。
  // 老数据里 key 上留着的地址（列表里打「自带接入点」的那种）在这里原样露出来，
  // 点「跟随站点」就清空——清了不影响能用，反而是以后站点换地址它能跟着换。
  const home = siteHomeBase(site);
  const baseEl = $('k-base');
  if (baseEl) {
    baseEl.value = k?.base_url || '';
    baseEl.placeholder = home ? `留空 = 跟随站点：${home}` : '留空 = 跟随站点（站点还没配接入点）';
  }
  $('kmodal').hidden = false;
  $('k-label').focus();
  if (k) {
    const editing = keyEditing;
    const input = $('k-key');
    let changed = false;
    input.addEventListener('input', () => { changed = true; }, { once: true });
    invoke('get_key_plain', { site: site.id, id: k.id })
      .then((v) => { if (keyEditing === editing && !changed) input.value = v || ''; })
      .catch(() => {});
  }
}
/// 「选日期」按钮：借一个隐藏的原生 date 输入弹日历，选完回填到文本框。
/// 原生 date 的输入区在中文系统上显示成 "yyyy/mm/日"，所以只拿它当选择器用，
/// 文本框仍是唯一能显示和手改的地方。
function bindExpPicker() {
  const native = $('k-exp-native');
  const text = $('k-exp');
  const pick = $('k-exp-pick');
  if (!native || !text || !pick) return;
  pick.addEventListener('click', () => {
    const hit = String(text.value || '').match(/\d{4}-\d{2}-\d{2}/);
    if (hit) native.value = hit[0];
    try { native.showPicker(); } catch { native.focus(); }
  });
  native.addEventListener('change', () => {
    if (native.value) text.value = native.value;
  });
}
/// 「跟随站点」按钮：清掉这条密钥自己的接入点，改回用站点配的那一个。
/// 只清表单里的值，点保存才落盘——不要点一下就偷偷写文件。
function bindBaseReset() {
  const btn = $('k-base-reset');
  const inp = $('k-base');
  if (!btn || !inp) return;
  btn.addEventListener('click', () => {
    inp.value = '';
    inp.focus();
  });
}
/// 站点默认接入点：挂在站点上的那几个里挑 OpenAI 兼容口，没有再退回任一个；
/// 老数据（站点没记、只有 key 上有 base_url）也照样能用
function siteHomeBase(site) {
  const list = site?.base_urls || [];
  const good = (f) => (list.find((b) => (b.format || 'openai') === f && String(b.url || '').trim()) || {}).url;
  return (good('openai') || good('anthropic') || good('other')
    || (list[0] || {}).url
    || (site?.keys || []).find((k) => k.base_url)?.base_url || '');
}
/* ---------------- 添加 key 弹窗里的快速识别（2026-10-17） ----------------
   她原话："每一个站点在新增 key 的窗口，也应该保留快速识别的功能（可以识别多个 key）"。
   和页顶「快速登记」共用 parseApiText 本机规则 + 同一个 AI 兜底，区别只在这回
   站点已经定了：认出来的每条 key 直接进当前站点，用途名允许就地改，
   先列出来给看，点"全部保存"才落盘——不搞贴进去就莫名多出几条 key。 */
let kmCands = null;   // [{label, key, base_url, expires_on}]
function kmMask(k) {
  const s = String(k || '');
  return s.length <= 10 ? s.slice(0, 3) + '…' : s.slice(0, 6) + '…' + s.slice(-4);
}
async function kmQuickRecognize(imageDataUrl) {
  const box = $('km-quick-text');
  const info = $('km-quick-info');
  const raw = box ? box.value : '';
  if (!imageDataUrl && !raw.trim()) { toast('先把 API 信息贴进来', false); return; }
  if (AI_BUSY.on) { aiBusyRefuse(); return; }
  const go = $('km-quick-go');
  go.disabled = true;
  let j = null;
  let who = '本机规则';
  const p = imageDataUrl ? null : parseApiText(raw);
  if (p && (p.keys || []).length) {
    j = { keys: p.keys, ...quotaFromText(raw) };
  } else {
    who = 'AI';
    info.textContent = '本机规则没认出 key，交给模型读…（进度看右下角）';
    aiProgressShow(imageDataUrl ? 'AI 读截图' : 'AI 读文本');
    let r = null;
    try {
      r = await invoke('action', {
        payload: {
          action: 'ai_ask',
          prompt: imageDataUrl ? AI_PROMPT_KEYS : `${AI_PROMPT_KEYS}\n\n${raw}`,
          image: imageDataUrl || '',
        },
      });
    } finally {
      aiProgressHide();
      go.disabled = false;
    }
    if (!r.ok) { info.textContent = `模型没读成：${r.msg}`; toast(r.msg, false); return; }
    if (!r.json) { info.textContent = '模型没给出可解析的 JSON'; return; }
    j = r.json;
  }
  go.disabled = false;
  info.textContent = who;
  const site = keyEditing && keyEditing.site;
  const siteBase = site ? siteHomeBase(site) : '';
  kmCands = (j.keys || [])
    .filter((k) => k && String(k.key || '').trim())
    .map((k) => {
      const own = String(k.base_url || '').trim();
      return {
        label: String(k.label || '').trim(),
        key: String(k.key).trim(),
        base_url: own && own !== siteBase ? own : '',
        expires_on: String(j.expires_on || '').trim(),
      };
    });
  kmRenderCands();
}
function kmRenderCands() {
  const host = $('km-quick-list');
  clear(host);
  if (!kmCands || !kmCands.length) {
    host.appendChild(el('div', { class: 'hintline bad' }, '这段里没认出 key——换个排版再试，或者退回手工填。'));
    return;
  }
  host.appendChild(el('div', { class: 'hintline' },
    `已识别 ${kmCands.length} 条密钥`));
  kmCands.forEach((c, i) => {
    const inp = el('input', { value: c.label, placeholder: '这条密钥用在哪（Pot / WorkBuddy…）', autocomplete: 'off' });
    inp.addEventListener('input', () => { kmCands[i].label = inp.value.trim(); });
    host.appendChild(el('div', { class: 'kmcand' },
      el('span', { class: 'kmcand-i' }, String(i + 1)),
      inp,
      el('span', { class: 'kmcand-k mono', title: c.key }, kmMask(c.key)),
      c.base_url ? el('span', { class: 'kmcand-b', title: c.base_url },
        `自带 · ${keyBaseHost(c.base_url)}`) : null,
      c.expires_on ? el('span', { class: 'kmcand-e' }, `截止 ${c.expires_on}`) : null,
      el('button', {
        class: 'iconbtn danger', type: 'button', title: '去掉这条，不保存', 'aria-label': '去掉',
      }, '✕')));
  });
  // 去掉按钮按索引绑：第 i 条的 ✕ 只删第 i 条
  [...host.querySelectorAll('.kmcand')].forEach((row, i) => {
    row.querySelector('.iconbtn').addEventListener('click', () => {
      kmCands.splice(i, 1);
      kmRenderCands();
    });
  });
  const foot = el('div', { class: 'ctlrow', style: 'margin-top:8px' },
    el('span', { class: 'sp' }),
    el('button', { class: 'btn primary sm', type: 'button', onclick: kmSaveCands }, `全部保存（${kmCands.length}）`),
    el('button', { class: 'btn sm', type: 'button', onclick: () => { kmCands = null; kmRenderCands(); } }, '取消'));
  host.appendChild(foot);
}
async function kmSaveCands() {
  if (!kmCands || !kmCands.length || !keyEditing || keySaving) return;
  const site = keyEditing.site;
  keySaving = true;
  setKeySaveBusy(true, 'save');
  let done = 0;
  let firstFail = '';
  let lastSite = null;
  try {
    for (const c of kmCands) {
      const item = {
        id: '',
        label: c.label,
        source: c.source || '',
        group: $('k-group')?.value.trim() || '',
        base_url: c.base_url,
        key: c.key,
        models_list: '',
        expires_on: normExpDate(c.expires_on),
        note: '粘贴识别',
      };
      const r = await invoke('action', { payload: { action: 'key_upsert_key', site: site.id, item } });
      if (r.ok) { done += 1; if (r.site_obj) lastSite = r.site_obj; } else if (!firstFail) firstFail = r.msg;
    }
  } finally {
    keySaving = false;
    setKeySaveBusy(false);
  }
  kmCands = null;
  lastKeysWrite = Date.now();
  if (lastSite) applySiteLocally(lastSite);
  renderKeys(S.data);
  $('km-quick-list') && clear($('km-quick-list'));
  $('km-quick-box').hidden = true;
  closeKeyModal();
  toast(done
    ? `已存进「${site.name}」${done} 条密钥${firstFail ? `；有失败：${firstFail}` : ''}`
    : `一条都没存进去：${firstFail || '原因未知'}`,
    done > 0);
  load();   // 后台刷新，不挡关窗
}
function closeKeyModal() {
  $('kmodal').hidden = true;
  keyEditing = null;
  kmCands = null;
  const qb = $('km-quick-box');
  if (qb) qb.hidden = true;
  const ql = $('km-quick-list');
  if (ql) clear(ql);
}
/* 过期日只认一套写法：2026-10-20（带时间也收，2026-10-20 21:00）。
   斜杠、点、年月日中文分隔一律收进来转成同一种，存盘前统一 */
function normExpDate(s) {
  const t = String(s || '').trim();
  if (!t) return '';
  let m = t.match(/^(\d{4})[-/.年](\d{1,2})[-/.月](\d{1,2})日?$/);
  if (m) return `${m[1]}-${m[2].padStart(2, '0')}-${m[3].padStart(2, '0')}`;
  m = t.match(/^(\d{4})[-/.](\d{1,2})[-/.](\d{1,2})[ T](\d{1,2}):(\d{2})(?::\d{2})?$/);
  if (m) {
    return `${m[1]}-${m[2].padStart(2, '0')}-${m[3].padStart(2, '0')} ${m[4].padStart(2, '0')}:${m[5]}`;
  }
  return t;
}
function collectKeyItem() {
  const id = keyEditing.key.id || `k${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
  const old = keyEditing.key || {};
  // 额度（总额度/剩余）、模型清单、余额接口归站点，老数据里 key 自带的那份原样透传，
  // 别在保存时被空值冲掉。接入点这一格例外：它是看得见、改得动的，留空就等于「跟随站点」。
  // 这里不替她自动清「和站点填得一模一样」的地址——清不清由「跟随站点」那颗按钮决定，
  // 静默改掉会让列表里的标签莫名消失，比留一条冗余更难解释。
  const baseEl = $('k-base');
  const ownBase = baseEl ? baseEl.value.trim() : (old.base_url || '');
  return {
    id,                                   // 空 id = 新建；同 id = 覆盖更新
    label: $('k-label').value.trim(),
    source: $('k-source').value.trim(),
    group: $('k-group')?.value.trim() || '',
    base_url: ownBase,
    key: $('k-key').value.trim(),
    models_list: old.models_list || '',
    total: old.total ?? null,
    left: old.left ?? null,
    expires_on: normExpDate($('k-exp').value),
    note: $('k-note').value.trim(),
    use_in_proxy: old.use_in_proxy ?? false,
    quota_adapter: old.quota_adapter || '',
    quota_url: old.quota_url || '',
    quota_path: old.quota_path || '',
  };
}
/* 保存密钥也遵同一套规矩（2026-12-06）：
   点下立刻变灰「保存中…」，连点直接挡；落盘成功马上关窗/重开表单并就地重画；
   整页刷新放后台。三个按钮共用一把忙闲锁——否则先点「保存」再点「保存并再加一个」
   会存两遍（第二遍只会覆盖，看起来就是「点一次出来两条」）。 */
let keySaving = false;
function setKeySaveBusy(on, which) {
  const save = $('km-save');
  const next = $('km-next');
  const test = $('km-test');
  for (const b of [save, next, test]) if (b) b.disabled = on;
  if (on) {
    if (which === 'save' && save) save.textContent = '保存中…';
    if (which === 'next' && next) next.textContent = '保存中…';
    if (which === 'test' && test) test.textContent = '保存中…';
  } else {
    if (save) save.textContent = '保存';
    if (next) next.textContent = '保存并再加一个';
    if (test) test.textContent = '保存并检测';
  }
}
async function saveKeyModal(again) {
  if (keySaving) return;
  const item = collectKeyItem();
  // 编辑已有密钥但没改密钥文本时，后端必须保留原密钥，不能被空串覆盖
  if (!item.id && !item.key) { toast('新密钥至少要填密钥原文', false); return; }
  if (item.expires_on && !/^\d{4}-\d{2}-\d{2}/.test(item.expires_on)) {
    toast('截止日期没认出来：留空，或按 2026-10-20 填', false);
    return;
  }
  const siteId = keyEditing.site.id;
  keySaving = true;
  setKeySaveBusy(true, again === true ? 'next' : 'save');
  try {
    const r = await invoke('action', { payload: { action: 'key_upsert_key', site: siteId, item } });
    if (!r.ok) { toast(r.msg, false); return; }
    lastKeysWrite = Date.now();
    if (r.site_obj) applySiteLocally(r.site_obj);
    renderKeys(S.data);
    toast(r.msg, true);
    load();   // 后台刷新，不挡关窗
    if (again !== true) { closeKeyModal(); return; }
    // 一个站常常一次拿到好几个密钥（不同名称各一个）：存完清表留在窗里接着填
    const site = (S.data?.keys || []).find((p) => p.id === siteId) || keyEditing.site;
    openKeyModal(site, null);
  } catch (error) {
    toast(`这一步没跑通：${error.message || error}`, false);
  } finally {
    keySaving = false;
    setKeySaveBusy(false);
  }
}

/* ---------------- API 文本粘贴识别：容忍任意排版 ---------------- */
/* 目标：用户把一整段（可能很乱、含标题/项目符号/多个 base_url/多行）粘进来，
   也要能拆出「站点名 / 多个 key / 每个 key 的 base_url 与模型」。
   策略：按行扫描 + 分组，把每个 key 归到最近的用途标签下。 */
const PASTE_URL_RE = /https?:\/\/[^\s"'`，,、;；）)\]}>]+/i;
const PASTE_KEY_RES = [
  /\bsk-[A-Za-z0-9][A-Za-z0-9\-_]{12,}/g,
  /\b(?:Bearer|Authorization)\s*[:：=]?\s*([A-Za-z0-9][A-Za-z0-9\-_.]{15,})/gi,
  /\b(?:api[_\s-]?key|apikey|key|token|密钥|令牌|访问令牌)\s*[:：=]\s*['"]?([A-Za-z0-9][A-Za-z0-9\-_.]{15,})['"]?/gi,
];
/// 常见用途名：用于「用途标题 → 下面若干 key」的分组识别
const PASTE_KNOWN_LABELS = [
  'Pot', 'TieZ', 'Tiez', 'WorkBuddy', 'QoderCN', 'Qoder CN', 'OpenCode', 'CodeBuddy',
  '沉浸式翻译', '沉浸式', 'Cherry Studio', 'ChatBox', 'Cursor', 'Windsurf', 'Dify',
  'Trae', 'ZCode', 'Codex', 'Claude', 'Gemini', 'Ollama', 'Continue', 'Aider',
];
const PASTE_LABEL_RE = new RegExp(
  `^(?:${PASTE_KNOWN_LABELS.map((s) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|')})$`, 'i');
/// 说明性开头行：不是用途标题，也不是站点名
const PASTE_NOISE_RE = /^(api|说明|接口|格式|文档|示例|用法|usage|note|备注|支持|兼容|完全|对话|消息|列表|注明|注意)/i;
/// 站点名行：一行只有这些词的，是站点标题，不是模型、不是用途
function isSiteNameLine(t) {
  return /^(longcat|aliwelink|openai|anthropic|claude|gemini|deepseek|dashscope|百炼|bigmodel|智谱|siliconflow|硅基|moonshot|kimi|ollama|阿里云)\s*(api)?$/i.test(t.trim());
}

function stripMd(s) {
  return String(s || '')
    .replace(/https?:\/\/[^\s"'`，,、;；）)\]}>]+/gi, ' ')
    .replace(/[*#`_~#>|]/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
}

/// 这行是不是「标题」：短、无 key、无 URL
function isHeading(line) {
  const t = stripMd(line);
  if (!t || t.length > 40) return false;
  if (PASTE_URL_RE.test(line)) return false;
  return true;
}

/// 这行含 key 原文吗
function keyOf(line) {
  for (const re of PASTE_KEY_RES) {
    re.lastIndex = 0;
    const m = line.match(re);
    if (!m) continue;
    const raw = m[1] || m[0];
    if (raw && raw.length >= 16 && !/^https?:/i.test(raw)) return raw.replace(/['",;，。]+$/, '');
  }
  return null;
}

/// 一行里可能出现的模型名：token 必须像真实模型 id（含数字、版本号、路径分隔符之一）
/// 这样 "Longcat" / "Pot" / "OpenCode" 这类标题才不会被误认为是模型
function modelsInLine(line) {
  const t = stripMd(line);
  if (!t || t.length > 80) return '';
  const parts = t.split(/[,，、\s]+/).map((s) => s.trim()).filter(Boolean);
  if (!parts.length) return '';
  const good = parts.filter((s) =>
    /[A-Za-z]/.test(s) && !/[。！？；]/.test(s) && s.length <= 60 &&
    (/\d/.test(s) || /[-_:./]/.test(s)));
  return good.length ? good.join(', ') : '';
}

function parseApiText(raw) {
  const text = String(raw || '');
  const out = { site: null, keys: [] };
  const lines = text.split(/\r?\n/);

  // ---- 类型判断 ----
  let kind = null;
  if (/中转|relay|proxy|中转站|转发站|第三方/i.test(text)) kind = 'relay';
  else if (/本地|local|localhost|127\.0\.0\.1|ollama|lm\s?studio/i.test(text)) kind = 'local';
  else if (/官网|官方|official|openai|anthropic|claude|gemini|dashscope|百炼|bigmodel|智谱|siliconflow|硅基|deepseek|moonshot|kimi|阿里云|longcat/i.test(text)) kind = 'official';

  // ---- 站点名：显式「站点:」优先；否则取第一个标题行 ----
  let siteName = null;
  const nameHit = text.match(/(?:^|\n)\s*(?:站点|平台|服务|名称|name|platform|title|provider)\s*[:：=]\s*([^\n\r]{1,40})/i);
  if (nameHit) {
    siteName = stripMd(nameHit[1]) || null;
  } else {
    // 跳过开头的空行；遇到第一个非空的标题行，且不是说明句/用途名/模型名，当站点名
    for (let i = 0; i < lines.length; i++) {
      const t = stripMd(lines[i]);
      if (!t) continue;                    // 空行跳过
      if (PASTE_URL_RE.test(lines[i]) || keyOf(lines[i])) break; // 撞到 url/key 就还没站点名
      if (isSiteNameLine(t) || (!PASTE_NOISE_RE.test(t) && !PASTE_LABEL_RE.test(t) && !modelsInLine(lines[i]))) {
        siteName = t;
        break;
      }
      if (!isHeading(lines[i])) break;     // 第一个非空非标题行 → 没站点名
    }
  }

  // ---- 全局模型：显式「模型:」行 ----
  let modelsList = '';
  const explicitModels = text.match(/(?:^|\n)\s*(?:可用模型|模型|models?|model\s*list|支持模型)\s*[:：=]\s*([^\n\r]+)/i);
  if (explicitModels) {
    modelsList = explicitModels[1]
      .split(/[,，、\s]+/).map((s) => s.trim().replace(/^[-*•\d.)\]]+/, ''))
      .filter((s) => s && s.length < 60).join(', ');
  }

  // ---- 逐个 key 向上找「用途 / base_url / 模型」 ----
  // 关键：只有「已知用途名」或「紧邻下一行就是 key 的短标题」才认定为用途，
  // 否则 LongCat-2.0 这类模型名会被当用途，导致后面所有 key 都跟错标签。
  const hits = [];
  lines.forEach((line, idx) => {
    const k = keyOf(line);
    if (k) hits.push({ idx, key: k, line });
  });
  const keyIdxSet = new Set(hits.map((h) => h.idx));

  for (const h of hits) {
    // 最常见的写法是「Pot: sk-xxx」同一行：先剥掉 key，看剩下的是不是一个用途标签。
    // 认出来就不再上溯，否则整站的 key 会一起挂到站点名上（实测踩过）。
    const rest = stripMd(h.line.replace(h.key, ''));
    const inline = /^(.{1,24}?)\s*[:：=]\s*$/.exec(rest);
    let label = inline ? inline[1].trim() : '';
    let base = '';
    let models = '';
    // 用「下一个 key 的位置」划定本 key 的归属区间上沿，避免越界串到别家
    const regionTop = h.idx;
    for (let j = h.idx - 1; j >= 0 && j >= h.idx - 8; j--) {
      const l = lines[j];
      if (keyIdxSet.has(j)) break;                       // 撞到别的 key 就停
      if (!stripMd(l)) {
        // 空行 = 块边界：站点名是一整块（站点描述 + 公共 baseurl + 谁用哪个 key），
        // 用途标签是下一块的第一行。上溯撞到空行就停定位，只认空行之后到 key 之间的内容。
        // （例外：key 前紧邻一行连续空行的也容忍，因为有些人会多敲一行换行）
        const prev = j > 0 ? stripMd(lines[j - 1]) : '';
        if (prev) break;
        continue;
      }
      const u = l.match(PASTE_URL_RE);
      if (u && !base) { base = u[0].replace(/[）)\]}>.,;；]+$/, ''); continue; }
      const t = stripMd(l);
      if (isSiteNameLine(t)) {
        // 站点名是硬边界：它上面的内容属于另一个站点，不再上溯。
        // 但如果这一路没找到任何用途标签，站点名本身就是"这把 key 是干什么用的"最好答案
        // （粘进来的常是「Aliwelink API / image-2 / sk-ali-…」这种站点名当标题的写法）。
        if (!label) label = t;
        break;
      }
      if (PASTE_LABEL_RE.test(t) && !label) { label = t; continue; }
      // 先判模型再判用途：'image-2' / 'LongCat-2.0' 这类带数字或连字符的是模型 id，
      // 不是用途标签。早先反过来的顺序会让 sk-ali 的用途被认成 image-2。
      const mdl = modelsInLine(l);
      if (mdl && !models) models = mdl;
      if (isHeading(l) && !PASTE_NOISE_RE.test(t) && !label && !mdl) { label = t; continue; }
    }
    out.keys.push({
      key: h.key,
      label,
      base_url: base,
      models,
      note: stripMd(h.line.replace(h.key, '').replace(PASTE_URL_RE, '')).slice(0, 80),
    });
  }

  // 站点名：如果第一遍没识别到，用「key 上方第一段非 key 的内容」补全一次
  if (!siteName) {
    for (const l of lines) {
      const t = stripMd(l);
      if (!t || keyOf(l) || PASTE_URL_RE.test(l)) break;
      if (isSiteNameLine(t)) { siteName = t; break; }
      // 第一个短标题且不是用途/模型名的，当站点名
      if (isHeading(l) && !PASTE_NOISE_RE.test(t) && !PASTE_LABEL_RE.test(t) && !modelsInLine(l)) {
        siteName = t;
        break;
      }
    }
  }

  // 模型兜底：标题区里「像模型名」的行（LongCat-2.0 / image-2 这类）
  if (!modelsList) {
    for (const l of lines) {
      if (PASTE_URL_RE.test(l) || keyOf(l)) break;
      const t = stripMd(l);
      if (!t || t === siteName || PASTE_LABEL_RE.test(t) || isSiteNameLine(t) || PASTE_NOISE_RE.test(t)) continue;
      const mdl = modelsInLine(l);
      if (mdl) { modelsList = mdl; break; }
    }
  }
  if (modelsList) {
    for (const k of out.keys) if (!k.models) k.models = modelsList;
  }

  // 站点默认 base_url：站点名之后的第一个 URL（通常是 OpenAI 格式主入口）
  let defaultBase = '';
  const urlAll = text.match(PASTE_URL_RE);
  if (urlAll) {
    const nameIdx = siteName ? lines.findIndex((l) => stripMd(l) === siteName) : -1;
    for (let i = Math.max(nameIdx, 0); i < lines.length; i++) {
      const u = lines[i].match(PASTE_URL_RE);
      if (u) { defaultBase = u[0].replace(/[）)\]}>.,;；]+$/, ''); break; }
    }
  }

  // 每个 key 没认出 base_url 时，回退到站点默认 base_url
  for (const k of out.keys) {
    if (!k.base_url && defaultBase) k.base_url = defaultBase;
  }

  // 一段里常同时声明 OpenAI 与 Anthropic 两种接入点（Longcat 就是），全记下来备用，
  // 免得只剩一个、逐 key 选格式时还得回去翻原文
  const bases = [];
  for (const l of lines) {
    const m = l.match(PASTE_URL_RE);
    if (!m) continue;
    const url = m[0].replace(/[）)\]}>.,;；]+$/, '');
    const fmt = /anthropic|claude/i.test(l) ? 'anthropic' : 'openai';
    if (!bases.some((b) => b.url === url)) bases.push({ format: fmt, url });
  }

  out.site = { name: siteName, kind, base_url: defaultBase, models_list: modelsList, bases };
  return out;
}

/// 从整段文本里捞余额 / 总额 / 截止日期——「粘贴识别」和「快速登记」共用一套取数口径
function quotaFromText(raw) {
  const t = String(raw || '');
  const num = (re) => {
    const m = t.match(re);
    if (!m) return null;
    const n = parseFloat(m[1].replace(/,/g, ''));
    return Number.isFinite(n) ? n : null;
  };
  const exp = t.match(/(?:过期|到期|expires?|expire|expiry)[^\d]{0,14}(\d{4}[-/.年]\d{1,2}[-/.月]\d{1,2})/i);
  return {
    left: num(/(?:余额|剩余|left|remaining|balance)\s*[:：=]?\s*([\d][\d.,]*)/i),
    total: num(/(?:总额|总量|total|quota)\s*[:：=]?\s*([\d][\d.,]*)/i),
    expires_on: exp ? exp[1].replace(/[./]/g, '-').replace('年', '-').replace('月', '-') : '',
  };
}

const AI_PROMPT_KEYS = '下面是某个 AI 中转站 / API 的信息文本（可能乱序、可能含多个 key）。'
  + '只输出一个 JSON 本体：不要 markdown 代码块围栏，不要任何解释文字。\n'
  + '{"site":{"name":"站点名","base_urls":[{"format":"openai 或 anthropic 或 dashscope 或 other","url":"https://…"}],'
  + '"models_list":"这个站能用的模型，逗号分隔"},'
  + '"keys":[{"label":"这条 key 的用途名","key":"sk-…","base_url":"只有这条 key 走别的地址时才填，否则空字符串","models":""}],'
  + '"left":剩余额度数字或null,"total":总额度数字或null,"expires_on":"YYYY-MM-DD，没有就空字符串"}\n'
  + '规则：key 原样照抄，一个字符都不要改；文本里有几个 key 就输出几个；'
  + '同一个站的几种接入点全部放进 site.base_urls，不要拆到每条 key 上；'
  + '没有的字段留空字符串或 null，不要编造。';

/* ---------------- AI 识别的忙锁与进度 ----------------
   识别慢（十几秒到一两分钟）人又看不见它在干什么，就会连点——以前一点就是
   一轮新的识别，最后弹出一堆重复结果。现在两头一起管：
   后端 ai_ask 同时只放行一次（后来的直接被挡回去），前端在这里把
   「正在干什么、等了多少秒、模型吐到第几个字」常驻在右下角讲给人听。 */
const AI_BUSY = { on: false, t0: 0, timer: null, label: '' };

function aiProgressShow(label) {
  AI_BUSY.on = true;
  AI_BUSY.t0 = Date.now();
  AI_BUSY.label = label;
  let bar = $('ai-progress');
  if (!bar) {
    bar = el('div', { id: 'ai-progress', hidden: true },
      el('span', { class: 'aip-txt' }));
    document.body.appendChild(bar);
  }
  bar.hidden = false;
  clearInterval(AI_BUSY.timer);
  AI_BUSY.timer = setInterval(aiProgressTick, 700);
  aiProgressTick();
}

async function aiProgressTick() {
  if (!AI_BUSY.on) return;
  const bar = $('ai-progress');
  if (!bar) return;
  const sec = Math.round((Date.now() - AI_BUSY.t0) / 1000);
  let tail = '';
  try {
    const r = await invoke('action', { payload: { action: 'ai_progress' } });
    if (r && r.ok && r.text) tail = r.text;
  } catch { /* 后端正忙，这一拍只显示秒数 */ }
  const txt = bar.querySelector('.aip-txt');
  if (txt) txt.textContent = `${AI_BUSY.label} · 已等 ${sec} 秒${tail ? ' · ' + tail : ''}`;
}

function aiProgressHide() {
  AI_BUSY.on = false;
  clearInterval(AI_BUSY.timer);
  AI_BUSY.timer = null;
  const bar = $('ai-progress');
  if (bar) bar.hidden = true;
}

function aiBusyRefuse() {
  toast('上一次识别还没结束——看右下角的进度，等它出结果，不用连点', false);
}

/* ---------------- 快速登记：一段文字或一张截图 → 站点与 key 当场落盘 ----------------
   本机规则先跑（离线、不花 token）；规则连一个 key 带地址都没认出来，才交给
   设置 → AI 识别 那条通道。认出来的东西直接建成站点 + 多条 key 存进台账，
   事后在列表里逐条改——登记不再是"填完一张表才能存一条"。 */
async function intakeRegister(imageDataUrl) {
  const box = $('k-intake');
  const info = $('k-intake-info');
  const go = $('k-intake-go');
  const raw = box.value;
  if (!imageDataUrl && !raw.trim()) { toast('先把 API 信息贴进来，文字或截图都行', false); return; }
  if (AI_BUSY.on) { aiBusyRefuse(); return; }
  go.disabled = true;
  let j = null;
  let who = '本机规则';
  const p = imageDataUrl ? null : parseApiText(raw);
  if (p && ((p.keys || []).length || p.site?.base_url)) {
    j = { site: p.site, keys: p.keys, ...quotaFromText(raw) };
  } else {
    who = 'AI';
    aiProgressShow(imageDataUrl ? 'AI 读截图' : 'AI 读文本');
    info.textContent = imageDataUrl ? '正在让模型读这张截图…（进度看右下角）' : '本机规则没认出 key 或地址，交给模型读…（进度看右下角）';
    let r = null;
    try {
      r = await invoke('action', {
        payload: {
          action: 'ai_ask',
          prompt: imageDataUrl ? AI_PROMPT_KEYS : `${AI_PROMPT_KEYS}\n\n${raw}`,
          image: imageDataUrl || '',
        },
      });
    } finally {
      aiProgressHide();
      go.disabled = false;
    }
    if (!r.ok) { info.textContent = `模型没读成：${r.msg}`; toast(r.msg, false); return; }
    if (!r.json) {
      info.textContent = '模型没给出可解析的 JSON';
      toast(`模型没给出 JSON：\n${String(r.text).slice(0, 300)}`, false);
      return;
    }
    j = r.json;
  }
  const res = await saveIntake(j, who);
  go.disabled = false;
  info.textContent = res.msg;
  if (res.ok) box.value = '';
  toast(res.msg, res.ok);
}

async function saveIntake(j, who) {
  const site = j.site || {};
  const name = String(site.name || '').trim();
  const keys = (Array.isArray(j.keys) ? j.keys : []).filter((k) => k && String(k.key || '').trim());
  if (!name) return { ok: false, msg: '没认出站点名——在「＋ 添加站点」里补一个，别建出错乱的站' };
  if (!keys.length && !site.base_url) return { ok: false, msg: '这段里既没认出 key 也没认出地址，先手工登记吧' };
  // 接入点与模型清单存到站点上：一个站常同时给 OpenAI / Anthropic / DashScope 几种口
  const bases = [];
  const pushBase = (url, fmt) => {
    const u = String(url || '').trim();
    if (u && !bases.some((b) => b.url === u)) bases.push({ format: fmt || (/anthropic|claude/i.test(u) ? 'anthropic' : 'openai'), url: u });
  };
  for (const b of (site.bases || site.base_urls || [])) pushBase(b.url, b.format === 'anthropic' ? 'anthropic' : 'openai');
  pushBase(site.base_url);
  for (const k of keys) pushBase(k.base_url);
  const modelSet = [];
  const pushModels = (s) => {
    for (const m of String(s || '').split(/[,，\s]+/)) {
      if (m && !modelSet.includes(m)) modelSet.push(m);
    }
  };
  pushModels(site.models_list);
  for (const k of keys) pushModels(k.models || k.models_list);
  // 额度挂站点：文本里认出的 余额/总额 记到站点一份（没认出就不带这个字段，
  // 别把站点上已有的额度冲掉），key 上不再每条一份
  const siteItem = {
    action: 'key_upsert',
    item: {
      id: '', name, kind: site.kind || 'relay',
      base_urls: bases, models_list: modelSet.join(', '), homepage: '', note: '',
    },
  };
  if (j.left != null) siteItem.item.left = j.left;
  if (j.total != null) siteItem.item.total = j.total;
  const s = await invoke('action', { payload: siteItem });
  if (!s.ok) return { ok: false, msg: `站点没建出来：${s.msg}` };
  const siteBase = (bases.find((b) => b.format === 'openai') || bases[0] || {}).url || '';
  let done = 0;
  let firstFail = '';
  for (const k of keys) {
    const own = String(k.base_url || '').trim();
    const item = {
      id: '',
      label: String(k.label || '').trim(),
      base_url: own && own !== siteBase ? own : '',   // 跟站点一样就不重复存，留空表示"用站点的"
      key: String(k.key).trim(),
      models_list: '',                                 // 模型清单归站点，key 上不再各存一份
      expires_on: String(j.expires_on || '').trim(),
    };
    const r = await invoke('action', { payload: { action: 'key_upsert_key', site: s.site, item } });
    if (r.ok) done += 1; else if (!firstFail) firstFail = r.msg;
  }
  await load();
  S.keysOpen[s.site] = true;
  renderKeys(S.data);
  const miss = keys.length - done;
  return {
    ok: true,
    msg: `${who}认出 ${keys.length} 个密钥、${bases.length} 个接入点、${modelSet.length} 个模型：`
      + `站点「${name}」已存好` + (miss ? `，${miss} 个密钥没落盘（${firstFail}）` : '，逐条核对后可用'),
  };
}

/* ---------------- 新建账号向导 ---------------- */
// 每个 Agent 支持哪些登录方式 —— **只摆真正接通了的**，不摆点下去什么都不发生的选项。
// 官方登录 = 浏览器里登官网（不打开客户端、不动本机现在登着的号）；
// 客户端登录 = 打开官方客户端在里面登，驾驶舱读它的登录态（2026-12-17 起改叫这名）。
const METHODS = {
  browser: {
    t: '官方登录',
    d: '在浏览器窗口里登录官方账号，登录态自动带回并写进这张卡；不打开客户端，也不动本机现在登着的号。',
  },
  official: {
    t: '客户端登录',
    d: '打开官方客户端，在里面登录（验证码 / 扫码）；认出账号后自动进下一步。',
  },
  import: {
    t: '导入已有数据',
    d: '不打开客户端、不触发登录：直接读本机已经登着的登录态，并可接管或复制已有档案（对话、记忆一起带过来）。',
  },
  apikey: {
    t: 'API Key',
    d: '填上游地址与 Key 记进台账，可加进反代池供别的客户端用。',
  },
};
// 还没接通的方式：只用来说明"这条路也在规划里"，不做成能点却没反应的按钮
const METHODS_SOON = [
  { t: 'OAuth 授权', d: '走浏览器授权回调自动取凭据' },
  { t: 'Token / JSON', d: '直接粘贴 token 或凭据 JSON 落盘' },
];
const isQoderAccount = (app) => app === 'qoder-cn' || app === 'qoder';
// 官方登录（浏览器）已经接通的产品（与后端 weblogin::supports 对齐）。
// Qoder 系走 qoder_account 的官网窗口授权、TRAE CN 走 trae_auth 本地回环，
// 其余这几家走 weblogin（玻尔/AStudio 是驾驶舱窗口读 cookie，小浣熊/妙手/WorkBuddy 是浏览器 OAuth）。
// 没接通的产品点这个标签会如实说明，并给一条「改用客户端登录」的出路。
const BROWSER_WIRED = ['qoder', 'qoder-cn', 'qoder-cn-ide', 'traework-cn', 'bohrium',
  'raccoon', 'catpaw', 'workbuddy', 'workbuddy-intl', 'astudio'];
const browserWired = (app) => BROWSER_WIRED.includes(app.id);
function methodsFor(app) {
  // 官方登录（浏览器）永远排第一
  if (isQoderAccount(app.id)) return ['browser', 'apikey'];
  return app.kind === 'cli' ? ['browser', 'official', 'apikey', 'import'] : ['browser', 'official', 'import', 'apikey'];
}
// 上游预设：只预填我确信的地址，其它留空让你自己贴（填错了比不填更烦）
const PROVIDERS = [
  { n: 'OpenAI 官方', b: 'https://api.openai.com/v1' },
  { n: 'DeepSeek', b: 'https://api.deepseek.com/v1' },
  { n: 'Moonshot', b: 'https://api.moonshot.cn/v1' },
  { n: '阿里云百炼', b: 'https://dashscope.aliyuncs.com/compatible-mode/v1' },
  { n: '智谱 GLM', b: 'https://open.bigmodel.cn/api/paas/v4' },
  { n: 'SiliconFlow', b: 'https://api.siliconflow.cn/v1' },
  { n: 'OpenRouter', b: 'https://openrouter.ai/api/v1' },
  { n: '自定义', b: '' },
];

// 顺序是照着真实登录过程排的，不是照着程序内部结构排的：
// 先选方式 → 真的去登录 → 认出登的是谁（自动填基本信息）→ 才谈档案怎么带、怎么管 → 读额度 → 最后确认建卡。
const WZ_STEPS = [
  { id: 'method', t: '登录方式' },
  { id: 'login', t: '登录' },
  { id: 'setup', t: '基本信息' },
  { id: 'data', t: '数据来源' },
  { id: 'quota', t: '额度' },
  { id: 'done', t: '确认' },
];
// 登录要跳浏览器官网的那些（其余是在客户端窗口里输手机号/扫码）。
// 只影响这一步怎么跟你解释，不影响顺序——所有 Agent 走同一条流程。
const BROWSER_LOGIN = ['qoder', 'qoder-cn', 'qoder-cn-ide', 'workbuddy', 'workbuddy-intl',
  'minimax', 'traework-cn', 'codex', 'claude'];
function loginHint(app) {
  return BROWSER_LOGIN.includes(app.id)
    ? '点「打开客户端」跳到官网授权，认出账号就自动进下一步。'
    : '点「打开客户端」在窗口里登录（验证码 / 扫码），认出账号就自动进下一步。';
}
function factsLine(s) {
  const f = s.facts || {};
  const bits = [];
  if (f.who) bits.push(`登录账号 ${f.who}`);
  if (f.last_used) bits.push(`最近使用 ${f.last_used}`);
  bits.push(f.files ? `${f.files} 个文件` : '里面是空的');
  if (f.mb) bits.push(`${f.mb} MB`);
  return bits.join(' · ');
}
const ORIGIN_TXT = { adopt: '使用本机现有档案', copy: '复制一份带来对话与记忆', fresh: '从零开始，空目录' };
function openWizard() {
  const selectedApp = S.data.apps.find((a) => a.id === S.cur);
  if (isLaunchTool(selectedApp) || selectedApp?.id === 'claude-desktop') {
    if (selectedApp.installed) run('launch_app', { app: selectedApp.id });
    return;
  }
  if (selectedApp?.id === 'codex-desktop') { openChatgptAdd(selectedApp); return; }
  if (selectedApp?.id === 'zcode') { openZcodeAdd(); return; }
  if (selectedApp?.id === 'antigravity') { openAntigravityAdd(); return; }
  const app = S.data.apps.find((a) => a.id === S.cur);
  if (!app) return;
  if (!app.installed) { toast('未找到该程序的可执行文件，无法新建账号', false); return; }
  const existing = S.data.instances.filter((i) => i.app === app.id).length;
  S.wizard = {
    step: 0, app, qoderDraft: isQoderAccount(app.id) ? crypto.randomUUID() : null,
    // 官方登录（浏览器）：窗口的 cookie 罐按这次添加的草稿 id 隔离（同一个草稿重开窗口还认上次的会话）
    draft: crypto.randomUUID(), browserFlow: null,
    m: methodsFor(app)[0],
    name: `账号${existing + 1}`,
    workdir: S.data.instances.find((i) => i.app === app.id)?.workdir || '',
    created: null,
    mode: app.isolatable ? 'isolate' : 'swap',
    // 'auto' = 由后端按"默认档案 > 已有账号 > 空档"的规则挑；用户点了具体选项就写死
    origin: 'auto',
    sources: null, recommend: '', recommend_from: '', claimed_by: '',
    up: { name: '', base: '', key: '', models: '' },   // API Key 方式的上游信息
    login: null,        // 第 2 步读到的"本机现在登的是谁"
    web: null,          // 第 5 步读到的官网逐资源包额度
    opened: false, nameTouched: false, credits: null,
    plan: 'new', claimer: '',
    poll: null,
  };
  $('wizard').hidden = false;
  $('wz-title').textContent = `添加 ${app.name} 账号`;
  renderWizard();
  if (!S.wizard.qoderDraft) loadSeedSources();
}
// 「本机有哪些档案可带过来」要现算体积（可能上 GB）+ 探是谁在用，只在打开向导时点一次
async function loadSeedSources() {
  const w = S.wizard;
  if (!w) return;
  if (w.app.identity_only) {
    w.sources = []; w.recommend = 'identity_only'; w.origin = 'identity_only'; w.mode = 'app'; w.claimer = '';
    renderWizard(); return;
  }
  const r = await run('seed_sources', { app: w.app.id });
  if (!r || !r.ok || S.wizard !== w) return;
  w.sources = r.sources || [];
  w.recommend = Array.isArray(w.app.independent_windows) && r.recommend === 'copy' ? 'fresh' : (r.recommend || '');
  w.recommend_from = r.recommend_from || '';
  w.claimed_by = r.default_claimed_by || '';
  renderWizard();
}
// 第 2 步：读"这台机器现在登的是谁"。认出来了就顺手把基本信息填上、自动进下一步。
/// 卡名直接当 Windows 文件名用：`< > : " | ? * / \` 和控制字符一律拿掉，
/// 尾点的空格也去不掉就整体不用。向导最初用打码账号名预填（`demo***@example.test`
/// 这种），里面的 `*` 会让账号文件写不进去（DSH 2026-10-17 实测建卡到一半失败）。
// 卡名上限跟后端 registry::bad_account_name 的 60 字对齐（两处必须一致，否则界面放过去、后端拒绝）
const NAME_MAX = 60;
function safeCardName(s) {
  let t = String(s || '').replace(/[<>:"|?*\\/\x00-\x1f]/g, '').replace(/[. ]+$/, '').trim();
  // 登录读到的账号名多是「昵称〈邮箱〉」：邮箱那段当卡名没用，还容易顶到长度上限
  const noMail = t.replace(/[〈(（]\s*[^〈〉()（）]*@[^〈〉()（）]*\s*[〉)）]\s*$/, '').trim();
  if (noMail) t = noMail;
  return Array.from(t).slice(0, NAME_MAX).join('').trim();
}
// 名字为什么不能用：与后端同一套规则，先在这里拦住，别等建卡那一步才弹错
function nameProblem(s) {
  const t = String(s || '').trim();
  if (!t) return '名称不能为空（也不能只剩文件名不认的字符）';
  for (const ch of t) {
    if ('<>:"|?*\\/'.includes(ch)) return `名称里不能有 ${ch}（Windows 文件名不认）`;
    if (ch.charCodeAt(0) < 0x20) return '名称里不能有控制字符';
  }
  if (t.includes('..')) return '名称里不能有 ..';
  if (/[. ]$/.test(t)) return '名称结尾不能是点或空格';
  if (Array.from(t).length > NAME_MAX) return `名称太长了（最多 ${NAME_MAX} 个字）`;
  return '';
}
// 名字不合格就当场跳回「基本信息」并选中输入框：让人自己去翻是哪一步要改，等于让人白跑一趟
function wzFixName(why) {
  const w = S.wizard;
  if (!w) return;
  if (why) toast(why, false);
  const si = WZ_STEPS.findIndex((s) => s.id === 'setup');
  if (w.step !== si) { w.step = si; renderWizard(); }
  const inp = $('wz-body') && $('wz-body').querySelector('input');
  if (inp) { inp.focus(); inp.select(); }
}
async function wzReadLogin(auto) {
  const w = S.wizard;
  if (!w) return null;
  const r = await run('machine_login', { app: w.app.id, refresh: true });
  if (S.wizard !== w) return null;
  const before = JSON.stringify(w.login || null);
  w.login = r && r.ok !== undefined ? r : null;
  const L = w.login;
  if (L && L.ok && L.account) {
    const dup = S.data.instances.find(
      (i) => i.app === w.app.id && (w.app.identity_only
        ? !!L.user_id && i.quota?.user_id === L.user_id
        : i.quota?.user_id === L.user_id || i.quota?.local_account === L.account));
    L.card = dup ? dup.name : '';
    // 名字跟着"最新读到的那个号"走：她在客户端里来回切号时，第一次读到的号不算数。
    // 只有她自己动过名称输入框才不再覆盖（nameTouched）。
    if (!w.nameTouched) w.name = safeCardName(L.account) || w.name;
    if (auto && w.step === 1 && !dup) { w.step = 2; renderWizard(); return L; }
  }
  // 轮询（每 3 秒一次）读到的东西跟上次一模一样时别整页重画：
  // 重画会把正文里的按钮连同监听一起换掉，正好在点击之间重画一次，
  // 那一下点击就落在了一个已经被替换掉的元素上——"点了没反应"就是这么来的。
  if (!auto || JSON.stringify(w.login || null) !== before) renderWizard();
  return L;
}
function stopWzPoll() {
  if (S.wizard && S.wizard.poll) { clearInterval(S.wizard.poll); S.wizard.poll = null; }
}
// 打开客户端 + 每 3 秒读一次登录状态，认出账号就停（不再空跑子进程）
async function wzOpenClient() {
  const w = S.wizard;
  if (!w) return;
  const r = await run('launch_app', { app: w.app.id });
  if (!r || !r.ok) { toast(r && r.msg ? r.msg : '打不开客户端', false); return; }
  w.opened = true;
  // 读不到登录态的程序（Marvis 这类没有登记本机直读通道的）：说清楚"不会自动进
  // 下一步"，别让人对着一个不动的干等——以前她点完"打开客户端"就是这么卡住的
  const a = (S.data.apps || []).find((x) => x.id === w.app.id);
  const blind = a && !a.local_identity && !a.local_quota && !a.web_quota;
  toast(
    blind
      ? `${r.msg || '已打开客户端'}。这个程序的登录态驾驶舱读不到，不会自动进下一步——`
        + '在里面登录完，点「跳过此步」继续建卡。'
      : r.msg || '已打开客户端，请在窗口里登录',
    true);
  stopWzPoll();
  if (blind) { renderWizard(); return; }
  w.poll = setInterval(async () => {
    if (!S.wizard || S.wizard !== w) { stopWzPoll(); return; }
    const L = await wzReadLogin(true);
    if (L && L.ok && L.account) stopWzPoll();
  }, 3000);
  renderWizard();
}
// Trae 浏览器授权：起一次本地回环，用户在浏览器里登录完，账号身份自动带回来。
// 成功后把 flow_id 记在向导上，建卡完成时再落到这张卡自己的窗口（trae_oauth_apply）。
async function traeBrowserLogin(w, enterprise, ev) {
  if (!w) return;
  const b = ev && ev.currentTarget;
  const old = b ? b.textContent : '';
  if (b) { b.disabled = true; b.textContent = '等待浏览器…'; }
  try {
    const r = await run('trae_oauth_start', { app: w.app.id, enterprise });
    if (!r || !r.ok) { toast((r && r.msg) || '发起浏览器授权失败', false); return; }
    if (!r.opened) toast(`浏览器没自动打开，手动访问这个地址：${r.url}`, false);
    else toast('已在浏览器里打开 Trae 授权页，登录并同意后这里会自动继续', true);
    w.traeFlow = r.flow_id;
    stopWzPoll();
    w.poll = setInterval(async () => {
      if (S.wizard !== w) { stopWzPoll(); return; }
      const st = await run('trae_oauth_status', { app: w.app.id, flow_id: r.flow_id });
      if (!st || st.status === 'waiting') return;
      stopWzPoll();
      if (st.status === 'success') {
        w.login = {
          ok: true, account: st.account, user_id: st.user_id,
          user_type: st.enterprise ? 'enterprise' : 'credits',
          source: 'server', from: 'browser',
        };
        if (!w.nameTouched) w.name = safeCardName(st.account) || w.name;
        w.step = 2;
        renderWizard();
        return;
      }
      w.login = { ok: false, err: st.detail || '浏览器授权没有完成' };
      renderWizard();
    }, 1500);
  } finally {
    if (b && b.isConnected) { b.disabled = false; b.textContent = old; }
  }
}
// 官方登录（浏览器）：驾驶舱自己的 WebView2 窗口打开厂商官网登录页，登录完从窗口的
// cookie 罐里取回登录态（玻尔·科学空间：brmToken）。不打开客户端，也不动本机登着的号。
async function cancelBrowserLogin(w) {
  if (!w) return;
  const fid = w.browserFlow;
  w.browserFlow = null;
  stopWzPoll();
  if (fid) await invoke('action', { payload: { action: 'browser_login_cancel', app: w.app.id, flow_id: fid } }).catch(() => {});
  w.login = null;
  renderWizard();
}
async function webBrowserLogin(w, ev) {
  if (!w) return;
  const b = ev && ev.currentTarget;
  const old = b ? b.textContent : '';
  if (b) { b.disabled = true; b.textContent = '等待浏览器…'; }
  try {
    const r = await run('browser_login_start', { app: w.app.id, draft: w.draft });
    if (!r || !r.ok) { toast((r && r.msg) || '打不开登录窗口', false); return; }
    w.browserFlow = r.flow_id;
    stopWzPoll();
    w.poll = setInterval(async () => {
      if (S.wizard !== w) { stopWzPoll(); return; }
      const st = await invoke('action', { payload: { action: 'browser_login_status', app: w.app.id, flow_id: r.flow_id } })
        .catch(() => null);
      if (!st) return;
      if (st.status === 'waiting') return;
      stopWzPoll();
      if (st.status === 'success') {
        const q = st.quota || null;
        w.login = {
          ok: true, account: st.account, user_id: st.user_id,
          user_type: q && q.user_type, left: q && q.left, total: q && q.total,
          used: q && q.used, expires_on: q && q.expires_on, plan_name: q && q.plan_name,
          account_only: !!(q && q.account_only), live_error: (q && q.live_error) || '',
          portions: (q && q.portions) || [], source: (q && q.source) || 'server', from: 'browser',
        };
        if (q && !q.account_only) {
          w.credits = (q.portions || []).map((p) => ({
            label: p.label, left: p.left, total: p.total, expires_on: p.expires_on, unit: p.unit,
          }));
          w.quotaTried = true;
        }
        if (!w.nameTouched) w.name = safeCardName(st.account) || w.name;
        w.step = 2;
        renderWizard();
        return;
      }
      w.login = { ok: false, err: st.detail || '浏览器登录没有完成' };
      w.browserFlow = null;
      renderWizard();
    }, 1500);
  } finally {
    if (b && b.isConnected) { b.disabled = false; b.textContent = old; }
  }
}
function windowGuide(app) {
  return app.id === 'traework-cn'
    ? '日常窗口沿用原客户端的本地对话，账号在客户端内切换。独立窗口单独保存对话。'
    : '建卡后，在账号卡上选择启动实例或在原客户端换号。';}

function renderWizard() {
  const w = S.wizard;
  const body = $('wz-body');
  clear(body);
  const steps = el('ol');
  WZ_STEPS.forEach((s, idx) => {
    steps.appendChild(el('li', { class: idx === w.step ? 'on' : (idx < w.step ? 'done' : '') },
      el('i', {}, String(idx + 1)), s.t));
  });
  clear($('wz-steps'));
  $('wz-steps').append(...steps.children);

  const sid = WZ_STEPS[w.step].id;
  $('wz-back').toggleAttribute('disabled', w.step === 0);
  const next = $('wz-next');
  clear(next);
  // 正在等后端回话时（wzBusy）保持"读取中…/处理中…"和禁用态，
  // 别让一次轮询重画把这一步的反馈擦掉
  if (!wzBusy) next.disabled = false;
  next.append(wzNextLabel(sid, w));

  if (isQoderAccount(w.app.id) && w.m === 'browser') {
    if (sid === 'login') {
      next.textContent = '继续';
      body.append(el('p', {}, w.login?.account ? `已授权「${w.login.account}」` : '请在专用官网窗口登录这张卡所属的 Qoder 账号。'),
        btn('打开官网登录窗口', 'primary', () => qoderLogin(w.app.id, '', w)),
        btn('稍后授权', 'sm', () => { cancelQoderLogin(w.app.id, '', w); w.login = null; w.step++; renderWizard(); }));
      return;
    }
    if (sid === 'quota') {
      body.append(el('p', {}, w.login ? '建卡时会保存这次登录读取的逐包额度。' : '可在建卡后授权并读取额度。'));
      return;
    }
  }
  /* ---- ① 登录方式 ---- */
  if (sid === 'method') {
    const tabs = el('div', { class: 'mtabs' });
    for (const key of methodsFor(w.app)) {
      const b = el('button', { type: 'button', class: `mtab${w.m === key ? ' on' : ''}` }, METHODS[key].t);
      b.addEventListener('click', () => {
        if (w.m === key) return;
        // 换方式＝这次登录作废：上一个方式的会话/授权不能带到新方式里
        if (w.m === 'browser') {
          if (w.browserFlow) invoke('action', { payload: { action: 'browser_login_cancel', app: w.app.id, flow_id: w.browserFlow } }).catch(() => {});
          if (isQoderAccount(w.app.id)) cancelQoderLogin(w.app.id, '', w);
          if (w.app.id === 'traework-cn' && w.traeFlow) invoke('action', { payload: { action: 'trae_oauth_cancel', app: w.app.id, flow_id: w.traeFlow } }).catch(() => {});
        }
        stopWzPoll();
        w.m = key; w.login = null; w.browserFlow = null; w.traeFlow = null;
        w.web = null; w.credits = null; w.quotaTried = false;
        renderWizard();
      });
      tabs.appendChild(b);
    }
    for (const s of METHODS_SOON.filter(s => !isQoderAccount(w.app.id) || !s.t.includes('OAuth'))) {
      tabs.appendChild(el('button', {
        type: 'button', class: 'mtab soon', disabled: '',
        title: `${s.d}（还没接通）`,
      }, s.t));
    }
    body.append(tabs, el('div', { class: 'mdesc' }, w.qoderDraft && w.m === 'browser' ? '在这张卡自己的官网窗口登录，逐包额度会随卡保存。' : METHODS[w.m].d));
  }

  /* ---- ③ 基本信息（上一步已经认出登的是谁，这里默认填好） ---- */
  if (sid === 'setup') {
    const nameIn = el('input', { value: w.name, placeholder: '账号名称，如 备用号 / 公司号' });
    nameIn.addEventListener('input', () => { w.name = nameIn.value; w.nameTouched = true; });
    const wdIn = el('input', { value: w.workdir, placeholder: '默认工作目录（可选）' });
    wdIn.addEventListener('input', () => { w.workdir = wdIn.value; });
    const L = w.login || {};
    const who = L.ok && L.account
      ? el('div', { class: 'hintline' },
          `这一步的名字是从登录状态里读出来的：${L.account}`
          + `${L.user_type ? ` · 套餐 ${L.user_type}` : ''}`
          + `${L.user_id ? ` · ID ${String(L.user_id).slice(0, 8)}…` : ''}`
          + (L.card ? `。这个号已经有卡片「${L.card}」了，建议别再建重复的。` : '。想改成别的名字直接编辑上面这格。'))
      : el('div', { class: 'hintline bad' },
          '未能确认登录身份。可返回登录步骤重新读取，也可手动填写账号名称。');
    body.append(
      who,
      el('div', { class: 'row' }, el('label', {}, '名称'), nameIn),
      el('div', { class: 'row' },
        el('label', {}, '工作目录', ihelp('这个账号打开时先进哪个项目文件夹，放 D 盘也可以。'
          + '档案（登录态、设置、缓存）在哪、要不要搬，下一步单独问。')),
        el('div', { class: 'ctlrow browse' }, wdIn,
          browseBtn(() => wdIn.value, (v) => { wdIn.value = v; w.workdir = v; }))));
  }

  /* ---- ④ 数据来源 + 怎么管 ---- */
  if (sid === 'data') {
    if (isQoderAccount(w.app.id) && w.m !== 'apikey') {
      w.origin = 'fresh'; w.claimer = ''; w.plan = 'new';
      body.append(el('p', {}, '为这个账号创建独立卡片。浏览器授权只用于查询额度，客户端档案可在卡片上单独管理。'));
    } else if (w.app.identity_only) {
      w.origin = 'identity_only'; w.mode = 'app'; w.claimer = ''; w.plan = 'new';
      body.append(el('p', {}, '只登记账号身份，不接管共享档案。'),
        el('div', { class: 'hintline' }, '超级小爱与小米互联共用宿主。这张卡不复制、不移动、不认领它的资料目录，也不保存登录令牌。'),
        el('p', {}, '账号在官方客户端内切换；驾驶舱暂不支持自动换号或隔离多开。'));
    } else if (w.m === 'apikey') {
      body.append(
        el('p', {}, 'API Key 账号＝一个上游 + 一把 key：登录态不在本地，没有对话可继承，从空档开始。'));
    } else {
      const srcs = w.sources;
      if (!srcs) {
        body.appendChild(el('div', { class: 'hintline' }, '正在读取本机档案及关联账号…'));
      } else if (!w.app.isolatable) {
        /* 单窗口换号的产品：这台机器上就一份档案，账号在客户端里切。
           对话与记忆是所有账号共用的，不存在"这个账号自己的数据"，
           所以这一步不再让她挑目录——挑不出来，也不该挑。 */
        const prof = srcs.find((s) => s.kind === 'profile');
        const acct = (w.login && w.login.account) || w.name.trim();
        const claimer = (prof && prof.facts && prof.facts.claimed_by) || '';
        w.origin = 'adopt';
        // plain（Marvis 这类原生桌面端）连"换号挂 junction"都不适用：
        // 打开就是 launch_app 直接开主程序，磁盘上一个字节都不动
        w.mode = w.app.kind === 'plain' ? 'app' : 'swap';
        w.claimer = claimer;
        body.append(
          el('p', {}, Array.isArray(w.app.independent_windows) ? '这张账号卡可以使用原客户端，也可以单独启动。' : '这个程序在这台机器上只有一份档案，账号在客户端里切换。',
            ihelp(Array.isArray(w.app.independent_windows) ? '换号使用原客户端的档案。多开时，独立窗口保存自己的登录、设置和缓存。' : '对话历史、记忆、设置都在这同一份档案里，所有账号共用。'
              + '建这张卡不搬、不复制、不删任何文件，只记下"这份档案现在登的是哪个号"，让额度提醒对得上人。')),
          el('div', { class: 'hintline' },
            `档案位置：${prof ? prof.path : '（没登记到路径）'}`
            + (prof && prof.has_data ? ` · ${factsLine(prof)}` : '')),
          el('p', { style: 'margin-top:14px' }, '账号与档案的关联方式'));
        const pick = (v, title, desc, mark) => {
          const c = el('div', { class: 'choice', aria: { checked: (w.plan || 'new') === v } },
            el('div', {},
              el('div', { class: 't' }, title, mark ? el('span', { class: 'recmk' }, '推荐') : null),
              el('div', { class: 'd' }, desc)));
          c.addEventListener('click', () => { w.plan = v; renderWizard(); });
          return c;
        };
        body.appendChild(pick('new', `新建一张卡，登记为「${acct || '这个账号'}」`,
          claimer && claimer !== acct
            ? `原来那张「${claimer}」不删，标成"已让位"留着看历史额度；这份档案之后归新卡。`
            : '这份档案现在登的就是它，建完卡名字和登录态直接对得上。'));
        if (claimer && claimer !== acct) {
          body.appendChild(pick('rebind', `不新建，把「${claimer}」那张卡改绑成「${acct}」`,
            '一份档案挂一张卡。卡片名字跟着现在登录的号变，额度按当前读数重写。', true));
        }
        body.appendChild(el('div', { class: 'hintline' },
          Array.isArray(w.app.independent_windows) ? windowGuide(w.app) : w.app.kind === 'plain'
            ? '管理方式：不支持独立数据目录，账号靠客户端里切换'
              + '（退出登录 → 登另一个号）。'
            : '管理方式：不能同时多开，账号靠客户端里切换'
              + '（退出登录 → 登另一个号），一次一个。驾驶舱不会为了换号去关你的程序。'));
      } else {
        const prof = srcs.find((s) => s.kind === 'profile');
        const insts = srcs.filter((s) => s.kind === 'instance' && s.has_data);
        body.appendChild(el('p', {}, '选择新实例使用的档案。'));
        const mkChoice = (origin, title, desc, path, enabled, from) => {
          const c = el('div', {
            class: `choice${enabled ? '' : ' off'}`,
            aria: { checked: w.origin === origin || (w.origin === 'auto' && w.recommend === origin) },
          },
            el('div', {},
              el('div', { class: 't' }, title, w.recommend === origin ? el('span', { class: 'recmk' }, '推荐') : null),
              el('div', { class: 'd' }, desc),
              path ? el('div', { class: 'd' }, `位置：${path}`) : null));
          if (enabled) c.addEventListener('click', () => { w.origin = origin; w.from = from || ''; renderWizard(); });
          return c;
        };
        if (prof) {
          body.appendChild(mkChoice('adopt', '使用本机现有档案',
            `${factsLine(prof)}。${prof.note}。不搬家、不复制：这张卡就挂在程序现在用的那份档案上，`
            + '以后换到别的号，是在它同级把它改名让位，随时换得回来。',
            prof.path, prof.has_data && !prof.junction, prof.path));
        }
        if (insts.length) {
          // CLI 产品不给"复制"：登录态是目录里的一个 JSON，复制会把上一个号的
          // API Key / ChatGPT 令牌原样带进新号，登进去还是旧号
          const cli = w.app.kind === 'cli';
          body.appendChild(mkChoice('copy', `从已有账号「${insts[0].name}」复制一份`,
            cli ? '命令行实例的配置目录包含凭据，已禁用复制。'
              : `${insts.map((s) => `${s.title || s.name}：${factsLine(s)}`).join('；')}。`
                + '整份复制过来，原来那张卡不动。想拿旧号的对话开一个新号时才选这个。',
            insts.length === 1 ? insts[0].path : '', !cli, insts[0].path));
        }
        body.appendChild(mkChoice('fresh', '创建空白档案',
          '新实例使用独立的空目录，首次启动需登录。',
          '', true));
        if (Array.isArray(w.app.independent_windows)) {
          body.appendChild(el('p', {}, windowGuide(w.app)));
        } else {
          body.appendChild(el('p', { style: 'margin-top:14px' }, '实例运行方式'));
          const iso = el('div', { class: 'choice', aria: { checked: w.mode === 'isolate' } },
            el('div', {},
              el('div', { class: 't' }, '独立实例'),
              // 隔离参数各家不同：electron 系 --user-data-dir，CLI 系是环境变量
              el('div', { class: 'd' }, w.app.kind === 'cli'
                ? `启动时把 ${w.app.env || '数据目录'} 指向这个账号的目录，可以同时开多个账号窗口。`
                : '启动时传 --user-data-dir，可以同时开多个账号窗口。')));
          const swp = el('div', { class: 'choice', aria: { checked: w.mode === 'swap' } },
            el('div', {},
              el('div', { class: 't' }, '切换默认档案'),
              el('div', { class: 'd' }, '把默认档案目录指向这个账号（NTFS junction，零额外空间）。')));
          iso.addEventListener('click', () => { w.mode = 'isolate'; renderWizard(); });
          if (w.app.swap_ok) swp.addEventListener('click', () => { w.mode = 'swap'; renderWizard(); });
          body.appendChild(iso);
          if (w.app.swap_ok) body.appendChild(swp);
        }
      }
    }
  }

  /* ---- ② 登录：先真的登进去，后面所有信息都从这次登录里读 ---- */
  if (sid === 'login') {
    if (w.m === 'apikey') {
      const up = w.up;
      const chips = el('div', { class: 'chips' });
      for (const p of PROVIDERS) {
        const b = el('button', { type: 'button', class: `chip${up.name === p.n ? ' on' : ''}` }, p.n);
        b.addEventListener('click', () => { up.name = p.n; up.base = p.b; renderWizard(); });
        chips.appendChild(b);
      }
      const f = (label, key, ph, type) => {
        const inp = el('input', { type: type || 'text', placeholder: ph, value: up[key] });
        inp.addEventListener('input', () => { up[key] = inp.value; });
        return el('div', { class: 'row' }, el('label', {}, label), inp);
      };
      const ta = el('textarea', { rows: '3', placeholder: '每行一个模型 ID，也可用逗号分隔' });
      ta.value = up.models;
      ta.addEventListener('input', () => { up.models = ta.value; });
      const fb = el('button', { type: 'button', class: 'btn sm' }, '从上游获取');
      fb.addEventListener('click', async () => {
        fb.disabled = true;
        const r = await invoke('action', { payload: { action: 'key_probe_models', base: up.base, key: up.key } });
        fb.disabled = false;
        if (!r.ok) { toast(`拉不到模型：${r.msg}`, false); return; }
        up.models = (r.models || []).join('\n');
        toast(r.msg, true);
        renderWizard();
      });
      body.append(
        el('p', {}, w.created
          ? '上游信息已记进台账，账号也建好了。'
          : '填上游地址与 Key。点「添加账号并打开」会一次做完：记进台账 → 建账号 → 切换并打开。'),
        el('div', { class: 'flabel' }, '上游'),
        chips,
        f('名称', 'name', '这个上游叫什么，会显示在台账里'),
        f('Base URL', 'base', 'https://…/v1'),
        f('API Key', 'key', 'sk-…', 'password'),
        el('div', { class: 'flabel' }, '模型列表（可留空，之后在「API」页补）'),
        ta,
        el('div', { class: 'row' }, el('label', {}, ''), el('span', { class: 'grow' }), fb),
        el('div', { class: 'hintline' },
          '只记进台账，不动这个 Agent 的配置文件。',
          ihelp('记好之后：在「密钥管理」可查看 / 复制、加进反代池；'
            + '也可点「接入」把模型写进 Qoder / WorkBuddy 的自定义模型配置（写前自动备份，可逐条撤掉）。')));
    } else {
      const importing = w.m === 'import';
      const browser = w.m === 'browser';
      if (browser && !isQoderAccount(w.app.id)) {
        // 官方登录（浏览器）：驾驶舱自己的窗口登官网，登录态写进这张卡；不动本机客户端登着的号
        if (w.app.id === 'traework-cn') {
          // Trae CN：登录态是**单点**的——在客户端里登新号会把原来那个号踢下线
          // （旧 token 立刻 401）。所以添号走浏览器授权：驾驶舱自己拿 token 写进
          // 这张卡自己的窗口，默认档案一个字节都不动（2026-12-14）。
          body.append(
            el('p', {}, '用浏览器授权登录：不打开客户端，也不动本机现在登着的号。'),
            el('div', { class: 'ctlrow' },
              btn('浏览器授权（个人版）', 'primary', (ev) => traeBrowserLogin(w, false, ev)),
              btn('浏览器授权（企业版）', 'primary', (ev) => traeBrowserLogin(w, true, ev)),
              btn('取消', 'sm', () => run('trae_oauth_cancel', { app: w.app.id, flow_id: w.traeFlow || '' }))),
            el('div', { class: 'hintline' },
              '企业席位（1371 这类）请点企业版：它走 console.enterprise.trae.cn 的授权页，'
              + '个人版页面进不去企业席位。授权完成后会自动带回账号，接着往下走。'),
          );
        } else if (browserWired(w.app)) {
          const BROWSER_HINT = {
            bohrium: '用浏览器登录：驾驶舱打开自己的登录窗口，登录完自动带回账号与光子额度。',
            astudio: '用浏览器登录：驾驶舱打开讯飞登录窗口，登录完自动带回账号与积分。',
            raccoon: '用浏览器授权登录：在默认浏览器里登录小浣熊并同意授权，完成后自动带回账号。',
            catpaw: '用浏览器登录：在默认浏览器里登录妙手，登录成功后自动带回账号。',
            workbuddy: '用浏览器登录：在默认浏览器里登录 WorkBuddy 账号，登录成功后自动带回账号与额度。',
            'workbuddy-intl': '用浏览器登录：在默认浏览器里登录 WorkBuddy AI 账号，登录成功后自动带回账号与额度。',
          };
          const WINDOWED = ['bohrium', 'astudio'].includes(w.app.id);
          body.append(
            el('p', {}, BROWSER_HINT[w.app.id] || '用浏览器登录：登录完自动带回账号。'),
            el('div', { class: 'ctlrow' },
              btn('浏览器官方登录', 'primary', (ev) => webBrowserLogin(w, ev)),
              btn('取消', 'sm', () => cancelBrowserLogin(w))),
            el('div', { class: 'hintline' },
              WINDOWED
                ? '在窗口里扫码 / 输验证码登录即可。登录态会存进这张卡，本机客户端现在登着的号不受影响。'
                : '会在默认浏览器打开官方登录页，登录完成后这里自动继续；不启动本机客户端，也不动它现在登着的号。'),
          );
        } else {
          body.append(
            el('p', {}, `${w.app.name} 还没接通浏览器官方登录。`),
            el('div', { class: 'ctlrow' },
              btn('改用客户端登录', 'primary', () => { w.m = 'official'; renderWizard(); })),
            el('div', { class: 'hintline' },
              '已经接通浏览器官方登录的：Qoder / Qoder CN / TRAE CN / 玻尔·科学空间 / 小浣熊 / 妙手 / WorkBuddy / AStudio。其余 Agent 先用「客户端登录」。'));
        }
        const L = w.login;
        if (L && !L.ok && L.err) body.appendChild(el('div', { class: 'hintline bad' }, L.err));
        if (L && L.ok && L.account) {
          body.append(
            el('ol', { class: 'wl' },
              el('li', { class: 'ok' }, `登录到了「${L.account}」${L.user_type ? `（${L.user_type}）` : ''}`),
              L.account_only
                ? el('li', { class: 'ok' }, `没有可查的余额：${L.live_error || '厂商没有可调的余额接口'}`)
                : el('li', { class: 'ok' }, `额度：剩 ${nfmt(L.left)} / 共 ${nfmt(L.total)}`
                  + `${L.used != null ? ` · 已用 ${nfmt(L.used)}` : ''}`
                  + `${L.expires_on ? ` · ${L.expires_on} 到期` : ''}`
                  + `${L.plan_name ? ` · ${L.plan_name}` : ''}`),
              el('li', {}, `ID ${String(L.user_id || '').slice(0, 8)}…`),
              L.card ? el('li', { class: 'ok' }, `这个号已经有卡片「${L.card}」了`) : null),
            L.card
              ? el('div', { class: 'hintline' }, '建议直接用那张卡，别再建一张——两张卡指向同一个号，额度会记成两份。')
              : null);
        }
      }
      if (!browser) body.append(
        el('p', {}, importing
          ? '登录状态已在档案里，直接读取即可。'
          : loginHint(w.app)),
        el('div', { class: 'ctlrow' },
          ...(importing ? [] : [btn('▶ 打开客户端登录', w.app.id === 'traework-cn' ? 'sm' : 'primary', wzOpenClient)]),
          btn(importing ? '读取登录状态' : '重新读取', 'sm', async (ev) => {
            // 读一次要几秒，按钮上得当场有动静，否则看着就是"点了没反应"
            const b = ev && ev.currentTarget;
            const old = b ? b.textContent : '';
            if (b) { b.disabled = true; b.textContent = '读取中…'; }
            try { await wzReadLogin(true); }
            finally { if (b && b.isConnected) { b.disabled = false; b.textContent = old; } }
          }, '打开客户端后每 3 秒也会自动重读；等不及就点这个立刻再读一次'),
          btn('跳过此步', 'sm', () => { w.step += 1; renderWizard(); })));
      const L = w.login;
      if (!browser) {
        if (L && !L.ok) {
          body.appendChild(el('div', { class: 'hintline bad' },
            L.unsupported
              ? `${L.msg || '这个程序没有登记本机直读通道，登录态读不了'}。这一步跳过也行：后面自己起名字、自己填额度。`
              : `${L.err || L.msg || '读不到登录状态'}。这一步跳过也行：后面自己起名字、自己填额度。`));
        } else if (L) {
          body.append(
            el('ol', { class: 'wl' },
              el('li', { class: 'ok' }, `${L.identity_cached ? '本机缓存身份' : '登录到了'}「${L.account}」${L.user_type ? `（${L.user_type}）` : ''}`),
              // 只有登录身份、没有余额接口的店（MiMo/Antigravity/Coze）：不能说"剩 0 / 共 0"——
              // 那不是没读到，是厂商根本没有这一项。live_error 里那句为什么照原样带上。
              L.account_only
                ? el('li', { class: 'ok' }, L.identity_only
                  ? `积分缓存没读到：${L.quota_error || '先在客户端打开一次积分页'}`
                  : `没有可查的余额：${L.live_error || '厂商没有可调的余额接口'}`)
                : el('li', { class: 'ok' }, `积分：剩 ${nfmt(L.left)} / 共 ${nfmt(L.total)}`
                  + `${L.used != null ? ` · 已用 ${nfmt(L.used)}` : ''}`
                  + `${L.expires_on ? ` · ${L.expires_on} 重置` : ''}`
                  + `${L.plan_name ? ` · ${L.plan_name}` : ''}`),
              el('li', {}, L.auth_from ? `登录档案 ${L.auth_from}` : `ID ${String(L.user_id || '').slice(0, 8)}…`),
              L.card ? el('li', { class: 'ok' }, `这个号已经有卡片「${L.card}」了`) : null),
            L.card
              ? el('div', { class: 'hintline' }, '建议直接用那张卡，别再建一张——两张卡指向同一个号，额度会记成两份。')
              : null);
        }
      }
    }
  }

  /* ---- ⑤ 额度：只自动读（官网逐包 → 服务端 → 本机），界面上不手填 ---- */
  if (sid === 'quota') {
    if (w.app.identity_only) {
      w.quotaTried = true;
      const L = w.login || {};
      const parts = (L.ok && Array.isArray(L.portions)) ? L.portions : [];
      // 只搬这一层：卡上写的就是读到的数，没读到就留空，绝不用 0 顶替
      w.credits = parts.map((p) => ({
        label: p.label, left: p.left, total: p.total, expires_on: p.expires_on, unit: p.unit,
      }));
      if (L.ok && L.left != null) {
        body.append(
          el('p', {}, `积分：剩 ${nfmt(L.left)} / 共 ${nfmt(L.total)}`
            + `${L.used != null ? ` · 已用 ${nfmt(L.used)}` : ''}`),
          el('div', { class: 'hintline' },
            `${L.plan_name ? `套餐 ${L.plan_name}` : '套餐未给出'}`
            + `${L.expires_on ? ` · ${L.expires_on} 重置` : ''}`),
          el('div', { class: 'hintline' }, L.quota_note || '来源：小爱客户端本地缓存'),
          el('div', { class: 'ctlrow' }, btn('重新读取积分', 'sm', async () => {
            await wzReadLogin(true); renderWizard();
          }, '再读一次小爱客户端的本地积分缓存（不联网）')),
          el('div', { class: 'hintline' }, '积分只从小爱客户端的本地缓存读，驾驶舱不联网、不拿你的令牌；打开客户端会自动更新。'
            + '继续下一步即可登记身份卡。'));
      } else {
        body.append(
          el('p', {}, `积分这次没读到：${L.quota_error || '请先在客户端打开一次「我的积分」页'}`),
          el('div', { class: 'hintline' }, '身份已经读到了，可以先建卡；之后在卡片上点「刷新额度」再试。'));
      }
      return;
    }
    w.credits = w.credits || [];
    // 官方登录（浏览器）：额度已经在登录那一步用浏览器会话读回来了，
    // 这里绝不再去读本机客户端的登录态——那读的是另一个号。
    if (w.m === 'browser' && !isQoderAccount(w.app.id) && w.app.id !== 'traework-cn'
        && w.login && w.login.from === 'browser') {
      const L = w.login;
      const src = el('div', { class: 'hintline' });
      if (L.account_only) {
        src.append(`「${L.account}」：${L.live_error || '厂商没有可调的余额接口'}`);
      } else {
        src.append(`浏览器登录读数：${L.account} · 剩 ${nfmt(L.left)} / 共 ${nfmt(L.total)}`
          + `${L.used != null ? ` · 已用 ${nfmt(L.used)}` : ''}`
          + `${L.expires_on ? ` · ${L.expires_on} 到期` : ''}`
          + `${L.plan_name ? ` · 套餐 ${L.plan_name}` : ''}`);
        if (L.live_error) src.appendChild(el('div', { class: 'hintline bad' }, L.live_error));
      }
      body.append(
        el('p', {}, '额度随这次浏览器登录一起读回来了，建卡时会一起保存。'),
        src,
        (w.credits || []).length ? el('div', { class: 'flabel' }, `读到的逐笔额度（${w.credits.length} 笔）`) : null,
        (w.credits || []).length ? el('div', { class: 'qitems' }, ...(w.credits || []).map((c) => el('div', { class: 'qitem' },
          el('div', { class: 'qitop' }, el('b', {}, c.label || '未命名')),
          el('div', { class: 'qimid' },
            expiryLine(c),
            el('span', { class: 'qistat' }, `剩 ${nfmt(c.left)} / 共 ${nfmt(c.total)}`))))) : null,
        el('div', { class: 'hintline' }, '之后在卡片上点「刷新额度」用的是这张卡自己的登录态。'));
      return;
    }
    if (!w.quotaTried) { w.quotaTried = true; wzLoadQuota(); }
    const W = w.web;
    const src = el('div', { class: 'hintline' });
    if (W && W.ok) {
      src.append(`官网读数：${W.account} · 剩 ${nfmt(W.left)} / 共 ${nfmt(W.total || 0)}`
        + ` · 逐笔 ${W.portions.length} 包 · 套餐 ${W.plan || '未知'}`);
      (W.groups || []).forEach((g) => {
        if (!g.n) return;
        src.appendChild(el('div', { class: 'orphan' },
          `${g.name}：剩 ${nfmt(g.left)} / 共 ${nfmt(g.total)}，${g.n} 笔`));
        const ul = el('ol', { class: 'wl wzpacks' });
        (g.items || []).forEach((r) => {
          const e = dtxt(r.expires_on);
          ul.appendChild(el('li', {},
            `${r.label} 剩 ${nfmt(r.left)} / ${nfmt(r.total)} · `
            + (e === '未给出' || e === '无限期' || e === '—' ? e : `到期 ${e}`)
            + `${r.status && r.status !== 'ACTIVE' ? ` · ${r.status}` : ''}`));
        });
        src.appendChild(ul);
      });
    } else if (W) {
      src.append(W.need_login
        ? `官网还没登录：${W.msg}`
        : `官网没读成：${W.msg || '未知原因'}`);
      if (w.app.web_quota) {
        src.appendChild(btn(W.need_login ? '打开官网登录窗口' : '再试一次', 'sm',
          () => (W.need_login ? wzWebLogin() : wzLoadQuota(true))));
      }
    } else {
      src.append(w.app.web_quota ? '正在读官网额度…' : '这个产品没有登记官网用量页，只读服务端与本机。');
      // 没有官网页的产品（Antigravity 这类）：本机直读读到什么，就在这儿摊开说，
      // 不能只留一句"只读服务端与本机"——那等于说"我不知道"，而其实读到了
      const L = w.login || {};
      if (L.ok) {
        src.appendChild(el('div', { class: 'orphan' },
          `本机直读：${L.account || L.user_id || '已认出账号'}`
          + `${L.user_type ? ` · 套餐 ${L.user_type}` : ''}`
          + `${L.account_only ? ' · 额度这次没读到' : ''}`));
        if (L.account_only && L.live_error) {
          src.appendChild(el('div', { class: 'hintline bad' }, L.live_error));
        }
      } else if (L.err) {
        src.appendChild(el('div', { class: 'hintline bad' }, L.err));
      }
    }
    body.append(...[
      el('p', {}, '额度这一页没有手填框——读到的样子就是卡片上的样子。三处都读不到就先跳过，'
        + '建好卡之后在「账号设置 → 额度与用量 → 截图识别」把官网积分页截一张图贴进去。'),
      el('div', { class: 'ctlrow' },
        btn('刷新额度', 'sm', () => wzLoadQuota(true),
          w.app.web_quota
            ? '一次读全：先读官网的逐资源包明细（各包到期时间只有官网有），读不到退服务端与本机。'
            : '这个产品没有登记官网用量页，直接读服务端与本机。'),
        pasteHint('quota')),
      src,
      (w.credits || []).length ? el('div', { class: 'flabel' }, `读到的逐笔额度（${w.credits.length} 笔）`) : null,
      (w.credits || []).length ? el('div', { class: 'qitems' }, ...(w.credits || []).map((c) => el('div', { class: 'qitem' },
        el('div', { class: 'qitop' }, el('b', {}, c.label || '未命名')),
        el('div', { class: 'qimid' },
          c.unit === '%'
            ? el('span', {}, '按窗口剩余百分比（到点自动恢复，没有"到期"这回事）')
            : expiryLine(c),
          el('span', { class: 'qistat' }, c.unit === '%'
            ? `剩 ${nfmt(c.left)}%`
            : `剩 ${nfmt(c.left)} / 共 ${nfmt(c.total)}`))))) : null,
      el('div', { class: 'hintline' },
        '按每一笔各自的到期日提醒；不想现在读就点「下一步」跳过。'),
    ].filter(Boolean));
  }

  /* ---- ⑥ 确认：把这一趟读到的东西摊开，点头才真的建卡 ---- */
  if (sid === 'done') {
    const L = w.login || {};
    const chosen = w.origin === 'auto' ? (w.recommend || 'fresh') : w.origin;
    const src = (w.sources || []).find((s) => s.origin === chosen);
    const n = (w.credits || []).length;
    body.append(
      el('p', {}, '请核对账号名称、档案来源与启动方式。'),
      el('ol', { class: 'wl' },
        el('li', { class: L.ok ? 'ok' : '' }, `账号：${w.name}${L.ok ? `（登录账号 ${L.account}）` : '（没读到登录账号）'}`),
        el('li', {}, `工作目录：${w.workdir || '（留空，用程序默认）'}`),
        el('li', {}, w.app.identity_only ? '数据来源：只登记身份，不接管任何小爱／互联档案' : `数据来源：${ORIGIN_TXT[chosen] || chosen}${src && src.path ? ` · ${src.path}` : ''}`),
        w.claimer && w.claimer !== w.name.trim()
          ? el('li', {}, `原来认领这份档案的「${w.claimer}」会被标成"已让位"，卡片留着、历史额度还能看（也不会动它的文件）`)
          : null,
        el('li', {}, `管理方式：${w.app.identity_only ? '仅身份卡，不接管档案；客户端内手动换号' : w.app.id === 'traework-cn' ? '日常窗口或独立窗口' : Array.isArray(w.app.independent_windows) ? '在账号卡上选择启动或换号' : w.mode === 'isolate' ? '独立实例' : '切换默认档案'}`),
        el('li', { class: n ? 'ok' : '' }, n
          ? `额度：逐笔 ${n} 包，最早到期 ${dtxt((w.credits || []).map((c) => c.expires_on).filter(Boolean).sort()[0] || '')}`
          : '额度：这步没填，之后在卡片「账号设置 → 额度与用量」里补'),
        el('li', {}, `登录方式：${METHODS[w.m].t}`)),
      el('div', { class: 'hintline' },
        '其余设置（额度、逐包明细、工作目录、备份恢复、改名、删除）都在卡片的「账号设置」里。',
        ihelp(Array.isArray(w.app.independent_windows) ? windowGuide(w.app) : '卡片上只有一个主按钮，按状态自动变：已运行→「结束」；不是当前账号→「切到本账号并打开」；是当前账号→「启动」。')));
  }
}
// 第 5 步的自动取数：官网逐包优先（它有每个资源包的到期日），没有就退回服务端/本机
/* 向导第②步已经认出登进来的是哪个号了：官网会话就按这个 userId 开格子，
   这样建完卡第一次「刷新额度」用的是同一份会话，不用登第二次。 */
const wzUid = () => (S.wizard && S.wizard.login && S.wizard.login.user_id) || '';
async function wzLoadQuota(force) {
  const w = S.wizard;
  if (!w) return;
  if (w.app.identity_only) { w.credits = []; return; }
  // 和卡片上那颗「刷新额度」同一套顺序：官网逐包读得到就用它（每包自己的到期时间只有那里有），
  // 读不到当场接着退到服务端/本机，不再要人多点一颗按钮
  let webOk = false;
  if (w.app.web_quota && (force || !w.web)) {
    w.web = null; renderWizard();
    const r = await run('web_fetch', { app: w.app.id, user_id: wzUid() });
    if (S.wizard !== w) return;
    webOk = !!(r && r.ok);
    w.web = webOk ? r.data : { ok: false, need_login: !!(r && r.need_login), msg: (r && r.msg) || '读不到' };
    if (webOk) {
      const ps = (r.data && r.data.portions) || [];
      if (ps.length) {
        w.credits = ps.map((p) => ({ label: p.label, left: p.left, total: p.total, expires_on: p.expires_on, unit: p.unit }));
      }
    }
    renderWizard();
  }
  if (!webOk && !w.credits.length) {
    const L = await run('machine_login', { app: w.app.id, refresh: true });
    if (S.wizard !== w) return;
    w.login = L;
    if (L && L.ok) {
      w.credits = (L.portions || []).map((p) => ({ label: p.label, left: p.left, total: p.total, expires_on: p.expires_on, unit: p.unit }));
    }
  }
  renderWizard();
}
async function wzWebLogin() {
  const w = S.wizard;
  const r = await run('web_login', { app: w.app.id, user_id: wzUid() });
  if (r && r.ok) afterWebLogin(w.app.id, '', wzUid());
  else toast((r && r.msg) || '打不开官网窗口', false);
}
// 一份档案只能被一张卡认领：旧卡还挂着时，把它改名改绑到当前登录的号，而不是再建一张
async function wzRebind(oldName, newName) {
  const w = S.wizard;
  const acct = w && w.login && w.login.account ? w.login.account : '';
  if (!await askConfirm(
    `把卡片「${oldName}」改绑成${acct ? `「${acct}」` : '当前登录的账号'}？\n\n`
    + '不新建卡片、不动任何档案文件：只是把那张卡的名字与它绑定的 userId 换成现在登录的这个号，'
    + '再把刚读到的额度写进去。\n原来记在「' + oldName + '」名下的额度会被当前读数覆盖。',
    { title: '改绑到当前登录的账号', okText: '改绑' })) return;
  const r = await run('rebind_instance', {
    app: w ? w.app.id : S.cur, name: oldName,
    to: (newName && newName.trim() && newName.trim() !== '账号1') ? newName.trim() : (acct || oldName),
    account: acct,
  });
  if (!r || !r.ok) { toast((r && r.msg) || '改绑失败', false); return; }
  toast(r.msg, true);
  if (w) closeWizard();
}
async function wzCreate() {
  const w = S.wizard;
  if (!w) return;
  const nm = safeCardName(w.name);
  const nmWhy = nameProblem(nm);
  if (nmWhy) { wzFixName(nmWhy); return; }
  if (nm !== w.name.trim()) w.name = nm;
  if (w.app.identity_only) { w.origin = 'identity_only'; w.mode = 'app'; w.claimer = ''; w.credits = []; }
  const chosen = w.origin === 'auto' ? (w.recommend || 'fresh') : w.origin;
  const payload = {
    app: w.app.id, name: nm, workdir: w.workdir,
    origin: w.m === 'apikey' ? 'fresh' : chosen,
  };
  // 这份档案原来被别的卡认领：新卡建起来时让它让位（只打标记，不碰文件）
  if (w.claimer && w.claimer !== nm) payload.take_over = w.claimer;
  const cr = (w.credits || []).filter((c) => (c.label || '').trim() || c.left != null || c.total != null);
  if (cr.length) payload.credits = cr;
  for (const k of ['total', 'left', 'exp']) {
    if (w[k]) payload[{ total: 'credits_total', left: 'credits_left', exp: 'expires_on' }[k]] = w[k];
  }
  // 把这一趟读到的身份一起写进去：卡片一建出来就知道自己的数是谁的、从哪来的
  const W = !w.app.identity_only && w.web && w.web.ok ? w.web : null;
  const L = w.login && w.login.ok ? w.login : null;
  if (W) {
    Object.assign(payload, {
      quota_user_id: W.user_id, quota_account: W.account, quota_plan: W.plan,
      quota_source: 'web', quota_groups: W.groups, quota_plan_name: W.plan_name,
    });
  } else if (L) {
    Object.assign(payload, {
      quota_user_id: L.user_id, quota_account: L.account, quota_plan: L.user_type,
      quota_source: L.source, quota_live_error: L.live_error || '',
    });
  }
  if (w.qoderDraft) {
    for (const key of ['credits','credits_left','credits_total','quota_user_id','quota_account','quota_plan','quota_source','quota_groups','quota_plan_name','take_over']) delete payload[key];
    if (w.m !== 'apikey' && w.qoderRequest) {
      payload.qoder_request = w.qoderRequest;
      payload.qoder_draft = w.qoderDraft;
    }
  }
  let r = await run('new_instance', payload);
  if (r.need_confirm === 'adopt') {
    const go = await askConfirm(
      `账号「${nm}」就用你本机原有的这份档案。\n\n`
      + `目录：${r.source}（${r.mb} MB）\n\n`
      + '数据不搬走、也不复制第二份，这个账号的名字就挂在这个目录上。'
      + '以后换到别的账号，是在它的同级把它改名让位，随时换得回来。\n'
      + '如果这个路径看着不像这个程序的档案（比如是另一个产品一直在用的目录），请点「取消」。',
      { title: '确认用本机原有档案？', okText: '就用这个目录' });
    if (!go) return;
    r = await run('new_instance', { ...payload, confirm_adopt: true });
  }
  // 后端还是可能挡名字（前端与后端两套规则万一不一致）：挡了就直接跳回改名那一步，
  // 只弹一句"名字太长"再让她自己找，等于让她白跑
  if (!r.ok) {
    if (/太长|不能含|不能为空|结尾不能|名称/.test(String(r.msg || ''))) wzFixName(String(r.msg || ''));
    return;
  }
  stopWzPoll();
  // 浏览器授权建的卡：把刚拿到的登录态写进它自己的独立窗口。
  // 默认档案一个字节都没动——这正是"添号不再踢掉已有号"的关键一步。
  if (w.traeFlow) {
    const ra = await run('trae_oauth_apply', { app: w.app.id, name: nm, flow_id: w.traeFlow });
    w.traeFlow = null;
    if (ra && ra.ok) toast(ra.msg, true);
    else toast(`登录态没写进这个号的窗口：${(ra && ra.msg) || '未知原因'}`, false);
  }
  if (w.qoderDraft && w.m !== 'apikey') {
    closeWizard();
    return;
  }
  // 官方登录（浏览器）建的卡：把刚拿到的登录态存成这张卡的登录包；
  // 客户端没在跑就顺手写进它的登录文件，打开就是新号。
  if (w.m === 'browser' && !isQoderAccount(w.app.id) && w.app.id !== 'traework-cn' && w.browserFlow) {
    const rb = await run('browser_login_apply', { app: w.app.id, name: nm, flow_id: w.browserFlow });
    w.browserFlow = null;
    closeWizard();
    if (rb && rb.ok) toast(rb.msg || `已添加「${nm}」。`, true);
    else toast(`卡建好了，但登录态没写进去：${(rb && rb.msg) || '未知原因'}`, false);
    await load();
    return;
  }
  if (Array.isArray(w.app.independent_windows)) {
    closeWizard();
    toast(`已添加「${nm}」。${windowGuide(w.app)}`, true);
    return;
  }
  // 建卡之后的"打开"按模式分流，且每一步都看返回值：以前不管启动成不成都弹
  // "已建好"，客户端明明没起来也照样报喜（Marvis 打开无反应就是这么来的）。
  let opened = true;
  let why = '';
  if (w.mode === 'isolate') {
    const rl = await run('launch', { app: w.app.id, name: nm });
    opened = !!rl.ok;
    if (!opened) why = rl.msg || '';
  } else if (w.mode === 'app') {
    // plain（Marvis 这类）：簿记卡，打开＝直接开主程序
    const rl = await run('launch_app', { app: w.app.id, name: nm });
    opened = !!rl.ok;
    if (!opened) why = rl.msg || '';
  } else {
    opened = await swapSetAndLaunch(w.app.id, nm);
    if (!opened) why = '换号或启动没成功';
  }
  closeWizard();
  toast(
    opened
      ? `已建好「${nm}」。${w.app.identity_only ? '仅登记缓存身份；未接管小米互联档案，账号在客户端内切换。' : cr.length ? `额度记了 ${cr.length} 笔。` : '额度还没填，可在账号设置里补。'}`
      : `卡「${nm}」建好了，但客户端没打开：${why || '原因没说出来'}。在卡片上点「▶ 打开」再试。`,
    opened);
}
/// 底部主按钮此刻该写什么。renderWizard 和"读完登录态后恢复按钮"都走这一份，别两处各写一遍。
function wzNextLabel(sid, w) {
  if (sid === 'done') return '创建账号';
  if (sid === 'login' && w.m === 'browser' && !isQoderAccount(w.app.id)) {
    // 浏览器登录那一步靠窗口里登录完自动跳下一步；按钮只当"再读一次/继续"
    return w.login && w.login.ok && w.login.account ? '继续' : '刷新登录状态';
  }
  return sid === 'login' && w.m !== 'apikey'
    ? (w.login && w.login.ok && w.login.account ? '继续' : '读取登录状态')
    : '继续';
}
// 这个按钮会连着调后端（读登录态、建卡，一次好几秒）。以前不挡重入：
// 点一下没动静再点一下，几次 await 陆续返回，各走一次 `w.step += 1`，
// 于是"点着没反应，过一会儿一下跳到最后一页"。同一时刻只许一件在跑。
let wzBusy = false;
async function wizardNext() {
  const w = S.wizard;
  if (!w || wzBusy) return;
  const nextBtn = $('wz-next');
  const sid0 = WZ_STEPS[w.step].id;
  wzBusy = true;
  if (nextBtn) {
    nextBtn.disabled = true;
    nextBtn.textContent = sid0 === 'login' ? '读取中…' : '处理中…';
  }
  try {
    await wizardStep(w, sid0);
  } finally {
    wzBusy = false;
    // 建卡成功会关掉向导（S.wizard 变 null），那种情况别再去碰按钮
    if (S.wizard === w && nextBtn) {
      nextBtn.disabled = false;
      nextBtn.textContent = wzNextLabel(WZ_STEPS[w.step].id, w);
    }
  }
}
async function wizardStep(w, sid) {
  if (sid === 'login') {
    if (w.m === 'apikey') {
      const up = w.up;
      if (!up.base.trim()) { toast('Base URL 不能为空', false); return; }
      if (!up.key.trim()) { toast('API Key 不能为空', false); return; }
      const r = await run('key_upsert', {
        item: {
          name: up.name.trim() || up.base.replace(/^https?:\/\//, '').split('/')[0],
          kind: 'relay', homepage: '',
          keys: [{
            id: `k${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`,
            label: `${w.app.name}·${w.name.trim()}`, base_url: up.base.trim(), key: up.key.trim(),
            models_list: up.models.trim(), use_in_proxy: false,
          }],
        },
      });
      if (!r.ok) return;
    } else if (isQoderAccount(w.app.id) && !w.login?.ok) {
      await qoderLogin(w.app.id, '', w); return;
    } else if (w.m === 'browser' && !isQoderAccount(w.app.id)) {
      // 浏览器官方登录：等窗口里登录完自动带回身份；没登录就拦在这里，别带空身份往下走
      if (!(w.login && w.login.ok && w.login.account)) {
        toast('还没等到浏览器登录完成：在窗口里登录后会自动跳到下一步。', false);
        return;
      }
    } else if (!(w.login && w.login.ok && w.login.account)) {
      const L = await wzReadLogin(false);
      if (!(L && L.ok && L.account)) {
        toast('还没读到你登录了谁。可以先跳过这一步，之后自己起名、自己填额度。', false);
        return;
      }
    }
    w.step += 1; renderWizard(); return;
  }
  if (sid === 'setup') {
    if (!w.name.trim()) { toast('名称不能为空', false); return; }
    w.step += 1; renderWizard(); return;
  }
  if (sid === 'data') {
    if (w.plan === 'rebind' && w.claimer) { await wzRebind(w.claimer, w.name.trim()); return; }
    w.step += 1; renderWizard(); return;
  }
  if (sid === 'done') { await wzCreate(); return; }
  w.step += 1;
  renderWizard();
}
function closeWizard() {
  const w = S.wizard;
  if (w?.qoderDraft) cancelQoderLogin(w.app.id, '', w);
  if (w?.browserFlow) {
    invoke('action', { payload: { action: 'browser_login_cancel', app: w.app.id, flow_id: w.browserFlow } }).catch(() => {});
    w.browserFlow = null;
  }
  if (w?.traeFlow) {
    invoke('action', { payload: { action: 'trae_oauth_cancel', app: w.app.id, flow_id: w.traeFlow } }).catch(() => {});
    w.traeFlow = null;
  }
  stopWzPoll();
  $('wizard').hidden = true;
  S.wizard = null;
}

/* ---------------- 帮助页 ---------------- */
const HELP = [
  { t: '任务清单的星标和时钟怎么用？', h: '点会话条目可跳转。星标把重点任务排到前面，单击时钟可长期暂放，点击底部的「暂放」集中查看，再点时钟恢复。右键时钟可定时。暂放和定时都保留任务，不会暂停 Agent。' },
  { t: '任务清单里的待验收是什么意思？', h: 'Agent 返回结果或一段时间没有活动时，卡片会保留这条记录供你查看。点 ✓ 验收或右键忽略后才移出。可在便签墙选择「全部卡片记录」，从已完成或已忽略中恢复。' },
  { t: '任务卡片在哪里？点 × 后如何重新打开？', h: '在「更多 → 任务卡片」或「设置 → 更多功能 → 任务卡片」打开。× 关闭本次窗口，托盘同步取消勾选。随驾驶舱启动需另行开启。贴边隐藏后，悬停原位置即可展开。可在任务卡片设置开启「贴边提示条」，或点「恢复位置」找回卡片。卡片依赖本机带 Tk 的 Python，数据来自本地会话索引。' },
  {
    t: '多开与换号',
    h: `<p>Chromium 系产品靠 <code>--user-data-dir</code> 让每个账号有独立档案，可同屏多开。带单实例锁的产品会丢弃这个参数，第二次启动只是唤回原窗口。</p>
      <p>驾驶舱在启动后按进程表核对有没有带本实例目录的进程，核对失败就把该产品记为「仅可换号」，卡片改成换号入口。</p>`,
  },
  {
    t: '一份档案的多个账号',
    h: `<p>几个号共用一份档案的（Qoder 系 / WorkBuddy / ZCode / TRAE CN）：在程序里退出登录再登另一个号，「启动客户端」只负责打开程序；当前是哪个号由登录态识别，卡片标「本机登录中」。</p>
      <p>每个账号一份目录、但只能开一个的：用「换号」把默认档案目录改成指向账号目录的 junction，原目录备份为 <code>*.cockpit-original</code>，之后从任何入口打开都是这个账号。零额外占用，切换前要先关窗口，「还原默认」一键换回。</p>`,
  },
  {
    t: '额度与到期',
    h: `<p>三种来源：本机直读（客户端自己存的积分，含逐笔到期日）、截图识别、接口抓取。配了来源的账号每 30 分钟后台刷新一次。</p>
      <p>逐笔资源包在「查看明细」里按有效期 / 已过期分页，卡片上是紧凑版。30 天内黄、7 天内红，汇总进顶栏「临期 N」，7 天内启动时弹一次；关窗后驻留托盘继续监控。</p>`,
  },
  {
    t: 'API 与模型反代',
    h: `<p>「密钥管理」管各家官网与中转站的密钥：Base URL、密钥原文、额度与截止日期，一键 <code>GET /v1/models</code> 测试。页顶「快速登记」可整段粘贴或贴截图，站点、端点、密钥与名称当场建好。</p>
      <p>模型反代在 <code>127.0.0.1:8788</code> 做 OpenAI 兼容转发：账号/Key 先归到「上游组」，再生成「接入密钥」（<code>ac-…</code>）给客户端。每个 Agent 的详情页只留「接入本地网关」——把那个客户端指到本机网关；挑模型、逐个测试、看实测成功率，以及上游组、接入密钥与日志，都在「模型反代」页。</p>`,
  },
  {
    t: '程序收录与数据存放',
    h: `<p>启动时扫开始菜单与桌面的快捷方式，命中 AI 关键词或装在登记的 AI 安装根下的自动收录；没建快捷方式的用「＋ 添加程序」选可执行文件，盘点也会把注册表里认出的新程序收进列表。误收的右键「隐藏程序」。能否多开由内核实测（同目录有 <code>resources.pak</code> + <code>locales</code> 才认 Chromium）。</p>
      <p>数据只在本机数据根（默认 <code>~/.agent-cockpit</code>，可在 设置 → 存储 迁到别的盘）：<code>instances/</code> 只放另建的账号，<code>backups/</code> 是 zip 备份，<code>shared/</code> 放多账号共用的大文件，<code>config.json</code> 存程序列表与换号记录，<code>vault.json</code> 是 DPAPI 加密的 Key。界面与反代只绑 127.0.0.1。</p>`,
  },
  {
    t: '换号后空白或黑屏',
    h: `<p>切到还没登录过的空账号时，程序打开是未登录或空白界面（WorkBuddy 这类直接黑屏）——档案被换走了，不是坏了。</p>
      <ul><li>在卡片上点「还原默认」（先关掉该程序窗口）</li>
      <li>驾驶舱没开时手动恢复：删掉 <code>~/.程序名</code> 这个 junction，再把 <code>~/.程序名.cockpit-original</code> 改回原名</li></ul>`,
  },
];
/* 帮助与教程：并入 设置 的一个分组（原来它自己占一页，侧栏里点一下才看得到，
   跟「关于」这类内容重复分层）。两个动作按钮也在这里就地绑，不再依赖静态元素。 */
function renderHelp(body, panel) {
  renderHelpCenter(body, panel);
}

/* ---------------- 新手引导 ---------------- */
const TOUR = [
  { t: '首页', s: '#home-body', x: '先看今天要处理什么。往下是临期积分、今天还能领的、我的 Agent。' },
  { t: 'Agent 列表', s: '#applist', x: '本机已装的 AI 程序。绿点＝正在运行，⇄＝当前在用的号，徽章「多开」＝可同时开多个账号窗口，「换号」＝一次一个。' },
  { t: '新装的程序', s: '#btn-add-app', x: '点「扫描 Agent」查找本机程序。没找到时，点「手动添加」选择程序文件。' },
  { t: '账号卡片', s: '#cards', x: '一个账号一张卡，只放高频动作：能不能开、怎么开——「启动」/「启动客户端」/「结束」。' },
  { t: '账号设置', s: '#cards', x: '「账号设置」管账号信息，点额度进「额度与用量」；左侧六组：账号信息、额度与用量、运行与换号、目录与数据、凭据与反代、删除账号。' },
  { t: '添加账号', s: '#btn-new', x: '六步：登录方式 → 登录 → 基本信息 → 数据来源 → 额度 → 确认建卡。' },
  { t: '临期提醒', s: 'header', x: '顶栏「临期 N」汇总 30 天内到期的额度（7 天内标红），点开看明细；7 天内启动时弹一次。' },
  { t: 'Key 与反代', s: '#viewlist', x: '「密钥管理」管官网与中转站 Key；模型反代在 127.0.0.1:8788，账号归到上游组后生成接入密钥给客户端。每个 Agent 页只留「接入本地网关」，挑模型与实测在「模型反代 → 反代全景」里。' },
];
function startTour() {
  S.tour = { i: 0 };
  $('tour').hidden = false;
  renderTour();
}
function renderTour() {
  const step = TOUR[S.tour.i];
  $('tour-title').textContent = step.t;
  $('tour-text').textContent = step.x;
  $('tour-idx').textContent = `${S.tour.i + 1} / ${TOUR.length}`;
  const nx = $('tour-next');
  clear(nx);
  nx.append(S.tour.i === TOUR.length - 1 ? '开始使用' : '下一步');
  const target = document.querySelector(step.s);
  if (target) {
    const r = target.getBoundingClientRect();
    $('tour-card').style.top = `${Math.min(window.innerHeight - 120, Math.max(120, r.bottom + 140))}px`;
  }
}
function endTour() {
  $('tour').hidden = true;
  localStorage.setItem('cockpit-toured', '1');
  S.tour = null;
}

/* ---------------- 设置页 ---------------- */
/* 远程控制不在这一列里：它是侧栏上的一级入口（跟密钥管理 / 模型反代并列），
   自己一整页，见 renderRemotePage。 */
const SET_SECTIONS = [
  ['profile', '个人资料'], ['general', '常规'], ['appearance', '外观'],
  ['quota', '额度提醒'], ['discovery', 'Agent 发现'], ['ai', 'AI 识别'],
  ['storage', '存储'], ['security', '凭据安全'],
  // 侧栏「更多」里的 11 个入口在设置菜单里也逐项列出（介绍 + 打开 + 侧导菜单位置），
  // 不再只藏在 外观 → 编辑侧导菜单 里；见 settings-ui.js 的 SETTINGS_FEATURE_META。
  ['sessions', '会话看板'], ['task_card', '任务卡片'], ['companion', '桌面助手'], ['usage', '用量统计'],
  ['collab', '协作'], ['keys', '密钥管理'], ['plans', '订阅套餐'],
  ['proxy', '模型反代'], ['checkin', '每日签到'], ['remote', '远程控制'], ['ext', '扩展管理'],
  ['advanced', '高级'],
  ['logs', '运行日志'], ['help', '帮助'], ['about', '关于'],
];
let setSection = 'general';

/* ---------------- 设置 · 运行日志（生命周期） ----------------
   这个面板读的是 lifecycle.log：启动、退出、panic 各一行。
   只在打开这一节时读一次尾部，不进 4 秒轮询——它不是状态，是历史。 */
const LOG_PATH_HINT = '~/.agent-cockpit/lifecycle.log';
let logCache = null;
let logBusy = false;

async function loadRunLog() {
  if (logBusy) return;
  logBusy = true;
  try {
    const r = await invoke('action', { payload: { action: 'log_tail', lines: 200 } });
    logCache = { ok: !!r.ok, path: r.path || '', lines: r.lines || [] };
  } catch (e) {
    logCache = { ok: false, path: '', lines: [], error: String(e) };
  }
  logBusy = false;
  // 回到这里时渲染早就结束了，才敢重建这一节
  if (setSection === 'logs') renderSettings();
}
// 设置页整块内容会随 4 秒刷新重建，滚动容器的高度瞬间塌回顶部，不自己记住就滚不动
let setScroll = 0;
let setLast = '';

async function setSetting(section, key, value) {
  lastSettingsWrite = Date.now();
  S.data.settings[section] ||= {};
  S.data.settings[section][key] = value;
  applyAppearance(S.data.settings.appearance);
  const r = await invoke('set_settings', { patch: { [section]: { [key]: value } } });
  S.data.settings = r;
  applyAppearance(r.appearance);
  schedulePoll();
  renderSettings();
}

async function setDesktopSetting(key, value) {
  await setSetting('desktop_companion', key, value);
  await window.__TAURI__.event?.emit('companion-settings-changed', S.data.settings.desktop_companion);
}

async function setDesktopWindow(kind, enabled) {
  await setDesktopSetting(kind, enabled);
  try {
    await invoke('desktop_companion', {op: enabled ? 'show' : 'close', p: {kind}});
  } catch (error) {
    await setDesktopSetting(kind, !enabled);
    toast(String(error), false);
  }
}

/* 设置页的一行：标题 + 说明上下堆叠在左，控件贴右（跟 Qoder 的设置行一个思路）。
   大块内容（侧导菜单这类编辑器）不要塞进右边那一列——那会把整块推到右侧、左边留
   一大片空白；用 rowWide：标题在上，内容在下面整宽铺开。 */
function row(label, desc, ctl) {
  const help = typeof desc === 'string' && (S.view !== 'settings' && (S.view !== 'remote' || desc.length > DESC_INLINE_MAX));
  return el('div', { class: 'setrow' },
    el('div', {},
      el('div', { class: 'lab' }, label, desc && help ? qhelp(desc) : null),
      desc && !help ? el('div', { class: 'desc' }, desc) : null),
    el('div', { class: 'ctl' }, ctl));
}
/* 上下结构：标题（+ 说明）占满一行在上，控件/编辑器在下面整宽。
   domId 可选：给"从别处跳过来要定位到这一块"的行留个锚点（如「编辑侧导菜单」）。 */
function rowWide(label, desc, ctl, domId) {
  const help = typeof desc === 'string' && (S.view !== 'settings' && (S.view !== 'remote' || desc.length > DESC_INLINE_MAX));
  return el('div', { class: 'setrow wide', id: domId || null },
    el('div', {},
      el('div', { class: 'lab' }, label, desc && help ? qhelp(desc) : null),
      desc && !help ? el('div', { class: 'desc' }, desc) : null),
    el('div', { class: 'ctl' }, ctl));
}
function segCtrl(opts, value, pick) {
  const g = el('div', { class: 'seg' });
  for (const [v, t] of opts) {
    const b = el('button', { aria: { pressed: String(v === value) }, type: 'button' }, t);
    b.addEventListener('click', () => pick(v));
    g.appendChild(b);
  }
  return g;
}
function switchCtrl(value, pick) {
  const s = el('button', { class: 'switch', role: 'switch', aria: { checked: String(!!value) }, type: 'button' },
    el('i'));
  s.addEventListener('click', () => pick(!value));
  return s;
}
function numCtrl(value, min, max, pick) {
  const n = el('input', { type: 'number', value: String(value ?? ''), min: String(min), max: String(max) });
  n.addEventListener('change', () => {
    const v = Number(n.value);
    if (Number.isFinite(v)) pick(Math.min(max, Math.max(min, v)));
  });
  return n;
}
function textCtrl(value, ph, pick, wide) {
  const t = el('input', { type: 'text', value: value || '', placeholder: ph || '', style: wide ? 'width:320px' : null });
  t.addEventListener('change', () => pick(t.value));
  return t;
}
function textCtrlId(id, value, ph, pick, wide) {
  const t = textCtrl(value, ph, pick, wide);
  t.id = id;
  return t;
}
function actBtn(label, fn) { return btn(label, 'sm', fn); }

/* ---------------- 设置 · 存储 / 凭据安全 ---------------- */

const mbText = (n) => (n >= 1024 ? `${(n / 1024).toFixed(2)} GB` : `${Math.round(n)} MB`);

async function loadStorage(sizes, refresh) {
  if (S.storageBusy) return;
  S.storageBusy = true;
  S.storageError = '';
  try {
    const r = await invoke('action', {
      payload: { action: 'storage_report', sizes: !!sizes, refresh: !!refresh },
    });
    if (r && r.counting) {
      // 后台线程还在数（WorkBuddy 一家十几万个文件，可能要一两分钟），有界轮询，别把界面卡住
      S.storageCounting = (S.storageCounting || 0) + 1;
      if (S.storageCounting === 1) toast('正在后台统计各账号占用，数完自动填进来（可能要一两分钟）', true);
      if (S.storageCounting <= 120) setTimeout(() => loadStorage(true, false), 3000);
      return;
    }
    S.storageCounting = 0;
    if (r && r.ok) { S.storage = r.report; S.junk = r.junk || []; }
    else S.storageError = (r && r.msg) || '读取占用失败';
  } catch (e) {
    S.storageError = String(e);
  } finally {
    S.storageBusy = false;
    renderSettings();
  }
}

async function loadVault() {
  if (S.vaultBusy) return;
  S.vaultBusy = true;
  S.vaultError = '';
  try {
    const r = await invoke('action', { payload: { action: 'vault_state' } });
    if (r && r.ok) S.vault = r;
    else S.vaultError = (r && r.msg) || '读取保管箱状态失败';
  } catch (e) {
    S.vaultError = String(e);
  } finally {
    S.vaultBusy = false;
    renderSettings();
  }
}

function pwCtrl(ph, w) {
  return el('input', { type: 'password', placeholder: ph || '', style: `width:${w || 200}px` });
}

/* ---------------- 设置 · Windows 集成（桌面/开始菜单快捷方式） ---------------- */

async function loadShell() {
  if (S.shellBusy) return;
  S.shellBusy = true;
  S.shellError = '';
  try {
    const r = await invoke('action', { payload: { action: 'shell_shortcut_status' } });
    if (r && r.ok) S.shell = r;
    else S.shellError = (r && r.msg) || '读取快捷方式状态失败';
  } catch (e) {
    S.shellError = String(e);
  } finally {
    S.shellBusy = false;
    renderSettings();
  }
}

function shellSection(body, panel, row, actBtn, btn) {
  const W = S.shell;
  if (!W) {
    // 状态要查注册表 + 读现有 .lnk，异步拉一次；拉之前别反复触发
    if (!S.shellBusy && !S.shellError) loadShell();
    body.appendChild(panel('Windows 集成',
      el('div', { class: 'empty' }, S.shellBusy ? '正在读快捷方式状态…'
        : (S.shellError ? `没读到：${S.shellError}` : '正在读快捷方式状态…')),
      actBtn('重新读取', () => loadShell())));
    return;
  }
  // W 里可能缺 desktop / start（后端某个版本没给、或 mock 数据没铺全）：
  // 不兜底的话整个设置页会抛异常整块白掉，比少两行字严重得多
  const d = W.desktop || {}, s = W.start || {};
  const state = (it) => it.exists
    ? (it.ours ? '已创建，指向本程序' : `已有同名项，但指向：${it.target || '读不出来'}`)
    : '尚未创建';
  const label = (it, base) => it.exists ? '已创建 · 覆盖重建' : base;
  const makeBtn = (kind, it, base) => btn(label(it, base), 'sm', async () => {
    if (it.exists && !it.ours) {
      // 名字撞了别人：覆盖会把那个程序在桌面/开始菜单里的入口换掉，必须问清楚
      const sure = await askConfirm(
        `这个位置已经有一个同名快捷方式，且指向的不是本程序：\n${it.path}\n现在的目标：${it.target || '读不出来'}\n\n`
        + '覆盖只会改这条快捷方式本身，不动那个程序。继续？',
        { danger: true, okText: '覆盖重建' });
      if (!sure) return;
    }
    const r = await run('shell_shortcut_create', { kind });
    if (r && r.ok) loadShell();
  });
  const any = d.exists || s.exists;
  const lines = [];
  if (d.exists) lines.push(`桌面：${d.path}（目标：${d.target || '读不出来'}）`);
  if (s.exists) lines.push(`开始菜单：${s.path}（目标：${s.target || '读不出来'}）`);
  body.appendChild(panel('Windows 集成',
    el('p', { style: 'font-size:12.5px;color:var(--text-muted);margin:0 0 10px' },
      `本程序是便携 exe，放到哪都能跑，但也因此不在系统里留任何入口。下面三个动作只生成/删除指向 ${W.exe} 的快捷方式（.lnk），不复制、不移动程序本身。`),
    row('创建桌面快捷方式',
      `实际落点：${d.path}；当前：${state(d)}。桌面位置按注册表 User Shell Folders 解析（OneDrive 重定向也认），图标用程序自带，工作目录设为 exe 所在目录。`,
      makeBtn('desktop', d, '创建桌面快捷方式')),
    row('添加到开始菜单',
      `实际落点：${s.path}；当前：${state(s)}。开始菜单位置同样走注册表解析，搜索程序名即可找到。`,
      makeBtn('startmenu', s, '添加到开始菜单')),
    row('移除以上快捷方式',
      any
        ? `只删名为「Agent 驾驶舱」且目标确实是 ${W.exe} 的 .lnk，删除前先备份到数据根 shell-link-backups/。桌面上其它东西一律不碰。`
        : '两处都还没有本程序的快捷方式，没什么可移除的。',
      any
        ? btn('移除以上快捷方式', 'danger sm', async () => {
          // 破坏性操作：确认框里先把要删的路径和各自指向的目标原样列出来
          const sure = await askConfirm(
            `将校验并删除以下快捷方式（只删目标指向本程序的）：\n\n${lines.join('\n')}\n\n`
            + '删除前会先备份到数据根的 shell-link-backups/。确认继续？',
            { danger: true, okText: '删除' });
          if (!sure) return;
          const r = await run('shell_shortcut_remove', { confirm: true });
          if (r && r.ok) loadShell();
        })
        : el('span', { class: 'kv' }, '—'))));
}

function storageSection(body, panel, row, actBtn) {
  const R = S.storage;
  if (!R) {
    if (!S.storageBusy && !S.storageError) loadStorage(false);
    body.appendChild(panel('数据放在哪',
      el('div', { class: 'empty' }, S.storageBusy ? '正在读…'
        : (S.storageError ? `没读到：${S.storageError}` : '正在读…')),
      actBtn('重新统计', () => loadStorage(true, true))));
    return;
  }
  const note = (t) => el('p', { style: 'font-size:12.5px;color:var(--text-muted);margin:0 0 10px' }, t);

  // 1) 位置与盘况
  const dtb = el('tbody');
  for (const d of (R.drives || [])) {
    dtb.appendChild(el('tr', {},
      el('td', { class: 't' }, `${d.drive}:  （${d.fs}${d.ntfs ? '' : ' · 不能放账号数据'}）`),
      el('td', {}, `${d.total_gb} GB`),
      el('td', {}, `${d.free_gb} GB`),
      el('td', {}, d.drive === R.drive ? chip('数据在这里', 'on') : (d.drive === R.sys_drive ? chip('系统盘', '') : ''))));
  }
  body.appendChild(panel('数据放在哪',
    row('驾驶舱的数据根', 'config.json（配置）、instances/<产品>/<账号>（账号数据）、backups（备份）、shared（共用大文件）、vault.json（加密的 Key）。接管进来的原有档案不搬进来。',
      el('div', { class: 'kv' }, R.root)),
    row('所在盘剩余空间', `现在这个盘还剩 ${R.free_gb} GB；系统盘（${R.sys_drive}:）还剩 ${R.sys_free_gb} GB。`,
      el('span', { class: 'kv' }, `${R.drive}: · 剩 ${R.free_gb} GB`)),
    el('div', { class: 'tablewrap' },
      el('table', { class: 'tbl' },
        el('thead', {}, el('tr', {},
          el('th', { class: 'col-app' }, '磁盘'),
          el('th', { style: 'width:18%' }, '总容量'),
          el('th', { style: 'width:18%' }, '剩余'),
          el('th', { style: 'width:22%' }, ''))), dtb))));

  // 2) 搬到别的盘
  const sug = R.suggested ? R.suggested.path : 'D:\\AgentData\\.agent-cockpit';
  const target = el('input', { type: 'text', value: R.is_default ? sug : sug, style: 'width:340px' });
  const go = async () => {
    const t = target.value.trim();
    if (!t) return toast('先填目标目录', false);
    const ok = await askConfirm(
      `把数据根从\n${R.root}\n迁到\n${t}\n\n`
      + `整份复制并校验，改写档案里的绝对路径与入口链接，原位置改名留底。\n`
      + `WorkBuddy / TRAE / ZCode / Qoder 要先全部退出。\n`
      + `可随时点「退回原来的位置」。确认开始？`,
      { danger: false, okText: '开始迁移' });
    if (!ok) return;
    await run('storage_migrate', { target: t, confirm: true });
    loadStorage(true, true);
  };
  body.appendChild(panel('搬到别的盘',
    note('默认位置在家目录（C 盘）。指针文件只存一行路径，整体挪走后 C 盘立刻腾出空间。'),
    row('目标目录', R.suggested ? `建议 ${sug} —— ${R.suggested.why}` : '填一个本地固定 NTFS 盘上的空目录',
      el('div', { style: 'display:flex;gap:8px;align-items:center' },
        target,
        actBtn('选文件夹', async () => {
          const r = await invoke('pick_folder', { current: target.value });
          if (r.ok) target.value = r.msg;
        }),
        btn('开始迁移', 'primary sm', go, '复制→校验→改路径→重挂入口→原位置留底')))));

  // 3) 迁移记录与回退
  const J = R.journal;
  if (J && J.steps) {
    const steps = (J.steps || []).map((s) => el('div', { class: 'invline' }, s));
    body.appendChild(panel('迁移记录',
      row('这一步走到哪了', `从 ${J.from} 到 ${J.to}，状态 ${J.status}`, null),
      ...steps,
      J.status === 'done' || J.status === 'switched'
        ? row('退回原来的位置', '把指针和入口链接改回旧位置（旧留底还在就能退）。要先退出所有 Agent 程序。',
          btn('退回原来的位置', 'sm', async () => {
            if (await askConfirm('退回迁移前的位置？\n新位置那份数据不会被删，确认旧位置能用之后再手动清理。', { danger: true, okText: '退回' })) {
              await run('storage_rollback', {});
              loadStorage(false);
            }
          }))
        : null));
  }

  // 4) 占用明细
  if (!R.sizes) {
    body.appendChild(panel('占了多少地方',
      note('下面这些数字要遍历账号目录才知道（WorkBuddy 一家就十几万个文件，约十几秒）。'),
      actBtn('重新统计', () => loadStorage(true, true))));
  } else {
    const itb = el('tbody');
    for (const a of (R.instances || [])) {
      const accs = (a.accounts || []).map((x) => `${x.name} ${mbText(x.mb)}`).join(' · ');
      itb.appendChild(el('tr', {},
        el('td', { class: 't' }, a.app),
        el('td', {}, mbText(a.mb)),
        el('td', {}, el('span', { class: 'kv' }, accs))));
    }
    body.appendChild(panel('占了多少地方',
      el('div', { class: 'invt' },
        `数据根合计 ${mbText(R.total_mb)} · 共享层 ${mbText(R.shared_mb)} · 备份 ${mbText(R.backups_mb)}`),
      el('div', { class: 'tablewrap' },
        el('table', { class: 'tbl' },
          el('thead', {}, el('tr', {},
            el('th', { class: 'col-app' }, '产品'),
            el('th', { style: 'width:16%' }, '实占'),
            el('th', {}, '各账号'))), itb)),
      row('多账号共用大文件', '可再生的大目录（二进制 / 模型 / 组件）收进 shared/ 只留一份，账号目录里挂链接。',
        btn('立即去重', 'sm', async () => {
          const r = await run('storage_dedup', {});
          if (r && r.ok) toast(r.msg, true);
          loadStorage(true, true);
        }))));
  }

  // 5) 入口链接与断链
  const dang = R.dangling || [];
  body.appendChild(panel('换号入口',
    note(`指向账号目录的 junction（换号机制），占 0 字节，删掉等于把程序的路切断：${R.inbound.map((p) => p.split('\\').pop()).join('、') || '（无）'}`),
    dang.length
      ? el('div', {}, dang.map((d) => el('div', { class: 'invline bad' },
        `断链：${d.link} → ${d.target}（目标不存在，程序会起不来；可在卡片上点「还原默认」或重跑迁移）`)))
      : el('div', { class: 'invline ok' }, '入口链接全部指向存在的位置。')));

  // 6) 垃圾体检
  const junk = S.junk || [];
  const jtb = el('tbody');
  for (const it of junk) {
    jtb.appendChild(el('tr', {},
      el('td', { class: 't', title: it.path }, it.path.split('\\').slice(-2).join('\\')),
      el('td', {}, mbText(it.mb)),
      el('td', {}, el('span', { class: 'kv' }, it.note)),
      el('td', {}, btn('删', 'danger sm', async () => {
        if (await askConfirm(`删掉这个？\n${it.path}\n${mbText(it.mb)}\n\n${it.note}`, { danger: true, okText: '删除' })) {
          await run('junk_clean', { ids: [it.id] });
          loadStorage(true, true);
        }
      }, '只删这一项'))));
  }
  const junkTotal = junk.reduce((s, x) => s + (x.mb || 0), 0);
  body.appendChild(panel(`可回收的残留（${junk.length} 项 · ${mbText(junkTotal)}）`,
    note('接管留底、恢复残骸、过期分片、两周以上的旧备份。逐项列出，只有明确点过的才会动。'),
    junk.length
      ? el('div', { class: 'tablewrap' },
        el('table', { class: 'tbl' },
          el('thead', {}, el('tr', {},
            el('th', { class: 'col-app' }, '位置'),
            el('th', { style: 'width:12%' }, '大小'),
            el('th', {}, '是什么'),
            el('th', { style: 'width:10%' }, ''))), jtb))
      : el('div', { class: 'invline ok' }, '没扫出可回收的残留。'),
    actBtn('重新扫描', () => loadStorage(true, true))));
}

function securitySection(body, panel, row, actBtn) {
  // 本节的说明段：跟 storageSection 同一个写法（以前只有那边定义了 note，这边一用就抛错，
  // 没设主密码 / 锁定态下整节会渲染成「凭据安全：渲染出错」）
  const note = (t) => el('p', { style: 'font-size:12.5px;color:var(--text-muted);margin:0 0 10px' }, t);
  const V = S.vault;
  if (!V) {
    if (!S.vaultBusy && !S.vaultError) loadVault();
    body.appendChild(panel('凭据保护',
      el('div', { class: 'empty' }, S.vaultBusy ? '正在读…'
        : (S.vaultError ? `没读到：${S.vaultError}` : '正在读…')),
      actBtn('刷新', () => loadVault())));
    return;
  }
  if (!V.supported) {
    body.appendChild(panel('凭据保护', el('div', { class: 'invline bad' }, '这台机器不是 Windows，没有 DPAPI，保管箱用不了。')));
    return;
  }
  const layers = V.has_password
    ? '两层：Windows 账户（DPAPI）+ 主密码。必须同时有这台机器的这个账户、又输对主密码，才解得开。'
    : '一层：Windows 账户绑定，程序自动解、界面无感；别人拷走文件或拆硬盘都读不出。';
  const p1 = pwCtrl('新主密码（至少 6 位）');
  const p2 = pwCtrl('再输一遍');
  const hint = el('input', { type: 'text', placeholder: '提示语（可选，忘了能看一眼）', style: 'width:200px' });
  const cur = pwCtrl('当前主密码');
  const unlockPwd = pwCtrl('主密码');

  body.appendChild(panel('保管箱',
    row('现在的保护层级', layers,
      el('span', { class: 'kv' }, V.has_password ? (V.locked ? '已设主密码 · 当前锁定' : '已设主密码 · 本次会话已解锁') : '仅 Windows 账户绑定')),
    row('已收多少凭据', `站点 Key、AI 识别 Key、账号 token 整包加密存进 vault.json，界面只剩打码串。`,
      el('span', { class: 'kv' }, `${V.count} 条`)),
    V.plaintext_left
      ? el('div', { class: 'invline warn' },
        `还有 ${V.plaintext_left} 处明文散在文档里（锁定期间保存的东西只能先原样放着）。解锁后会自动收进保管箱。`)
      : el('div', { class: 'invline ok' }, '文档里没有明文残留。'),
    V.error ? el('div', { class: 'invline bad' }, `保管箱解不开：${V.error}（一般是换了 Windows 账户；需要重新录一遍 Key）`) : null,
    row('文件位置', '密文就这一个文件，跟着数据根走。', el('div', { class: 'kv' }, V.file)),
    row('上次更新', V.updated || '（还没写过）', null)));

  if (V.locked) {
    body.appendChild(panel('解锁',
      note('锁着时界面看不到也复制不了任何 Key，反代与抓额度也用不了它们。'),
      row('输入主密码', `提示：${V.hint || '（没设提示语）'}`,
        el('div', { style: 'display:flex;gap:8px;align-items:center' },
          unlockPwd,
          btn('解锁', 'primary sm', async () => {
            const r = await run('vault_unlock', { pwd: unlockPwd.value });
            if (r && r.ok) { unlockPwd.value = ''; loadVault(); }
          })))));
  }

  if (!V.has_password) {
    body.appendChild(panel('设主密码（第二层）',
      note('设了之后每次开机要输一次才用得了 Key；别人拿到这块硬盘、或复制走整个目录，都解不开。忘了密码没法找回，只能重录 Key。'),
      row('新主密码', '至少 6 位',
        el('div', { style: 'display:flex;gap:8px;align-items:center;flex-wrap:wrap' },
          p1, p2, hint,
          btn('设置', 'primary sm', async () => {
            const r = await run('vault_set_password', { pwd: p1.value, again: p2.value, hint: hint.value });
            if (r && r.ok) { p1.value = ''; p2.value = ''; loadVault(); }
          })))));
  } else {
    body.appendChild(panel('主密码',
      row('改主密码', '先解锁，再设新的（会用新随机盐重新派生并整包重加密）',
        el('div', { style: 'display:flex;gap:8px;align-items:center;flex-wrap:wrap' },
          p1, p2, hint,
          btn('修改密码', 'sm', async () => {
            const r = await run('vault_set_password', { pwd: p1.value, again: p2.value, hint: hint.value });
            if (r && r.ok) { p1.value = ''; p2.value = ''; loadVault(); }
          }))),
      row('移除主密码', `退回只靠 Windows 账户这一层。当前有 ${V.count} 条凭据，移除后会重新加密一遍再落盘。`,
        btn('移除主密码', 'danger sm', async () => {
          if (await askConfirm('移除主密码？\n\n之后凭据只靠这台机器的 Windows 账户保护，开机即自动可读。', { danger: true, okText: '移除' })) {
            const r = await run('vault_clear_password', { confirm: true });
            if (r && r.ok) loadVault();
          }
        })),
      V.locked ? null : row('立即锁定', '清掉内存里的明文，下次要用得重新输密码。',
        btn('锁定', 'sm', async () => { await run('vault_lock', {}); loadVault(); }))));
  }

  body.appendChild(panel('这些不动',
    note('登录态在各 Agent 自己的加密存储里，驾驶舱只搬目录；账号目录不加密，要防翻盘就把数据根放 BitLocker 盘。')));
}

/* 设置 → 外观：「设置」弹层的编辑器（勾选 + 上下排序；侧导菜单那栏用上面的拖拽编辑器）。
   全量候选 = 已勾的（按保存顺序）+ 没勾的（按固定顺序），存盘只存勾中的 id。 */
function menuEditor(key, pool, inLabel) {
  const canonical = Object.keys(pool);
  const saved = Array.isArray(S.data?.settings?.appearance?.[key])
    ? S.data.settings.appearance[key].filter((id) => pool[id])
    : canonical.slice();
  const order = [...saved, ...canonical.filter((id) => !saved.includes(id))];
  const commit = () => setSetting('appearance', key, order.filter((id) => saved.includes(id)));
  const wrap = el('div', { class: 'mm-editor' });
  order.forEach((id, i) => {
    const [label] = pool[id];
    const up = el('button', { class: 'btn plain sm mm-move', type: 'button', title: '上移', aria: { label: `上移${label}` } }, '↑');
    up.disabled = i === 0;
    up.addEventListener('click', () => { [order[i - 1], order[i]] = [order[i], order[i - 1]]; commit(); });
    const down = el('button', { class: 'btn plain sm mm-move', type: 'button', title: '下移', aria: { label: `下移${label}` } }, '↓');
    down.disabled = i === order.length - 1;
    down.addEventListener('click', () => { [order[i + 1], order[i]] = [order[i], order[i + 1]]; commit(); });
    const chk = el('input', { type: 'checkbox' });
    chk.checked = saved.includes(id);
    chk.addEventListener('change', () => {
      if (chk.checked) saved.push(id);
      else saved.splice(saved.indexOf(id), 1);
      commit();
    });
    const ic = menuIcon(id);
    ic.classList.add('mm-ico');
    wrap.appendChild(el('div', { class: 'mm-row' },
      up, down, chk, ic,
      el('span', { class: 'mm-name' }, label),
      saved.includes(id) ? el('span', { class: 'mm-state' }, inLabel) : el('span', { class: 'mm-state off' }, '不显示')));
  });
  return wrap;
}

/* 设置 → 外观：「侧导菜单」编辑器，照 Qoder 的「编辑侧导菜单」做——
   左栏「侧栏布局预览」是侧栏上真实的样子（首页 / 更多 / 设置三行固定带锁），
   右栏「收进更多」是收进「··· 更多」弹层的项；按住行尾六个点拖动，可以面板内排序、
   也可以跨栏（拖进左栏 = 出现在侧栏上，拖回右栏 = 收进弹层）。落盘：
   side_visible（侧栏上的项，按序）+ side_menu（收进「更多」的项，按序）。 */
function sideMenuEditor() {
  const { vis, more } = sideMenuSplit(true);
  const hidden = Array.isArray(S.data?.settings?.appearance?.side_hidden) ? S.data.settings.appearance.side_hidden : [];
  const wrap = el('div', { class: 'se-wrap' });
  const mkPanel = (cap, panelKey) => {
    const list = el('div', { class: 'se-list' });
    const panel = el('div', { class: 'se-panel', data: { panel: panelKey } }, el('div', { class: 'se-cap' }, cap), list);
    return { panel, list };
  };
  const A = mkPanel('侧栏布局预览', 'side');
  const B = mkPanel('收进「更多」', 'more');
  const lockedRow = (iconId, label, key) => {
    const lk = menuIcon('lock');
    lk.classList.add('se-lockico');
    return el('div', { class: 'se-row locked', data: { lock: key } },
      menuIcon(iconId), el('span', { class: 'se-name' }, label),
      el('span', { class: 'se-lock', title: '固定项' }, lk));
  };
  const dragRow = (id, panelKey) => {
    const row = el('div', { class: 'se-row', data: { id } },
      menuIcon(id), el('span', { class: 'se-name' }, SIDE_MENU_ITEMS[id][0]));
    const isHidden = hidden.includes(id);
    const eye = el('button', {type: 'button', class: 'se-eye', title: isHidden ? '显示这个入口' : '隐藏这个入口',
      aria: {label: (isHidden ? '显示' : '隐藏') + SIDE_MENU_ITEMS[id][0], pressed: String(!isHidden)}});
    eye.innerHTML = isHidden
      ? '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7"><path d="M3 3l18 18M10.6 10.6a2 2 0 002.8 2.8M6.5 6.5C4 8 2.5 10 2 12c1.5 4 5.4 7 10 7 1.5 0 3-.3 4.3-.9M9 5.3A10 10 0 0112 5c4.6 0 8.5 3 10 7-.5 1.3-1.4 2.5-2.5 3.6"/></svg>'
      : '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7"><path d="M2 12c1.5-4 5.4-7 10-7s8.5 3 10 7c-1.5 4-5.4 7-10 7S3.5 16 2 12z"/><circle cx="12" cy="12" r="3"/></svg>';
    if (isHidden) row.style.opacity = '0.55';
    eye.addEventListener('click', async () => {
      await setSetting('appearance', 'side_hidden', isHidden ? hidden.filter(x => x !== id) : [...hidden, id]);
      renderViewlist();
    });
    row.appendChild(eye);
    const handle = el('span', { class: 'se-handle', title: '拖动排序或跨栏' });
    handle.innerHTML = MENU_ICONS.dots;
    row.appendChild(handle);
    handle.addEventListener('pointerdown', (e) => startRowDrag(e, id, panelKey, row, A, B));
    return row;
  };
  A.list.appendChild(lockedRow('home', '首页', 'home'));
  for (const id of vis) A.list.appendChild(dragRow(id, 'side'));
  A.list.appendChild(lockedRow('more', '更多', 'more'));
  A.list.appendChild(lockedRow('gear', '设置', 'gear'));
  if (!more.length) B.list.appendChild(el('div', { class: 'se-empty' }, '把左边的行拖进来，就收进「更多」'));
  for (const id of more) B.list.appendChild(dragRow(id, 'more'));
  wrap.appendChild(A.panel);
  wrap.appendChild(B.panel);
  return wrap;
}

/* 一次跨栏拖拽：pointerdown 抓住六个点 → 移动时跟手一个幽灵标签（看得到自己拖的是谁），
   目标面板整块高亮 + 在真实插入位置画一条落点线（空列表也有落点，不再"一点反应都没有"）
   → 松手落盘。数据源是两个数组（side_visible / side_menu），并集恒等于全部候选项。 */
function startRowDrag(e, id, fromPanel, rowEl, A, B) {
  if (e.button !== 0) return;
  e.preventDefault();
  seDrag = id;
  rowEl.classList.add('dragging');
  const ghost = el('div', { class: 'se-ghost' }, menuIcon(id),
    el('span', {}, SIDE_MENU_ITEMS[id][0]));
  document.body.appendChild(ghost);
  const ind = el('div', { class: 'se-ind' });
  let indHost = null;
  let target = null;
  const clearMarks = () => {
    document.querySelectorAll('.se-panel').forEach((p) => p.classList.remove('drop-on'));
    document.querySelectorAll('.se-row').forEach((r) => r.classList.remove('drop-above', 'drop-below'));
    if (indHost) { ind.remove(); indHost = null; }
  };
  const move = (ev) => {
    // 幽灵标签压在光标左上方，不遮住下面那条落点线
    ghost.style.left = `${ev.clientX + 16}px`;
    ghost.style.top = `${ev.clientY - 34}px`;
    clearMarks();
    target = null;
    const under = document.elementFromPoint(ev.clientX, ev.clientY);
    const panel = under && under.closest('.se-panel');
    if (!panel) return;
    const key = panel.dataset.panel;
    const rows = [...panel.querySelectorAll('.se-row')];
    const locks = rows.filter((r) => r.classList.contains('locked'));
    const cands = rows.filter((r) => !r.classList.contains('locked') && r !== rowEl);
    const pr = panel.getBoundingClientRect();
    // 可插入区间：左栏夹在「首页」和「更多」之间（三行固定项不能被动），右栏整块都行。
    // 注意 vis 为空时这个区间只有行间那 3px——不能因为"窄"就不提示，那正是最需要提示的时候。
    const topBound = key === 'side' && locks[0]
      ? locks[0].getBoundingClientRect().bottom : pr.top + 8;
    const botBound = key === 'side' && locks[1]
      ? locks[1].getBoundingClientRect().top : pr.bottom - 8;
    panel.classList.add('drop-on');
    let before = null;
    for (const r of cands) {
      const rc = r.getBoundingClientRect();
      if (ev.clientY < rc.top + rc.height / 2) { before = r; break; }
    }
    let y;
    if (before) y = before.getBoundingClientRect().top - pr.top - 2;
    else {
      const last = cands[cands.length - 1];
      y = last ? last.getBoundingClientRect().bottom - pr.top : topBound - pr.top + 2;
    }
    const lo = topBound - pr.top;
    const hi = Math.max(lo, botBound - pr.top - 3);
    y = Math.min(Math.max(y, lo), hi);
    panel.appendChild(ind);
    indHost = panel;
    ind.style.top = `${y}px`;
    target = { panel: key, before: before ? before.dataset.id : null };
  };
  const up = () => {
    document.removeEventListener('pointermove', move, true);
    document.removeEventListener('pointerup', up, true);
    document.removeEventListener('pointercancel', up, true);
    clearMarks();
    ghost.remove();
    rowEl.classList.remove('dragging');
    seDrag = null;
    if (!target || (target.panel === fromPanel && target.before === id)) { renderSettings(); return; }
    const vis = sideMenuSplit(true).vis.slice();
    const more = sideMenuSplit(true).more.slice();
    const src = fromPanel === 'side' ? vis : more;
    const i = src.indexOf(id);
    if (i >= 0) src.splice(i, 1);
    const dst = target.panel === 'side' ? vis : more;
    const j = target.before ? dst.indexOf(target.before) : dst.length;
    dst.splice(j < 0 ? dst.length : j, 0, id);
    setSetting('appearance', 'side_visible', vis);
    setSetting('appearance', 'side_menu', more);
    renderNav(S.data);   // 侧栏立刻跟上（seDrag 已清，允许重建）
    renderSettings();    // 面板按新划分重排
  };
  document.addEventListener('pointermove', move, true);
  document.addEventListener('pointerup', up, true);
  document.addEventListener('pointercancel', up, true);
}

/* ---------------- 远程控制页（手机扫码） ----------------
   原来是设置里的一节，现在跟密钥管理 / 模型反代并列，是侧栏一级入口。
   只在打开这一页时读 remote_view（带 4.5 秒防抖，4 秒轮询重渲染不会连打后端）。
   开关 / 配对码 / 设备吊销都走 action，视图跟着回包重读。 */
let remoteBusy = false;
let remoteSelectedIp = '';
async function loadRemoteView(force) {
  if (remoteBusy) return;
  if (!force && S.remoteView && Date.now() - (S.remoteAt || 0) < 4500) return;
  remoteBusy = true;
  const r = await invoke('action', { payload: { action: 'remote_view' } }).catch(() => null);
  remoteBusy = false;
  if (r && r.ok) { S.remoteView = r.view; S.remoteAt = Date.now(); }
  if (S.view === 'remote') renderRemotePage();
}

function remoteAgo(sec) {
  if (sec == null) return '—';
  if (sec < 90) return '刚刚';
  if (sec < 5400) return Math.round(sec / 60) + ' 分钟前';
  if (sec < 172800) return Math.round(sec / 3600) + ' 小时前';
  return Math.round(sec / 86400) + ' 天前';
}

function remoteSection(body, panel, row, actBtn) {
  const V = S.remoteView;
  if (!V) {
    if (!remoteBusy) loadRemoteView(true);
    body.appendChild(panel('远程控制', el('div', { class: 'empty' }, '正在读…')));
    return;
  }
  if (!V.enabled) {
    body.appendChild(panel('远程控制（手机 / 平板）',
      el('div', { class: 'invline' },
        '关着。开启后本机监听 ', el('b', {}, `${V.url}`), '，同一网络里的手机扫码进来，能看额度、触发刷新和签到。'),
      el('div', { class: 'invline warn' },
        '这是把驾驶舱放到网络上：只放行只读+刷新+签到（换号/删除/搬家不开放），明文 Key 永不出网；重启后需要重新开启。'),
      row('开关', '开启即生成配对二维码（10 分钟有效）', actBtn('开启', async () => {
        const r = await invoke('action', { payload: { action: 'remote_enable' } });
        toast((r && r.msg) || '', r && r.ok);
        loadRemoteView(true);
      }))));
    return;
  }
  // 已开启：二维码 + 配对码 + 设备 + 审计
  loadRemoteView();   // 防抖刷新：面板开着时 4 秒轮询重渲染，这里顶多 4.5 秒真拉一次
  const P = V.pair;
  const addresses = P?.urls || [];
  const selected = addresses.find(a => a.ip === remoteSelectedIp) || addresses[0];
  if (selected) remoteSelectedIp = selected.ip;
  const addressSelect = addresses.length > 1
    ? el('select', { value: remoteSelectedIp, onchange: e => {
        remoteSelectedIp = e.target.value;
        renderRemotePage();
      } }, addresses.map(a => el('option', { value: a.ip, selected: a.ip === remoteSelectedIp },
        `${a.interface || '网卡'} · ${a.ip}`)))
    : null;
  const pairBox = P
    ? el('div', { style: 'display:flex;flex-direction:column;gap:6px' },
        addressSelect,
        el('img', {
          src: 'data:image/svg+xml;utf8,' + encodeURIComponent(selected?.qr_svg || P.qr_svg || ''),
          alt: '手机扫码配对', width: 190, height: 190,
          style: 'background:#fff;border-radius:12px;padding:8px;display:block',
        }),
        el('div', { class: 'kv' }, `${selected?.url || P.url}`),
        el('div', { class: 'kv' }, `配对码 `, el('b', {}, P.code), ` · ${Math.max(0, Math.round(P.expires_in / 60))} 分钟内有效`))
    : el('div', { class: 'empty' }, '（当前没有有效配对码，点「生成配对码」）');
  body.appendChild(panel('远程控制 · 监听中',
    row('状态', '手机请连接与电脑互通的网络，然后扫下面的二维码',
      el('span', { class: 'kv' }, `0.0.0.0:${V.port}`)),
    el('div', { class: 'invline' }, V.fw_ok
      ? '已找到远控防火墙规则；这不保证手机与电脑之间的网络互通。'
      : '未找到远控防火墙规则；如系统弹出授权，请允许添加规则。'),
    el('div', { class: 'invline' }, '校园网或访客 Wi‑Fi 可能禁止设备互访。扫码无法打开时，可尝试让电脑连接手机热点后重新生成二维码。'),
    rowWide('二维码', '一次性配对码换设备凭据，扫完即作废', pairBox),    row('生成新码', '旧码立刻作废', actBtn('生成配对码', async () => {
      await invoke('action', { payload: { action: 'remote_code' } });
      loadRemoteView(true);
    })),
    row('关闭', ['starting', 'ready', 'reconnecting'].includes(V.tunnel?.state)
      ? '公网远控开启期间持续运行，关闭后停止连接'
      : `无人访问 ${V.idle_off_h} 小时也会自动关`, actBtn('关闭远程控制', async () => {
      const r = await invoke('action', { payload: { action: 'remote_disable' } });
      toast((r && r.msg) || '', r && r.ok);
      loadRemoteView(true);
    }))));
  const dev = (V.devices || []).map((d) => row(
    d.name || d.id,
    `${d.created_at ? '配对于 ' + remoteAgo(Date.now() / 1000 - d.created_at) + ' · ' : ''}最近访问 ${remoteAgo(d.last_seen_ago)}`,
    actBtn('吊销', async () => {
      const r = await invoke('action', { payload: { action: 'remote_device_revoke', id: d.id } });
      toast((r && r.msg) || '', r && r.ok);
      loadRemoteView(true);
    })));
  body.appendChild(panel('已配对设备',
    ...(dev.length ? dev : [el('div', { class: 'empty' }, '还没有设备配对，扫码进来第一台')]),
    el('div', { class: 'invline' }, '手机端能做的：看板 / 额度 / 签到 / 一键刷新 / Key 测活。别的都得回桌面。')));
  const log = (V.audit || []).map((a) => el('div', { class: 'kv' },
    `${a.t || ''} · ${a.ev || ''} · ${a.ip || ''}${a.d ? ' · ' + a.d : ''}`));
  body.appendChild(panel('访问记录',
    ...(log.length ? log : [el('div', { class: 'empty' }, '还没有记录')]),
    el('div', { class: 'invline' }, '完整日志在 数据根/logs/remote-access.log。手机连不上时先看 Windows 防火墙有没有放行本程序。')));
}

/* 远程控制整页：内容区就是 remoteSection 那几块，外面套侧栏一级页的骨架。
   4 秒轮询每拍都会重画，滚动位置由 render() 里的 keepScroll 兜住。 */
function renderRemotePage() {
  const body = $('remote-body');
  if (!body) return;
  clear(body);
  const panel = (title, ...rows) => el('section', { class: 'panel' }, el('h2', {}, title), ...rows);
  try {
    remoteSection(body, panel, row, actBtn);
  } catch (err) {
    body.appendChild(el('section', { class: 'panel' },
      el('h2', {}, '远程控制：渲染出错'),
      el('div', { class: 'invline bad' }, String((err && err.stack) || err))));
  }
}

function renderSettings() {
  // 远程控制已经搬出设置页：万一 setSection 还停在一个不存在的节上，回落到常规
  if (!SET_SECTIONS.some(([id]) => id === setSection)) setSection = 'general';
  // 右栏自己滚（左菜单另算）
  const host = $('set-body') || document.querySelector('.content');
  if (setLast !== setSection) {
    setLast = setSection;
    setScroll = 0;
  } else {
    setScroll = host.scrollTop;
  }
  document.querySelectorAll('#set-nav button[data-sec]').forEach((b) => {
    b.setAttribute('aria-current', String(b.dataset.sec === setSection));
  });
  const body = $('set-body');
  clear(body);
  const st = S.data.settings || {};
  const g = st.general || {}, a = st.appearance || {}, q = st.quota || {}, p = st.proxy || {}, pr = st.profile || {}, ai = st.ai || {};
  const panel = (title, ...rows) => el('section', { class: 'panel' }, el('h2', {}, title), ...rows);

  const nav = $('set-nav');
  if (!nav.firstChild) renderSettingsNavigation(nav);
  settingsPageHeading(body);

  if (setSection === 'profile') {
    body.appendChild(panel('个人资料',
      row('昵称', '显示在窗口标题与备份文件名里，方便多机辨认是谁的配置',
        textCtrl(pr.nickname, '例如：工作电脑', (v) => setSetting('profile', 'nickname', v))),
      row('备注', '', textCtrl(pr.note, '这台机器的说明', (v) => setSetting('profile', 'note', v), true))));
  }

  if (setSection === 'general') {
    body.appendChild(panel('常规',
      row('开机自动启动', '登录后驻留托盘，继续监控额度与临期提醒',
        switchCtrl(g.autostart, async (v) => {
          const r = await invoke('set_autostart', { enable: v });
          toast(r.msg, r.ok);
          if (r.ok) { g.autostart = v; renderSettings(); }
        })),
      row('关闭窗口时', '托盘菜单里的「退出」始终可以彻底结束程序',
        segCtrl([['tray', '收进托盘'], ['exit', '直接退出']], g.close_action,
          (v) => setSetting('general', 'close_action', v))),
      // 这个开关管的是驾驶舱自己的临期弹窗（当天第一次刷新时弹一次），
      // 不发系统通知——旧文案写"弹系统通知"，跟实际行为对不上。
      row('临期提醒自动弹窗', '驾驶舱每天首次发现临期额度时弹窗。后台检查发现临期额度也会发送系统通知。关闭后仍可查看顶栏临期列表。',
        switchCtrl(g.notify_alerts, (v) => setSetting('general', 'notify_alerts', v))),
      row('界面刷新间隔', '进程与额度状态的轮询频率，越小越跟手越费电',
        segCtrl([[2, '2 秒'], [4, '4 秒'], [10, '10 秒']], g.refresh_sec,
          (v) => setSetting('general', 'refresh_sec', v))),
      row('自动发现 Agent', '启动时扫描，安装记录或程序入口变化后自动复扫。关闭后可在侧栏手动扫描。',
        switchCtrl(g.auto_scan, (v) => setSetting('general', 'auto_scan', v)))));
    shellSection(body, panel, row, actBtn, btn);
  }

  if (setSection === 'appearance') {
    brandSettings(body, panel, a);
    // 桌面助手的开关（悬浮球 / 桌宠 / 提醒卡片……）已经挪到 设置 → 更多功能 → 桌面助手，
    // 外观页只管外观本身：品牌图标、主题、密度、字号、导航布局。
    body.appendChild(panel('外观',
      row('主题', '深色石墨 + 琥珀金；浅色暖纸 + 深琥珀，两套都过了 WCAG AA 对比度',
        segCtrl([['light', '浅色'], ['system', '跟随系统'], ['dark', '深色']], a.theme,
          (v) => setSetting('appearance', 'theme', v))),
      row('界面密度', '紧凑模式缩小间距，一屏能看更多账号',
        segCtrl([['comfortable', '舒适'], ['compact', '紧凑']], a.density,
          (v) => setSetting('appearance', 'density', v))),
      row('字号', '',
        segCtrl([[85, '小'], [100, '标准'], [115, '大'], [130, '特大']], a.font_scale,
          (v) => setSetting('appearance', 'font_scale', v))),
      row('导航栏宽度', `${NAV_MIN}–${NAV_MAX} 像素；也可以直接拖动左栏与右栏之间的竖线，双击竖线恢复默认。名字被截断时就调宽这里。`,
        el('div', { class: 'ctlrow' },
          numCtrl(navWidth(a.nav_w), NAV_MIN, NAV_MAX, (v) => setSetting('appearance', 'nav_w', v)),
          actBtn('恢复默认', () => setSetting('appearance', 'nav_w', NAV_DEFAULT)))),
      row('侧栏形态', '只剩一列程序图标，悬停可看名字；点 « / » 或 Ctrl+B 切换。',
        segCtrl([['auto', '自动'], ['expand', '总是展开'], ['collapse', '总是收起']],
          a.nav_collapsed === true ? 'collapse' : (a.nav_collapsed === false ? 'expand' : 'auto'),
          (v) => setSetting('appearance', 'nav_collapsed', v === 'auto' ? null : v === 'collapse'))),
      rowWide('侧导菜单', '左边是侧栏上实际的样子（首页 / 更多 / 设置固定不动），右边是收进「更多」的；'
        + '按住行尾六个点拖动，可以排序、也可以跨栏。',
        sideMenuEditor(), 'set-navmenu'),
      rowWide('「设置」菜单', '侧栏「设置」弹层里放哪些项、按什么顺序。',
        menuEditor('gear_menu', GEAR_MENU_ITEMS, '在「设置」里'))));
  }

  if (setSection === 'quota') {
    body.appendChild(panel('额度提醒',
      row('黄色提醒：过期前多少天', '顶栏的「临期 N」徽章里会出现该账号',
        numCtrl(q.warn_days, 1, 365, (v) => setSetting('quota', 'warn_days', v))),
      row('红色提醒：过期前多少天', '不能超过黄色提醒天数。缩短黄色期限时会自动调低红色期限。',
        numCtrl(q.danger_days, 1, q.warn_days || 30, (v) => setSetting('quota', 'danger_days', v))),
      row('临期通知', g.notify_alerts ? '自动弹窗和系统通知已开启。' : '自动弹窗和系统通知已关闭。', actBtn('通知设置', () => openSettingsSearchItem({sec:'general', target:'临期提醒自动弹窗'}))),
      row('小浣熊积分同步', '默认开启。已绑定且未隐藏的账号按下方间隔读取余额、签到和订单，最快每 30 分钟一次。关闭后可手动刷新。账号卡「积分对账」可补录和校正。',
        switchCtrl(q.raccoon_sync !== false, v => setSetting('quota', 'raccoon_sync', v))),
      row('自动抓取间隔', '控制后台检查账号额度与联网套餐的间隔，不影响界面轮询。',
        segCtrl([[10, '10 分钟'], [30, '30 分钟'], [60, '1 小时'], [240, '4 小时']], q.auto_fetch_min,
          (v) => setSetting('quota', 'auto_fetch_min', v)))));
  }

  if (setSection === 'logs') {
    const box = el('div', { class: 'runlog' });
    box.appendChild(el('div', { class: 'runlog-bar' },
      el('code', { class: 'mono', title: logCache?.path || LOG_PATH_HINT },
        logCache?.path || LOG_PATH_HINT),
      el('span', { class: 'sp' }),
      btn(logBusy ? '读取中…' : '刷新', 'sm', () => loadRunLog(), '重新读一次日志尾部'),
      btn('复制这些行', 'sm', () => copyText((logCache?.lines || []).join('\n')),
        '出问题要发给别人看时，一次复制走')));
    box.appendChild(el('div', { class: 'runlog-note' },
      '启动、退出、panic 各记一行。被外力结束（换 exe 的 Stop-Process、任务管理器、关机）'
      + '不会写出退出行——所以「有 start 没有配对的 exit」就说明不是程序自己走的。'));
    if (!logCache && logBusy) {
      box.appendChild(el('div', { class: 'runlog-empty' }, '正在读取…'));
    } else if (logCache?.error) {
      box.appendChild(el('div', { class: 'runlog-empty bad' }, `读取失败：${logCache.error}`));
    } else if (!logCache?.lines?.length) {
      box.appendChild(el('div', { class: 'runlog-empty' },
        '还没有日志：这个文件是从这一版才开始写的，重启一次驾驶舱就有了。'));
    } else {
      const pre = el('div', { class: 'runlog-lines mono' });
      for (const ln of logCache.lines) pre.appendChild(el('div', { class: 'runlog-line' }, ln));
      box.appendChild(pre);
    }
    body.appendChild(el('section', { class: 'panel' }, el('h2', {}, '运行日志'), box));
    // 第一次进这一节自动读一次。用宏任务错开：在 renderSettings 里同步重建自己会套娃
    if (!logCache && !logBusy) setTimeout(loadRunLog, 0);
  }

  if (setSection === 'ai') {
    body.appendChild(panel('多模态识别',
      row('Base URL', 'OpenAI 兼容接口地址，程序请求 <Base URL>/chat/completions。默认阿里云百炼兼容端点',
        textCtrlId('ai-base-url', ai.base_url, 'https://dashscope.aliyuncs.com/compatible-mode/v1',
          (v) => setSetting('ai', 'base_url', v), true)),
      row('API Key', ai.key_held && !ai.key
        ? '原文在加密保管箱里，不回填。要换直接填，要清掉就留空保存；发请求时由程序拼进 Authorization 头。'
        : '只存本机，落盘前进加密保管箱（vault.json）；发请求时由程序自己拼进 Authorization 头，不经过界面',
        textCtrlId('ai-key', ai.key, ai.key_held ? '（已保存，填了才覆盖）' : 'sk-…', (v) => setSetting('ai', 'key', v), true)),
      row('文本模型', '解析 key 清单这类纯文字任务，快模型就够（qwen-flash / qwen3.5-flash），别用思考模型',
        textCtrl(ai.model, 'qwen-flash', (v) => setSetting('ai', 'model', v))),
      row('截图模型', '要支持视觉。qwen-vl-flash 够日常用，vl-max 更准但慢',
        textCtrl(ai.model_vision || '', 'qwen-vl-flash', (v) => setSetting('ai', 'model_vision', v))),
      row('获取模型列表', '向 <Base URL>/models 发一次请求，列出这个地址实际支持的模型；点列表里的名字直接填进「模型名」',
        el('div', { class: 'grow-wrap' }, aiModelsBtn())),
      aiModelsList(),
      row('连通性测试', '发一句「只回复 OK」，验证地址、Key、模型三者是否配对；结果留在下面这行，不是一闪而过的弹框',
        actBtn('测试', () => aiTest())),
      aiTestResult()));
    body.appendChild(panel('现在能识别什么',
      row('积分截图 → 逐笔额度', '卡片「账号设置 → 额度与用量 → 截图识别」，截图在剪贴板里时直接 Ctrl+V 也行',
        el('span', { class: 'kv' }, '已接')),
      row('活动截图 → 一条福利', '「福利活动 → ＋ 添加福利」表单里 Ctrl+V 贴截图，标题/说明/到期日/每天重复一起填好',
        el('span', { class: 'kv' }, '已接')),
      row('文字 / 截图 → API 台账', '「快速登记」先跑本机规则（离线），认不出才交给模型；认出来的站点、密钥与名称当场建好。',
        el('span', { class: 'kv' }, '已接')),
      row('登记完仍要逐条核对', '规则与模型都会认错，站点名、余额、过期日最容易出错，点「改」随时修',
        el('span', { class: 'kv' }, '落盘后可改'))));
  }

  // 新面板出错时当场显示原因，别把整页渲染带崩
  const safe = (fn, name) => {
    try {
      fn();
    } catch (err) {
      body.appendChild(el('section', { class: 'panel' },
        el('h2', {}, `${name}：渲染出错`),
        el('div', { class: 'invline bad' }, String((err && err.stack) || err))));
    }
  };
  if (setSection === 'storage') safe(() => storageSection(body, panel, row, actBtn), '存储');
  if (setSection === 'security') safe(() => securitySection(body, panel, row, actBtn), '凭据安全');
  // 「更多功能」：侧栏「更多」里的入口在设置里逐项给介绍、打开按钮和侧导菜单位置
  if (typeof SETTINGS_FEATURE_META !== 'undefined' && SETTINGS_FEATURE_META[setSection]) {
    safe(() => renderSettingsFeature(body, panel, actBtn, setSection), '更多功能');
  }

  if (setSection === 'discovery' && discoveryReview) {
    const reviewHost = el('div', { class: 'discovery-host' });
    body.appendChild(reviewHost);
    discoveryReview.render(reviewHost);
  }
  if (setSection === 'advanced') {
    body.appendChild(panel('高级',
      row('重置多开能力判定', '清掉实测记录，下次启动账号时重新判断该产品能否独立目录多开',
        actBtn('重置', () => run('reset_caps'))),
      row('打开数据目录', '账号档案、备份、设置都在这里',
        actBtn('打开', () => run('open_data_dir')))));

    const bs = S.data.backups || [];
    const totalMb = bs.reduce((s, b) => s + (b.mb || 0), 0);
    const btb = el('tbody');
    for (const b of bs) {
      btb.appendChild(el('tr', {},
        el('td', { class: 't', title: b.file }, `${b.app} / ${b.account}`),
        el('td', {}, `${b.mb} MB`),
        el('td', {}, b.at),
        el('td', {}, btn('删除', 'danger sm', async () => {
          if (await askConfirm(`删除备份 ${b.file}？\n删掉后这个时间点的快照就没了（账号本身不受影响）。`,
            { danger: true, okText: '删除备份' })) {
            run('delete_backup', { file: b.file });
          }
        }, '只删这份 zip 快照，不影响账号目录'))));
    }
    body.appendChild(el('section', { class: 'panel' },
      el('h2', {}, `账号备份（${bs.length} 份 · 共 ${totalMb.toFixed(1)} MB）`),
      el('p', { style: 'font-size:12.5px;color:var(--text-muted);margin-bottom:10px' },
        '备份是把某个账号的整个数据目录打包成 zip 存到数据根的 backups/ 下（位置见 设置→存储），'
        + '会真实占用磁盘（已自动跳过 Cache/logs 等可再生缓存）。删掉备份不影响账号本身，只丢这份快照。'),
      bs.length
        ? el('div', { class: 'tablewrap' },
          el('table', { class: 'tbl' },
            el('thead', {}, el('tr', {},
              el('th', { class: 'col-app' }, '账号'),
              el('th', { style: 'width:15%' }, '大小'),
              el('th', { style: 'width:22%' }, '时间'),
              el('th', { style: 'width:15%' }, ''))), btb))
        : el('div', { class: 'empty' }, '还没有备份。在账号卡片上点「备份」生成第一份。')));

    body.appendChild(el('section', { class: 'panel' },
      el('h2', {}, '手动添加程序'),
      row('登记一个本机程序', '自动扫描认不出来的用它：填可执行文件路径即可，不改动该程序任何文件。',
        actBtn('＋ 添加程序', openAddApp))));

    const hid = S.data.hidden_apps || [];
    // 登记表里那批"官方默认路径"的产品（Antigravity / Cursor / Kiro / Windsurf / Zed /
    // GitHub Copilot / Grok / CodeBuddy / Trae 系）默认只在装了、或已有账号卡时才占侧栏一格。
    // 这个开关把它们全放出来——要看全量登记表、或者想给还没装的先建卡时用。
    const showAll = !!(S.data.show_uninstalled);
    body.appendChild(el('section', { class: 'panel' },
      el('h2', {}, '未安装的程序'),
      row('显示未安装的程序',
        '登记表里预置了十几个 Agent 的官方默认安装位置，换台装了它们的机器就能自动认出来。'
        + '默认这些"这台机器上没装、也没有账号卡"的条目不出现在左侧列表里——否则光是没装的就会多出十几条。'
        + `现在：${showAll ? '全部显示' : '只显示装了或有账号卡的'}。`,
        actBtn(showAll ? '收起未安装的' : '全部显示', async () => {
          await run('show_uninstalled', { on: !showAll });
        }))));

    const htb = el('tbody');
    for (const h of hid) {
      htb.appendChild(el('tr', {},
        el('td', { class: 't', title: h.exe }, h.name),
        el('td', {}, chip(h.discovered ? '自动发现' : '内置', '')),
        el('td', {}, btn('恢复显示', 'sm', () => run('unhide_app', { app: h.id }), '让它重新出现在左侧列表'))));
    }
    body.appendChild(el('section', { class: 'panel' },
      el('h2', {}, `已隐藏的程序（${hid.length}）`),
      el('p', { style: 'font-size:12.5px;color:var(--text-muted);margin-bottom:10px' },
        '这里列出的是已经被隐藏掉的程序，点「恢复显示」把它放回左侧列表。'
        + '隐藏程序：左侧程序名右键，或选中后点卡片区右上。不会卸载，也不动账号目录。'),
      hid.length
        ? el('div', { class: 'tablewrap' },
          el('table', { class: 'tbl' },
            el('thead', {}, el('tr', {},
              el('th', { class: 'col-app' }, '程序'),
              el('th', { style: 'width:20%' }, '来源'),
              el('th', { style: 'width:22%' }, ''))), htb))
        : el('div', { class: 'empty' }, '还没有隐藏任何程序。不想看到某个程序，就在左侧右键它 →「隐藏程序」。')));
  }

  if (setSection === 'help') safe(() => renderHelp(body, panel), '帮助与教程');

  if (setSection === 'about') renderAboutSettings(body, panel);
  restoreScroll(host, setScroll);
}
// 本机余额直读：串号时先问一句要不要改绑，绝不静默覆盖另一个账号的数
/* 读数结果的三种收尾：认人（改绑）、缺登录（开这个号自己的窗口）、成功（报一句）。
   pullLocal 和 refreshQuota 共用，避免两条路各写一遍、说法还不一样。 */
const readDone = (app, name, r) => {
  toast(r.msg, r.ok);
  if (!r.ok) return;
  // 后端可能顺手把「账号N」改成真实用户名：浮窗开着的话得跟上改名，否则下次点击用旧名找不到实例
  if (r.renamed && S.detail && S.detail.app === app && S.detail.name === name) S.detail.name = r.renamed;
  load();
};
async function rebindAndRetry(app, name, r, act) {
  const f = r.found || {};
  const again = await askConfirm(
    `${r.msg}

本机当前登录：${f.account || '?'}（剩 ${nfmt(f.left)} / 共 ${nfmt(f.total)}，到期 ${dtxt(f.expires_on)}）`,
    { title: r.already_bound ? '这个登录态已经绑在别的账号上了' : '本机登录的账号和这个档案不是同一个',
      danger: true, okText: r.already_bound ? '仍然绑定为同一个号' : '改绑为当前账号' });
  if (!again) return;
  readDone(app, name, await invoke('action', { payload: { action: act, app, name, force: true } }));
}
async function pullLocal(app, name, act = 'pull_local') {
  const r = await invoke('action', { payload: { action: act, app, name } })
    .catch((e) => ({ ok: false, msg: `读取失败：${e}` }));
  if (r.mismatch || r.already_bound) return rebindAndRetry(app, name, r, act);
  readDone(app, name, r);
  return r;
}
/* 卡片上唯一的读数入口。后端 quota_refresh 自己挑层：
   官网逐包（用量 + 每个包 + 各自到期 + 每日消耗）→ 读不到才退到本机/服务端汇总。
   缺会话时不再让她去找第二颗按钮——当场把这个号自己的登录窗口开起来。

   silent = 自动补数（afterWebLogin 那条轮询）用的：只把后端结果交回去，
   不弹任何确认框、不报失败提示。自动路径一弹框就会和她的登录抢窗口：
   登录还没生效时那一次 401 会把"要登录"再问一遍，她点确定又开一次轮询，
   于是越点越乱、刚登的那个号看着像白登了（2026-12-04 实测）。
   同一个号的刷新也只跑一趟，连点两下不该叠两个框。 */
const quotaRefreshes = new Map();
function refreshQuota(app, name, opts = {}) {
  const silent = !!opts.silent;
  const key = JSON.stringify([app, name]);
  const running = quotaRefreshes.get(key);
  if (running) {
    // 自动那趟在跑、她这会儿手动点了：等它跑完再老老实实跑一趟会弹框的
    if (!silent) return running.then(() => refreshQuota(app, name));
    return running;
  }
  const p = refreshQuotaOnce(app, name, silent)
    .finally(() => { if (quotaRefreshes.get(key) === p) quotaRefreshes.delete(key); });
  quotaRefreshes.set(key, p);
  return p;
}
async function refreshQuotaOnce(app, name, silent) {
  if (!silent) toast(`正在读「${name}」的额度…`, true);
  const r = await invoke('action', { payload: { action: 'quota_refresh', app, name } })
    .catch((e) => ({ ok: false, msg: `读取失败：${e}` }));
  if (silent) return r;
  if (isQoderAccount(app)) {
    if (r.need_login) {
      const go = await askConfirm(`${r.msg || '官网会话需要登录'}\n打开「${name}」的专用官网窗口？`,
        { okText: '打开官网登录窗口', key: `login:${app}:${name}` });
      if (go) await qoderLogin(app,name);
    } else readDone(app,name,r);
    return r;
  }
  if (r.mismatch || r.already_bound) return rebindAndRetry(app, name, r, 'quota_refresh');
  if (r.wrong_account) {
    const go = await askConfirm(r.msg, { title: '这个号的官网会话登错了人', okText: '打开它的登录窗口' });
    if (go) await webLogin(app, name);
    return r;
  }
  readDone(app, name, r);
  // 只读客户端缓存的产品（小爱）：数只能由客户端自己联网来更新，刷新读到的还是旧快照。
  // 这时直接把「打开客户端并同步」摆到她面前，而不是让她自己去别处找按钮。
  if (r.can_sync_client) {
    const go = await askConfirm(
      `${r.sync_hint || '这份数有点旧了'}\n\n现在打开超级小爱客户端、等它联网同步一次吗？（已经开着就不会重复开）`,
      { title: '打开客户端同步额度', okText: '打开并同步' });
    if (go) return launchAndSync(app, name);
    return r;
  }
  if (r.need_login) {
    const go = await askConfirm(
      `${r.detail_error || '这个号还没登过官网'}\n\n现在打开「${name}」自己的官网登录窗口？`
      + '登一次，之后每次刷新直接读这个号的逐包额度和到期时间。',
      { title: '逐包额度和到期时间要登录一次', okText: '打开登录窗口', key: `login:${app}:${name}` });
    if (go) await webLogin(app, name);
  }
  return r;
}
/* 起一次客户端并等它把缓存刷出新值。只在"额度只能来自客户端自己联网同步"的产品上用
   （现在是小爱）。这一步最坏要等 90 秒，所以走 spawn_blocking 那条不持全局锁的路，
   界面在这期间仍然点得动；提示由这里连续回报，不让它看着像卡死。 */
async function launchAndSync(app, name) {
  toast(`正在打开「${name}」的客户端并等它联网同步…`, true, 8500);
  const r = await invoke('action', { payload: { action: 'launch_and_sync', app, name } })
    .catch((e) => ({ ok: false, msg: `同步失败：${e}` }));
  readDone(app, name, r);
  return r;
}
/* ---------------- 官网逐资源包额度 ----------------
   本机接口只给两个汇总数，每个资源包各自的到期日只有官网用量页有。
   登录走驾驶舱自己的 WebView2 窗口（会话按账号存在数据根 webprofile/<产品>/<这个号>/），
   取数由 Rust 侧带着那份会话直接调接口。 */
const qoderLogins = new Map();
const qoderLoginKey = (app,name,w) => JSON.stringify([app,name,w?.qoderDraft || '']);
const qoderAction = (action,fields) => invoke('action',{payload:{action,...fields}});
function cancelQoderLogin(app,name,w=null) {
  const key = qoderLoginKey(app,name,w);
  const request = qoderLogins.get(key)?.id || w?.qoderRequest;
  qoderLogins.delete(key);
  if (w) { w.qoderRequest = null; w.login = null; }
  if (request) return qoderAction('qoder_auth_cancel',{app,request}).catch(() => {});
}
async function qoderLogin(app,name,w=null,repair=false) {
  const key = qoderLoginKey(app,name,w);
  if (qoderLogins.has(key)) return;
  const previous = cancelQoderLogin(app,name,w);
  const op = {};
  qoderLogins.set(key,op);
  const active = () => qoderLogins.get(key)===op && (!w || S.wizard===w);
  try {
    await previous;
    if (!active()) return;
    const started = await qoderAction('qoder_auth_start',{app,name,draft:w?.qoderDraft || '',repair});
    if (!started.ok) throw Error(started.msg);
    op.id = started.request;
    if (active()) toast(started.msg,true);
    while (active()) {
      await new Promise(resolve=>setTimeout(resolve,2500));
      if (!active()) return;
      const result = await qoderAction('qoder_auth_poll',{app,request:op.id});
      if (!active()) return;
      if (!result.ok) throw Error(result.msg);
      if (result.pending) {
        if (result.msg && op.warning !== result.msg) { op.warning = result.msg; toast(result.msg, false); }
        continue;
      }
      if (w) {
        w.qoderRequest=op.id; w.login=result;
        if (!w.nameTouched) w.name=safeCardName(result.account) || w.name;
        renderWizard();
      } else {
        const done=await qoderAction('qoder_auth_finish',{app,name,request:op.id});
        if (!done.ok) throw Error(done.msg);
        if (active()) { toast(done.msg || '已更新逐包额度',true); await load(); }
      }
      return;
    }
  } catch(e) { if (active()) toast(String(e.message || e),false); }
  finally {
    if (qoderLogins.get(key)===op) qoderLogins.delete(key);
    if (op.id && (!w || w.qoderRequest!==op.id)) await qoderAction('qoder_auth_cancel',{app,request:op.id}).catch(()=>{});
  }
}
async function webLogin(app, name, uid) {
  if (isQoderAccount(app)) return qoderLogin(app, name || '', name ? null : S.wizard);
  const r = await invoke('action', { payload: { action: 'web_login', app, name: name || '', user_id: uid || '' } })
    .catch((e) => ({ ok: false, msg: String(e) }));
  toast((r && r.msg) || '打不开官网登录窗口', !!(r && r.ok));
  if (r && r.ok) afterWebLogin(app, name || '', uid || '');
}
/* 官网窗口里一登录成功就自动补一次取数。她的预期是"我登进去了，积分、用量、到期时间
   就该都在"，不该还要再点第二个按钮——早先 wzWebLogin 只设了个 webWaiting 标记，没人读它。
   轮询走 web_session：让后端到官网认一次人（认得出 userId 才算登进来）。
   以前只翻 cookie 罐"非空就算登录"，窗口刚开、她还在扫码时就已经中招，4 秒后自动取数、
   401、又弹一次登录框——那一版越点越乱（2026-12-04 实测）。
   现在两条硬规矩：
     1) 认人才算登录；
     2) 自动补数失败**绝不弹框**（silent），只继续等——她正在登，弹框只会把登录顶掉。 */
const webPolls = new Map();
async function afterWebLogin(app, name, uid) {
  const wizard = name ? null : S.wizard;
  if (!name && !wizard) return;
  const key = name ? JSON.stringify([app,name]) : wizard;
  const request = {};
  webPolls.set(key,request);
  const t0 = Date.now();
  let wait = 4000;
  let told = false;
  try {
    while (Date.now() - t0 < 6 * 60 * 1000) {
      await new Promise((r) => setTimeout(r, wait));
      const s = await invoke('action', { payload: { action: 'web_session', app, name: name || '', user_id: uid || '' } })
        .catch(() => null);
      if (webPolls.get(key)!==request || (wizard && S.wizard!==wizard)) return;
      if (s?.closed) {
        // 她把窗口关了（登录多半已经完成，cookie 在档案里）：最后补一次数再收工。
        // 这一步会临时建一扇隐藏窗去读档案里的会话，读完自己就关掉了。
        if (!name) return;
        const r = await refreshQuota(app, name, { silent: true });
        if (r && r.ok) { toast('逐包额度已补上', true); await load(); }
        return;
      }
      if (s?.wrong_account && !request.warned) {
        request.warned=true; toast(`这个窗口登的是另一个号，请切换到「${name}」。`,false);
      }
      if (!s || !s.signed_in) { wait = 4000; continue; }
      if (!told) { told = true; toast('官网登录上了，正在自动读逐包额度…', true); }
      // 那个"要登录一次"的确认框已经过期了，替她收掉——不然她得对着旧提示再点一次
      dismissAsk(`login:${app}:${name}`);
      if (name) {
        // silent：这一趟读不齐（官网刚登录、额度接口还在生效路上）不能弹登录框，
        // 弹了她就得从头再登一次——正是"登完还是让我登、刚才白登了"的来源。
        const r = await refreshQuota(app, name, { silent: true });
        if (webPolls.get(key)!==request) return;
        if (r && r.ok) { toast('逐包额度已补上', true); await load(); return; }
        // 登的是另一个号：这是串号，别静默吞掉——说一句就收尾，不替她改绑
        if (r && r.wrong_account) { toast(r.msg, false); return; }
        wait = 8000;   // 已经认人了还读不齐：放慢一点，别每 4 秒打一趟官网
        continue;
      }
      await wzLoadQuota(true);
      if (webPolls.get(key)!==request) return;
      return;
    }
    toast('官网窗口里一直没检测到登录会话：登好了再点一次卡片上的「刷新额度」。', false);
  } finally {
    if (webPolls.get(key)===request) webPolls.delete(key);
  }
}
async function copyText(t) {
  try { await navigator.clipboard.writeText(t); toast('已复制到剪贴板'); }
  catch (e) { toast(`复制失败：${e}`, false); }
}

/* ---------------- 贴图识别（多模态 AI，OpenAI 兼容接口） ----------------
   国产 Agent 的积分页/活动页既没接口也没法自动抓，只能截图 → 让模型读成结构化数据。
   提示词一律要求"照原样、看不清留空、不要编造"，回填后由用户自己核对再保存。 */
const AI_PROMPT_QUOTA = '这是某个 AI 产品的用量/积分截图。只输出一个 JSON 本体：不要 markdown 代码块围栏，不要任何解释文字。\n'
  + '{"credits":[{"label":"这笔积分的名称","category":"截图上这一组的大标题（如 套餐基础积分 / 平台奖励积分 / 购买积分，没有就写其他）",'
  + '"left":剩余额度数字,"total":总额度数字,"expires_on":"YYYY-MM-DD HH:MM，图上只到日就写日期，没有或看不清就空字符串"}],'
  + '"note":"截图里其它与额度有关的一句话说明，没有就空字符串"}\n'
  + '规则：数字照截图原样，不要换算、不要四舍五入、不要编造；日期照图上的时间原样抄，看不清就留空；只有一笔也要放进 credits 数组。';
const AI_PROMPT_PERK = '这是某个 AI 产品的限时福利/免费活动截图。只输出一个 JSON 本体：不要 markdown 代码块围栏，不要任何解释文字。\n'
  + '{"title":"一句话活动名","detail":"规则说明（倍率、赠送额度、重置时间等）",'
  + '"ends_on":"YYYY-MM-DD，长期或没写就空字符串","daily":true 或 false（是否每天重复）}\n'
  + '看不清的字段留空字符串，不要编造日期。';

function fileToDataUrl(f) {
  return new Promise((res, rej) => {
    const rd = new FileReader();
    rd.onload = () => res(rd.result);
    rd.onerror = () => rej(new Error('读不了这个文件'));
    rd.readAsDataURL(f);
  });
}

async function aiRecognize(kind, dataUrl) {
  if (AI_BUSY.on) { aiBusyRefuse(); return; }
  const sourceForm = S.perkForm;
  aiProgressShow(kind === 'perk' ? 'AI 读活动截图' : 'AI 读积分截图');
  let r;
  try {
    r = await invoke('action', {
      payload: { action: 'ai_ask', prompt: kind === 'perk' ? AI_PROMPT_PERK : AI_PROMPT_QUOTA, image: dataUrl },
    });
  } catch (e) {
    toast(`调用失败：${e}`, false);
    return;
  } finally {
    aiProgressHide();
  }
  if (!r.ok) { toast(r.msg, false); return; }
  const j = r.json;
  if (!j) { toast('模型没给出 JSON，原样贴在下面自己抄：\n' + r.text, false); return; }
  if (kind === 'perk') {
    if (S.perkForm !== sourceForm || perkFormKind(S.perkForm) === 'invite') return;
    S.perkForm = { item: null, prefill: {
      app: S.cur || '', title: j.title || '', detail: j.detail || '',
      ends_on: j.ends_on || '', daily: !!j.daily, url: '',
    } };
    // 表单在首页的浮窗里：人在别的页贴的图，先把页面切回首页，再打开浮窗
    S.view = 'home';
    render();
    perkFormOpen();
    toast('识别好了，核对一下再保存', true);
    return;
  }
  const list = Array.isArray(j.credits) ? j.credits : [];
  if (!S.detail && !S.wizard) { toast('账号设置或建号向导没打开，认出来的积分没地方放', false); return; }
  previewQuotaCredits(list, j.note || '');
}

/* 截图识别出来的逐笔积分：界面上没有手填框，认完弹一层预览，核对过才落盘
   （账号设置里 → 写进这张卡；建号向导里 → 带进向导，随卡片一起建）。 */
let pendingQuota = null;
function previewQuotaCredits(list, note) {
  const toWizard = !!S.wizard && !S.detail;
  qdetail = null; S.qdetail = null;
  // 模型偶尔把同一笔积分读出来两遍：先按「名称+剩+总+到期」去重再摆，
  // 内容完全一样才并——两笔真的同额同名同到期，留着也只是重复行。
  const seen = new Set();
  list = list.filter((c) => {
    const sig = [c.label, c.left, c.total, c.expires_on].join('|');
    if (seen.has(sig)) return false;
    seen.add(sig);
    return true;
  });
  pendingQuota = list.length ? { list, toWizard } : null;
  $('qmodal').hidden = false;
  $('qm-title').textContent = '截图识别结果 · 核对后保存';
  clear($('qm-tabs'));
  $('qm-sum').textContent = list.length
    ? `共 ${list.length} 笔 · 合计剩 ${nfmt(list.reduce((s, c) => s + (Number(c.left) || 0), 0))}`
      + ` / ${nfmt(list.reduce((s, c) => s + (Number(c.total) || 0), 0))}`
      + (note ? ` · ${note}` : '')
    : '没识别出逐笔积分，可能是截图里没有额度数字';
  const box = $('qm-list');
  clear(box);
  for (const c of list) {
    const t = Number(c.total) || 0;
    const l = Number(c.left) || 0;
    const p = t ? Math.max(0, Math.min(100, ((t - l) / t) * 100)) : 0;
    box.appendChild(el('div', { class: 'qitem' },
      el('div', { class: 'qitop' }, el('b', {}, c.label || '未命名'),
        c.category ? el('span', { class: 'qtag' }, c.category) : null),
      el('div', { class: 'qimid' },
        expiryLine(c),
        el('span', { class: 'qistat' }, `剩 ${nfmt(l)} / 共 ${nfmt(t)}`)),
      el('div', { class: 'cbar', title: `已用 ${nfmt(t - l)} / 共 ${nfmt(t)}` },
        el('b', { style: `width:${p}%` }))));
  }
  $('qm-save').hidden = !list.length;
  $('qm-save').textContent = pendingQuota && pendingQuota.toWizard ? '用这几笔' : '核对无误，保存';
  toast(list.length ? `识别出 ${list.length} 笔，核对后点保存` : '没识别出逐笔积分，可能是截图里没有额度数字', !!list.length);
}
async function savePendingQuota() {
  if (!pendingQuota) return;
  const { list, toWizard } = pendingQuota;
  if (toWizard && S.wizard) {
    S.wizard.credits = list.map((c) => ({
      label: c.label || '', left: c.left ?? null, total: c.total ?? null,
      expires_on: c.expires_on || '',
    }));
    pendingQuota = null;
    $('qm-save').hidden = true;
    $('qmodal').hidden = true;
    renderWizard();
    return;
  }
  if (!S.detail) return;
  const { app, name } = S.detail;
  await run('save_meta', {
    app, name,
    credits: list.map((c) => ({
      label: c.label || '', left: c.left ?? '', total: c.total ?? '',
      category: c.category || '', unit: c.unit || 'credits',
      expires_on: c.expires_on || '', note: c.note || '',
    })),
  });
  pendingQuota = null;
  $('qm-save').hidden = true;
  $('qmodal').hidden = true;
}

// 截图 → 直接 Ctrl+V 贴进当前打开的表单；留一个选文件的兜底口子。
// 别用原生 file input：它自带 ~250px 的"选择文件 未选择文件"，在 .setrow 的 auto 列里
// 会把左边的说明挤成一列一个字。
function pasteHint(kind) {
  const pick = el('input', { type: 'file', accept: 'image/*', class: 'filepick', hidden: true });
  pick.addEventListener('change', () => {
    const f = pick.files && pick.files[0];
    if (f) fileToDataUrl(f).then((u) => aiRecognize(kind, u)).catch((e) => toast(e.message, false));
    pick.value = '';
  });
  return el('div', { class: 'aihint' },
    el('span', { class: 'kv' }, '或'),
    btn('选图片…', 'sm', () => pick.click(), '从文件里挑一张截图；截图在剪贴板里时直接 Ctrl+V 更快'),
    pick);
}

function bindAiPaste() {
  document.addEventListener('paste', async (e) => {
    const items = e.clipboardData && e.clipboardData.items;
    if (!items) return;
    let file = null;
    for (const it of items) {
      if (it.type && it.type.startsWith('image/')) { file = it.getAsFile(); break; }
    }
    if (!file) return;   // 没有图片就交给原来的文本粘贴逻辑
    let kind = null;
    if (S.view === 'home' && S.perkForm) {
      if (perkFormKind(S.perkForm) === 'invite') return;
      kind = 'perk';
    }
    else if (!$('imodal').hidden && S.detail && S.detail.sec === 'quota') kind = 'quota';
    else if (!$('wizard').hidden && S.wizard && WZ_STEPS[S.wizard.step].id === 'quota') kind = 'quota';
    else if (S.view === 'keys') kind = 'api';   // API 页贴截图 = 登记这个站
    if (!kind) { toast('先在「账号设置 → 额度与用量」或建号向导的额度那一步贴截图', false); return; }
    e.preventDefault();
    try {
      const url = await fileToDataUrl(file);
      if (kind === 'api') {
        // 添加 key 弹窗开着＝往这个站点里加 key：截图直接进弹窗的快速识别，
        // 认出来的 key 全部落在这个站，不越级建新站
        if (!$('kmodal').hidden) { $('km-quick-box').hidden = false; kmQuickRecognize(url); return; }
        intakeRegister(url);
      } else {
        aiRecognize(kind, url);
      }
    } catch (err) {
      toast(`读剪贴板图片失败：${err.message}`, false);
    }
  });
}


/* 连通性测试：结果常驻在「测试」按钮下面那一行。
   光靠 toast 等于没提示——5 秒就没了，成功失败都看不见。 */
let aiTestState = null;
function aiTestResult() {
  const s = aiTestState;
  if (!s) return el('div');
  if (s.busy) return el('div', { class: 'hintline' }, `正在发请求（${s.target}）…`);
  return el('div', { class: `hintline${s.ok ? '' : ' bad'}` }, `${s.ok ? '通了' : '没通'} · ${s.at} · ${s.msg}`);
}

async function aiTest() {
  // 连通性测试发的是纯文本，验的就是「文本模型」那一档
  const model = S.data?.settings?.ai?.model || 'qwen-flash';
  const at = () => new Date().toLocaleTimeString('zh-CN', { hour12: false });
  aiTestState = { busy: true, ok: false, at: at(), target: model, msg: '' };
  renderSettings();
  let r = null;
  try {
    r = await invoke('action', {
      payload: { action: 'ai_ask', prompt: '只回复两个字：OK', image: '' },
    });
  } catch (e) {
    r = { ok: false, msg: `调用失败：${e}` };
  }
  const ans = String(r.text ?? '').trim();
  aiTestState = {
    busy: false,
    ok: !!r.ok,
    at: at(),
    msg: r.ok
      ? `模型答：「${ans.slice(0, 40) || '（空回复）'}」，地址 / Key / 模型三样都对得上（${model}）`
      : r.msg,
  };
  toast(r.ok ? `接口可用：${ans.slice(0, 24) || '（空回复）'}` : r.msg, r.ok);
  renderSettings();
}

/* 获取模型列表：base/key 优先取输入框里还没落盘的现值（change 触发前 S.data 里是旧值） */
let aiModelsBusy = false;
function aiModelsBtn() {
  const b = actBtn(aiModelsBusy ? '拉取中…' : '获取', async () => {
    if (aiModelsBusy) return;
    const base = aiSettingInput('base_url');
    const key = aiSettingInput('key');
    aiModelsBusy = true;
    S.aiModels = { state: 'loading', list: [], at: '' };
    renderSettings();
    const r = await invoke('action', { payload: { action: 'ai_list_models', base, key } });
    aiModelsBusy = false;
    if (!r.ok) {
      S.aiModels = { state: 'fail', list: [], at: '', msg: r.msg };
      toast(`拉不到模型：${r.msg}`, false);
    } else {
      S.aiModels = { state: 'ok', list: r.models || [], at: new Date().toLocaleTimeString() };
      toast(r.msg, true);
    }
    renderSettings();
  });
  b.disabled = aiModelsBusy;
  return b;
}
function aiSettingInput(key) {
  const map = { base_url: 'ai-base-url', key: 'ai-key' };
  const inp = document.getElementById(map[key]);
  if (inp && inp.value.trim()) return inp.value.trim();
  const ai = S.data?.settings?.ai || {};
  return key === 'key' ? (ai.key || '') : (ai.base_url || '');
}
function aiModelsList() {
  const m = S.aiModels;
  if (!m || m.state === 'idle') return el('div');
  if (m.state === 'loading') {
    return el('div', { class: 'hintline' }, '正在向上游要模型清单…');
  }
  if (m.state === 'fail') {
    return el('div', { class: 'hintline bad' }, `拉取失败：${m.msg}`);
  }
  const cur = S.data?.settings?.ai?.model || '';
  const wrap = el('div', { class: 'modelpick' },
    el('div', { class: 'flabel' }, `上游声明支持 ${m.list.length} 个模型（${m.at}）——点名字填进「模型名」`));
  const chips = el('div', { class: 'chips' });
  for (const id of m.list) {
    const c = el('button', { type: 'button', class: `chip${id === cur ? ' on' : ''}`, title: id }, id);
    c.addEventListener('click', () => setSetting('ai', 'model', id));
    chips.appendChild(c);
  }
  wrap.appendChild(chips);
  return wrap;
}

/* ---------------- 自定义右键菜单（替掉浏览器那套） ---------------- */
function ctxItem(label, key, fn) {
  const b = el('button', { type: 'button' }, label, key ? el('span', {}, key) : null);
  b.addEventListener('click', () => { hideCtx(); fn(); });
  return b;
}
function hideCtx() { $('ctx').hidden = true; clear($('ctx')); }
function showCtx(x, y, items) {
  const m = $('ctx');
  clear(m);
  for (const it of items) {
    if (it === '-') { m.appendChild(el('hr')); continue; }
    m.appendChild(it);
  }
  m.hidden = false;
  const r = m.getBoundingClientRect();
  m.style.left = `${Math.min(x, window.innerWidth - r.width - 8)}px`;
  m.style.top = `${Math.min(y, window.innerHeight - r.height - 8)}px`;
}
function bindCtx() {
  document.addEventListener('contextmenu', (e) => {
    e.preventDefault();
    hideCtx();
    const input = e.target.closest('input, textarea');
    const sel = String(window.getSelection() || '').trim();
    const items = [];
    if (input) {
      items.push(
        ctxItem('剪切', 'Ctrl+X', async () => {
          const v = input.value;
          const a = input.selectionStart, b = input.selectionEnd;
          if (b > a) { copyText(v.slice(a, b)); input.value = v.slice(0, a) + v.slice(b); input.dispatchEvent(new Event('change')); }
        }),
        ctxItem('复制', 'Ctrl+C', () => {
          const v = input.value;
          const a = input.selectionStart, b = input.selectionEnd;
          copyText(b > a ? v.slice(a, b) : v);
        }),
        ctxItem('粘贴', 'Ctrl+V', async () => {
          try {
            const t = await navigator.clipboard.readText();
            const a = input.selectionStart ?? input.value.length;
            input.value = input.value.slice(0, a) + t + input.value.slice(input.selectionEnd ?? a);
            input.dispatchEvent(new Event('change'));
          } catch { toast('系统剪贴板读取未授权，请用 Ctrl+V', false); }
        }),
        ctxItem('全选', 'Ctrl+A', () => input.select()));
    } else {
      if (sel) items.push(ctxItem('复制选中', 'Ctrl+C', () => copyText(sel)));
      const navBtn = e.target.closest('#applist button[data-app]');
      if (navBtn) {
        const id = navBtn.dataset.app;
        const a = (S.data?.apps || []).find((x) => x.id === id);
        items.push(
          ctxItem('打开这个程序', '', () => run('launch_app', { app: id })),
          ctxItem('置顶', '', () => run('app_move', { app: id, op: 'top' })),
          ctxItem('上移一位', '', () => run('app_move', { app: id, op: 'up' })),
          ctxItem('下移一位', '', () => run('app_move', { app: id, op: 'down' })),
          ctxItem('隐藏程序', '', async () => {
            if (a && await askConfirm(`把「${a.name}」从列表隐藏？\n不会卸载程序，也不动它的账号目录；可在 设置 → 高级 里恢复。`,
              { okText: '隐藏' })) {
              run('hide_app', { app: id });
            }
          }),
          ...(a && a.custom ? [ctxItem('从列表移除', '', async () => {
            if (await askConfirm(`移除手动添加的「${a.name}」？\n只是不再显示在列表里，程序本身和它的账号目录都不动。`,
              { danger: true, okText: '移除' })) {
              const r = await invoke('remove_app', { app: id });
              toast(r.msg, r.ok);
              load();
            }
          })] : []),
          ...(a && a.removed ? [ctxItem('清理记录', '', async () => {
            if (await askConfirm(`移除「${a.name}」的列表记录？\n账号目录原样保留。`,
              { danger: true, okText: '清理' })) {
              run('forget_app', { app: id });
            }
          })] : []),
          '-');      }
      items.push(
        ctxItem('刷新', 'Ctrl+R', load),
        ctxItem('设置', '', () => { S.view = 'settings'; render(); }),
        '-',
        ctxItem('扫描 Agent', '', scanAgents));
    }
    showCtx(e.clientX, e.clientY, items);
  });
  document.addEventListener('click', (e) => { if (!e.target.closest('#ctx')) hideCtx(); });
  window.addEventListener('blur', hideCtx);
  document.addEventListener('keydown', (e) => {
    if (e.key !== 'Escape' || $('ctx').hidden) return;
    e.stopPropagation();   // 右键菜单开着时，Esc 只收菜单
    hideCtx();
  });
}

/* ---------------- 侧栏宽度：拖动 / 双击复位 / 方向键微调 ---------------- */
function bindNavResize() {
  const h = $('nav-resize');
  const zoom = () => (Number(S.data?.settings?.appearance?.font_scale) || 100) / 100;
  const store = () => navWidth(S.data?.settings?.appearance?.nav_w);
  const apply = (px) => document.documentElement.style.setProperty('--nav-w-user', `${px}px`);
  const commit = (px) => {
    apply(px);
    if (px !== store()) setSetting('appearance', 'nav_w', px);
    else toast(`导航栏宽度 ${px}px`);
  };

  let from = 0, base = 0;
  h.addEventListener('pointerdown', (e) => {
    e.preventDefault();
    navDrag.active = true;
    from = e.clientX;
    base = store();
    h.classList.add('dragging');
    h.setPointerCapture(e.pointerId);
  });
  h.addEventListener('pointermove', (e) => {
    if (!navDrag.active) return;
    apply(navWidth(base + (e.clientX - from) / zoom()));
  });
  h.addEventListener('pointerup', (e) => {
    if (!navDrag.active) return;
    navDrag.active = false;
    h.classList.remove('dragging');
    commit(navWidth(base + (e.clientX - from) / zoom()));
  });
  h.addEventListener('dblclick', () => commit(NAV_DEFAULT));
  h.addEventListener('keydown', (e) => {
    const step = e.key === 'ArrowRight' ? 16 : e.key === 'ArrowLeft' ? -16 : 0;
    if (!step) return;
    e.preventDefault();
    commit(navWidth(store() + step));
  });
}


/* ---------------- 交互 ---------------- */
async function swapSet(app, name) {
  const i = S.data.instances.find((x) => x.app === app && x.name === name);
  // 切到空目录会让目标程序变成未登录/空白（WorkBuddy 直接黑屏），先确认再动
  if (i && i.identity && i.identity.state === 'none') {
    if (!await askConfirm(`「${name}」的账号目录还是空的。\n\n换号后 ${i.app_name} 打开会是未登录或空白界面（有些程序会显示黑屏）。\n你的原档案会被备份，随时点「还原默认」恢复。\n\n确认换到这个账号？`,
      { title: '目标账号是空的', okText: '仍然换号' })) return false;
  }
  let r = await run('swap_set', { app, name });
  if (r.noop) return true;
  // 要不要"结束进程再换号"是后端的事实：它知道自己被哪些进程挡住、结束它们能不能解开。
  // 以前前端拿中文文案做正则匹配，文案一换词按钮就再也不出现，提示却还写着"点强制换号"。
  if (!r.ok && r.need_force && await askConfirm(`${r.msg}\n\n确认由驾驶舱结束这些进程并换号？`,
    { danger: true, okText: '结束进程并换号' })) {
    r = await run('swap_set', { app, name, force: true });
  }
  return !!r.ok;
}
// 不能多开的产品：把"换到这个账号"和"打开它"合成一个动作
async function swapSetAndLaunch(app, name) {
  const a = S.data.apps.find((x) => x.id === app);
  if (a && a.shared_profile) return openClient(app, name);
  if (!await swapSet(app, name)) return false;
  const r = await run('launch_app', { app, name });
  if (!r || !r.ok) { toast((r && r.msg) || '打开失败', false); return false; }
  return true;
}
// 共用一份档案的产品（Qoder 系 / WorkBuddy / ZCode / TRAE 这类单窗口产品）：
// 切换账号＝在客户端里退出登录再登录。驾驶舱只把程序打开——不 swap_set、不结束任何进程，
// 因为她只是换个号，没有任何理由因此被要求关掉正在用的程序。
async function openClient(app, name) {
  if (app === 'zcode') return !!(await zcodeAction('launch_app', name))?.ok;
  const i = S.data.instances.find((x) => x.app === app && x.name === name);
  const a = S.data.apps.find((x) => x.id === app);
  const r = await invoke('action', { payload: { action: 'launch_app', app, name } })
    .catch((e) => ({ ok: false, msg: String(e) }));
  if (!r || !r.ok) { toast((r && r.msg) || '打开失败', false); return false; }
  toast(i && i.logged_in
    ? `已打开 ${a ? a.name : ''}`
    : `已打开 ${a ? a.name : ''}：在里面退出登录、再登「${name}」就行。\n`
      + '不需要关掉程序，驾驶舱也没有动任何文件；登进来之后这张卡会自己认出来。', true);
  load();
  return true;
}
// 一键换号：把目标号存过的登录态写回档案位置，再自动重开客户端。
// 这里"重启"是真的需要——客户端只在启动时读那份文件；和以前那种"文件根本没改却要求关程序"不是一回事。
async function authSwitch(app, name) {
  if (app === 'zcode') return !!(await zcodeAction('zcode_switch', name))?.ok;
  const a = S.data.apps.find((x) => x.id === app) || {};
  const cur = (S.data.instances || []).find((x) => x.app === app && x.logged_in);
  if (!await askConfirm(
    `切到「${name}」？\n\n把「${name}」存过的登录态写回 ${a.name || '该程序'} 的档案位置，然后自动重开它。\n`
    + (cur
      ? `当前登着的「${cur.name}」会在写之前先收好，随时切得回来。\n`
      : '还没读出当前登的是谁时后端不会动手（否则切过去就回不来了）。\n')
    + `会重启一次 ${a.name || '客户端'}：窗口里没保存的东西会丢。`,
    { title: '一键换号', okText: '切换' })) return false;
  const r = await run('auth_switch', { app, name });
  return !!r.ok;
}
// 从换号前的自动备份里找回某个号自己的登录态。
// 共用一份档案的产品上，一次误收包会把 A 的登录态顶成 B 的，A 那张卡从此"存的是别人"，
// 点切换写回去还是 B（表现成"切不动"）。备份里 A 的真身还在，解一下就能认出来。
async function recoverAuthPack(app, name) {
  const a = S.data.apps.find((x) => x.id === app) || {};
  if (!await askConfirm(
    `从换号备份里找回「${name}」自己的登录态？\n\n`
    + '驾驶舱每次换号前都会把当时那份登录文件留一份备份；这里逐份解开看是哪个号的，'
    + `只把属于「${name}」的那份收回来。\n不动当前客户端里的登录文件，也不用关程序。`,
    { title: '找回登录态', okText: '找回' })) return false;
  const r = await run('auth_recover', { app, name });
  if (r.ok) load();
  return !!r.ok;
}
// 把早期 adopt 搬进数据根的档案搬回程序自己的位置（同盘改名，不复制）
async function rehomeAccount(app, name) {
  const i = S.data.instances.find((x) => x.app === app && x.name === name);
  if (!i || !i.rehome_to) return;
  if (!await askConfirm(
    `把「${name}」的档案搬回 ${i.rehome_to}？\n\n同盘改名，不复制内容。`
    + '搬完之后这个账号的数据就不再离开程序的默认位置，驾驶舱只保留账号名和额度记录。\n'
    + '需要先关闭该程序窗口。',
    { title: '把数据搬回原位', okText: '归位' })) return;
  let r = await run('rehome', { app, name });
  if (!r.ok && /还在跑|后台进程|个窗口/.test(r.msg)
    && await askConfirm(`${r.msg}`, { danger: true, okText: '结束进程并归位' })) {
    r = await run('rehome', { app, name, force: true });
  }
  return r.ok;
}
async function cleanCache(app, name) {
  if (await askConfirm(`清理「${name}」的缓存/日志/扩展缓存？登录态与设置保留。需先关闭该实例。`,
    { okText: '清理' })) {
    run('clean_cache', { app, name });
  }
}
async function del(app, name) {
  if (app === 'zcode') {
    if (!await askConfirm(`移除「${name}」的卡片？登录备份、本机对话和项目保留。`, { title: '移除 ZCode 账号', okText: '移除' })) return false;
    return !!(await zcodeAction('zcode_remove', name))?.ok;
  }
  if (app === 'codex-desktop') {
    // codex-desktop 的详情面板走专用 UI（chatgptSettingsPanel），这里是兜底入口：
    // 只做「移除账号」（退出登录），保留实例，可原地登新账号。
    if (!await askConfirm('移除这个账号的登录凭据（退出登录）？实例目录与账号登记保留，可直接在这个客户端登录新账号。', { title: '移除 ChatGPT 账号', okText: '退出登录' })) return false;
    const result = await run('chatgpt_unlogin_apply', { app, name });
    return !!result?.ok;
  }
  const i = S.data.instances.find((x) => x.app === app && x.name === name);
  // 接管进来的账号里那份数据可能是从默认档案搬过来的**唯一一份**，删掉就真没了 —— 必须说清
  const orphan = i && i.rehome_to
    ? `\n\n注意：这个账号的数据是当初从 ${i.seeded_from || '你本机的原有档案'} 搬进驾驶舱数据根的，别处没有第二份。\n想让它回到原来的位置不必删，用「账号设置 → 目录与数据 → 归位」。`
    : (i && i.origin === 'adopt' && !i.in_place
      ? '\n\n注意：这个账号的数据是接管进来的唯一一份，别处没有第二份。' : '');
  if (!await askConfirm(`删除账号「${name}」及其数据目录（含登录状态）？${orphan}\n\n删除前会自动打一个 zip 备份（可在「备份」里恢复）。`,
    { danger: true, okText: '删除账号' })) return false;
  const r = await run('delete', { app, name, backup: true });
  if (!r.ok && /备份/.test(r.msg)
    && await askConfirm(`${r.msg}`, { danger: true, okText: '不备份直接删' })) {
    const r2 = await run('delete', { app, name, backup: false });
    return r2.ok;
  }
  return r.ok;
}
async function killAll(pids, app) {
  if (await askConfirm(`将结束 ${app} 的全部 ${pids.length}+ 个进程——包括你正在使用的窗口！\n只关单个账号请回到卡片用「■ 结束」。\n确认继续？`,
    { danger: true, okText: '全部结束' })) {
    run('kill_pids', { pids });
  }
}
function proxyToggle() {
  if (S.data.proxy.running) {
    forgetProxyApp();   // 停了以后「上次是谁开的」不再有意义
    run('proxy_stop');
  } else run('proxy_start', {
    // 「高级」里那两个输入框可能从没被填过（折叠着也在 DOM 里，但值是空的），
    // 空串发过去等于把 upstream 清掉，所以兜回默认值
    upstream: ($('p-up') && $('p-up').value.trim()) || 'https://api.openai.com',
    strategy: ($('p-st') && $('p-st').value) || 'round-robin',
  });
}

// 反代端口的开关按钮。8788 是本机共用的一个监听口，所以不管摆在哪个面板上，
/// 动作都只有 proxy_start / proxy_stop 一个。以前「开启」摆在显眼处，
/// 「停止」只长在高级折叠里（而且那个总览面板还是死代码），她两处截图都找不到怎么停。
function pxRunBtn(d, onlyStop) {
  const p = (d || S.data || {}).proxy || {};
  if (p.running) {
    return btn('停止反代', 'danger sm', proxyToggle,
      '停掉本机 8788 这个共用的监听口——停了所有 Agent 的接入地址都连不上。\n只想断开这一家：去「上游组」里把它的成员移出去，别停端口');
  }
  // 各家面板上已经有「开启反代」一键按钮（探测→启动反代），不再并排摆第二个启动钮
  if (onlyStop) return null;
  return btn('启动反代', 'primary sm', proxyToggle, '启动本机反代端口，客户端才连得上 8788');
}

/* 侧栏菜单 / 弹层 / 编辑器共用的图标：内联 SVG（照 ACT_ICONS 的规矩，不赌字体字形）。
   这套是一族线性稿：除 gear / dots 外全部画在 16 网格上，stroke 1.5、圆头圆角、
   内容收在 2~14 的键线框里，同一个 .ico 容器（15px）下粗细和视觉重量一致。
   gear 是 24 网格的 Lucide 齿轮，stroke 2.25 折算下来正好也是 1.5px。
   settings 是弹层「设置」行用的 id，跟侧栏的 gear 同形；menuEdit 是「编辑侧导菜单」
   专用的列表+铅笔，不能跟 appearance（外观/主题）混用——以前就是混用才被她点名。 */
const MENU_ICONS = {
  sessions: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M13.5 4.7v5.5c0 .9-.7 1.7-1.6 1.7H6.2L3 14.3V4.7C3 3.8 3.8 3 4.7 3h7.1c.9 0 1.7.8 1.7 1.7Z"/><circle cx="5.7" cy="7.5" r=".55" fill="currentColor" stroke="none"/><circle cx="8" cy="7.5" r=".55" fill="currentColor" stroke="none"/><circle cx="10.3" cy="7.5" r=".55" fill="currentColor" stroke="none"/></svg>',
  task_card: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"><rect x="1.5" y="2" width="13" height="12" rx="2"/><path d="m4 6 1 1 2-2M9 6h3M4 10h8"/></svg>',
  companion: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"><circle cx="8" cy="8" r="5.5"/><circle cx="6.1" cy="6.9" r=".55" fill="currentColor" stroke="none"/><circle cx="9.9" cy="6.9" r=".55" fill="currentColor" stroke="none"/><path d="M5.8 9.6c1.3 1.2 3.1 1.2 4.4 0"/></svg>',
  usage: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.7 2.7v10.6h10.6"/><path d="M5.7 10.5V7.3M8.7 10.5V4.3M11.7 10.5V6.3"/></svg>',
  home: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.7 7.5 8 3.3l5.3 4.2"/><path d="M4.4 6.7v6.2h7.2V6.7"/><path d="M6.7 12.9V9.6h2.6v3.3"/></svg>',
  more: '<svg viewBox="0 0 16 16" fill="currentColor" stroke="none"><circle cx="3.6" cy="8" r="1.4"/><circle cx="8" cy="8" r="1.4"/><circle cx="12.4" cy="8" r="1.4"/></svg>',
  gear: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round"><path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"/><circle cx="12" cy="12" r="3"/></svg>',
  settings: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round"><path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"/><circle cx="12" cy="12" r="3"/></svg>',
  collab: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="6" cy="4.7" r="2.7"/><path d="M12.1 14.3v-1.3a2.7 2.7 0 0 0-2.7-2.7H4.1a2.7 2.7 0 0 0-2.7 2.7v1.3"/><path d="M11.5 2.4a2.7 2.7 0 0 1 0 5.2"/><path d="M15.1 14.3v-1.3a2.7 2.7 0 0 0-2-2.6"/></svg>',
  keys: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="5" cy="10.9" r="2.6"/><path d="M6.9 9 12.9 3.1"/><path d="M10.2 5.8l1.9 1.9M12 4l1.9 1.9"/></svg>',
  proxy: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.6 8h5.4"/><circle cx="9.7" cy="8" r="1.7"/><path d="M11.4 8h2.5"/><path d="M12.4 6.2 14.2 8l-1.8 1.8"/></svg>',
  checkin: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="2.7" y="3.5" width="10.6" height="9.2" rx="1.7"/><path d="M5.4 2.1v2.4M10.6 2.1v2.4M2.7 6.6h10.6"/><path d="M5.6 9.7l1.8 1.8 3.2-3.2"/></svg>',
  remote: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="4.7" y="1.9" width="6.6" height="12.2" rx="1.6"/><path d="M7.3 11.9h1.4"/></svg>',
  // 叠层额度包，与侧栏其余图标共用线宽与前景色。
  plans: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m8 1.75 6.25 3.5L8 8.75l-6.25-3.5L8 1.75Z" fill="currentColor" fill-opacity=".12"/><path d="M1.75 8.4 8 11.9l6.25-3.5M1.75 11.55 8 15.05l6.25-3.5"/></svg>',
  // 拼图块：插件/技能/MCP 都是「装到宿主里的一小块」
  ext: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M6.4 2.6v2.2H4.2a1.2 1.2 0 0 0-1.2 1.2v2.2h2.2v3.2a1.2 1.2 0 0 0 1.2 1.2h1.1"/><path d="M9.6 2.6v2.2h2.2a1.2 1.2 0 0 1 1.2 1.2v2.2h-2.2v3.2a1.2 1.2 0 0 1-1.2 1.2h-1.1"/></svg>',
  appearance: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5"><circle cx="8" cy="8" r="5.8"/><path d="M8 2.2a5.8 5.8 0 0 1 0 11.6Z" fill="currentColor" stroke="none"/></svg>',
  menuEdit: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.6 4h5.4M2.6 7.2h5.4M2.6 10.4h3.4"/><path d="M12 6.7l1.6 1.6-5.2 5.2h-1.6v-1.6l5.2-5.2Z"/></svg>',
  logs: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="2.3" y="3.1" width="11.4" height="9.8" rx="1.6"/><path d="M4.9 6.5l2 1.9-2 1.9"/><path d="M8.7 10.3h2.9"/></svg>',
  help: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="5.7"/><path d="M6.1 6a2 2 0 0 1 3.9.7c0 1.3-2 2-2 2"/><circle cx="8" cy="11.4" r=".55" fill="currentColor" stroke="none"/></svg>',
  lock: '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="3.9" y="7.2" width="8.2" height="6" rx="1.5"/><path d="M5.5 7.2V5.6a2.5 2.5 0 0 1 5 0v1.6"/><circle cx="8" cy="10.2" r=".55" fill="currentColor" stroke="none"/></svg>',
  dots: '<svg viewBox="0 0 8 14" width="8" height="14" fill="currentColor" stroke="none"><circle cx="2" cy="2" r="1.2"/><circle cx="6" cy="2" r="1.2"/><circle cx="2" cy="7" r="1.2"/><circle cx="6" cy="7" r="1.2"/><circle cx="2" cy="12" r="1.2"/><circle cx="6" cy="12" r="1.2"/></svg>',
};
function menuIcon(id) {
  const s = el('span', { class: 'ico', 'aria-hidden': 'true' });
  s.innerHTML = MENU_ICONS[id] || '';
  return s;
}
/* 侧栏底部三个入口：首页 + 「更多」（收多余的管理项，弹层只往右伸出）+ 「设置」
   （设置页分组入口）。哪些项出现在侧栏上、哪些收进「更多」、按什么顺序，
   在 设置 → 外观 的「侧导菜单」里按住行尾六个点拖（Qoder 的「编辑侧导菜单」那套）。 */
const SIDE_MENU_ITEMS = {
  sessions: ['会话看板', () => cockpitSessions.open()],
  task_card: ['任务卡片', () => { setSection = 'task_card'; S.view = 'settings'; }],
  companion: ['桌面助手', () => { setSection = 'companion'; S.view = 'settings'; }],
  usage: ['用量统计', () => { S.view = 'usage'; }],
  collab: ['协作', () => { S.view = 'collab'; ensureCollab(false); }],
  keys: ['密钥管理', () => { S.view = 'keys'; }],
  // 订阅套餐和密钥管理并列：套餐是账号级的额度，不是一把 key
  plans: ['订阅套餐', () => { S.view = 'plans'; }],
  proxy: ['模型反代', () => { S.view = 'proxy'; }],
  checkin: ['每日签到', () => { S.view = 'checkin'; }],
  // 远程控制是独立一整页（跟密钥管理 / 模型反代并列），不再挂在设置里当一节
  remote: ['远程控制', () => { S.view = 'remote'; }],
  // 扩展管理：只放公共扩展（插件/连接器/MCP/技能）；各 Agent 自己的在账号库页
  ext: ['扩展管理', () => { S.view = 'ext'; }],
};
const GEAR_MENU_ITEMS = {
  settings: ['设置', () => { setSection = 'general'; S.view = 'settings'; }],
  appearance: ['外观', () => { setSection = 'appearance'; S.view = 'settings'; }],
  logs: ['运行日志', () => { setSection = 'logs'; S.view = 'settings'; }],
  help: ['帮助', () => { setSection = 'help'; S.view = 'settings'; }],
};
/* 当前生效的清单：settings.appearance[key]（缺键=老配置，全放；数组里的未知 id 过滤掉） */
function menuIds(key, pool) {
  const arr = S.data?.settings?.appearance?.[key];
  if (!Array.isArray(arr)) return Object.keys(pool);
  return arr.filter((id) => pool[id]);
}
/* 侧栏上的项（side_visible，按序插在「首页」和「更多」之间）与收进「更多」的项
   （side_menu）的划分；两边都没有的候选项收进「更多」，保证并集完整、互不重复。 */
function sideMenuSplit(includeHidden = false) {
  const ok = (id) => !!SIDE_MENU_ITEMS[id];
  const a = S.data?.settings?.appearance || {};
  const vis = (Array.isArray(a.side_visible) ? a.side_visible : []).filter(ok);
  const more = (Array.isArray(a.side_menu) ? a.side_menu : Object.keys(SIDE_MENU_ITEMS))
    .filter(ok).filter((id) => !vis.includes(id));
  for (const id of Object.keys(SIDE_MENU_ITEMS)) {
    if (!vis.includes(id) && !more.includes(id)) more.push(id);
  }
  const hidden = Array.isArray(a.side_hidden) ? a.side_hidden : [];
  return includeHidden ? { vis, more } : { vis: vis.filter(id => !hidden.includes(id)), more: more.filter(id => !hidden.includes(id)) };
}
let sidePop = null;
let seDrag = null;   // 编辑器正在拖拽时别重建面板/侧栏（4 秒轮询会掐断拖拽）

function closeSideMenu() {
  if (!sidePop) return;
  sidePop.remove();
  sidePop = null;
  for (const id of ['btn-more-menu', 'btn-gear-menu']) {
    $(id)?.setAttribute('aria-expanded', 'false');
  }
}

function openSidePopup(anchor, items) {
  closeSideMenu();
  sidePop = el('div', { class: 'sidepop' });
  for (const it of items) {
    if (it && it.sep) { sidePop.appendChild(el('div', { class: 'sep' })); continue; }
    const [id, label, act] = it;
    const b = el('button', { type: 'button' }, menuIcon(id), label);
    b.addEventListener('click', (ev) => {
      ev.stopPropagation();
      closeSideMenu();
      act();
      render();
    });
    sidePop.appendChild(b);
  }
  document.body.appendChild(sidePop);
  anchor.setAttribute('aria-expanded', 'true');
  positionSidePopup();
}

function positionSidePopup() {
  if (!sidePop) return;
  const anchor = document.querySelector('#viewlist [aria-expanded="true"]');
  const r = anchor.getBoundingClientRect();
  const zoom = Number(document.body.style.zoom) || 1;
  // 弹层沿用原入口的位置。只有高亮和点击区铺满侧栏。
  const menuOffset = document.documentElement.classList.contains('rail') ? 54 : 178;
  const preferredLeft = r.left / zoom + Math.min(r.width / zoom, menuOffset) + 6;
  const left = Math.max(8, Math.min(preferredLeft, window.innerWidth / zoom - sidePop.offsetWidth - 8));
  const top = Math.max(8, Math.min(r.top / zoom - 4, window.innerHeight / zoom - sidePop.offsetHeight - 8));
  sidePop.style.left = left + 'px';
  sidePop.style.top = top + 'px';
}

/* 侧栏下半截：首页 + (side_visible 各行) + 更多 + 设置，4 秒一轮跟着 settings 重画。
   弹层开着或编辑器拖拽中时跳过重建——锚点被换掉的话弹层/拖拽就悬空了。 */
function renderViewlist() {
  const ul = $('viewlist');
  if (!ul || sidePop || seDrag) return;
  clear(ul);
  const { vis } = sideMenuSplit();
  const viewRow = (view, iconId, label) => {
    const b = el('button', { data: { view }, aria: { current: String(S.view === view) } },
      menuIcon(iconId), label);
    b.addEventListener('click', () => {
      if (view === 'task_card' || view === 'companion') SIDE_MENU_ITEMS[view][1]();
      else S.view = view;
      render();
      if (view === 'collab') ensureCollab(false);
      if (view === 'sessions') cockpitSessions.open();
    });
    return el('li', {}, b);
  };
  const popRow = (btnId, iconId, label, getItems) => {
    const b = el('button', { type: 'button', id: btnId, 'aria-haspopup': 'true',
      'aria-expanded': 'false', title: `${label}菜单（在 设置 → 外观 里自定义）` },
      menuIcon(iconId), label);
    b.addEventListener('click', (e) => {
      e.stopPropagation();
      if (sidePop) { closeSideMenu(); return; }
      openSidePopup(b, getItems());
    });
    return el('li', {}, b);
  };
  ul.appendChild(viewRow('home', 'home', '首页'));
  for (const id of vis) ul.appendChild(viewRow(id, id, SIDE_MENU_ITEMS[id][0]));
  ul.appendChild(popRow('btn-more-menu', 'more', '更多', () => {
    const items = sideMenuSplit().more.map((id) => [id, SIDE_MENU_ITEMS[id][0], SIDE_MENU_ITEMS[id][1]]);
    items.push({ sep: true });
    // 这一项是"去改侧导菜单"，不是"去看设置首页"：外观页最上面是品牌图标/主题/字号，
    // 侧导菜单在下面好几屏。所以切到外观之后要定位到那一块，并闪一下——
    // 只把页面翻到最上面，人还得自己往下找（她 11-05 点名的那批"只跳页不跳位置"）。
    items.push(['menuEdit', '编辑侧导菜单', () => {
      setSection = 'appearance';
      S.view = 'settings';
      // render() 由弹层那边统一调（openSidePopup：act() 之后 render()），
      // 所以这里给选择器而不是元素——那一刻目标还没画出来。
      jumpToPanel('#set-navmenu');
    }]);
    return items;
  }));
  ul.appendChild(popRow('btn-gear-menu', 'gear', '设置', () => {
    return menuIds('gear_menu', GEAR_MENU_ITEMS).map((id) => [id, GEAR_MENU_ITEMS[id][0], GEAR_MENU_ITEMS[id][1]]);
  }));
}

function bindSideMenuClosers() {
  window.addEventListener('resize', positionSidePopup);
  document.addEventListener('click', closeSideMenu);
  document.addEventListener('keydown', (e) => {
    if (e.key !== 'Escape' || !sidePop) return;
    e.stopPropagation();   // 侧栏弹出菜单开着时，Esc 只收菜单
    closeSideMenu();
  });
}

/* 「模型反代 → 高级」里那两个数字框：随分组从设置页一起搬过来，
   走的还是同一条 setSetting，改完立刻落 config.json。 */
function bindProxyNums() {
  const wire = (id, key, min, max) => {
    const n = $(id);
    if (!n) return;
    n.addEventListener('change', () => {
      const v = parseInt(n.value, 10);
      if (!Number.isFinite(v) || v < min || v > max) {
        toast(`只能填 ${min}~${max} 之间的整数`, false);
        render();
        return;
      }
      setSetting('proxy', key, v);
    });
  };
  wire('p-port', 'port', 1024, 65535);
  wire('p-logkeep', 'log_keep', 20, 1000);
}

function bind() {
  $('btn-settings').addEventListener('click', () => {
    S.view = S.view === 'settings' ? 'agents' : 'settings';
    render();
  });
  /* 左上角 logo = 回首页。整块还是拖拽区，但拖走要位移、单击照样跳。
     「首页」这一条在管理菜单里仍然保留——logo 是捷径，不是唯一入口。 */
  $('btn-home').addEventListener('click', () => { S.view = 'home'; render(); });
  $('btn-home-usage').addEventListener('click', () => { S.view = 'usage'; render(); });

  bindProxyNums();
  $('btn-remote-refresh')?.addEventListener('click', () => loadRemoteView(true));
  $('btn-ext-rescan')?.addEventListener('click', () => {
    EXT.q = '';
    const bar = $('ext-bar');
    if (bar) { bar.dataset.built = ''; clear(bar); }
    extPanelSig = '';                 // Agent 页那块也强制重画
    void ensureExtItems(true);
  });
  $('c-alerts').addEventListener('click', showAlerts);
  bindCtx();
  $('btn-new').addEventListener('click', openWizard);
  cockpitSessions.bind();
  $('btn-scan').addEventListener('click', scanAgents);
  $('btn-hide').addEventListener('click', async () => {
    const a = S.data.apps.find((x) => x.id === S.cur);
    if (!a) return;
    if (await askConfirm(`把「${a.name}」从列表隐藏？\n不会卸载程序，也不动它的账号目录；可在 设置 → 高级 → 已隐藏的程序 里恢复。`,
      { okText: '隐藏' })) {
      run('hide_app', { app: a.id });
      S.cur = null;
    }
  });
  $('btn-forget').addEventListener('click', async () => {
    const a = S.data.apps.find((x) => x.id === S.cur);
    if (!a) return;
    if (await askConfirm(`移除「${a.name}」的列表记录？账号目录原样保留。`, { danger: true, okText: '清理' })) {
      run('forget_app', { app: a.id });
      S.cur = null;
    }
  });
  $('btn-add-app').addEventListener('click', openAddApp);
  $('im-cancel').addEventListener('click', closeDetail);
  $('im-x').addEventListener('click', closeDetail);
  $('im-save').addEventListener('click', saveDetail);
  $('imodal').addEventListener('click', (e) => { if (e.target.id === 'imodal') closeDetail(); });
  $('am-pick').addEventListener('click', pickExePath);
  $('am-cancel').addEventListener('click', () => { $('amodal').hidden = true; });
  $('amodal').addEventListener('click', (e) => { if (e.target.id === 'amodal') $('amodal').hidden = true; });
  $('am-add').addEventListener('click', doAddApp);
  ['am-exe', 'am-name'].forEach((id) => $(id).addEventListener('keydown',
    (e) => { if (e.key === 'Enter') doAddApp(); }));
  $('am-scan').addEventListener('click', () => { $('amodal').hidden = true; scanAgents(); });
  $('ask-ok').addEventListener('click', askSubmit);
  $('ask-cancel').addEventListener('click', () => askDone(null));
  $('ask').addEventListener('click', (e) => { if (e.target.id === 'ask') askDone(null); });
  $('btn-reload').addEventListener('click', load);
  $('btn-proxy-refresh').addEventListener('click', () => {
    S.proxyPage.bridge = null;
    load();
  });
  document.querySelectorAll('#proxy-nav [data-sec]').forEach((b) => {
    b.addEventListener('click', () => {
      const map = {
        guide: 'proxy-guide', routes: 'proxy-routes', models: 'proxy-models', suppliers: 'proxy-suppliers',
        bridge: 'proxy-bridge', logs: 'proxy-logs', advanced: 'proxy-advanced',
      };
      const sec = b.dataset.sec;
      // 左栏点小节：这一块要是被收起了，先展开再滚过去——否则滚过去是个空标题
      if (['models'].includes(sec) && pxFolded(sec)) {
        pxUnfold(sec);
        renderProxyPage(S.data);
      }
      const target = $(map[sec]);
      if (!target) return;
      if (sec === 'logs' || sec === 'advanced') target.open = true;
      target.scrollIntoView({ block: 'start' });
      document.querySelectorAll('#proxy-nav [data-sec]').forEach((x) => {
        x.setAttribute('aria-current', String(x === b));
      });
    });
  });
  $('p-btn').addEventListener('click', proxyToggle);
  $('gd-cancel').addEventListener('click', closeDistModal);
  $('gd-save').addEventListener('click', saveDistModal);
  $('gdmodal').addEventListener('click', (e) => { if (e.target.id === 'gdmodal') closeDistModal(); });
  $('gd-name').addEventListener('keydown', (e) => { if (e.key === 'Enter') saveDistModal(); });
  $('qm-close').addEventListener('click', closeQuotaDetail);
  $('qm-save').addEventListener('click', savePendingQuota);
  $('qmodal').addEventListener('click', (e) => { if (e.target.id === 'qmodal') closeQuotaDetail(); });
  // 积分包编辑弹窗：照密钥弹窗的规矩——点保存才落盘，Enter 也是保存，Esc/点外面关掉
  bindPackDatePicker();
  $('qp-cancel').addEventListener('click', closePackModal);
  $('qp-save').addEventListener('click', savePackModal);
  $('qp-del').addEventListener('click', deletePackModal);
  $('qpmodal').addEventListener('click', (e) => { if (e.target.id === 'qpmodal') closePackModal(); });
  $('qp-name').addEventListener('keydown', (e) => { if (e.key === 'Enter') savePackModal(); });
  $('qp-date').addEventListener('keydown', (e) => { if (e.key === 'Enter') savePackModal(); });
  $('qp-note').addEventListener('keydown', (e) => { if (e.key === 'Enter') savePackModal(); });
  $('btn-key-new').addEventListener('click', () => openSiteModal(null));
  $('btn-keys-expiring').addEventListener('click', () => {
    setKeysSoonOnly(!S.keysSoonOnly);
    renderKeys(S.data);
  });
  $('btn-keys-dedup').addEventListener('click', () => openKeyBatch('dedup'));
  // 找密钥：回车直接查；清空按钮把框和结果一起清掉
  $('k-find-go').addEventListener('click', () => doKeyFind());
  $('k-find-q').addEventListener('keydown', (e) => {
    if (e.key === 'Enter') { e.preventDefault(); doKeyFind(); }
  });
  $('k-find-clear').addEventListener('click', () => {
    $('k-find-q').value = '';
    keyFind.q = '';
    keyFind.res = null;
    renderKeyFind();
  });
  $('btn-keys-edit').addEventListener('click', () => openKeyEdit());
  $('btn-keys-batch').addEventListener('click', () => openKeyBatch('all'));
  // 订阅套餐页：登记 / 编辑弹窗。规矩同密钥弹窗——点保存才落盘，Enter 保存，Esc/点外面关掉
  $('btn-plan-new').addEventListener('click', () => openPlanModal(null));
  $('btn-plans-fetch-all').addEventListener('click', async () => {
    const web = (S.data?.plans?.plans || []).filter((p) => p.source?.kind === 'web');
    const plans = web.filter((p) => !planBusy.has(p.id));
    if (!plans.length) { toast(web.length ? '有套餐正在读取中，请稍候再试' : '没有配了接口的套餐（手工登记的不需要读）', false); return; }
    const button = $('btn-plans-fetch-all');
    button.disabled = true;
    const failures = [];
    try {
      for (const p of plans) {
        try {
          const result = await invoke('action', { payload: { action: 'plan_fetch', id: p.id } });
          if (!result?.ok) failures.push(`${p.product}：${result?.msg || '读取失败'}`);
        } catch (error) {
          failures.push(`${p.product}：${String(error)}`);
        }
      }
      const summary = `已读 ${plans.length - failures.length} 份套餐`;
      toast(failures.length ? `${summary}，失败 ${failures.length} 份。
${failures.join('；')}` : summary, !failures.length);
      await load();
    } finally {
      button.disabled = false;
    }
  });
  $('p-pack-add').addEventListener('click', () => $('p-packs').appendChild(planPackRow()));
  $('p-kind').addEventListener('change', planSyncKind);
  // ---- 中转站：主按钮 = 「登录」 ----
  //
  // 她要的是傻瓜式操作：填网址 → 点一下 → 登录一次 → 其余全自动。
  // 所以主流程只有一个按钮，驾驶舱自己认站点、自己取令牌、自己读额度、自己签到；
  // 底下那个 <details> 是给「自动搞不定」时的人工出口，正常不占地方。
  const relayHint = (text) => {
    const n = $('p-relay-hint');
    if (n) n.textContent = text;
  };
  $('p-relay-setup').addEventListener('click', async () => {
    const base = $('p-base').value.trim();
    if (!base) { toast('先填站点地址', false); return; }
    const btn = $('p-relay-setup');
    btn.disabled = true;
    relayHint('正在打开登录窗口…（窗口首次打开需要几秒）');
    try {
      let pid = planEditing?.id || '';
      if (!pid) {
        // 新建套餐还没落盘：先存一份拿到 id，登录流程才能把令牌/余额写回这张卡
        const item = planItemFromForm();
        if (!item) return;
        if (!item.product) { toast('先填产品名（例：OpenMinds 公益站）', false); return; }
        const r = await invoke('action', { payload: { action: 'plan_save', item } });
        if (!r.ok) { toast(r.msg, false); return; }
        pid = r.id;
        await load();
        const fresh = (S.data?.plans?.plans || []).find((x) => x.id === pid);
        planEditing = fresh || { id: pid, product: item.product, source: { kind: 'relay', url: base } };
      }
      await relayAdvance(base, pid, { manual: true });
    } finally {
      btn.disabled = false;
    }
  });
  // 手动配置的展开/收起（默认收起：正常路径只显示「登录」一个按钮）
  $('p-relay-adv').addEventListener('click', () => {
    const box = $('p-relay-adv-box');
    const btn = $('p-relay-adv');
    const open = box.hidden;
    box.hidden = !open;
    btn.setAttribute('aria-expanded', String(open));
    btn.textContent = open ? '收起手动配置' : '登录不上？展开手动配置';
  });
  // 手动出口：打开登录页（自动流程失败时用）
  $('p-relay-login').addEventListener('click', async () => {
    const id = planEditing?.id;
    if (!id) { toast('先保存一次，再打开登录页', false); return; }
    await run('relay_login_open', { id });
    relayHint('登录页已打开；登录后点上方「登录」继续');
  });
  // 取令牌：从会话窗 localStorage.auth_token 取回并写进保管箱。
  //
  // ⚠ 这一步会**写台账**（token_ref + updated 都变了）。所以成功之后必须把
  // planEditing 换成最新那份，否则再点「保存」会被 base_updated 校验当成
  // 「编辑期间套餐数据已更新」拒掉——2026-12-12 她截图里那条红字就是它。
  // 同时把 token_ref 记在本地：savePlan 校验"有没有令牌"看的是它，不是输入框。
  $('p-token-capture').addEventListener('click', async () => {
    const id = planEditing?.id;
    if (!id) { toast('先保存一次，再取令牌', false); return; }
    const r = await invoke('action', { payload: { action: 'relay_capture_token', id } });
    if (!r.ok) { toast(r.msg, false); return; }
    toast(`已取到令牌 ${r.preview || ''}`, true);
    $('p-token').value = '';
    $('p-token').placeholder = '已保存（留空表示不改）';
    if ($('p-relay-hint')) $('p-relay-hint').textContent = '令牌已存入保管箱，点「测一下」验证。';
    // 拉一次最新台账，把 planEditing 对齐（含 updated / token_ref），后面的保存才不会撞校验
    try {
      await load();
      const fresh = (S.data?.plans?.plans || []).find((x) => x.id === id);
      if (fresh) planEditing = fresh;
    } catch {}
  });
  // 测一下：按当前表单里的框架/地址（有 id 就用台账里的）读一次状态
  $('p-relay-probe').addEventListener('click', async () => {
    const item = {
      id: planEditing?.id || '',
      token: $('p-token').value.trim(),
      source: {
        url: $('p-base').value.trim(),
        framework: $('p-framework').value,
        checkin: { framework: $('p-framework').value, user_id: planEditing?.source?.checkin_user_id || planEditing?.source?.checkin?.user_id || '' },
      },
    };
    const r = await invoke('action', { payload: { action: 'relay_probe', item } });
    if (!r.ok) { toast(r.error || '读取失败', false); return; }
    const paused = r.enabled === false;
    const signed = paused ? '签到暂时关闭' : (r.signed_today ? '今天已签' : '今天还没签');
    toast(`读到了：${signed}${!paused && r.amount != null ? ` · 今日 ${r.amount}` : ''}${r.streak != null ? ` · 连签 ${r.streak} 天` : ''}`, true);
    if ($('p-relay-hint')) $('p-relay-hint').textContent = `${signed} · 框架 ${r.framework || ''}`;
  });
  $('p-map-sample').addEventListener('click', () => {
    $('p-map').value = JSON.stringify({ list: 'data.packs', label: 'name', total: 'total',
      used: 'used', left: 'left', expires: 'expire_at', expires_unit: 'ms' }, null, 2);
  });
  $('p-preset').addEventListener('change', () => {
    const pre = (S.data?.plans?.presets || []).find((x) => x.id === $('p-preset').value);
    if (!pre) return;
    if (pre.product) $('p-product').value = pre.product;
    if (pre.name) $('p-name').value = pre.name;
    if (pre.unit) $('p-unit').value = pre.unit;
    // 抓通了的预置会把接口整份带下来：地址、方法、请求体、请求头、字段映射
    if (pre.kind === 'relay' || pre.source?.kind === 'relay') {
      $('p-kind').value = 'relay';
      if ($('p-framework')) $('p-framework').value = pre.framework || pre.source?.framework || '';
      planSyncKind();
      $('p-preset').value = '';
      return;
    }
    if (pre.source) {
      $('p-kind').value = pre.source.kind === 'web' ? 'web' : 'manual';
      if (pre.source.url) $('p-url').value = pre.source.url;
      $('p-method').value = pre.source.method === 'post' ? 'post' : 'get';
      $('p-body').value = pre.source.body || '';
      if (pre.source.headers) $('p-headers').value = pre.source.headers;
      if (pre.source.map) $('p-map').value = JSON.stringify(pre.source.map, null, 2);
      planSyncKind();
    }
    $('p-preset').value = '';
  });
  $('pm-tab-basic').addEventListener('click', () => setPlanModalTab('basic'));
  $('pm-tab-sync').addEventListener('click', () => setPlanModalTab('sync'));
  $('pm-save').addEventListener('click', () => savePlan(false));
  $('pm-fetch').addEventListener('click', () => savePlan(true));
  $('pm-cancel').addEventListener('click', closePlanModal);
  $('pmodal').addEventListener('click', (e) => { if (e.target.id === 'pmodal') closePlanModal(); });
  $('p-product').addEventListener('keydown', (e) => { if (e.key === 'Enter') savePlan(false); });
  $('btn-checkin-refresh').addEventListener('click', () => loadCheckin(true));
  $('c-checkin').addEventListener('click', () => { S.view = 'checkin'; render(); });
  $('c-run').addEventListener('click', runChipGo);
  $('c-run').addEventListener('keydown', (e) => {
    if (e.key !== 'Enter' && e.key !== ' ') return;
    e.preventDefault();
    runChipGo();
  });
  $('c-proxy').addEventListener('click', proxyChipGo);
  $('c-proxy').addEventListener('keydown', (e) => {
    if (e.key !== 'Enter' && e.key !== ' ') return;
    e.preventDefault();
    proxyChipGo();
  });
  // 签到页那颗「一键领取」和首页那颗走同一条路：以前这里是第二份实现，
  // 文案与结果判定都跟首页不一样（不认 already/settling，也不刷新）。
  $('btn-checkin-all').addEventListener('click', () => claimAllCheckin());
  $('bd-cancel').addEventListener('click', () => { $('bdmodal').hidden = true; });
  $('bdmodal').addEventListener('click', (e) => { if (e.target.id === 'bdmodal') $('bdmodal').hidden = true; });
  $('bd-go').addEventListener('click', bdDelete);
  $('be-cancel').addEventListener('click', () => { $('bemodal').hidden = true; });
  $('bemodal').addEventListener('click', (e) => { if (e.target.id === 'bemodal') $('bemodal').hidden = true; });
  $('be-go').addEventListener('click', beApply);
  $('sm-cancel').addEventListener('click', closeSiteModal);
  $('sm-save').addEventListener('click', saveSiteModal);
  // POST 行的手动入口：推不出来的地址（比如 Gemini、System One）自己加一条
  $('s-post-add').addEventListener('click', () => {
    const row = spostRow('openai', '');
    $('s-posts').appendChild(row);
    row.querySelector('.spost-url').focus();
  });
  $('smodal').addEventListener('click', (e) => { if (e.target.id === 'smodal') closeSiteModal(); });
  ['s-name', 's-home'].forEach((id) => $(id).addEventListener('keydown',
    (e) => { if (e.key === 'Enter') saveSiteModal(); }));
  $('km-cancel').addEventListener('click', closeKeyModal);
  bindExpPicker();
  bindBaseReset();
  // 弹窗里的快速识别：展开 / 识别 / 截图 / 收起
  $('km-quick').addEventListener('click', () => {
    const box = $('km-quick-box');
    box.hidden = !box.hidden;
    if (!box.hidden) $('km-quick-text').focus();
  });
  $('km-quick-go').addEventListener('click', () => kmQuickRecognize());
  $('km-quick-cancel').addEventListener('click', () => { $('km-quick-box').hidden = true; });
  $('km-quick-img').addEventListener('click', () => $('km-quick-file').click());
  $('km-quick-file').addEventListener('change', (e) => {
    const f = e.target.files && e.target.files[0];
    if (!f) return;
    $('km-quick-box').hidden = false;
    fileToDataUrl(f).then((u) => kmQuickRecognize(u)).catch((err) => toast(err.message, false));
    e.target.value = '';
  });
  // 别直接把函数当 handler：click 事件会被当成 saveKeyModal 的 again 参数
  $('km-save').addEventListener('click', () => saveKeyModal());
  $('km-next').addEventListener('click', () => saveKeyModal(true));
  $('kmodal').addEventListener('click', (e) => { if (e.target.id === 'kmodal') closeKeyModal(); });
  // 「保存并检测」：保存后不再弹选择框（选接入点/选模型都删掉了，她 2026-12-06 要求），
  // 直接对这条密钥的默认接入点读一次模型目录，结果写在密钥行上。
  $('km-test').addEventListener('click', async () => {
    if (!keyEditing || keySaving) return;
    const editing = keyEditing;
    const item = collectKeyItem();
    if (!item.key && !editing.key.id) { toast('先填密钥原文', false); return; }
    keySaving = true;
    setKeySaveBusy(true, 'test');
    try {
      const r = await invoke('action', { payload: { action: 'key_upsert_key', site: editing.site.id, item } });
      if (!r.ok) { toast(r.msg, false); return; }
      lastKeysWrite = Date.now();
      if (r.site_obj) applySiteLocally(r.site_obj);
      const site = (S.data?.keys || []).find((p) => p.id === editing.site.id) || editing.site;
      const key = (site.keys || []).find((entry) => entry.id === (r.id || item.id));
      closeKeyModal();
      renderKeys(S.data);
      toast(r.msg, true);
      load();   // 后台刷新，不挡检测
      if (site && key) keyTools.testNow(site, key);
      else toast('已保存，可从密钥行点「测试」', true);
    } catch (error) { toast(`未能保存：${error.message || error}`, false); }
    finally {
      keySaving = false;
      setKeySaveBusy(false);
    }
  });
  $('k-intake-go').addEventListener('click', () => intakeRegister());
  $('k-intake-img').addEventListener('click', () => $('k-intake-file').click());
  $('k-intake-file').addEventListener('change', (e) => {
    const f = e.target.files && e.target.files[0];
    if (!f) return;
    fileToDataUrl(f).then((u) => intakeRegister(u)).catch((err) => toast(err.message, false));
    e.target.value = '';
  });
  $('inj-cancel').addEventListener('click', () => { $('injmodal').hidden = true; });
  $('inj-go').addEventListener('click', injectApply);
  $('injmodal').addEventListener('click', (e) => { if (e.target.id === 'injmodal') $('injmodal').hidden = true; });
  $('wz-next').addEventListener('click', wizardNext);
  $('wz-back').addEventListener('click', () => {
    S.wizard.step = Math.max(0, S.wizard.step - 1); renderWizard();
  });
  $('wz-cancel').addEventListener('click', closeWizard);
  $('tour-next').addEventListener('click', () => {
    if (S.tour.i >= TOUR.length - 1) endTour();
    else { S.tour.i += 1; renderTour(); }
  });
  $('tour-skip').addEventListener('click', endTour);
  document.querySelectorAll('.back-agents').forEach((b) => {
    b.addEventListener('click', () => { S.view = 'agents'; render(); });
  });
  bindSideMenuClosers();   // 弹层的行级绑定在 renderViewlist 里（每轮重建），这里只挂全局关闭
  $('btn-home-reload').addEventListener('click', () => load());
  $('btn-collab-retry').addEventListener('click', () => ensureCollab(true));
  $('btn-collab-retry2').addEventListener('click', () => ensureCollab(true));
  // 窗口控制
  $('w-min').addEventListener('click', () => win.minimize());
  $('w-max').addEventListener('click', () => win.toggleMaximize());
  $('w-close').addEventListener('click', hideToTray);
  win.onResized(() => {
    win.isMaximized().then((m) => {
      document.querySelector('.winbtns').classList.toggle('maximized', m);
      $('w-max').title = m ? '向下还原' : '最大化';
    }).catch(() => {});
  });
  bindNavResize();
  bindAiPaste();
  $('btn-nav-toggle').addEventListener('click', () => {
    setSetting('appearance', 'nav_collapsed', !document.documentElement.classList.contains('rail'));
  });
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      if ($('task-wall')?.open) return;
      if (!$('tour').hidden) endTour();
      else if (!$('qpmodal').hidden) closePackModal();
      else if (!$('qmodal').hidden) closeQuotaDetail();
      else if (!$('wizard').hidden) closeWizard();
      else if (!$('imodal').hidden) closeDetail();
      else if (!$('amodal').hidden) $('amodal').hidden = true;
      else if (!$('gdmodal').hidden) closeDistModal();
      else if (!$('kmodal').hidden) closeKeyModal();
      else if (!$('pmodal').hidden) closePlanModal();
      else if (!$('injmodal').hidden) $('injmodal').hidden = true;
      else if (S.view !== 'agents') { S.view = 'agents'; render(); }
      else escapeToTray();   // 浮层都关完了：再按一次就和右上角 × 一样收起窗口
    }
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'r') { e.preventDefault(); load(); }
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'b') { e.preventDefault(); $('btn-nav-toggle').click(); }
  });
}

/* Esc 兜底：弹窗、引导、侧栏菜单都关完了，再按一次就走和右上角 × 完全相同的路径
   （hideToTray，所以「关闭时：直接退出」的用户按 Esc 也是退出，不会偷偷改成收托盘）。
   正在输入框里按 Esc 只退出输入、不带走窗口，避免打字时手滑把驾驶舱收掉。 */
function escapeToTray() {
  const a = document.activeElement;
  if (a && (a.tagName === 'INPUT' || a.tagName === 'TEXTAREA' || a.isContentEditable)) {
    a.blur();
    return;
  }
  hideToTray();
}

function hideToTray() {
  const exit = S.data?.settings?.general?.close_action === 'exit';
  if (exit) { win.close(); return; }
  win.hide();
  toast('已收进系统托盘，后台继续监控额度；托盘菜单可退出');
}

/* 轮询间隔跟随设置 */
let pollTimer = null;
function schedulePoll() {
  if (pollTimer) clearInterval(pollTimer);
  const sec = Math.max(2, Math.min(60, Number(S.data?.settings?.general?.refresh_sec) || 4));
  pollTimer = setInterval(() => { if (!document.hidden) load(false); }, sec * 1000);
}
/* 窗口从托盘/最小化恢复时立刻补一轮：轮询在 document.hidden 时是停的，
   恢复后若不主动刷，界面会一直停在上次联网那一刻的旧数（2026-12-01 实测：
   卡片还写着 17:55 的「上次同步」，而后台早已刷到 18:08）。 */
document.addEventListener('visibilitychange', () => { if (!document.hidden) load(false); });

async function startHome() {
  invoke('get_startup_catalog').then(rows => {
    catalog = rows;
    renderStartupCatalog();
  }).catch(() => {});
  schedulePoll();
  startHomeClock();
  return load(false);
}

async function init() {
  if (!window.__TAURI__) await import('./mock.js');
  invoke = window.__TAURI__.core.invoke;
  const { createKeyTools } = await import('./key-tools.js');
  keyTools = createKeyTools({ el, btn, getSite: (id) => (S.data?.keys || []).find((site) => site.id === id),
    invoke: (...args) => invoke(...args), toast, reload: () => load(),
    // 分组改动后立刻重画密钥表：整页刷新要读全部账号状态，慢的时候会把新组拖到半分钟才出现。
    onKeysChanged: () => { if (S.data) renderKeys(S.data); } });
  const { createDiscoveryReview } = await import('./discovery-review.js');
  discoveryReview = createDiscoveryReview({
    el, btn, invoke: (...args) => invoke(...args), toast, reload: () => load(true, true),
    add: openAddApp,
    onBusy: (busy) => {
      $('btn-scan').disabled = busy;
      $('btn-scan').textContent = busy ? '扫描中…' : '扫描 Agent';
    },
  });
  win = window.__TAURI__.window.getCurrentWindow();
  expiryAlerts = globalThis.ExpiryAlerts.create({ el, storage: localStorage, notify: toast,
    onChange: () => render() });
  // 版本号钉在标题右下（她 10-25 点名要的）；拿不到就空着，不留半个 "v"
  try {
    const v = await window.__TAURI__.app.getVersion();
    $('brand-ver').textContent = v ? `v${v}` : '';
  } catch { /* 旧桥没有 app 模块：留着空 */ }
  bind();
  await startHome();
  if (window.__TAURI__.event?.listen) {
    await window.__TAURI__.event.listen('task-card-state', e => updateCardStatus(e.payload));
    await window.__TAURI__.event.listen('task-card-wall', e => showTaskWall(e.payload));
    await window.__TAURI__.event.listen('companion-navigate', event => {
      const target = event.payload || {};
      if (target.view === 'sessions') cockpitSessions.open('', target.sid || '');
      if (target.view === 'settings') {setSection = 'companion'; S.view = 'settings'; render();}
      if (target.view === 'account' && target.app && target.name) {
        S.cur = target.app; S.view = 'agents'; render(); openDetail(target.app, target.name, 'quota');
      }
    });
    for (const [eventName, enabled] of [['companion-opened', true], ['companion-closed', false]]) {
      await window.__TAURI__.event.listen(eventName, event => {
        const kind = event.payload?.kind;
        if (['orb', 'pet', 'panel'].includes(kind) && !!S.data?.settings?.desktop_companion?.[kind] !== enabled) {
          setDesktopSetting(kind, enabled).catch(e => toast(String(e), false));
        }
      });
    }
    await window.__TAURI__.event.listen('companion-pin-changed', event => {
      setDesktopSetting('pin', !!event.payload?.pin).catch(e => toast(String(e), false));
    });
    const desktop = S.data?.settings?.desktop_companion || {};
    for (const kind of ['orb', 'pet', 'panel']) {
      if (desktop[kind]) invoke('desktop_companion', {op:'show', p:{kind}}).catch(e => toast(String(e), false));
    }
  }
  // 主题搬进设置后，把旧版存在 localStorage 里的偏好迁移过来，别让默认值盖掉用户的选择
  const legacy = localStorage.getItem('cockpit-theme');
  if (legacy && S.data) {
    localStorage.removeItem('cockpit-theme');
    await setSetting('appearance', 'theme', legacy);
    toast(`已沿用你之前的主题：${{ light: '浅色', dark: '深色', system: '跟随系统' }[legacy] || legacy}`);
  }
  await win.onCloseRequested((event) => {
    if (S.data?.settings?.general?.close_action === 'exit') return; // 交给系统默认关闭
    event.preventDefault();
    hideToTray();
  });
  if (!localStorage.getItem('cockpit-toured')) setTimeout(startTour, 600);
  schedulePoll();
}

init();
