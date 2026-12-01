//! 订阅套餐（coding plan）的额度台账。
//!
//! 为什么单开一个实体：这类东西是「买了一份额度」，不是「装了一个程序」，也不是「一把 key」。
//!   - 龙猫 Token 资源包 / 百炼 Token Plan 的余量跟着**账号**走，一个号十把 key 也还是那一份；
//!   - 余量只在官网的登录会话里（`/platform/usage`），API Key 查不到——实测
//!     `api.longcat.chat/openai/v1/usage` 404，`/v1/models` 401（要 key，但只回模型清单）；
//!   - 一次买的是好几笔：主包 + 赠送包，各自到期日不同（826.73 万 到 11-26，
//!     另两笔 12-01 / 12-03）。密钥台账那套 `left/total` 一个数装不下。
//!
//! 所以这里存的是一份**套餐**：产品、账号、单位、逐笔资源包、可选挂靠（某个站点 or 某个 Agent 卡）。
//!
//! 两件事必须守住：
//!   ① **抓不到不许清空**：接口失败时保留上一份数字并记 `last_error`，界面上标「上次读到的」。
//!      拿失败当「剩 0」是撒谎，和 agenthub 那边 `left=null` 的口径一致。
//!   ② **到期提醒走同一份数据**：前端 `expiry-alerts.js` 直接读 `state.plans`，
//!      不再为套餐另开一条提醒通道——两套判定迟早会给出两个答案。
//!
//! 落盘 `~/.agent-cockpit/plans.json`：
//! ```json
//! { "version": 1, "plans": [ {
//!     "id": "p-1a2b3c4d", "product": "LongCat 龙猫", "account": "rl19…",
//!     "name": "Token 资源包", "unit": "tokens",
//!     "owner": { "kind": "site", "id": "…" },
//!     "packs": [ { "label": "赠送 500 万", "total": 10000000, "used": 0,
//!                  "left": 8267300, "expires_on": "2026-11-26 23:59" } ],
//!     "source": { "kind": "web", "url": "https://api.example/usage",
//!                 "headers": "{\"Referer\":\"…\"}", "cookie_ref": "plan:p-1a2b3c4d",
//!                 "map": { "list": "data.packs", "left": "remain", "expires": "expire_at",
//!                          "expires_unit": "ms", "unit": "tokens", "scale": 1 },
//!                 "last_ok": 1763900000, "last_error": "" },
//!     "note": "", "created": 1763900000, "updated": 1763900000
//! } ] }
//! ```
//! Cookie 不落明文：存保管箱（`secrets`），文件里只有 `cookie_ref`。
use chrono::{Local, NaiveDateTime};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
mod uplan;

// 所有台账写操作共用这把锁，HTTP 在锁外执行。
static LEDGER: Mutex<()> = Mutex::new(());

fn path() -> PathBuf {
    crate::registry::base_dir().join("plans.json")
}

#[cfg(test)]
static PATH_OVERRIDE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

#[cfg(test)]
pub fn set_path_override(p: Option<PathBuf>) {
    *PATH_OVERRIDE.lock().unwrap_or_else(|p| p.into_inner()) = p;
}

fn store_path() -> PathBuf {
    #[cfg(test)]
    {
        if let Some(p) = PATH_OVERRIDE.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            return p;
        }
    }
    path()
}

/// 新套餐的预置：只放「怎么填」的提示，不放我猜的接口。
/// 猜一个 URL 存进去比没有更糟——它会一直失败，而用户以为已经接好了。
fn presets() -> Value {
    json!([
        // 2026-11-23 抓通的真实接口（情报见
        // projects/01-agent-tooling/longcat-quota/LONGCAT_QUOTA_API.md）。
        // 三个坑都写进配置里了：① 请求是 POST 带 {}；② 资源包分 currentLot 与
        // otherLots 两处，要合并去重（只读 otherLots 会漏掉正在扣的主包）；
        // ③ expireTime 是北京时间字符串，不是毫秒。
        { "id": "longcat", "product": "LongCat 龙猫", "name": "Token 资源包", "unit": "tokens",
          "homepage": "https://longcat.chat/platform/usage",
          "hint": "Cookie 要含 passport_token_key；过期后重新从浏览器抄一次。",
          "source": {
            "kind": "web", "method": "post",
            "url": "https://longcat.chat/api/pay/quota/metering/token-packs/summary",
            "body": "{}",
            "headers": "{\"Origin\":\"https://longcat.chat\",\"Referer\":\"https://longcat.chat/platform/usage\",\"m-appkey\":\"fe_com.sankuai.friday.longcat.platform\",\"x-requested-with\":\"XMLHttpRequest\",\"x-client-language\":\"zh\"}",
            "map": {
              "list": ["data.currentLot", "data.otherLots"],
              "dedup": "lotId", "filter": { "status": "ACTIVE" },
              "label": "{source}",
              "total": "totalToken", "used": "consumedToken", "left": "remainingToken",
              "expires": "expireTime", "expires_unit": "text", "unit": "tokens",
              "code": "code", "msg": "msg"
            }
          } },
        uplan::preset(),
        { "id": "bailian", "product": "阿里云百炼", "name": "Token Plan", "unit": "tokens",
          "homepage": "https://bailian.console.aliyun.com/",
          "hint": "百炼用量页同样走登录态；Plan Credits 的百分比与 Resets 时间取到期字段。" },
        { "id": "manual", "product": "", "name": "", "unit": "tokens",
          "homepage": "",
          "hint": "手工登记：随时可改，不联网。适合接口还没接通的套餐先看起来。" }
    ])
}

fn read_list() -> Result<Vec<Value>, String> {
    let contents = match fs::read_to_string(store_path()) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("无法读取套餐台账：{e}")),
    };
    let data: Value = serde_json::from_str(&contents).map_err(|_| "套餐台账格式错误")?;
    data["plans"].as_array().cloned().ok_or_else(|| "缺少套餐列表".into())
}

pub fn all() -> Vec<Value> {
    read_list().unwrap_or_default()
}

fn write(list: &[Value]) -> Result<(), String> {
    let p = store_path();
    if let Some(dir) = p.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let body = serde_json::to_string_pretty(&json!({"version": 1, "plans": list}))
        .map_err(|e| e.to_string())?;
    let tmp = p.with_extension("json.tmp");
    fs::write(&tmp, body).map_err(|e| format!("没存上：{e}"))?;
    fs::rename(&tmp, &p).map_err(|e| format!("没存上：{e}"))
}

