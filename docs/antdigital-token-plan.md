# 蚂蚁 MaaS「Token Plan for Agent」接入说明

> 2026-12-20 接入，2026-12-23 补齐会话防覆盖与换发跟随。读取在 `src-tauri/src/plans/antdigital.rs`，落盘在 `plans.rs` 的 `fetch_antdigital`。
> 接口形态起初来自控制台前端包静态分析，**登录后的真实读取已于 2026-12-23/24 实测通过**（见第七节）。

## 一、这是什么

- 控制台：<https://maas.antdigital.com/console/token-plan-agent>
- 配额单位是 **Credits**，没有重置周期：每个套餐包从 `effectiveTime` 到 `expireTime`，到期时剩的作废。
  所以在台账里是「逐笔资源包」，每笔各自到期并参与临期提醒。

## 二、怎么读

全部是同源 `GET`，只认 cookie 会话；没有 CSRF / 租户 / trace 头，也没有 Bearer 令牌。

| 步 | 接口 | 用到的字段 |
|---|---|---|
| ① | `/onexapi/common/spi/userInfo` | `data.tenantId`（没有就用 `data.userId`）→ 租户号 T |
| ② | `/api/v1/tenants/{T}/credit/plan/packages` | `data.packages[]`：`instanceUniqueId`、`status`、`packageName`、`packageDisplayName`、`totalCredit`、`usedCredit`、`remainingCredit`、`effectiveTime`、`expireTime` |
| ③ 只在 ② 一笔都没读到时才问 | `/api/v1/tenants/{T}/credit/plan/overview` | `data.totalCredit` / `totalConsumedCredit` / `totalRemainingCredit`，用来交叉核对 |

- 信封：`{ "success": <布尔>, "data": …, "errorMessage"? }`。失败原因可能在 `errorMessage` / `errorMsg` / `message`，
  码在 `errorCode` / `code`。`success` 是布尔值，所以没法用通用 `map.code`（只认整数业务码）。
- 未登录（2026-12-20 实测）：HTTP **403** + `{"success":false,"errorMsg":"Forbidden","errorCode":10002,"data":null}`。
  模块把它翻成「蚂蚁 MaaS 控制台未登录或会话已过期，点「登录会话」在驾驶舱里重登一次」。
- 请求头：`Cookie`（共享会话罐里该域的全部 cookie，关键是 `authorization`）、`Accept: application/json`、
  `User-Agent: agent-cockpit/2.0`。关了重定向，不把 Cookie 带去别的源。

## 三、登录态

- 会话 cookie 名 **`authorization`**，域 `.antdigital.com`。
- 来源是共享会话罐（`plans_session.rs`，隐藏的 `plans-jar` WebView2 窗口）：用户点卡片上的「登录会话」→
  窗口打开套餐页 → 登录一次 → cookie 落在罐的 profile 里；之后 `fetch` 用 CookieManager 免加载读出来交给 ureq。
- 共享罐按域存 cookie：同一厂商只能登一个账号（既有约定）。罐里没有时回落到手抄进「登录 Cookie」栏的那份（在保管箱）。
- **防覆盖合并（2026-12-23 修复）**：`plans_session.rs` 的 `read_jar_cookie` 原先在罐非空时整份覆盖存档；控制台 `authorization` 过期被清出罐后，罐里剩的统计 Cookie 会把唯一一份好会话冲掉。现改为 `merge_cookie_headers` 按名逐个合并（罐里新值优先，罐里缺的名字留住存档），并有两个单测锁住。
- **换发跟随（2026-12-23）**：`antdigital.rs` 吸收响应里换发的 `Set-Cookie`，若整组 Cookie 有变化则由 `plans.rs` 的 `fetch_antdigital` 调 `save_archive_domain` 写回存档。
- plans.json 里只有 `cookie_ref`，不放明文。

## 四、落到台账

`resource_id ← instanceUniqueId`（没有则 `uniqueId`）；`label ← packageDisplayName ?? packageName`；
`total ← totalCredit`；`used ← usedCredit`；`left ← remainingCredit`（缺则 `total - used`）；`expires_on ← expireTime`。
时间两种格式都认（ISO 8601 / `YYYY-MM-DD HH:mm:ss` 北京时间 / 秒或毫秒时间戳），统一成台账的 `YYYY-MM-DD HH:MM`。

单位用现有的 **`credits`**（界面显示「积分」），不另造 `Credits`：编辑框的单位下拉是固定列表，而且临期提醒走
`utxt()` 把 credits 译成「积分」——新单位会让卡片和提醒两处叫法不一样。

