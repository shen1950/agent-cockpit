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
mod antdigital;
mod longcat;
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
    // 中转站那一族：不是「猜的接口」，是 2026-12-12 实测三家站点的真实形态
    // （见 relay.rs 的 FRAMEWORKS）。登记时选哪个框架，checkin 字段就按哪套填，
    // 不用再手抄路径。
    let relay_family: Vec<Value> = crate::relay::FRAMEWORKS
        .iter()
        .map(|f| {
            json!({
                "id": format!("relay-{}", f.id),
                "product": f.label,
                "name": "中转站余额",
                "unit": f.unit,
                "homepage": "",
                "kind": "relay",
                "framework": f.id,
                "checkin": {
                    "enabled": true,
                    "framework": f.id,
                    "status_path": f.status_path,
                    "claim_path": f.claim_path,
                    "status_method": f.status_method,
                    "claim_method": f.claim_method,
                    "user_header": f.user_header,
                    "unit": f.unit,
                    "page": f.page,
                },
                "hint": format!(
                    "{}。填站点根地址 + 访问令牌（浏览器 localStorage 里的 auth_token）。{}",
                    f.label, f.note
                ),
            })
        })
        .collect();
    let mut all: Vec<Value> = vec![
        // 2026-11-23 抓通的真实接口（情报见
        // projects/01-agent-tooling/longcat-quota/LONGCAT_QUOTA_API.md）。
        // 三个坑都写进配置里了：① 请求是 POST 带 {}；② 资源包分 currentLot 与
        // otherLots 两处，要合并去重（只读 otherLots 会漏掉正在扣的主包）；
        // ③ expireTime 是北京时间字符串，不是毫秒。
        json!({ "id": "longcat", "product": "LongCat 龙猫", "name": "Token 资源包", "unit": "tokens",
          "homepage": "https://longcat.chat/platform/usage",
          "hint": "Cookie 要含 passport_token_key；过期后重新从浏览器抄一次。同一份登录态还会读「免费模型每日额度」（LongCat-2.6-Flash-Preview 每天 500 万，0 点重置）。",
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
          } }),
        uplan::preset(),
        // 蚂蚁 MaaS Token 套餐：接口形态来自控制台前端包（2026-12-20），未登录的 403 已实测。
        // 读取要连问接口，plans/antdigital.rs 按 URL 认人；这里只登记第一步（问租户）的 URL。
        antdigital::preset(),
        json!({ "id": "bailian", "product": "阿里云百炼", "name": "Token Plan", "unit": "tokens",
          "homepage": "https://bailian.console.aliyun.com/",
          "hint": "百炼用量页同样走登录态；Plan Credits 的百分比与 Resets 时间取到期字段。" }),
    ];
    all.extend(relay_family);
    all.push(json!({ "id": "manual", "product": "", "name": "", "unit": "tokens",
          "homepage": "",
          "hint": "手工登记：随时可改，不联网。适合接口还没接通的套餐先看起来。" }));
    json!(all)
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
            // 这里是**白名单**：不在表里的字段界面上就是 undefined。
            // 中转站那几个一直没加，导致前端 `!!src.token_ref` 永远为假 →
            // 卡片永远显示「登录」、签到按钮从不出现（2026-12-14 用户：
            // 「既然都显示了，至少应该有打开窗口和签到两个按钮吧，只有一个登录算什么」）。
            // 令牌指针本身不外传，只给布尔值。
            "has_token": !src["token_ref"].as_str().unwrap_or("").is_empty(),
            "framework": src["framework"],
            "checkin_user_id": src["checkin"]["user_id"],
            "checkin_note": src["checkin_note"],
            "checkin_signed_today": src["checkin_signed_today"],
            // 站方签到功能开没开（false = 暂时关闭）。null/缺省按未知处理，不当成关闭。
            "checkin_enabled": src["checkin_enabled"],
            "checkin_times": src["checkin_times"],
            "checkin_awarded": src["checkin_awarded"],
            "checkin_error": src["checkin_error"],
            // 补满式签到的额度构成（只有 claim-page 有，别的框架是 null）。
            // 套餐详情页要照站方页面的样子画「每日额度剩余 / 今天可领 / 永久额度」
            // （2026-12-16 老师：「这么大空间呢，自己画一个类似的不行吗」）。
            "topup": src["topup"],
        },
        "uplan": plan.get("uplan"),
        // 龙猫的第二块账：免费模型每日额度。**不参与** left/total/pct 合计，
        // 也不算临期——它每天 0 点清零，没有「到期日」这回事。
        "free_model": plan.get("free_model"),
        "stale": stale,
        "created": plan["created"],
        "updated": plan["updated"],
    })
}

/// 登录该去哪个页面：presets 里登记了官网首页的用首页（登录态落在主域），
/// 没登记的自定义产品回落到接口地址的同源根，让用户在窗里自己走到登录页。
pub fn login_url(plan: &Value) -> String {
    let product = plan["product"].as_str().unwrap_or("");
    if let Some(pre) = presets().as_array().unwrap_or(&Vec::new()).iter().find(|p| p["product"].as_str() == Some(product)) {
        let home = pre["homepage"].as_str().unwrap_or("");
        if !home.is_empty() {
            return home.to_string();
        }
    }
    let url = plan["source"]["url"].as_str().unwrap_or("");
    tauri::Url::parse(url)
        .ok()
        .map(|u| u.origin().ascii_serialization())
        .filter(|o| o != "null")
        .unwrap_or_else(|| url.to_string())
}

pub fn view() -> Value {
    let plans: Vec<Value> = all().iter().map(stats).collect();
    json!({
        "plans": plans,
        "presets": presets(),
        // 中转站框架表（Sub2API 三套 + New API）：界面拿它画「框架」选择器，
        // 也给签到页认出「这份套餐能不能签」
        "frameworks": crate::relay::presets(),
        "now": now_ts(),
    })
}

/// 所有中转站套餐（供签到页/自动签到遍历）。按登记顺序返回原始记录。
pub fn relay_plans() -> Vec<Value> {
    all().into_iter()
        .filter(|p| p["source"]["kind"].as_str() == Some("relay"))
        .collect()
}

/// 中转站「登录会话」该落在哪个页面：框架登记的 page 优先，
/// 没登记就回落到站点根。登录一次之后 token 就进了该站的 localStorage。
/// 中转站「登录会话」该落在哪个页面。
///
/// 关键是 `/login`：token 只有在**登录表单提交后**才写进 localStorage。
/// 直接导航到签到页（/checkin/）在未登录时只是个"请先登录"的空壳，
/// 用户在里面找不到登录框——2026-12-12 她就是这样"登录进去了还读不到"。
/// 所以：没有令牌 → 直接去 /login；已有令牌 → 去签到页方便看状态。
pub fn relay_login_url(plan: &Value) -> String {
    let base = plan["source"]["url"].as_str().unwrap_or("").trim_end_matches('/');
    if base.is_empty() {
        return String::new();
    }
    let has_token = !plan["source"]["token_ref"].as_str().unwrap_or("").is_empty();
    if !has_token {
        return format!("{base}/login");
    }
    let page = relay_framework(plan)
        .ok()
        .map(|f| f.page)
        .filter(|p| !p.is_empty())
        .unwrap_or("/");
    format!("{base}{page}")
}

/// 从共享会话窗把 token 取回来存进保管箱（用户在该站登录过一次之后）。
/// 这是中转站唯一「自动」的凭据获取方式：token 在 localStorage，cookie 读不到。
pub fn capture_relay_token(plan_id: &str) -> Value {
    let Some(plan) = get(plan_id) else {
        return json!({ "ok": false, "msg": "没找到这位套餐" });
    };
    if plan["source"]["kind"].as_str() != Some("relay") {
        return json!({ "ok": false, "msg": "这份不是中转站套餐" });
    }
    let base = plan["source"]["url"].as_str().unwrap_or("");
    if base.is_empty() {
        return json!({ "ok": false, "msg": "先填站点地址" });
    }
    let app = match crate::plans_session::handle() {
        Ok(h) => h,
        Err(e) => return json!({ "ok": false, "msg": e }),
    };
    let token = match crate::plans_session::read_local_storage(app, base, "auth_token") {
        Ok(t) => t,
        Err(e) => return json!({ "ok": false, "msg": e }),
    };
    // access_token 时效很短（omniai 那份带 token_expires_at，几分钟到几小时就废）。
    // 必须连 refresh_token 一起取，否则取到的是一次性令牌：登录成功、当场能读，
    // 过一阵就 401——这就是 2026-12-12「登录进去了也读不了额度」的真正原因。
    // refresh_token 缺失不算错（有的部署不用它），但要把话说清楚。
    let refresh = crate::plans_session::read_local_storage(app, base, "refresh_token").unwrap_or_default();
    let _guard = LEDGER.lock().unwrap_or_else(|p| p.into_inner());
    let mut list = match read_list() { Ok(v) => v, Err(e) => return json!({ "ok": false, "msg": e }) };
    let Some(idx) = list.iter().position(|p| p["id"].as_str() == Some(plan_id)) else {
        return json!({ "ok": false, "msg": "套餐已删除" });
    };
    let old_ref = list[idx]["source"]["token_ref"].as_str().unwrap_or("").to_string();
    let old_refresh = list[idx]["source"]["refresh_ref"].as_str().unwrap_or("").to_string();
    let new_ref = match store_token(plan_id, &token) {
        Ok(v) => v,
        Err(e) => return json!({ "ok": false, "msg": e }),
    };
    let new_refresh = if refresh.trim().is_empty() {
        String::new()
    } else {
        match store_token(plan_id, refresh.trim()) {
            Ok(v) => v,
            Err(e) => { let _ = forget_cookie(&new_ref); return json!({ "ok": false, "msg": e }); }
        }
    };
    list[idx]["source"]["token_ref"] = json!(new_ref);
    list[idx]["source"]["refresh_ref"] = json!(if new_refresh.is_empty() { old_refresh.clone() } else { new_refresh.clone() });
    list[idx]["source"]["last_error"] = json!("");
    list[idx]["updated"] = json!(now_ts());
    if let Err(e) = write(&list) {
        let _ = forget_cookie(&new_ref);
        if !new_refresh.is_empty() { let _ = forget_cookie(&new_refresh); }
        return json!({ "ok": false, "msg": e });
    }
    if !old_ref.is_empty() { let _ = forget_cookie(&old_ref); }
    if !new_refresh.is_empty() && !old_refresh.is_empty() { let _ = forget_cookie(&old_refresh); }
    json!({ "ok": true, "msg": if new_refresh.is_empty() {
                "已取到访问令牌（这个站没给 refresh_token，过期后要重新取一次）"
            } else {
                "已取到访问令牌与刷新令牌"
            },
            "id": plan_id, "preview": mask(&token), "has_refresh": !new_refresh.is_empty() })
}

