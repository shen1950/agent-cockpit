## 列宽修复 · 2026-12-01（第四版）

- 现象：公共技能页整表看不出内容（只剩「公共 / — / 启用 / 日期」），Agent 页名称列被拖到只剩
  一个把手。根因是列宽拖拽把列拖到 48px 后**存进 localStorage 一直恢复**，且没有恢复手段。
- 修：
  1. 每列设**最小宽度**（名称/位置 150、操作 240、数字列 96…），拖不没；
  2. 恢复时**校验**：任一列小于最小宽度就整份丢弃，回到默认；
  3. 表格底部加**「重置列宽」**按钮，一键清掉记忆；
  4. 默认列宽重排（名称/位置吃剩余空间，操作列 240px 放得下四个按钮，不再换行）。

## 扩展页交互细化 · 2026-12-01（第三版）

- 「已装扩展」从账号卡片上方挪到**「接入本地网关」下面**，不再占顶部位置。
- 四类改成 **标签页切换**（插件 n | 连接器 n | MCP n | 技能 n），不再四块堆叠；
  公共技能页同样改成标签页。
- 每个标签页**默认只露 3 行**，其余折成「展开其余 N 项 / 收起」。
- 每行加**「更新」**按钮，接口留在后端 `extensions_action` 的 `update` 分支，
  现在点会明确回「更新功能还没实现」——查新版本的数据源谈清楚再做。
- 表格**列宽可拖**（贴表头右缘的把手，拖时反向补偿相邻列，总宽不变），
  宽度按紧凑/完整两套存 localStorage。

## 扩展按 Agent 归类 + 公共技能页 · 2026-12-01（第二版）

- 第一版做成了「以扩展为主线」的一张大清单，方向错了：改成**以 Agent 为主线**。
- 每个 Agent 自己的扩展：账号库页选中该 Agent 后，账号卡片上方多出一块「已装扩展」，
  按 **插件 / 连接器 / MCP / 技能** 四类分区显示（各自的安装位置与开关都不同，混在一张表里没法看）。
- 公共的：侧边栏入口改名「公共技能」，只放跨工具共享技能（`~/.agents/skills`，87 个）
  与扫到了但不归任何已登记 Agent 的扩展。
- 修三处实测问题：
  1. `antigravity` 与 `antigravity-ide` 是同一个安装的两条登记，原来扫两遍 → 界面上一模一样的重复行。
     现在按「数据根」去重（`scan_key`），同一数据根只扫一次，两个 Agent 页都能看到（`hostKind` 相同）。
  2. WorkBuddy 的 `enabledPlugins` 只记被显式开/关过的，原来按 `false` 兜底 → 44 个插件大半被误报「停用」。
     改成缺席即默认启用。
  3. WorkBuddy `workbuddy-connector-plugins-official` 市场装的是**连接器**，与内置插件分开归类。
- 前端 `ui/extensions.js` 重写：`renderAgentExtensions()` 带签名守卫（`render()` 每 4 秒调一次，
  签名不变就整块不动，否则滚动位置和正在点的按钮都会被冲掉）。

## 扩展管理页（插件 / 技能 / MCP）· 2026-12-01（第一版，已被上一节取代）

- 新增 `src-tauri/src/extensions.rs`：把各 AI 客户端**内部**的第三方扩展统一成一张清单。
  已适配 Antigravity（`~/.gemini/config/plugins` + `config.json` 的 `plugins.<名>.enabled`）、
  Claude Code（`~/.claude/skills`、`.claude.json` 的 `mcpServers`）、
  Codex（`~/.codex/skills`、`plugins/cache`、`config.toml` 的 `[mcp_servers.*]`）、
  WorkBuddy（`installed_plugins.json` + `settings.json` 的 `enabledPlugins`、`~/.workbuddy/skills`），
  以及 VS Code 系的 Cursor / Windsurf / Zed / Kiro（`~/.<宿主>/extensions`，本机未装、未实测）。
