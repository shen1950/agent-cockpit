//! 中转站（relay station）的每日签到与额度读数。
//!
//! 为什么单开一层：现在跑得最多的一类「AI 额度」不是厂商直营订阅，而是**别人架的中转站**
//! （Sub2API / New API / One API 这几个开源网关）。它们有共同的形态，但又各自改过：
//!   - 同一份 Sub2API，三个站三个签到路径（2026-12-12 实测，见 FRAMEWORKS）；
//!   - 鉴权清一色 `Authorization: Bearer <access_token>`，**不认 Cookie**
//!     （拿 cookie 打过去只回 "Authorization header is required"）；
//!   - token 存在站点自己的 `localStorage.auth_token` 里，不是 httpOnly cookie，
//!     所以驾驶舱的「共享会话罐」读 cookie 那条路在这里拿不到东西——必须由用户
//!     粘一次，或者从会话窗口的 localStorage 里读。
//!
//! 分工：
//!   - 这一层只管**协议**：给「框架 + 站点根地址 + token」，返回归一化后的状态/领取结果；
//!   - 存哪儿、什么时候跑、算不算今天已完成，交给调用方（plans / checkin）。
//!
//! 两条硬规矩（和 plans.rs 的口径一致）：
//!   ① **读不到不许当成 0**：网络/鉴权失败原样报出来，绝不返回「今天已签」或「剩 0」。
//!   ② **领完必须回读**：厂商的领取响应各家形状不同、失败也常回 200，
//!      只有状态接口改口说「今天有了」才算领到（`_ci_confirm` 那套的同一个理由）。

use serde_json::{json, Value};
use std::time::Duration;

const UA: &str = "agent-cockpit/2.0";
const TIMEOUT: Duration = Duration::from_secs(20);

/// 一个框架 = 一套签到接口形态。
///
/// `status_path` / `claim_path` 都是相对站点根地址的路径；`{month}` 会被替换成
/// `YYYY-MM`（有的站拿它翻日历，有的站不认参数、纯当摆设）。
///
/// `claim_path` 为空 = 这个框架**没有独立的状态查询接口**，签到只能靠
/// 「POST 一次看返回」+ 「回读别的接口」判断（AnyRouter 的 sign_in 就是这种）。
pub struct Framework {
    pub id: &'static str,
    pub label: &'static str,
    pub note: &'static str,
    /// 站内哪个页面能签到（给「登录会话」按钮导航用）
    pub page: &'static str,
    pub status_method: &'static str,
    pub status_path: &'static str,
    pub claim_method: &'static str,
    pub claim_path: &'static str,
    /// New API 系有些部署还要 `New-Api-User: <用户ID>`
    pub user_header: bool,
    pub unit: &'static str,
    /// 常见的别名（用户可能自己搜到这个名字）。探测时也算命中。
    pub aliases: &'static [&'static str],
}

/// 已知的接口形态。
///
/// 这张表是**探测用的**，不是让人挑的：界面默认「自动识别」，
/// 认出来就直接用；实在认不出才展开让她手选（所以列表要全，不能只列两三个）。
///
/// 来源与实测（2026-12-12 ~ 12-13）：
///   - Sub2API 三套：三个真站各自实测，路径见下面注释；
///   - New API / One API：new-api 源码 `selfRoute.POST("/checkin", ...)`；
///   - sign_in 变体：部分 fork 把签到改成 `POST /api/user/sign_in`，
///     响应 `{"success":true,"message":"签到成功,获得 $25 额度"}`（**连 data 都没有**），
///     且没有状态查询接口 —— AnyRouter 旧版就是这套；
///   - clock_in 变体：另一批 fork 用 `/api/user/clock_in`。
pub const FRAMEWORKS: &[Framework] = &[
    // OmniAi（sub.omniai.cc, Sub2API 0.2.18）装了一个自建签到插件页 /checkin/，
    // 走的是自己的一对接口，不在 /api/v1 下。金额单位是站内余额（美元）。
    Framework {
        id: "sub2api-plugin",
        label: "Sub2API · 签到插件页",
        note: "站内有 /checkin/ 独立页，接口在 /api/checkin（不在 /api/v1 下）",
        page: "/checkin/",
        status_method: "GET",
        status_path: "/api/checkin/status?month={month}",
        claim_method: "POST",
        claim_path: "/api/checkin",
        user_header: false,
        unit: "usd",
        aliases: &[],
    },
    // 星驰API公益站（xingchiapi.com, Sub2API 0.2.27）把签到做进了主应用，
    // 挂在用户路由下，和 New API 的命名一致。
    Framework {
        id: "sub2api-user",
        label: "Sub2API · 用户路由签到",
        note: "签到在 /api/v1/user/checkin，GET 读状态、POST 领取",
        page: "/dashboard",
        status_method: "GET",
        status_path: "/api/v1/user/checkin",
        claim_method: "POST",
        claim_path: "/api/v1/user/checkin",
        user_header: false,
        unit: "usd",
        aliases: &["sub2api"],
    },
    // AI福利站（apifuli.com, Sub2API 0.2.20）把签到并进了「兑换码」模块，
    // 路径是 /api/v1/redeem/checkin，GET 带 month/page 翻记录、POST 才领。
    Framework {
        id: "sub2api-redeem",
        label: "Sub2API · 兑换式签到",
        note: "签到在 /api/v1/redeem/checkin，GET 带 month 翻历史、POST 领取",
        page: "/checkin",
        status_method: "GET",
        status_path: "/api/v1/redeem/checkin?month={month}",
        claim_method: "POST",
        claim_path: "/api/v1/redeem/checkin",
        user_header: false,
        unit: "usd",
        aliases: &[],
    },
    // New API / One API：老牌那一套，包络是 {success, data}，
    // 奖励字段叫 quota_awarded（写错只会让奖励永远记 0，而且不报错）。
    Framework {
        id: "newapi",
        label: "New API / One API",
        note: "签到在 /api/user/checkin；部分部署要 New-Api-User 头",
        page: "/console/personal",
        status_method: "GET",
        status_path: "/api/user/checkin?month={month}",
        claim_method: "POST",
        claim_path: "/api/user/checkin",
        user_header: true,
        unit: "quota",
        aliases: &["oneapi", "one-api", "new-api"],
    },
    // sign_in 变体：部分 fork 把签到改名了，且**没有状态查询接口**——
    // 只能 POST 一次看回包（成功包连 data 都没有，得从 message 里抠金额）。
    Framework {
        id: "sign-in",
        label: "sign_in 变体（AnyRouter 旧版等）",
        note: "POST /api/user/sign_in，没有状态查询接口；返回只有 message",
        page: "/console/personal",
        status_method: "GET",
        status_path: "",
        claim_method: "POST",
        claim_path: "/api/user/sign_in",
        user_header: true,
        unit: "quota",
        aliases: &["anyrouter", "sign_in"],
    },
    // clock_in 变体：另一批 fork 用的路径。
    Framework {
        id: "clock-in",
        label: "clock_in 变体",
        note: "POST /api/user/clock_in，状态在 /api/user/clock_in/status",
        page: "/console/personal",
        status_method: "GET",
        status_path: "/api/user/clock_in/status",
        claim_method: "POST",
        claim_path: "/api/user/clock_in",
        user_header: true,
        unit: "quota",
        aliases: &["clock_in"],
    },
    // 自建领取页（openminds.one，Sub2API 0.2.29，2026-12-14 实测）：
    // 站方在 `/claim/` 放了一个**独立部署的 HTML 页**（不在主站 SPA 里），
    // 菜单项注册在 `settings/public.custom_menu_items`：
    //   {"id":"claim","label":"每日领取","url":"https://openminds.one/claim/"}
    // 接口是**相对路径** `api/<p>`，即 `/claim/api/status` 与 `/claim/api/daily`。
    //
    // ⚠ 这套和前六套有三点不同，缺一个都会读错：
    //   ① **不是「每天发固定额」，是「补满到目标值」**：昨天剩 $198.97、目标 $200，
    //      今天只补 $3.00。所以「今天实领」是 `claimed_amount`（$3.00），
    //      不是 `target_usd`（$200）—— 拿目标额当签到所得会把金额记成 60 倍。
    //   ② **包络是裸对象** `{"error":"请先登录"}` / `{"balance":...}`，没有 `code`/`data`，
    //      `normalized()` 的 `data.xxx` 路径一个都取不到，必须走专门的分支。
    //   ③ **探测必须认 Content-Type**：另三个已跑通的站把 `/claim/api/status` 这类
    //      未知路径交给 SPA 兜底，回 **200 text/html**；只看状态码会把它们全误判成这套。
    //      实测：openminds 回 401 + application/json，另三站回 200 + text/html。
    Framework {
        id: "claim-page",
        label: "自建领取页（/claim/）",
        note: "独立页 /claim/，接口 /claim/api/status + /claim/api/daily；每日补满到目标额",
        page: "/claim/",
        status_method: "GET",
        status_path: "/claim/api/status",
        claim_method: "POST",
        claim_path: "/claim/api/daily",
        user_header: false,
        unit: "usd",
        aliases: &["claim", "claimpage", "custom-claim"],
    },
];

