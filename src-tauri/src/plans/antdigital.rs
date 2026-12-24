//! 蚂蚁 MaaS「Token Plan for Agent」（控制台 maas.antdigital.com）的额度读取。
//!
//! 为什么单开一个模块、不走通用 `map`：
//!   - 一次读取要连问接口：先 `userInfo` 问出租户号，才拼得出 `tenants/{T}/…/packages`；
//!     通用那条只对一个写死的 URL 发一次 GET。
//!   - 信封是 `{ success: <布尔>, data, errorMessage }`——`success` 是布尔值，通用 `map.code`
//!     只认整数业务码（`as_i64`），表达不了「success = false」。
//!   - 未登录是 HTTP 403 + `errorCode:10002`，要翻成用户看得懂的一句话。
//!
//! 登录态只认控制台的会话 Cookie（`authorization`，域 `.antdigital.com`），由 `fetch` 从共享会话罐
//! 取出来传进来；这里只发 GET。**套餐的 API Key 不在这儿读**（`user-tokens` 接口不碰），
//! 台账里只放额度——和 U Plan 不把 apiKey 写进快照是同一条规矩。
//!
//! 接口形态来自控制台前端包的静态分析；未登录的 403 已实测，登录后的返回**还没实测**。
//! 字段与未验证项见 docs/antdigital-token-plan.md。

use chrono::NaiveDateTime;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

/// 台账里存的接口地址：第一步（问租户）的 URL。`fetch` 按 URL 相等认出这一家，
/// 所以预置里的 `source.url` 必须就是它（和 U Plan 同一个办法）。
pub(super) const URL: &str = "https://maas.antdigital.com/onexapi/common/spi/userInfo";
pub(super) const ORIGIN: &str = "https://maas.antdigital.com";
const USER_INFO: &str = "/onexapi/common/spi/userInfo";
const PACKAGES: &str = "/api/v1/tenants/{tenant}/credit/plan/packages";
const OVERVIEW: &str = "/api/v1/tenants/{tenant}/credit/plan/overview";

/// 厂商叫 Credits。台账沿用现有的 `credits`（界面显示「积分」，临期提醒走同一张换算表），
/// 不另造单位：编辑框的单位下拉是固定列表，新单位会让卡片和提醒两处叫法不一样。
pub(super) const UNIT: &str = "credits";

const NOT_SIGNED_IN: &str = "蚂蚁 MaaS 控制台未登录或会话已过期，点「登录会话」在驾驶舱里重登一次";
const NOT_JSON: &str = "蚂蚁 MaaS 未返回订阅数据，请检查控制台登录状态";
/// 未登录时信封里的 errorCode（2026-12-20 实测：HTTP 403 + errorMsg "Forbidden" + 10002）
const FORBIDDEN: i64 = 10002;

pub(super) fn preset() -> Value {
    json!({
        "id": "antdigital", "product": "蚂蚁 MaaS", "name": "Token 套餐（Agent）", "unit": UNIT,
        "homepage": "https://maas.antdigital.com/console/token-plan-agent",
        "hint": "登录态只认控制台的会话 Cookie（authorization）：登记后点卡片上的「登录会话」登录一次，刷新即读。套餐密钥不进台账。",
        "source": { "kind": "web", "method": "get", "url": URL, "headers": "{}" }
    })
}

/// 一次读取的结果（还没 normalize，落盘是 `plans::fetch_antdigital` 的事）。
#[derive(Debug)]
pub(super) struct Reading {
    /// 在用的笔：ACTIVE / EXHAUSTED / PENDING，以及没写状态或状态不认识的笔
    pub current: Vec<Value>,
    /// 厂商还在返回、但已失效的笔（EXPIRED / STOPPED）：留档，不计入余额
    pub dead: Vec<Value>,
    /// 概览接口的读数；只有一笔包都没读到时才会去问（见 `read`）
    pub overview: Option<Value>,
}