/// 用 refresh_token 换一把新的 access_token。
///
/// 只在 relay_status 拿到 401 时调用：转成新令牌写回保管箱，调用方重试一次。
/// 失败就把原因原样带出去（「refresh 也过期了，重新登录取一次」），
/// **不静默退回旧令牌再试**——那样只会多一次 401，把真正的原因埋掉。
fn refresh_relay_token(plan: &Value) -> Result<String, String> {
    let src = &plan["source"];
    let base = src["url"].as_str().unwrap_or("");
    // ⚠ 台账里的刷新令牌**指不动**时，回落到登录流程存的那份（2026-12-15 openminds）。
    //
    // 两种「指不动」都要回落，不能只看字段是不是空：
    //   ① refresh_ref 是空的 —— 换令牌时没带新的 refresh，被 `save_relay_setup` 清掉了；
    //   ② refresh_ref **有值但保管箱里没这个键**（**指针悬空**）——
    //      2026-12-15 实测：台账写着 `relay-token:p-...-1`，保管箱里查无此键。
    //
    // ⚠ **两边都要试，谁活着用谁**（不预设谁是权威）：
    // 实测发现两边的存活状态会**互换** —— 续期时只写台账、同时把旧的从保管箱删掉，
    // 于是「登录流程那份」可能先失效；而清理旧记录那次，死的反而是台账那份。
    // 谁都别硬信，挨个试。
    let mut candidates: Vec<String> = Vec::new();
    let ledger_key = src["refresh_ref"].as_str().unwrap_or("").trim().to_string();
    if !ledger_key.is_empty() {
        candidates.push(ledger_key);
    }
    let setup_key = crate::relay_setup::refresh_ref_for(base);
    if !setup_key.is_empty() && !candidates.contains(&setup_key) {
        candidates.push(setup_key);
    }
    if candidates.is_empty() {
        return Err("这个站没有提供刷新令牌，只能重新登录一次".into());
    }
    // 挨个试：保管箱里真有的那个才用
    let mut refresh = String::new();
    for k in &candidates {
        if let Some(v) = crate::secrets::get(k).filter(|s| !s.trim().is_empty()) {
            refresh = v;
            break;
        }
    }
    if refresh.is_empty() {
        // 指针都悬空：报清楚是哪几个键指不动
        return Err(format!(
            "保管箱里找不到刷新令牌（台账与登录记录里的指针都指不动：{}）——请重新登录一次",
            candidates.join("、")
        ));
    }
    let fw = relay_framework(plan)?;
    // 协议细节统一交给 relay::refresh_token（它会把 404 和 401 分开报）
    let (access, new_refresh) = crate::relay::refresh_token(fw, base, &refresh)?;

    // 换新：写进保管箱，台账指针同步更新
    let _guard = LEDGER.lock().unwrap_or_else(|p| p.into_inner());
    let id = plan["id"].as_str().unwrap_or("");
    let mut list = read_list()?;
    let Some(idx) = list.iter().position(|p| p["id"].as_str() == Some(id)) else {
        return Err("套餐已删除".into());
    };
    let old_token = list[idx]["source"]["token_ref"].as_str().unwrap_or("").to_string();
    let old_refresh = list[idx]["source"]["refresh_ref"].as_str().unwrap_or("").to_string();
    let new_token_ref = store_token(id, &access)?;
    let new_refresh_ref = if new_refresh.trim().is_empty() {
        old_refresh.clone()
    } else {
        store_token(id, new_refresh.trim())?
    };
    list[idx]["source"]["token_ref"] = json!(new_token_ref);
    if !new_refresh_ref.is_empty() {
        list[idx]["source"]["refresh_ref"] = json!(new_refresh_ref);
    }
    list[idx]["updated"] = json!(now_ts());
    write(&list)?;
    // ⚠ **两边都要写**：台账（plans.json）和登录流程（relay-setup.json）各存一份指针。
    //
    // 只写台账的后果（2026-12-15 openminds 实测）：登录流程那份还指着**旧令牌**，
    // 而旧令牌已经被 `forget_cookie` 从保管箱删了 → 那份指针**悬空**。
    // 下次令牌再过期时，回落逻辑找的是「登录流程那份」→ 找到的是悬空指针 → 续期又失败。
    // 两边必须指向同一把（新的）令牌。
    crate::relay_setup::update_token_refs(
        base,
        &new_token_ref,
        if new_refresh_ref.is_empty() { "" } else { &new_refresh_ref },
    );
    if !old_token.is_empty() && old_token != new_token_ref { let _ = forget_cookie(&old_token); }
    if !old_refresh.is_empty() && old_refresh != new_refresh_ref { let _ = forget_cookie(&old_refresh); }
    Ok(access)
}

/// 掩码预览：界面上确认「取到的是哪一把」，但不把明文送到前端。
fn mask(s: &str) -> String {
    let t = s.trim();
    if t.len() <= 12 {
        return "•".repeat(t.len());
    }
    format!("{}••••{}", &t[..6], &t[t.len() - 4..])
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

/// 中转站的访问令牌也进保管箱，键前缀和 cookie 分开：一个站可能同时有两样，
/// 混用一个键会在「改 token」时把 cookie 覆盖掉。
fn store_token(id: &str, value: &str) -> Result<String, String> {
    let key = format!("relay-token:{id}:{}", new_id());
    if !crate::secrets::put(&key, value) {
        return Err("保管箱已锁定，请解锁后重试".into());
    }
    if let Err(e) = crate::secrets::flush() {
        crate::secrets::remove(&key);
        return Err(format!("保存访问令牌失败：{e}"));
    }
    Ok(key)
}

/// 存一位套餐。`cookie` / `token` 明文只进保管箱，不写进 plans.json。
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
    let is_relay = kind == "relay";
    let before = &prev["source"];
    let old_ref = before["cookie_ref"].as_str().unwrap_or("");
    let old_token_ref = before["token_ref"].as_str().unwrap_or("");
    let mut cookie_file = before["cookie_file"].as_str().unwrap_or("");
    let cookie = item["cookie"].as_str().unwrap_or("").trim();
    let token = item["token"].as_str().unwrap_or("").trim();
    // 中转站没有「额度接口地址」这一说：它只有一个站点根地址，具体路径由框架决定。
    //
    // ⚠ base 和 url **两个名字都认**：界面那份表单一直传的是 `url`（`source.url`），
    // 而这里原来只读 `base` —— 于是后端拿到空串，回一句"请填写站点地址"，
    // 界面上明明填了也存不进去（2026-12-13 用户截图）。
    // 两个都读、以非空的那个为准；存进台账时统一写进 `url`（老数据也读 url）。
    let base_in = src["base"].as_str().unwrap_or("").trim();
    let url_in = src["url"].as_str().unwrap_or("").trim();
    let relay_base = if !base_in.is_empty() { base_in } else { url_in };
    let url = if is_relay { relay_base } else { url_in };
    let headers = src["headers"].as_str().unwrap_or("").trim();
    if !is_relay {
        if let Err(e) = parse_headers(headers) { return (false, e, id); }
    }
    let protected = !old_ref.is_empty() || !cookie_file.is_empty() || !cookie.is_empty()
        || !old_token_ref.is_empty() || !token.is_empty();
    let new_origin = if kind == "web" || protected || is_relay {
        if url.is_empty() {
            return (false, if is_relay { "请填写站点地址（例：https://your-site.com）" } else { "请填写套餐接口地址" }.into(), id);
        }
        match origin(url, protected || is_relay) { Ok(v) => v, Err(e) => return (false, e, id) }
    } else { String::new() };
    let old_origin = before["cookie_origin"].as_str().map(str::to_owned)
        .or_else(|| origin(before["url"].as_str().unwrap_or(""), true).ok());
    if protected && cookie.is_empty() && token.is_empty() && old_origin.as_deref() != Some(new_origin.as_str()) {
        return (false, "接口来源已改变，请重新填写新平台的凭据".into(), id);
    }
    let cookie_ref = if cookie.is_empty() {
        old_ref.to_owned()
    } else {
        cookie_file = "";
        match store_cookie(&id, cookie) { Ok(v) => v, Err(e) => return (false, e, id) }
    };
    let token_ref = if token.is_empty() {
        old_token_ref.to_owned()
    } else {
        match store_token(&id, token) { Ok(v) => v, Err(e) => return (false, e, id) }
    };
    // 中转站不强制当场持有令牌：用户可能尚未执行「登录」，
    // 存下站点地址后一键流程会自己把令牌补上。
    // 硬拦在这里的后果是"填了地址也存不进去"（2026-12-13 她的原话就是这）。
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
    let mut checkin = if src["checkin"].is_object() { src["checkin"].clone() } else { json!({}) };
    let same_relay = is_relay && before["kind"].as_str() == Some("relay") && before["url"].as_str() == Some(url);
    if is_relay && checkin["user_id"].as_str().unwrap_or("").trim().is_empty() {
        // 表单没带 user_id（旧前端/只改名字）时保留旧值：New API 系靠它带 New-Api-User 头
        if let Some(uid) = before["checkin"]["user_id"].as_str() {
            if !uid.is_empty() {
                checkin["user_id"] = json!(uid);
            }
        }
    }
    let same_source = before["url"].as_str().unwrap_or("") == url && cookie.is_empty() && token.is_empty()
        && before["kind"].as_str() == Some(kind.as_str()) && before["map"] == src["map"]
        && before["headers"].as_str().unwrap_or("") == headers
        && before["method"].as_str().unwrap_or("get") == src["method"].as_str().unwrap_or("get")
        && before["body"].as_str().unwrap_or("") == src["body"].as_str().unwrap_or("")
        && before["checkin"] == checkin;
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
            "cookie_origin": if protected || is_relay { Some(new_origin) } else { None },
            "cookie_ref": cookie_ref,
            // 中转站的 Bearer 令牌（只存指针，明文在保管箱）
            "token_ref": token_ref,
            // 中转站框架 + 签到配置：登记时由预设填好，之后 fetch / 签到都按它走
            "framework": if is_relay { src["framework"].clone() } else { Value::Null },
            "checkin": checkin,
            // 编辑/改名保存时不能把上一次读到的签到状态清空（来源没变才保留）
            "checkin_note": if same_relay { before["checkin_note"].clone() } else { Value::Null },
            "checkin_signed_today": if same_relay { before["checkin_signed_today"].clone() } else { Value::Null },
            "checkin_enabled": if same_relay { before["checkin_enabled"].clone() } else { Value::Null },
            "checkin_times": if same_relay { before["checkin_times"].clone() } else { Value::Null },
            "checkin_awarded": if same_relay { before["checkin_awarded"].clone() } else { Value::Null },
            "checkin_error": if same_relay { before["checkin_error"].clone() } else { Value::Null },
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
            if !token.is_empty() { let _ = forget_cookie(old_token_ref); }
            (true, if exists.is_some() { "已更新" } else { "已登记" }.into(), id)
        }
        Err(e) => {
            if !cookie.is_empty() { let _ = forget_cookie(&cookie_ref); }
            if !token.is_empty() { let _ = forget_cookie(&token_ref); }
            (false, e, id)
        }
    }
}