/// 探测时怎么算「这个路径存在」：
/// 200 必须是 JSON（SPA 兜底会回 200 text/html）；401/403 说明路由在、要登录。
fn route_hit(code: u16, json_ct: bool) -> bool {
    match code {
        200 => json_ct,
        400 | 401 | 403 => true,
        _ => false,
    }
}

/// 没有独立状态接口的框架：签到结果只能靠 POST 回包判断。
pub fn framework_without_status(f: &Framework) -> bool {
    f.status_path.is_empty()
}

pub fn framework(id: &str) -> Option<&'static Framework> {
    let key = id.trim().to_lowercase();
    FRAMEWORKS.iter().find(|f| {
        f.id == key
            || f.aliases.iter().any(|a| *a == key)
    })
}

pub fn framework_ids() -> Vec<&'static str> {
    FRAMEWORKS.iter().map(|f| f.id).collect()
}

/// 给界面用的预设表：登记套餐时可选。
pub fn presets() -> Value {
    json!(FRAMEWORKS
        .iter()
        .map(|f| json!({
            "id": f.id, "label": f.label, "note": f.note,
            "page": f.page, "unit": f.unit,
            "status": format!("{} {}", f.status_method, f.status_path),
            "claim": format!("{} {}", f.claim_method, f.claim_path),
        }))
        .collect::<Vec<_>>())
}

fn trim_base(base: &str) -> String {
    let b = base.trim().trim_end_matches('/');
    b.to_string()
}

fn url_for(base: &str, path: &str, month: &str) -> String {
    let base = trim_base(base);
    let m = if month.len() == 7 && month.as_bytes()[4] == b'-' {
        month.to_string()
    } else {
        chrono::Local::now().format("%Y-%m").to_string()
    };
    format!("{base}{}", path.replace("{month}", &m))
}

/// 点路径取值：`data.status.checked_in` 这种。和 plans.rs 的 `dig` 同一套写法。
fn dig<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    let path = path.trim();
    if path.is_empty() {
        return Some(v);
    }
    let mut cur = v;
    for raw in path.split('.') {
        let mut key = raw;
        let mut idx: Option<usize> = None;
        if let Some(p) = raw.find('[') {
            key = &raw[..p];
            idx = raw[p + 1..].trim_end_matches(']').parse().ok();
        }
        if !key.is_empty() {
            cur = cur.get(key)?;
        }
        if let Some(i) = idx {
            cur = cur.get(i)?;
        }
    }
    Some(cur)
}