pub fn get(id: &str) -> Option<Value> {
    all().into_iter().find(|p| p["id"].as_str() == Some(id))
}

fn now_ts() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn round4(v: f64) -> f64 {
    (v * 10000.0).round() / 10000.0
}

/// 点路径取值：`data.packs` / `result[0].items` 都认。
fn dig<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    let path = path.trim();
    if path.is_empty() {
        return Some(v);
    }
    let mut cur = v;
    for raw in path.split('.') {
        let mut key = raw;
        // 段尾的 [n] 下标：list[0]
        let mut idx: Option<usize> = None;
        if let Some(p) = raw.find('[') {
            key = &raw[..p];
            let tail = raw[p + 1..].trim_end_matches(']');
            idx = tail.parse::<usize>().ok();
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

/// 到期日统一成 `YYYY-MM-DD HH:MM`（和 agenthub / quota::expiry 同一套口径）。
/// 三态：0/空 = 没给（不是无限期），其余照厂商给的值来。
fn expires_text(v: Option<&Value>, unit: &str) -> String {
    let Some(v) = v else { return String::new() };
    match v {
        Value::Number(_) | Value::String(_) => {
            if let Some(n) = num(v) {
                let secs = match unit {
                    "ms" => n / 1000.0,
                    "s" | "" => n,
                    _ => n,
                };
                if secs <= 0.0 {
                    return String::new();
                }
                if let Some(dt) = chrono::DateTime::from_timestamp(secs as i64, 0) {
                    return dt.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string();
                }
                return String::new();
            }
            let s = v.as_str().unwrap_or("").trim();
            if s.is_empty() {
                return String::new();
            }
            // ISO：2026-12-23T00:00:00Z → 按本地时区落成分钟
            if s.len() >= 19 && (s.contains('T') || s.contains(' ')) {
                if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
                    return dt.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string();
                }
            }
            s.chars().take(16).collect()
        }
        _ => String::new(),
    }
}

/// 逐笔资源包：把厂商那份摊平，缺 left 就用 total-used 算（只在这两个数都是厂商给的时）。
fn normalize_packs(packs: &[Value], unit: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for p in packs {
        let total = num(&p["total"]);
        let used = num(&p["used"]);
        let left = num(&p["left"]).or_else(|| match (total, used) {
            (Some(t), Some(u)) => Some((t - u).max(0.0)),
            _ => None,
        });
        if total.is_none() && left.is_none() {
            continue;
        }
        out.push(json!({
            "resource_id": p["resource_id"].clone(),
            "label": p["label"].as_str().unwrap_or("").trim().to_string(),
            "total": total.map(round4),
            "used": used.map(round4),
            "left": left.map(round4),
            "unit": p["unit"].as_str().unwrap_or(unit).to_string(),
            "expires_on": p["expires_on"].as_str().unwrap_or("").trim().to_string(),
            "note": p["note"].as_str().unwrap_or("").trim().to_string(),
            // 「厂商已删档」的补回笔：数字是过期前最后一次读到的，界面上要照实说明
            "gone": p["gone"].as_bool().unwrap_or(false),
        }));
    }
    out
}

/// 把「已从接口消失、但已过期」的旧笔补回来。
///
/// 厂商会把到期的包直接从 summary 里删掉（龙猫实测：过期后连 `EXPIRED` 状态都不返回），
/// 而抓取是整批覆盖 `packs`——于是今早刚过期的那笔凭空蒸发：临期弹窗的「已过期」查不到它，
/// 用户会以为驾驶舱根本没记账。这里按 `resource_id` 认人，只补**已到期**的
/// （没到期就消失的另案处理，不冒充"过期留档"）。
fn merge_gone(packs: &mut Vec<Value>, old: &[Value], now: NaiveDateTime) {
    let live: std::collections::HashSet<String> = packs
        .iter()
        .filter_map(|p| p["resource_id"].as_str().map(str::to_owned))
        .collect();
    for p in old {
        let id = p["resource_id"].as_str().unwrap_or("");
        if id.is_empty() || live.contains(id) {
            continue;
        }
        let Some(end) = crate::quota::expiry_time(p["expires_on"].as_str().unwrap_or("")) else {
            continue;
        };
        if end > now {
            continue;
        }
        let mut row = p.clone();
        row["gone"] = json!(true);
        packs.push(row);
    }
}

/// 汇总一位套餐：效期内的算余额，过期的单独列（额度作废了，不能再算进"还剩多少"）。
fn stats(plan: &Value) -> Value {
    let unit = plan["unit"].as_str().unwrap_or("tokens");
    let packs: Vec<Value> = plan["packs"].as_array().cloned().unwrap_or_default();
    let mut live_left = 0.0;
    let mut live_total = 0.0;
    let mut live_used = 0.0;
    let mut known_left = 0;
    let mut known_total = 0;
    let mut known_used = 0;
    let mut live_n = 0;
    let mut dead_left = 0.0;
    let mut earliest = String::new();
    let mut out_packs: Vec<Value> = Vec::new();
    for p in &packs {
        let e = p["expires_on"].as_str().unwrap_or("");
        let (dead, d) = crate::quota::expiry(e);
        if dead {
            dead_left += p["left"].as_f64().unwrap_or(0.0);
        } else {
            live_n += 1;
            let total = num(&p["total"]);
            let left = num(&p["left"]);
            let used = num(&p["used"]).or_else(|| Some((total? - left?).max(0.0)));
            if let Some(l) = left {
                live_left += l;
                known_left += 1;
            }
            if left != Some(0.0) && !e.is_empty() && (earliest.is_empty() || e < earliest.as_str()) {
                earliest = e.to_string();
            }
            if let Some(t) = total {
                live_total += t;
                known_total += 1;
            }
            if let Some(u) = used {
                live_used += u;
                known_used += 1;
            }
        }
        let mut row = p.clone();
        row["expired"] = json!(dead);
        row["days_left"] = json!(d);
        out_packs.push(row);
    }
    // 百分比只在"总额是效期内真发放额"的时候给：拿一个跨期的总额当分母，
    // 算出来的比例过一天就自相矛盾（过期包一掉，分母变小、已用比反而涨）。
    let pct = if known_total == live_n && known_used == live_n && live_total > 0.0 {
        Some(round4((live_used / live_total) * 100.0))
    } else {
        None
    };
    let days_left = if earliest.is_empty() { None } else { crate::quota::days_left(&earliest) };
    let src = plan["source"].clone();
    let kind = src["kind"].as_str().unwrap_or("manual");
    let last_ok = src["last_ok"].as_f64().unwrap_or(0.0);
    // 手工登记没有"旧不旧"这回事；联网来源超过 8 小时没读成才算旧
    let headers = parse_headers(src["headers"].as_str().unwrap_or(""));
    let last_error = headers.as_ref().err().map(String::as_str)
        .unwrap_or_else(|| src["last_error"].as_str().unwrap_or(""));
    let stale = kind == "web" && (!last_error.is_empty() || last_ok <= 0.0 || now_ts() - last_ok > 8.0 * 3600.0);
    let known_empty = !packs.is_empty() || (kind == "web" && last_ok > 0.0);
    json!({
        "id": plan["id"],
        "product": plan["product"],
        "account": plan["account"],
        "name": plan["name"],
        "unit": unit,
        "owner": plan["owner"].clone(),
        "note": plan["note"].clone(),
        "packs": out_packs,
        "left": if known_left == live_n && (live_n > 0 || known_empty) { json!(round4(live_left)) } else { Value::Null },
        "total": if live_n > 0 && known_total == live_n { json!(round4(live_total)) } else { Value::Null },
        "used": if live_n > 0 && known_used == live_n { json!(round4(live_used)) } else { Value::Null },
        "voided": if dead_left > 0.0 { json!(round4(dead_left)) } else { Value::Null },
        "pct_used": pct,
        "live_count": live_n,
        "expired_count": packs.len() - live_n,
        "expires_on": earliest,
        "days_left": days_left,
        "source": {
            "kind": kind,
            "url": src["url"],
            // 编辑时要原样回填：少了这一项，改个名字就会把请求头清空
            "headers": if headers.is_ok() { src["headers"].as_str().unwrap_or("") } else { "" },
            "method": src["method"],
            "body": src["body"],
            "cookie_file": src["cookie_file"],
            "has_cookie": !src["cookie_ref"].as_str().unwrap_or("").is_empty(),
            "last_ok": last_ok,
            "last_error": last_error,
            "map": src["map"].clone(),
            "period_end": src["period_end"].clone(),
        },
        "uplan": plan.get("uplan"),
        "stale": stale,
        "created": plan["created"],
        "updated": plan["updated"],
    })
}

pub fn view() -> Value {
    let plans: Vec<Value> = all().iter().map(stats).collect();
    json!({ "plans": plans, "presets": presets(), "now": now_ts() })
}

fn new_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default().as_nanos();
    format!("p-{stamp:x}-{:x}", SEQUENCE.fetch_add(1, Ordering::Relaxed))
}

