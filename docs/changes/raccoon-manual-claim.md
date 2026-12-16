# 商汤小浣熊：每日积分改为手动领取

## 背景

上游自 **2026-12-09** 起把每日积分从「客户端登录时副作用发放」改成「用户主动领取」：
`GET /api/web/office/v3/setting_info` 不再顺带发当天那笔 `daily_grant`，改为在响应里给出
`daily_point_claim` 字段，真正的领取要带验证码走 `POST /api/web/points/v2/daily-claim/prepare`
→ `POST /api/web/points/v2/daily-claim`。

影响面：`src-tauri/vendor/agenthub.py` 的 `ci_raccoon(claim=True)` 仍按旧路径实现
（打 setting_info 后靠流水增量判断是否到账），需要改判据并降级为「提示用户手动领取」。

## 实测记录 2026-12-10

**结论：旧路径已失效。** `setting_info` 打完之后 `daily_point_claim.status` 仍是 `claimable`，
没有变成 `claimed`，也没有新增 `daily_grant` 流水。

执行与原始返回（完整版见 `_scratch/raccoon-claim-probe-2026-12-10.json`）：

1. 前置闸门 `checkin raccoon --json` → `signed_today: false`、`expires_on: ""`、`streak: 0`
   —— 今天没有被提前领取，验证有效。

2. `checkin raccoon --claim --json` 原始返回：

   ```json
   {
     "supported": true,
     "auto": false,
     "account": "RaccoonMadison〈132****6609〉",
     "signed_today": false,
     "claimable": false,
     "need_login": true,
     "reward": 300,
     "unit": "积分",
     "source": "https://xiaohuanxiong.com/api/web/office/v3/setting_info",
     "verify_error": "读不到小浣熊积分流水：HTTP 403"
   }
   ```

   `need_login: true` 且 `signed_today` 仍为 `false`，没有 `claimed` —— 按判定口径属于旧路径失效。

3. 补做逐端点探测，排除「其实发过了、只是流水读不到」：

   - `GET /api/web/office/v3/setting_info` → 200，`daily_point_claim`：
     `{"enabled": true, "status": "claimable", "points": 300, "business_date_timestamp": 1796832000000}`
     （业务日 `2026-12-10 00:00:00 +08:00`）。**打完这条 GET 之后状态仍是 claimable**，这是旧路径
     不再发放的直接证据。
   - `GET /api/web/points/v1/balance` → 200，`available_points: 19120`、`daily_points: 1120`。
   - `GET /api/web/auth/v1/user_info` → 200，登录态正常。
   - 登录态 `access_token` 到期时间 `2026-12-25 21:57:08 +08:00`，**未过期**，403 与登录态无关。

4. 副作用记录：claim 之后 `GET /api/web/points/v1/bills` 与 `v2/bills` 一律返回 **HTTP 403**
   （`paging.limit` 取 5 / 20 / 200 结果一致），而同 token 下 balance / user_info / setting_info 全部
   正常 —— 流水接口被单独限流或风控。这意味着 `ci_raccoon` 里「用流水增量判断 got > 0」这条判据
   在当前状态下不可用，改实现时不能再依赖它，应以 `setting_info` 的 `daily_point_claim.status`
   为准。

**待办**：`ci_raccoon` 改判据 —— 读 `daily_point_claim.status`，`claimable` 时不要再打 setting_info
假装领取，直接返回「需用户手动领取」并给出网页入口；`claimed` 时才算今天已完成。

## 安全签到路径研判（2026-12-10 01:15，纯静态，零请求）

客户端截图佐证：首页浮层卡片「今日积分待领取 300 / 今日 24:00 前领取 · 领取后用 7 天 / 领取积分」，
右上角积分 19120，账号在线正常 —— 说明 00:05 那轮 403 只落在 `points/*/bills` 上，**不是封号**。

| 路径 | 有效期 | 人机验证 | 风控风险 | 能否脚本化 |
|---|---|---|---|---|
| 客户端点「领取积分」 | 7 天（截图原文） | 客户端 SDK 内部完成 | 极低，等同正常用户 | 不能，也不该 |
| 网页版登录后点领取 | 当日刷新（官方口径） | 视风控弹阿里云验证 | 低，但必须真人浏览器 | 不能 |
| 脚本 POST `/points/v2/daily-claim` | — | 需 `captcha_param`，脚本拿不到 | 高，已实测触发 403 | 不可行 |