fn num_at(v: &Value, path: &str) -> Option<f64> {
    match dig(v, path)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn bool_at(v: &Value, path: &str) -> Option<bool> {
    match dig(v, path)? {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => Some(n.as_i64().unwrap_or(0) != 0),
        Value::String(s) => match s.trim() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn text_at(v: &Value, path: &str) -> String {
    dig(v, path)
        .map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string()))
        .unwrap_or_default()
}

/// 业务码：HTTP 200 也可能是 `{"code":"UNAUTHORIZED"}` 或 `{"code":401}`，
/// 不认这一层就会把一条错误当成「今天还没签」。sub2api 认 code==0，
/// New API 认 success==true。
fn envelope_error(fw: &Framework, body: &Value) -> Option<String> {
    // claim-page：裸对象，没有 code / success 这一层，错误只放在 `error` 字段里。
    // 它 200 的包没有 `error`，所以「有 error 就一定是失败」，不靠状态码区分。
    if fw.id == "claim-page" {
        let e = body["error"].as_str().unwrap_or("").trim();
        if e.is_empty() {
            return None;
        }
        return Some(if e.contains("登录") { format!("{e}（登录态失效，重新登录一次）") } else { e.to_string() });
    }
    if fw.id == "newapi" {
        if let Some(ok) = body["success"].as_bool() {
            if !ok {
                let msg = body["message"].as_str().unwrap_or("未说明原因");
                return Some(msg.to_string());
            }
        }
        return None;
    }
    // sub2api 系：code 是数字 0 或字符串 "UNAUTHORIZED"
    match body.get("code") {
        Some(Value::Number(n)) if n.as_i64() == Some(0) => None,
        Some(Value::String(s)) => Some(
            if s == "UNAUTHORIZED" { "登录态失效（token 过期或没填）".to_string() } else { s.clone() },
        ),
        Some(Value::Number(n)) => {
            let msg = body["message"].as_str().unwrap_or("未说明原因");
            Some(format!("接口回 code={}：{msg}", n.as_i64().unwrap_or(-1)))
        }
        None => None, // 有的站直接返回裸对象
        _ => None,
    }
}

/// 从 JSON 错误响应里取 (原因, 业务码)。
///
/// Sub2API 把区域限制放在**嵌套**的 `error.code` / `error.message` 里：
/// `{"error":{"code":"region_unavailable","message":"Our services are currently unavailable in your region."}}`
/// 原来只认顶层 `message`/`msg`/`error.as_str()`，嵌套对象取不到 → 403 的说明整段丢掉，
/// 只剩「HTTP 403：…（登录态失效）」，把随机区域拦截误报成令牌失效（2026-12-22）。
fn error_detail(text: &str) -> (String, String) {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return (String::new(), String::new());
    };
    let msg = v["message"]
        .as_str()
        .or_else(|| v["msg"].as_str())
        .or_else(|| v["error"].as_str())
        .or_else(|| v["error"]["message"].as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let code = v["error"]["code"]
        .as_str()
        .or_else(|| v["code"].as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    (msg, code)
}

fn parse_body(
    resp: Result<ureq::Response, ureq::Error>,
    fw: &Framework,
    url: &str,
) -> Result<Value, String> {
    match resp {
        Ok(r) => {
            let text = r.into_string().map_err(|e| format!("读响应失败：{e}"))?;
            serde_json::from_str::<Value>(&text).map_err(|_| {
                let head: String = text.chars().take(80).collect();
                format!("{} 没返回 JSON（{url}）：{head}", fw.label)
            })
        }
        Err(ureq::Error::Status(http_code, r)) => {
            let text = r.into_string().unwrap_or_default();
            let (msg, biz_code) = error_detail(&text);
            // 404 必须带 URL 和一句人话：原来只报「HTTP 404：」，
            // 冒号后面是空的，谁也看不出是哪个接口不存在（2026-12-14 用户截图）。
            // 404 就是「这个站没有这套接口」，和令牌失效完全是两回事。
            Err(match http_code {
                // Cloudflare 偶尔把请求甩到限制区域的边缘节点（实测 10% 请求落在
                // PDX 回 region_unavailable，SEA 同令牌 200）。这是站点边缘抽风，
                // **不是令牌问题**：文案里不能写「登录态失效」，否则上层会清令牌、踢重登。
                401 | 403 if biz_code == "region_unavailable" => format!(
                    "HTTP {http_code} region_unavailable（边缘节点区域受限，可稍后重试）：{msg}"
                ),
                401 | 403 => format!("HTTP {http_code}：{msg}（登录态失效，重新粘一次 token）"),
                404 => format!(
                    "HTTP 404：{url} 这个接口不存在（{}）——该站可能没开签到，或签到在站内自建页面里",
                    if msg.is_empty() { "服务端没给原因" } else { &msg }
                ),
                _ => format!("HTTP {http_code}：{msg}（{url}）"),
            })
        }
        Err(e) => Err(format!("连不上 {url}：{e}")),
    }
}

fn request(
    fw: &Framework,
    method_field: (&str, &str),
    base: &str,
    token: &str,
    user_id: &str,
    month: &str,
) -> Result<Value, String> {
    if token.trim().is_empty() {
        return Err("没填访问令牌（token）：在这个站的 localStorage 里叫 auth_token".into());
    }
    let (m, path) = method_field;
    let url = url_for(base, path, month);
    let agent = crate::httpclient::agent(TIMEOUT);
    let mut req = if m == "POST" { agent.post(&url) } else { agent.get(&url) };
    req = req
        .timeout(TIMEOUT)
        .set("User-Agent", UA)
        .set("Accept", "application/json")
        .set("Authorization", &format!("Bearer {}", token.trim()));
    if fw.user_header && !user_id.trim().is_empty() {
        req = req.set("New-Api-User", user_id.trim());
    }
    let resp = if m == "POST" { req.send_bytes(&[]) } else { req.call() };
    let body = parse_body(resp, fw, &url)?;
    if let Some(e) = envelope_error(fw, &body) {
        return Err(e);
    }
    Ok(body)
}

/// 归一化后的状态：
/// ```json
/// { "ok": true, "framework": "sub2api-user", "enabled": true,
///   "signed_today": false, "claimable": true, "amount": 10.0,
///   "streak": 3, "total": 120.0, "unit": "usd", "period": "2026-12",
///   "source": "https://…/api/v1/user/checkin" }
/// ```
/// `enabled` 缺失按 true（老站没有这个开关）；`signed_today` 必须明确读出来，
/// 读不到就整条报错——猜一个「已签」会让当天不再重试，猜「未签」会重复领。
pub fn status(fw: &Framework, base: &str, token: &str, user_id: &str, month: &str) -> Value {
    // 没有状态查询接口的框架（sign_in 那种）：只能拿**别的**接口推。
    // New API 系的 /api/user/self 会回用户信息，其中带签到状态字段的版本见过
    // `data.checkin_enabled`；拿不到就明说「这个站没有状态接口」，
    // 不能瞎猜成「今天没签」（猜错会让自动签到重复发、或当天再也不试）。
    if fw.status_path.is_empty() {
        return status_without_checkin_endpoint(fw, base, token, user_id, month);
    }
    // 签到状态查询是幂等 GET：撞上边缘节点 region_unavailable（实测约 1/10 请求
    // 落在被限制的 CF 边缘）就换一次连接重试。同一秒里重试大概率落到正常节点；
    // 不重试的话偶发 403 会直接把「今天能不能签到」整条判死。
    const EDGE_TRIES: u32 = 4;
    let mut last_err = String::new();
    for attempt in 0..EDGE_TRIES {
        match request(fw, (fw.status_method, fw.status_path), base, token, user_id, month) {
            Ok(body) => return normalized(fw, &body, base, month),
            Err(e) if e.contains("region_unavailable") && attempt + 1 < EDGE_TRIES => {
                last_err = e;
                std::thread::sleep(Duration::from_millis(300 * u64::from(attempt + 1)));
            }
            Err(e) => return json!({ "ok": false, "error": e }),
        }
    }
    json!({
        "ok": false,
        "error": format!("{last_err}（边缘受限重试 {EDGE_TRIES} 次仍未通过）"),
    })
}

/// 没有独立签到状态接口时的退路：读用户信息，能推出状态就推，推不出就如实说。
fn status_without_checkin_endpoint(
    fw: &Framework,
    base: &str,
    token: &str,
    user_id: &str,
    month: &str,
) -> Value {
    let body = match request(
        fw,
        ("GET", "/api/user/self"),
        base,
        token,
        user_id,
        month,
    ) {
        Ok(b) => b,
        Err(e) => {
            return json!({
                "ok": false,
                "error": format!("{} 没有签到状态查询接口，且读不到用户信息：{e}", fw.label),
            })
        }
    };
    let enabled = bool_at(&body, "data.checkin_enabled");
    let signed = bool_at(&body, "data.checked_in_today")
        .or_else(|| bool_at(&body, "data.stats.checked_in_today"));
    match signed {
        Some(signed) => {
            let enabled = enabled.unwrap_or(true);
            json!({
                "ok": true, "framework": fw.id, "enabled": enabled,
                "signed_today": signed, "claimable": enabled && !signed,
                "amount": num_at(&body, "data.quota_awarded"),
                "streak": num_at(&body, "data.stats.checkin_count"),
                "total": num_at(&body, "data.stats.total_quota"),
                "unit": fw.unit,
                "period": month.to_string(),
                "source": url_for(base, "/api/user/self", month),
                "note": "这个站没有独立的签到状态接口，状态是从用户信息里推的",
            })
        }
        None => json!({
            "ok": false,
            "error": format!(
                "{} 没有签到状态查询接口，也推不出今天签没签。可以试着签一次（服务端幂等，签过了会回「今日已签到」）",
                fw.label
            ),
            "framework": fw.id,
        }),
    }
}

fn normalized(fw: &Framework, body: &Value, base: &str, month: &str) -> Value {
    let source = url_for(base, fw.status_path, month);
    let (signed, amount, streak, total, enabled) = match fw.id {
        // {code:0, data:{enabled, checked_in, amount, streak, month_count, month_total}}
        "sub2api-plugin" => (
            bool_at(body, "data.checked_in"),
            num_at(body, "data.amount"),
            num_at(body, "data.streak"),
            num_at(body, "data.month_total"),
            bool_at(body, "data.enabled"),
        ),
        // {code:0, data:{enabled, claimed_today, amount, total_count, total_amount}}
        "sub2api-user" => (
            bool_at(body, "data.claimed_today"),
            num_at(body, "data.amount"),
            num_at(body, "data.streak"),
            num_at(body, "data.total_amount"),
            bool_at(body, "data.enabled"),
        ),
        // {code:0, data:{enabled, checked_in, reward, streak_day, date}}
        "sub2api-redeem" => (
            bool_at(body, "data.checked_in"),
            num_at(body, "data.reward"),
            num_at(body, "data.streak_day"),
            num_at(body, "data.total_reward"),
            bool_at(body, "data.enabled"),
        ),
        // 自建领取页：裸对象，无 code/data 包络。
        //   {enabled, claimed_today, available, claimed_amount, target_usd,
        //    balance, bonus_left, rewards:{count,usd}, days_done, ...}
        // 金额口径见 FRAMEWORKS 里 claim-page 的注释①：实领 = claimed_amount。
        "claim-page" => (
            bool_at(body, "claimed_today"),
            num_at(body, "claimed_amount"),
            num_at(body, "days_done"),
            num_at(body, "target_usd"),
            bool_at(body, "enabled"),
        ),
        // {success:true, data:{stats:{checked_in_today, total_quota}, ...}}
        _ => (
            bool_at(body, "data.stats.checked_in_today"),
            num_at(body, "data.stats.today_quota")
                .or_else(|| num_at(body, "data.quota_awarded")),
            num_at(body, "data.stats.checkin_count"),
            num_at(body, "data.stats.total_quota"),
            bool_at(body, "data.checkin_enabled").or(Some(true)),
        ),
    };
    let Some(signed) = signed else {
        return json!({
            "ok": false,
            "error": format!("{} 的状态里读不到「今天签没签」这一项，先核对该站版本", fw.label),
            "source": source,
        });
    };
    let enabled = enabled.unwrap_or(true);
    // claim-page 多一条「今天可领」的下限：页面写的是
    //   canClaim = enabled && !claimed_today && available >= 0.01
    // 余额已满（available≈0）时按钮也是灰的（「用掉一些再来领」）。
    // 不带上这条，就会出现「明明显示可领却领不到」——余额满了还去 POST 一次。
    let available = num_at(body, "available");
    let claimable = if fw.id == "claim-page" {
        enabled && !signed && available.unwrap_or(0.0) >= 0.01
    } else {
        enabled && !signed
    };
    // 补满式签到（claim-page）要把「额度构成」整份带出去，界面才能像站方页面那样
    // 画出「每日额度剩余 / 今天可领 / 永久额度」三段，并说清「满了」还是「还能领」。
    // 别的框架没有这些字段，带出去也是 null，界面按 null 不画。
    let topup = if fw.id == "claim-page" {
        json!({
            "mode": "topup",                       // 补满式：领到 target_usd 为止，不累积
            "target_usd": num_at(body, "target_usd"),
            "available": available,
            "claimed_amount": num_at(body, "claimed_amount"),
            "prev_amount": num_at(body, "prev_amount"),
            "balance": num_at(body, "balance"),
            "bonus_left": num_at(body, "bonus_left"),
            "used_today": num_at(body, "used_today"),
            "cap_usd": num_at(body, "cap_usd"),
            "days_done": num_at(body, "days_done"),
            "need_days": num_at(body, "need_days"),
            "next_usd": num_at(body, "next_usd"),
            "rewards": {
                "count": body["rewards"]["count"].as_i64(),
                "usd": num_at(body, "rewards.usd"),
            },
            "invite_enabled": body["invite"]["enabled"].as_bool(),
            "invite_usd": num_at(body, "invite.usd"),
            // 满了 = 今天可领不足一分钱。界面据此显示「余额已满」，
            // **不去 POST**（老师 2026-12-15：满了就该说满了，别一味尝试签到）。
            "is_full": enabled && !signed && available.unwrap_or(0.0) < 0.01,
        })
    } else {
        Value::Null
    };
    json!({
        "ok": true,
        "framework": fw.id,
        "enabled": enabled,
        "signed_today": signed,
        "claimable": claimable,
        "amount": amount,
        "streak": streak,
        "total": total,
        "unit": fw.unit,
        "period": if month.len() == 7 { month.to_string() } else { chrono::Local::now().format("%Y-%m").to_string() },
        "source": source,
        "topup": topup,
    })
}

/// 领一次。**只有真领到才返回 claimed:true**；服务端说「今天已签」也当成成功
/// （`already:true`），因为今天这份确实已经在手上了。
/// 用 refresh_token 换一把新的 access_token。
///
/// 返回 `(新 access_token, 新 refresh_token)`；服务端不返回新的 refresh_token 时
/// 第二个是空串，调用方保留原来那把。
///
/// 这一步是「登录着却读不了额度」的解药：Sub2API / New API 系的 access_token
/// 时效很短（带 token_expires_at），过期后必须用 refresh_token 换。
pub fn refresh_token(
    fw: &Framework,
    base: &str,
    refresh: &str,
) -> Result<(String, String), String> {
    if refresh.trim().is_empty() {
        return Err("这个站没有提供刷新令牌，只能重新登录一次".into());
    }
    let base = trim_base(base);
    // Sub2API 系挂在 /api/v1 下；New API / One API 系是 /api 下。
    //
    // ⚠ 这里必须把「路径不存在(404)」和「令牌无效(401/403)」分开报：
    // 原来两个都 continue 到下一个路径，结果 /api/v1 回了 401（说明路径对、
    // 只是 refresh token 无效），却继续去试 /api/auth 拿到 404，最后把
    // 「404」当结论报给用户——她看到的「刷新接口没响应：HTTP 404」就是这么来的。
    // 正确做法：401/403 说明路径找对了，直接按「令牌失效」报，不再试别的路径。
    let mut not_found: Vec<String> = Vec::new();
    let mut auth_err: Option<String> = None;
    for path in ["/api/v1/auth/refresh", "/api/auth/refresh"] {
        let url = format!("{base}{path}");
        let agent = crate::httpclient::agent(TIMEOUT);
        let resp = agent
            .post(&url)
            .timeout(TIMEOUT)
            .set("User-Agent", UA)
            .set("Accept", "application/json")
            .set("Content-Type", "application/json")
            .send_json(json!({ "refresh_token": refresh.trim() }));
        let text = match resp {
            Ok(r) => r.into_string().unwrap_or_default(),
            Err(ureq::Error::Status(code, r)) => {
                let body = r.into_string().unwrap_or_default();
                let msg = serde_json::from_str::<Value>(&body)
                    .ok()
                    .and_then(|v| v["message"].as_str().map(str::to_string))
                    .unwrap_or_default();
                if matches!(code, 401 | 403) {
                    // 路径对、令牌不管用 —— 这就是结论，别再往下试
                    auth_err = Some(if msg.is_empty() {
                        format!("刷新令牌已失效（HTTP {code}），请重新登录一次")
                    } else {
                        format!("刷新令牌已失效：{msg}（请重新登录一次）")
                    });
                    break;
                }
                if code == 404 || code == 405 {
                    not_found.push(format!("{path} → {code}"));
                    continue;
                }
                auth_err = Some(format!("刷新接口出错（HTTP {code}）{msg}"));
                break;
            }
            Err(e) => {
                return Err(format!("连不上刷新接口：{e}"));
            }
        };
        let v: Value = serde_json::from_str(&text).map_err(|_| {
            format!("刷新接口没返回 JSON：{}", text.chars().take(60).collect::<String>())
        })?;
        // 业务层失败（code != 0 / success == false）
        if let Some(code) = v.get("code") {
            let ok_code = matches!(code, Value::Number(n) if n.as_i64() == Some(0))
                || matches!(code, Value::String(s) if s == "OK" || s == "0");
            if !ok_code {
                let msg = v["message"].as_str().unwrap_or("未说明原因");
                return Err(format!("刷新令牌已失效：{msg}（请重新登录一次）"));
            }
        }
        if v["success"].as_bool() == Some(false) {
            let msg = v["message"].as_str().unwrap_or("未说明原因");
            return Err(format!("刷新失败：{msg}"));
        }
        let d = &v["data"];
        let access = d["access_token"].as_str().unwrap_or("").trim().to_string();
        if access.is_empty() {
            return Err("刷新接口没返回新的访问令牌".into());
        }
        let new_refresh = d["refresh_token"].as_str().unwrap_or("").trim().to_string();
        return Ok((access, new_refresh));
    }
    if let Some(e) = auth_err {
        return Err(e);
    }
    Err(format!(
        "这个站没有刷新接口（{}），只能重新登录一次",
        not_found.join("、")
    ))
}

pub fn claim(fw: &Framework, base: &str, token: &str, user_id: &str) -> Value {
    let month = chrono::Local::now().format("%Y-%m").to_string();
    let body = match request(fw, (fw.claim_method, fw.claim_path), base, token, user_id, &month) {
        Ok(b) => b,
        // 409 / 已领过：各家的说法不同，统一认成「今天已签」，不算失败
        Err(e) if e.contains("已签到") || e.contains("已领取") || e.contains("409") => {
            return json!({ "ok": true, "claimed": false, "already": true, "message": "今天这份已经领过了" })
        }
        Err(e) => return json!({ "ok": false, "claimed": false, "error": e }),
    };
    let awarded = match fw.id {
        "sub2api-plugin" => num_at(&body, "data.amount"),
        "sub2api-user" => num_at(&body, "data.amount")
            .or_else(|| num_at(&body, "data.reward")),
        "sub2api-redeem" => num_at(&body, "data.reward"),
        // claim-page：成功回 `{"amount": 3.0}`（页面读 `r.amount` 后显示「已到账 $3.00」）。
        // 裸对象，没有 data 包络，也不带 message。
        "claim-page" => num_at(&body, "amount"),
        _ => num_at(&body, "data.quota_awarded"),
    };
    let already = text_at(&body, "reason") == "CHECKIN_ALREADY_CLAIMED"
        || text_at(&body, "code") == "CHECKIN_ALREADY_CLAIMED"
        || body["message"].as_str().is_some_and(|m| m.contains("已签到") || m.contains("已领取"));
    if already {
        return json!({ "ok": true, "claimed": false, "already": true, "message": "今天这份已经领过了" });
    }
    // sign_in 变体：成功包只有 message，没有 data —— 「签到成功,获得 $25 额度」。
    // 金额要从 message 里抠出来；抠不出也要报成功（服务端说成功了就是成功了），
    // 只是金额显示不出来。
    let msg = body["message"].as_str().unwrap_or("").trim().to_string();
    let awarded = awarded.or_else(|| amount_from_message(&msg));
    let ok = body["success"].as_bool().unwrap_or(true)
        && (fw.status_path.is_empty() || !msg.contains("失败") && !msg.contains("错误"));
    if !ok {
        return json!({
            "ok": false, "claimed": false,
            "error": if msg.is_empty() { "服务端没给原因".to_string() } else { msg },
        });
    }
    json!({
        "ok": true, "claimed": true, "already": false,
        "amount": awarded, "unit": fw.unit,
        "message": if awarded.is_some() {
            format!("领到 {}", awarded.map(|a| format!("{a}")).unwrap_or_default())
        } else if msg.is_empty() {
            "已签到".to_string()
        } else {
            msg
        },
    })
}

/// 从「签到成功,获得 $25 额度」这类话里把金额抠出来。
///
/// 只认「数字紧跟在 $ 或数字货币符号后面」这种明确写法，
/// 免得把「连续 25 天」里的 25 当成额度金额记进去。
fn amount_from_message(msg: &str) -> Option<f64> {
    if msg.is_empty() {
        return None;
    }
    let mut best: Option<f64> = None;
    let bytes: Vec<char> = msg.chars().collect();
    for i in 0..bytes.len() {
        if bytes[i] == '$' || bytes[i] == '¥' || bytes[i] == '￥' {
            let mut j = i + 1;
            let mut num = String::new();
            while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == '.') {
                num.push(bytes[j]);
                j += 1;
            }
            if let Ok(v) = num.parse::<f64>() {
                if v > 0.0 {
                    best = Some(v);
                }
            }
        }
    }
    best
}

/// 认框架：拿站点根地址挨个试状态接口，谁不是 404/405 就是谁。
///
/// 只认「路径存在」这件事（401 也算存在——说明路径对、只是没登录），
/// **不认内容**：这里没有 token，读不出真实状态，不该假装能。
pub fn detect(base: &str) -> Value {
    let base = trim_base(base);
    if base.is_empty() {
        return json!({ "ok": false, "error": "先填站点地址（例：https://your-site.com）" });
    }
    if !base.starts_with("https://") {
        return json!({ "ok": false, "error": "站点地址要用 https://" });
    }
    let agent = crate::httpclient::agent(Duration::from_secs(12));
    let month = chrono::Local::now().format("%Y-%m").to_string();
    let mut tried: Vec<Value> = Vec::new();
    for fw in FRAMEWORKS {
        // 没有状态查询接口的框架（sign_in 那种）只能拿领取路径去探——
        // 对它 GET 领取路径通常会回 405/404，探不出来，只能靠「这个站到底认哪套」
        // 的旁证（见下方探测 /api/status 那一步）。
        let probe_path = if fw.status_path.is_empty() {
            fw.claim_path
        } else {
            fw.status_path
        };
        let url = url_for(&base, probe_path, &month);
        let resp = agent
            .get(&url)
            .timeout(Duration::from_secs(12))
            .set("User-Agent", UA)
            .set("Accept", "application/json")
            .call();
        let code = match &resp {
            Ok(r) => r.status(),
            Err(ureq::Error::Status(c, _)) => *c,
            Err(_) => 0,
        };
        // ⚠ **200 不等于「路由在」**：这些站都是 SPA，未知路径会交给前端兜底，
        // 回一个 **200 text/html** 的首页。实测（2026-12-14）：
        //   apifuli / sub.omniai.cc / xingchiapi 的 `/claim/api/status` 全是 200 text/html，
        //   openminds 的正确路径是 401 application/json。
        // 只看状态码会把已跑通的三个站全误判成 claim-page。所以 200 额外要求 JSON。
        // 401/403 明确说明「路由在、要登录」，不受影响。
        let json_ct = match &resp {
            Ok(r) => r
                .header("Content-Type")
                .unwrap_or("")
                .to_ascii_lowercase()
                .contains("json"),
            Err(ureq::Error::Status(_, r)) => r
                .header("Content-Type")
                .unwrap_or("")
                .to_ascii_lowercase()
                .contains("json"),
            Err(_) => false,
        };
        let hit = route_hit(code, json_ct);
        tried.push(json!({
            "framework": fw.id, "label": fw.label, "status": code,
            "json": json_ct, "hit": hit,
        }));
        if hit && !fw.status_path.is_empty() {
            return json!({
                "ok": true, "framework": fw.id, "label": fw.label,
                "base": base, "unit": fw.unit, "page": fw.page,
                "msg": format!("认出是「{}」：{} 回了 HTTP {code}", fw.label, url),
                "tried": tried,
            });
        }
    }
    // 没一个状态接口命中：可能是 sign_in 那种「只有领取口」的 fork。
    // 这时退一步看站点的公开信息，认它是不是 New API 系（那一族才有 sign_in 变体）。
    let is_newapi = probe_newapi_flavors(&agent, &base);
    if is_newapi {
        let fw = framework("sign-in").unwrap();
        return json!({
            "ok": true, "framework": fw.id, "label": fw.label,
            "base": base, "unit": fw.unit, "page": fw.page,
            "msg": format!("认出是「{}」（该站没有状态查询接口，签到结果看领取回包）", fw.label),
            "tried": tried,
        });
    }
    // 已知路径全不中 → 站方自建的领取页（注册在 custom_menu_items 里）。
    // 2026-12-14：openminds 的签到就是这么漏掉的，这里必须补上。
    if let Some((fw_id, path)) = probe_custom_claim(&agent, &base) {
        let url = format!("{base}{path}");
        let resp = agent
            .get(&url)
            .timeout(Duration::from_secs(12))
            .set("User-Agent", UA)
            .set("Accept", "application/json")
            .call();
        let (code, json_ct) = match &resp {
            Ok(r) => (
                r.status(),
                r.header("Content-Type")
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .contains("json"),
            ),
            Err(ureq::Error::Status(c, r)) => (
                *c,
                r.header("Content-Type")
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .contains("json"),
            ),
            Err(_) => (0, false),
        };
        let hit = route_hit(code, json_ct);
        tried.push(json!({
            "framework": fw_id, "label": "自建领取页（custom_menu_items）",
            "status": code, "json": json_ct, "hit": hit, "url": url,
        }));
        if hit {
            let fw = framework(fw_id).unwrap();
            return json!({
                "ok": true, "framework": fw.id, "label": fw.label,
                "base": base, "unit": fw.unit, "page": fw.page,
                "msg": format!(
                    "认出是「{}」：站内自建页 {path} 回了 HTTP {code}（来自 custom_menu_items）",
                    fw.label
                ),
                "tried": tried,
            });
        }
    }
    json!({
        "ok": false,
        "error": format!(
            "已试过 {} 套签到接口都没命中，也没在 custom_menu_items 里找到自建领取页。这个站可能没开签到。",
            FRAMEWORKS.len()
        ),
        "tried": tried,
    })
}

/// 探测是不是 New API / One API 那一族。
///
/// 这一族的公开接口 `/api/status` 会回 `{"success":true,"data":{"version":...}}`，
/// 而其它网关（Sub2API）回的是 `{"code":0,"data":{...}}` 且带 `site_name`。
/// 靠包络形状就能分开，不需要登录。
fn probe_newapi_flavors(agent: &ureq::Agent, base: &str) -> bool {
    for path in ["/api/status", "/api/user/self"] {
        let url = format!("{}{}", base, path);
        let Ok(resp) = agent
            .get(&url)
            .timeout(Duration::from_secs(10))
            .set("User-Agent", UA)
            .set("Accept", "application/json")
            .call()
        else {
            continue;
        };
        let Ok(text) = resp.into_string() else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
        // New API 系：success 字段是布尔；Sub2API 系：code 是数字 0
        if v["success"].is_boolean() {
            return true;
        }
        if v["data"]["version"].is_string() && v["data"]["system_name"].is_string() {
            return true;
        }
    }
    false
}

/// 从 `settings/public.custom_menu_items` 里找站方自建的「领取页」。
///
/// 2026-12-14 的教训（这一条是补出来的）：openminds.one 的签到不在任何已知的
/// `/api/**` 路径下，而在站方自己放在 `/claim/` 的独立页里，菜单项注册成
///   `{"id":"claim","label":"每日领取","url":"https://openminds.one/claim/"}`
/// 当时只试了 6 套已知路径 + 看了 `settings/public` 的**开关名**，就断言「这站没签到」——
/// 开关里确实没有任何 checkin/sign 字段，但签到藏在 `custom_menu_items` 里，
/// 字段看见了却没跟进。**未知站点的自建页面只可能出现在这里，必须查。**
///
/// 返回 `(框架 id, 探测用的路径)`；识别到 `/claim/` 就认成 `claim-page`。
pub fn probe_custom_claim(agent: &ureq::Agent, base: &str) -> Option<(&'static str, String)> {
    let url = format!("{base}/api/v1/settings/public");
    let resp = agent
        .get(&url)
        .timeout(Duration::from_secs(10))
        .set("User-Agent", UA)
        .set("Accept", "application/json")
        .call()
        .ok()?;
    if !resp
        .header("Content-Type")
        .unwrap_or("")
        .to_ascii_lowercase()
        .contains("json")
    {
        return None;
    }
    let text = resp.into_string().ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let items = v["data"]["custom_menu_items"].as_array()?;
    for it in items {
        let link = it["url"].as_str().unwrap_or("");
        let label = it["label"].as_str().unwrap_or("");
        let id = it["id"].as_str().unwrap_or("");
        // 认「领取页」：路径里带 /claim，或 id/标题里有领取|签到。
        // 只认站内链接（相对或同域），不追外链。
        let looks_claim = link.contains("/claim")
            || id.contains("claim")
            || label.contains("领取")
            || label.contains("签到");
        if !looks_claim || link.is_empty() {
            continue;
        }
        let path = if link.starts_with("http") {
            // 同域才认：外链不是本站接口（必须精确同 base 或 base + '/'，不能只比前缀，
            // 否则 https://site.com.evil.com/claim 也能通过 starts_with(base)）
            let prefix = format!("{base}/");
            if link != base && !link.starts_with(&prefix) {
                continue;
            }
            link.strip_prefix(base).unwrap_or("").to_string()
        } else {
            link.to_string()
        };
        let dir = path.trim_end_matches('/');
        if dir.is_empty() {
            continue;
        }
        // 独立页的接口一律是相对路径 `api/status`
        return Some(("claim-page", format!("{dir}/api/status")));
    }
    None
}

/// 带鉴权的裸 GET：不套框架包络，原样返回 JSON。
///
/// 给「读账户余额」这类与签到无关的通用接口用（`/api/v1/auth/me` 等）。
/// 这些接口各站不一定都有，所以调用方要接受"没有"。
pub fn get_json(base: &str, token: &str, path: &str) -> Result<Value, String> {
    if token.trim().is_empty() {
        return Err("没有访问令牌".into());
    }
    let url = format!("{}{}", trim_base(base), path);
    let agent = crate::httpclient::agent(TIMEOUT);
    let resp = agent
        .get(&url)
        .timeout(TIMEOUT)
        .set("User-Agent", UA)
        .set("Accept", "application/json")
        .set("Authorization", &format!("Bearer {}", token.trim()))
        .call();
    let body = match resp {
        Ok(r) => r,
        Err(ureq::Error::Status(code, _)) => {
            return Err(format!("HTTP {code}"));
        }
        Err(e) => return Err(format!("连不上：{e}")),
    };
    let text = body.into_string().map_err(|e| format!("读响应失败：{e}"))?;
    serde_json::from_str::<Value>(&text)
        .map_err(|_| format!("不是 JSON：{}", text.chars().take(60).collect::<String>()))
}

/// 在任意 JSON 里按「字段名优先级」找第一个数值。
///
/// 为什么不写死路径：三个站的返回包络各不相同，而余额字段名在
/// Sub2API 系里稳定叫 `balance`（页面上「余额」就是它）。
/// 按名字递归找，比猜 `data.user.balance` 这种路径稳得多。
pub fn find_number(v: &Value, keys: &[&str]) -> Option<f64> {
    for k in keys {
        if let Some(n) = find_key_number(v, k) {
            return Some(n);
        }
    }
    None
}

fn find_key_number(v: &Value, key: &str) -> Option<f64> {
    match v {
        Value::Object(m) => {
            if let Some(x) = m.get(key) {
                if let Some(n) = x.as_f64() {
                    return Some(n);
                }
                if let Some(t) = x.as_str() {
                    if let Ok(n) = t.trim().parse::<f64>() {
                        return Some(n);
                    }
                }
            }
            for (_, child) in m {
                if let Some(n) = find_key_number(child, key) {
                    return Some(n);
                }
            }
            None
        }
        Value::Array(a) => a.iter().find_map(|c| find_key_number(c, key)),
        _ => None,
    }
}

/// 读账户余额（美元）。读不到不算错——有的站没有这个接口，签到照旧能用。
///
/// 顺序：`/api/v1/auth/me` → `/api/v1/usage/summary` → `/api/v1/user/self`。
pub fn account_balance(base: &str, token: &str) -> Option<(f64, String)> {
    // 字段名按优先级：balance 是「余额」，其余是同义兜底。
    // 不要把 `quota` 放前面：那在 New API 系里是 token 数，不是钱。
    const KEYS: &[&str] = &[
        "balance",
        "balance_usd",
        "remaining_balance",
        "credit_balance",
        "credits",
    ];
    for path in ["/api/v1/auth/me", "/api/v1/usage/summary", "/api/v1/user/self"] {
        if let Ok(v) = get_json(base, token, path) {
            if let Some(n) = find_number(&v, KEYS) {
                return Some((n, path.to_string()));
            }
        }
    }
    None
}

/// 把几个候选接口的真实返回**脱敏后**写进 `~/.agent-cockpit/relay-diag.json`。
///
/// 为什么要有这个：额度字段长什么样不能靠猜（2026-12-14 我把签到所得当成了
/// 账户余额，318/2086 这种数字用户完全看不懂）。驾驶舱有令牌，能拿真返回；
/// 我读这个文件就能按真字段实现，而不是再猜一轮。
///
/// 脱敏规则：超过 80 字的字符串只留长度（令牌/邮箱这类都在其中），
/// 数组只留前 3 个元素，避免把整页数据写下来。
pub fn diagnose(base: &str, token: &str, extra: Option<String>) {
    let mut probes = serde_json::Map::new();
    let mut list: Vec<String> = vec![
        "/api/v1/auth/me".into(),
        "/api/v1/usage/summary".into(),
        "/api/v1/usage/stats".into(),
        "/api/v1/subscriptions".into(),
        "/api/v1/user/self".into(),
    ];
    // 框架自己的签到状态接口也要抓：每个站返回的字段名都不一样
    //（星驰官网写「累计签到 13 次」，我读到的 `streak` 是 0 —— 名字不对就永远是 0，
    //  而且不报错。2026-12-14）。有了真返回才能把字段对上。
    if let Some(p) = extra {
        if !p.is_empty() {
            list.push(p);
        }
    }
    for path in list.iter().map(String::as_str) {
        let rec = match get_json(base, token, path) {
            Ok(v) => json!({ "ok": true, "shape": sanitize(&v, 0) }),
            Err(e) => json!({ "ok": false, "error": e }),
        };
        probes.insert(path.to_string(), rec);
    }
    let host = trim_base(base)
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or("")
        .to_string();
    let path = crate::registry::base_dir().join("relay-diag.json");
    let mut all: Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or_else(|| json!({}));
    if !all.is_object() {
        all = json!({});
    }
    if let Some(o) = all.as_object_mut() {
        o.insert(
            host,
            json!({ "at": chrono::Local::now().to_rfc3339(), "probes": Value::Object(probes) }),
        );
    }
    if let Ok(text) = serde_json::to_string_pretty(&all) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

/// 诊断文件里按字段名脱敏：邮箱/手机号/用户名这类短字符串长度检查挡不住。
fn is_sensitive_key(k: &str) -> bool {
    let l = k.to_ascii_lowercase();
    [
        "token", "secret", "password", "passwd", "email", "phone", "mobile",
        "username", "invite", "apikey", "api_key", "cookie", "session", "jwt",
    ]
    .iter()
    .any(|w| l.contains(w))
}

fn sanitize(v: &Value, depth: usize) -> Value {
    if depth > 6 {
        return json!("…");
    }
    match v {
        Value::String(s) => {
            if s.chars().count() > 80 {
                json!(format!("<str {}字>", s.chars().count()))
            } else {
                Value::String(s.clone())
            }
        }
        Value::Array(a) => {
            let mut out: Vec<Value> = a.iter().take(3).map(|x| sanitize(x, depth + 1)).collect();
            if a.len() > 3 {
                out.push(json!(format!("…共{}项", a.len())));
            }
            Value::Array(out)
        }
        Value::Object(m) => {
            let mut o = serde_json::Map::new();
            for (k, x) in m {
                if is_sensitive_key(k) {
                    o.insert(k.clone(), json!("<redacted>"));
                    continue;
                }
                o.insert(k.clone(), sanitize(x, depth + 1));
            }
            Value::Object(o)
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fw(id: &str) -> &'static Framework {
        framework(id).unwrap()
    }

    #[test]
    fn framework_table_covers_the_three_live_sites() {
        assert!(framework("sub2api-plugin").is_some(), "OmniAi 的插件页");
        assert!(framework("sub2api-user").is_some(), "星驰的用户路由");
        assert!(framework("sub2api-redeem").is_some(), "AI福利站的兑换式");
        assert!(framework("newapi").is_some(), "New API 系");
        assert!(framework("claim-page").is_some(), "openminds 的自建领取页");
        assert!(framework("nope").is_none());
    }

    #[test]
    fn month_placeholder_and_trailing_slash() {
        let f = fw("sub2api-plugin");
        assert_eq!(
            url_for("https://sub.omniai.cc/", f.status_path, "2026-12"),
            "https://sub.omniai.cc/api/checkin/status?month=2026-12"
        );
        // 不给月份就取当月，不会把 {month} 原样发出去
        let u = url_for("https://x.com", fw("sub2api-redeem").status_path, "");
        assert!(!u.contains("{month}"), "{u}");
        assert!(u.contains("month=20"), "{u}");
    }

    #[test]
    fn omniai_plugin_status_normalizes() {
        // 2026-12-12 从 /checkin/calendar.js 的 render(s) 反推的真实字段
        let body = json!({"code": 0, "data": {
            "month": "2026-12", "checked_in": false, "can_checkin": true,
            "enabled": true, "amount": 10, "streak": 3,
            "month_count": 8, "month_total": 80, "base_amount": 10,
            "next_reset_at": "2026-12-13T00:00:00+08:00"
        }});
        let v = normalized(fw("sub2api-plugin"), &body, "https://sub.omniai.cc", "2026-12");
        assert_eq!(v["ok"], true);
        assert_eq!(v["signed_today"], false);
        assert_eq!(v["claimable"], true);
        assert_eq!(v["amount"], 10.0);
        assert_eq!(v["streak"], 3.0);
        assert_eq!(v["total"], 80.0);
        assert_eq!(v["unit"], "usd");
    }

    /// 站方暂停签到（OmniAi 2026-12-24 00:59 实测）：接口仍回 ok，但
    /// `data.enabled=false`、`can_checkin=false`、`checked_in=false`，
    /// 页面当天格写「签到暂时关闭」。不能当成「今日未签 → 可领」。
    #[test]
    fn omniai_paused_status_is_not_claimable() {
        let body = json!({"code": 0, "message": "success", "data": {
            "month": "2026-12", "checked_in": false, "can_checkin": false,
            "enabled": false, "amount": "418.00000000", "balance": "7285.98140600",
            "base_amount": "288.00000000", "streak": 13, "month_count": 16,
            "month_total": "5398.00000000", "tomorrow_amount": "428.00000000"
        }});
        let v = normalized(fw("sub2api-plugin"), &body, "https://sub.omniai.cc", "2026-12");
        assert_eq!(v["ok"], true);
        assert_eq!(v["enabled"], false, "站方关闭签到要如实带出，不能回落成 true");
        assert_eq!(v["signed_today"], false);
        assert_eq!(v["claimable"], false, "暂停时不可领，动作层才不去 POST");
        assert_eq!(v["streak"], 13.0);
        assert_eq!(v["total"], 5398.0);
    }

    #[test]
    fn xingchi_user_route_status_normalizes() {
        // DashboardView 的 UserDashboardCheckin：claimed_today / amount / total_count / total_amount
        let body = json!({"code": 0, "data": {
            "enabled": true, "claimed_today": true, "amount": 300,
            "total_count": 12, "total_amount": 3600
        }});
        let v = normalized(fw("sub2api-user"), &body, "https://xingchiapi.com", "2026-12");
        assert_eq!(v["signed_today"], true);
        assert_eq!(v["claimable"], false, "已签就不能再领");
        assert_eq!(v["amount"], 300.0);
        assert_eq!(v["total"], 3600.0);
    }

    #[test]
    fn apifuli_redeem_status_normalizes() {
        // CheckinView：enabled / checked_in / reward / streak_day
        let body = json!({"code": 0, "data": {
            "enabled": true, "checked_in": false, "reward": 0.5, "streak_day": 7
        }});
        let v = normalized(fw("sub2api-redeem"), &body, "https://apifuli.com", "2026-12");
        assert_eq!(v["signed_today"], false);
        assert_eq!(v["amount"], 0.5);
        assert_eq!(v["streak"], 7.0);
    }

    #[test]
    fn newapi_status_normalizes() {
        let body = json!({"success": true, "data": {
            "stats": {"checked_in_today": false, "total_quota": 5000, "checkin_count": 4}
        }});
        let v = normalized(fw("newapi"), &body, "https://n.com", "2026-12");
        assert_eq!(v["signed_today"], false);
        assert_eq!(v["total"], 5000.0);
        assert_eq!(v["unit"], "quota");
    }

    #[test]
    fn missing_signed_flag_is_an_error_not_a_guess() {
        // 读不到「今天签没签」绝不当成 false：猜 false 会重复领，猜 true 会当天不再试
        let body = json!({"code": 0, "data": {"enabled": true, "amount": 10}});
        let v = normalized(fw("sub2api-user"), &body, "https://x.com", "2026-12");
        assert_eq!(v["ok"], false);
        assert!(v["error"].as_str().unwrap().contains("签没签"));
    }

    #[test]
    fn unauthorized_envelope_is_surfaced() {
        // sub2api 登录失效时 code 是字符串，不是数字
        let body = json!({"code": "UNAUTHORIZED", "message": "Authorization header is required"});
        let e = envelope_error(fw("sub2api-user"), &body).unwrap();
        assert!(e.contains("登录态失效"), "{e}");
        // 成功包络不该报错
        assert!(envelope_error(fw("sub2api-user"), &json!({"code": 0, "data": {}})).is_none());
    }

    /// claim-page（openminds）：裸对象，没有 code / data 包络。
    /// 字段名来自 2026-12-14 抓到的 `/claim/` 页面 JS（load() 里读的 s.xxx）。
    #[test]
    fn claim_page_status_normalizes_bare_object() {
        // 已领：目标 $200、昨天剩 $198.97 → 今天只补 $3.00（补满制，不是固定发放）
        let body = json!({
            "enabled": true, "claimed_today": true, "claimed_amount": 3.0,
            "available": 0.0, "target_usd": 200.0, "balance": 400.0,
            "bonus_left": 0.0, "days_done": 2, "used_today": 0.0,
            "rewards": {"count": 0, "usd": 0}, "invite": {"enabled": true, "usd": 20}
        });
        let v = normalized(fw("claim-page"), &body, "https://openminds.one", "2026-12");
        assert_eq!(v["ok"], true);
        assert_eq!(v["signed_today"], true);
        assert_eq!(v["claimable"], false, "已领就不能再领");
        // ⚠ 金额必须是实领 3.0，不是目标额 200.0 —— 拿 target_usd 当签到所得会记成 60 倍
        assert_eq!(v["amount"], 3.0);
        assert_eq!(v["total"], 200.0, "total 放每日目标额");
        assert_eq!(v["unit"], "usd");
    }

    /// claim-page 的可领判定比别家多一条 `available >= 0.01`：
    /// 余额已满时按钮是灰的（「用掉一些再来领」），此时不能再 POST。
    #[test]
    fn claim_page_not_claimable_when_balance_is_full() {
        let body = json!({
            "enabled": true, "claimed_today": false,
            "available": 0.0, "target_usd": 200.0, "balance": 200.0
        });
        let v = normalized(fw("claim-page"), &body, "https://openminds.one", "2026-12");
        assert_eq!(v["signed_today"], false, "今天还没领");
        assert_eq!(v["claimable"], false, "available=0 时不可领");
    }

    #[test]
    fn claim_page_claimable_when_available() {
        let body = json!({
            "enabled": true, "claimed_today": false,
            "available": 150.0, "target_usd": 200.0, "balance": 50.0
        });
        let v = normalized(fw("claim-page"), &body, "https://openminds.one", "2026-12");
        assert_eq!(v["claimable"], true);
        assert_eq!(v["amount"], Value::Null, "没领过就没有 claimed_amount");
    }

    /// 领取页关闭（enabled=false）时一律不可领。
    #[test]
    fn claim_page_disabled_is_not_claimable() {
        let body = json!({"enabled": false, "claimed_today": false, "available": 100.0});
        let v = normalized(fw("claim-page"), &body, "https://openminds.one", "2026-12");
        assert_eq!(v["claimable"], false);
    }

    /// claim-page 的错误只放在 `error` 字段，且 200 也可能带错。
    #[test]
    fn claim_page_error_envelope() {
        let e = envelope_error(fw("claim-page"), &json!({"error": "请先登录"})).unwrap();
        assert!(e.contains("登录态失效"), "{e}");
        // 正常状态包没有 error 字段，不该报错
        assert!(envelope_error(fw("claim-page"), &json!({"claimed_today": true})).is_none());
    }

    /// 读不到「今天签没签」必须报错，不能猜 —— 这条对 claim-page 同样成立。
    #[test]
    fn claim_page_missing_signed_flag_is_an_error() {
        let v = normalized(
            fw("claim-page"),
            &json!({"enabled": true, "available": 10.0}),
            "https://openminds.one",
            "2026-12",
        );
        assert_eq!(v["ok"], false);
        assert!(v["error"].as_str().unwrap().contains("签没签"));
    }

    #[test]
    fn newapi_failure_envelope_is_surfaced() {
        let body = json!({"success": false, "message": "今日已签到"});
        let e = envelope_error(fw("newapi"), &body).unwrap();
        assert_eq!(e, "今日已签到");
        assert!(envelope_error(fw("newapi"), &json!({"success": true})).is_none());
    }

    #[test]
    fn empty_token_is_refused_before_any_request() {
        let r = status(fw("sub2api-user"), "https://x.com", "  ", "", "2026-12");
        assert_eq!(r["ok"], false);
        assert!(r["error"].as_str().unwrap().contains("令牌"));
    }

    /// 框架别名也要认得：用户在别处看到「one-api」「anyrouter」这些名字，
    /// 填进来也得落到对的框架上。
    #[test]
    fn framework_lookup_accepts_aliases() {
        assert_eq!(framework("one-api").map(|f| f.id), Some("newapi"));
        assert_eq!(framework("ONEAPI").map(|f| f.id), Some("newapi"));
        assert_eq!(framework("anyrouter").map(|f| f.id), Some("sign-in"));
        assert_eq!(framework("  sub2api  ").map(|f| f.id), Some("sub2api-user"));
        assert!(framework("nope").is_none());
    }

    /// 框架表要够全：她要的是"多列几个"，只列两三个不算数。
    #[test]
    fn framework_table_is_broad_enough() {
        // 至少要有：Sub2API 三套 + New API/One API + sign_in + clock_in
        for id in [
            "sub2api-plugin", "sub2api-user", "sub2api-redeem",
            "newapi", "sign-in", "clock-in",
        ] {
            assert!(framework(id).is_some(), "缺框架 {id}");
        }
        assert!(FRAMEWORKS.len() >= 6, "框架表只有 {} 条", FRAMEWORKS.len());
    }

    /// sign_in 那套成功包只有 message（「签到成功,获得 $25 额度」），
    /// 金额要从话里抠出来；抠不出也要算成功。
    #[test]
    fn amount_is_read_from_signin_message() {
        assert_eq!(amount_from_message("签到成功,获得 $25 额度"), Some(25.0));
        assert_eq!(amount_from_message("获得 $10.5 额度"), Some(10.5));
        // 「连续 25 天」里的 25 不是额度，不该被当金额
        assert_eq!(amount_from_message("已连续签到 25 天"), None);
        assert_eq!(amount_from_message("签到成功"), None);
        assert_eq!(amount_from_message(""), None);
    }

    /// 刷新接口的错误归因：401/403 说明**路径找对了、令牌不管用**，
    /// 这是结论，不该继续去试下一个路径、最后把 404 报给用户。
    /// 2026-12-13 现场就是这样：/api/v1/auth/refresh 回 401，
    /// 代码却继续试 /api/auth/refresh 拿到 404，最后她看到「刷新接口没响应：HTTP 404」，
    /// 完全误导——真想说的是「令牌失效，重新登录」。
    /// 刷新接口的错误归因：401/403 说明**路径找对了、令牌不管用**，
    /// 这是结论，不该继续去试下一个路径、最后把 404 报给用户。
    /// 2026-12-13 现场就是这样：/api/v1/auth/refresh 回 401，
    /// 代码却继续试 /api/auth/refresh 拿到 404，最后她看到「刷新接口没响应：HTTP 404」，
    /// 完全误导——真想说的是「令牌失效，重新登录」。
    #[test]
    fn refresh_error_says_token_invalid_not_404() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            // 只服务一次：401 会 break，不会去试第二个路径。
            let (mut sock, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(sock.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
            // 必须把请求头读完、再**把 body 读干净**：只读头就关连接，
            // 内核会对未读数据回 RST，ureq 报「远程主机强迫关闭了连接」
            // 而不是我们的 401（2026-12-13 这条测试就是被这个坑咬的）。
            let mut content_len = 0usize;
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h).unwrap() == 0 || h.trim().is_empty() {
                    break;
                }
                let lower = h.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("content-length:") {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            if content_len > 0 {
                let mut body = vec![0u8; content_len];
                let _ = reader.read_exact(&mut body);
            }
            let (code, reason, body) = if path.contains("/api/v1/") {
                (401, "Unauthorized", r#"{"code":401,"message":"invalid refresh token"}"#)
            } else {
                (404, "Not Found", "404 page not found")
            };
            let resp = format!(
                "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes());
            let _ = sock.flush();
        });

        let base = format!("http://127.0.0.1:{port}");
        let err = refresh_token(fw("sub2api-user"), &base, "bad-refresh").unwrap_err();
        let _ = server.join();

        assert!(
            !err.contains("404"),
            "401 不该被报成 404（那是另一个路径的结果）：{err}"
        );
        assert!(
            err.contains("失效") || err.contains("重新登录"),
            "应当明确说「令牌失效、重新登录」：{err}"
        );
    }

    /// 余额字段查找：必须按名字递归找，而不是猜路径。
    ///
    /// 曾经把签到接口的 `amount` 当余额显示成「318 / 共 2,086 · 剩 15.24%」，
    /// 用户完全看不懂（2026-12-14）——那两个数根本没有"已用/总共"的关系。
    #[test]
    fn balance_is_found_by_name_at_any_depth() {
        assert_eq!(find_number(&json!({"balance": 3973.98}), &["balance"]), Some(3973.98));
        assert_eq!(
            find_number(&json!({"data": {"balance": 200.0}}), &["balance"]),
            Some(200.0)
        );
        assert_eq!(
            find_number(&json!({"data": {"user": {"balance": "50.5"}}}), &["balance"]),
            Some(50.5)
        );
        // 优先级：balance 比 credits 先命中
        assert_eq!(
            find_number(&json!({"credits": 9.0, "balance": 1.5}), &["balance", "credits"]),
            Some(1.5)
        );
        // 找不到就是 None，不许编一个 0 出来
        assert_eq!(find_number(&json!({"foo": 1}), &["balance"]), None);
        assert_eq!(
            find_number(&json!({"items": [{"balance": 7.0}]}), &["balance"]),
            Some(7.0)
        );
    }

    /// 诊断文件脱敏：长字符串只留长度（令牌/邮箱都在其中），数组截断。
    #[test]
    fn diagnose_sanitizer_hides_long_strings_and_sensitive_keys() {
        let v = json!({
            "token": "a".repeat(200),
            "blob": "a".repeat(200),
            "email": "demo@example.com",
            "username": "someone",
            "invite_code": "INV123",
            "items": [1, 2, 3, 4, 5],
            "nested": { "balance": 12.5 }
        });
        let out = sanitize(&v, 0);
        assert_eq!(out["token"], json!("<redacted>"));
        assert!(out["blob"].as_str().unwrap().contains("200"));
        // 短字符串按字段名脱敏：邮箱/用户名/邀请码不能落盘
        assert_eq!(out["email"], json!("<redacted>"));
        assert_eq!(out["username"], json!("<redacted>"));
        assert_eq!(out["invite_code"], json!("<redacted>"));
        assert_eq!(out["items"].as_array().unwrap().len(), 4); // 3 项 + 省略标记
        assert_eq!(out["nested"]["balance"], json!(12.5));
    }

    /// 探测命中规则：200 必须是 JSON（SPA 兜底会回 200 text/html），
    /// 401/403 说明路由在、要登录。
    #[test]
    fn detect_route_hit_requires_json_for_200() {
        assert!(route_hit(200, true));
        assert!(!route_hit(200, false), "200 text/html 是 SPA 兜底，不能算命中");
        assert!(route_hit(401, false));
        assert!(route_hit(403, false));
        assert!(route_hit(400, false));
        assert!(!route_hit(404, true));
        assert!(!route_hit(0, false));
    }

    #[test]
    fn presets_expose_all_frameworks() {
        let p = presets();
        assert_eq!(p.as_array().unwrap().len(), FRAMEWORKS.len());
        assert!(p[0]["status"].as_str().unwrap().starts_with("GET "));
    }

    /// Sub2API 的区域限制错误是嵌套对象，必须把 error.code 和 error.message 抠出来，
    /// 否则 403 会被当成登录失效（2026-12-22 实测 PDX 边缘 403 region_unavailable）。
    #[test]
    fn error_detail_reads_nested_sub2api_error() {
        let text = r#"{"error":{"code":"region_unavailable","message":"Our services are currently unavailable in your region."}}"#;
        let (msg, code) = error_detail(text);
        assert_eq!(code, "region_unavailable");
        assert!(msg.contains("currently unavailable in your region"));
        // 顶层结构保持原样
        let (msg2, code2) = error_detail(r#"{"code":"INVALID_TOKEN","message":"Invalid token"}"#);
        assert_eq!(code2, "INVALID_TOKEN");
        assert_eq!(msg2, "Invalid token");
        // claim-page 的字符串 error
        let (msg3, code3) = error_detail(r#"{"error":"请先登录"}"#);
        assert_eq!(msg3, "请先登录");
        assert_eq!(code3, "");
        // 非 JSON 不 panic
        assert_eq!(error_detail("<html>403</html>"), (String::new(), String::new()));
    }
}