- 两种启停机制：配置开关（改宿主配置，写前 `.extbak-<时间戳>` 备份 + 临时文件原子覆盖）；
  目录移出（进 `~/.agent-cockpit/extension-quarantine/<时间戳>-<名>/`，`MANIFEST.json` 记原路径与
  被删的配置项，可一键还原）。没有实现删除的类型（Codex MCP 的 TOML 小节）不显示卸载按钮。
- 前端：`ui/extensions.js` + `ui/extensions.css` + `view-ext`，侧栏项 `ext`「扩展管理」
  （默认落在「更多」里，可在 设置 → 外观 → 侧导菜单 拖到侧栏）。
- 验证：`agsync build` 557 项测试通过（含本模块 10 条），`agsync deploy` 成功。
  前端资源被 Tauri 压缩内嵌，grep exe 看不到页面字符串属正常；
  后端新增命令 `extensions_list` / `extensions_action` 与隔离区路径已在包内命中。
- 已知坑：`render()` 每 4 秒调一次视图钩子，扫描必须只在「刚切进页面」时做一次，
  否则页面打开 30 秒后每 4 秒重扫后端；筛选条也要防重建，否则搜索框一直丢焦点。

## 迁移联接、向导与台账 · 2026-12-01

- 数据根整体迁到 D 盘后，默认档案入口是 junction，被接管判据误判成"已被换号接管"，新建 WorkBuddy 国际版账号报「没有可接管的目录」。新增 `is_relocation_link`：目标落在驾驶舱档案库之外的联接按"整体搬家"处理——接管照常、自检不误报旧链接、换号与还原不摘除入口。
- 加账号向导最后一页按钮加了互斥与禁用态（读取中/处理中），登录轮询只在登录态变化时重画，连点不再连跳数页。
- 积分台账：同一 resource_id 按月循环的套餐换期时先封存上一期（`period_rolled`），11 月用完的 500 已补录。
- 近两周积累改动按主题分组提交并推送；恢复被 11-26 整理误移的 `CONTRIBUTING.md`、`SECURITY.md`，并登记进 `.wsproject` 的 `keep_in_root`。
- 验证：`agsync build` 547 项测试通过，台账回归 10 条全 PASS，deploy 后进程 pid 5252 运行。

## 侧栏账号名顺序 · 2026-11-25

账号名排在换号和多开标签之前。侧栏宽度不足时按原顺序换行。离线回归覆盖标签排列和换行规则。

## 账号页本机状态 · 2026-11-25

本机登录信息与重读操作已移至页头浮层。ChatGPT 继续按账号卡片显示登录与额度。已通过桌面构建、账号与快捷键回归，并在 940×620 和 1320×860 的 Firefox 模拟页面验证展开、收起及双账号展示。桌面程序已就位，完整退出驾驶舱后重新打开即可生效。

# AGENTS 侧栏标签 · 2026-11-24

2026-11-25：侧栏和账号页并列展示换号与多开；WorkBuddy、ZCode 的普通账号卡保留切换登录入口，小浣熊提供在原客户端内换号。

## 独立账号窗口（2026-11-24）

添加账号后可从账号卡启动实例，或在原客户端换号。额外的独立档案按需建立，首次需在官方客户端内登录，同一账号重开会复用。新版本 Antigravity 的共享 Google 登录沿用原有切换入口。本机七个客户端的安装资源均匹配适配参数。已通过界面回归与双终端账号目录传递检查，实际双账号登录待验证。

侧栏按标签含义着色。「支持多开」使用绿色，「账号切换」使用黄色，「启动工具」「桌面客户端」「命令行与桌面端」使用灰色。已验证五种标签在实际侧栏渲染函数中的结果，并核对已部署的桌面程序含有该改动。

本机 Codex CLI 已登记且被隐藏。驾驶舱已实现 Claude Code CLI 的独立配置目录启动，本机已识别 Claude 桌面版，当前登记的 CLI 路径均未找到可执行文件。Antigravity 2.34.0 使用共享登录，驾驶舱提供账号切换。本次没有使用真实账号做双开试验。