/// 「一键登录」流程完成后，把结果写入套餐台账。
///
/// 与 `save()` 的区别：这里的令牌**已经在保管箱里了**（键由 relay_setup 给），
/// 所以只更新指针，不重新加密一遍；也不会动 base_updated 校验（这条路径
/// 不是人在编辑，是后台流程在推进）。
pub fn save_relay_setup(
    plan_id: &str,
    base: &str,
    framework: &str,
    token_ref: &str,
    refresh_ref: &str,
    user_id: &str,
) -> (bool, String, String) {
    let _guard = LEDGER.lock().unwrap_or_else(|p| p.into_inner());
    let mut list = match read_list() { Ok(v) => v, Err(e) => return (false, e, String::new()) };
    let Some(idx) = list.iter().position(|p| p["id"].as_str() == Some(plan_id)) else {
        return (false, "套餐已删除".into(), String::new());
    };
    let old_token = list[idx]["source"]["token_ref"].as_str().unwrap_or("").to_string();
    let old_refresh = list[idx]["source"]["refresh_ref"].as_str().unwrap_or("").to_string();
    list[idx]["source"]["kind"] = json!("relay");
    list[idx]["source"]["url"] = json!(base);
    list[idx]["source"]["framework"] = json!(framework);
    // user_id 对 New API / One API 系是**必需**的：它们要 New-Api-User 头，
    // 不带就 401（而 Sub2API 系不需要，留空即可）。
    list[idx]["source"]["checkin"] = json!({
        "enabled": true, "framework": framework, "user_id": user_id,
    });
    if !token_ref.is_empty() {
        list[idx]["source"]["token_ref"] = json!(token_ref);
    }
    if !refresh_ref.is_empty() {
        list[idx]["source"]["refresh_ref"] = json!(refresh_ref);
    } else if old_token != token_ref && !old_refresh.is_empty() {
        // 换了新令牌却没有新 refresh。
        //
        // ⚠ **别急着清掉旧的**（2026-12-15 openminds 实测）：
        // refresh 是跟令牌同一次登录读出来的，但「令牌已有」的分支压根不会去读它
        // → 换令牌时 refresh_ref 常常是空的 → 这里一清，台账里就**永远没有刷新令牌**了。
        // 后果：访问令牌一过期（openminds 报 `Token has expired`）就没法续期，
        // 只能让用户重新登录；而报出来的是「登录态失效，重新粘一次 token」，用户一脸懵。
        //
        // 旧 refresh 属于上一份会话，理论上该清；但清掉的收益（避免用错旧会话）
        // 远小于代价（彻底失去自动续期能力）。**保留旧的**，让 refresh 失败时
        // 再走重新登录那条路（那时报的是「刷新令牌已失效」，比「令牌过期」清楚得多）。
    }
    list[idx]["source"]["last_error"] = json!("");
    // ⚠ **不伪造 last_ok**：这个字段的含义是「上一次读数成功的时间」。
    // 曾经无条件写当前时间，卡片立刻显示"已登录"但其实一次都没读通过（2026-12-14）。
    //
    // 但也**不能无条件清零**（2026-12-20 老师报「登录和刷新额度都没什么反应」）。
    // 原来这里一律写 0.0，而 `advance` 每次推进（包括用户点「登录」、轮询那一拍）
    // 都会经过本函数 → 一次网络抖动就把「上次成功时间」抹掉 →
    // 前端 `relayReady = has_token && !last_error && last_ok > 0` 判成"未登录" →
    // 按钮从「签到」变回「登录」→ 点它又走一遍 advance → 又清零 → 永远回不到「签到」。
    // 实测台账：packs 里余额 6534.03 是读到的，last_ok 却是 0.0，就是这个。
    //
    // 正确口径与 `save()` 里的 `same_source` 一致：**换了凭据才清零**。
    // 令牌没变 = 还是同一个登录会话，之前读到过的成功时间依然成立；
    // 令牌变了 = 之前那次成功是旧凭据的成绩，不能拿它冒充新凭据可用。
    let token_changed = old_token != token_ref;
    if token_changed {
        list[idx]["source"]["last_ok"] = json!(0.0);
    }
    list[idx]["updated"] = json!(now_ts());
    if let Err(e) = write(&list) {
        return (false, e, plan_id.to_string());
    }
    // 换了新令牌就把旧的清掉（同一个包里存两把没意义）
    if !old_token.is_empty() && old_token != token_ref {
        let _ = forget_cookie(&old_token);
    }
    if !old_refresh.is_empty() && old_refresh != refresh_ref && !refresh_ref.is_empty() {
        let _ = forget_cookie(&old_refresh);
    }
    (true, "已更新".into(), plan_id.to_string())
}

/// 清掉某个中转站的访问令牌与刷新令牌（令牌失效、要重新登录时用）。
///
/// 为什么必须有这个：`advance` 判断「要不要登录」看的是 `token_ref` 有没有值。
/// 令牌失效但指针还在 → 它认为"已登录"，跳过登录窗，然后每次读额度都失败，
/// 永远卡在同一个错上（2026-12-14 用户三个站全是这个状态）。
/// 所以一旦确认失效，**必须把指针也清掉**，流程才回得到登录那一步。
pub fn clear_relay_token(plan_id: &str) -> Result<(), String> {
    let _guard = LEDGER.lock().unwrap_or_else(|p| p.into_inner());
    let mut list = read_list()?;
    let Some(idx) = list.iter().position(|p| p["id"].as_str() == Some(plan_id)) else {
        return Err("套餐已删除".into());
    };
    let t = list[idx]["source"]["token_ref"].as_str().unwrap_or("").to_string();
    let r = list[idx]["source"]["refresh_ref"].as_str().unwrap_or("").to_string();
    list[idx]["source"]["token_ref"] = json!("");
    list[idx]["source"]["refresh_ref"] = json!("");
    list[idx]["source"]["last_error"] = json!("");
    list[idx]["source"]["last_ok"] = json!(0.0);
    list[idx]["updated"] = json!(now_ts());
    write(&list)?;
    if !t.is_empty() { let _ = forget_cookie(&t); }
    if !r.is_empty() { let _ = forget_cookie(&r); }
    Ok(())
}

