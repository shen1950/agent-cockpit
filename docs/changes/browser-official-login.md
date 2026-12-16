# 官方登录（浏览器）前置 + 「客户端登录」改名（2026-12-17）

用户要求：Magpie 多数 Agent 都能靠浏览器拿到登录态（这几天做的 Trae 浏览器授权、玻尔），
AgentCockpit 添加账号时也该能做到；**官方登录**应指浏览器登录，「客户端登录」是原来的打开客户端登录；
「导入已有数据」与「客户端登录」的区别要说清楚。

## 三个登录方式的区别（界面 `METHODS` 文案）

| 方式 | 干什么 | 开不开客户端 | 动不动本机现有号 |
|---|---|---|---|
| 官方登录（浏览器） | 驾驶舱自己的窗口登官网，登录态写进这张卡 | 不开 | 不动 |
| 客户端登录 | 打开官方客户端在里面登录，驾驶舱读它的登录态 | 开 | 会（单点产品把原号踢下线） |
| 导入已有数据 | 不登录，直接读本机已经登着的登录态，并可接管/复制已有档案 | 不开 | 不动 |

## 已接通「官方登录（浏览器）」的产品

- Qoder / Qoder CN / Qoder CN IDE：原有的 `qoder_account` 官网窗口授权（原本就排第一）
- TRAE CN：原有的 `trae_auth` 本地回环浏览器授权（12-14 上线），现在归到「官方登录」标签下
- 玻尔·科学空间（本次新增）：`src-tauri/src/weblogin.rs`
  - `browser_login_start`：WebView2 窗口打开 `https://www.bohrium.com/`，cookie 罐隔离在
    `webprofile/bohrium/login-<草稿id>/`
  - `browser_login_status`：读窗口 cookie，认出 `brmToken`（JWT payload `identity.userId`）才算登录；
    拼成客户端格式的 `.cookies`（JSON 数组：`raw_cookie` / `path:[路径,true]` / `domain:{Suffix|HostOnly}` /
    `expires:{AtUtc}`，会话 cookie 不编到期时间），用同一份罐子调 agenthub 的 bohrium store 读光子额度；
    账号名走 `bohrapi/v1/account/info`（带 `X-Bohrium-Platform: bohrium-account`），问不到用 ID 尾号
  - `browser_login_apply`：建卡后存成这张卡的登录包（`authpack::capture_from_bytes` 新增 bohrium 分支），
    客户端没在跑就顺手写回 `.cookies`（等价于切换账号；写前把本机当前号收进它自己的卡）
  - 卡片刷新额度：`local_quota::fetch_for_instance` 对 bohrium **先读这张卡的登录包**，没有才退回账号目录
- 其余 Agent 点「官方登录」会如实显示「还没接通」，给「改用客户端登录」按钮

## 顺带

- `webquota` 新增 `read_window_cookies`（带 domain/path/expires 的整罐 cookie，供 weblogin 用），
  `app_handle()` 放开到 `pub(crate)`
- `browser_login_*` 走 `lock_free_action`（要等用户登录、联网读账号）
- 向导换登录方式时清掉上一个方式的会话/授权（`browserFlow` / `traeFlow` / `qoderRequest`），避免串号
- 浏览器登录的额度步骤不再调用 `machine_login` / `web_fetch`（那读的是本机客户端那个号）


## 第二批：扩展到小浣熊 / 妙手 / WorkBuddy / AStudio（同日 03:05 部署）

后端 `weblogin.rs` 改为多产品分派（`supports()` 白名单）：
- 玻尔 / AStudio：驾驶舱 WebView2 窗口登官网，读窗口 cookie 罐（`webquota::read_window_cookies`）
  - 玻尔：`brmToken`（JWT `identity.userId`）→ 拼客户端格式 `.cookies`
  - AStudio：`ssoSessionId` + `account_id`（+ 可选 `token`）→ `POST auth/bearer-token` 换 `modelBearerToken`
    → 写 `astron-session.json`（含 `loginMethod:"browser"`）
- 商汤小浣熊：本地回环 OAuth（`tiny_http` 监听 `127.0.0.1:<port>/auth/callback`，64 位 hex state，
  授权页 `/code/authorize?desktop_callback=loopback`）→ `POST /api/web/auth/v1/login_with_authorization_code`
  换 access/refresh token → 写 `agent/config/auth.json`；账号名走 `/api/web/auth/v1/user_info`
- 妙手 CatPaw：passport 网页登录（`login-config` → 浏览器登录 → 服务端轮询 `poll-token?sid=`）
  → `current-user` 补 uid/name → 写 `auth.json`
- WorkBuddy / WorkBuddy AI：plugin auth（`POST /v2/plugin/auth/state` → 浏览器登录 →
  轮询 `/v2/plugin/auth/token?state=` → `/v2/plugin/login/account`）→ 用 `$wbEncrypted` 信封
  （`wbproxy::seal_field`，AES-256-GCM + 自定义 AAD，新增加密方向）写 `.info`

配套改动：
- `registry::auth_pack_files` 新增 raccoon / catpaw / astudio 三个登录包条目；
- `authpack::capture_from_bytes` 增加 `entry` 参数（校验与登记条目一致），新增 5 家分支；
  `materialize` 对带子目录的相对条目按相对路径建树（小浣熊 `agent/config/auth.json`）；
- `authpack::pack_identity` 新增 raccoon / catpaw / astudio 的身份解析；
- `local_quota::fetch_for_instance` 对 bohrium / raccoon / catpaw / astudio 先读这张卡的登录包；
- 界面 `BROWSER_WIRED` 扩到 10 个产品，`webBrowserLogin` 通用化，额度步不再只认玻尔。

实测过的端点：小浣熊 authorize 页 200、换码接口返回 200035（无效码）；妙手 login-config 200、
poll-token 返回 `data:null`；WorkBuddy state/token 返回 11217 login ing；MiniMax 设备码接口可用但**未接**
（登录态写回需要复刻 mcode 的 auth.json 记录键，留待下一步）；AStudio bearer-token 换发成功。
**未走真号**：四家的完整登录链路只做了单测与端点探测，需要各点一次「浏览器官方登录」验证。