# Antigravity 添加账号 · 2026-11-24

桌面快捷方式对应的程序已更新，完整退出驾驶舱再打开即可使用。添加账号时可选「使用 Google 登录」或「添加本机已登录的账号」，邮箱自动识别。单账号 JSON 文件和 refresh token 放在备份入口。添加成功只保存卡片，切换本机登录在卡片上单独操作。

已验证 Windows release 构建、真实回环监听器的取消与回调、前端五条交互回归和包内前端内容。Rust 主程序测试 526 项通过、38 项按原设置跳过，辅助程序 3 项通过。独立复核通过。当前窗口继续运行旧程序。Windows Security 日志无法读取，本次未启动浏览器或使用真实 Google 账号验收。

# Antigravity 界面汉化修复

2026-11-23 · 本机 AgentCockpit 2.6.0 · Antigravity 2.34.0

- 已修复状态读取期间连续重绘导致弹窗失去响应的问题。每次打开窗口重新读取状态，关闭后丢弃该窗口的重绘回调，读取失败可重试。
- 已使用本机 2.34.0 程序包副本验证离线汉化、重复安装、版本读取和原版备份。逐项核对 1,166 个程序包条目，377 个外部条目的元数据一致。已通过真实弹窗 HTML 的关闭和安装确认事件验证。
- 当前 Antigravity 安装仍为英文。打开修复版驾驶舱，在「Antigravity → 界面汉化」选择「安装汉化」，保存工作后确认即可。
- 本次没有启动 Antigravity 验收实际画面。独立网关 UI 测试间接启动了一次 Chrome，等待“设置模型”超时。无法读取 Windows Security 登录事件，未重试浏览器测试。
- 修复版已部署到桌面快捷方式使用的 bin/AgentCockpit.exe，并核对内嵌前端及后端。当前运行的窗口下次完整退出并启动后使用新版本。

## 2026-11-23 侧栏底部菜单

首页、自定义入口、更多和设置随侧栏宽度高亮。「更多」和「设置」的菜单恢复到旧入口右侧，展开按 178 像素定位，折叠按 54 像素定位。空间不足时菜单向窗口内收。

构建和 8 项导航相关检查通过。桌面程序已加载修复版，可执行文件内嵌的脚本和样式与已验证的源码一致。当前账户无法读取 Windows Security 日志，本次未启动浏览器做视觉验收。

## 扩展管理页重写 · 2026-12-01（第五版）

- 用户反馈「公共技能页完全不能看」。根因不是列宽：`#view-ext` 里写死了一张带表头的
  `<table>`，`<tbody id="ext-body">` 被 JS 当普通容器，往里塞了标签页 div 和第二张完整
  表格——非法嵌套让浏览器把内容摊成匿名表格盒，所有列宽失效，文字竖排。前四版都在调
  列宽，所以一直修不好。
- 重写：`#view-ext` 只留标题 + 空 div 容器，表头与数据行由 `ui/extensions.js` 同源生成，
  完整列表随页滚动；侧栏「公共技能」改名「扩展管理」。
- 四类标签固定显示（插件 / 连接器 / MCP / 技能，数量 0 也显示并给空状态）；搜索按
  名称/描述/路径过滤；公共项只读，操作列只有「打开目录」（公共技能与 agenthub/AgentFind
  共用，不能在这里移走）。
- 去掉公共页的列宽拖拽 / localStorage 记忆 / 重置列宽 / 默认 3 行折叠；Agent 账号库页的
  「已装扩展」紧凑表保持原样。
- 验证：L0 node --check 通过；L2 mock 940/1320 两宽度列宽、行高、四标签、搜索与空状态
  均正常（证据 `.agent-sync/qcn-extmgmt-20261201-evidence/`）；L1 agsync build 见下。

## 小爱额度缓存迟钝 · 2026-12-01