pub fn remove(id: &str) -> (bool, String) {
    let _guard = LEDGER.lock().unwrap_or_else(|p| p.into_inner());
    let mut list = match read_list() { Ok(v) => v, Err(e) => return (false, e) };
    let Some(index) = list.iter().position(|p| p["id"].as_str() == Some(id)) else {
        return (false, "没找到这份套餐".into());
    };
    let removed = list.remove(index);
    let key = removed["source"]["cookie_ref"].as_str().unwrap_or("");
    let token_key = removed["source"]["token_ref"].as_str().unwrap_or("");
    let has_secret = !key.is_empty() || !token_key.is_empty();
    if has_secret && !crate::secrets::available() {
        return (false, "请先解锁保管箱，以便同时删除套餐凭据".into());
    }
    if let Err(e) = write(&list) { return (false, e); }
    let mut problems: Vec<String> = Vec::new();
    if let Err(e) = forget_cookie(key) { problems.push(e); }
    if let Err(e) = forget_cookie(token_key) { problems.push(e); }
    if problems.is_empty() {
        (true, "已删除".into())
    } else {
        (false, format!("套餐已删除，清理保管箱失败：{}", problems.join("；")))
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

/// 中转站的凭据：token 只存指针，这里从保管箱取明文。
fn relay_token(plan: &Value) -> Result<String, String> {
    let src = &plan["source"];
    let mut key = src["token_ref"].as_str().unwrap_or("").to_string();
    if key.is_empty() {
        return Err("还没填访问令牌".into());
    }
    if !crate::secrets::available() {
        return Err("请先解锁保管箱".into());
    }
    // ⚠ 台账的令牌指针**悬空**时，回落到登录流程存的那份（2026-12-15 openminds）。
    //
    // 实测事故：台账写着 `relay-token:p-...-0`，但保管箱里**查无此键**
    // （令牌被换过、旧键清掉了，指针没同步）→ 报「保管箱里找不到这份令牌」。
    // 而登录流程那边（relay-setup.json 的 token_ref）一直存着一把可用的。
    //
    // 同样地**两边都试**：续期只写台账、同时删旧键，会让「登录流程那份」先失效；
    // 清理旧记录那次死的反而是台账那份。谁活着用谁。
    let mut candidates: Vec<String> = Vec::new();
    if !key.is_empty() {
        candidates.push(key.clone());
    }
    let setup_key = crate::relay_setup::token_ref_for(src["url"].as_str().unwrap_or(""));
    if !setup_key.is_empty() && !candidates.contains(&setup_key) {
        candidates.push(setup_key);
    }
    for k in &candidates {
        if let Some(v) = crate::secrets::get(k).filter(|s| !s.trim().is_empty()) {
            return Ok(v);
        }
    }
    if candidates.is_empty() {
        return Err("还没填访问令牌".into());
    }
    Err(format!(
        "保管箱里找不到这份令牌（指针都指不动：{}）——请重新填一次",
        candidates.join("、")
    ))
}

/// 中转站的框架对象。框架 id 存错（升级后改名）时按提示报错，不静默退回 manual。
fn relay_framework(plan: &Value) -> Result<&'static crate::relay::Framework, String> {
    let id = plan["source"]["checkin"]["framework"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| plan["source"]["framework"].as_str())
        .unwrap_or("");
    if id.is_empty() {
        return Err("这份套餐没记框架（Sub2API / New API…），编辑时选一个".into());
    }
    crate::relay::framework(id)
        .ok_or_else(|| format!("框架「{id}」不认识，请重新选一个"))
}

/// 中转站的余额读数 → 归一化状态。中转站「余额」和「签到奖励」是同一件事的两种口径：
/// 站内余额是累计，签到是每天发的那一笔。所以这里把签到状态直接当额度读，
/// 并给出一笔虚拟资源包（`signin`），让套餐卡也能显示「还剩多少 / 到期」。
pub fn relay_status(plan: &Value) -> Value {
    let base = plan["source"]["url"].as_str().unwrap_or("");
    if base.is_empty() {
        return json!({ "ok": false, "error": "还没填站点地址" });
    }
    // ⚠ 没记框架时**自动探测**，别让人去编辑框里手选（2026-12-14）。
    //
    // 框架探测失败会被写成占位、清理假令牌时也会被清空；这两种情况下
    // 原来直接报「这份套餐没记框架，编辑时选一个」——用户根本不知道该选哪个，
    // 而 detect() 明明能自己认出来。认不出才如实报错。
    let fw = match relay_framework(plan) {
        Ok(f) => f,
        Err(_) => {
            let d = crate::relay::detect(base);
            if d["ok"] != true {
                return json!({
                    "ok": false,
                    "error": d["error"].as_str().unwrap_or("认不出这个站的签到接口").to_string(),
                });
            }
            let id = d["framework"].as_str().unwrap_or("");
            match crate::relay::framework(id) {
                Some(f) => {
                    // 认出来就写回台账，下次不用再探
                    let _ = commit_snapshot(plan, |entry| {
                        entry["source"]["framework"] = json!(id);
                        entry["source"]["checkin"]["framework"] = json!(id);
                    });
                    f
                }
                None => return json!({ "ok": false, "error": format!("框架「{id}」不认识") }),
            }
        }
    };
    let token = match relay_token(plan) {
        Ok(t) => t,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    let user_id = plan["source"]["checkin"]["user_id"].as_str().unwrap_or("");
    let month = chrono::Local::now().format("%Y-%m").to_string();
    let mut st = crate::relay::status(fw, base, &token, user_id, &month);
    // access_token 过期是最常见的一种「登录着却读不到」：拿 refresh_token 换一把新的
    // 重试一次。只有第一次确实是因为鉴权失败才走这条路——网络错误重试 refresh 没意义，
    // 还会把真实原因（连不上）盖成「刷新令牌失效」。
    if st["ok"] == false && is_auth_error(&st) {
        match refresh_relay_token(plan) {
            Ok(fresh) => {
                st = crate::relay::status(fw, base, &fresh, user_id, &month);
                if let Some(o) = st.as_object_mut() {
                    o.insert("refreshed".into(), json!(true));
                }
            }
            Err(e) => {
                // 续不上要说清楚是哪一步续不上，别只把服务端的英文原文甩给用户。
                // 「Token has expired」是 openminds 的原话，用户看不懂也不知道该干什么。
                let raw = st["error"].as_str().unwrap_or("HTTP 401").to_string();
                if let Some(o) = st.as_object_mut() {
                    o.insert(
                        "error".into(),
                        json!(format!(
                            "{raw}（访问令牌已过期，自动续期失败：{e}——请重新登录一次）"
                        )),
                    );
                    o.insert("need_login".into(), json!(true));
                }
            }
        }
    }
    // ⚠ 记的框架在这个站**不存在**（404）时，重新探测一次。
    //
    // 套餐台账里的 framework 是登记时写死的；探测失败时会被写成 `newapi` 占位，
    // 而那个站的 `/api/user/checkin` 根本不存在 → 每次刷新都 404（2026-12-14 openminds）。
    // 上一轮只在 relay_setup（登录流程）里加了重探，这条「刷新额度」的路没加，
    // 于是老师点了刷新还是同一句 404。这里补上，让它自愈。
    if st["ok"] == false && st["error"].as_str().unwrap_or("").contains("404") {
        let d = crate::relay::detect(base);
        if d["ok"] == true {
            let new_id = d["framework"].as_str().unwrap_or("");
            if !new_id.is_empty() && new_id != fw.id {
                if let Some(fw2) = crate::relay::framework(new_id) {
                    let again = crate::relay::status(fw2, base, &token, user_id, &month);
                    if again["ok"] == true {
                        st = again;
                        // 把认出来的框架写回台账，下次不用再探
                        if let Some(pid) = plan["id"].as_str() {
                            let _ = commit_snapshot(plan, |entry| {
                                entry["source"]["framework"] = json!(new_id);
                                entry["source"]["checkin"]["framework"] = json!(new_id);
                            })
                            .map(|_| pid);
                        }
                    }
                }
            }
        }
    }
    if let Some(o) = st.as_object_mut() {
        o.insert("base".into(), json!(base));
        o.insert("user_id".into(), json!(user_id));
    }
    st
}

/// 这次刷新到底算不算失败：**签到和余额都读不到**才算。
///
/// 抽成纯函数是为了能单测（`fetch_relay` 会发真请求，测不了）。
/// 这条规矩是 2026-12-14 老师提的：「能不能签到都应该可以被读取额度啊」——
/// 签到接口 404 的站，余额照样要读出来、卡片照样要有数。
fn relay_refresh_failed(checkin_ok: bool, balance_found: bool) -> bool {
    !checkin_ok && !balance_found
}

/// 这次失败是不是「令牌不管用」这一类。只有这一类才值得换 refresh 重试。
fn is_auth_error(st: &Value) -> bool {
    let e = st["error"].as_str().unwrap_or("");
    // 边缘节点区域受限的 403 不是令牌失效：不要拿它触发 refresh/清令牌。
    if e.contains("region_unavailable") {
        return false;
    }
    e.contains("401")
        || e.contains("403")
        || e.contains("登录态失效")
        || e.contains("登录已过期")
        || e.contains("Authorization")
        || e.contains("INVALID_TOKEN")
        || e.contains("UNAUTHORIZED")
}

/// 状态显示「当前不能领」时，动作层也要拦住（不只给界面看）。
/// claim-page 等框架的 claimable 带了额外下限（如余额已满 available<0.01）。
fn claim_block_reason(before: &Value) -> Option<&'static str> {
    if before["claimable"].as_bool() != Some(false) {
        return None;
    }
    Some(if before["enabled"].as_bool() == Some(false) {
        "这个站的签到功能当前未开启"
    } else {
        "这个站当前不可领取（余额已满或暂未开放）"
    })
}

/// 站方暂时关闭了签到吗？
///
/// OmniAi（sub.omniai.cc）2026-12-24 实测：暂停时状态接口仍回 ok，只是
/// `data.enabled=false`、`can_checkin=false`、`checked_in=false`，页面当天格写
/// 「签到暂时关闭」。这不是错误、也不是「今日未签」——照后者说会让人以为还能领，
/// 还会去 POST 一个注定失败的请求。
fn relay_paused(st: &Value) -> bool {
    st["ok"] == true && st["enabled"].as_bool() == Some(false)
}

/// 站方暂停签到时 `relay_claim` 的返回：不是失败（不弹红字），也没有发 POST。
fn paused_claim_result(before: Value) -> Value {
    json!({
        "ok": true, "claimed": false, "already": false, "paused": true,
        "message": "这个站暂时关闭了签到（站内显示「签到暂时关闭」），恢复后再签；这次没有发领取请求",
        "before": before,
    })
}

/// 签到附注那一行：已签到 / 未签 / 站方暂停，后面拼累计次数与发放额。
fn relay_checkin_note(st: &Value, times: i64, awarded: Option<f64>, is_claim_page: bool) -> String {
    format!(
        "{}{}{}",
        if st["signed_today"] == true {
            "今日已签到"
        } else if relay_paused(st) {
            "签到暂时关闭"
        } else {
            "今日未签"
        },
        if times > 0 { format!(" · 累计 {times} 次") } else { String::new() },
        match awarded {
            Some(t) if t > 0.0 => format!(
                " · {} {}",
                if is_claim_page { "今日实领" } else { "签到累计发放" },
                round4(t)
            ),
            _ => String::new(),
        }
    )
}

/// 中转站签到。领完**必须回读**：厂商的领取响应各家不同、失败也常回 200，
/// 只有状态接口改口说「今天有了」才算真领到（和 agenthub 的 `_ci_confirm` 同一条理由）。
pub fn relay_claim(plan: &Value) -> Value {
    let fw = match relay_framework(plan) {
        Ok(f) => f,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    let token = match relay_token(plan) {
        Ok(t) => t,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    let base = plan["source"]["url"].as_str().unwrap_or("");
    if base.is_empty() {
        return json!({ "ok": false, "error": "还没填站点地址" });
    }
    let user_id = plan["source"]["checkin"]["user_id"].as_str().unwrap_or("");
    let before = crate::relay::status(fw, base, &token, user_id, "");
    if before["ok"] == false {
        return json!({ "ok": false, "error": before["error"] });
    }
    if before["signed_today"] == true {
        return json!({
            "ok": true, "claimed": false, "already": true,
            "message": "今天这份已经领过了", "before": before,
        });
    }
    // 站方暂停签到（enabled=false）：不报错、不发 POST，直接把暂停告诉调用方。
    if relay_paused(&before) {
        return paused_claim_result(before);
    }
    // 状态接口已经算好了，动作层必须照它办，否则满额时还会 POST 一次。
    if let Some(why) = claim_block_reason(&before) {
        return json!({ "ok": false, "claimed": false, "error": why, "before": before });
    }
    let r = crate::relay::claim(fw, base, &token, user_id);
    if r["ok"] == false {
        return r;
    }
    // 回读：只有状态说「今天有了」才算成功
    let after = crate::relay::status(fw, base, &token, user_id, "");
    let confirmed = after["ok"] == true && after["signed_today"] == true;
    json!({
        "ok": confirmed,
        "claimed": confirmed && r["claimed"] == true,
        "already": confirmed && r["already"] == true,
        "amount": r["amount"].clone(),
        "unit": r["unit"].clone(),
        "message": if confirmed {
            r["message"].as_str().unwrap_or("已签到").to_string()
        } else if r["already"] == true {
            "服务端说今天已领过，但状态接口还没改口，稍后再刷新看看".to_string()
        } else {
            format!("领取请求已发出，但状态接口仍显示今天没签：{}",
                after["error"].as_str().unwrap_or("请稍后刷新确认"))
        },
        "error": if confirmed { Value::Null } else { json!(r["error"].clone()) },
        "before": before, "after": after,
    })
}

/// 刷新中转站这一份套餐：读状态 → 落一行 `signin` 资源包。
///
/// 为什么造一行包而不是直接写 `left`：套餐台账的语义是「逐笔资源包」，
/// 中转站的余额就是「每天签到来的那一笔笔」，拆成包才和 expiry / 逐笔明细对得上。
/// 失败保留旧数并记 `last_error`（和 web 那条同一条规矩）。
/// 这次状态读取所用的配置（url / 框架 / 令牌指针 / 刷新指针 / user_id）。
/// fetch_relay 期间用户若编辑了站点配置，基于旧配置算出的 st 不能套到新快照上；
/// 只改名字、备注、资源包等不影响读数的不算冲突。
fn relay_config_key(p: &Value) -> (String, String, String, String, String) {
    let src = &p["source"];
    let fw = src["checkin"]["framework"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| src["framework"].as_str())
        .unwrap_or("")
        .to_string();
    (
        src["url"].as_str().unwrap_or("").trim().to_string(),
        fw,
        src["token_ref"].as_str().unwrap_or("").to_string(),
        src["refresh_ref"].as_str().unwrap_or("").to_string(),
        src["checkin"]["user_id"].as_str().unwrap_or("").to_string(),
    )
}

fn relay_config_differs(a: &Value, b: &Value) -> bool {
    relay_config_key(a) != relay_config_key(b)
}

fn fetch_relay(id: &str, plan: &Value) -> Value {
    let _flight = {
        let mut busy = IN_FLIGHT.lock().unwrap_or_else(|p| p.into_inner());
        if busy.iter().any(|x| x == id) {
            return json!({ "ok": false, "msg": "这份套餐正在读取中，请稍候再试" });
        }
        busy.push(id.to_string());
        FlightGuard(id.to_string())
    };
    let mut used = plan.clone();
    let mut st = relay_status(&used);
    // relay_status 可能刚把自愈结果写进台账（自动识别的框架、refresh 换到的新令牌）——
    // 原快照已过期；但若状态请求期间用户编辑了站点配置（换地址/框架/令牌/user_id），
    // 基于旧配置算出的 st 不能套到新快照上。按最新配置重算，最多重试两轮；
    // 仍不一致就拒绝落库，避免把旧源的数据写进新配置。
    let mut latest = get(id).unwrap_or_else(|| used.clone());
    for _ in 0..2 {
        if !relay_config_differs(&used, &latest) {
            break;
        }
        used = latest.clone();
        st = relay_status(&used);
        latest = get(id).unwrap_or_else(|| used.clone());
    }
    if relay_config_differs(&used, &latest) {
        return json!({ "ok": false, "msg": "套餐在读取期间被修改，请稍后重试" });
    }
    let unit = st["unit"].as_str().unwrap_or("usd").to_string();
    let base = latest["source"]["url"].as_str().unwrap_or("");
    let token = relay_token(&latest).unwrap_or_default();

    // ⚠ **签到读不到 ≠ 这个站读不了额度**（2026-12-14 老师原话：
    //   「能不能签到都应该可以被读取额度啊」）。
    //
    // 原来这里 `if st.ok == false { return ... }` 直接整条中断，而**读余额的代码在它后面**，
    // 于是签到接口 404 的站永远连余额都读不到，卡片一直「— usd / 同步失败」。
    // 上一轮只改了 relay_setup（登录流程），漏了这条 fetch_relay（卡片「刷新额度」走的就是它）。
    //
    // 正确分工：签到状态和账户余额是**两件事**，各自成败各自报。
    // 余额能读就照样落包、卡片照样有数；签到失败只作为附注写在 last_error 里。
    let checkin_ok = st["ok"] == true;
    let checkin_err = st["error"].as_str().unwrap_or("").to_string();

    // ── 主数字 = **账户余额**，不是签到所得 ──────────────────────────
    //
    // 曾经把签到接口回的 `amount` 当「剩余」、`total` 当「总额」，
    // 卡片就成了「318 usd / 共 2,086 · 剩 15.24%」——用户 2026-12-14 的原话：
    // 「前后的数字到底是什么意思，完全看不懂」。因为那本来就不是账户余额，
    // 而是这个站签到活动累计发放的额度，两个数没有"已用/总共"的关系。
    //
    // 正确语义：中转站的额度就是账户余额（官网页面上那个「余额 $3,973.98」）。
    // 余额只有一个数，没有"共多少"，所以 total 留空 → 界面不画进度条、不显示百分比。
    let bal = if base.is_empty() || token.is_empty() {
        None
    } else {
        crate::relay::account_balance(base, &token)
    };

    // 签到和余额**都**读不到，才算这次刷新失败。
    // 只要余额读到了就照常落数（老师要的就是这个）。
    if relay_refresh_failed(checkin_ok, bal.is_some()) {
        let msg = if checkin_err.is_empty() { "读取失败".to_string() } else { checkin_err.clone() };
        return match commit_snapshot(&latest, |entry| {
            entry["source"]["last_error"] = json!(msg);
        }) {
            Ok(saved) => json!({ "ok": false, "msg": msg, "plan": stats(&saved) }),
            Err(e) => json!({ "ok": false, "msg": format!("{msg}（{e}）") }),
        };
    }
    // 顺手把真实返回结构脱敏写盘：字段名不能靠猜（见 relay::diagnose）。
    // 把框架的签到状态路径也一起抓，用来校准「累计次数 / 累计发放」这类字段。
    if !base.is_empty() && !token.is_empty() {
        let probe = relay_framework(&latest).ok().map(|fw| {
            if fw.status_path.is_empty() {
                fw.claim_path.to_string()
            } else {
                fw.status_path.replace("{month}", &Local::now().format("%Y-%m").to_string())
            }
        });
        crate::relay::diagnose(base, &token, probe);
    }
    let today = Local::now().format("%Y-%m-%d").to_string();
    // 说人话：只讲确定的。次数读不到（0）就不要写「累计 0 次」——
    // 那是"没读到"，写成 0 就是在骗人（星驰官网 13 次，接口字段名不同读成 0，2026-12-14）。
    let times = st["streak"].as_f64().unwrap_or(0.0) as i64;
    // claim-page 是**补满制**：st.total 是每日目标额（$200），不是签到发放额；
    // 今天实际到账的是 st.amount（claimed_amount，$3.00），必须分开当"实领"。
    let is_claim_page = relay_framework(&latest).map(|f| f.id == "claim-page").unwrap_or(false);
    let awarded = if is_claim_page {
        st["amount"].as_f64()
    } else {
        st["total"].as_f64()
    };
    let checkin_note = if checkin_ok {
        // 站方暂停签到（enabled=false）要说「签到暂时关闭」，不能说「今日未签」
        relay_checkin_note(&st, times, awarded, is_claim_page)
    } else {
        // ⚠ 签到没读到就说「没读到」，**不能**写「今日未签」——
        // 那是把"不知道"说成"没签"，会让人以为今天还能领（和 missing_signed_flag 同一条规矩）。
        format!("签到状态未读到：{checkin_err}")
    };
    let pack = match &bal {
        Some((amount, from)) => json!({
            // 固定 resource_id：余额是"一个数"，每次刷新覆盖，不能越刷越多笔
            "resource_id": format!("{id}-balance"),
            "label": "账户余额",
            "total": Value::Null,   // 余额没有"总共"，界面因此不画比例条
            "used": Value::Null,
            "left": round4(*amount),
            "unit": unit,
            "expires_on": "",
            "note": format!("实时余额（{from}）"),
            "vendor_seen": true,
        }),
        None => json!({
            "resource_id": format!("{id}-balance"),
            "label": "账户余额",
            "total": Value::Null,
            "used": Value::Null,
            "left": Value::Null,
            "unit": unit,
            "expires_on": "",
            "note": "这个站没有余额接口，只读到签到状态".to_string(),
            "vendor_seen": true,
        }),
    };
    // 中转站只保留这一笔余额（旧版本按天累积的"签到额度"笔要清掉，
    // 否则那些看不懂的数字会一直挂在「资源包明细」里）
    let mut packs: Vec<Value> = latest["packs"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| {
            p["resource_id"]
                .as_str()
                .map(|r| !r.starts_with(&format!("{id}-")) || r.ends_with("-balance"))
                .unwrap_or(true)
        })
        .collect();
    let rid = pack["resource_id"].as_str().unwrap_or("").to_string();
    match packs.iter().position(|p| p["resource_id"].as_str() == Some(rid.as_str())) {
        Some(i) => packs[i] = pack,
        None => packs.push(pack),
    }
    if packs.len() > 30 {
        let drop = packs.len() - 30;
        packs.drain(0..drop);
    }
    let signed_today = st["signed_today"] == true;
    match commit_snapshot(&latest, |entry| {
        entry["unit"] = json!(unit);
        entry["packs"] = json!(normalize_packs(&packs, &unit));
        entry["source"]["last_ok"] = json!(now_ts());
        // 走到这里说明至少签到或余额有一边读到了：last_error 清空（不再把卡片标成「同步失败」），
        // 签到没读到单独记在 checkin_error / checkin_note 里，不污染「已连接」状态。
        entry["source"]["last_error"] = json!("");
        entry["source"]["checkin_error"] = json!(if checkin_ok { String::new() } else { checkin_err.clone() });
        // 签到状态单独存：它和"余额"是两件事，界面上分开说。
        // 没读到时写 null（未知），**不写 false**——false 会被当成「今天还没签」去重复领。
        entry["source"]["checkin_signed_today"] = if checkin_ok { json!(signed_today) } else { Value::Null };
        // 站方签到功能开没开（false = 暂停）。读不到写 null（未知），不沿用上一轮。
        entry["source"]["checkin_enabled"] = if checkin_ok {
            json!(st["enabled"].as_bool().unwrap_or(true))
        } else {
            Value::Null
        };
        entry["source"]["checkin_times"] = json!(st["streak"].as_f64().unwrap_or(0.0) as i64);
        entry["source"]["checkin_awarded"] = json!(awarded);
        entry["source"]["checkin_note"] = json!(checkin_note);
        // 补满式的额度构成存进台账，套餐详情页要画「每日额度剩余 / 今天可领 / 永久额度」。
        // 读不到签到状态时清空——留着上一轮的数字会画出过期的额度条。
        entry["source"]["topup"] = if checkin_ok { st["topup"].clone() } else { Value::Null };
    }) {
        Ok(saved) => {
            // 报的话要带上余额：她要的是"还剩多少钱"，不是"签没签"
            let bal_txt = match &bal {
                Some((a, _)) => format!("余额 ${a:.2}"),
                None => "没读到余额".to_string(),
            };
            let ci_txt = if checkin_ok {
                if st["signed_today"] == true {
                    "今日已签"
                } else if relay_paused(&st) {
                    "签到暂时关闭"
                } else {
                    "今日未签"
                }
            } else {
                "签到状态未读到"
            };
            json!({
                "ok": true,
                "msg": format!(
                    "读到「{}」：{} · {}",
                    saved["product"].as_str().unwrap_or("站点"),
                    bal_txt,
                    ci_txt
                ),
                "plan": stats(&saved),
                "status": st,
            })
        }
        Err(e) => json!({ "ok": false, "msg": e }),
    }
}

/// 抓一次。成功才覆盖数字；失败保留上一份并记原因（见文件头第 ① 条）。
pub fn fetch(id: &str) -> Value {
    let Some(mut plan) = get(id) else {
        return json!({ "ok": false, "msg": "没找到这位套餐" });
    };
    let kind = plan["source"]["kind"].as_str().unwrap_or("manual");
    if kind == "relay" {
        return fetch_relay(id, &plan);
    }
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
    let stored = match resolve_cookie(&mut plan) {
        Ok(c) => c.unwrap_or_default(), Err(e) => return fail(&plan, e),
    };
    // 共享会话罐优先：登录一次留在驾驶舱自己的会话里；罐空/没登录才回退手抄/保管箱那份。
    let jar = crate::plans_session::jar_cookie_for(&url);
    let (cookie_src, cookie) = crate::plans_session::choose_cookie(&jar, &stored);
    let cookie = if cookie.is_empty() { None } else { Some(cookie.to_string()) };
    // 蚂蚁 MaaS 要连问接口（userInfo → 租户 → packages），下面这条「一次 GET」装不下。
    // 和 U Plan 一样按 URL 认人，只是认得更早：在发请求之前就整条交给 plans/antdigital.rs，
    // 这样未登录的 403 也走模块里同一套文案（假控制台能整条测到）。
    if url == antdigital::URL {
        return fetch_antdigital(&plan, antdigital::ORIGIN, &headers, cookie.as_deref(), cookie_src);
    }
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
    for (name, value) in &headers { req = req.set(name, value); }
    // 借用而非移动：下面免费模型那支要用同一份 Cookie 与请求头
    if let Some(cookie) = &cookie {
        req = req.set("Cookie", cookie);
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
                        "HTTP {code}：{msg}（登录态过期，点「登录会话」在驾驶舱里重登一次）"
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
            entry["source"]["cookie_source"] = json!(cookie_src);
            entry["source"]["last_ok"] = json!(now_ts());
            entry["source"]["last_error"] = json!("");
        }) {
            Ok(saved) => {
                park_shared_jar(cookie_src);
                json!({"ok": true, "msg": "已读取 U Plan 本周积分", "plan": stats(&saved)})
            }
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
                "（登录态过期，点「登录会话」在驾驶舱里重登一次）"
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
    // 龙猫还有**第二块账**：免费模型每日额度（LongCat-2.6-Flash-Preview 每天 500 万，
    // 北京时间 0 点重置）。它按模型给、不结转、没有到期日，塞进 packs 会污染归档流程，
    // 所以单存一份 `free_model`。这一支读失败**不影响**上面已读到的资源包。
    let free_model = if url == longcat::SUMMARY_URL {
        let reading = longcat::read_free(&agent, &headers, cookie.as_deref());
        Some(longcat::merge_free(plan.get("free_model"), reading))
    } else {
        None
    };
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
        if let Some(fm) = &free_model {
            entry["free_model"] = fm.clone();
        }
        entry["source"]["cookie_source"] = json!(cookie_src);
        entry["source"]["last_ok"] = json!(now_ts());
        entry["source"]["last_error"] = json!("");
        entry["source"]["period_end"] = json!(period);
    }) {
        Ok(saved) => {
            park_shared_jar(cookie_src);
            // 免费额度单独失败时，成功提示里要带一句，否则用户以为那一块也是刚读的
            let free_note = free_model
                .as_ref()
                .and_then(|f| f["error"].as_str())
                .filter(|e| !e.is_empty())
                .map(|e| format!("（免费模型额度没读到：{e}）"))
                .unwrap_or_default();
            json!({ "ok": true, "msg": format!("读到 {} 笔资源包{free_note}", packs.len()), "plan": stats(&saved) })
        }
        Err(e) => json!({ "ok": false, "msg": e }),
    }
}

/// 蚂蚁 MaaS Token 套餐：读取那一条链（userInfo → 租户 → packages）在 `plans/antdigital.rs`，
/// 这里只管台账这一半——合并旧笔、落盘、把共享罐停回空白，规矩和 U Plan 那段一样：
/// 读不到就只记 `last_error`，上一份数字原样留着（文件头第 ① 条）。
/// `base` 平时就是 `antdigital::ORIGIN`；测试传假控制台的地址。
fn fetch_antdigital(
    plan: &Value,
    base: &str,
    headers: &std::collections::BTreeMap<String, String>,
    cookie: Option<&str>,
    cookie_src: &str,
) -> Value {
    // 会话 Cookie 进出一趟：读的过程中控制台若换发了新的 authorization（旧的随即作废），
    // 就得把新的存回共享罐——否则下一次刷新又拿作废的旧 Cookie 去问，界面就一直报「会话已过期」。
    let mut jar = cookie.map(|c| c.to_string());
    let before = jar.clone();
    let mut reading = match antdigital::read(base, &mut jar, headers) {
        Ok(reading) => reading,
        Err(msg) => return fail(plan, msg),
    };
    // 换发了新的会话：存回共享罐（按域存档，罐里的同名 cookie 会被换成新的）
    if let (Some(after), Some(before)) = (jar.as_ref(), before.as_ref()) {
        if after != before {
            crate::plans_session::save_archive_domain(&antdigital::ORIGIN, after);
        }
    }
    let msg = reading.message();
    let now = Local::now().naive_local();
    let old_packs = plan["packs"].as_array().cloned().unwrap_or_default();
    let packs = antdigital::merge(
        std::mem::take(&mut reading.current),
        std::mem::take(&mut reading.dead),
        &old_packs,
        &dropped_ids(plan),
        now,
    );
    match commit_snapshot(plan, |entry| {
        entry["unit"] = json!(antdigital::UNIT);
        entry["packs"] = json!(normalize_packs(&packs, antdigital::UNIT));
        entry["source"]["cookie_source"] = json!(cookie_src);
        entry["source"]["last_ok"] = json!(now_ts());
        entry["source"]["last_error"] = json!("");
    }) {
        Ok(saved) => {
            park_shared_jar(cookie_src);
            json!({ "ok": true, "msg": msg, "plan": stats(&saved) })
        }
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

/// 用共享罐取数成功后把窗口停回空白：既不跑官网 JS，也不丢会话（cookie 在 profile 里）。
fn park_shared_jar(cookie_src: &str) {
    if cookie_src != "shared" {
        return;
    }
    if let Ok(h) = crate::plans_session::handle() {
        let _ = crate::plans_session::park(h);
    }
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

    #[test]
    fn login_url_uses_preset_homepage_else_origin() {
        let longcat = json!({"product":"LongCat 龙猫","source":{"url":"https://longcat.chat/api/pay/x"}});
        assert_eq!(login_url(&longcat), "https://longcat.chat/platform/usage");
        let custom = json!({"product":"某自定义","source":{"url":"https://example.com/api/quota"}});
        assert_eq!(login_url(&custom), "https://example.com");
    }

    /// 共享会话罐优先：罐里有该域 cookie 时，取数必须带罐里那份，而不是手抄/保管箱那份。
    #[test]
    fn fetch_prefers_shared_jar_cookie() {
        let (_path, _guard) = temp_store("jar");
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/quota", server.server_addr());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen2 = seen.clone();
        let responder = std::thread::spawn(move || {
            while let Ok(Some(req)) = server.recv_timeout(std::time::Duration::from_secs(2)) {
                let cookie = req
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("Cookie"))
                    .map(|h| h.value.as_str().to_string())
                    .unwrap_or_default();
                seen2.lock().unwrap().push(cookie);
                let _ = req.respond(tiny_http::Response::from_string(
                    json!({"data":{"packs":[{"id":"a","balance":5}]}}).to_string()));
            }
        });
        let (ok, msg, id) = save(&json!({"product":"fixture","source":{"kind":"web","url":url,
            "map":{"list":"data.packs","left":"balance","dedup":"id"}}}));
        assert!(ok, "{msg}");
        crate::plans_session::set_jar_override(Some("jar=1".to_string()));
        let out = fetch(&id);
        crate::plans_session::set_jar_override(None);
        assert_eq!(out["ok"], json!(true), "{}", out["msg"]);
        responder.join().unwrap();
        let got = seen.lock().unwrap();
        assert!(got.iter().any(|c| c == "jar=1"), "应当带共享罐 cookie，实际 {:?}", got);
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

    /// 蚂蚁 MaaS 的预置要能被调度认出来：表单存下的 URL 就是模块认的那个 URL，
    /// 登录页按 product 字符串回填（`login_url` 认的是 product，不是 id）。
    #[test]
    fn antdigital_preset_is_dispatchable_and_opens_the_console() {
        let pre = presets().as_array().unwrap().iter()
            .find(|p| p["id"] == "antdigital").expect("预置里要有蚂蚁 MaaS").clone();
        assert_eq!(pre["source"]["kind"], json!("web"));
        assert_eq!(pre["source"]["method"], json!("get"));
        assert_eq!(pre["source"]["url"], json!(antdigital::URL));
        let plan = json!({"product": pre["product"], "source": {"kind": "web", "url": antdigital::URL}});
        assert_eq!(login_url(&plan), "https://maas.antdigital.com/console/token-plan-agent");
    }

    /// 蚂蚁 MaaS 整条读取在 plans/antdigital.rs；这里验台账这一半：
    /// 读到的笔落盘、单位固定、会话失效时保留上一份数字（文件头第 ① 条）。
    #[test]
    fn antdigital_fetch_commits_packs_and_keeps_them_when_the_session_expires() {
        let (_path, _guard) = temp_store("antdigital");
        let (ok, msg, id) = save(&json!({"product":"蚂蚁 MaaS","name":"Token 套餐（Agent）","unit":"credits",
            "source":{"kind":"web","url":antdigital::URL,"method":"get","map":{}}}));
        assert!(ok, "{msg}");
        let (base, server) = antdigital::console(json!({
            "/spi/userInfo": [200, r#"{"success":true,"data":{"userId":42,"tenantId":"T-1"}}"#],
            "/credit/plan/packages": [200, r#"{"success":true,"data":{"packages":[
                {"instanceUniqueId":"pkg-1","status":"ACTIVE","packageName":"agent-1000","packageDisplayName":"Agent 1000 包",
                 "totalCredit":1000,"usedCredit":100,"remainingCredit":900,"expireTime":"2999-01-01 00:00:00"},
                {"instanceUniqueId":"pkg-2","status":"PENDING","packageName":"agent-2000","packageDisplayName":"Agent 2000 包",
                 "totalCredit":2000,"usedCredit":0,"remainingCredit":2000,"expireTime":"2999-02-01 00:00:00"}
            ]}}"#],
        }));
        let out = fetch_antdigital(&get(&id).unwrap(), &base, &Default::default(), Some("authorization=good"), "shared");
        server.join().unwrap();
        assert_eq!(out["ok"], json!(true), "{}", out["msg"]);
        assert_eq!(out["msg"], json!("读到 2 笔资源包"));
        // 待生效的那笔列在明细里，但不进余额
        assert_eq!(out["plan"]["left"], json!(900.0));
        assert_eq!(out["plan"]["live_count"], json!(2));
        let saved = get(&id).unwrap();
        assert_eq!(saved["unit"], json!("credits"));
        assert_eq!(saved["packs"].as_array().unwrap().len(), 2);
        assert_eq!(saved["packs"][0]["left"], json!(900.0));
        assert_eq!(saved["source"]["cookie_source"], json!("shared"));
        assert!(saved["source"]["last_ok"].as_f64().unwrap() > 0.0);

        // 会话过期：403 → 只记 last_error，上一份数字原样留着
        let (base, server) = antdigital::console(json!({}));
        let out = fetch_antdigital(&saved, &base, &Default::default(), None, "none");
        server.join().unwrap();
        assert_eq!(out["ok"], json!(false));
        assert!(out["msg"].as_str().unwrap().contains("未登录"), "{}", out["msg"]);
        let after = get(&id).unwrap();
        assert_eq!(after["packs"][0]["left"], json!(900.0));
        assert!(after["source"]["last_error"].as_str().unwrap().contains("未登录"));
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

    /// 真机用例：**签到读不到的站，余额照样要读出来**（老师 2026-12-14）。
    ///
    /// 默认不跑：`cargo test --bin agent-cockpit live_relay -- --ignored --nocapture`
    /// 它会真发请求并写本机台账，所以只在人工核对时跑。
    #[test]
    #[ignore]
    fn live_relay_balance_readable_even_when_checkin_404() {
        crate::secrets::load();
        let list = all();
        let relays: Vec<&Value> = list
            .iter()
            .filter(|p| p["source"]["kind"].as_str() == Some("relay"))
            .collect();
        if relays.is_empty() {
            println!("本机没有中转站套餐，跳过");
            return;
        }
        for plan in relays {
            let id = plan["id"].as_str().unwrap_or("");
            let base = plan["source"]["url"].as_str().unwrap_or("");
            let out = fetch(id);
            let got = get(id).unwrap_or_default();
            let packs = got["packs"].as_array().cloned().unwrap_or_default();
            let bal = packs
                .iter()
                .find(|p| p["resource_id"].as_str().unwrap_or("").ends_with("-balance"))
                .and_then(|p| p["left"].as_f64());
            println!(
                "[{base}] ok={} msg={} 余额={:?} 签到附注={:?}",
                out["ok"],
                out["msg"].as_str().unwrap_or(""),
                bal,
                got["source"]["checkin_note"].as_str().unwrap_or("")
            );
            // 核心断言：只要这个站有余额接口，就必须读到数（哪怕签到 404）
            if out["ok"] == json!(true) {
                assert!(bal.is_some(), "{base} 报成功却没落余额包");
            }
        }
    }



    /// 中转站的套餐记录要能原样读回来：框架 + 签到配置都在 source 里。
    ///
    /// 这里直接写台账文件，而不是走 `save()`：`save()` 会把令牌存进**保管箱**，
    /// 而测试进程里保管箱是锁着的（没解锁就不可能写过，这是对的）。
    /// 要验的是「读回来的形状对不对」，不是「保管箱能不能写」。
    #[test]
    fn relay_plan_round_trips_framework_and_checkin() {
        let (p, _g) = temp_store("relay-roundtrip");
        let body = json!({ "version": 1, "plans": [
            { "id": "p-relay-x", "product": "OmniAi", "account": "", "name": "中转站余额",
              "unit": "usd",
              "owner": { "kind": "site", "id": "site-1" },
              "packs": [],
              "source": { "kind": "relay", "url": "https://sub.omniai.cc",
                          "framework": "sub2api-plugin",
                          "checkin": { "enabled": true, "framework": "sub2api-plugin" },
                          "token_ref": "relay-token:p-relay-x:abc" },
              "note": "", "created": 1.0, "updated": 1.0 }
        ]});
        fs::write(&p, body.to_string()).unwrap();
        let got = get("p-relay-x").expect("应当读回这一份");
        assert_eq!(got["source"]["kind"], json!("relay"));
        assert_eq!(got["source"]["framework"], json!("sub2api-plugin"));
        assert_eq!(got["source"]["checkin"]["framework"], json!("sub2api-plugin"));
        assert_eq!(got["source"]["url"], json!("https://sub.omniai.cc"));
        // 框架能对上后端那张表，才谈得上"按框架定死签到路径"
        assert!(crate::relay::framework("sub2api-plugin").is_some());
    }

    /// 没有令牌的中转站条目**允许**落盘：用户可能尚未执行「登录」，
    /// 存下站点地址后一键流程会自己把令牌补上。
    /// （2026-12-13 她的原话：「这不填着呢吗，为什么不能保存」——原来这里硬拦了。）
    #[test]
    fn relay_plan_without_token_is_allowed() {
        let (p, _g) = temp_store("relay-no-token");
        let (ok, msg, id) = save(&json!({
            "product": "X", "unit": "usd",
            "source": { "kind": "relay", "base": "https://x.com", "framework": "sub2api-user" },
        }));
        assert!(ok, "没令牌也该存得进去：{msg}");
        let got = get(&id).expect("应当读得回来");
        assert_eq!(got["source"]["kind"], json!("relay"));
        assert_eq!(got["source"]["url"], json!("https://x.com"));
        let _ = fs::remove_file(&p);
    }

    /// 站点地址两个名字都认：界面传 `url`，早期版本读 `base`——
    /// 对不上就会出现「明明填了却报请填写站点地址」（2026-12-13 实测）。
    #[test]
    fn relay_accepts_address_from_either_field_name() {
        let (_p, _g) = temp_store("relay-both-names");
        for (field, label) in [("base", "base"), ("url", "url")] {
            let (ok, msg, id) = save(&json!({
                "product": "X", "unit": "usd",
                "source": { "kind": "relay", field: "https://site.example" },
            }));
            assert!(ok, "{field} 字段也该存得进去：{msg}");
            assert_eq!(get(&id).unwrap()["source"]["url"], json!("https://site.example"), "走 {label} 字段");
        }
    }

    /// 只有「令牌不管用」这一类才值得换 refresh 重试。
    /// 把网络错误也认成鉴权失败，会把「连不上」写成「刷新令牌失效」，
    /// 用户照着提示重登一次还是连不上，问题被埋掉。
    #[test]
    fn auth_error_classification_is_narrow() {
        let auth = [
            "HTTP 401：登录已过期，请重新登录",
            "HTTP 403：forbidden",
            "登录态失效（token 过期或没填）",
            "接口回 code=UNAUTHORIZED",
            "{\"code\":\"INVALID_TOKEN\"}",
            "Authorization header is required",
        ];
        for e in auth {
            assert!(is_auth_error(&json!({ "ok": false, "error": e })), "应认成鉴权失败：{e}");
        }
        let other = [
            "连不上：连接超时",
            "HTTP 500：服务器内部错误",
            "响应不是 JSON：<html>",
            "还没填访问令牌",
            "接口里没找到资源包列表",
            "HTTP 403 region_unavailable（边缘节点区域受限，可稍后重试）：Our services are currently unavailable in your region.",
        ];
        for e in other {
            assert!(!is_auth_error(&json!({ "ok": false, "error": e })), "不该认成鉴权失败：{e}");
        }
        // 成功时不可能是鉴权失败
        assert!(!is_auth_error(&json!({ "ok": true })));
    }

    /// 没令牌时登录页要落在 /login：token 只在登录表单提交后才写进 localStorage，
    /// 直接开签到页是个"请先登录"的空壳，用户找不到登录框。
    #[test]
    fn relay_login_url_goes_to_login_when_no_token() {
        let no_token = json!({
            "source": { "kind": "relay", "url": "https://sub.omniai.cc/",
                        "framework": "sub2api-plugin", "token_ref": "" }
        });
        assert_eq!(relay_login_url(&no_token), "https://sub.omniai.cc/login");
        let with_token = json!({
            "source": { "kind": "relay", "url": "https://sub.omniai.cc",
                        "framework": "sub2api-plugin", "token_ref": "relay-token:x" }
        });
        // 有令牌时去框架登记的签到页，方便直接看状态
        assert_eq!(relay_login_url(&with_token), "https://sub.omniai.cc/checkin/");
        let empty = json!({ "source": { "kind": "relay", "url": "" } });
        assert_eq!(relay_login_url(&empty), "");
    }

    #[test]
    fn relay_plans_filters_by_kind() {
        let (p, _g) = temp_store("relay-filter");
        let body = json!({ "version": 1, "plans": [
            { "id": "p-manual", "product": "手工", "unit": "tokens", "packs": [],
              "source": { "kind": "manual" } },
            { "id": "p-relay-1", "product": "中转", "unit": "usd", "packs": [],
              "source": { "kind": "relay", "url": "https://a.com", "framework": "sub2api-user" } }
        ]});
        fs::write(&p, body.to_string()).unwrap();
        let relays = relay_plans();
        assert_eq!(relays.len(), 1, "只该返回 relay 来源的那一份");
        assert_eq!(relays[0]["product"], json!("中转"));
    }

    /// 「能不能签到都应该可以被读取额度」（老师 2026-12-14 原话）。
    ///
    /// openminds 的签到接口 404，但 `/api/v1/auth/me` 能读到余额 $400。
    /// 原来 fetch_relay 在签到失败时直接 return，读余额的代码在它后面，
    /// 于是卡片永远「— usd / 同步失败」。签到与余额必须各自成败各自报。
    #[test]
    fn relay_refresh_succeeds_when_only_balance_is_readable() {
        // 签到失败 + 余额读到了 → 不算失败（这是 openminds 的情形）
        assert!(!relay_refresh_failed(false, true), "签到读不到但余额读到了，必须算成功");
        // 两者都读不到 → 才算失败
        assert!(relay_refresh_failed(false, false));
        // 签到成功但没余额接口 → 也不算失败（有的站只有签到）
        assert!(!relay_refresh_failed(true, false));
        // 都成功
        assert!(!relay_refresh_failed(true, true));
    }

    /// 动作层必须吃 claimable 的结论（不能自己用 enabled 重算），
    /// 否则 claim-page 余额已满（available<0.01）时仍会发 POST。
    #[test]
    fn claim_is_blocked_when_status_says_not_claimable() {
        // 未签、功能开着，但余额已满 → 不可领
        let full = json!({"ok": true, "signed_today": false, "enabled": true, "claimable": false});
        assert!(claim_block_reason(&full).unwrap().contains("不可领取"));
        // 功能关闭
        let off = json!({"ok": true, "signed_today": false, "enabled": false, "claimable": false});
        assert!(claim_block_reason(&off).unwrap().contains("未开启"));
        // 可领时放行
        let ok = json!({"ok": true, "signed_today": false, "enabled": true, "claimable": true});
        assert!(claim_block_reason(&ok).is_none());
    }

    /// 站方暂停签到（OmniAi 2026-12-24 实测 `enabled=false`、页面写「签到暂时关闭」）：
    /// - 动作层不报错、不发 POST，返回 paused 说明；
    /// - 附注写「签到暂时关闭」，绝不能还是「今日未签」（那是把暂停说成自己没签）。
    #[test]
    fn paused_relay_claim_is_not_an_error_and_note_says_paused() {
        let before = json!({
            "ok": true, "signed_today": false, "enabled": false,
            "claimable": false, "streak": 13.0, "total": 5398.0
        });
        let r = paused_claim_result(before.clone());
        assert_eq!(r["ok"], json!(true), "暂停不是失败，不能弹红字");
        assert_eq!(r["paused"], json!(true));
        assert_eq!(r["claimed"], json!(false));
        assert!(r["error"].is_null());
        assert!(r["message"].as_str().unwrap().contains("暂时关闭"));

        let note = relay_checkin_note(&before, 13, Some(5398.0), false);
        assert_eq!(note, "签到暂时关闭 · 累计 13 次 · 签到累计发放 5398");
        assert!(!note.contains("未签"), "暂停不能写成「今日未签」");

        // 正常未签 / 已签的旧文案不变；已签后站方再暂停仍按已签说
        let open = json!({"ok": true, "signed_today": false, "enabled": true});
        assert_eq!(
            relay_checkin_note(&open, 13, Some(5398.0), false),
            "今日未签 · 累计 13 次 · 签到累计发放 5398"
        );
        assert_eq!(relay_checkin_note(&open, 0, None, false), "今日未签");
        let signed = json!({"ok": true, "signed_today": true, "enabled": false});
        assert!(relay_checkin_note(&signed, 3, Some(100.0), false).starts_with("今日已签到"));
    }

    /// fetch_relay 用它判断「状态请求期间配置有没有被改」：
    /// url / 框架 / 令牌指针 / 刷新指针 / user_id 变了算冲突；
    /// 改名、改备注、改资源包等不影响读数的不算。
    #[test]
    fn relay_config_differs_only_on_reading_config() {
        let base = json!({
            "product": "x", "packs": [],
            "source": { "kind": "relay", "url": "https://a.com",
                        "framework": "sub2api-user",
                        "checkin": { "framework": "sub2api-user", "user_id": "1" },
                        "token_ref": "t1", "refresh_ref": "r1" }
        });
        let mut cosmetic = base.clone();
        cosmetic["product"] = json!("改名");
        cosmetic["packs"] = json!([{"label": "账户余额", "left": 1.0}]);
        cosmetic["source"]["last_ok"] = json!(99.0);
        assert!(!relay_config_differs(&base, &cosmetic), "改名/改包不该算配置冲突");

        for key in ["url", "token_ref", "refresh_ref"] {
            let mut changed = base.clone();
            changed["source"][key] = json!("changed");
            assert!(relay_config_differs(&base, &changed), "{key} 变了要重算");
        }
        let mut uid = base.clone();
        uid["source"]["checkin"]["user_id"] = json!("2");
        assert!(relay_config_differs(&base, &uid), "user_id 变了要重算");
        let mut cfw = base.clone();
        cfw["source"]["framework"] = json!("claim-page");
        cfw["source"]["checkin"]["framework"] = json!("claim-page");
        assert!(relay_config_differs(&base, &cfw), "框架变了要重算");
    }

    /// 编辑/改名保存不能清空中转站已读到的签到元数据，也不能丢 New API 的 user_id。
    #[test]
    fn editing_relay_plan_preserves_checkin_metadata_and_user_id() {
        let (p, _g) = temp_store("relay-edit-meta");
        let body = json!({ "version": 1, "plans": [
            { "id": "p-relay-meta", "product": "旧名", "unit": "usd",
              "packs": [{ "resource_id": "p-relay-meta-balance", "label": "账户余额",
                          "left": 399.9963, "total": null, "vendor_seen": true }],
              "source": { "kind": "relay", "url": "https://openminds.one",
                          "framework": "claim-page",
                          "checkin": { "enabled": true, "framework": "claim-page", "user_id": "42" },
                          "checkin_note": "今日已签到 · 今日实领 3.03",
                          "checkin_signed_today": true, "checkin_enabled": true, "checkin_times": 2,
                          "checkin_awarded": 3.03, "checkin_error": "",
                          "last_ok": 123.0, "last_error": "", "token_ref": "relay-token:x" },
              "created": 1.0, "updated": 1.0 }
        ]});
        fs::write(&p, body.to_string()).unwrap();
        let (ok, msg, _) = save(&json!({
            "id": "p-relay-meta", "product": "新名", "unit": "usd",
            "packs": [{ "resource_id": "p-relay-meta-balance", "label": "账户余额",
                        "left": 400.0, "total": null }],
            "source": { "kind": "relay", "url": "https://openminds.one",
                        "framework": "claim-page",
                        "checkin": { "enabled": true, "framework": "claim-page", "user_id": "" } },
        }));
        assert!(ok, "{msg}");
        let got = get("p-relay-meta").unwrap();
        let src = &got["source"];
        assert_eq!(src["checkin"]["user_id"], json!("42"), "表单没带 user_id 时必须保留旧值");
        assert_eq!(src["checkin_note"], json!("今日已签到 · 今日实领 3.03"));
        assert_eq!(src["checkin_signed_today"], json!(true));
        assert_eq!(src["checkin_enabled"], json!(true));
        assert_eq!(src["checkin_times"], json!(2));
        assert_eq!(src["checkin_awarded"], json!(3.03));
        assert_eq!(src["last_ok"], json!(123.0), "来源没变时 last_ok 不能被清掉");
    }

    /// **`save_relay_setup` 不能把没换过的令牌的 last_ok 清零**（2026-12-20）。
    ///
    /// 老师报「登录和刷新额度都没什么反应」的根因：`advance` 每推进一次
    /// （点「登录」、轮询每一拍）都会经过 save_relay_setup，而它原来无条件写
    /// `last_ok = 0.0`。前端 `relayReady` 要求 `last_ok > 0` 才把按钮画成「签到」，
    /// 于是一次网络抖动就把按钮永久打回「登录」，点它又清零 → 死循环。
    /// 实测台账：余额 6534.03 读到了，last_ok 却是 0.0。
    #[test]
    fn save_relay_setup_keeps_last_ok_when_token_unchanged() {
        let (p, _g) = temp_store("relay-lastok-keep");
        let body = json!({ "version": 1, "plans": [
            { "id": "p-r", "product": "星驰", "unit": "usd", "packs": [],
              "source": { "kind": "relay", "url": "https://xingchiapi.com",
                          "framework": "sub2api-user", "token_ref": "relay-token:a",
                          "checkin": { "enabled": true, "framework": "sub2api-user", "user_id": "" },
                          "last_ok": 1000.0, "last_error": "" } }
        ]});
        fs::write(&p, body.to_string()).unwrap();
        // 同一个令牌再写一次（轮询/点登录都会这样）
        let (ok, msg, _) = save_relay_setup(
            "p-r", "https://xingchiapi.com", "sub2api-user", "relay-token:a", "", "");
        assert!(ok, "{msg}");
        assert_eq!(
            get("p-r").unwrap()["source"]["last_ok"], json!(1000.0),
            "令牌没换 = 还是同一个会话，上次读到的时间依然成立，不能清零"
        );
    }

    /// 但**换了令牌就必须清零**：上次那次成功是旧凭据的成绩，不能冒充新凭据可用。
    #[test]
    fn save_relay_setup_resets_last_ok_when_token_changed() {
        let (p, _g) = temp_store("relay-lastok-reset");
        let body = json!({ "version": 1, "plans": [
            { "id": "p-r2", "product": "星驰", "unit": "usd", "packs": [],
              "source": { "kind": "relay", "url": "https://xingchiapi.com",
                          "framework": "sub2api-user", "token_ref": "relay-token:old",
                          "checkin": { "enabled": true, "framework": "sub2api-user", "user_id": "" },
                          "last_ok": 1000.0, "last_error": "" } }
        ]});
        fs::write(&p, body.to_string()).unwrap();
        let (ok, msg, _) = save_relay_setup(
            "p-r2", "https://xingchiapi.com", "sub2api-user", "relay-token:new", "", "");
        assert!(ok, "{msg}");
        assert_eq!(
            get("p-r2").unwrap()["source"]["last_ok"], json!(0.0),
            "换了令牌就得重新证明能读通，不能继承旧令牌的成功时间"
        );
    }
}