fn origin(url: &str, protected: bool) -> Result<String, String> {
    let parsed = tauri::Url::parse(url).map_err(|_| "请填写完整的接口地址")?;
    let valid_scheme = parsed.scheme() == "https" || (!protected && parsed.scheme() == "http");
    if !valid_scheme || parsed.host_str().is_none()
        || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("套餐接口须使用不含登录信息的 HTTPS 地址".into());
    }
    Ok(parsed.origin().ascii_serialization())
}

fn parse_headers(text: &str) -> Result<std::collections::BTreeMap<String, String>, String> {
    if text.trim().is_empty() { return Ok(Default::default()); }
    let headers: std::collections::BTreeMap<String, String> = serde_json::from_str(text)
        .map_err(|_| "请求头须为 JSON 对象，且每项的值为字符串")?;
    for name in headers.keys() {
        let lower = name.to_ascii_lowercase();
        if name.trim() != name || lower.contains("cookie") || lower.contains("authorization")
            || lower.contains("token") || lower.contains("api-key") || lower.contains("apikey")
            || matches!(lower.as_str(), "host" | "proxy-connection") {
            return Err("请求头含凭据或受保护字段，请移除并通过 Cookie 栏重新配置登录态".into());
        }
    }
    Ok(headers)
}

// 先持久化一个新引用，台账切换成功后再清理旧引用。任一步失败都不会覆盖原 Cookie。
fn store_cookie(id: &str, value: &str) -> Result<String, String> {
    let key = format!("plan:{id}:{}", new_id());
    if !crate::secrets::put(&key, value) {
        return Err("保管箱已锁定，请解锁后重试".into());
    }
    if let Err(e) = crate::secrets::flush() {
        crate::secrets::remove(&key);
        return Err(format!("保存套餐 Cookie 失败：{e}"));
    }
    Ok(key)
}

fn forget_cookie(key: &str) -> Result<(), String> {
    if key.is_empty() { return Ok(()); }
    crate::secrets::remove(key);
    crate::secrets::flush()
}

