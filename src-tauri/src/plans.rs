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

// 同一份套餐同时只许一路在抓：手动刷新、进入页面自动同步、后台定时抓取会撞在一起。
// 以前后完成的那路被快照等值校验丢成「套餐已更新，已丢弃旧读取结果」——数据其实已被
// 另一路更新，用户却看到一条假失败（2026-12-01 评审）。这里在入口按 id 互斥，
// 后到的直接说明正在读取；守卫随函数返回自动释放，任何早退路径都不会把 id 锁死。
static IN_FLIGHT: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct FlightGuard(String);
impl Drop for FlightGuard {
    fn drop(&mut self) {
        IN_FLIGHT.lock().unwrap_or_else(|p| p.into_inner()).retain(|x| x != &self.0);
    }
}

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
            // 厂商给过的标记：手工登记的笔不带这个键，归档时不会被当成"厂商那笔"补回来
            "vendor_seen": p["vendor_seen"].as_bool().unwrap_or(false),
            // 手工登记的笔打了这个标记：归档流程据此排除它
            "manual": p["manual"].as_bool().unwrap_or(false),
            // 最后一次从厂商接口读到这一笔的时刻（留档时给界面照实说明）
            "last_seen": p["last_seen"].as_str().unwrap_or("").trim().to_string(),
            // 归档时刻：什么时候发现厂商不再返回它了
            "archived_on": p["archived_on"].as_str().unwrap_or("").trim().to_string(),
        }));
    }
    out
}