- 实测三个症状一起修：① 手工「刷新额度」走 60 秒进程内缓存，连点不动 → 给 `cached_quota` 加 `force` 参数绕过缓存（早期设想的 `fresh_quota` 已不存在，统一走 force）；② 只读缓存产品被 state.rs 的 6 小时 STALE_ALERT_SEC 整块打成「⚠ 读不到服务端」（服务端这条路它根本没有）→ identity_only 排除出 stale，改走 `sync_hint`/`cached_age` 单独表达「这数有点旧，打开客户端才会变新」；③ 缓存旧了没有自救入口 → 新增 `launch_and_sync`（起客户端 + 最多 90 秒轮询 miclaw.sqlite 的 observedAt，变了即写回），前端卡片在缓存旧时按钮变「↻ 打开客户端同步」，刷新读到旧快照也当场弹确认。
- `launch_and_sync` 加入 commands.rs 不持 CMD_LOCK 白名单（等 90 秒不能挡界面）。
- 推广模式：只读缓存类 Agent 的「缓存过期 → 自动起客户端/浏览器让用户登录同步」路径已打通，后续其它产品可复用。
- 验证：agsync build + 全量测试通过，deploy 后 pid 57292。xiaoai 模块 16 项测试全过。

## 小爱同步评审遗留修复 · 2026-12-02

- 只读评审（HEAD d83dac4）发现上一轮修复的遗留，本轮补齐：
  - C1 等待基线取错：`launch_and_sync` 原以 sqlite 当前值作基线，客户端已同步过时仍空等满 90 秒。改以卡片 `quota_fetched_at` 作基线，读到更新的数立即返回（`already_newer`/`sync_target`/`quota_renewed`）。
  - I1 无重复触发护栏：按 app_id 加单飞（`acquire_sync_slot` + RAII Drop），连点/双按钮并发第二次立即挡回。
  - I2 旧缓存仍催临期：state.rs 增 `readonly_cache_too_old`，identity_only 缓存过旧时跳过三处临期 gate，sync_hint 照常。
  - I3 客户端自行同步后卡片不跟上：`read()` 读到更新缓存时 `adopt_newer_cache` 自动落账（uid 匹配且新于卡上记录才写），聚焦/4s 轮询自然带出新数，未改 ui/app.js。
  - I4 超时后强制读失败丢旧值：轮询保留 last_good，超时回退它。
  - m1 只读 Python 加 10 秒超时并到期 kill（`run_bounded_python`）；小爱读数条件化走无锁路由（`lock_free_action`/`xiaoai_read_action`，仅对小爱生效，不误伤其他产品 quota_refresh），落账段自持 cmd_guard 并重读卡片。
  - m2 `cached_quota` 锁内只查/插缓存，起子进程在锁外。
  - m3 去掉恒真 force 计算、`client_running` 改私有、state.rs sync_hint 每卡只算一次。
  - m4 超时文案按 `client_was_running` 区分「已在运行」/「已打开」。
- 验证：L0 git diff --check 干净；L1 agsync build 编译通过，新增 8 个行为级 Rust 用例全过（基线秒回/单飞/过旧不催临期/超时回退/Python 超时 kill/无锁路由），小爱 cjs 8/8 过。批次内唯一失败为 qcn-plansfix 的 plans.rs 矛盾用例，经用户授权暂时 #[ignore]（原断言未削弱，owner 待核对）。
- 提交/部署：独占文件 xiaoai.rs/commands.rs/STATUS.md 已提交 898eaba；agsync deploy 成功，新 exe PID 48960，版本 2.6.0 与 tauri.conf.json 一致，8788 未监听（无自托管陷阱），单实例。state.rs 的 I2 与 CHANGELOG 条目因与他人未提交改动同文件，待其落地后补提交（功能已随工作区编译进部署 exe）。
- 未做/风险：ui/app.js 有他人未提交改动，前端防重复点击靠后端单飞兜底，未改前端；plans.rs 的 ignore 属性属 owner 文件，由其随自身任务提交。