| `status` | 处理 |
|---|---|
| `ACTIVE` / `EXHAUSTED` / 没写 / 不认识 | 照常落成在用的一笔 |
| `PENDING`（已买未生效） | 列出来，名字加「（待生效）」；`left` 记 0、总额和已用留空。`stats()` 是把各笔 `left` 加起来的，照实写就把「还不能用的」算成「还剩的」；总额留空免得拉偏整份套餐的进度条（有待生效的包时卡片不显示总额与进度条） |
| `EXPIRED` / `STOPPED` | 留档（`gone`）：不进余额、不报临期；数字用这一轮厂商给的，归档时刻只记第一次发现它失效 |
| 厂商不再返回的旧笔 | 走原来的 `archive_missing`：留档，数字是最后一次读到的 |

- 认不出的行（不是对象 / 没有实例号 / 两个额度数都没有）跳过，不让整次读取失败。
- **一笔包都没读到、概览却说还有余额** → 报错、不落盘（保留上一份数字）。多半是列表接口变了，或这部分额度不属于
  套餐包；拿「0 笔」落盘会把台账里的笔整批归档。这是有意的保守处理，登录态实测之后可以放宽。
- 明细里在用的笔不显示 `note`（现有界面只在留档行上把 note 当提示），所以待生效的信息写在名字里。

## 五、怎么接进 `fetch` 的

- 台账里存的 `source.url` 是第一步的 URL（`antdigital::URL`），`source.kind = "web"`。
  `fetch` 按 **URL 相等**认出这一家——和 U Plan 同一个办法。区别：蚂蚁要连问接口，所以在发那条通用 GET
  **之前**就整条交给模块（U Plan 是在通用请求的三个位置分流）；这样未登录的 403 也走模块里同一套文案，假控制台能整条测到。
- `kind = web`：定时抓取（`fetch_due`）、进页面自动同步、临期提醒都自动跟上。
- 预置：`presets()` 里的 `antdigital`（product「蚂蚁 MaaS」，name「Token 套餐（Agent）」）。`login_url` 认的是
  `product` 字符串，不是 id。

## 六、用户怎么加

1. 订阅套餐 →「＋ 登记套餐」→ 快速填充预置选「蚂蚁 MaaS」。
2.「保存并立即刷新」。这时还没登录，会提示「…未登录或会话已过期，点「登录会话」…」——正常。
3. 卡片上点「登录会话」，在弹出的驾驶舱窗口里登录蚂蚁 MaaS 控制台。
4. 回驾驶舱点「刷新额度」。读到后窗口自动停回空白。

## 七、已验证 / 未验证

已验证：

- 不带凭据 `curl`（2026-12-20）：`userInfo` 与 `packages` 都回 HTTP 403 + `{"success":false,"errorCode":10002}` 信封。
- 假控制台单测：403 → 未登录文案；两步读取与字段映射；`success:false` 信封；非 JSON；残缺行跳过；
  空列表 + 概览有余额时不落盘；落盘与会话失效时保留旧数；换发 Cookie 写回；残缺罐不冲掉存档会话。
- **真机带会话实测（2026-12-23 至 12-24）**：用真实控制台会话读取 `userInfo`（`data.userId` / `data.tenantId`）、
  `packages`（`data.packages`、北京时间字符串 `expireTime`、`ACTIVE` / `EXHAUSTED` 等 `status`）均与前端包形态一致；
  驾驶舱 `plans.json` 落盘 7 笔资源包（5 笔生效），`last_error` 为空，定时刷新正常出数。服务端响应不主动换发 `Set-Cookie`（72 分钟探测恒为 0），换发跟随作为防御保留。

未验证：

- 通过驾驶舱共享罐弹窗完成一次从浏览器交互到 CookieManager 读取的全流程（真机会话是先从 Magpie 侧补种存档的）。
- `PENDING` 包的真实 `remainingCredit` / `totalCredit` 字段值（代码按「待生效不计入剩余」处理）；概览 `totalRemainingCredit` 是否含未生效包（平时不发概览请求）。

## 八、不在本期

- 套餐 API Key 的读取（`/api/v1/user-tokens/{userId}?tokenType=BY_CREDIT…`）：没有实现，台账只放额度、不放密钥
  （和 U Plan 不把 `apiKey` 写进快照同一条规矩）。
- `/api/v1/agent-credit/check-purchased`（`FREE_TRIAL` / `PURCHASE` 的另一份列表）：没有接。