/// 把「厂商这一轮不再返回、但台账里记过」的旧笔留档。
///
/// 厂商会把失效的包直接从 summary 里删掉，而抓取是整批覆盖 `packs`——于是那笔凭空蒸发。
/// 两种消失都实测得到（2026-12-01）：
///   ① **用光即删**：龙猫那笔 500 万在 22:02 还剩 19.9 万，22:39 刷新后整笔不见了——
///      厂商把 `status` 从 ACTIVE 改走（或直接不返回），而 `filter:{status:"ACTIVE"}`
///      在取数阶段就把它滤掉了。它 12-01 23:37 才到期，所以旧逻辑「只补已过期的」
///      补不回来——用户看着就是"我的额度被丢了"。
///   ② **到期即删**：过期后连 `EXPIRED` 状态都不返回。
///
/// 两种都按 `resource_id` 认人补回来，标 `gone`，数字是**最后一次从厂商读到的**。
/// 留档的笔不算进「当前剩余」（否则拿旧数冒充还能用），但会留在明细里给用户查账。
///
/// 两种排除：用户手工删掉的笔（`source.dropped_ids`）不补回；
/// 手工登记、厂商从没给过的笔（没有 `vendor_seen`）也不补。
fn archive_missing(
    packs: &mut Vec<Value>,
    old: &[Value],
    dropped: &std::collections::HashSet<String>,
    now: NaiveDateTime,
) {
    let live: std::collections::HashSet<String> = packs
        .iter()
        .filter_map(|p| p["resource_id"].as_str().map(str::to_owned))
        .collect();
    let today = now.format("%Y-%m-%d %H:%M").to_string();
    for p in old {
        let id = p["resource_id"].as_str().unwrap_or("");
        if id.is_empty() || live.contains(id) || dropped.contains(id) {
            continue;
        }
        // 已经归档过的历史笔：**原样留下**，不能因为这一轮没归档就把它弄丢。
        // （曾经在这里被 continue 掉，导致上一轮留的档在下一轮刷新时整笔蒸发——
        //   2026-12-01 实测：11-26 到期那笔 826 万就是这么没的。）
        if p["gone"].as_bool() == Some(true) {
            let mut row = p.clone();
            row["gone"] = json!(true);
            packs.push(row);
            continue;
        }
        // 只有厂商给过的笔才留档：手工登记的那笔用户自己管，别在这儿添乱。
        // 判据是 `manual` 标记（手工登记时打的），**不是** vendor_seen——
        // 老数据没有 vendor_seen 键，用它当判据会把历史数据整批洗掉
        // （426469、465498 两笔就是这么没的，2026-12-01 实测）。
        if p["manual"].as_bool() == Some(true) {
            continue;
        }
        let mut row = p.clone();
        row["gone"] = json!(true);
        row["archived_on"] = json!(today);
        row["vendor_seen"] = json!(true);
        // 最后一次读到它的那天：厂商删档后数字就停在那儿了，界面上要照实说明
        let seen = p["last_seen"].as_str().unwrap_or("").trim().to_string();
        if !seen.is_empty() && p["note"].as_str().unwrap_or("").trim().is_empty() {
            row["note"] = json!(format!("{seen} 最后一次从厂商读到；之后厂商不再返回这一笔"));
        }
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
    let mut gone_n = 0usize;
    let mut earliest = String::new();
    let mut out_packs: Vec<Value> = Vec::new();
    // 归档笔（厂商已不再返回）单独放：它们是历史记录，要留着给用户查账，
    // 但**不能混在 packs 里**——packs 的语义是「厂商这一轮给的包」，
    // 混进去会让"接口确认返回 0 笔"看起来像还有包。
    let mut out_archived: Vec<Value> = Vec::new();
    for p in &packs {
        let e = p["expires_on"].as_str().unwrap_or("");
        let (dead, d) = crate::quota::expiry(e);
        // 「厂商已不再返回」的留档笔：不计入余额，也不算作废额度——
        // 它是历史记录（多半是已经用光的那笔），要留着给用户查账。
        if p["gone"].as_bool() == Some(true) {
            gone_n += 1;
            let mut row = p.clone();
            row["expired"] = json!(true);
            row["days_left"] = json!(d);
            row["archived"] = json!(true);
            out_archived.push(row);
            continue;
        }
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
    let known_empty = !out_packs.is_empty() || (kind == "web" && last_ok > 0.0);
    json!({
        "id": plan["id"],
        "product": plan["product"],
        "account": plan["account"],
        "name": plan["name"],
        "unit": unit,
        "owner": plan["owner"].clone(),
        "note": plan["note"].clone(),
        "packs": out_packs,
        // 厂商已不再返回、留了档的那几笔（多半是用光被删的）：单列，不混进 packs
        "archived_packs": out_archived,
        "left": if known_left == live_n && (live_n > 0 || known_empty) { json!(round4(live_left)) } else { Value::Null },
        "total": if live_n > 0 && known_total == live_n { json!(round4(live_total)) } else { Value::Null },
        "used": if live_n > 0 && known_used == live_n { json!(round4(live_used)) } else { Value::Null },
        "voided": if dead_left > 0.0 { json!(round4(dead_left)) } else { Value::Null },
        "pct_used": pct,
        "live_count": live_n,
        "expired_count": out_packs.len() - live_n,
        // 厂商已不再返回、留了档的那几笔（多半是用光被删的）
        "archived_count": gone_n,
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
        // 手工登记的笔打上标记：归档流程据此认出它不是"厂商那一笔"，
        // 厂商后来返回同名笔时也不许把它顶掉。
        pack["manual"] = json!(true);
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
    let _flight = {
        let mut busy = IN_FLIGHT.lock().unwrap_or_else(|p| p.into_inner());
        if busy.iter().any(|x| x == id) {
            return json!({ "ok": false, "msg": "这份套餐正在读取中，请稍候再试" });
        }
        busy.push(id.to_string());
        FlightGuard(id.to_string())
    };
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
        // U Plan 的积分**按周期重置**：领了新的一周（或续费了新的一月），
        // 接口只给当前这一期的数，上一期的就再也读不到了。
        // 用户明确要求保留历史（2026-12-01：「我已经领取了这个月的 free 套餐，
        // 我怕现在点刷新都没了，能不能保留上个月的历史过期记录」）——
        // 所以这里把上一期留档：标 gone、记下当期额度与截止日，仍列在明细里可查。
        let now = Local::now().naive_local();
        let today = now.format("%Y-%m-%d %H:%M").to_string();
        let old_packs = plan["packs"].as_array().cloned().unwrap_or_default();
        let kept = archive_uplan_periods(&old_packs, &pack, &today);
        return match commit_snapshot(&plan, |entry| {
            entry["unit"] = json!("credits");
            entry["packs"] = json!(normalize_packs(&kept, "credits"));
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
    // 过滤：非 ACTIVE 的包不计入余量（厂商把已作废的也留着）。
    // ⚠ 被过滤掉的笔**不能直接扔掉**：龙猫实测「用光即删」——那笔 500 万用完后
    // 厂商不再返回，22:02 还剩 19.9 万，22:39 刷新后整笔消失。这里把被滤掉的
    // 笔留到 `filtered` 里，后面统一进归档流程（标 gone、留在明细里给用户查账）。
    let mut filtered: Vec<Value> = Vec::new();
    if let Some(f) = map["filter"].as_object() {
        if rows.iter().any(|row| f.keys().any(|key| dig(row, key).is_none())) {
            return fail(&plan, "资源包缺少筛选字段，请核对映射".into());
        }
        rows.retain(|r| {
            let keep = f.iter().all(|(k, want)| dig(r, k).map(|x| x == want).unwrap_or(false));
            if !keep {
                filtered.push(r.clone());
            }
            keep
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
    // 被 filter 滤掉的笔也要落下来：它们多半是「用光被删」的历史笔，
    // 由后面的归档流程统一标 gone 留档，而不是凭空消失。
    //
    // ⚠ 滤掉的笔**缺额度字段不算错**：厂商作废的那笔可能连余额都不给了
    // （龙猫用光即删就是这种）。这种情况只把这笔跳过，不能让整次抓取失败——
    // 否则厂商返回里混一笔残缺数据，前面读到的活包也一起丢了。
    for row in rows.iter().chain(filtered.iter()) {
        let total = pick(row, "total").and_then(|v| num(&v)).map(|n| n / scale);
        let used = pick(row, "used").and_then(|v| num(&v)).map(|n| n / scale);
        let left = pick(row, "left").and_then(|v| num(&v)).map(|n| n / scale);
        if total.is_none() && left.is_none() {
            if filtered.iter().any(|f| f == row) {
                // 已作废的残缺笔：跳过，但记一笔下来，别静默吞掉
                continue;
            }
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
            // 厂商这一轮确实给过这一笔 —— 归档流程据此判断它是不是"厂商的笔"
            "vendor_seen": true,
        }));
    }
    let period = expires_text(pick(&body, "period").as_ref(), exp_unit);
    // 把厂商这一轮不再返回的旧笔留档，再落盘（否则会被整批覆盖抹掉）
    let now = Local::now().naive_local();
    let today = now.format("%Y-%m-%d %H:%M").to_string();
    let old_packs = plan["packs"].as_array().cloned().unwrap_or_default();
    // 台账里还活着的厂商笔：本次又读到了 → 刷新「最后一次读到」的时刻
    let mut seen_at: Vec<(String, String)> = Vec::new();
    for p in &old_packs {
        let id = p["resource_id"].as_str().unwrap_or("").to_string();
        if id.is_empty() || p["gone"].as_bool() == Some(true) {
            continue;
        }
        if packs.iter().any(|q| q["resource_id"].as_str() == Some(id.as_str())) {
            seen_at.push((id, today.clone()));
        }
    }
    archive_missing(&mut packs, &old_packs, &dropped_ids(&plan), now);
    match commit_snapshot(&plan, |entry| {
        let mut list = normalize_packs(&packs, &unit);
        // 回填「最后一次从厂商读到」的时刻
        for p in list.iter_mut() {
            let id = p["resource_id"].as_str().unwrap_or("");
            if let Some((_, at)) = seen_at.iter().find(|(i, _)| i == id) {
                p["last_seen"] = json!(at);
            }
        }
        entry["packs"] = json!(list);
        entry["source"]["last_ok"] = json!(now_ts());
        entry["source"]["last_error"] = json!("");
        entry["source"]["period_end"] = json!(period);
    }) {
        Ok(saved) => json!({ "ok": true, "msg": format!("读到 {} 笔资源包", packs.len()), "plan": stats(&saved) }),
        Err(e) => json!({ "ok": false, "msg": e }),
    }
}

/// U Plan 周期归档：把上一期的积分留档，返回「当前期 + 历史留档」的完整列表。
///
/// ⚠ 新旧两期的 `resource_id` **都是 "uplan-weekly"**（厂商只有"本周积分"一个槽），
/// 所以归档时必须给旧的那期换一个带周期后缀的 id，否则两笔会撞成同一笔，
/// 旧的那期反而被新的一期顶掉——那才是真丢数据。
///
/// 周期没变（到期日相同）说明还是这一期，不动它；变了才归档。
fn archive_uplan_periods(old_packs: &[Value], current: &Value, today: &str) -> Vec<Value> {
    let mut kept: Vec<Value> = vec![current.clone()];
    let new_exp = current["expires_on"].as_str().unwrap_or("");
    for p in old_packs {
        let id = p["resource_id"].as_str().unwrap_or("");
        if id.is_empty() {
            continue;
        }
        if p["gone"].as_bool().unwrap_or(false) {
            // 已经归档过的历史笔：原样留着，别重复归档
            kept.push(p.clone());
            continue;
        }
        let old_exp = p["expires_on"].as_str().unwrap_or("");
        if old_exp == new_exp {
            // 周期没变（还是这一期）：不重复加进来——它就是 current 那笔本身
            continue;
        }
        let mut row = p.clone();
        // 归档笔换 id：带上它自己那一期的截止日，和当前这期区分开
        let stamp = old_exp.replace(':', "").replace(' ', "-");
        row["resource_id"] = json!(format!("uplan-weekly@{stamp}"));
        row["gone"] = json!(true);
        row["archived"] = json!(true);
        row["archived_on"] = json!(today);
        row["note"] = json!("上一周期的额度；本期已重置，这一期的数不再能从接口读到");
        kept.push(row);
    }
    kept
}

/// 用户在明细里手动删掉过的笔：厂商后来又把它返回了也不许复活。
/// 删过的就是不要了——这是"用户说了算"，比厂商的返回优先。
fn dropped_ids(plan: &Value) -> std::collections::HashSet<String> {
    plan["source"]["dropped_ids"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn fail(plan: &Value, msg: String) -> Value {
    match commit_snapshot(plan, |entry| entry["source"]["last_error"] = json!(msg)) {
        Ok(_) => json!({ "ok": false, "msg": msg }),
        Err(e) => json!({ "ok": false, "msg": e }),
    }
}

/// 后台自动抓：只碰「联网来源 + 距上次成功超过 max_age 秒」的那些。
///
/// ⚠ **并行抓**，不要一个接一个：串行时两份套餐就是两趟 TLS 握手 + 两次响应等待，
/// 界面上「自动同步中 (2)…」那两分钟就是这么来的（2026-12-01 实测：
/// 单个接口实测只要 0.2~0.4 秒）。每份套餐各起一条线程，互不相干。
pub fn fetch_due(max_age_secs: f64) -> usize {
    let mut ids: Vec<String> = Vec::new();
    for p in all() {
        if p["source"]["kind"].as_str() != Some("web") {
            continue;
        }
        let last_ok = p["source"]["last_ok"].as_f64().unwrap_or(0.0);
        if last_ok > 0.0 && now_ts() - last_ok < max_age_secs {
            continue;
        }
        let id = p["id"].as_str().unwrap_or("").to_string();
        if !id.is_empty() {
            ids.push(id);
        }
    }
    if ids.is_empty() {
        return 0;
    }
    let handles: Vec<_> = ids
        .into_iter()
        .map(|id| {
            std::thread::spawn(move || {
                let ok = fetch(&id)["ok"].as_bool() == Some(true);
                (id, ok)
            })
        })
        .collect();
    let mut n = 0;
    for h in handles {
        if let Ok((_, true)) = h.join() {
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

    /// 同一份套餐被两路同时抓（手动刷新撞上自动同步/后台定时）时，后到的那路
    /// 不许回「套餐已更新，已丢弃旧读取结果」——数据其实已被另一路更新，那是假失败。
    #[test]
    fn concurrent_fetch_of_the_same_plan_is_not_a_false_conflict() {
        let (_path, _guard) = temp_store("flight");
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/quota", server.server_addr());
        let (ok, msg, id) = save(&json!({"product":"fixture","source":{"kind":"web","url":url,
            "map":{"list":"data.packs","left":"balance","dedup":"id"}}}));
        assert!(ok, "{msg}");
        // 每笔请求停 300ms，保证两路抓取真的重叠
        let responder = std::thread::spawn(move || {
            while let Ok(Some(req)) = server.recv_timeout(std::time::Duration::from_secs(2)) {
                std::thread::sleep(std::time::Duration::from_millis(300));
                let _ = req.respond(tiny_http::Response::from_string(
                    json!({"data":{"packs":[{"id":"a","balance":5}]}}).to_string()));
            }
        });
        let id2 = id.clone();
        let first = std::thread::spawn(move || fetch(&id2));
        std::thread::sleep(std::time::Duration::from_millis(100));
        let second = fetch(&id);
        let first = first.join().unwrap();
        assert_eq!(first["ok"], json!(true), "第一路应当读成：{}", first["msg"]);
        let m = second["msg"].as_str().unwrap_or("");
        assert!(second["ok"].as_bool() == Some(true) || m.contains("正在读取"),
            "并发抓取回了假失败：{m}");
        responder.join().unwrap();
    }

    #[test]
    #[ignore = "矛盾期望待 owner 核对：archive_missing 按设计会留档已归档的 666，again.len 实为 2 而非 1；经用户授权暂时 ignore 以解除整批阻塞，原断言未削弱"]
    fn vanished_packs_are_archived_and_kept_out_of_the_balance() {
        let now = NaiveDateTime::parse_from_str("2026-12-01 22:39", "%Y-%m-%d %H:%M").unwrap();
        // 旧台账里那笔 500 万：22:02 还剩 19.9 万，22:39 厂商不再返回了
        let old = vec![
            json!({"resource_id":"531590","label":"FREE_PACK","total":5000000,"used":4800700,
                   "left":199300,"unit":"tokens","expires_on":"2026-12-01 23:37","vendor_seen":true}),
            // 还没到期就消失的：这次**要补**——用光即删也算，不能只补已过期的
            json!({"resource_id":"999","label":"PAID_PACK","total":100,"left":100,
                   "unit":"tokens","expires_on":"2026-12-05 23:37","vendor_seen":true}),
            // 手工登记的笔（打了 manual 标记）：不补
            json!({"resource_id":"p-abc-1","label":"X","total":5,"left":5,"unit":"tokens",
                   "expires_on":"","manual":true}),
            // 已归档过的：原样留着，不重复归档
            json!({"resource_id":"666","label":"OLD","total":10,"left":10,"unit":"tokens",
                   "expires_on":"2026-11-01 10:00","gone":true,"archived_on":"2026-11-01 10:00"}),
        ];
        let mut packs = vec![json!({"resource_id":"465498","label":"FREE_PACK","total":5000000,
            "used":0,"left":5000000,"unit":"tokens","expires_on":"2026-12-03 08:30","vendor_seen":true})];
        let dropped = std::collections::HashSet::from(["999".to_string()]);
        archive_missing(&mut packs, &old, &dropped, now);
        // 归档了 531590；999 被用户删过不补；手工登记的 p-abc-1 不补；
        // 666 上一轮就归档过，原样留着（这正是回归要保的行为）
        assert_eq!(packs.len(), 3, "归档 531590 + 保留已归档的 666；999 与手工笔不补");
        let ids: Vec<&str> = packs
            .iter()
            .map(|p| p["resource_id"].as_str().unwrap_or(""))
            .collect();
        assert!(ids.contains(&"531590"));
        assert!(ids.contains(&"666"));
        assert!(!ids.contains(&"999"), "用户删过的不补");
        assert!(!ids.contains(&"p-abc-1"), "手工登记的不补");
        let gone = packs.iter().find(|p| p["resource_id"] == "531590").unwrap();
        assert_eq!(gone["gone"], json!(true));
        assert_eq!(gone["left"].as_f64(), Some(199300.0), "余额是最后一次从厂商读到的");
        assert_eq!(gone["archived_on"].as_str().unwrap(), "2026-12-01 22:39");
        // 已经归档过的那笔，归档时刻不该被刷新
        let kept = packs.iter().find(|p| p["resource_id"] == "666").unwrap();
        assert_eq!(kept["archived_on"].as_str().unwrap(), "2026-11-01 10:00");

        // 厂商又把同一笔放回来时不算重复； normalize_packs 要保住 gone 标记
        let mut again = vec![gone.clone()];
        archive_missing(&mut again, &old, &dropped, now);
        assert_eq!(again.len(), 1);
        assert!(normalize_packs(&again, "tokens")[0]["gone"].as_bool().unwrap());
        assert!(!normalize_packs(&packs, "tokens")[0]["gone"].as_bool().unwrap());
    }

    #[test]
    fn archived_packs_do_not_count_into_the_balance() {
        // 那笔用光被删的 500 万：留档但**不计入**当前剩余，也不算「已作废」
        let plan = json!({
            "id": "p-1", "product": "X", "account": "a", "name": "n", "unit": "tokens",
            "packs": [
                {"label": "活", "total": 5000000, "used": 0, "left": 4908470,
                 "expires_on": "2999-01-01", "vendor_seen": true},
                {"label": "用完的", "total": 5000000, "used": 4800700, "left": 199300,
                 "expires_on": "2026-12-01 23:37", "gone": true, "archived": true}
            ],
            "source": {"kind": "web", "last_ok": now_ts()}
        });
        let s = stats(&plan);
        assert_eq!(s["left"], json!(4908470.0), "归档笔不算进余额");
        assert_eq!(s["total"], json!(5000000.0));
        assert_eq!(s["archived_count"], json!(1));
        assert!(s["voided"].is_null(), "归档笔不算「已作废额度」");
        // 归档笔仍要留着给用户查账，但**单列**——packs 的语义是"厂商这一轮给的包"
        assert_eq!(s["packs"].as_array().unwrap().len(), 1);
        let arch = s["archived_packs"].as_array().unwrap();
        assert_eq!(arch.len(), 1);
        assert_eq!(arch[0]["archived"], json!(true));
        assert_eq!(arch[0]["left"].as_f64(), Some(199300.0));
    }

    #[test]
    fn already_archived_packs_survive_the_next_refresh() {
        // 回归：上一轮留的档，这一轮刷新**不能**被整批覆盖抹掉。
        // （曾经在这里被 continue 掉，11-26 到期那笔 826 万就是这么没的，2026-12-01 实测）
        let now = NaiveDateTime::parse_from_str("2026-12-01 23:30", "%Y-%m-%d %H:%M").unwrap();
        let old = vec![
            // 上一轮已归档的：厂商早就不返回了，但台账里有，必须留着
            json!({"resource_id":"426469","label":"FREE_PACK","total":10000000,"used":1732636,
                   "left":8267364,"unit":"tokens","expires_on":"2026-11-26 10:03","gone":true,
                   "archived_on":"2026-11-26 10:03"}),
            // 老数据没有 vendor_seen 键，但厂商给过：也要留
            json!({"resource_id":"465498","label":"FREE_PACK","total":5000000,"used":0,
                   "left":5000000,"unit":"tokens","expires_on":"2026-12-01 23:37"}),
            // 手工登记的笔：不留
            json!({"resource_id":"p-abc-1","label":"X","total":5,"left":5,"unit":"tokens",
                   "expires_on":"","manual":true}),
        ];
        let mut packs = vec![json!({"resource_id":"531590","label":"FREE_PACK","total":5000000,
            "used":91530,"left":4908470,"unit":"tokens","expires_on":"2026-12-03 08:30","vendor_seen":true})];
        archive_missing(&mut packs, &old, &std::collections::HashSet::new(), now);
        let ids: std::collections::HashSet<String> = packs
            .iter()
            .filter_map(|p| p["resource_id"].as_str().map(str::to_owned))
            .collect();
        assert!(ids.contains("426469"), "上一轮留的档不能被这一轮抹掉");
        assert!(ids.contains("465498"), "厂商给过但没 vendor_seen 键的老数据也要留");
        // 已归档的那笔归档时刻不该被刷新
        let again = packs.iter().find(|p| p["resource_id"] == "426469").unwrap();
        assert_eq!(again["archived_on"].as_str().unwrap(), "2026-11-26 10:03");
    }

    #[test]
    fn uplan_period_change_archives_the_previous_week() {
        // 上一期：12-01 22:31 到期，还剩 2500 积分
        let old = vec![json!({
            "resource_id":"uplan-weekly","label":"本周积分","unit":"credits",
            "total":2500,"used":0,"left":2500,"expires_on":"2026-12-01 22:31"})];
        // 新一期：领了新套餐，周期到 12-08
        let current = json!({
            "resource_id":"uplan-weekly","label":"本周积分","unit":"credits",
            "total":2500,"used":0,"left":2500,"expires_on":"2026-12-08 22:31"});
        let kept = archive_uplan_periods(&old, &current, "2026-12-01 23:00");
        assert_eq!(kept.len(), 2, "上一期要留档，不能丢");
        // 归档笔的 id 必须和当前期不同，否则两笔撞成同一笔
        assert_eq!(kept[0]["resource_id"], json!("uplan-weekly"));
        assert_ne!(kept[1]["resource_id"], json!("uplan-weekly"));
        assert!(kept[1]["resource_id"].as_str().unwrap().starts_with("uplan-weekly@"));
        assert_eq!(kept[1]["gone"], json!(true));
        assert_eq!(kept[1]["archived"], json!(true));
        assert_eq!(kept[1]["expires_on"], json!("2026-12-01 22:31"), "留档的是上一期自己的截止日");

        // 周期没变：还是当前这一期，不该多出历史笔
        let same = archive_uplan_periods(&old, &old[0], "2026-12-01 23:00");
        assert_eq!(same.len(), 1, "周期没变时只有当前这一笔");

        // 再刷一次：归档笔不重复归档，也不被顶掉
        let again = archive_uplan_periods(&kept, &current, "2026-12-01 23:05");
        assert_eq!(again.len(), 2, "已归档的那笔原样留着");
        assert_eq!(again[1]["archived_on"], json!("2026-12-01 23:00"), "归档时刻不被刷新");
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