/// 存一位套餐。`cookie` 明文只进保管箱，不写进 plans.json。
pub fn save(item: &Value) -> (bool, String, String) {
    let _guard = LEDGER.lock().unwrap_or_else(|p| p.into_inner());
    let mut list = match read_list() { Ok(v) => v, Err(e) => return (false, e, String::new()) };
    let id = item["id"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(new_id);
    let product = item["product"].as_str().unwrap_or("").trim().to_string();
    if product.is_empty() {
        return (false, "先填产品名（例：LongCat 龙猫）".into(), id);
    }
    let now = now_ts();
    let exists = list.iter().position(|p| p["id"].as_str() == Some(&id));
    let prev = exists.map(|i| list[i].clone()).unwrap_or_else(|| json!({}));
    if item["base_updated"].is_number() && (exists.is_none() || prev["updated"] != item["base_updated"]) {
        return (false, "编辑期间套餐数据已更新，请重新打开编辑窗口后保存".into(), id);
    }
    let mut src = item["source"].clone();
    if !src.is_object() {
        src = json!({ "kind": "manual" });
    }
    let kind = src["kind"].as_str().unwrap_or("manual").to_string();
    let before = &prev["source"];
    let old_ref = before["cookie_ref"].as_str().unwrap_or("");
    let mut cookie_file = before["cookie_file"].as_str().unwrap_or("");
    let cookie = item["cookie"].as_str().unwrap_or("").trim();
    let url = src["url"].as_str().unwrap_or("").trim();
    let headers = src["headers"].as_str().unwrap_or("").trim();
    if let Err(e) = parse_headers(headers) { return (false, e, id); }
    let protected = !old_ref.is_empty() || !cookie_file.is_empty() || !cookie.is_empty();
    let new_origin = if kind == "web" || protected {
        if url.is_empty() { return (false, "请填写套餐接口地址".into(), id); }
        match origin(url, protected) { Ok(v) => v, Err(e) => return (false, e, id) }
    } else { String::new() };
    let old_origin = before["cookie_origin"].as_str().map(str::to_owned)
        .or_else(|| origin(before["url"].as_str().unwrap_or(""), true).ok());
    if protected && cookie.is_empty() && old_origin.as_deref() != Some(new_origin.as_str()) {
        return (false, "接口来源已改变，请重新填写新平台的 Cookie".into(), id);
    }
    let cookie_ref = if cookie.is_empty() {
        old_ref.to_owned()
    } else {
        cookie_file = "";
        match store_cookie(&id, cookie) { Ok(v) => v, Err(e) => return (false, e, id) }
    };
    let unit = item["unit"].as_str().unwrap_or("tokens").trim().to_string();
    let mut packs = normalize_packs(item["packs"].as_array().cloned().unwrap_or_default().as_slice(), &unit);
    for pack in &mut packs {
        if pack["resource_id"].as_str().unwrap_or("").is_empty() {
            pack["resource_id"] = json!(new_id());
        }
    }
    let same_source = before["url"].as_str().unwrap_or("") == url && cookie.is_empty()
        && before["kind"].as_str() == Some(kind.as_str()) && before["map"] == src["map"]
        && before["headers"].as_str().unwrap_or("") == headers
        && before["method"].as_str().unwrap_or("get") == src["method"].as_str().unwrap_or("get")
        && before["body"].as_str().unwrap_or("") == src["body"].as_str().unwrap_or("");
    let plan = json!({
        "id": id,
        "product": product,
        "account": item["account"].as_str().unwrap_or("").trim().to_string(),
        "name": item["name"].as_str().unwrap_or("").trim().to_string(),
        "unit": if unit.is_empty() { "tokens".to_string() } else { unit },
        "owner": {
            "kind": item["owner"]["kind"].as_str().unwrap_or(""),
            "id": item["owner"]["id"].as_str().unwrap_or(""),
        },
        "packs": packs,
        "source": {
            "kind": kind,
            "url": url,
            "headers": src["headers"].as_str().unwrap_or("").trim().to_string(),
            // 龙猫那种 POST 带 {} 的接口：方法和请求体必须一起存，
            // 只存 URL 会在第一次刷新时退回 GET，被服务端当 405 拒掉
            "method": src["method"].as_str().unwrap_or("get").trim().to_lowercase(),
            "body": src["body"].as_str().unwrap_or("").trim().to_string(),
            // 引导用：一次性把别人的 DPAPI 密文转进保管箱，之后这行可以留空
            "cookie_file": cookie_file,
            "cookie_origin": if protected { Some(new_origin) } else { None },
            "cookie_ref": cookie_ref,
            "map": if src["map"].is_object() { src["map"].clone() } else { json!({}) },
            "period_end": src["period_end"].as_str().unwrap_or("").trim().to_string(),
            "last_ok": if same_source { before["last_ok"].as_f64().unwrap_or(0.0) } else { 0.0 },
            "last_error": if same_source { before["last_error"].as_str().unwrap_or("") } else { "" },
        },
        "note": item["note"].as_str().unwrap_or("").trim().to_string(),
        "created": prev["created"].as_f64().unwrap_or(now),
        "uplan": if same_source { &prev["uplan"] } else { &Value::Null },
        "updated": now,
    });
    match exists {
        Some(i) => list[i] = plan,
        None => list.push(plan),
    }
    match write(&list) {
        Ok(()) => {
            if !cookie.is_empty() { let _ = forget_cookie(old_ref); }
            (true, if exists.is_some() { "已更新" } else { "已登记" }.into(), id)
        }
        Err(e) => {
            if !cookie.is_empty() { let _ = forget_cookie(&cookie_ref); }
            (false, e, id)
        }
    }
}

pub fn remove(id: &str) -> (bool, String) {
    let _guard = LEDGER.lock().unwrap_or_else(|p| p.into_inner());
    let mut list = match read_list() { Ok(v) => v, Err(e) => return (false, e) };
    let Some(index) = list.iter().position(|p| p["id"].as_str() == Some(id)) else {
        return (false, "没找到这份套餐".into());
    };
    let removed = list.remove(index);
    let key = removed["source"]["cookie_ref"].as_str().unwrap_or("");
    if !key.is_empty() && !crate::secrets::available() {
        return (false, "请先解锁保管箱，以便同时删除套餐 Cookie".into());
    }
    if let Err(e) = write(&list) { return (false, e); }
    match forget_cookie(key) {
        Ok(()) => (true, "已删除".into()),
        Err(e) => (false, format!("套餐已删除，清理保管箱失败：{e}")),
    }
}

// 只接受仍与请求出发时一致的记录。删除、编辑或另一轮先完成的刷新均使快照作废。
fn commit_snapshot(snapshot: &Value, apply: impl FnOnce(&mut Value)) -> Result<Value, String> {
    let _guard = LEDGER.lock().unwrap_or_else(|p| p.into_inner());
    commit_locked(snapshot, apply)
}

fn commit_locked(snapshot: &Value, apply: impl FnOnce(&mut Value)) -> Result<Value, String> {
    let mut list = read_list()?;
    let entry = list.iter_mut().find(|p| p["id"] == snapshot["id"])
        .ok_or("套餐已删除")?;
    if entry != snapshot { return Err("套餐已更新，已丢弃旧读取结果".into()); }
    apply(entry);
    entry["updated"] = json!(now_ts());
    let saved = entry.clone();
    write(&list)?;
    Ok(saved)
}

fn resolve_cookie(plan: &mut Value) -> Result<Option<String>, String> {
    let src = &plan["source"];
    let key = src["cookie_ref"].as_str().unwrap_or("");
    let path = src["cookie_file"].as_str().unwrap_or("");
    if key.is_empty() && path.is_empty() { return Ok(None); }
    let destination = origin(src["url"].as_str().unwrap_or(""), true)?;
    if src["cookie_origin"].as_str().is_some_and(|o| o != destination) {
        return Err("接口来源与已保存的 Cookie 不匹配，请重新填写".into());
    }
    if !crate::secrets::available() { return Err("请先解锁保管箱".into()); }
    let stored = crate::secrets::get(key).filter(|s| !s.trim().is_empty());
    if path.is_empty() {
        return stored.map(Some).ok_or_else(|| "未找到已保存的 Cookie，请重新填写".into());
    }
    let _guard = LEDGER.lock().unwrap_or_else(|p| p.into_inner());
    if get(plan["id"].as_str().unwrap_or("")).as_ref() != Some(plan) {
        return Err("导入期间套餐已更新，请重新读取".into());
    }
    // 兼容原有 DPAPI 导入记录；只有密文及台账指针都写成，才清除旧路径。
    let text = match stored {
        Some(c) => c,
        None => {
            let raw = fs::read(path).map_err(|_| "无法读取导入文件，请重新填写 Cookie")?;
            let plain = crate::secrets::dpapi_open(&crate::secrets::b64_encode(&raw))?;
            String::from_utf8(plain).map_err(|_| "导入的 Cookie 编码错误")?.trim().to_owned()
        }
    };
    if text.is_empty() { return Err("导入的 Cookie 为空".into()); }
    let id = plan["id"].as_str().unwrap_or("");
    let new_ref = store_cookie(id, &text)?;
    let saved = commit_locked(plan, |entry| {
        entry["source"]["cookie_ref"] = json!(new_ref);
        entry["source"]["cookie_origin"] = json!(destination);
        entry["source"]["cookie_file"] = json!("");
    });
    match saved {
        Ok(next) => { let _ = forget_cookie(key); *plan = next; Ok(Some(text)) }
        Err(e) => { let _ = forget_cookie(&new_ref); Err(e) }
    }
}

/// 抓一次。成功才覆盖数字；失败保留上一份并记原因（见文件头第 ① 条）。
pub fn fetch(id: &str) -> Value {
    let Some(mut plan) = get(id) else {
        return json!({ "ok": false, "msg": "没找到这位套餐" });
    };
    let kind = plan["source"]["kind"].as_str().unwrap_or("manual");
    if kind != "web" {
        return json!({ "ok": false, "msg": "这位是手工登记的，没有可读的接口" });
    }
    let url = plan["source"]["url"].as_str().unwrap_or("").trim().to_string();
    if url.is_empty() {
        return json!({ "ok": false, "msg": "还没填接口地址" });
    }
    let map = plan["source"]["map"].clone();
    let unit = plan["unit"].as_str().unwrap_or("tokens").to_owned();
    let exp_unit = map["expires_unit"].as_str().unwrap_or("ms");
    let scale = map["scale"].as_f64().filter(|s| *s > 0.0).unwrap_or(1.0);
    let method = plan["source"]["method"].as_str().unwrap_or("get").to_lowercase();

    let headers = match parse_headers(plan["source"]["headers"].as_str().unwrap_or("")) {
        Ok(h) => h, Err(e) => return fail(&plan, e),
    };
    let cookie = match resolve_cookie(&mut plan) {
        Ok(c) => c, Err(e) => return fail(&plan, e),
    };
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(crate::httpclient::CONNECT_TIMEOUT)
        .resolver(crate::httpclient::resolve_ipv4_first)
        .redirects(if cookie.is_some() { 0 } else { 5 })
        .build();
    let mut req = if method == "post" { agent.post(&url) } else { agent.get(&url) };
    req = req
        .timeout(std::time::Duration::from_secs(20))
        .set("User-Agent", "agent-cockpit/2.0")
        .set("Accept", "application/json");
    for (name, value) in headers { req = req.set(&name, &value); }
    if let Some(cookie) = cookie {
        req = req.set("Cookie", &cookie);
    }
    // 状态码 + 响应体里的 msg 一起带出来：龙猫未登录时 HTTP 401 且 body 里有中文原因。
    // 用 into_string 再自己 parse，不看响应头声明——出错时服务端常把 JSON 标成 text/html，
    // 按头解析会把"服务器内部错误"这半句丢掉，只剩一个光秃秃的 500。
    let parse = |r: Result<ureq::Response, ureq::Error>| -> Result<Value, String> {
        match r {
            Ok(resp) => {
                if (300..400).contains(&resp.status()) { return Err("接口发生重定向，请核对并保存最终 HTTPS 地址".into()); }
                let text = resp.into_string().map_err(|e| format!("读响应失败：{e}"))?;
                serde_json::from_str::<Value>(&text).map_err(|_| {
                    if url == uplan::URL { return "云知声未返回订阅数据，请检查控制台登录状态".to_string(); }
                    let head: String = text.chars().take(80).collect();
                    format!("响应不是 JSON：{head}")
                })
            }
            Err(ureq::Error::Status(code, resp)) => {
                let msg = resp
                    .into_string()
                    .ok()
                    .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                    .and_then(|v| v["msg"].as_str().map(str::to_string))
                    .unwrap_or_default();
                if url == uplan::URL { return Err(format!("云知声订阅读取失败（HTTP {code}），请检查控制台登录状态")); }
                Err(match code {
                    401 | 403 => format!(
                        "HTTP {code}：{msg}（登录态过期，重新从浏览器抄一次 Cookie）"
                    ),
                    _ => format!("HTTP {code}：{msg}"),
                })
            }
            Err(e) => Err(format!("连不上：{e}")),
        }
    };
    let body: Value = match parse(if method == "post" {
        let text = plan["source"]["body"].as_str().unwrap_or("").trim().to_string();
        // ⚠ 必须用 send_json：ureq 的 send_string 会把 Content-Type 定成 text/plain，
        // 而龙猫这个接口**只认 application/json**——实测 text/plain 或裸 body 一律 500
        // （服务端回 {"code":500,"msg":"服务器内部错误"}），跟登录态无关，很容易误判成 Cookie 失效。
        let payload: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
        req.set("Content-Type", "application/json").send_json(payload)
    } else {
        req.call()
    }) {
        Ok(v) => v,
        Err(e) => return fail(&plan, e),
    };

    if url == uplan::URL {
        let (pack, windows) = match uplan::snapshot(&body) {
            Ok(snapshot) => snapshot,
            Err(msg) => return fail(&plan, msg),
        };
        return match commit_snapshot(&plan, |entry| {
            entry["unit"] = json!("credits");
            entry["packs"] = json!([pack]);
            entry["uplan"] = windows;
            entry["source"]["last_ok"] = json!(now_ts());
            entry["source"]["last_error"] = json!("");
        }) {
            Ok(saved) => json!({"ok": true, "msg": "已读取 U Plan 本周积分", "plan": stats(&saved)}),
            Err(msg) => json!({"ok": false, "msg": msg}),
        };
    }

    // 业务码：HTTP 200 也可能是 {"code":401,"msg":"用户未登录"}，不认这一层就会把
    // 一条错误当成"读到 0 笔"记进台账
    if let Some(code_path) = map["code"].as_str().filter(|s| !s.is_empty()) {
        let want = map["code_ok"].as_i64().unwrap_or(0);
        let got = dig(&body, code_path).and_then(|v| v.as_i64());
        if got != Some(want) {
            let msg = map["msg"]
                .as_str()
                .and_then(|p| dig(&body, p))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let hint = if got == Some(401) {
                "（登录态过期，重新从浏览器抄一次 Cookie）"
            } else {
                ""
            };
            return fail(&plan, format!("接口回 code={got:?}：{msg}{hint}"));
        }
    }

    // list 允许是一串路径：龙猫把当前正在扣的那笔单独放在 currentLot 里，
    // 只取 otherLots 会漏掉余量最少的那个主包
    let mut paths: Vec<String> = Vec::new();
    match &map["list"] {
        Value::Array(a) => {
            for x in a {
                if let Some(s) = x.as_str() {
                    paths.push(s.to_string());
                }
            }
        }
        Value::String(s) => paths.push(s.clone()),
        _ => paths.push(String::new()),
    }
    let mut rows: Vec<Value> = Vec::new();
    let mut found_list = false;
    for p in &paths {
        match dig(&body, p) {
            Some(Value::Array(a)) => { found_list = true; rows.extend(a.iter().cloned()); }
            // 单个对象也算一笔：龙猫的 data.currentLot 就是这样一个对象，
            // 只认数组会把它悄悄丢掉——而它恰恰是正在扣、余量最少的那个主包
            Some(v) if v.is_object() => rows.push(v.clone()),
            None | Some(Value::Null) if map["optional_lists"].as_array().is_some_and(|a| a.iter().any(|v| v.as_str() == Some(p)))
                || (p == "data.currentLot" && map["dedup"] == "lotId") => {}
            _ => return fail(&plan, format!("资源包列表字段缺失或格式错误：{p}")),
        }
    }
    if !found_list && rows.is_empty() {
        return fail(&plan, "接口里没找到资源包列表（map.list 路径不对？）".into());
    }
    // 去重：currentLot 有时也出现在 otherLots 里，同一个包会算两份
    if let Some(key) = map["dedup"].as_str().filter(|s| !s.is_empty()) {
        let mut seen = std::collections::HashSet::new();
        rows.retain(|r| {
            dig(r, key).filter(|v| !v.is_null()).is_none_or(|v| seen.insert(v.to_string()))
        });
    }
    // 过滤：非 ACTIVE 的包不计入余量（厂商把已作废的也留着）
    if let Some(f) = map["filter"].as_object() {
        if rows.iter().any(|row| f.keys().any(|key| dig(row, key).is_none())) {
            return fail(&plan, "资源包缺少筛选字段，请核对映射".into());
        }
        rows.retain(|r| {
            f.iter().all(|(k, want)| dig(r, k).map(|x| x == want).unwrap_or(false))
        });
    }

    let pick = |row: &Value, key: &str| -> Option<Value> {
        dig(row, map[key].as_str().filter(|p| !p.is_empty())?).cloned()
    };
    // 名称支持 `{字段}` 模板：龙猫给的是 bizOrderNo（CEP-2114…），当名字看不清
    let label_of = |row: &Value| -> String {
        let tpl = map["label"].as_str().unwrap_or("");
        if tpl.is_empty() {
            return String::new();
        }
        if !tpl.contains('{') {
            return pick(row, "label").and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
        }
        let mut out = tpl.to_string();
        for _ in 0..8 {
            let Some(a) = out.find('{') else { break };
            let Some(b) = out[a..].find('}') else { break };
            let field = out[a + 1..a + b].to_string();
            let val = dig(row, &field)
                .map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))
                .unwrap_or_default();
            out.replace_range(a..a + b + 1, &val);
        }
        out
    };
    let mut packs = Vec::new();
    for row in &rows {
        let total = pick(row, "total").and_then(|v| num(&v)).map(|n| n / scale);
        let used = pick(row, "used").and_then(|v| num(&v)).map(|n| n / scale);
        let left = pick(row, "left").and_then(|v| num(&v)).map(|n| n / scale);
        if total.is_none() && left.is_none() {
            return fail(&plan, "资源包缺少额度字段，请核对 map.total / map.left".into());
        }
        let resource_id = map["dedup"].as_str().and_then(|key| dig(row, key))
            .filter(|v| !v.is_null()).map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string()));
        let label = label_of(row);
        let exp = expires_text(pick(row, "expires").as_ref(), exp_unit);
        packs.push(json!({
            "resource_id": resource_id, "label": label, "total": total, "used": used, "left": left,
            "unit": map["unit"].as_str().unwrap_or(&unit),
            "expires_on": exp,
        }));
    }
    let period = expires_text(pick(&body, "period").as_ref(), exp_unit);
    // 补回厂商删掉的过期笔，再落盘（否则会被整批覆盖抹掉）
    merge_gone(&mut packs, plan["packs"].as_array().map(Vec::as_slice).unwrap_or(&[]),
        Local::now().naive_local());
    match commit_snapshot(&plan, |entry| {
        entry["packs"] = json!(normalize_packs(&packs, &unit));
        entry["source"]["last_ok"] = json!(now_ts());
        entry["source"]["last_error"] = json!("");
        entry["source"]["period_end"] = json!(period);
    }) {
        Ok(saved) => json!({ "ok": true, "msg": format!("读到 {} 笔资源包", packs.len()), "plan": stats(&saved) }),
        Err(e) => json!({ "ok": false, "msg": e }),
    }
}