/// 一次 GET：带会话 Cookie，拆信封，把各种失败翻成一句话。
/// 请求头和 `fetch` 里那条通用请求保持一致（UA / Accept），租户号只出现在路径里。
///
/// 会话 Cookie 走 `&mut Option<String>` 进出一趟：控制台可能在应答里换发新的
/// `authorization`（旧的同时作废），那就用新的继续问下一跳——不然第二跳就会 403。
/// 换发的新值由调用方存回共享罐，下一次读取也就不用旧的了。
fn get(
    base: &str,
    cookie: &mut Option<String>,
    headers: &BTreeMap<String, String>,
    path: &str,
    timeout_secs: u64,
) -> Result<Value, String> {
    let mut req = ureq::AgentBuilder::new()
        .timeout_connect(crate::httpclient::CONNECT_TIMEOUT)
        .resolver(crate::httpclient::resolve_ipv4_first)
        // 带着会话不跟重定向：别把 Cookie 送到别的源
        .redirects(0)
        .build()
        .get(&format!("{base}{path}"))
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .set("User-Agent", "agent-cockpit/2.0")
        .set("Accept", "application/json");
    for (name, value) in headers {
        req = req.set(name, value);
    }
    if let Some(value) = cookie.as_ref().filter(|c| !c.trim().is_empty()) {
        req = req.set("Cookie", value);
    }
    let resp = match req.call() {
        Ok(resp) => resp,
        Err(ureq::Error::Status(code, resp)) => {
            let text = resp.into_string().unwrap_or_default();
            return Err(http_error(code, &text));
        }
        Err(e) => return Err(format!("连不上：{e}")),
    };
    // 关了重定向之后 3xx 会原样回来（不到 400 不算 Err）
    if (300..400).contains(&resp.status()) {
        return Err(http_error(resp.status(), ""));
    }
    // 应答换发的会话 Cookie：留新的、扔旧的。换发的是别的 Cookie 就不管。
    let mut fresh: Option<String> = None;
    for value in resp.all("set-cookie") {
        let pair = value.split(';').next().unwrap_or("").trim();
        let Some((key, val)) = pair.split_once('=') else { continue };
        if key.trim().eq_ignore_ascii_case("authorization") && !val.trim().is_empty() {
            fresh = Some(val.trim().to_string());
        }
    }
    if let Some(value) = fresh {
        // 换发时整组 Cookie 都要带上（控制台认的一组不止 authorization 一个）
        let mut jar: Vec<String> = Vec::new();
        let mut replaced = false;
        if let Some(old) = cookie.as_ref() {
            for part in old.split(';') {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                let key = part.split('=').next().unwrap_or("").trim();
                if key.eq_ignore_ascii_case("authorization") {
                    jar.push(format!("authorization={value}"));
                    replaced = true;
                } else {
                    jar.push(part.to_string());
                }
            }
        }
        if !replaced {
            jar.push(format!("authorization={value}"));
        }
        *cookie = Some(jar.join("; "));
    }
    envelope(&resp.into_string().map_err(|e| format!("读响应失败：{e}"))?)
}

/// 信封 `{ success, data, errorMessage? }`：`success` 是布尔值。
/// 失败原因依次认 errorMessage / errorMsg / message（前端包里三种拼写都出现过），码在 errorCode / code。
fn envelope(text: &str) -> Result<Value, String> {
    let body: Value = serde_json::from_str(text).map_err(|_| NOT_JSON.to_string())?;
    if body["success"].as_bool() == Some(true) {
        return Ok(body["data"].clone());
    }
    Err(failure(None, Some(&body)))
}