**为什么脚本这条路彻底堵死**：领取要 `POST /v2/daily-claim/prepare` → `POST /v2/daily-claim`，
中间那个 `captcha_param` 是阿里云验证码 2.0 的产物，内含行为轨迹 token，纯 HTTP 伪造不出来。
空串会直接回 `code=100000`，并留下异常请求记录 —— 这不是"难"，是"不可行且有害"。

**推荐姿势**：客户端点一次。每天 300，7 天有效期，天天领即滚成 2100 的池子，比网页版（当日刷新）划算。

**产品侧改造方向**：`ci_raccoon` 只做只读状态（`balance` 1 次 + `setting_info` 1 次，**不要翻 bills**），
`claimable` 就返回 `manual_claim_required`，界面按钮从「领取」改成「打开小浣熊领取」（唤起客户端），
不再发起任何写请求。**注意**：`_raccoon_bills(token, 200)` 会游标翻页（上限 40 页），
是这套代码里最像爬虫的动作，状态查询不该带它。

## 落地记录（2026-12-10 01:45，agsync 任务 raccoon-reminder-only-20261210-014106-0740）

按「只保留提醒」砍掉代领，改动三个点：

1. `agenthub.py` `ci_raccoon` 重写：状态源换成 `setting_info` 的 `daily_point_claim.status`；
   `claim=True` 分支**不再发任何写请求**，只回 `manual_claim: true` + 一句人话；
   `_raccoon_bills` 从该函数彻底移除（连签 `streak` 因此没有数据源，不再返回，前端本来就按
   `!= null` 判断，不会崩）。`expires_on` 改按「业务日 + 7 天」推算。
2. `app.js` `ciActionWord` / `ciAction` 新增 `manual_claim` 分支：按钮「打开客户端领取」→
   `openClient('raccoon')`，不弹确认、不发请求；已领则显示禁用的「今天已领完」。
3. `app.js` `claimAllCheckin` 的 `pick` 排除 `manual_claim`：一键签到不再把小浣熊列进去
   （列进去只会骗一次确认，然后什么也不发生）。

实测（改后）：`checkin raccoon --json` → `manual_claim: true`、`signed_today: true`、
`expires_on: 2026-12-17`、`claim_status: claimed`，**无 403**（因为不再碰 bills）。

## 上游交叉验证：Magpie 社区（2026-12-10 02:00）

参考实现的出处查清了：**Magpie = `yetone/magpie`**（47k star，官网 usemagpie.ai），
插件仓库 `magpie-community/plugins`，小浣熊插件在 `packages/raccoon/index.mjs`。

**它也早就放弃了自动领取**，注释原文：

```js
// From 2026-12-09 Raccoon no longer grants them on its own: the
// user presses 「领取积分」 in the day's popup or 「每日积分领取」 under
// 资源用量 › 积分明细, before 24:00 Beijing time. The press is
// POST /api/web/points/v2/daily-claim/prepare, then an Aliyun captcha, then
// POST /api/web/points/v2/daily-claim with the claim token and the
// captcha's answer (captcha_param), as client 1.3.0 does it.
// A claim needs a human to answer that captcha, so the plugin never claims:
// it says the credits wait, and where.
```

三处独立结论一致（我们实测、Magpie 注释、服务端 `daily_point_claim` 字段），这条改动可以定案。

**从 Magpie 补到的两条实用信息**：

1. 网页版入口的精确路径是「资源用量 › 积分明细 › 每日积分领取」，网址
   `https://xiaohuanxiong.com/work`。这比首页浮层卡片可靠——卡片只在当天首次打开时弹，
   关掉就找不回来了；积分明细里那个入口一直都在。
2. 插件里还有一条**仍会自动发**的接口：`POST /api/web/desktop/v1/login/points/grant`
   （桌面端新手奖励，一次性，不属于每日签到）。我们没做，也不值得做。

**⚠ 需要修正此前的一个归因**：本文开头写「随后 points/*/bills 被限流成 403——那是脚本行为
招来的风控」。Magpie issue #520 的记录是 `/points/v1/balance` 对第三方调用**本来就会 403**
（连厂商自己的网页也遇到过），插件因此改成从 `setting_info` 兜底读余额。
所以更准确的说法是：**这类积分接口对非客户端请求本来就不稳定**，我 00:05-00:06 的密集请求
可能加重了它，但不足以单凭一次 403 判定账号被风控。账号健康度以 `balance` / `user_info` /
`setting_info` 三条能否正常返回为准——当时三条全 200。

**相关 issue 索引**（监控用）：#2211（每日领取改手动）、#520（balance 403）、
#1809（setting_info 返回成功不能证明已签）。