fn fail(plan: &Value, msg: String) -> Value {
    match commit_snapshot(plan, |entry| entry["source"]["last_error"] = json!(msg)) {
        Ok(_) => json!({ "ok": false, "msg": msg }),
        Err(e) => json!({ "ok": false, "msg": e }),
    }
}

/// 后台自动抓：只碰「联网来源 + 距上次成功超过 max_age 秒」的那些。
pub fn fetch_due(max_age_secs: f64) -> usize {
    let mut n = 0;
    for p in all() {
        if p["source"]["kind"].as_str() != Some("web") {
            continue;
        }
        let last_ok = p["source"]["last_ok"].as_f64().unwrap_or(0.0);
        if last_ok > 0.0 && now_ts() - last_ok < max_age_secs {
            continue;
        }
        let id = p["id"].as_str().unwrap_or("").to_string();
        if fetch(&id)["ok"].as_bool() == Some(true) {
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 落盘位置是**全进程单一**的静态覆盖，而 cargo 默认并发跑测试：
    /// 两个测试各自 set 一次覆盖就会互相偷路径（写进 A、读成 B）。
    /// 所以凡是要读写的测试都先拿这把锁，持到测试结束。
    fn temp_store(tag: &str) -> (PathBuf, std::sync::MutexGuard<'static, ()>) {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let p = std::env::temp_dir()
            .join(format!("cockpit-plans-{}-{}.json", tag, std::process::id()));
        let _ = fs::remove_file(&p);
        set_path_override(Some(p.clone()));
        (p, guard)
    }

    #[test]
    fn dig_handles_dots_and_index() {
        let v = json!({"data": {"packs": [{"left": 3}]}});
        assert_eq!(dig(&v, "data.packs[0].left").and_then(num), Some(3.0));
        assert_eq!(dig(&v, "").is_some(), true);
        assert!(dig(&v, "data.nope").is_none());
    }

    #[test]
    fn expires_ms_becomes_minute_text() {
        let t = expires_text(Some(&json!(1764547140000i64)), "ms");
        assert!(t.len() == 16 && t.as_bytes()[4] == b'-', "got {t}");
    }

    #[test]
    fn empty_expiry_stays_empty_not_forever() {
        assert_eq!(expires_text(None, "ms"), "");
        assert_eq!(expires_text(Some(&json!(0)), "ms"), "");
    }

    #[test]
    fn stats_drop_expired_packs_from_left() {
        let plan = json!({
            "id": "p-1", "product": "X", "account": "a", "name": "n", "unit": "tokens",
            "packs": [
                {"label": "活", "total": 100, "used": 40, "left": 60, "expires_on": "2999-01-01"},
                {"label": "死", "total": 50, "used": 10, "left": 40, "expires_on": "2000-01-01"}
            ],
            "source": {"kind": "manual"}
        });
        let s = stats(&plan);
        assert_eq!(s["left"], json!(60.0));
        assert_eq!(s["expired_count"], json!(1));
        assert_eq!(s["voided"], json!(40.0));
        assert_eq!(s["expires_on"], json!("2999-01-01"));
    }

    #[test]
    fn save_requires_product_and_url_for_web() {
        let (_p, _g) = temp_store("save");
        let (ok, msg, _) = save(&json!({"product": ""}));
        assert!(!ok && msg.contains("产品名"));
        let (ok, msg, _) = save(&json!({"product": "X", "source": {"kind": "web", "url": ""}}));
        assert!(!ok && msg.contains("接口地址"));
        let (ok, _, id) = save(&json!({"product": "X", "name": "n", "unit": "tokens",
            "packs": [{"label": "a", "total": 10, "left": 10}], "source": {"kind": "manual"}}));
        assert!(ok, "{msg}");
        assert!(get(&id).is_some());
        assert_eq!(remove(&id).0, true);
        assert!(get(&id).is_none());
    }

    #[test]
    fn manual_plan_cannot_be_fetched() {
        let (_p, _g) = temp_store("fetch");
        let (_, _, id) = save(&json!({"product": "X", "source": {"kind": "manual"}}));
        assert_eq!(fetch(&id)["ok"], json!(false));
    }

    #[test]
    fn vanished_expired_packs_are_kept_but_unexpired_ones_are_not() {
        let now = NaiveDateTime::parse_from_str("2026-11-26 12:00", "%Y-%m-%d %H:%M").unwrap();
        let old = vec![
            json!({"resource_id":"426469","label":"FREE_PACK","total":10000000,"used":1732636,
                   "left":8267364,"unit":"tokens","expires_on":"2026-11-26 10:03"}),
            // 还没到期就消失的：不补（厂商提前移除，不能冒充"过期留档"）
            json!({"resource_id":"999","label":"PAID_PACK","total":100,"left":100,
                   "unit":"tokens","expires_on":"2026-12-01 23:37"}),
            // 没有到期日的：不补
            json!({"resource_id":"777","label":"X","total":5,"left":5,"unit":"tokens","expires_on":""}),
        ];
        let mut packs = vec![json!({"resource_id":"465498","label":"FREE_PACK","total":5000000,
            "used":0,"left":5000000,"unit":"tokens","expires_on":"2026-12-01 23:37"})];
        merge_gone(&mut packs, &old, now);
        assert_eq!(packs.len(), 2, "只补已过期那笔");
        let gone = packs.last().unwrap();
        assert_eq!(gone["resource_id"], json!("426469"));
        assert_eq!(gone["gone"], json!(true));
        assert_eq!(gone["left"].as_f64(), Some(8267364.0), "余额是过期前最后一次读到的");

        // 厂商又把同一笔放回来时不算重复； normalize_packs 要保住 gone 标记
        let mut again = vec![gone.clone()];
        merge_gone(&mut again, &old, now);
        assert_eq!(again.len(), 1);
        assert!(normalize_packs(&again, "tokens")[0]["gone"].as_bool().unwrap());
        assert!(!normalize_packs(&packs, "tokens")[0]["gone"].as_bool().unwrap());
    }

    #[test]
    fn totals_distinguish_zero_unknown_and_derived_usage() {
        let p = |packs: Value| stats(&json!({"packs": packs, "source": {"kind":"manual"}}));
        assert_eq!(p(json!([{"total": 10, "left": 0}]))["left"], json!(0.0));
        let mixed = p(json!([{"total":100, "used":10, "left":90}, {"total":100, "left":20}]));
        assert_eq!(mixed["pct_used"], json!(45.0));
        assert!(p(json!([{"total":100}, {"total":100, "used":10}]))["pct_used"].is_null());
        assert!(p(json!([]))["left"].is_null());
        assert_eq!(stats(&json!({"packs":[], "source":{"kind":"web", "last_ok": now_ts()}}))["left"], json!(0.0));
    }

    #[test]
    fn changed_origin_requires_new_cookie_before_any_vault_access() {
        let (_path, _guard) = temp_store("origin");
        let legacy = json!({"id":"old","product":"old","source":{"kind":"web",
            "url":"https://first.example/old", "cookie_ref":"plan:old"}});
        write(&[legacy]).unwrap();
        let item = |url: &str| json!({"id":"old","product":"new","source":{"kind":"web","url":url}});
        assert!(!save(&item("https://second.example/new")).0);
        assert!(!save(&item("https://first.example:8443/new")).0);
        assert!(!save(&item("http://first.example/new")).0);
        assert!(save(&item("https://FIRST.example:443/new")).0);
        let saved = get("old").unwrap();
        assert_eq!(saved["source"]["cookie_ref"], "plan:old");
        assert_eq!(saved["source"]["cookie_origin"], "https://first.example");
        assert!(parse_headers(r#"{"aUtHoRiZaTiOn":"value"}"#).is_err());
        assert!(parse_headers(r#"{"Referer":"https://first.example"}"#).is_ok());
    }

    #[test]
    fn late_success_or_error_cannot_undo_an_edit() {
        let (_path, _guard) = temp_store("late");
        let (_, _, id) = save(&json!({"product":"old"}));
        let snapshot = get(&id).unwrap();
        assert!(save(&json!({"id":id, "product":"edited"})).0);
        assert!(commit_snapshot(&snapshot, |p| p["packs"] = json!([])).is_err());
        assert_ne!(fail(&snapshot, "network".into())["msg"], "network");
        assert_eq!(get(&id).unwrap()["product"], "edited");
        let stale_form = json!({"id":id, "product":"stale form", "base_updated":snapshot["updated"]});
        assert!(!save(&stale_form).0);
    }

    #[cfg(windows)]
    #[test]
    fn cookie_survives_vault_reload_and_locked_edit_retains_reference() {
        const CHILD: &str = "PLAN_VAULT_REGRESSION_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let dir = tempfile::tempdir().unwrap();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact","plans::tests::cookie_survives_vault_reload_and_locked_edit_retains_reference"])
                .env(CHILD, "1").env("AGENT_COCKPIT_HOME", dir.path()).output().unwrap();
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stdout));
            return;
        }
        crate::secrets::load();
        let item = json!({"product":"fixture", "cookie":"synthetic-cookie",
            "source":{"kind":"web", "url":"https://example.invalid/quota"}});
        let (ok, msg, id) = save(&item);
        assert!(ok, "{msg}");
        let key = get(&id).unwrap()["source"]["cookie_ref"].clone();
        assert!(!fs::read_to_string(store_path()).unwrap().contains("synthetic-cookie"));
        crate::secrets::lock();
        let mut edit = item.clone();
        edit["id"] = json!(id);
        assert!(!save(&edit).0);
        edit["cookie"] = json!("");
        edit["product"] = json!("renamed");
        assert!(save(&edit).0);
        assert_eq!(get(&id).unwrap()["source"]["cookie_ref"], key);
        crate::secrets::load();
        assert_eq!(resolve_cookie(&mut get(&id).unwrap()).unwrap().as_deref(), Some("synthetic-cookie"));
        let import = store_path().with_file_name("fixture.bin");
        fs::write(&import, crate::secrets::fixture_dpapi_bytes("imported-fixture")).unwrap();
        let legacy = json!({"id":"legacy","product":"fixture","source":{"kind":"web",
            "url":"https://example.invalid/quota","cookie_file":import, "cookie_ref":""}});
        let mut list = all();
        list.push(legacy.clone());
        write(&list).unwrap();
        let mut old = legacy;
        assert_eq!(resolve_cookie(&mut old).unwrap().as_deref(), Some("imported-fixture"));
        assert_eq!(get("legacy").unwrap()["source"]["cookie_file"], "");
        fs::remove_file(import).unwrap();
        crate::secrets::lock();
        crate::secrets::load();
        assert_eq!(resolve_cookie(&mut get("legacy").unwrap()).unwrap().as_deref(), Some("imported-fixture"));
    }

    #[test]
    fn web_fetch_distinguishes_confirmed_empty_and_broken_mapping() {
        let (_path, _guard) = temp_store("empty");
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/quota", server.server_addr());
        let (_, _, id) = save(&json!({"product":"fixture", "packs":[{"left":9}],
            "source":{"kind":"web","url":url,"map":{"list":["data.current","data.others"],
                "optional_lists":["data.current"], "filter":{"status":"ACTIVE"},"left":"balance","dedup":"id"}}}));
        let responses = [
            json!({"data":{"current":13,"others":[]}}),
            json!({"data":{"current":[],"others":null}}),
            json!({"data":{"current":null,"others":[{"status":"ACTIVE","balance":5,"id":"one"}]}}),
            json!({"data":{"current":null,"others":[{"status":"EXPIRED"}]}}),
            json!({"data":{"current":null,"others":[]}}),
        ];
        let responder = std::thread::spawn(move || {
            for body in responses {
                let request = server.recv_timeout(std::time::Duration::from_secs(3)).unwrap().unwrap();
                request.respond(tiny_http::Response::from_string(body.to_string())).unwrap();
            }
        });
        assert_eq!(fetch(&id)["ok"], false);
        assert_eq!(fetch(&id)["ok"], false);
        assert_eq!(get(&id).unwrap()["packs"][0]["left"], json!(9.0));
        assert_eq!(fetch(&id)["plan"]["packs"][0]["resource_id"], "one");
        assert_eq!(fetch(&id)["plan"]["left"], json!(0.0));
        assert_eq!(fetch(&id)["plan"]["packs"], json!([]));
        responder.join().unwrap();
    }

    /// 真机用例：拿本机 plans.json 里配好的套餐真发一次请求。
    /// 默认不跑（`cargo test -- --ignored plans::tests::live`）。
    /// 它验的是接线对不对——POST + application/json + currentLot/otherLots 合并，
    /// 这三样任何一处错了都会是 500 或 0 笔。
    #[test]
    #[ignore]
    fn live_plan_fetch_works() {
        crate::secrets::load();
        let list = all();
        let Some(plan) = list.iter().find(|p| p["source"]["kind"].as_str() == Some("web")) else {
            println!("本机没有联网套餐，跳过");
            return;
        };
        let id = plan["id"].as_str().unwrap_or("");
        let out = fetch(id);
        assert_eq!(out["ok"], json!(true), "抓取失败：{}", out["msg"]);
        let got = get(id).unwrap_or_default();
        assert!(!got["packs"].as_array().map(|a| a.is_empty()).unwrap_or(true), "一笔资源包都没读到");
    }
}