fn failure(status: Option<u16>, body: Option<&Value>) -> String {
    let body = body.filter(|b| b.is_object());
    let code = body.and_then(|b| b["errorCode"].as_i64().or_else(|| b["code"].as_i64()));
    // 未登录的两种长相：HTTP 401 / 403，或者 200 的信封里带 errorCode 10002
    if status.is_some_and(|s| s == 401 || s == 403) || code == Some(FORBIDDEN) {
        return NOT_SIGNED_IN.to_owned();
    }
    let detail = body
        .and_then(|b| ["errorMessage", "errorMsg", "message"].iter().find_map(|k| b[*k].as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut msg = match status {
        Some(code) => format!("蚂蚁 MaaS 接口读取失败（HTTP {code}）"),
        None => "蚂蚁 MaaS 未能返回数据".to_owned(),
    };
    if let Some(detail) = detail {
        msg.push('：');
        msg.push_str(detail);
    }
    if let Some(code) = code {
        msg.push_str(&format!("（errorCode {code}）"));
    }
    msg
}

fn http_error(status: u16, text: &str) -> String {
    if (300..400).contains(&status) {
        return format!("蚂蚁 MaaS 接口发生重定向（HTTP {status}），请点「登录会话」重登一次后再刷新");
    }
    failure(Some(status), serde_json::from_str::<Value>(text).ok().as_ref())
}

/// 非空字符串（数字也认，转成文本）
fn text(v: &Value) -> Option<String> {
    if let Some(s) = v.as_str() {
        let s = s.trim();
        return (!s.is_empty()).then(|| s.to_owned());
    }
    v.as_i64().map(|n| n.to_string())
}

/// 额度数：厂商偶尔用字符串给数；负数和非有限值不当数
fn amount(v: &Value) -> Option<f64> {
    super::num(v).filter(|n| n.is_finite()).map(|n| n.max(0.0))
}

/// 时间字段没最终确认是 ISO 8601 还是「YYYY-MM-DD HH:mm:ss」（北京时间），两种都认；
/// 时间戳按位长猜秒 / 毫秒（和 U Plan 同一个办法）。统一成台账的「YYYY-MM-DD HH:MM」。
fn time_text(v: &Value) -> String {
    let unit = if super::num(v).is_some_and(|n| n >= 1e11) { "ms" } else { "s" };
    let text = super::expires_text(Some(v), unit);
    // 不带时区的 ISO（2026-12-23T00:00:00）过不了 rfc3339，expires_text 会把 T 截留下来；
    // 台账和 quota::expiry 认的都是空格
    text.replacen('T', " ", 1)
}

fn text_num(n: Option<f64>) -> String {
    match n {
        None => "—".to_owned(),
        Some(n) if n.fract() == 0.0 => format!("{}", n as i64),
        Some(n) => format!("{n}"),
    }
}

/// 租户号：`tenantId ?? userId`。只留 URL 路径里安全的字符。
fn tenant_of(user: &Value) -> Option<String> {
    let id = ["tenantId", "userId"].iter().find_map(|k| text(&user[*k]))?;
    let safe: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    (!safe.is_empty()).then_some(safe)
}

/// 厂商的一行套餐包 → 台账的一笔。
/// 认不出（不是对象 / 没有实例号 / 两个额度数都没有）就回 None，调用方跳过这一行。
fn pack_of(row: &Value) -> Option<Value> {
    let id = ["instanceUniqueId", "uniqueId"].iter().find_map(|k| text(&row[*k]))?;
    let label = text(&row["packageDisplayName"])
        .or_else(|| text(&row["packageName"]))
        .unwrap_or_default();
    let total = amount(&row["totalCredit"]);
    let used = amount(&row["usedCredit"]);
    let left = amount(&row["remainingCredit"]).or_else(|| match (total, used) {
        (Some(t), Some(u)) => Some((t - u).max(0.0)),
        _ => None,
    });
    // 两个额度数都没有：认不出这是不是一个包，跳过
    if total.is_none() && left.is_none() {
        return None;
    }
    let status = row["status"].as_str().unwrap_or("").trim().to_ascii_uppercase();
    let mut pack = json!({
        "resource_id": id, "label": label, "total": total, "used": used, "left": left,
        "unit": UNIT, "expires_on": time_text(&row["expireTime"]),
        // 厂商这一轮确实给过这一笔
        "vendor_seen": true,
    });
    match status.as_str() {
        // 已过期 / 已停用：留档、不计入余额。厂商还在返回它，所以数字用这一轮的
        "EXPIRED" | "STOPPED" => {
            pack["gone"] = json!(true);
            pack["note"] = json!(format!(
                "厂商已标记为 {status}（{}），剩余额度不可用",
                if status == "EXPIRED" { "已过期" } else { "已停用" }
            ));
        }
        // 已买、还没生效：列出来，但**不计入余额**——stats() 是把每笔的 left 加起来的，
        // 照实写剩余就成了「还不能用的也算还剩」。总额也留空，免得拉偏整份套餐的进度条。
        "PENDING" => {
            let effective = time_text(&row["effectiveTime"]);
            pack["label"] = json!(format!("{label}（待生效）"));
            pack["total"] = Value::Null;
            pack["used"] = Value::Null;
            pack["left"] = json!(0.0);
            pack["note"] = json!(format!(
                "尚未生效，生效前不计入余额；{}，届时共 {} Credits",
                if effective.is_empty() { "生效时间未给出".to_owned() } else { format!("{effective} 生效") },
                text_num(total)
            ));
        }
        _ => {}
    }
    Some(pack)
}

/// 读一条链：userInfo → 租户号 → packages。几个接口同一个会话、同一套请求头。
///
/// `cookie` 进出一趟：控制台可能在某跳应答里换发新的 `authorization`（旧的随即作废），
/// 那就换新的继续问下一跳，并把最新的那份交还调用方存回共享罐——不然下一跳就 403，
/// 下一次刷新又会拿已经作废的旧 Cookie 去问。
pub(super) fn read(
    base: &str,
    cookie: &mut Option<String>,
    headers: &BTreeMap<String, String>,
) -> Result<Reading, String> {
    // ① 谁在登录：租户号决定后面两条 URL
    let user = get(base, cookie, headers, USER_INFO, 20)?;
    let tenant = tenant_of(&user).ok_or("蚂蚁 MaaS 未返回租户信息，读不到套餐")?;
    let path = |tpl: &str| tpl.replace("{tenant}", &tenant);
    // ② 逐笔套餐包
    let data = get(base, cookie, headers, &path(PACKAGES), 20)?;
    let rows = data["packages"].as_array().ok_or("蚂蚁 MaaS 未返回资源包列表")?;
    let mut reading = Reading { current: Vec::new(), dead: Vec::new(), overview: None };
    for row in rows {
        // 认不出的一行跳过：厂商返回里混进一笔残缺数据，不能让整次抓取失败
        let Some(pack) = pack_of(row) else { continue };
        if pack["gone"].as_bool() == Some(true) {
            reading.dead.push(pack);
        } else {
            reading.current.push(pack);
        }
    }
    // ③ 概览：只在一笔包都没读到时才去问，用来交叉核对（平时不多发这一趟）
    if reading.current.is_empty() && reading.dead.is_empty() {
        reading.overview = get(base, cookie, headers, &path(OVERVIEW), 5).ok().map(|d| json!({
            "total": amount(&d["totalCredit"]),
            "used": amount(&d["totalConsumedCredit"]),
            "left": amount(&d["totalRemainingCredit"]),
        }));
        // 概览说还有余额、列表却是空的：多半是列表接口变了，或者这部分额度不属于套餐包。
        // 这时候不能拿「0 笔」落盘——那会把台账里的笔整批归档（抓不到不许清空）。
        if let Some(left) = reading.overview.as_ref().and_then(|o| o["left"].as_f64()).filter(|n| *n > 0.0) {
            return Err(format!(
                "蚂蚁 MaaS 没有返回任何套餐包，但概览显示还剩 {left} Credits；为避免清空台账，这次不更新（可能是列表接口变了，或这部分额度不属于套餐包）"
            ));
        }
    }
    Ok(reading)
}

/// 把这一轮读到的和台账旧笔合成新的 `packs`（还没 normalize）：
///   - 厂商还在返回、但已失效的笔：留档（gone），数字用这一轮的；归档时刻只记第一次发现它失效；
///   - 厂商不再返回的旧笔：交给 `archive_missing`，按龙猫那套原规矩留档。
pub(super) fn merge(
    current: Vec<Value>,
    dead: Vec<Value>,
    old: &[Value],
    dropped: &HashSet<String>,
    now: NaiveDateTime,
) -> Vec<Value> {
    let today = now.format("%Y-%m-%d %H:%M").to_string();
    let mut kept = Vec::with_capacity(current.len() + dead.len());
    for mut row in current.into_iter().chain(dead) {
        if row["gone"].as_bool() == Some(true) {
            let id = row["resource_id"].as_str().unwrap_or("");
            // 用户在明细里删过的笔不补回
            if dropped.contains(id) {
                continue;
            }
            row["archived_on"] = json!(old.iter()
                .find(|p| p["resource_id"] == row["resource_id"] && p["gone"].as_bool() == Some(true))
                .and_then(|p| p["archived_on"].as_str())
                .unwrap_or(&today));
        }
        row["last_seen"] = json!(today);
        kept.push(row);
    }
    super::archive_missing(&mut kept, old, dropped, now);
    kept
}

impl Reading {
    /// 回给界面 toast 的一句话（和龙猫那条「读到 N 笔资源包」同一个口径）
    pub(super) fn message(&self) -> String {
        let mut msg = format!("读到 {} 笔资源包", self.current.len());
        if let Some(o) = &self.overview {
            msg.push_str(&format!(
                "（控制台概览：共 {} · 已用 {} · 剩 {}）",
                text_num(o["total"].as_f64()),
                text_num(o["used"].as_f64()),
                text_num(o["left"].as_f64())
            ));
        }
        msg
    }
}

/// 测试用假控制台：按「路径后缀 → [状态码, 响应体]」回信，没登记的路径回 404。
/// 没带 `authorization=good` 的请求一律回未登录的真实长相（HTTP 403 + Forbidden 信封）。
/// 返回站点根地址和一个线程句柄：线程空闲约 1 秒后退出，句柄里是收到的 (路径, Cookie)。
#[cfg(test)]
pub(super) fn console(routes: Value) -> (String, std::thread::JoinHandle<Vec<(String, String)>>) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let handle = std::thread::spawn(move || {
        let mut seen: Vec<(String, String)> = Vec::new();
        let mut idle = 0;
        while idle < 4 {
            match server.recv_timeout(std::time::Duration::from_millis(300)) {
                Ok(Some(req)) => {
                    idle = 0;
                    let path = req.url().to_string();
                    let cookie = req.headers()
                        .iter()
                        .find(|h| h.field.equiv("Cookie"))
                        .map(|h| h.value.as_str().to_string())
                        .unwrap_or_default();
                    seen.push((path.clone(), cookie.clone()));
                    let route = routes.as_object().and_then(|m| {
                        m.iter().find(|(k, _)| path.ends_with(k.as_str())).map(|(_, v)| (*v).clone())
                    });
                    // 路由第三个字段（可选）是要随应答下发的 Set-Cookie：用来测「换发会话」
                    let set_cookie = route
                        .as_ref()
                        .and_then(|v| v.as_array())
                        .and_then(|a| a.get(2))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_owned());
                    let (status, body): (u16, String) = match route {
                        _ if !cookie.contains("authorization=good") && !cookie.contains("authorization=fresh") => (
                            403,
                            r#"{"success":false,"errorMsg":"Forbidden","errorCode":10002,"data":null}"#.to_owned(),
                        ),
                        Some(v) => (v[0].as_u64().unwrap_or(200) as u16, v[1].as_str().unwrap_or("").to_owned()),
                        None => (404, r#"{"success":false,"errorMsg":"no route"}"#.to_owned()),
                    };
                    let mut response = tiny_http::Response::from_string(body).with_status_code(status);
                    if let Some(value) = set_cookie {
                        response.add_header(
                            tiny_http::Header::from_bytes(&b"Set-Cookie"[..], value.as_bytes())
                                .unwrap(),
                        );
                    }
                    let _ = req.respond(response);
                }
                Ok(None) => idle += 1,
                Err(_) => break,
            }
        }
        seen
    });
    (base, handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &str = r#"{"success":true,"data":{"userId":42,"tenantId":"T-1","isMaster":true,"isSuperAdmin":false,"tenantType":"personal"}}"#;

    /// 带（假）会话读一条链
    fn signed(base: &str) -> Result<Reading, String> {
        let mut cookie = Some("authorization=good; acw_tc=1".to_owned());
        read(base, &mut cookie, &BTreeMap::new())
    }

    /// 两个接口都登记好；`packages` 是 data.packages 那一段 JSON
    fn routes(packages: &str) -> Value {
        json!({
            "/spi/userInfo": [200, USER],
            "/credit/plan/packages": [200,
                format!(r#"{{"success":true,"data":{{"packages":{packages}}}}}"#)],
        })
    }

    const ROWS: &str = r#"[
        {"instanceUniqueId":"pkg-1","status":"ACTIVE","packageName":"agent-1000","packageDisplayName":"Agent 1000 包",
         "totalCredit":1000,"usedCredit":250.5,"remainingCredit":749.5,"effectiveTime":"2026-12-01 00:00:00",
         "expireTime":"2027-01-01 00:00:00","expireDays":12,"consumeOrder":1,"apiKey":"private-sentinel"},
        {"instanceUniqueId":"pkg-2","status":"EXHAUSTED","packageName":"agent-500","packageDisplayName":"",
         "totalCredit":"500","usedCredit":500,"remainingCredit":0,"expireTime":"2026-12-31T23:59:59+08:00"},
        {"instanceUniqueId":"pkg-3","status":"PENDING","packageName":"agent-2000","packageDisplayName":"Agent 2000 包",
         "totalCredit":2000,"usedCredit":0,"remainingCredit":2000,"effectiveTime":"2027-01-05 00:00:00",
         "expireTime":"2027-02-05T00:00:00"},
        {"instanceUniqueId":"pkg-4","status":"EXPIRED","packageName":"old","packageDisplayName":"旧包",
         "totalCredit":300,"usedCredit":100,"remainingCredit":200,"expireTime":"2026-12-10 00:00:00"},
        {"instanceUniqueId":"pkg-5","status":"STOPPED","packageName":"stopped",
         "totalCredit":100,"usedCredit":0,"remainingCredit":100,"expireTime":"2027-06-01 00:00:00"}
    ]"#;

    #[test]
    fn not_signed_in_is_reported_in_plain_words() {
        // 从没登录过：共享罐里没有 cookie，请求不带 Cookie → 403
        let (base, server) = console(json!({}));
        let mut none = None;
        let err = read(&base, &mut none, &BTreeMap::new()).unwrap_err();
        server.join().unwrap();
        assert_eq!(err, NOT_SIGNED_IN);
        assert!(err.contains("登录会话"), "要指路到卡片上的「登录会话」按钮：{err}");
        // 登录过但会话失效：带着旧 cookie 一样是 403
        let (base, server) = console(routes(ROWS));
        let mut stale = Some("authorization=stale".to_owned());
        let err = read(&base, &mut stale, &BTreeMap::new()).unwrap_err();
        server.join().unwrap();
        assert_eq!(err, NOT_SIGNED_IN);
        // 200 的信封里带 errorCode 10002 也算未登录
        assert_eq!(
            envelope(r#"{"success":false,"errorMsg":"Forbidden","errorCode":10002,"data":null}"#).unwrap_err(),
            NOT_SIGNED_IN
        );
    }

    /// 控制台换发新会话 Cookie（旧的同时作废）时，后一跳必须带新的，
    /// 而且新的那份要交还出来存回共享罐——不然下一轮刷新又拿作废的旧 Cookie 去问。
    #[test]
    fn a_rotated_session_cookie_is_followed_and_handed_back() {
        let (base, server) = console(json!({
            "/spi/userInfo": [200, USER, "authorization=fresh; Path=/; HttpOnly"],
            "/credit/plan/packages": [200,
                r#"{"success":true,"data":{"packages":[{"instanceUniqueId":"pkg-1","status":"ACTIVE",
                    "packageName":"agent-1000","totalCredit":1000,"usedCredit":10,"remainingCredit":990,
                    "expireTime":"2027-01-01 00:00:00"}]}}"#],
        }));
        let mut cookie = Some("authorization=good; acw_tc=1".to_owned());
        let reading = read(&base, &mut cookie, &BTreeMap::new()).unwrap();
        let seen = server.join().unwrap();
        assert_eq!(reading.current.len(), 1);
        // 第一跳带旧的去问，问完换发了新的
        assert!(seen[0].1.contains("authorization=good"), "{seen:?}");
        // 第二跳带的是新的（旧的已作废），这一趟才问得到包
        assert!(seen[1].1.contains("authorization=fresh"), "{seen:?}");
        assert!(!seen[1].1.contains("authorization=good"), "旧的还在请求里：{seen:?}");
        // 换发后交还的是新的那份（同组 cookie 一起带回去）
        let after = cookie.expect("换发后应有会话");
        assert!(after.contains("authorization=fresh"), "{after}");
        assert!(after.contains("acw_tc=1"), "同组 cookie 不能丢：{after}");
    }

    #[test]
    fn signed_in_read_maps_packages_and_asks_with_the_tenant() {
        let (base, server) = console(routes(ROWS));
        let reading = signed(&base).unwrap();
        let seen = server.join().unwrap();
        // 第二步的 URL 带上了第一步问出来的租户号，Cookie 也照带
        assert!(
            seen.iter().any(|(p, c)| p == "/api/v1/tenants/T-1/credit/plan/packages" && c.contains("authorization=good")),
            "{seen:?}"
        );
        // 读到了包就不去问概览：整条链只有两趟
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert_eq!(reading.overview, None);

        let by_id = |id: &str| reading.current.iter().chain(&reading.dead)
            .find(|p| p["resource_id"] == id).cloned().unwrap_or_else(|| panic!("缺 {id}"));
        // 在用：3 笔（ACTIVE / EXHAUSTED / PENDING），已失效：2 笔（EXPIRED / STOPPED）
        assert_eq!(reading.current.len(), 3);
        assert_eq!(reading.dead.len(), 2);

        let active = by_id("pkg-1");
        assert_eq!(active["label"], "Agent 1000 包");
        assert_eq!(active["total"].as_f64(), Some(1000.0));
        assert_eq!(active["used"].as_f64(), Some(250.5));
        assert_eq!(active["left"].as_f64(), Some(749.5));
        assert_eq!(active["expires_on"], "2027-01-01 00:00", "北京时间字符串截到分钟");
        assert_eq!(active["unit"], "credits");
        assert_eq!(active["vendor_seen"], true);
        assert!(active["gone"].is_null(), "在用的笔不能带 gone");

        // 字符串给的数也认；展示名为空回落到 packageName
        let exhausted = by_id("pkg-2");
        assert_eq!(exhausted["label"], "agent-500");
        assert_eq!(exhausted["total"].as_f64(), Some(500.0));
        assert_eq!(exhausted["left"].as_f64(), Some(0.0));
        let expected = chrono::DateTime::parse_from_rfc3339("2026-12-31T23:59:59+08:00").unwrap()
            .with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string();
        assert_eq!(exhausted["expires_on"], expected, "带时区的 ISO 落成本地时间");

        // 待生效：列出来，但 left 记 0、总额留空——stats() 是把 left 加起来的
        let pending = by_id("pkg-3");
        assert_eq!(pending["label"], "Agent 2000 包（待生效）");
        assert_eq!(pending["left"].as_f64(), Some(0.0));
        assert!(pending["total"].is_null() && pending["used"].is_null());
        assert_eq!(pending["expires_on"], "2027-02-05 00:00", "不带时区的 ISO 也认");
        let note = pending["note"].as_str().unwrap();
        assert!(note.contains("生效前不计入余额") && note.contains("2027-01-05 00:00") && note.contains("2000"), "{note}");

        // 已失效：留档（gone），数字还是厂商这一轮给的
        let expired = by_id("pkg-4");
        assert_eq!(expired["gone"], true);
        assert_eq!(expired["left"].as_f64(), Some(200.0));
        assert!(expired["note"].as_str().unwrap().contains("已过期"));
        assert!(by_id("pkg-5")["note"].as_str().unwrap().contains("已停用"));

        // 同一份返回里可能夹着密钥：台账只放额度
        assert!(!json!([reading.current, reading.dead]).to_string().contains("private-sentinel"));
    }

    #[test]
    fn failure_envelopes_and_malformed_json_are_errors_not_zero_packs() {
        for (status, body, needle) in [
            (200, r#"{"success":false,"errorMessage":"boom","errorCode":500}"#, "boom"),
            (200, r#"{"success":false,"errorMsg":"Forbidden","errorCode":10002,"data":null}"#, NOT_SIGNED_IN),
            (200, "<html>请登录</html>", NOT_JSON),
            (500, "oops", "HTTP 500"),
        ] {
            let (base, server) = console(json!({
                "/spi/userInfo": [200, USER], "/credit/plan/packages": [status, body],
            }));
            let err = signed(&base).unwrap_err();
            server.join().unwrap();
            assert!(err.contains(needle), "{body} → {err}");
        }
        assert_eq!(http_error(302, ""), "蚂蚁 MaaS 接口发生重定向（HTTP 302），请点「登录会话」重登一次后再刷新");
    }

    #[test]
    fn unknown_or_malformed_rows_are_skipped_not_fatal() {
        let rows = r#"[
            "not an object", 42, null,
            {"status":"ACTIVE","totalCredit":100,"remainingCredit":100},
            {"instanceUniqueId":"pkg-x","status":"ACTIVE","totalCredit":"abc","usedCredit":{},"remainingCredit":null},
            {"instanceUniqueId":"pkg-y","status":"ACTIVE","packageName":"ok","totalCredit":"300","remainingCredit":120}
        ]"#;
        let (base, server) = console(routes(rows));
        let reading = signed(&base).unwrap();
        server.join().unwrap();
        assert_eq!(reading.current.len(), 1, "认不出的行跳过，认得出的照常落");
        assert_eq!(reading.current[0]["resource_id"], "pkg-y");
        assert_eq!(reading.current[0]["total"].as_f64(), Some(300.0));
        assert_eq!(reading.current[0]["expires_on"], "", "没给到期时间就是空，不编一个");
    }

    #[test]
    fn missing_tenant_or_package_list_is_an_error() {
        // userInfo 里既没有 tenantId 也没有 userId：拼不出后面的 URL
        let (base, server) = console(json!({ "/spi/userInfo": [200, r#"{"success":true,"data":{"isMaster":true}}"#] }));
        assert!(signed(&base).unwrap_err().contains("租户"));
        server.join().unwrap();
        // 有 userId 没 tenantId：回落到 userId
        let (base, server) = console(json!({
            "/spi/userInfo": [200, r#"{"success":true,"data":{"userId":10086}}"#],
            "/credit/plan/packages": [200, r#"{"success":true,"data":{"packages":[]}}"#],
        }));
        let reading = signed(&base).unwrap();
        let seen = server.join().unwrap();
        assert!(seen.iter().any(|(p, _)| p == "/api/v1/tenants/10086/credit/plan/packages"), "{seen:?}");
        assert!(reading.current.is_empty() && reading.overview.is_none(), "概览没登记（404）→ 当没读到");
        // data 里没有 packages
        let (base, server) = console(json!({
            "/spi/userInfo": [200, USER],
            "/credit/plan/packages": [200, r#"{"success":true,"data":{"list":[]}}"#],
        }));
        assert!(signed(&base).unwrap_err().contains("资源包列表"));
        server.join().unwrap();
    }

    #[test]
    fn empty_list_with_credits_left_is_an_error_not_a_wipe() {
        // 概览说还有余额、套餐包列表却是空的 → 报错，让上一份数字留着
        let (base, server) = console(json!({
            "/spi/userInfo": [200, USER],
            "/credit/plan/packages": [200, r#"{"success":true,"data":{"packages":[]}}"#],
            "/credit/plan/overview": [200,
                r#"{"success":true,"data":{"totalCredit":2000,"totalConsumedCredit":100,"totalRemainingCredit":1900}}"#],
        }));
        let err = signed(&base).unwrap_err();
        server.join().unwrap();
        assert!(err.contains("1900") && err.contains("这次不更新"), "{err}");
        // 概览也是 0：账号下真没有套餐，读成「0 笔」
        let (base, server) = console(json!({
            "/spi/userInfo": [200, USER],
            "/credit/plan/packages": [200, r#"{"success":true,"data":{"packages":[]}}"#],
            "/credit/plan/overview": [200,
                r#"{"success":true,"data":{"totalCredit":0,"totalConsumedCredit":0,"totalRemainingCredit":0}}"#],
        }));
        let reading = signed(&base).unwrap();
        server.join().unwrap();
        assert!(reading.current.is_empty());
        assert_eq!(reading.overview.as_ref().unwrap()["left"].as_f64(), Some(0.0));
        assert_eq!(reading.message(), "读到 0 笔资源包（控制台概览：共 0 · 已用 0 · 剩 0）");
    }

    #[test]
    fn merge_archives_expired_and_vanished_packs_but_never_recounts_them() {
        let now = NaiveDateTime::parse_from_str("2026-12-20 21:00", "%Y-%m-%d %H:%M").unwrap();
        let old = vec![
            // 上一轮还在用
            json!({"resource_id":"a","label":"A","total":100,"used":10,"left":90,"expires_on":"2999-01-01 00:00","vendor_seen":true}),
            // 上一轮还在用，这一轮厂商标了 EXPIRED
            json!({"resource_id":"b","label":"B","total":50,"used":0,"left":50,"expires_on":"2026-11-01 00:00","vendor_seen":true}),
            // 上一轮还在用，这一轮厂商不再返回
            json!({"resource_id":"c","label":"C","total":5,"used":0,"left":5,"expires_on":"2999-02-01 00:00","vendor_seen":true}),
        ];
        let current = vec![json!({"resource_id":"a","label":"A","total":100,"used":40,"left":60,"vendor_seen":true})];
        let dead = vec![json!({"resource_id":"b","label":"B","total":50,"used":0,"left":50,"gone":true,"vendor_seen":true})];
        let kept = merge(current, dead, &old, &HashSet::new(), now);
        assert_eq!(kept.len(), 3);
        let row = |id: &str| kept.iter().find(|p| p["resource_id"] == id).cloned().unwrap();
        let a = row("a");
        assert!(a["gone"].is_null(), "在用的笔不归档");
        assert_eq!(a["last_seen"], "2026-12-20 21:00");
        assert!(a["archived_on"].is_null(), "在用的笔没有归档时刻");
        // EXPIRED：数字是这一轮的，归档时刻记发现它失效的这一刻
        let b = row("b");
        assert_eq!(b["gone"], true);
        assert_eq!(b["archived_on"], "2026-12-20 21:00");
        // 不再返回的：按 archive_missing 的原规矩留档，数字是最后一次读到的
        let c = row("c");
        assert_eq!(c["gone"], true);
        assert_eq!(c["left"].as_f64(), Some(5.0), "留档的数字是最后一次读到的");

        // 再刷一轮：归档时刻不被刷新；留档的笔不计入 stats 的余额
        let later = now + chrono::Duration::days(1);
        let again = merge(vec![a.clone()], vec![b.clone()], &kept, &HashSet::new(), later);
        assert_eq!(again.len(), 3);
        assert_eq!(again.iter().find(|p| p["resource_id"] == "b").unwrap()["archived_on"], "2026-12-20 21:00");
        let s = super::super::stats(&json!({"packs": super::super::normalize_packs(&again, UNIT), "source": {"kind": "web"}}));
        assert_eq!(s["left"], json!(60.0), "归档笔不算进余额");
        assert_eq!(s["archived_count"], json!(2));

        // 用户在明细里删过的失效笔不补回
        let dropped = HashSet::from(["b".to_string()]);
        let pruned = merge(vec![], vec![b], &old, &dropped, now);
        assert!(pruned.iter().all(|p| p["resource_id"] != "b"));
    }

    #[test]
    fn preset_matches_the_dispatch_url_and_login_page() {
        let pre = preset();
        assert_eq!(pre["id"], "antdigital");
        assert_eq!(pre["source"]["kind"], "web");
        assert_eq!(pre["source"]["method"], "get");
        assert_eq!(pre["source"]["url"], URL, "fetch 按 URL 相等认人，预置里存的必须是同一个");
        assert_eq!(URL, format!("{ORIGIN}{USER_INFO}"));
        assert_eq!(pre["unit"], UNIT);
        assert_eq!(pre["homepage"], "https://maas.antdigital.com/console/token-plan-agent");
    }

    #[test]
    fn time_fields_accept_both_formats_and_epochs() {
        assert_eq!(time_text(&json!("2027-01-31 23:59:59")), "2027-01-31 23:59");
        assert_eq!(time_text(&json!("2027-01-31T23:59:59")), "2027-01-31 23:59");
        assert_eq!(time_text(&json!(1764547140000i64)), local_minute(1764547140));
        assert_eq!(time_text(&json!(1764547140i64)), local_minute(1764547140));
        assert_eq!(time_text(&Value::Null), "");
        assert_eq!(time_text(&json!("")), "");
    }

    /// 秒级时间戳落成本地的「YYYY-MM-DD HH:MM」（和 expires_text 同一个换算）
    fn local_minute(secs: i64) -> String {
        chrono::DateTime::from_timestamp(secs, 0).unwrap().with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()
    }
}
