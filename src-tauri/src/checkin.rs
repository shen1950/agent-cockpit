// 每日签到与领积分。
//
// 分工：查状态和领取的报文都在 agenthub 里（凭据解密、各家域名、UA 那些它已经解决了），
// 这一层只做三件事——把结果缓存住给界面画、把「领取」限制在明确入口、按天与时间窗
// 决定后台要不要自己动。
//
// 领取是**写操作**：只有界面上点过「立刻签到」，或者这家开了自动签到且今天还没跑过，
// 才会真发那条请求。厂商侧的当日名额领回来是没有的，所以这里宁可少跑一次。
use crate::registry;
use crate::settings;
use tauri_plugin_notification::NotificationExt;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::sync::Mutex;

/// 支持签到的产品目录。**只用来在"一次都还没查到过"时先把表格的行画出来**——
/// 列表（产品 / 操作 / 自动领 / 提醒）本身是纯 UI，没有任何理由等六家接口。
/// 产品名与顺序跟 agenthub.py 的 CHECKIN_STORES / CHECKIN_LABELS 对齐，
/// 新增一家时两处都要改（跟 local_quota::LOCAL_STORES 同一条规矩）。
pub const CATALOG: &[(&str, &str)] = &[
    ("workbuddy", "WorkBuddy"),
    ("workbuddy-activity", "WorkBuddy 活跃地图"),
    ("workbuddy-travel", "WorkBuddy 旅行猫"),
    ("workbuddy-intl", "WorkBuddy AI"),
    ("trae-cn", "Trae CN"),
    ("minimax", "MiniMax Code"),
    ("astudio", "AStudio"),
    // 每天 300 积分；当天登录过桌面客户端的那笔有效期 7 天（本机 2026-11-05 实测）。
    // 领取＝带桌面头打一条 office/v3/setting_info（agenthub 的 ci_raccoon）；
    // 服务端不发时回 need_login，界面那一步会拉起客户端登一次。
    ("raccoon", "商汤小浣熊"),
    ("qoder-cn", "Qoder CN"),
    ("qoder", "Qoder"),
    // 每天 200 额度（周一翻倍），连签 30 天约 8800。领取＝POST /alice/ug/campaign/landing/checkin，
    // 纯 cookie 鉴权、无签名，**服务端自带幂等**（重复请求回 idempotent:true），重试安全。
    // 只有累计口径（progress.total_amount），没有剩余额度接口。见 agenthub 的 ci_doubao。
    ("doubao", "豆包"),
];

/// 哪几家能**按账号各查一次**。判据是两条都成立：
///   ① 这个产品在这台机器上每个号都留着自己那份登录态（驾驶舱保管箱里的登录包）；
///   ② agenthub 的 checkin 认得出"用这个号的登录态去查"（qoder 系给 `--profile`，
///      WorkBuddy 系给 `--auth-file`，Trae CN 铺 storage.json 走 `--profile`）。
/// 其余几家（MiniMax / AStudio）的登录态是**整机一份**、写死在某个固定路径，
/// 换号必然覆盖掉前一个——硬拆只会给出一个看起来像真的、其实是当前登录号的假答案，
/// 所以宁可只给产品级一行，也不摆一排串号的假账号行。
/// Trae CN 自 12-02 起按卡收 storage.json 登录包（byteCrypto 静态密钥、不绑机器），
/// 每个号各查各的签到，不再"共用登录态/切到该号"。
pub const PER_ACCOUNT: &[&str] = &["qoder", "qoder-cn", "workbuddy", "workbuddy-intl", "trae-cn"];

/// 隐藏账号那一行写着什么。隐藏（她 2026-11-12 要的"暂时不想用了，先灰掉"）＝
/// 不查状态、不自动签到、不计入统计；档案目录和登录包一概不动，恢复即回来。
const HIDDEN_NOTE: &str = "已隐藏：不查状态、不自动签到、不计入统计；点「恢复」就回来";
const RESTORE_NOTE: &str = "已恢复：下一轮刷新会读回这个号自己的状态";

/// 小浣熊的签到状态查询**整个停用**（2026-12-25 21:00 二次实测）。
/// 它的 ci_raccoon 要拉全量积分流水（/points/v2/bills 游标分页）：官网网页当时明明能看明细，
/// AgentCockpit 只读了一次 → 网页「积分明细」立刻加载失败——同 IP 的流水接口被厂商网关
/// 403（X-TT-System-Error: 3），balance / user_info 仍 200。一次请求就能连累整 IP。
/// 所以签到轮询始终 `--skip raccoon`，签到行沿用上一份结果（restore_raccoon_rows 补回）；
/// 手动刷新也不查它（见 refresh_one 的闸）。恢复时把这个改成 false 并防住 bills。
const RACCOON_CHECKIN_DISABLED: bool = true;

/// 跳过小浣熊那一轮时，把上一轮的行按 CATALOG 的位置补回去，否则签到页会整行消失。
/// `run` 的输出顺序跟 CHECKIN_STORES 一致（与 CATALOG 对齐）：小浣熊排在 astudio 之后、
/// qoder 之前，这里按"第一个排在它后面的产品"定位插入点。
fn restore_raccoon_rows(items: &mut Vec<Value>, prev: &[Value]) {
    if items.iter().any(|r| r["product"] == "raccoon") {
        return;
    }
    let old: Vec<Value> = prev.iter().filter(|r| r["product"] == "raccoon").cloned().collect();
    if old.is_empty() {
        return;
    }
    let idx = CATALOG.iter().position(|(p, _)| *p == "raccoon").unwrap_or(usize::MAX);
    let after: Vec<&str> = CATALOG
        .iter()
        .skip(idx.saturating_add(1))
        .map(|(p, _)| *p)
        .collect();
    let at = items
        .iter()
        .position(|r| r["product"].as_str().is_some_and(|p| after.contains(&p)))
        .unwrap_or(items.len());
    for (k, row) in old.into_iter().enumerate() {
        items.insert(at + k, row);
    }
}

/// 最近一次查到的状态（整份数组）。界面每 4 秒刷新，绝不能每次都去发六条网络请求，
/// 所以只在这里存一份，靠 stale() 决定什么时候重新查。
static CACHE: Mutex<Option<Value>> = Mutex::new(None);

/// 缓存还没建起来时用的回落快照（落盘的"上次结果"或静态目录），带 15 秒 TTL
static FALLBACK: Mutex<Option<(f64, Value)>> = Mutex::new(None);
/// 上一次调 agenthub 的失败原因。界面用它显示一条全局提示，
/// 而不是让每一行都孤零零地报“读不到”。
static LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);

pub fn last_error() -> Option<String> {
    LAST_ERROR.lock().ok().and_then(|g| g.clone())
}

fn set_last_error(msg: Option<String>) {
    if let Ok(mut g) = LAST_ERROR.lock() {
        *g = msg;
    }
}
static LEDGER_WRITE: Mutex<()> = Mutex::new(());
static CLAIM_WRITE: Mutex<()> = Mutex::new(());

fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// 本机时刻 HH:MM:SS。日志条目的 `at` 只有日期（按天去重、按天筛都靠它），
/// 「几点几分领的」记在旁边这个 `at_time` 里——她 2026-11-06 要看精确时间；
/// 老条目没有这一栏，界面回落成只显示日期。
fn now_hms() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

/// 整数就不带小数点（30 而不是 30.0），跟界面上其它积分读数同一套写法
fn num_text(v: f64) -> String {
    if v.fract().abs() < 1e-9 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// 每家的计量单位。agenthub 回包里带了 `unit` 就用它；老日志没有这一栏时按这张表回落。
/// 豆包发的是「额度」、玻尔是「光子」，其余签到产品是「积分」；活跃地图是打卡型活动，
/// 单位写「活跃」而不是硬套「积分」（它本来就不发积分）。
/// 前端 app.js 的 CI_UNITS 是同一套口径，两边别各写一份。
pub fn store_unit(store: &str) -> &'static str {
    match store {
        "doubao" => "额度",
        "bohrium" => "光子",
        "workbuddy-activity" => "活跃",
        _ => "积分",
    }
}

/// 一条结果自带的单位：优先厂商/agenthub 给的 `unit`，没给就按 store 回落。
fn item_unit(item: &Value, store: &str) -> String {
    item["unit"].as_str().map(str::trim).filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| store_unit(store).to_string())
}

/// Bound read-only status queries even if the resolver stalls.
fn query_output(mut command: std::process::Command) -> Result<std::process::Output, String> {
    use std::io::Read;
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().map_err(|e| e.to_string())?;
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let read = |stream: &mut dyn Read| {
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).map(|_| bytes)
    };
    let out = std::thread::spawn(move || read(&mut stdout));
    let err = std::thread::spawn(move || read(&mut stderr));
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stdout = out.join().map_err(|_| "读取签到输出失败")?.map_err(|e| e.to_string())?;
                let stderr = err.join().map_err(|_| "读取签到错误输出失败")?.map_err(|e| e.to_string())?;
                return Ok(std::process::Output { status, stdout, stderr });
            }
            Ok(None) if started.elapsed() < Duration::from_secs(90) =>
                std::thread::sleep(Duration::from_millis(100)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(result.err().map(|e| e.to_string()).unwrap_or_else(|| "查询超过 90 秒".into()));
            }
        }
    }
}

fn run(extra: &[&str]) -> Result<Value, String> {
    let mut args: Vec<&str> = vec!["checkin"];
    args.extend_from_slice(extra);
    args.push("--json");
    let out = match crate::agenthub::command(&args)
        .and_then(|mut c| if extra.contains(&"--claim") { c.output().map_err(|e| e.to_string()) } else { query_output(c) }) {
        Ok(o) => o,
        Err(e) => {
            let msg = format!(
                "签到后端调用失败：{e}"
            );
            return Err(msg);
        }
    };
    if !out.status.success() {
        let s = String::from_utf8_lossy(&out.stderr);
        let msg = format!(
            "签到后端失败：{}",
            s.trim().chars().take(180).collect::<String>()
        );
        return Err(msg);
    }
    let parsed: Value = match serde_json::from_slice(&out.stdout) {
        Ok(v) => v,
        Err(e) => {
            let msg = format!("签到后端输出不是 JSON：{e}");
            return Err(msg);
        }
    };
    if parsed.is_array() { Ok(parsed) } else { Err("签到后端结果格式错误。".into()) }
}

fn state_path() -> std::path::PathBuf {
    registry::base_dir().join("checkin.json")
}

fn load_state() -> Value {
    let v = fs::read_to_string(state_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| json!({}));
    let mut o = match v.as_object() {
        Some(o) => o.clone(),
        None => serde_json::Map::new(),
    };
    for (k, d) in [("done", json!({})), ("log", json!([])), ("pending", json!({})), ("arrived", json!([])), ("expired", json!([])), ("auto_fails", json!({})), ("hidden_accounts", json!([])), ("hidden_by_card", json!([])), ("growth_seen", json!({})), ("growth_notices", json!([]))] {
        if !o.contains_key(k) {
            o.insert(k.into(), d);
        }
    }
    let mut state = Value::Object(o);
    normalize_legacy_workbuddy(&mut state);
    backfill_log_times(&mut state);
    backfill_log_units(&mut state);
    state
}

// Product-only entries have no stable owner after login changes. Retain ambiguous
// history, but never query the newly logged-in account to settle an older claim.
// WorkBuddy AI 2026-12-17 起改为「签到领积分」，旧的每日活跃奖励（30 积分次日到账）
// 已停止发放；遗留的 pending 同样归档，不再轮询到账。
fn normalize_legacy_workbuddy(st: &mut Value) {
    let pending = st["pending"].as_object().cloned().unwrap_or_default();
    for (key, entry) in pending {
        if key == "workbuddy-intl" || key.starts_with("workbuddy-intl|")
            || key.starts_with("workbuddy-intl@") {
            if !st["unassigned_pending"].is_object() { st["unassigned_pending"] = json!({}); }
            st["unassigned_pending"][&key] = entry;
            st["pending"].as_object_mut().map(|o| o.remove(&key));
        }
    }
    for (list, message) in [("log", "message"), ("arrived", "text")] {
        let rows = st[list].as_array().cloned().unwrap_or_default();
        let mut kept = Vec::new();
        for row in &rows {
            let anonymous = row["store"] == "workbuddy-intl"
                && row["account"].as_str().unwrap_or("").is_empty();
            let text = row[message].as_str().unwrap_or("");
            let arrival_body = text.split_once('」').map(|(_, tail)| tail);
            let duplicate = anonymous && text.contains("到账的 30 积分")
                && arrival_body.is_some() && rows.iter().any(|other|
                    other["store"] == row["store"] && other["at"] == row["at"]
                    && !other["account"].as_str().unwrap_or("").is_empty()
                    && other[message].as_str().and_then(|s| s.split_once('」').map(|(_, t)| t)) == arrival_body);
            if !duplicate {
                let mut entry = row.clone();
                if anonymous { entry["account"] = json!("历史记录（未记录账号）"); }
                kept.push(entry);
            }
        }
        st[list] = json!(kept);
    }
}

/// 一次性回填：2026-11-06 之前写的日志条目只有日期（`at`），精确时刻从未落盘。
/// 能救的只有三个真实来源，按可信度依次：
///   ① 回填条目自己的消息里嵌着厂商到账时间戳（「…」2026-10-30 07:10:38 到账的 30 积分）；
///   ② pending 里还留着的 since——领取发起的那一刻；
///   ③ arrived 里还留着的 at——检测到到账的那一刻（列表只留 20 条，能对上得很少）。
/// 三个来源都对不上的（绝大多数旧条目）本地只剩日期，那就继续只有日期——
/// 凭空编一个时刻比没有更糟。已有 at_time 的新条目一律不动。
fn backfill_log_times(st: &mut Value) {
    let pend = st["pending"].as_object().cloned().unwrap_or_default();
    let unassigned = st["unassigned_pending"].as_object().cloned().unwrap_or_default();
    let arrived = st["arrived"].as_array().cloned().unwrap_or_default();
    let rows = match st["log"].as_array_mut() {
        Some(r) => r,
        None => return,
    };
    for row in rows.iter_mut() {
        if row.get("at_time").is_some() { continue; }
        let store = row["store"].as_str().unwrap_or("");
        let account = row["account"].as_str().unwrap_or("");
        let at = row["at"].as_str().unwrap_or("");
        let mut hit: Option<String> = None;
        // ① 厂商时间戳：格式「{label}」{YYYY-MM-DD HH:MM:SS} 到账的 30 积分。
        //   「最近一笔于 {ts} 到账」那种消息里的时间戳是上一笔的，不是这一条的，不认。
        let msg = row["message"].as_str().unwrap_or("");
        if let Some(i) = msg.find("到账的 30 积分") {
            if let Some(ts) = i.checked_sub(20).and_then(|s| msg.get(s..i - 1)) {
                if is_stamp(ts) && msg[..i - 20].ends_with('」') {
                    hit = Some(ts[11..19].to_string());
                }
            }
        }
        // ② pending.since：领取发起的时刻。只认真正领到/在等的条目——
        //   失败的重试行不该被钉上后来成功那一笔的时刻。
        //   账号行的键是 store@账号，产品行是 store；WorkBuddy AI 的键带 |今天，
        //   其他家不带（日期在值的 today 里）；产品级 WorkBuddy AI 的旧键被
        //   normalize_legacy_workbuddy 挪进了 unassigned_pending。
        if hit.is_none() && !at.is_empty() {
            let real = row["claimed"].as_bool().unwrap_or(false)
                || row["settling"].as_bool().unwrap_or(false)
                || row["already"].as_bool().unwrap_or(false);
            if real {
                let mut keys: Vec<String> = Vec::new();
                if account.is_empty() {
                    keys.push(format!("{store}|{at}"));
                    keys.push(store.to_string());
                } else {
                    keys.push(format!("{store}@{account}|{at}"));
                    keys.push(format!("{store}@{account}"));
                }
                for k in keys {
                    if let Some(e) = pend.get(&k).or_else(|| unassigned.get(&k)) {
                        if k.contains('|') || e["today"].as_str() == Some(at) {
                            hit = e["since"].as_f64().map(epoch_hms);
                            break;
                        }
                    }
                }
            }
        }
        // ③ arrived.at：检测到到账的那一刻
        if hit.is_none() && !at.is_empty() {
            let mut m = arrived.iter().filter(|a| {
                a["store"].as_str() == Some(store)
                    && a["account"].as_str().unwrap_or("") == account
                    && a["log_date"].as_str() == Some(at)
            });
            if let (Some(a), None) = (m.next(), m.next()) {
                hit = a["at"].as_f64().map(epoch_hms);
            }
        }
        if let Some(t) = hit { row["at_time"] = json!(t); }
    }
}

/// 给老日志补上「单位」和能确定的「金额」。
///
/// 2026-12-16 用户要求：签到日志每一条都要写清本次获得多少、单位是什么
/// （豆包是「额度」、玻尔是「光子」），不管是驾驶舱领的、自动领的，还是自己在
/// 官方客户端签的。新记录在写入时就带 `credit` / `reward` / `unit`；这里只补历史上
/// 当时没记的那些：
///   ① `unit` 按 store 口径补齐（已有值不动）；
///   ② `credit` 先从消息里的「30 积分 / 200 额度 / 10 光子」认；
///   ③ 外部签到那几条当时只写了文案，按各家固定日奖励补：小浣熊 300 积分、
///      WorkBuddy AI 30 积分、豆包 200 额度（周一翻倍 400）；活跃地图是打卡型活动、
///      本来就不发积分，不补金额；
///   ④ 其余认不出的（MiniMax / 旅行猫这种每天金额会变的）保持空——界面写「—」，
///      不拿现在的日奖励冒充历史。
fn backfill_log_units(st: &mut Value) {
    let rows = match st["log"].as_array_mut() {
        Some(r) => r,
        None => return,
    };
    for row in rows.iter_mut() {
        let store = row["store"].as_str().unwrap_or("").to_string();
        let has_unit = row["unit"].as_str().map(|s| !s.trim().is_empty()).unwrap_or(false);
        if !has_unit {
            row["unit"] = json!(store_unit(&store));
        }
        let credit_missing = row.get("credit").map(|v| v.is_null()).unwrap_or(true);
        if !credit_missing {
            continue;
        }
        // 只有真领到 / 已领过 / 在等到账 / 外部签到才补金额；失败的重试行不碰
        let successish = row["claimed"].as_bool() == Some(true)
            || row["already"].as_bool() == Some(true)
            || row["settling"].as_bool() == Some(true)
            || row["arrived"].as_bool() == Some(true)
            || row["source"].as_str() == Some("external");
        if !successish {
            continue;
        }
        let msg = row["message"].as_str().unwrap_or("");
        if let Some((amount, unit)) = parse_amount_in_message(msg) {
            row["credit"] = json!(amount);
            if !has_unit {
                row["unit"] = json!(unit);
            }
            continue;
        }
        if row["source"].as_str() == Some("external") {
            if let Some((amount, unit)) = fixed_external_reward(&store, row["at"].as_str().unwrap_or("")) {
                row["credit"] = json!(amount);
                row["unit"] = json!(unit);
            }
        }
    }
    // 旅行猫派出那一行（settling）当时没记本趟奖励：按它后面最近一笔领到的积分补上
    // （派出 → 到点 → 领取，一天最多派一趟；下一笔领取就是这一趟的）。
    let claims: Vec<(usize, String)> = rows.iter().enumerate()
        .filter(|(_, r)| r["store"] == "workbuddy-travel"
            && r["claimed"].as_bool() == Some(true) && r["credit"].as_f64().is_some())
        .map(|(i, r)| (i, format!("{} {}", r["at"].as_str().unwrap_or(""), r["at_time"].as_str().unwrap_or(""))))
        .collect();
    for i in 0..rows.len() {
        let needs = rows[i]["store"] == "workbuddy-travel"
            && rows[i]["settling"].as_bool() == Some(true)
            && rows[i]["claimed"].as_bool() != Some(true)
            && rows[i]["reward"].is_null()
            && rows[i]["credit"].is_null();
        if !needs { continue; }
        let stamp = format!("{} {}", rows[i]["at"].as_str().unwrap_or(""), rows[i]["at_time"].as_str().unwrap_or(""));
        if let Some((j, _)) = claims.iter().find(|(j, s)| *j > i && *s >= stamp) {
            let amount = rows[*j]["credit"].clone();
            rows[i]["reward"] = amount;
        }
    }
}

/// 从文案里认「紧挨着单位词前面的那个数」：`跟踪这一天的 30 积分` → (30, "积分")。
/// 只认 积分 / 额度 / 光子 三个单位词；日期、token 数这些不带单位词的数不认。
fn parse_amount_in_message(msg: &str) -> Option<(f64, &'static str)> {
    for unit in ["积分", "额度", "光子"] {
        for (idx, _) in msg.match_indices(unit) {
            let trimmed = msg[..idx].trim_end();
            let bytes = trimmed.as_bytes();
            let mut start = bytes.len();
            while start > 0 && (bytes[start - 1].is_ascii_digit() || bytes[start - 1] == b'.') {
                start -= 1;
            }
            if start < bytes.len() {
                if let Ok(v) = trimmed[start..].parse::<f64>() {
                    if v.is_finite() {
                        return Some((v, unit));
                    }
                }
            }
        }
    }
    None
}

/// 外部签到没有记录当时的金额时，按各家固定的日奖励补。
/// 只补「每天金额固定」的三家：小浣熊 300 积分、WorkBuddy AI 30 积分、
/// 豆包 200 额度（周一翻倍 400，见 agenthub 的 DOUBAO_DAILY 注释）。
/// 其余几家每天奖励会变（MiniMax / 旅行猫 / WorkBuddy 活动档位），不在这里猜。
fn fixed_external_reward(store: &str, date: &str) -> Option<(f64, &'static str)> {
    match store {
        "raccoon" => Some((300.0, "积分")),
        "workbuddy-intl" => Some((30.0, "积分")),
        "doubao" => {
            use chrono::Datelike;
            let monday = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
                .map(|d| d.weekday() == chrono::Weekday::Mon)
                .unwrap_or(false);
            Some((if monday { 400.0 } else { 200.0 }, "额度"))
        }
        _ => None,
    }
}

/// "YYYY-MM-DD HH:MM:SS" 的 19 位定长校验（只看骨架，不验日期真伪）
fn is_stamp(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 19
        && b[4] == b'-' && b[7] == b'-' && b[10] == b' '
        && b[13] == b':' && b[16] == b':'
        && b.iter().enumerate().all(|(i, c)| matches!(i, 4 | 7 | 10 | 13 | 16) || c.is_ascii_digit())
}

/// 纪元秒 → 本机 HH:MM:SS。和 now_hms() 同一套写法，只是时刻从哪来不同
fn epoch_hms(secs: f64) -> String {
    chrono::DateTime::from_timestamp(secs as i64, 0)
        .map(|d| d.with_timezone(&chrono::Local).format("%H:%M:%S").to_string())
        .unwrap_or_default()
}

fn rename_ledger_account(st: &mut Value, store: &str, from: &str, to: &str) {
    let old = format!("{store}@{from}");
    let new = format!("{store}@{to}");
    for field in ["done", "pending"] {
        let map = st[field].as_object().cloned().unwrap_or_default();
        for (key, mut value) in map {
            if key == old || key.starts_with(&format!("{old}|")) {
                let new_key = format!("{new}{}", &key[old.len()..]);
                if value.is_object() {
                    if let Some(label) = value["label"].as_str() {
                        value["label"] = json!(label.replace(&format!(" · {from}"), &format!(" · {to}")));
                    }
                }
                st[field].as_object_mut().map(|o| { o.remove(&key); o.insert(new_key, value); });
            }
        }
    }
    for field in ["log", "arrived"] {
        if let Some(rows) = st[field].as_array_mut() {
            for row in rows {
                if row["store"] == store && row["account"] == from {
                    row["account"] = json!(to);
                    for key in ["label", "message", "text", "id"] {
                        if let Some(s) = row[key].as_str() {
                            row[key] = json!(s.replace(&format!(" · {from}"), &format!(" · {to}"))
                                .replace(&old, &new));
                        }
                    }
                }
            }
        }
    }
    // Cached rows carry the old action key; rebuild them after renaming.
    st.as_object_mut().map(|o| o.remove("last"));
}

pub fn rename_account(app: &str, from: &str, to: &str) {
    let Some(store) = crate::local_quota::store_for(app) else { return; };
    let _guard = LEDGER_WRITE.lock().unwrap();
    let mut st = load_state();
    rename_ledger_account(&mut st, store, from, to);
    rename_hidden_keys(&mut st, store, from, to);
    save_state(&st);
    *CACHE.lock().unwrap() = None;
    *FALLBACK.lock().unwrap() = None;
    if let Ok(mut wants) = WANT.lock() {
        for row in wants.iter_mut() {
            if row["store"] == store && row["account"] == from { row["account"] = json!(to); }
        }
    }
}

/// 交给界面那份：`last` 是"上次查到的整份结果"，只给后端自己用来先把表格画出来，
/// 没必要跟着每 4 秒一轮的状态报文来回传。
fn hidden_intl_watch(st: &Value, key: &str) -> bool {
    key.strip_prefix("workbuddy-intl@").and_then(|s| s.rsplit_once('|'))
        .is_some_and(|(account, _)| account_hidden(st, "workbuddy-intl", account))
}

fn public_state(st: &Value) -> Value {
    let mut s = st.clone();
    if let Some(rows) = s["pending"].as_object_mut() {
        rows.retain(|key, _| !hidden_intl_watch(st, key));
    }
    if let Some(rows) = s["expired"].as_array_mut() {
        rows.retain(|row| !hidden_intl_watch(st, row["key"].as_str().unwrap_or("")));
    }
    if let Some(o) = s.as_object_mut() {
        o.remove("last");
    }
    s
}

fn save_state(v: &Value) {
    let p = state_path();
    if let Some(dir) = p.parent() {
        let _ = fs::create_dir_all(dir);
    }
    // 先写临时文件再改名：签到记录被半截读走，下一轮就会以为今天还没跑过
    let tmp = p.with_extension("json.tmp");
    if let Ok(s) = serde_json::to_string_pretty(v) {
        if fs::write(&tmp, s).is_ok() {
            let _ = fs::rename(&tmp, &p);
        }
    }
}

/// 缓存还新不新。查一次要打六家接口，给 5 分钟；手动点「刷新」走 refresh() 不看这个。
pub fn stale() -> bool {
    let g = CACHE.lock().unwrap();
    match &*g {
        None => true,
        Some(v) => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            let at = v["fetched_at"].as_f64().unwrap_or(0.0);
            now - at > 300.0
        }
    }
}

pub fn refresh() -> Value {
    refresh_impl(false)
}

/// 手动点「刷新状态」用：全部产品查一遍（但小浣熊仍然跳过，见 RACCOON_CHECKIN_DISABLED）。
pub fn refresh_force() -> Value {
    refresh_impl(true)
}

fn refresh_impl(_force: bool) -> Value {
    // 小浣熊的签到查询已整个停用（流水接口请求一次就触发整 IP 风控 403）：
    // 每一轮（含手动刷新）都 `--skip raccoon`，不发任何请求；它的签到行沿用上一份结果。
    let skip_raccoon = RACCOON_CHECKIN_DISABLED;
    let args: &[&str] = if skip_raccoon { &["--skip", "raccoon"] } else { &[] };
    match run(args) {
        Ok(items) => {
            set_last_error(None);
            let now = now_secs();
            // 产品行后面挂上各账号自己的行（只有"登录态按账号各存一份、且存了不止一个号"
            // 的产品才挂）。这一步是几次额外的 agenthub 调用，所以只在这一条后台路径上做，
            // 界面那 4 秒一轮读的是缓存。
            let expanded = expand_accounts(items);
            let mut items = Value::Array(filter_items(
                expanded.as_array().cloned().unwrap_or_default(),
                &store_visible,
            ));
            // 「没找到登录态 <路径>」先改写成「未登录」再往下走：后面的外部签到认领
            // 不该把"没登过"当错误看
            soften_missing_login(&mut items);
            let _guard = LEDGER_WRITE.lock().unwrap();
            let mut st = load_state();
            if skip_raccoon {
                // 这一轮没查小浣熊：把上一轮的行原样补回去，别让它从签到页消失。
                // 上一轮的行先看内存缓存，其次看落盘的 last（冷启动刚开时只有它）。
                let mut arr = items.as_array().cloned().unwrap_or_default();
                let prev: Vec<Value> = CACHE
                    .lock()
                    .ok()
                    .and_then(|c| c.as_ref().and_then(|v| v["items"].as_array().cloned()))
                    .filter(|a| a.iter().any(|r| r["product"] == "raccoon"))
                    .or_else(|| {
                        st["last"]["items"]
                            .as_array()
                            .cloned()
                            .filter(|a| a.iter().any(|r| r["product"] == "raccoon"))
                    })
                    .unwrap_or_default();
                restore_raccoon_rows(&mut arr, &prev);
                items = Value::Array(arr);
            } else if let Some(o) = st.as_object_mut() {
                // 记下这次真的查了小浣熊，后台下一轮按这个时间算 6 小时
                o.insert("raccoon_checked_at".into(), json!(now));
            }
            // 建表是在无锁阶段做的，期间用户可能又藏/恢复了号；按落盘清单把标记补齐，
            // 免得这份旧 items 把刚写的隐藏盖回去、界面要等下一轮才重新藏起来。
            reconcile_hidden_marks(&mut items, &st);
            record_external_signins(&items, &mut st);
            // 成长计划新任务：WorkBuddy 只读状态里顺带带回来了任务清单（agenthub 的 ci_workbuddy）
            if let Some(rows) = items.as_array() {
                observe_growth_tasks(&mut st, rows);
            }
            // 「累计获得」从积分包台账算（一笔一行加起来），比厂商的累计字段覆盖广得多
            apply_earned(&mut items);
            // 中转站行追加在最后：它们不走 agenthub，但要和厂商行摆在一张表里。
            // 放在 apply_earned 之后是有意的——中转站的「累计」来自它自己的台账，
            // 不该被 quota_ledger 那套「签到包」口径二次加工。
            {
                let cfg_auto = st["auto"].clone();
                if let Some(arr) = items.as_array_mut() {
                    arr.extend(relay_rows(&st, &cfg_auto));
                }
            }
            // 把这次的结果落盘：下次刚开机、后台第一轮还没跑完时，界面就能拿它先把
            // 整张表画出来（产品名、备注、操作列都在里面），不用干等六家接口。
            let mut persisted = st.clone();
            persisted["last"] = json!({ "items": items, "fetched_at": now });
            save_state(&persisted);
            let v = json!({ "ok": true, "items": items, "fetched_at": now, "state": public_state(&st) });
            *CACHE.lock().unwrap() = Some(v.clone());
            v
        }
        Err(e) => {
            set_last_error(Some(e.clone()));
            json!({ "ok": false, "msg": e })
        }
    }
}

/// 一个积分包算不算「签到获得的」：None 不算（余额快照、购买），
/// Some(true) 是签到类，Some(false) 是别的来源（裂变包、邀请奖励、体验版…）。
///
/// 用关键词而不是按产品硬编码一张表：厂商改包名比改接口勤，
/// 白名单一过期就全变 0，而关键词（签到 / 每日 / 赠送 / 登录）十年都不会换说法。
fn earned_kind(label: &str) -> Option<bool> {
    let l = label.to_lowercase();
    // 余额快照包不是「发放」：小浣熊的「可用积分」一笔就 22 万，加进去会把累计撑成假数；
    // 「套餐额度」是订阅额度不是积分；「购买」是她自己买的，不是签到拿的。
    if l.contains("可用积分") || l.contains("套餐额度") || l.contains("余额") || l.contains("购买") {
        return None;
    }
    let signin = l.contains("签到") || l.contains("每日") || l.contains("bonus pack")
        || l.contains("活动赠送") || l.contains("平台赠送") || l.contains("登录");
    Some(signin)
}

/// 台账里的账号名常常带后缀：Trae 存的是「0998〈demo@example.com〉」，
/// 而签到行只写「0998」。按「全等，或后面紧跟 〈/（/(/@」认人——
/// 用裸 starts_with 会让 0998 把 09980 的包也吞掉。
fn earned_acct_match(rec: &str, want: &str) -> bool {
    if rec == want {
        return true;
    }
    if want.is_empty() || !rec.starts_with(want) {
        return false;
    }
    matches!(rec[want.len()..].chars().next(), Some('〈') | Some('（') | Some('(') | Some('@'))
}

/// 「累计获得」：把这家发过的积分包加起来。
///
/// 厂商给「累计」字段的只有 WorkBuddy（total_credits）和豆包（progress.total_amount），
/// 其余几家只回当日奖励——但每家都是**按包发放**的，`quota-ledger.json` 里一笔一行、
/// 带发放时间和总额（额度页刷新时 `quota_ledger::backfill` 落的），加起来就是
/// 「到现在一共发给你多少」。这是用户 2026-12-10 指出的口径，比日志累加全得多：
/// 台账从额度页第一次读到的 2026-10 就开始了，日志只记驾驶舱自己领的那几笔。
fn apply_earned(items: &mut Value) {
    let ledger = crate::quota_ledger::saved_records();
    let packs = match ledger["packs"].as_object() {
        Some(p) => p,
        None => return,
    };
    // 先按 app 归堆，省得每个 item 都全表扫一遍（台账现在 1600+ 笔）
    let mut by_app: HashMap<&str, Vec<&Value>> = HashMap::new();
    for (k, v) in packs {
        if let Some(app) = k.split('\u{1f}').next() {
            by_app.entry(app).or_default().push(v);
        }
    }
    // 「(app, 金额) 出现过几次」。签到积分都是整十起（300 / 400 / 800 / 1000…），
    // 带零头又只出现过一次的，是某次读到的**池子余额**被台账当成了一笔：
    // 小浣熊的「每日积分 1243」、MiniMax 的「签到 2024」都是这么进来的。
    // 但 WorkBuddy AI 每天 25 分是真实档位（一天一笔、几十笔同额），不能一刀切按整十剔——
    // 2026-12-11 那一版整十规则把 WorkBuddy AI 73 笔 25 分全剔光，累计直接变 0。
    let mut freq: HashMap<(String, i64), usize> = HashMap::new();
    for (k, v) in packs {
        if let Some(app) = k.split('\u{1f}').next() {
            let t = (v["total"].as_f64().unwrap_or(0.0) * 1000.0).round() as i64;
            *freq.entry((app.to_string(), t)).or_insert(0) += 1;
        }
    }
    let arr = match items.as_array_mut() {
        Some(a) => a,
        None => return,
    };
    for item in arr.iter_mut() {
        let store = item["product"].as_str().unwrap_or("").to_string();
        // 活跃地图 / 旅行猫挂在 workbuddy 这个 app 上，但它们的包跟 WorkBuddy 主产品是同一批——
        // 算一遍就等于给同一批积分记三次。这两家的口径各自另算（活跃地图不发积分、旅行猫按趟）。
        if store.is_empty() || store == "workbuddy-activity" || store == "workbuddy-travel" {
            continue;
        }
        let is_acc = item["scope"].as_str() == Some("account");
        let account = item["ledger_account"].as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| item["account"].as_str())
            .unwrap_or("")
            .to_string();
        // Trae CN 的 app id 在历史上换过（traework-cn → trae-cn），台账两边都可能有，
        // 所以两种键都认，靠下面的去重键把同一笔合并掉。
        let mut keys: Vec<String> = Vec::new();
        if let Some(app) = crate::local_quota::app_for_store(&store) {
            keys.push(app.to_string());
        }
        if !keys.iter().any(|k| k == &store) {
            keys.push(store.clone());
        }
        let mut signin = 0.0f64;
        let mut all = 0.0f64;
        let mut n = 0usize;
        let mut n_signin = 0usize;
        let mut from = String::new();
        // 同一笔包可能在两个 app 键下各有一份记录（Trae 的 app id 换过），
        // 按「发放额 + 到期 + 包名 + 到账时间」认人。
        // ⚠ 到账时间必须进键：AStudio 的「国庆每日登录赠送」六笔都是 5000 分、同一天到期，
        // 只按前三项去重会把六笔并成一笔，累计直接少 25000。
        let mut seen: HashSet<(u64, String, String, String)> = HashSet::new();
        for key in &keys {
            for rec in by_app.get(key.as_str()).map(|v| v.as_slice()).unwrap_or(&[]) {
                if is_acc && !earned_acct_match(rec["account"].as_str().unwrap_or(""), &account) {
                    continue;
                }
                let label = rec["label"].as_str().unwrap_or("").to_string();
                let kind = match earned_kind(&label) { Some(k) => k, None => continue };
                let total = rec["total"].as_f64().unwrap_or(0.0);
                if total <= 0.0 {
                    continue;
                }
                // 签到积分都是整十起（300 / 400 / 800 / 1000…）。带零头的那几笔不是单笔发放，
                // 而是某次读到的**池子余额**被台账当成了一笔：小浣熊的「每日积分 1243」、
                // MiniMax 的「签到 2024」都是这么进来的——用户 2026-12-10 一眼看出
                // 「怎么还有零有整的」。
                // 判据必须是「非整十 **且** 这个金额在该家只出现过一次」：
                // WorkBuddy AI 每天 25 分是真实档位（73 笔同额），只按整十剔会把整列清零
                // （2026-12-11 用户截图那个 0 就是这么来的）。
                let amount_key = (total * 1000.0).round() as i64;
                let odd = (total.round() as i64) % 10 != 0;
                if kind && odd {
                    let n_same = freq.get(&(key.clone(), amount_key)).copied().unwrap_or(0);
                    if n_same <= 1 {
                        continue;
                    }
                }
                let exp = rec["expires_on"].as_str().unwrap_or("").to_string();
                let granted = rec["granted_on"].as_str().unwrap_or("").to_string();
                let dedup = ((total * 1000.0).round() as u64, exp, label, granted);
                if !seen.insert(dedup) {
                    continue;
                }
                n += 1;
                all += total;
                if kind {
                    n_signin += 1;
                    signin += total;
                }
                if let Some(g) = rec["granted_on"].as_str() {
                    let g = g.trim();
                    // 认不出日期的（null / 空 / 推算失败）不参与起算日，别把 "null" 写成起点
                    if g.len() >= 10 && g.as_bytes()[..10].iter().all(|c| c.is_ascii_digit() || *c == b'-')
                        && (from.is_empty() || g < from.as_str()) {
                        from = g.chars().take(10).collect();
                    }
                }
            }
        }
        if n == 0 {
            continue;
        }
        if let Some(o) = item.as_object_mut() {
            o.insert("earned".into(), json!({
                "signin": signin.round(), "signin_packs": n_signin,
                "all": all.round(), "packs": n, "from": from,
            }));
        }
    }
}

/// 今天这一天（store+账号）有没有一笔"已经到手"的签到：驾驶舱自己领的
/// （claimed / already / settling）或已经记过的外部签到。外部签到的自动检测
/// 和手动补记都靠它去重，同一天同一家最多记一笔。
fn log_hit_today(st: &Value, store: &str, account: &str, today: &str) -> bool {
    st["log"].as_array().map(|rows| rows.iter().any(|x| {
        x["store"].as_str() == Some(store)
            && x["account"].as_str().unwrap_or("") == account
            && x["at"].as_str() == Some(today)
            && (x["claimed"].as_bool().unwrap_or(false)
                || x["already"].as_bool().unwrap_or(false)
                || x["settling"].as_bool().unwrap_or(false)
                || x["source"].as_str() == Some("external"))
    })).unwrap_or(false)
}

fn append_external(st: &mut Value, store: &str, account: &str, today: &str, message: &str,
                   credit: Option<f64>, reward: Option<f64>, unit: &str) {
    append_external_at(st, store, account, today, &now_hms(), message, credit, reward, unit);
}

/// 外部签到（不是驾驶舱领的）写一条日志。
/// `credit` = 本次拿到的金额（读状态时拿到的日奖励），`reward` = 还没到手的预期金额
/// （如旅行猫派出那一趟的奖励），`unit` = 该产品的计量单位（豆包=额度、玻尔=光子、其余=积分）。
/// 2026-12-16 用户要求日志每一条都要写清本次获得多少 + 单位，所以这两个字段必须带上。
fn append_external_at(st: &mut Value, store: &str, account: &str, today: &str, time: &str, message: &str,
                      credit: Option<f64>, reward: Option<f64>, unit: &str) {
    let mut log = st["log"].as_array().cloned().unwrap_or_default();
    log.push(json!({
        "at": today, "at_time": time, "store": store, "account": account,
        "source": "external", "message": message,
        "credit": credit, "reward": reward, "unit": unit,
    }));
    if log.len() > 2000 {
        log.drain(0..log.len() - 2000);
    }
    st["log"] = json!(log);
}

/// 从缓存快照里找这一行的日奖励和单位（不发网络请求）。补记外部签到、已领过这类
/// agenthub 回包没带 reward 的场景靠它把「本次获得多少」补上。
fn cached_row_reward(store: &str, account: &str) -> (Option<f64>, Option<String>) {
    let snap = snapshot();
    let items = match snap["items"].as_array() {
        Some(a) => a,
        None => return (None, None),
    };
    let hit = items.iter().find(|x| {
        x["product"].as_str() == Some(store)
            && (account.is_empty()
                || x["account"].as_str().unwrap_or("") == account
                || x["ledger_account"].as_str().unwrap_or("") == account)
    });
    match hit {
        Some(it) => (
            it["reward"].as_f64(),
            it["unit"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
        ),
        None => (None, None),
    }
}

/// 补记一条「官方客户端手动签到」。她在官方客户端里自己签的（WorkBuddy AI 是当天在
/// 客户端里用过），驾驶舱日志里没有这一笔——补上并标注来源，翻日志时才分得清
/// 哪次是驾驶舱签的、哪次是自己签的。同时把当天记成 done：名额已经在手，
/// 自动领不该再发一次。
pub fn record_external(store: &str, account: &str) -> Value {
    if store.is_empty() {
        return json!({ "ok": false, "msg": "没说要补记哪一家" });
    }
    // 按账号各记各的产品，产品行上没说是哪个号——按当前登录身份落到它名下，
    // 与 claim() 解析当前账号用同一套逻辑，键才对得上
    let resolved;
    let account = if per_account(store) && account.is_empty() {
        let app = crate::local_quota::app_for_store(store).unwrap_or(store);
        match crate::authpack::live_identity(app)
            .and_then(|(a, u)| crate::authpack::card_for_login(app, &a, &u)) {
            Some(n) => { resolved = n; resolved.as_str() }
            None => return json!({ "ok": false,
                "msg": "读不出当前登录的账号：先在客户端登它一次，或在账号那一行上补记" }),
        }
    } else { account };
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let key = if account.is_empty() { store.to_string() } else { format!("{store}@{account}") };
    // 补记也要写清本次获得多少 + 单位：从缓存快照里这一行拿日奖励和单位
    let (cached_reward, cached_unit) = cached_row_reward(store, account);
    let unit = cached_unit.unwrap_or_else(|| store_unit(store).to_string());
    let _guard = LEDGER_WRITE.lock().unwrap();
    let mut st = load_state();
    if st["done"][&key].as_str() == Some(today.as_str())
        || log_hit_today(&st, store, account, &today) {
        return json!({ "ok": true, "already": true,
            "message": "今天已经记过了：驾驶舱领过，或外部签到已有记录" });
    }
    append_external(&mut st, store, account, &today, "官方客户端手动签到",
        cached_reward, None, &unit);
    st["done"].as_object_mut().map(|o| { o.insert(key, json!(today)); });
    save_state(&st);
    *CACHE.lock().unwrap() = None;
    json!({ "ok": true, "message": format!("已补记 {today} 的外部签到") })
}

/// 旅行猫在官方客户端被派出去时补一条观察记录。
///
/// 猫是状态机不是签到：派出去 → 在路上 → 到点领。`signed_today` 只回答「今天领过
/// 没有」，猫在路上时它是 false，所以这条永远走不到上面那条补记路径；而以前代码
/// 还把 `mode == "travel"` 整个排除掉（注释写「两步都由驾驶舱管」）——她自己派的那
/// 一趟于是日志里一条都没有（2026-12-14 她问「我今天自己派出去，为什么没记录」）。
///
/// **绝不写 done**：done 一写，`should_run` 的 `!done_today` 就把自动领钉死，
/// 猫到点那 10 分才是真丢。判「今天派过没有」只认服务端 `daily_limit_reached`，
/// 不靠 traveling 猜——昨晚 23 点派、今天凌晨还在路上的那趟不能算成今天派的。
fn observe_travel_depart(it: &Value, st: &mut Value) {
    let store = "workbuddy-travel";
    if it["hidden"] == true || it["all_hidden"] == true || !it["error"].is_null() { return; }
    // 服务端说今天还没派过：这一趟是昨天跨过来的，记了就是把昨天的派出算到今天
    if it["daily_limit_reached"].as_bool() != Some(true) { return; }
    let state = it["travel_state"].as_str().unwrap_or("");
    // idle（且今天派过）= 已经领完在家，没有「派出」这件事可记
    if state != "traveling" && state != "arrived" { return; }
    let today = match it["today"].as_str() {
        Some(t) if !t.is_empty() => t.to_string(),
        _ => return,
    };
    let account = it["account"].as_str().unwrap_or("");
    // 驾驶舱自己派的那次在 checkin_run 里已经落了 settling 记录，log_hit_today 认它；
    // 这里只补「今天一笔都没有」的那种，同一天不会记第二条
    if log_hit_today(st, store, account, &today) { return; }
    let arrive = it["arrive_at"].as_str().unwrap_or("");
    let msg = if state == "arrived" {
        "官方客户端已派出，猫已到达待领取".to_string()
    } else if arrive.is_empty() {
        "官方客户端已派出，猫猫在路上".to_string()
    } else {
        format!("官方客户端已派出，猫猫在路上，约 {arrive} 到")
    };
    // 派出这一步还没到手，金额记在 reward 上（本趟奖励），界面写「本趟 10 积分」
    let unit = item_unit(it, store);
    append_external(st, store, account, &today, &msg, None, it["reward"].as_f64(), &unit);
}

/// 刷新时顺带认领外部签到：状态读出来今天已签、但这天既不是驾驶舱经手的
/// （done / pending / 日志都没有），就把这笔按"官方客户端"补进日志。她在客户端
/// 里自己签的（含 WorkBuddy AI 当天在客户端里聊过）从此也有台账，当天也不会再被自动领
/// 重复处理。旅行猫不走这条（它的「已签到」是「今天领过没有」），另由
/// `observe_travel_depart` 单独补「派出」这一步，且只补日志不写 done。
fn record_external_signins(items: &Value, st: &mut Value) {
    let Some(arr) = items.as_array() else { return };
    let mut seen: Vec<String> = Vec::new();
    for it in arr {
        // 旅行猫是状态机，不按签到那套走：它的 signed_today 说的是「今天领过没有」，
        // 猫派出去了照样是 false，摆在这条下面永远轮不到它
        if it["mode"].as_str() == Some("travel") {
            observe_travel_depart(it, st);
            continue;
        }
        if it["signed_today"].as_bool() != Some(true) { continue; }
        if !it["error"].is_null() { continue; }
        // 隐藏的号不认领外部签到：它今天本来就没打算签，替它记一笔等于凭空多一条"已签"
        if it["hidden"] == true || it["all_hidden"] == true { continue; }
        let today = match it["today"].as_str() {
            Some(t) if !t.is_empty() => t.to_string(),
            _ => continue,
        };
        let store = it["product"].as_str().unwrap_or("").to_string();
        if store.is_empty() { continue; }
        let account = it["ledger_account"].as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| it["account"].as_str())
            .unwrap_or("").to_string();
        let key = if account.is_empty() { store.clone() } else { format!("{store}@{account}") };
        // 产品行与它名下账号行可能报到同一个号：同一天同一账号只记一笔
        if seen.iter().any(|k| k == &key) { continue; }
        seen.push(key.clone());
        if st["done"][&key].as_str() == Some(today.as_str()) { continue; }
        let pend_key = format!("{key}|{today}");
        if st["pending"].get(&key).map(|v| v.is_object()).unwrap_or(false)
            || st["pending"].get(&pend_key).map(|v| v.is_object()).unwrap_or(false) {
            continue;
        }
        if log_hit_today(st, &store, &account, &today) { continue; }
        // 本次获得多少 + 单位：读状态时拿到的日奖励（豆包=额度、其余=积分），
        // 活跃地图这种不发积分的 reward 为空、unit=活跃，界面如实写「打卡型活动」。
        // WorkBuddy AI 的 today_credit 含当天阶梯奖励，优先用它。
        let unit = item_unit(it, &store);
        let credit = if store == "workbuddy-intl" {
            it["today_credit"].as_f64().or_else(|| it["reward"].as_f64())
        } else {
            it["reward"].as_f64()
        };
        append_external(st, &store, &account, &today,
            "官方客户端已签到",
            credit, None, &unit);
        st["done"].as_object_mut().map(|o| { o.insert(key, json!(today)); });
    }
}

// 单卡只展示身份已确认的客户端状态。多卡的产品行仅作标题，避免重复计数。
fn trae_owner<'a>(cards: &'a [Value], uid: &str) -> Option<&'a str> {
    let uid = uid.trim();
    if uid.is_empty() {
        return None;
    }
    let mut matches = cards.iter().filter(|c| c["quota_user_id"].as_str().map(str::trim) == Some(uid));
    let name = matches.next()?["name"].as_str()?;
    (!name.is_empty() && matches.next().is_none()).then_some(name)
}

fn guard_trae_status(row: &mut Value, cards: &[Value]) {
    if row["product"] != "trae-cn" || row["hidden"] == true || row["pending"] == true {
        return;
    }
    let named = row["scope"] == "account";
    if !named && cards.is_empty() {
        return;
    }
    let owner = trae_owner(cards, row["user_id"].as_str().unwrap_or(""));
    if named {
        if row["unreadable"] == true || row["not_logged_in"] == true || !row["error"].is_null() {
            return;
        }
        let name = row["account"].as_str().unwrap_or("");
        if owner != Some(name) {
            *row = account_row_unreadable("traework-cn", "trae-cn", name, "无法核对账号身份");
        }
        return;
    }
    if cards.len() == 1 {
        if let Some(name) = owner {
            row["ledger_account"] = json!(name);
            row["account"] = json!(name);
            return;
        }
    }
    let multi = cards.len() > 1;
    let hidden = row["all_hidden"] == true;
    *row = json!({
        "product":"trae-cn", "app":"traework-cn", "scope":"product", "name":"Trae CN",
        "supported":true, "auto":true, "signed_today":null, "claimable":false,
        "all_hidden":hidden, "unreadable":!multi,
        "note": if multi { "请查看各账号的签到状态" } else { "无法核对当前账号，请在 Trae 日常窗口确认登录后刷新" }
    });
    if !multi {
        row["ledger_account"] = cards[0]["name"].clone();
    }
}

fn guard_trae_rows(rows: &mut [Value]) {
    if rows.iter().any(|r| r["product"] == "trae-cn") {
        let cards = crate::registry::load_instances("traework-cn");
        for row in rows {
            guard_trae_status(row, &cards);
        }
    }
}

/// 产品级结果 → 产品行 + 它的账号行。产品行标 `scope: "product"`，账号行标 `scope: "account"`，
/// 界面据此决定画不画那条缩进子行。
fn expand_accounts(items: Value) -> Value {
    let arr = match items.as_array() {
        Some(a) => a.clone(),
        None => return items,
    };
    let mut out: Vec<Value> = Vec::new();
    for it in arr {
        let store = it["product"].as_str().unwrap_or("").to_string();
        let mut prod = it.clone();
        if per_account(&store) {
            if let Some(app_id) = crate::local_quota::app_for_store(&store) {
                if let Some(card) = crate::authpack::card_for_login(app_id,
                    it["account"].as_str().unwrap_or(""),
                    it["user_id"].as_str().unwrap_or("")) {
                    prod["ledger_account"] = json!(card);
                }
            }
        }
        if let Some(o) = prod.as_object_mut() {
            o.insert("scope".into(), json!("product"));
            // 界面要 app id 才能拉起客户端（store 名跟 app id 不是一回事）
            if let Some(app_id) = crate::local_quota::app_for_store(&store) {
                o.insert("app".into(), json!(app_id));
            }
        }
        // 名下账号卡全被隐藏了：这一行也就没有可签的号了（它签的正是"本机现在登着的那个号"，
        // 而那也是被隐藏的其中一个）。标记出来，界面上把它按灰色画、自动签到跳过它。
        let kids: Vec<Value> = if store.is_empty() {
            Vec::new()
        } else {
            crate::local_quota::app_for_store(&store)
                .map(|app_id| account_items(app_id, &store))
                .unwrap_or_default()
        };
        if all_accounts_hidden(&kids) {
            prod["all_hidden"] = json!(true);
        }
        out.push(prod);
        out.extend(kids);
    }
    guard_trae_rows(&mut out);
    json!(out)
}

/// 这一组账号行是不是"全都被隐藏了"。没有账号行不算——那家只有产品级一行。
/// `shared` 那几行（整机一份登录态的产品，如 Trae CN / MiniMax）不参与判定：它们本来
/// 就只是"切到该号"的入口，藏不藏都不影响产品级的领取。
fn all_accounts_hidden(rows: &[Value]) -> bool {
    let own: Vec<&Value> = rows.iter().filter(|r| r["shared"].as_bool() != Some(true)).collect();
    !own.is_empty() && own.iter().all(|r| r["hidden"].as_bool() == Some(true))
}

/// agenthub 那句"没找到登录态 <长路径>"算不算"没登录"。
/// 各家原话不一样（没找到…登录态/登录令牌/登录档案/登录凭据/登录数据、没在这台机器登录过），
/// 但都落在"这台机器还没登过"这一件事上——它不是故障，是缺一步登录。
fn is_missing_login(e: &str) -> bool {
    if e.contains("没找到") && e.contains("登录") {
        return true;
    }
    e.contains("还没在这台机器登录过")
        || e.contains("没在这台机器登录过")
        || e.contains("从没登录过")
        || e.contains("还没登录")
}

/// 把"没找到登录态 <路径>"改写成「未登录」，而不是一行红字。
/// 她 2026-11-12：账号都还没登进去，签到页却横着一条红字带绝对路径——那是"缺一步登录"，
/// 不是出错。改完：状态列写「今天还没登录」、动作给「登录并领取」，原始路径收进问号里。
fn soften_missing_login(items: &mut Value) {
    if let Some(arr) = items.as_array_mut() {
        for it in arr.iter_mut() {
            soften_item(it);
        }
    }
}

/// 单条的那一份（refresh_one / 单行重查也走同一条判断）
fn soften_item(it: &mut Value) {
    let raw = it["error"].as_str().unwrap_or("").to_string();
    if !is_missing_login(&raw) {
        return;
    }
    if let Some(o) = it.as_object_mut() {
        o.remove("error");
        o.insert("need_login".into(), json!(true));
        // 跟 need_login 分开记：need_login 也用在"今天还没在客户端用过"，
        // 这一条才是"这台机器上压根没登过"——状态列直接写「未登录」
        o.insert("not_logged_in".into(), json!(true));
        o.insert("signed_today".into(), Value::Null);
        o.insert("claimable".into(), json!(false));
        o.insert("note".into(), json!(format!(
            "这台机器上还没有这个号的登录态。登进去之后就能查状态、领今天这份。\n（它找的是：{raw}）"
        )));
    }
}

/// 点「刷新状态」的那一下：**立刻回快照，后台去问各家**。
///
/// 以前这里是同步跑完一整轮（`refresh()` 直接返回）。本机实测一轮 4~51 秒——
/// 51 秒那种是被 TLS 握手停等拖的（每次网络调用先白等 15 秒才降级），而这一整轮
/// 期间 service_action 全程持有全局 CMD_LOCK：她点完「刷新状态」再去点换号/读额度，
/// 那些动作全在这把锁后面排队，于是出现"10 分钟前的操作现在才反应过来"
/// （2026-11-05 她报的）。真正要等结果的只有按钮那一句提示，而结果本来就有
/// 4 秒一轮的 state 带回来。同一时间只放一轮：BUSY 挡住重复点。
pub fn refresh_async() -> Value {
    spawn_refresh(true);
    let mut out = snapshot();
    if let Some(o) = out.as_object_mut() {
        o.insert("refreshing".into(), json!(true));
    }
    out
}

/// 后台刷一次；同一时间只放行一个。`force`＝用户手点的（不看小浣熊的 6 小时间隔）。
fn spawn_refresh(force: bool) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let _ = if force { refresh_force() } else { refresh() };
        BUSY.store(false, Ordering::SeqCst);
    });
}

/// 界面进来时**立刻**给一份（缓存，或上次落盘的那份），过期就叫后台去刷——
/// 绝不在这儿等六家接口。以前这里是同步 refresh()：进一次页面要等十几秒到一分钟，
/// 整页只剩一句"正在问各家今天的状态…"，而列表本身根本不需要等（2026-10-15 她指出来的）。
pub fn view() -> Value {
    let mut out = snapshot();
    if stale() {
        spawn_refresh(false);
        if let Some(o) = out.as_object_mut() {
            o.insert("refreshing".into(), json!(true));
        }
    }
    out
}

/// 一次都没查到过时的占位行：把产品名先摆出来，状态列由界面写"查询中"。
fn catalog_items() -> Vec<Value> {
    catalog_items_for(&store_visible)
}

fn catalog_items_for(visible: &dyn Fn(&str) -> bool) -> Vec<Value> {
    CATALOG
        .iter()
        .filter(|(p, _)| visible(p))
        .map(|(p, n)| {
            json!({
                "product": p, "name": n, "pending": true, "supported": true,
                "scope": "product",
                // 占位行也要带 app id：这一行的「登录并领取」全靠它拉客户端
                "app": crate::local_quota::app_for_store(p).unwrap_or(p),
                "auto": false, "activity_on": true, "signed_today": false, "claimable": false,
            })
        })
        .collect()
}

/// 签到页只摆本机真的装了、或名下已经有账号卡的产品。
/// WorkBuddy 的活跃地图/旅行猫不是独立安装，跟着 workbuddy 走。
pub(crate) fn store_visible(store: &str) -> bool {
    let app_id = match store {
        "workbuddy-activity" | "workbuddy-travel" => "workbuddy",
        _ => match crate::local_quota::app_for_store(store) {
            Some(id) => id,
            None => return false,
        },
    };
    crate::registry::app_def(app_id)
        .map(|a| crate::registry::worth_showing(&a))
        .unwrap_or(false)
}

/// 产品行按可见性过滤；账号行跟着它的 parent 走。
/// 中转站行（`relay:` 前缀）一律放行：它们不是「本机装没装某个客户端」，
/// 而是用户在套餐台账里登记过的站，可见性由台账自己决定。
pub(crate) fn filter_items(items: Vec<Value>, visible: &dyn Fn(&str) -> bool) -> Vec<Value> {
    items
        .into_iter()
        .filter(|it| {
            let store = it["product"].as_str().unwrap_or("");
            if relay_plan_id(store).is_some() {
                return true;
            }
            if visible(store) {
                return true;
            }
            let parent = it["parent"].as_str().unwrap_or("");
            !parent.is_empty() && visible(parent)
        })
        .collect()
}

/// 中转站签到行的 store 前缀。约定：`relay:<plan_id>`。
///
/// 为什么用前缀而不是往 CATALOG 里塞：CATALOG 是「本机装了哪个客户端」的静态表，
/// 中转站是用户随时增删台账记录，两者生命周期不同。用前缀既能让签到页把两族行
/// 摆在一起，又能让 claim / done 记账认出「这一行不是 agenthub 的 store」。
pub const RELAY_PREFIX: &str = "relay:";

pub fn relay_store(plan_id: &str) -> String {
    format!("{RELAY_PREFIX}{plan_id}")
}

fn relay_plan_id(store: &str) -> Option<&str> {
    store.strip_prefix(RELAY_PREFIX).filter(|s| !s.is_empty())
}

/// 用台账里**上一次成功读到**的签到状态拼一份 `st`，给实时请求失败时兜底。
///
/// 数据来源是 `fetch_relay` 每次成功都会写的 `source.checkin_*` 四个字段
/// （`checkin_signed_today` / `checkin_times` / `checkin_awarded` / `checkin_note`）。
/// 关键规矩：**只有当那份状态是「今天」的才敢用**——
/// `checkin_signed_today=true` 是"某个时刻读到过今天已签"，隔天再拿它当真
/// 就会把昨天签过的当成今天签过，于是当天不再重试。所以：
///   - `last_ok` 必须是今天（同一个自然日），否则整条不兜；
///   - `checkin_signed_today` 必须是布尔（null = 上次也没读到，不能当 false）；
///   - 拿不准就返回 None，让调用方如实报「读不到」，绝不猜。
///
/// `done_today` 是 checkin.json 的 `done` 账里记的「这家今天领过了」。
/// 它比 `last_ok` 更可靠：**领到的那一刻就写了**，不依赖后续有没有成功刷新。
/// 实测 2026-12-20 星驰：`done` 里明确记着今天，而 `last_ok` 被清零 bug 抹成 0
/// ——只认 last_ok 就会白白丢掉一个已知事实。
///
/// 返回的 st 带 `stale: true`，界面据此标一句"这是上次读到的"。
fn relay_status_from_ledger(plan: &Value, today: &str, done_today: bool) -> Option<Value> {
    let src = &plan["source"];
    let last_ok = src["last_ok"].as_f64().unwrap_or(0.0);
    // last_ok 是 unix 秒，换算成本地自然日跟 today 比
    let seen_day = chrono::DateTime::from_timestamp(last_ok as i64, 0)
        .map(|t| t.with_timezone(&chrono::Local).date_naive().to_string())
        .unwrap_or_default();
    let read_today = last_ok > 0.0 && seen_day == today;
    // `checkin_signed_today` 是 null 表示"上次也没读到"，不能拿 null 当 false
    let signed_field = &src["checkin_signed_today"];
    let signed = signed_field.as_bool()?;
    // ⚠ **跨天的旧状态一律不兜底，不管它是 true 还是 false。**
    //
    // 我第一版只挡了 `signed && 跨天`，漏了 `!signed && 跨天` —— 那是更危险的一边：
    // 昨天读到"今天还没签"，今天拿它当真，界面就说"今天还没签"，
    // 自动领取会去 POST 一次（多半白跑），而用户看到的是过期结论。
    // 签到状态是**按天**的，跨了自然日就没有任何可沿用的部分，必须重读。
    //
    // 唯一例外：`done` 账说今天领过 → 这是**今天**发生的事实，可以据此兜底
    // （signed 用 true 覆盖，不信台账里可能已经过期的那个值）。
    let signed = if done_today {
        true
    } else {
        if !read_today {
            return None;
        }
        signed
    };
    let unit = plan["unit"].as_str().filter(|s| !s.is_empty()).unwrap_or("usd");
    // 上次读到的是「站方暂停签到（enabled=false）」→ 兜底时照旧说暂停。
    // 原来这里硬写 true，OmniAi 暂停后一旦退回旧值，界面又只剩「今天还没签」，
    // 按钮还会变回可点（2026-12-24）。
    let enabled = src["checkin_enabled"].as_bool().unwrap_or(true);
    Some(json!({
        "ok": true,
        "stale": true,
        "signed_today": signed,
        "enabled": enabled,
        // 旧的 claimable 不敢沿用：今天能不能领要由**当下**的服务端说了算，
        // 拿昨天的 true 去点领取只会白跑一趟。保守给 false。
        "claimable": false,
        "streak": src["checkin_times"].clone(),
        "total": src["checkin_awarded"].clone(),
        "amount": src["checkin_awarded"].clone(),
        "unit": unit,
        "note": src["checkin_note"].as_str().unwrap_or(""),
        "framework": src["framework"].as_str().unwrap_or(""),
    }))
}

/// 把中转站套餐合成为签到页的行。
///
/// 与厂商客户端的行**同表不同源**：那几家的报文在 agenthub，这里直接问站点。
/// 字段口径刻意保持一致（product/name/signed_today/claimable/auto/...），
/// 界面才不用为两族行写两套渲染。
///
/// 失败不伪造：读不到就 `error` 原样带上，**不写 signed_today**——
/// 写 false 会让它在自动领取那一轮被当成「今天还没签」而误发一次写请求。
fn relay_rows(state: &Value, cfg_auto: &Value) -> Vec<Value> {
    use chrono::Timelike;
    let plans = crate::plans::relay_plans();
    if plans.is_empty() {
        return Vec::new();
    }
    let today = chrono::Local::now().date_naive().to_string();
    let clock = chrono::Local::now();
    let mut rows = Vec::new();
    for p in plans {
        let id = p["id"].as_str().unwrap_or("");
        let store = relay_store(id);
        let mut st = crate::plans::relay_status(&p);
        // 套餐台账里记的「上一次读到」用来在站点暂时连不上时说明情况
        let last_error = p["source"]["last_error"].as_str().unwrap_or("");
        // `done` 账里记的「这家今天领过了」——比 last_ok 更可靠（领到那一刻就写）
        let done_today = state["done"][&store].as_str() == Some(today.as_str());
        // ⚠ **实时读不到时，退回台账里上一次读到的值**（2026-12-20 老师：
        //   「每日签到这读不到」——星驰那行写着红字「读不到 / 连不上 …/api/v1/user/checkin」，
        //   而卡片上明明显示着 6,534.03 usd）。
        //
        // 原来这里只有一条路：`relay_status` 发一次实时请求，失败就直接 `st.ok=false`
        // → 这一行整片红。但同一份套餐的 `source.checkin_*` 里存着**上次成功读到**的
        // 签到状态（fetch_relay 每次成功都会写），台账里还有余额。一次网络抖动
        // 不该把已知的事实抹成「读不到」——那既不准确，也让人以为要去重登。
        //
        // 口径：实时优先；实时失败但台账里有上次的成功值 → 用旧值 + 标明"这是上次的"。
        // 只有**从来没读到过**（台账里也没有）才如实报读不到。
        if st["ok"] != true {
            if let Some(prev) = relay_status_from_ledger(&p, &today, done_today) {
                st = prev;
            }
        }
        let hidden = crate::checkin::account_hidden(state, &store, "");
        let mut row = json!({
            "product": store,
            "name": p["product"].as_str().unwrap_or("中转站"),
            "scope": "product",
            "kind": "relay",
            "app": "",
            // ⚠ **`auto` 必须是 true**（2026-12-15 老师指出自动领那列全是「不可」）。
            //
            // 原来这里是 `cfg_auto[&store].as_bool().unwrap_or(false)` —— 中转站从没写进
            // 自动领取配置里，于是**永远是 false**；而前端只认 `it.auto === true`
            // 才画复选框，false 就画成「不可」，tooltip 还写着
            // 「这家没有独立状态接口，或领取要过验证码」——对中转站**完全不适用**：
            // 它们有接口、不用验证码、程序本来就能领。
            //
            // 这里的 true 表示「这一行**允许**交给程序自动跑」；**开不开**由界面上
            // 那个勾决定（存在 `state.auto[store]` 里），别把两者混成一个字段。
            "auto": true,
            "auto_on": cfg_auto[&store].as_bool().unwrap_or(false),
            "activity_on": true,
            "signed_today": false,
            "claimable": false,
            "account": p["account"].as_str().unwrap_or(""),
            "today": today,
            "hour": clock.hour(),
            "minute": clock.minute(),
            "unit": st["unit"].as_str().unwrap_or("usd"),
            "base": p["source"]["url"].as_str().unwrap_or(""),
            "framework": p["source"]["framework"].as_str().unwrap_or(""),
            "note": p["note"].as_str().unwrap_or(""),
        });
        if hidden {
            row["hidden"] = json!(true);
            row["note"] = json!(HIDDEN_NOTE);
        }
        if st["ok"] == true {
            let signed = st["signed_today"].as_bool().unwrap_or(false) || done_today;
            let enabled = st["enabled"].as_bool().unwrap_or(true);
            // 站方暂停签到（OmniAi 2026-12-24：enabled=false、页面写「签到暂时关闭」）。
            // 它和「没开签到 / 今天没得领」都不是一回事：状态说暂停，按钮禁用并照实说。
            let paused = !enabled;
            row["signed_today"] = json!(signed);
            // 用状态接口算好的 claimable：claim-page 还带 available>=0.01 的下限，
            // 自己用 !signed && enabled 重算会把「余额已满不可领」误判成可领。
            row["claimable"] = json!(st["claimable"].as_bool().unwrap_or(!signed && enabled));
            row["activity_on"] = json!(enabled);
            row["amount"] = st["amount"].clone();
            row["streak"] = st["streak"].clone();
            row["total"] = st["total"].clone();
            // 补满式签到的额度构成整份带出去（别的框架是 null，界面不画）。
            row["topup"] = st["topup"].clone();
            // ⚠ **只有补满式（topup 非 null）才是「补满到目标额」**（2026-12-16 老师指出）。
            //
            // 上一版把这几个词**无条件**设给了所有中转站，于是 OmniAi / 星驰 / AI福利站
            // 这三家**固定发放**的站也被标成「补满到目标额」——它们根本没有"目标额"这回事。
            // 词要跟着 `topup` 走：不是补满式就别写这几个词，让前端退回默认的「今天可领」。
            let is_topup = st["topup"].is_object();
            // 「余额已满」和「今天已领」是两回事，界面上要分开说：
            //   已领 → 今天这份到手了；
            //   已满 → 今天没领，但也没得领（要用掉一些才能再领）。
            let is_full = is_topup && st["topup"]["is_full"].as_bool().unwrap_or(false);
            row["is_full"] = json!(is_full);
            let word_done = if st["amount"].is_number() && st["amount"].as_f64().unwrap_or(0.0) > 0.0 {
                format!("今天已领 +{}", st["amount"])
            } else {
                "今天已签".to_string()
            };
            let mut words = json!({
                "done": word_done,
                "done_act": if st["amount"].is_number() { format!("+{}", st["amount"]) } else { "已领".into() },
            });
            if paused && !signed {
                // 暂停时按钮/状态用语（界面用 words.off 优先于通用的「活动未开」）
                words["off"] = json!("签到暂停");
            }
            if is_topup {
                // 满了就直说满了，别让人去点一个注定失败的按钮
                words["full"] = json!("余额已满");
                words["full_hint"] = json!("今天的每日额度已经补满；用掉一些之后才能再领");
                words["go"] = json!("补满到目标额");
            }
            row["words"] = words;
            if let Some(o) = row.as_object_mut() {
                // 兜底值要标出来：这是上次读到的，不是刚读到的。
                // 不标就等于拿旧数据冒充实时数据，用户点「刷新」却看到一模一样的
                // 数还以为刷新没生效。
                let stale = st["stale"].as_bool().unwrap_or(false);
                o.insert("note".into(), json!(format!(
                    "{} · {}{}",
                    st["framework"].as_str().unwrap_or("中转站"),
                    if signed {
                        "今天已签"
                    } else if paused {
                        "签到暂时关闭"
                    } else if is_full {
                        "余额已满（用掉一些再来领）"
                    } else {
                        "今天还没签"
                    },
                    if stale { "（上次读到的，本次没连上）" } else { "" }
                )));
                if stale {
                    o.insert("stale".into(), json!(true));
                    // 上次连不上的原因也带上，别把问题藏起来
                    if !last_error.is_empty() {
                        o.insert("stale_reason".into(), json!(last_error));
                    }
                }
            }
        } else {
            row["error"] = st["error"].clone();
            row["claimable"] = json!(false);
            // ⚠ 401 = 访问令牌过期了，得让用户知道「要重新登录」这个动作，
            // 而不是只甩一句服务端的英文原文（openminds 原文是 `Token has expired`，
            // 用户看不懂，也不知道该点什么）。
            if st["need_login"].as_bool() == Some(true) {
                row["error"] = json!(format!(
                    "登录态已过期，请重新登录一次（{}）",
                    st["error"].as_str().unwrap_or("令牌失效")
                ));
            }
            if !last_error.is_empty() {
                row["note"] = json!(format!("上次同步失败：{last_error}"));
            }
        }
        rows.push(row);
    }
    rows
}

/// 中转站的「今天签过没有」要落进同一份 done 账：自动签到、暂停重试都读它。
fn relay_claim(store: &str) -> Value {
    let Some(id) = relay_plan_id(store) else {
        return json!({ "ok": false, "result": { "error": "不是中转站行" } });
    };
    let Some(plan) = crate::plans::get(id) else {
        return json!({ "ok": false, "result": { "error": "台账里已经没这份中转站套餐了" } });
    };
    crate::plans::relay_claim(&plan)
}

/// 这个 store 能不能按账号各查一次（登录包登记 + agenthub 认得出这个入口）
pub fn per_account(store: &str) -> bool {
    PER_ACCOUNT.contains(&store)
        && crate::local_quota::app_for_store(store)
            .map(crate::registry::per_account_login)
            .unwrap_or(false)
}

/// 把某个账号自己的登录态铺成临时档案目录，然后让 agenthub 只拿它去查/领。
/// 返回铺好的临时目录；调用方用完必须 drop_profile。
fn stage(app_id: &str, store: &str, name: &str) -> Result<std::path::PathBuf, String> {
    if store == "trae-cn" {
        let cards = crate::registry::load_instances("traework-cn");
        let saved = crate::authpack::stored(app_id, name).unwrap_or(Value::Null);
        if app_id != "traework-cn" || trae_owner(&cards, saved["user_id"].as_str().unwrap_or("")) != Some(name) {
            return Err("无法核对这张卡的账号身份，请在 Trae 客户端确认登录".into());
        }
    }
    let dir = crate::authpack::materialize(app_id, name)?;
    // WorkBuddy 系的登录态不在档案目录里（写死在 %LOCALAPPDATA%\CodeBuddyExtension\…），
    // 所以铺出来的是"一个文件"，得用 --auth-file 指过去；Qoder 系铺的是整个档案目录，
    // 走 --profile（那边要读 Local State 拿主密钥才解得开 auth.v1.dat）。
    Ok(dir)
}

/// 这个账号的登录包铺出来后，该用哪个命令行参数交给 agenthub
fn stage_arg(app_id: &str, store: &str, dir: &std::path::Path) -> (String, String) {
    if store.starts_with("workbuddy") {
        let leaf = crate::registry::auth_pack_files(app_id)
            .first()
            .and_then(|f| f.rsplit(['/', '\\']).next())
            .unwrap_or("auth.info");
        (
            "--auth-file".into(),
            dir.join(leaf).to_string_lossy().into_owned(),
        )
    } else {
        ("--profile".into(), dir.to_string_lossy().into_owned())
    }
}

/// 一个产品名下的账号行。**通用**：只要这个产品在驾驶舱里有 ≥2 张账号卡就展开，
/// 跟"读不读得到它自己的登录态"无关——
///   · 读得到（登录态按账号各存一份，见 PER_ACCOUNT）：这一行就是那个号自己的签到状态；
///   · 读不到（整机一份登录态，如 Trae CN / MiniMax / AStudio）：这一行只摆账号名，
///     标 `shared`，动作给「切到该号」——仍然是"通用管理"，只是不假装读到了数。
///
/// 她 2026-10-17 原话："这个下拉菜单不是只有 QoderCN 需要，如果有其他 Agent 有了其他账号
/// 也是需要的，我要的是通用管理。" 所以展开的判据从"这家能不能按账号读"改成"这家有没有多账号"。
///
/// 读得到的那几行，每个号各起一次 agenthub（一次 python 启动两三秒），所以只在后台刷新里跑。
/// 按账号查失败时摆的那一行。查询失败不许让整行消失——
/// 她看到的是"二号不见了"，真相只是这一次没读到（2026-10-20 agenthub 少参数时踩过）。
fn account_row_unreadable(app_id: &str, store: &str, name: &str, why: &str) -> Value {
    json!({
        "scope": "account", "account": name, "name": name,
        "product": store, "parent": store, "app": app_id,
        "pending": false, "unreadable": true,
        "supported": true, "auto": false, "activity_on": true,
        "signed_today": Value::Null, "claimable": false,
        "note": format!(
            "这个号自己的状态这次没读到：{why}。点这一行最右边的 ↻ 重试；一直失败就先去客户端登它一次"
        ),
    })
}

pub fn account_items(app_id: &str, store: &str) -> Vec<Value> {
    // 「隐藏」只认签到这一份清单（她 2026-12-01：三处隐藏隔离开）。以前这里读账号卡记录的
    // `hidden`，结果在签到页藏一个号会顺手把账号库页的卡片也藏掉——她还要用那个实例。
    let st = load_state();
    let insts = crate::registry::load_instances(app_id);
    // 每张卡带一个「隐藏」标记：隐藏的号这次不查（一次 agenthub 启动两三秒），
    // 但仍然摆一行出来——界面上它默认淡出，点「显示已隐藏」就能看见并恢复。
    let cards: Vec<(String, bool)> = insts
        .iter()
        .filter_map(|m| {
            let n = m["name"].as_str()?.to_string();
            if n.is_empty() {
                return None;
            }
            let hid = account_hidden(&st, store, &n);
            Some((n, hid))
        })
        .collect();
    // 一个号的产品通常不展开：产品级那一行就是它，再挂一条同名子行只是重复。
    // 但唯一的号被隐藏时要摆出那条隐藏行——否则产品行没有"名下账号已隐藏"的依据，
    // 整机一份登录态的产品（Trae CN / MiniMax…）单卡藏了也照样自动领。
    if cards.len() < 2 && !cards.first().is_some_and(|(_, hidden)| *hidden) {
        return Vec::new();
    }
    let readable = per_account(store);
    let mut out = Vec::new();
    for (name, hidden) in cards {
        if hidden {
            out.push(json!({
                "scope": "account", "account": name, "name": name,
                "product": store, "parent": store, "app": app_id,
                "hidden": true, "pending": false,
                "supported": true, "auto": false, "activity_on": true,
                "signed_today": Value::Null, "claimable": false,
                "note": HIDDEN_NOTE,
            }));
            continue;
        }
        // 读不到独立登录态 / 这个号还没存过登录包：摆一行占位，不再逐个起 agenthub。
        // Trae CN 已按卡收登录态（readable=true）：没存过的号说"去登一次"，
        // 不再标"共用登录态/切到该号"——那套话术只属于整机一份登录态的产品。
        if !readable || crate::authpack::stored(app_id, &name).is_none() {
            out.push(json!({
                "scope": "account", "account": name, "name": name,
                "product": store, "parent": store, "app": app_id,
                "shared": !readable, "pending": false,
                "supported": true, "auto": false, "activity_on": true,
                "signed_today": Value::Null, "claimable": false,
                "not_logged_in": readable,
                "note": if readable {
                    "这个号还没存过登录态：在客户端（或它的独立窗口）里登它一次，之后就能按账号查/领"
                } else {
                    "这个产品的登录态是整机一份，换号会覆盖前一个；签到状态要在切到该号之后才读得到"
                },
            }));
            continue;
        }
        let dir = match stage(app_id, store, &name) {
            Ok(d) => d,
            Err(e) => {
                out.push(account_row_unreadable(app_id, store, &name, &e));
                continue;
            }
        };
        let (flag, val) = stage_arg(app_id, store, &dir);
        let r = run(&[store, flag.as_str(), val.as_str()]);
        crate::authpack::drop_profile(&dir);
        let item = match r {
            Ok(v) => v.as_array().and_then(|a| a.first().cloned()),
            Err(e) => {
                out.push(account_row_unreadable(app_id, store, &name, &e));
                continue;
            }
        };
        let mut it = match item {
            Some(i) => i,
            None => {
                out.push(account_row_unreadable(
                    app_id, store, &name, "agenthub 没返回这个号的结果",
                ));
                continue;
            }
        };
        if let Some(o) = it.as_object_mut() {
            o.insert("scope".into(), json!("account"));
            o.insert("account".into(), json!(name));
            o.insert("product".into(), json!(store));
            // 账号行的标题就是账号名（agenthub 报的 name 是产品名，那一层已经由父行说过了）
            o.insert("name".into(), json!(name));
            o.insert("parent".into(), json!(store));
            // 界面要 app id 才能拉起客户端：store 名跟 app id 不是一回事（Trae 两边叫 trae-cn / traework-cn）
            o.insert("app".into(), json!(app_id));
        }
        out.push(it);
    }
    out
}

/// 签到隐藏的账号清单（她 2026-12-01：「实例卡片的隐藏、临期提醒的隐藏和签到的隐藏是隔离开的」）。
/// **只**决定签到页那几行画不画、查不查、签不签；与账号卡隐藏（registry 实例记录的 `hidden`）、
/// 临期提醒隐藏（浏览器 localStorage）互不相干。存 `store\x1fname`，分隔符跟台账一致用 \x1f。
fn hidden_key(store: &str, name: &str) -> String { format!("{store}\x1f{name}") }

fn list_of(st: &Value, field: &str) -> Vec<String> {
    st[field].as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

fn hidden_list(st: &Value) -> Vec<String> { list_of(st, "hidden_accounts") }

/// 账号卡隐藏（总开关）联动写的那一份，与用户在签到页自己藏的 hidden_accounts 分开存。
/// 恢复卡时只动这一份，不会把用户独立的签到隐藏选择一起清掉。
fn card_hidden_list(st: &Value) -> Vec<String> { list_of(st, "hidden_by_card") }

fn account_hidden(st: &Value, store: &str, name: &str) -> bool {
    let key = hidden_key(store, name);
    hidden_list(st).iter().any(|k| k == &key) || card_hidden_list(st).iter().any(|k| k == &key)
}

fn set_key_in(st: &mut Value, field: &str, store: &str, name: &str, hide: bool) -> bool {
    let key = hidden_key(store, name);
    let mut list = list_of(st, field);
    let has = list.iter().any(|k| k == &key);
    if hide == has {
        return false;
    }
    if hide {
        list.push(key);
    } else {
        list.retain(|k| k != &key);
    }
    st[field] = json!(list);
    true
}

/// 往签到独立清单里加/删一条，返回有没有变化（没变化就不用回写）。
fn set_hidden_key(st: &mut Value, store: &str, name: &str, hide: bool) -> bool {
    set_key_in(st, "hidden_accounts", store, name, hide)
}

fn set_card_hidden_key(st: &mut Value, store: &str, name: &str, hide: bool) -> bool {
    set_key_in(st, "hidden_by_card", store, name, hide)
}

/// 把「隐藏」标记写到 items 里属于某个账号的那一行上（缓存与落盘快照共用）。
/// 隐藏时顺手把这一行的状态清成"没查到"：留着旧的「今天可领」会让一键领取/合计把它们算进去。
/// 返回有没有找到这一行——找不到说明缓存里本来就没展开它。
fn mark_hidden(items: &mut Value, store: &str, name: &str, hide: bool) -> bool {
    let arr = match items.as_array_mut() {
        Some(a) => a,
        None => return false,
    };
    // 单账号通常只有产品行。已识别登录身份时补上隐藏的子行，让缓存立即反映总开关。
    if hide && !arr.iter().any(|row| row["scope"] == "account" && row["product"] == store) {
        if let Some(prod) = arr.iter().find(|row| row["product"] == store &&
            row["ledger_account"].as_str() == Some(name)) {
            arr.push(json!({"scope":"account","app":prod["app"],"product":store,"parent":store,
                "account":name,"name":name,"supported":true,"auto":false,"activity_on":true}));
        }
    }
    let mut found = false;
    for it in arr.iter_mut() {
        if it["scope"].as_str() != Some("account")
            || it["product"].as_str() != Some(store)
            || it["account"].as_str() != Some(name)
        {
            continue;
        }
        found = true;
        if let Some(o) = it.as_object_mut() {
            if hide {
                o.insert("hidden".into(), json!(true));
                // 藏起来的行不再当"切号入口"看：摘掉 shared，全隐藏判定才把它算进去，
                // 与 account_items 重建出来的隐藏行（本来就不带 shared）保持一致。
                o.remove("shared");
                o.insert("pending".into(), json!(false));
                o.insert("signed_today".into(), Value::Null);
                o.insert("claimable".into(), json!(false));
                o.insert("note".into(), json!(HIDDEN_NOTE));
            } else {
                o.remove("hidden");
                // 恢复后状态要重新问一次，先写"查询中"而不是沿用隐藏前的旧数
                o.insert("pending".into(), json!(true));
                o.insert("note".into(), json!(RESTORE_NOTE));
            }
        }
    }
    found
}

/// 名下账号卡全被隐藏时给产品行补 `all_hidden`，有可见账号行时把它摘掉。
/// 界面按它决定这一行还画不画"1/2 已签"，自动签到按它决定跳不跳。
fn sync_all_hidden(items: &mut Value) {
    let arr = match items.as_array_mut() {
        Some(a) => a,
        None => return,
    };
    // (产品, 它的账号行是否全隐藏)。先算完再改，避免一边遍历一边借可变引用
    let mut verdict: Vec<(String, bool)> = Vec::new();
    let stores: Vec<String> = arr
        .iter()
        .filter(|it| it["scope"].as_str() != Some("account"))
        .filter_map(|it| it["product"].as_str().map(String::from))
        .collect();
    for s in stores {
        let rows: Vec<&Value> = arr
            .iter()
            .filter(|it| it["scope"].as_str() == Some("account") && it["product"].as_str() == Some(s.as_str()))
            .collect();
        // 只按"自己有登录态的账号行"判（shared 那几行只是切号入口，不参与）
        let own: Vec<&&Value> = rows.iter().filter(|r| r["shared"].as_bool() != Some(true)).collect();
        let all_hidden = !own.is_empty()
            && own.iter().all(|r| r["hidden"].as_bool() == Some(true));
        verdict.push((s, all_hidden));
    }
    for it in arr.iter_mut() {
        if it["scope"].as_str() == Some("account") {
            continue;
        }
        let store = it["product"].as_str().unwrap_or("").to_string();
        let hidden = verdict
            .iter()
            .find(|(s, _)| *s == store)
            .map(|(_, h)| *h)
            .unwrap_or(false);
        if let Some(o) = it.as_object_mut() {
            if hidden {
                o.insert("all_hidden".into(), json!(true));
            } else {
                o.remove("all_hidden");
            }
        }
    }
}

/// 按落盘的两份隐藏清单把 items 上的标记补齐：清单里有的补隐藏，清单里没有却还挂着隐藏的摘掉。
/// 只在刷新取锁后调，保证与刚读到的 state 一致。
fn reconcile_hidden_marks(items: &mut Value, st: &Value) {
    let mut keys: Vec<(String, String)> = Vec::new();
    for field in ["hidden_accounts", "hidden_by_card"] {
        for k in list_of(st, field) {
            if let Some((s, n)) = k.split_once('\x1f') {
                let pair = (s.to_string(), n.to_string());
                if !keys.contains(&pair) {
                    keys.push(pair);
                }
            }
        }
    }
    for (s, n) in &keys {
        mark_hidden(items, s, n, true);
    }
    let stale: Vec<(String, String)> = items
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter(|it| it["scope"].as_str() == Some("account") && it["hidden"].as_bool() == Some(true))
                .filter_map(|it| {
                    let s = it["product"].as_str()?.to_string();
                    let n = it["account"].as_str()?.to_string();
                    if keys.iter().any(|(a, b)| *a == s && *b == n) { None } else { Some((s, n)) }
                })
                .collect()
        })
        .unwrap_or_default();
    for (s, n) in &stale {
        mark_hidden(items, s, n, false);
    }
    sync_all_hidden(items);
}

/// 改名时把两份隐藏清单里的旧键换成新键，否则隐藏号改名后签到行"复活"、
/// 新建的同名号又会被旧键静默隐藏。
fn rename_hidden_keys(st: &mut Value, store: &str, from: &str, to: &str) {
    let old = hidden_key(store, from);
    let new = hidden_key(store, to);
    for field in ["hidden_accounts", "hidden_by_card"] {
        let mut list = list_of(st, field);
        let mut changed = false;
        for k in list.iter_mut() {
            if *k == old {
                *k = new.clone();
                changed = true;
            }
        }
        if changed {
            st[field] = json!(list);
        }
    }
}

/// 启动时一次性对账：把 registry 里 hidden 的实例补进 hidden_by_card，
/// 并把 v3 早期误写进 hidden_accounts 的卡隐藏键挪过来（只挪卡确实隐藏的那些）。
/// 没有这一步，旧数据会留下"卡藏了、签到行却可见可领"的组合。
pub fn reconcile_card_hidden_once() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _guard = LEDGER_WRITE.lock().unwrap();
        let mut st = load_state();
        let mut changed = false;
        for (app_id, store) in crate::local_quota::LOCAL_STORES {
            for m in crate::registry::load_instances(app_id) {
                if m["hidden"].as_bool() != Some(true) {
                    continue;
                }
                let Some(name) = m["name"].as_str() else { continue };
                if set_card_hidden_key(&mut st, store, name, true) {
                    changed = true;
                }
                // 早期卡隐藏把键写进了用户清单：卡确实隐藏着，挪到卡那份，恢复卡时才放得回来
                let key = hidden_key(store, name);
                let mut user = hidden_list(&st);
                if user.iter().any(|k| k == &key) {
                    user.retain(|k| k != &key);
                    st["hidden_accounts"] = json!(user);
                    changed = true;
                }
            }
        }
        if changed {
            save_state(&st);
            *CACHE.lock().unwrap() = None;
            *FALLBACK.lock().unwrap() = None;
        }
    });
}

/// 隐藏 / 恢复一个账号（她 2026-11-12）。**只管签到这一份**：这个号在签到页不再查、不再自动签、
/// 不计入统计，账号行淡出成灰色；账号库页的卡片、临期提醒一概不受影响（她 2026-12-01 要求三处隔离）。
/// 清单落 checkin.json，缓存与落盘快照一起改，界面下一次轮询就是新样子，不必等一轮网络。
pub fn set_account_hidden(app_id: &str, store: &str, name: &str, hide: bool) -> Value {
    if app_id.is_empty() || name.is_empty() || store.is_empty() {
        return json!({ "ok": false, "msg": "没说要隐藏哪个账号" });
    }
    // 这一行是因为账号卡隐藏（总开关）才藏的：恢复它等于恢复卡，签到与临期一起放回。
    // 放在 per_account 检查之前——整机一份登录态的产品也有账号卡，也得能从这里恢复。
    if !hide && crate::registry::find_instance(app_id, name).is_some_and(|m| m["hidden"] == true) {
        return set_card_hidden(app_id, name, false);
    }
    // 整机一份登录态的产品（Trae CN / MiniMax / AStudio…）没有"这个号自己的签到"可言，
    // 藏掉账号行只会把换号入口一起藏了。真要让那家不签，关它的「自动领」就行。
    if !per_account(store) {
        return json!({ "ok": false,
            "msg": "这个产品的登录态是整机一份，藏账号没意义：要停就取消它那一行的「自动领」" });
    }
    sync_checkin_hidden(store, name, hide, false);
    json!({
        "ok": true, "hidden": hide,
        "msg": if hide {
            format!("「{name}」的签到已隐藏：不再查它的状态、不替它自动签到，也不计入统计；账号卡片照旧可用，随时可以恢复")
        } else {
            format!("「{name}」的签到已恢复：下一轮刷新会读回它自己的状态")
        },
    })
}

/// 账号卡页的隐藏 / 恢复（她 2026-12-01）。**账号卡隐藏是总开关**：
/// 「实例卡片隐藏了其他都隐藏」——藏起这张账号卡时，它的签到行与临期提醒也跟着藏；
/// 恢复时一起放回来。反过来不成立：在签到页单独藏一个号、或在临期提醒里藏一笔，
/// 账号库页那张卡照旧摆着（她的原话：「其他的不会影响实例卡片」）。
/// 不限"按账号读"的产品：整机一份登录态的产品（Trae CN / MiniMax…）也有账号卡，也得能藏。
/// 档案目录、登录包、换号记录一概不动，所以随时能原地恢复。
pub fn set_card_hidden(app_id: &str, name: &str, hide: bool) -> Value {
    if app_id.is_empty() || name.is_empty() {
        return json!({ "ok": false, "msg": "没说要隐藏哪个账号" });
    }
    if let Err(e) = crate::registry::set_instance_hidden(app_id, name, hide) {
        return json!({ "ok": false, "msg": e });
    }
    // 联动签到：把同一个号写进/移出「卡隐藏」那份清单（不在签到台账里的产品没有 store，自动跳过）。
    // 只动 hidden_by_card，不碰用户在签到页自己藏的 hidden_accounts——恢复卡不会清掉用户的独立选择。
    // 临期提醒不用额外动作——它前端读的就是账号卡这份 hidden。
    let store = crate::local_quota::store_for(app_id).unwrap_or("");
    sync_checkin_hidden(store, name, hide, true);
    json!({
        "ok": true, "hidden": hide,
        "msg": if hide {
            format!("「{name}」已隐藏：账号库页不再摆这张卡片，它的签到行与临期提醒也一并隐藏；随时可以恢复")
        } else {
            format!("「{name}」已恢复：账号卡、签到行与临期提醒都放回来了")
        },
    })
}

/// 把「隐藏」同步到三处：checkin.json 的清单（刷新后仍然生效）、内存缓存、落盘快照。
/// `by_card`＝这次是账号卡总开关联动（写 hidden_by_card），否则是用户在签到页自己藏（写 hidden_accounts）。
/// store 为空＝这家不在签到台账里，没什么可同步的。
fn sync_checkin_hidden(store: &str, name: &str, hide: bool, by_card: bool) {
    if store.is_empty() {
        return;
    }
    {
        let mut g = CACHE.lock().unwrap();
        if let Some(v) = g.as_mut() {
            // 缓存里没有 items（刚开机还没查过）就等下一轮重查，别在空值上取下标
            if v.get("items").map(|x| x.is_array()).unwrap_or(false)
                && mark_hidden(&mut v["items"], store, name, hide)
            {
                sync_all_hidden(&mut v["items"]);
            }
        }
    }
    {
        let _guard = LEDGER_WRITE.lock().unwrap();
        let mut st = load_state();
        // 清单是"刷新后仍然生效"的那一份：account_items 重建账号行时读它
        if by_card {
            set_card_hidden_key(&mut st, store, name, hide);
        } else {
            set_hidden_key(&mut st, store, name, hide);
        }
        // 落盘快照同样只在真有 items 时才改（首装机器上 last 是空的）
        if st["last"].get("items").map(|x| x.is_array()).unwrap_or(false) {
            let mut last = st["last"].clone();
            if mark_hidden(&mut last["items"], store, name, hide) {
                sync_all_hidden(&mut last["items"]);
                st["last"] = last;
            }
        }
        save_state(&st);
        if let Some(v) = CACHE.lock().unwrap().as_mut() {
            v["state"] = public_state(&st);
            if st["last"]["items"].is_array() { v["items"] = st["last"]["items"].clone(); }
        }
        *FALLBACK.lock().unwrap() = None;
    }
}

/// 只重查一家（或一个账号），把结果并进缓存，**不动其它行**。
/// 她 2026-10-17 要的：只签到了一个的时候自己点一次刷新，不要为了一行去问六家、等半天。
pub fn refresh_one(store: &str, acct: Option<(&str, &str)>) -> Value {
    if store.is_empty() {
        return json!({ "ok": false, "msg": "没说要刷哪一家" });
    }
    // 小浣熊单家刷新也不查：ci_raccoon 要拉全量积分流水，一次请求就会让整 IP 的
    // 流水接口被风控封禁（2026-12-25 实测）。签到行沿用上次结果。
    if store == "raccoon" && RACCOON_CHECKIN_DISABLED {
        return json!({
            "ok": false,
            "msg": "小浣熊的签到查询已停用（流水接口请求一次就会触发厂商风控，已保留上次结果）",
            "keep_old": true
        });
    }
    // ⚠ **中转站行（`relay:` 前缀）不能走 agenthub**（2026-12-15 老师截图）。
    //
    // 原来这里没有任何分流，把 `relay:p-relay-apifuli` 当**厂商 store 名**直接
    // 传给 agenthub → 它不认识 → 回「这家没有签到实现（已知：workbuddy、…）」。
    // 界面上那一行于是短暂变成 `relay:p-relay-apifuli` + 读不到（老师原话
    // 「AI福利站刚才会短暂得变成这样」）。`claim` 那条路早就有分流，这里漏了。
    if let Some(plan_id) = relay_plan_id(store) {
        return refresh_one_relay(plan_id, store);
    }
    let mut extra: Vec<String> = vec![store.to_string()];
    let mut staged: Option<std::path::PathBuf> = None;
    // 账号级要按它自己的登录包读；产品不支持按账号读时忽略 acct（否则会拿别人的号冒充）
    if let Some((app_id, name)) = acct {
        if store == "workbuddy-intl" && account_hidden(&load_state(), store, name) {
            return json!({"ok": false, "msg":"该账号已隐藏"});
        }
        if per_account(store) {
            match stage(app_id, store, name) {
                Ok(d) => {
                    let (f, v) = stage_arg(app_id, store, &d);
                    extra.push(f);
                    extra.push(v);
                    staged = Some(d);
                }
                Err(e) => return json!({ "ok": false, "msg": e }),
            }
        }
    }
    let refs: Vec<&str> = extra.iter().map(|s| s.as_str()).collect();
    let r = run(&refs);
    if let Some(d) = staged {
        crate::authpack::drop_profile(&d);
    }
    let mut item = match r {
        Ok(v) => match v.as_array().and_then(|a| a.first().cloned()) {
            Some(i) => i,
            None => return json!({ "ok": false, "msg": "agenthub 没返回结果" }),
        },
        Err(e) => return json!({ "ok": false, "msg": e }),
    };
    let acct_key = acct.map(|(_, n)| n).unwrap_or("");
    let scope = if acct_key.is_empty() { "product" } else { "account" };
    if let Some(o) = item.as_object_mut() {
        o.insert("scope".into(), json!(scope));
        o.insert("product".into(), json!(store));
        if let Some((app_id, name)) = acct {
            o.insert("account".into(), json!(name));
            o.insert("name".into(), json!(name));
            o.insert("parent".into(), json!(store));
            o.insert("app".into(), json!(app_id));
        }
    }
    if acct.is_none() && per_account(store) {
        if let Some(app_id) = crate::local_quota::app_for_store(store) {
            if let Some(card) = crate::authpack::card_for_login(app_id,
                item["account"].as_str().unwrap_or(""), item["user_id"].as_str().unwrap_or("")) {
                item["ledger_account"] = json!(card);
            }
        }
    }
    guard_trae_rows(std::slice::from_mut(&mut item));
    soften_item(&mut item);
    // Publish row and ledger under the same write lock as full refresh/hide.
    let _guard = LEDGER_WRITE.lock().unwrap();
    let mut state_update = None;
    if store == "workbuddy-intl" {
        let mut st = load_state();
        let owner = item["ledger_account"].as_str().or(item["account"].as_str()).unwrap_or("");
        if account_hidden(&st, store, owner) { return json!({"ok": false, "msg":"该账号已隐藏"}); }
        record_external_signins(&json!([item.clone()]), &mut st);
        if let Some(rows) = st["last"]["items"].as_array_mut() {
            if let Some(row) = rows.iter_mut().find(|x| x["product"] == store && x["scope"] == scope
                && (scope == "product" || x["account"] == acct_key)) { *row = item.clone(); }
        }
        save_state(&st);
        state_update = Some(public_state(&st));
        *FALLBACK.lock().unwrap() = None;
    } else if store == "workbuddy" {
        let mut st = load_state();
        observe_growth_tasks(&mut st, std::slice::from_ref(&item));
        if let Some(rows) = st["last"]["items"].as_array_mut() {
            if let Some(row) = rows.iter_mut().find(|x| x["product"] == store && x["scope"] == scope
                && (scope == "product" || x["account"] == acct_key)) { *row = item.clone(); }
        }
        save_state(&st);
        state_update = Some(public_state(&st));
        *FALLBACK.lock().unwrap() = None;
    }
    // 并进缓存：只换掉同一条，别的行原样留着。**不动 fetched_at**——
    // 那是"整张表最后一次查于"，动它会让别的行看起来也刚查过。
    {
        let mut g = CACHE.lock().unwrap();
        if let Some(v) = g.as_mut() {
            if let Some(state) = state_update { v["state"] = state; }
            if let Some(arr) = v["items"].as_array_mut() {
                let hit = arr.iter().position(|x| {
                    x["product"].as_str() == Some(store)
                        && x["scope"].as_str().unwrap_or("product") == scope
                        && (scope == "product" || x["account"].as_str().unwrap_or("") == acct_key)
                });
                match hit {
                    Some(i) => arr[i] = item.clone(),
                    None => arr.push(item.clone()),
                }
            }
        }
    }
    json!({ "ok": true, "item": item })
}

fn relay_plan_id_checked(store: &str) -> Option<String> {
    relay_plan_id(store).map(str::to_string)
}

/// 中转站领一次：走 plans::relay_claim，然后按和厂商行完全一样的口径记 done + 日志。
/// 两条都要：done 决定自动领取会不会重复发，日志决定用户在面板里看不看得见这一笔。
fn claim_relay_with_source(store: &str, source: &str) -> Value {
    let _claim_guard = CLAIM_WRITE.lock().unwrap();
    let Some(plan_id) = relay_plan_id_checked(store) else {
        return json!({ "ok": false, "result": { "error": "不是中转站行" } });
    };
    let st_before = load_state();
    // 隐藏的站不签（和厂商行的「账号隐藏」同一条规矩），防止从产品行绕过去
    if account_hidden(&st_before, store, "") {
        return json!({ "ok": false, "result": {
            "error": "这个中转站已隐藏：先在签到页把它「恢复」出来再签" }});
    }
    let Some(plan) = crate::plans::get(&plan_id) else {
        return json!({ "ok": false, "result": { "error": "台账里已经没这份中转站套餐了" } });
    };
    let r = crate::plans::relay_claim(&plan);
    let today = chrono::Local::now().date_naive().to_string();
    let label = plan["product"].as_str().unwrap_or("中转站").to_string();
    // 站方暂停签到：动作层返回的是「不是失败、也没发请求」。
    // 不写 done 账、也不记「没领成」日志——根本没失败，记进去只会多一条红字。
    if r["paused"].as_bool() == Some(true) {
        let mut out = r.clone();
        if let Some(o) = out.as_object_mut() {
            o.insert("name".into(), json!(label));
        }
        return json!({ "ok": true, "result": out });
    }
    let got = r["ok"].as_bool().unwrap_or(false)
        && (r["claimed"].as_bool().unwrap_or(false) || r["already"].as_bool().unwrap_or(false));
    let mut st = load_state();
    if got {
        st["done"].as_object_mut().map(|o| {
            o.insert(store.to_string(), json!(today));
        });
    }
    let relay_unit = r["unit"].as_str().map(str::trim).filter(|s| !s.is_empty())
        .or_else(|| plan["unit"].as_str().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("积分").to_string();
    let mut log = st["log"].as_array().cloned().unwrap_or_default();
    log.push(json!({
        "at": today, "at_time": now_hms(), "store": store,
        "account": plan["account"].as_str().unwrap_or(""), "source": source,
        "claimed": r["claimed"].as_bool().unwrap_or(false),
        "already": r["already"].as_bool().unwrap_or(false),
        "settling": false,
        "verified": got,
        "message": r["message"], "credit": r["amount"], "error": r["error"],
        "unit": relay_unit, "reward": r["amount"],
        "model": Value::Null,
    }));
    if log.len() > 2000 {
        log.drain(0..log.len() - 2000);
    }
    st["log"] = json!(log);
    save_state(&st);
    *CACHE.lock().unwrap() = None;
    // 领完顺手把这一份套餐的额度刷新一下：签到奖励就是它的余额来源
    let _ = crate::plans::fetch(&plan_id);
    let mut out = r.clone();
    if let Some(o) = out.as_object_mut() {
        o.insert("name".into(), json!(label));
    }
    json!({ "ok": r["ok"], "result": out })
}

/// 单行刷新一个中转站：重新读它的状态，返回**和整表那一行完全同形状**的结果。
///
/// 为什么单独写一个：`refresh_one` 是给 agenthub 用的（按 store 名跑 python），
/// 中转站的报文不在 agenthub，走 `plans::relay_status`。
/// 直接复用 `relay_rows()` 生成那一行——**口径只有一处**，不会两处各写一遍又分叉。
fn refresh_one_relay(plan_id: &str, store: &str) -> Value {
    let Some(plan) = crate::plans::get(plan_id) else {
        return json!({ "ok": false, "msg": "台账里已经没这份中转站套餐了" });
    };
    // 顺手把台账那份也刷新一下（余额、签到状态都是它写进去的），
    // 否则单行刷新和整表刷新看到的数会不一样。
    let _ = crate::plans::fetch(plan_id);
    let state = load_state();
    let cfg_auto = state["auto"].clone();
    let rows = relay_rows(&state, &cfg_auto);
    match rows.into_iter().find(|r| r["product"].as_str() == Some(store)) {
        Some(row) => json!({ "ok": true, "item": row }),
        None => json!({ "ok": false, "msg": "没找到这一行（可能刚被删掉）" }),
    }
}

/// 领一家。返回 agenthub 那一条结果，并把缓存作废（领完状态必然变了）。
/// `acct` 给了就按那个账号领（先用它自己的登录包铺临时档案），否则照旧领"当前登着的号"。
pub fn claim(store: &str, acct: Option<(&str, &str)>) -> Value {
    claim_with_source(store, acct, "manual")
}

fn claim_with_source(store: &str, acct: Option<(&str, &str)>, source: &str) -> Value {
    // 中转站：报文不在 agenthub，走 plans::relay_claim。记账(path done/log)与厂商那几家
    // 共用同一份 checkin.json，这样「今天跑过没有」和日志面板对两族行是一致的。
    if relay_plan_id(store).is_some() {
        return claim_relay_with_source(store, source);
    }
    let _claim_guard = CLAIM_WRITE.lock().unwrap();
    if store.is_empty() {
        return json!({ "ok": false, "msg": "没说要给哪家签到" });
    }
    // 只有"登录态按账号各存一份"的产品才按账号领。其余几家的 acct 是界面顺手带上的
    // （产品行的 account 字段是"本机现在登着的那个号"），照着它去铺登录包会直接报
    // "还没存过登录态"——AStudio 那次点「确认领取」就是这么失败的（2026-10-17）。
    let resolved;
    let acct = if store == "workbuddy" && acct.is_none() {
        let app = crate::local_quota::app_for_store(store).unwrap_or(store);
        resolved = crate::authpack::live_identity(app)
            .and_then(|(a, u)| crate::authpack::card_for_login(app, &a, &u));
        match resolved.as_deref() {
            Some(name) => Some((app, name)),
            None => return json!({"ok": false, "result": {"error": "当前登录身份没有对应的账号卡片，未签到"}}),
        }
    } else { acct.filter(|_| per_account(store)) };
    // 被隐藏的号不签。账号行本来就不会给出领取按钮，这条防的是"从产品行绕过去"——
    // 产品行签的是本机现在登着的那个号，而它可能正是被藏起来的那一个。
    // 两份清单都认：用户在签到页藏的、以及账号卡总开关联动藏的，都不许再领。
    if let Some((_app, name)) = acct {
        if account_hidden(&load_state(), store, name) {
            return json!({"ok": false, "result": {
                "error": "这个号的签到已隐藏：先在签到页把它「恢复」出来再签"}});
        }
    }
    let mut product_owner = None;
    // 产品行不传 account：按账号各存登录态的家，先解析出"本机现在登着的是哪张卡"，
    // 它被隐藏就不许从产品行绕过去领（qoder/qoder-cn 以前不解析，守卫形同虚设）。
    if acct.is_none() && per_account(store) {
        let app = crate::local_quota::app_for_store(store).unwrap_or(store);
        let live = crate::authpack::live_identity(app);
        let name = if store == "trae-cn" {
            let cards = crate::registry::load_instances(app);
            let owner = live.as_ref().and_then(|(_, uid)| trae_owner(&cards, uid));
            if cards.len() > 1 || (cards.len() == 1 && owner.is_none()) {
                return json!({"ok":false, "result":{"error":"无法唯一确认签到账号，请在 Trae 客户端核对账号"}});
            }
            product_owner = owner.map(str::to_owned);
            product_owner.clone()
        } else {
            live.and_then(|(a, u)| crate::authpack::card_for_login(app, &a, &u))
        };
        if let Some(name) = name {
            if account_hidden(&load_state(), store, &name) {
                return json!({"ok": false, "result": {
                    "error": "这个号的签到已隐藏：先在签到页把它「恢复」出来再签"}});
            }
        }
    }
    let mut staged: Option<std::path::PathBuf> = None;
    let mut extra: Vec<String> = vec!["--claim".into(), store.to_string()];
    if let Some((app_id, name)) = acct {
        match stage(app_id, store, name) {
            Ok(d) => {
                let (flag, val) = stage_arg(app_id, store, &d);
                extra.push(flag);
                extra.push(val);
                staged = Some(d);
            }
            Err(e) => return json!({ "ok": false, "result": { "error": e } }),
        }
    }
    let refs: Vec<&str> = extra.iter().map(|s| s.as_str()).collect();
    let r = run(&refs);
    if let Some(d) = staged {
        crate::authpack::drop_profile(&d);
    }
    let item = match r {
        Ok(v) => v
            .as_array()
            .and_then(|a| a.first().cloned())
            .unwrap_or_else(|| json!({ "error": "agenthub 没返回结果" })),
        Err(e) => json!({ "error": e }),
    };
    // 记「今天跑过没有」的键：产品级用 store，账号级用 store@账号——
    // 两个号各自有各自的当日名额，共用一个键会让先领的那个把另一个顶掉
    let ledger_name = acct.map(|(_, name)| name).or(product_owner.as_deref());
    let key = ledger_name.map(|n| format!("{store}@{n}")).unwrap_or_else(|| store.to_string());
    let today = item["today"].as_str().unwrap_or("").to_string();
    let got = item["claimed"].as_bool().unwrap_or(false) || item["already"].as_bool().unwrap_or(false);
    // 写操作已经做完、只是服务端还没结算（现在只有 WorkBuddy AI那 30 积分）。
    // agenthub 用 settling_final 标出这种"今天这一步已经走完了"：
    //   · 记 done —— 否则下一轮自动领会再发一遍对话；
    //   · 挂进 pending —— 后台每几分钟替她盯一次，到账了在操作提示区说一声。
    // 旅行猫那种"先派、到点再领"的 settling 不带这个标记，今天还有第二步要走。
    let settled = item["settling"].as_bool().unwrap_or(false)
        && item["settling_final"].as_bool().unwrap_or(false);
    // 本次获得多少 + 单位：回包带了就用回包的；旅行猫派出 / 「已领过」这类回包不带
    // reward / unit 的，从缓存快照里这一行补（不发网络请求）。
    let mut log_unit = item["unit"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let mut log_reward = item["reward"].as_f64();
    if log_unit.is_none() || (log_reward.is_none() && item["credit"].is_null()) {
        let acct_for_cache = ledger_name.unwrap_or_else(|| item["account"].as_str().unwrap_or(""));
        let (cr, cu) = cached_row_reward(store, acct_for_cache);
        if log_reward.is_none() { log_reward = cr; }
        if log_unit.is_none() { log_unit = cu; }
    }
    let log_unit = log_unit.unwrap_or_else(|| store_unit(store).to_string());
    let _guard = LEDGER_WRITE.lock().unwrap();
    let mut st = load_state();
    // 只有真领到了（或今天这份本来就已经在手）、且这家今天没有下一步了，才记"今天跑过"。
    // 以前是无条件记，于是 MiniMax 那种"服务端拒了但被解析成成功"的一次点击，
    // 会把这家钉成今天已完成——当天再怎么重试都不会发第二次，用户看到的就是
    // "点了半天没反应，底下还一直提示领到了"（2026-10-13）。
    if marks_done(got, settled, !today.is_empty(), item["next_action"].as_str()) {
        st["done"].as_object_mut().map(|o| {
            o.insert(key.clone(), json!(today));
        });
    }
    if settled && !today.is_empty() {
        note_settling(&mut st, &key, &item, &today);
    }
    let mut log = st["log"].as_array().cloned().unwrap_or_default();
    // 记下这一笔是哪个号领的。账号级领取取传进来的账号；产品级领取（没传账号）取
    // agenthub 回包里它实际操作的账号——不取的话日志里只剩一条光秃秃的「Qoder CN」，
    // 两个号各自领没领完全分不出来（2026-11-05 她圈出来的那两条）。
    let log_acct = ledger_name
        .map(str::to_owned)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            item["account"]
                .as_str()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default();
    log.push(json!({
        "at": today, "at_time": now_hms(), "store": store,
        // 账号级领取记下是哪个号领的——日志里两家都写 "qoder-cn" 就分不出是谁了
        "account": log_acct, "source": source,
        "claimed": item["claimed"].as_bool().unwrap_or(false),
        "already": item["already"].as_bool().unwrap_or(false),
        // 旅行猫那种"这一步做成了、奖励要等"的，日志得跟即时提示一样按中性画——
        // 只认 claimed 的话，派猫出门会被染成红色"没领成"（2026-10-23 她圈的这条）
        "settling": item["settling"].as_bool().unwrap_or(false),
        "verified": item["verified"],
        "message": item["message"], "credit": item["credit"], "error": item["error"],
        // 本次获得多少 + 单位（豆包=额度、玻尔=光子、其余=积分）：credit 是实际到账，
        // reward 是日/趟奖励（已领过、派出这类还没到手时界面拿它显示）
        "unit": log_unit, "reward": log_reward,
        // 活跃地图那种"发一句对话"的，把用的模型也记下来——
        // 她 2026-10-17 问过"以后能用免费模型完成对话吗"，日志里能直接看出走的哪个档
        "model": item["model"],
    }));
    // 日志留最近 2000 条。她 2026-10-17："有时候我要查看很多天前的记录，能帮我保留吗"——
    // 一天十来条，2000 条够看一年；再长就没意义了（一年的签到记录也翻不完）。
    // 界面按天筛（今天 / 近 7 天 / 近 30 天 / 全部），不在这里压。
    if log.len() > 2000 {
        log.drain(0..log.len() - 2000);
    }
    st["log"] = json!(log);
    save_state(&st);
    *CACHE.lock().unwrap() = None;
    json!({ "ok": item["error"].is_null(), "result": item })
}

/// 领到了（或今天这份本来就在手）要不要把这家记成"今天跑完"。
/// 一般家领完即结束；旅行猫领完一趟后面可能还欠一步——跨天领（昨晚到、今早领）之后
/// 往往还欠一次「派出」。agenthub 在旅行猫的领取回包里带 next_action（depart/claim
/// = 还有下一步），有下一步就不能记 done，否则当天自动领被钉死，今天的派出名额
/// 白白作废（官方 records 里 10-14 缺的那一趟就是这么丢的）。
fn marks_done(got: bool, settled: bool, today_ok: bool, next_action: Option<&str>) -> bool {
    let more = matches!(next_action, Some("depart") | Some("claim"));
    (got || settled) && today_ok && !more
}

/// 登记一家「写操作已经做完、服务端还没结算到账」的（现在只有 WorkBuddy AI那 30 积分）。
/// 落盘而不是只放内存：她可能过一会儿就把驾驶舱关了再开，这份"还在等"必须跟得住。
fn note_settling(st: &mut Value, key: &str, item: &Value, today: &str) {
    let now = now_secs();
    // 键是 `store` 或 `store@账号`。到账提示要能一眼看出是哪个号，
    // 所以标题写成「产品 · 账号」——账号级那行的 item.name 已经被换成账号名了，别直接用它
    let (store, acct) = match key.split_once('@') {
        Some((s, n)) => (s, Some(n)),
        None => (key, None),
    };
    let prod = item["product"]
        .as_str()
        .and_then(|p| CATALOG.iter().find(|(k, _)| *k == p).map(|(_, n)| *n))
        .unwrap_or(store);
    let label = match acct {
        Some(n) => format!("{prod} · {n}"),
        None => prod.to_string(),
    };
    let expect = item["expect"].as_str().unwrap_or(if store == "workbuddy-intl" { "今天这 30 积分" } else { "今天这份积分" }).to_string();
    let pend = match st["pending"].as_object_mut() {
        Some(o) => o,
        None => return,
    };
    // WorkBuddy AI 不同活跃日分开追踪；其他产品保留既有键和 24 小时期限定。
    let intl = store == "workbuddy-intl";
    let pending_key = if intl { format!("{key}|{today}") } else { key.to_string() };
    pend.insert(
        pending_key,
        json!({
            "since": now, "today": today, "label": label, "expect": expect,
            "until": now + if intl { 172800.0 } else { 86400.0 },
        }),
    );
}

/// 等到账到期还没来：转成一条「已到期」记录，写清欠的是哪一天、盯到什么时候收手。
/// 以前到期就是从 pending 里删掉，界面一个字不留——厂商第 3 天才发的那笔，
/// 事后连「欠过哪天」都查不出来（2026-11-06 她问的正是这条）。
fn expired_record(key: &str, p: &Value, now: f64) -> Value {
    json!({
        "key": key, "today": p["today"], "label": p["label"], "expect": p["expect"],
        "since": p["since"], "deadline": p["until"], "dropped_at": now,
    })
}

/// 把到期的几条并进 `expired`：同一个键只留一条（多实例或重复轮询不该把同一天欠账记两遍），
/// 整表留最近 60 条（一天最多几笔，够翻两个多月）。
fn note_expired(st: &mut Value, expired: &[Value]) {
    if expired.is_empty() {
        return;
    }
    let mut list = st["expired"].as_array().cloned().unwrap_or_default();
    for e in expired {
        if !list.iter().any(|x| x["key"] == e["key"]) {
            list.push(e.clone());
        }
    }
    if list.len() > 60 {
        list.drain(0..list.len() - 60);
    }
    st["expired"] = json!(list);
}

/// 现在有没有在等的到账
pub fn has_pending() -> bool {
    !load_state()["pending"].as_object().map(|o| o.is_empty()).unwrap_or(true)
}

/// 待观察的那几家回来读一次：到账了就挪进 `arrived`（界面据此在操作提示区弹一条）。
/// 只看"今天这份到没到"，走各家自己的状态接口，不带 --claim——这一步是只读的。
pub fn check_arrivals() -> Vec<Value> {
    let st = load_state();
    let pend = match st["pending"].as_object() {
        Some(o) if !o.is_empty() => o.clone(),
        _ => return Vec::new(),
    };
    let now = now_secs();
    let mut arrived: Vec<Value> = Vec::new();
    let mut expired: Vec<Value> = Vec::new();
    let mut done: Vec<String> = Vec::new();
    for (key, p) in &pend {
        if hidden_intl_watch(&st, key) { continue; }
        if p["receipt"].is_null() && p["until"].as_f64().unwrap_or(0.0) < now {
            expired.push(expired_record(key, p, now));
            done.push(key.clone());
            continue;
        }
        // 待观察的键可能是"账号级"的（store@账号）：那个号的到没到账得用它自己的
        // 登录包去看，拿当前登着的那个号去读就是串号
        let base_key = key.split_once('|').map(|(k, _)| k).unwrap_or(key.as_str());
        let (store, acct) = match base_key.split_once('@') {
            Some((s, n)) => (s.to_string(), Some(n.to_string())),
            None => (base_key.to_string(), None),
        };
        let item = if p["receipt"].is_object() {
            json!({ "bonus_entries": [p["receipt"]] })
        } else {
            let app_id = crate::local_quota::app_for_store(&store).unwrap_or("");
            let staged = match (&acct, app_id.is_empty()) {
                (Some(n), false) => stage(app_id, &store, n).ok(),
                _ => None,
            };
            // 指定了账号但登录包铺不开时绝不能退回当前账号，避免串号。
            if acct.is_some() && staged.is_none() { continue; }
            let mut extra: Vec<String> = vec![store.clone()];
            if let Some(d) = &staged {
                let (f, v) = stage_arg(app_id, &store, d);
                extra.push(f);
                extra.push(v);
            }
            let refs: Vec<&str> = extra.iter().map(|s| s.as_str()).collect();
            let item = match run(&refs) {
                Ok(v) => v
                    .as_array()
                    .and_then(|a| a.first().cloned())
                    .unwrap_or_else(|| json!({})),
                Err(_) => {
                    if let Some(d) = staged {
                        crate::authpack::drop_profile(&d);
                    }
                    continue; // 这一次没读到就下一轮再说，别把"待观察"当失败清掉
                }
            };
            if let Some(d) = staged {
                crate::authpack::drop_profile(&d);
            }
            item
        };
        let activity_date = p["today"].as_str().unwrap_or("");
        let inferred_arrival = if store == "workbuddy-intl" {
            item["bonus_entries"].as_array().and_then(|entries| entries.iter().find(|e|
                e["inferred_activity_date"].as_str() == Some(activity_date)))
        } else { None };
        if store == "workbuddy-intl" {
            if inferred_arrival.is_none() { continue; }
        } else if item["signed_today"].as_bool() != Some(true) { continue; }
        let label = p["label"].as_str().unwrap_or(key).to_string();
        let expect = p["expect"].as_str().unwrap_or("今天这份积分").to_string();
        let unit = item_unit(&item, &store);
        // 到账金额：厂商状态里的日奖励；WorkBuddy AI 的到账回执只给 bonus_entries，
        // 没有 reward 字段，按已知的每日 30 积分补（与 ci_workbuddy 的 reward 一致）。
        let credit = item["reward"].as_f64()
            .or_else(|| (store == "workbuddy-intl").then_some(30.0));
        // 到账时刻：厂商流水带了完整时间戳（"2026-11-04 07:28:31"）就取它的时刻部分；
        // 没带（刚测到到账）才记现在。别拿检测时刻冒充到账时刻。
        let log_time = inferred_arrival
            .and_then(|entry| entry["arrived_at"].as_str())
            .and_then(|s| s.split_once(' ')).map(|(_, t)| t.trim().to_string())
            .filter(|t| t.contains(':') && t.len() <= 8)
            .unwrap_or_else(|| now_hms());
        arrived.push(json!({
            "id": format!("{key}-{}", p["today"].as_str().unwrap_or("")),
            "key": key, "activity_date": activity_date,
            "at": now, "store": store, "account": acct.clone().unwrap_or_default(),
            "log_date": inferred_arrival.and_then(|entry| entry["arrived_at"].as_str())
                .and_then(|date| date.get(..10)).unwrap_or(activity_date),
            "log_time": log_time,
            "label": label,
            "credit": credit, "unit": unit,
            "text": if let Some(entry) = inferred_arrival {
                format!("「{label}」{} 到账的 30 {unit}，按次日结算惯例推测属于 {activity_date} 的活跃；厂商未提供归属日期", entry["arrived_at"].as_str().unwrap_or(""))
            } else {
                format!("「{label}」的{expect}到账了{}", match credit { Some(c) => format!("（{} {unit}）", num_text(c)), None => String::new() })
            },
        }));
        done.push(key.clone());
    }
    if arrived.is_empty() && done.is_empty() {
        return arrived;
    }
    let _guard = LEDGER_WRITE.lock().unwrap();
    let mut st = load_state();
    commit_arrivals(&mut st, &mut done, &mut arrived, &mut expired);
    save_state(&st);
    *CACHE.lock().unwrap() = None;
    *FALLBACK.lock().unwrap() = None;
    arrived
}

fn commit_arrivals(st: &mut Value, done: &mut Vec<String>, arrived: &mut Vec<Value>, expired: &mut Vec<Value>) {
    // A concurrent refresh may have attached a receipt, or the user may have hidden the account.
    done.retain(|k| st["pending"].get(k).is_some() && !hidden_intl_watch(st, k)
        && (st["pending"][k]["receipt"].is_null() || arrived.iter().any(|e| e["key"] == *k)));
    expired.retain(|e| done.iter().any(|k| e["key"] == *k));
    arrived.retain(|e| done.iter().any(|k| e["key"] == *k));
    if let Some(o) = st["pending"].as_object_mut() {
        for k in done.iter() {
            o.remove(k);
        }
    }
    let mut arr = st["arrived"].as_array().cloned().unwrap_or_default();
    arr.extend(arrived.iter().cloned());
    if arr.len() > 20 {
        arr.drain(0..arr.len() - 20);
    }
    st["arrived"] = json!(arr);
    if let Some(rows) = st["expired"].as_array_mut() {
        rows.retain(|row| !arrived.iter().any(|entry| entry["key"] == row["key"]));
    }
    note_expired(st, expired);
    let mut log = st["log"].as_array().cloned().unwrap_or_default();
    for entry in arrived.iter() {
        // arrived 标记：日志筛选要分清「积分到账」和「已签未到」，两者都是 settling，
        // 靠翻消息文案猜会错；老条目没这栏，界面回落按文案认
        log.push(json!({ "at": entry["log_date"], "at_time": entry["log_time"], "store": entry["store"], "account": entry["account"],
            "settling": true, "arrived": true, "activity_date": entry["activity_date"], "message": entry["text"],
            "credit": entry["credit"], "unit": entry["unit"] }));
    }
    if log.len() > 2000 { log.drain(0..log.len() - 2000); }
    st["log"] = json!(log);
}

/// 到账监测：每 4 分钟回来读一次，直到到账或超过 24 小时。
/// 单独一条线程，不挂在 auto_fetch 的间隔上——那个默认几十分钟一轮，
/// 而 30 积分凌晨三点多才到账，等到下一轮早就没意义了（2026-10-15 她报的正是这个）。
pub fn arrival_watch_loop(app: tauri::AppHandle) {
    loop {
        std::thread::sleep(std::time::Duration::from_secs(240));
        if !has_pending() {
            continue;
        }
        for n in check_arrivals() {
            let text = n["text"].as_str().unwrap_or("").to_string();
            if text.is_empty() {
                continue;
            }
            // 顺手发一条系统通知：她可能正把窗口收在托盘里
            let _ = app
                .notification()
                .builder()
                .title("Agent 驾驶舱")
                .body(text)
                .show();
        }
    }
}

/// 这一家今天该不该自动跑。判据全部摊开成一个纯函数，好测也好解释：
/// 总开关开着 → 这家单独开了 → 厂商说活动开着且今天能领 → 允许自动 →
/// 现在在时间窗内 → 今天还没为这家跑过。
pub fn should_run(
    cfg_enabled: bool,
    store_on: bool,
    item: &Value,
    minute: u32,
    from: u32,
    to: u32,
    done_today: bool,
) -> bool {
    cfg_enabled
        && store_on
        && item["auto"].as_bool().unwrap_or(false)
        && item["claimable"].as_bool().unwrap_or(false)
        && item["activity_on"].as_bool().unwrap_or(false)
        && !done_today
        && minute >= from
        && minute < to
}

/// 自动签到连续失败的封顶次数。她 2026-11-08："既然报错，能不能发几次就别发了，
/// 试个四五次就停止"——403 那种厂商硬拒的失败，5 分钟一轮的自动领每轮都撞一次，
/// 一上午就是几十条一模一样的红字，什么也换不来。连试 5 次没成就收手：
/// 当天不再自动重试（手动点不受影响），并在日志里留一条「停止重试」说明原因。
pub const AUTO_FAIL_LIMIT: u64 = 5;

/// 失败计数的键：按产品+账号+当天分开——两个号各自的失败互不拖累，
/// 隔了天自然作废（键里带日期，bump 时顺手清掉旧日期的键）。
fn auto_fail_key(store: &str, account: &str, today: &str) -> String {
    if account.is_empty() {
        format!("{store}|{today}")
    } else {
        format!("{store}@{account}|{today}")
    }
}

/// 这一轮自动领还许不许跑：当天的失败次数没用完才许
fn auto_fail_left(st: &Value, key: &str) -> bool {
    st["auto_fails"][key].as_u64().unwrap_or(0) < AUTO_FAIL_LIMIT
}

/// 记一次失败，返回累计次数。顺手把旧日期的键清掉，文件不会被攒大。
fn bump_auto_fail(st: &mut Value, key: &str, today: &str) -> u64 {
    let n = st["auto_fails"][key].as_u64().unwrap_or(0) + 1;
    if let Some(o) = st["auto_fails"].as_object_mut() {
        o.retain(|k, _| k.ends_with(&format!("|{today}")));
        o.insert(key.to_string(), json!(n));
    }
    n
}

/// 领成了就清掉当天的失败前账：偶发一次失败不该一直记着
fn clear_auto_fail(st: &mut Value, key: &str) {
    if let Some(o) = st["auto_fails"].as_object_mut() {
        o.remove(key);
    }
}

/// 这一轮领取算不算"没领成"。领到 / 已领过 / 已经推进到等服务端结算
/// （含 WorkBuddy AI 发完对话等到账）都不算——要么到手要么在等，重试没有意义。
fn claim_failed(x: &Value) -> bool {
    !(x["claimed"].as_bool().unwrap_or(false)
        || x["already"].as_bool().unwrap_or(false)
        || x["settling"].as_bool().unwrap_or(false))
}

/// 「登录并领取」的待办队列。
///
/// 为什么要有它：她点「登录并领取」之后，客户端要她自己登进去——那是几十秒到几分钟的事，
/// 一个同步动作等不起（`action` 全程拿着全局命令锁，等两分钟整个界面别的按钮全得排队）。
/// 所以点按钮只做两件事：拉起客户端、在这里登记一条待办；后台每 5 秒回来看一眼，
/// 那个号一能领就替她领掉，领完走 `arrived` 在操作提示区说一声。
///
/// 她 2026-10-17 原话："为什么我打开之后还要点一次领取，那我要你干什么"。
static WANT: Mutex<Vec<Value>> = Mutex::new(Vec::new());

/// 登记一条待办。同一个号重复点不叠加。
pub fn want_claim(app_id: &str, store: &str, account: &str) -> Value {
    if store.is_empty() {
        return json!({ "ok": false, "msg": "没说要给哪一家领" });
    }
    let mut w = WANT.lock().unwrap();
    if w.iter().any(|x| {
        x["store"].as_str() == Some(store) && x["account"].as_str().unwrap_or("") == account
    }) {
        return json!({ "ok": true, "msg": "这个号已经在等着了：登进去之后我会自动把今天这份领掉" });
    }
    w.push(json!({
        "app": app_id, "store": store, "account": account,
        "since": now_secs(),
        // 半小时还没登进来就算了：再等下去她多半是压根不想登了
        "until": now_secs() + 1800.0,
    }));
    json!({ "ok": true, "msg": "已开始等这个号登录：登进去之后我会自动把今天这份领掉，不用再点" })
}

/// 现在有几条在等
pub fn want_count() -> usize {
    WANT.lock().map(|w| w.len()).unwrap_or(0)
}

/// 把一条提示塞进 `arrived`——界面已经有"认新 id 就 toast"的通道，不用另开一条。
fn push_notice(text: &str) {
    let now = now_secs();
    let _guard = LEDGER_WRITE.lock().unwrap();
    let mut st = load_state();
    let mut arr = st["arrived"].as_array().cloned().unwrap_or_default();
    arr.push(json!({
        "id": format!("want-{}-{}", now as i64, arr.len()),
        "at": now, "store": "", "label": "", "text": text,
    }));
    if arr.len() > 20 {
        arr.drain(0..arr.len() - 20);
    }
    st["arrived"] = json!(arr);
    save_state(&st);
}

/// 成长计划新任务的提示文案：带任务标题与奖励（积分/能量）。账号非空时带上账号名。
fn growth_notice_text(account: &str, title: &str, credit: Option<f64>, energy: Option<f64>) -> String {
    let mut reward: Vec<String> = Vec::new();
    if let Some(c) = credit.filter(|c| *c > 0.0) {
        reward.push(format!("+{} 积分", num_text(c)));
    }
    if let Some(e) = energy.filter(|e| *e > 0.0) {
        reward.push(format!("+{} 能量", num_text(e)));
    }
    let who = if account.is_empty() { String::new() } else { format!("（{account}）") };
    let what = if title.trim().is_empty() { "新任务" } else { title.trim() };
    let tail = if reward.is_empty() { String::new() } else { format!("（{}）", reward.join("、")) };
    format!("WorkBuddy 成长计划{who}出现新任务：「{what}」{tail}")
}

/// 对比 WorkBuddy 成长计划任务清单，挑出没见过的新任务：
///   ① 每个账号一份 seen 清单，第一次见到这个账号只建基线不弹（免得把存量全报一遍）；
///   ② 之后出现没见过的 task_code 才算新任务；状态已经 claimed 的只记不弹；
///   ③ 同一任务记下后不重复弹，code 永久保留（上限 500 条只淘汰最老的）。
/// 新任务同时写进 `growth_notices`（界面轮询后弹气泡）和系统通知队列。
fn observe_growth_tasks(st: &mut Value, items: &[Value]) -> Vec<Value> {
    let now = now_secs();
    let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    if !st["growth_seen"].is_object() {
        st["growth_seen"] = json!({});
    }
    let mut fresh_notices: Vec<Value> = Vec::new();
    for it in items {
        if it["product"].as_str() != Some("workbuddy") { continue; }
        if it["hidden"].as_bool() == Some(true) || it["all_hidden"].as_bool() == Some(true) { continue; }
        if it["scope"].as_str() == Some("account") && it["shared"].as_bool() == Some(true) { continue; }
        let tasks = match it["growth_tasks"].as_array() {
            Some(t) => t,
            None => continue,
        };
        let account = it["ledger_account"].as_str().filter(|s| !s.trim().is_empty())
            .or_else(|| it["account"].as_str().filter(|s| !s.trim().is_empty()))
            .unwrap_or("")
            .trim()
            .to_string();
        if !account.is_empty() && account_hidden(st, "workbuddy", &account) { continue; }
        let key = if account.is_empty() {
            "workbuddy".to_string()
        } else {
            format!("workbuddy@{account}")
        };
        let existing: Option<Vec<String>> = st["growth_seen"]
            .get(key.as_str())
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect());
        let first = existing.is_none();
        let mut seen = existing.unwrap_or_default();
        let mut changed = first;
        for t in tasks {
            let code = t["task_code"].as_str().unwrap_or("").trim().to_string();
            if code.is_empty() || seen.iter().any(|c| c == &code) { continue; }
            seen.push(code.clone());
            changed = true;
            if first || t["accept_status"].as_str() == Some("claimed") { continue; }
            let raw_title = t["title"].as_str().unwrap_or("").trim();
            let title = if raw_title.is_empty() { code.as_str() } else { raw_title };
            let credit = t["reward_credit"].as_f64();
            let energy = t["reward_energy"].as_f64();
            fresh_notices.push(json!({
                "id": format!("growth-{}-{}-{}", now as i64, key, code),
                "at": now, "at_time": stamp,
                "account": account, "task_code": code, "title": title,
                "text": growth_notice_text(&account, title, credit, energy),
                "reward_credit": credit, "reward_energy": energy,
            }));
        }
        if changed {
            if seen.len() > 500 {
                seen.drain(0..seen.len() - 500);
            }
            if let Some(o) = st["growth_seen"].as_object_mut() {
                o.insert(key, json!(seen));
            }
        }
    }
    if !fresh_notices.is_empty() {
        let mut arr = st["growth_notices"].as_array().cloned().unwrap_or_default();
        arr.extend(fresh_notices.iter().cloned());
        if arr.len() > 20 {
            arr.drain(0..arr.len() - 20);
        }
        st["growth_notices"] = json!(arr);
        if let Ok(mut q) = GROWTH_OS_QUEUE.lock() {
            for n in &fresh_notices {
                if let Some(text) = n["text"].as_str() {
                    q.push(text.to_string());
                }
            }
        }
    }
    fresh_notices
}

static GROWTH_OS_QUEUE: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// 把检出到的成长计划新任务发成 Windows 系统通知（窗口收在托盘里也能看到）。
pub fn flush_growth_os(app: &tauri::AppHandle) {
    let texts = match GROWTH_OS_QUEUE.lock() {
        Ok(mut q) => std::mem::take(&mut *q),
        Err(_) => return,
    };
    for text in texts {
        if text.is_empty() { continue; }
        let _ = app
            .notification()
            .builder()
            .title("Agent 驾驶舱")
            .body(text)
            .show();
    }
}

/// 后台每 5 秒调一次：把等着的那几个号挨个看一眼，能领就领掉。
/// 只读状态用 `refresh_one` 那条路（同一套按账号读的逻辑），领走才发写请求。
pub fn poll_wants() -> Vec<String> {
    let pending: Vec<Value> = match WANT.lock() {
        Ok(w) => w.clone(),
        Err(_) => return Vec::new(),
    };
    if pending.is_empty() {
        return Vec::new();
    }
    let now = now_secs();
    let mut msgs: Vec<String> = Vec::new();
    for want in &pending {
        let store = want["store"].as_str().unwrap_or("");
        let account = want["account"].as_str().unwrap_or("");
        let app_id = want["app"].as_str().unwrap_or("");
        let label = match account {
            "" => store.to_string(),
            n => format!("{store} · {n}"),
        };
        if want["until"].as_f64().unwrap_or(0.0) < now {
            remove_want(store, account);
            let m = format!("「{label}」等了半小时还没登录上，先不等了：登进去之后点这一行的 ↻ 就行");
            push_notice(&m);
            msgs.push(m);
            continue;
        }
        let pair = if account.is_empty() || app_id.is_empty() {
            None
        } else {
            Some((app_id, account))
        };
        // 只看状态：refresh_one 不动别的行，也不发写请求
        let st = refresh_one(store, pair);
        if st["ok"].as_bool() != Some(true) {
            continue; // 这一次没读到就下一轮再说
        }
        let item = &st["item"];
        if item["signed_today"].as_bool() == Some(true) {
            remove_want(store, account);
            let m = format!("「{label}」今天这份已经在账上了");
            push_notice(&m);
            msgs.push(m);
            continue;
        }
        if item["claimable"].as_bool() != Some(true) {
            continue; // 还没到能领的时候，继续等
        }
        let r = claim(store, pair);
        let x = &r["result"];
        let ok = x["claimed"].as_bool().unwrap_or(false);
        let credit = x["credit"].as_f64();
        // 单位跟着产品口径走（豆包=额度、玻尔=光子、其余=积分），别一律写「积分」
        let unit = x["unit"].as_str().map(str::trim).filter(|s| !s.is_empty())
            .map(str::to_string).unwrap_or_else(|| item_unit(&item, store));
        let m = if ok {
            format!(
                "「{label}」已自动领到{}",
                match credit {
                    Some(c) => format!(" {} {unit}", num_text(c)),
                    None => "今天这份".to_string(),
                }
            )
        } else if x["already"].as_bool() == Some(true) {
            format!("「{label}」今天这份已经领过了")
        } else if x["settling"].as_bool() == Some(true) {
            format!("「{label}」已发出，等服务端结算")
        } else {
            format!(
                "「{label}」自动领取没成：{}",
                x["message"]
                    .as_str()
                    .or(x["error"].as_str())
                    .unwrap_or("厂商没回原因")
            )
        };
        remove_want(store, account);
        push_notice(&m);
        msgs.push(m);
    }
    msgs
}

fn remove_want(store: &str, account: &str) {
    if let Ok(mut w) = WANT.lock() {
        w.retain(|x| {
            !(x["store"].as_str() == Some(store)
                && x["account"].as_str().unwrap_or("") == account)
        });
    }
}

/// 给 4 秒一轮的状态快照用：**绝不发网络请求**。
/// 缓存还没有（刚开机、后台第一轮没跑完）就把**上次查到的那份**交出去，一张表先画出来；
/// 一次都没查过才退回静态目录占位（界面把状态列写成"查询中"）。
/// 不许在这里顺手去查一次——那会把六家接口挂到界面刷新上。
///
/// 回落那份带 15 秒短缓存：状态构建每 4 秒要为二十来个程序各问一次 for_app，
/// 不能每次都去读一遍文件。
pub fn snapshot() -> Value {
    if let Some(v) = CACHE.lock().unwrap().clone() {
        return with_backend_error(v, last_error());
    }
    let now = now_secs();
    if let Ok(g) = FALLBACK.lock() {
        if let Some((at, v)) = g.as_ref() {
            if now - at < 15.0 {
                return with_backend_error(v.clone(), last_error());
            }
        }
    }
    let st = load_state();
    let last = &st["last"];
    let raw = last["items"]
        .as_array()
        .filter(|a| !a.is_empty())
        .cloned()
        .unwrap_or_else(catalog_items);
    let mut items = filter_items(raw, &store_visible);
    // 中转站行：缓存里有就照旧（由 refresh 写进来的那份带真实状态），
    // 没有就给「待读」占位行——**绝不在这里发网络请求**（这条路径 4 秒一轮）。
    // 少了这一步，刚开机时中转站会整块消失，用户以为套餐丢了。
    {
        let cfg_auto = st["auto"].clone();
        for p in crate::plans::relay_plans() {
            let store = relay_store(p["id"].as_str().unwrap_or(""));
            if items.iter().any(|it| it["product"].as_str() == Some(store.as_str())) {
                continue;
            }
            let mut row = json!({
                "product": store,
                "name": p["product"].as_str().unwrap_or("中转站"),
                "scope": "product", "kind": "relay", "app": "",
                "pending": true, "supported": true,
                "auto": cfg_auto[&store].as_bool().unwrap_or(false),
                "activity_on": true, "signed_today": false, "claimable": false,
                "account": p["account"].as_str().unwrap_or(""),
                "unit": p["unit"].as_str().unwrap_or("usd"),
                "base": p["source"]["url"].as_str().unwrap_or(""),
                "framework": p["source"]["framework"].as_str().unwrap_or(""),
                "today": chrono::Local::now().date_naive().to_string(),
            });
            if account_hidden(&st, &store, "") {
                row["hidden"] = json!(true);
            }
            items.push(row);
        }
    }
    let v = json!({
        "ok": true, "items": items,
        // 有几条「登录并领取」正在等（界面据此在那一行显示"等待登录"）
        "want": want_count(),
        "fetched_at": last["fetched_at"].as_f64().unwrap_or(0.0),
        "state": public_state(&st),
        "stale": true, "refreshing": true,
        "placeholder": last["items"].as_array().map(|a| a.is_empty()).unwrap_or(true),
    });
    if let Ok(mut g) = FALLBACK.lock() {
        *g = Some((now, v.clone()));
    }
    with_backend_error(v, last_error())
}

fn with_backend_error(mut cached: Value, error: Option<String>) -> Value {
    // 读缓存时卡片可能已改名、换绑或增删，旧身份不能沿用。
    if let Some(rows) = cached["items"].as_array_mut() {
        guard_trae_rows(rows);
    }
    cached["agenthub_error"] = json!(error);
    cached
}

/// 领取日志导出：把界面拼好的 CSV 落成文件，返回完整路径给界面标出来。
/// 以前走 WebView2 的匿名下载（blob + a.click），文件进了系统下载目录，
/// 界面只说一句「已导出 82 条」，她根本不知道文件在哪（2026-11-08 她报的）。
/// 现在后端来写：优先「下载」文件夹（USERPROFILE\Downloads），被重定向或写不进
/// 就退回驾驶舱数据目录——路径照实回报，是哪一个就说哪一个。
pub fn export_csv(csv: &str) -> Value {
    let name = format!("领取日志-{}.csv", chrono::Local::now().format("%Y-%m-%d"));
    // 带 BOM：Excel 打开中文不乱码
    let body = format!("\u{feff}{csv}");
    let home = std::env::var_os("USERPROFILE")
        .filter(|p| !p.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| registry::base_dir());
    let mut last_err = String::new();
    for dir in [home.join("Downloads"), registry::base_dir()] {
        if let Err(e) = fs::create_dir_all(&dir) {
            last_err = format!("{}（{}）", dir.display(), e);
            continue;
        }
        let p = dir.join(&name);
        // 同名就覆盖：文件名带日期，今天最新的一份永远是这一个，不用翻
        match fs::write(&p, &body) {
            Ok(_) => {
                return json!({
                    "ok": true,
                    "msg": format!("已导出到 {}", p.display()),
                    "path": p.to_string_lossy(),
                    "dir": dir.to_string_lossy(),
                })
            }
            Err(e) => last_err = format!("{}（{}）", p.display(), e),
        }
    }
    json!({ "ok": false, "msg": format!("导出失败：{last_err}") })
}

/// 卡片上那枚签到角标的数据：**只读缓存，不发网络请求**。
/// app id 与 agenthub 的 store 名不同名的情况（Trae 两边分别叫 traework-cn / trae-cn）
/// 走 `local_quota::store_for` 那一份真值，别在这里再抄一张映射表。
/// 缓存里没这家（不支持签到的产品）就回 Null，界面据此不画角标。
pub fn for_app(app_id: &str) -> Value {
    for_instance(&snapshot(), app_id, "")
}

pub fn for_instance(snap: &Value, app_id: &str, name: &str) -> Value {
    let store = match crate::local_quota::store_for(app_id) {
        Some(s) => s,
        None => return Value::Null,
    };
    let items = match snap["items"].as_array() {
        Some(a) => a,
        None => return Value::Null,
    };
    let has_accounts = items.iter().any(|x| x["product"] == store && x["scope"] == "account");
    let it = match items.iter().find(|x| x["product"].as_str() == Some(store)
        && (name.is_empty() || !has_accounts || (x["scope"] == "account" && x["account"] == name))) {
        Some(x) => x,
        None => return Value::Null,
    };
    if store == "trae-cn" && !name.is_empty() && it["scope"] != "account"
        && it["ledger_account"].as_str() != Some(name)
    {
        return Value::Null;
    }
    if it["pending"].as_bool() == Some(true) {
        return Value::Null;
    }
    // 隐藏的号不画签到角标：首页/卡片上不该再露出它的签到状态
    if it["hidden"].as_bool() == Some(true) || it["all_hidden"].as_bool() == Some(true) {
        return Value::Null;
    }
    if it.get("error").is_some() {
        return json!({ "state": "error", "msg": it["error"] });
    }
    json!({
        // 可领要排在"已领"前面：旅行猫跨天领时两个字段会同时为真——今天领过昨晚那趟
        // （signed_today=true），眼前这趟又到了（claimable=true）；先判 done 会把
        // 待领的盖成已完成（2026-10-25 漏领 5 积分那次）。其余各家 claimable 与
        // signed_today 互斥，这个换序只影响旅行猫。
        "state": if it["claimable"].as_bool() == Some(true) { "claimable" }
            else if it["signed_today"].as_bool() == Some(true) { "done" }
            // 这次没读到（空列表 / 没拿到设备令牌）：卡片角标要写"没读到"，
            // 不能落到下面的 unknown——那是"厂商没给"，跟"我们没问出来"是两件事
            else if it["unreadable"].as_bool() == Some(true) { "unreadable" }
            // 这台机器还没登录那个号：卡片角标写「未登录」，不是「状态未知」（后者像读失败了）
            else if it["need_login"].as_bool() == Some(true) { "unlogged" }
            else if it["activity_on"].as_bool() == Some(false) { "off" }
            else { "unknown" },
        "reward": it["reward"], "streak": it["streak"],
        "auto": it["auto"], "name": it["name"],
    })
}

/// "10:05" → 605。解不开就退回默认 600，别让一个填错的提醒时间把提醒整个关掉。
pub fn hhmm_to_min(s: &str) -> u32 {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() == 2 {
        if let (Ok(h), Ok(m)) = (parts[0].trim().parse::<u32>(), parts[1].trim().parse::<u32>()) {
            if h < 24 && m < 60 {
                return h * 60 + m;
            }
        }
    }
    600
}

/// 今天该不该弹这条提醒：到点了、今天还没弹过。
pub fn remind_due(now_min: u32, at_min: u32, already_today: bool) -> bool {
    !already_today && now_min >= at_min
}

/// 后台每轮自动取数之后调一次。领取要总开关 + 逐家开；提醒是只读的，默认就开着。
pub fn tick(app: &tauri::AppHandle) {
    // 成长计划新任务是在 refresh 里检出的：这里把待发的系统通知补发出去。
    flush_growth_os(app);
    let st = settings::get();
    let c = &st["checkin"];
    let auto_on = c["enabled"].as_bool().unwrap_or(false);
    let remind_on = c["remind"].as_bool().unwrap_or(true);
    if !auto_on && !remind_on {
        return;
    }
    let v = view();
    let items = match v["items"].as_array() {
        Some(a) => a.clone(),
        None => return,
    };
    let first = match items.first() {
        Some(x) => x,
        None => return,
    };
    let today = first["today"].as_str().unwrap_or("").to_string();
    use chrono::Timelike;
    let now = chrono::Local::now();
    if today != now.date_naive().to_string() { return; }
    let now_min = now.hour() * 60 + now.minute();
    let mut state = load_state();

    if let Some((from, to)) = settings::checkin_window(c).filter(|_| auto_on) {
        // 按账号各存登录态的那几家（qoder 系 / WorkBuddy 系）：每个号各有各的当日名额。
        // 只走产品级那一行的话，自动签到永远只落在"当前登着的那个号"头上——
        // 她 2026-11-08："登录了哪个 WorkBuddy AI的账号，读取哪个积分到了，
        // 另一个根本读取不了"。名下有账号行的就账号行各领各的，产品行不再重复。
        let acct_stores: Vec<&str> = items
            .iter()
            .filter(|it| {
                it["scope"].as_str() == Some("account")
                    // 隐藏的号不算"这家有账号行"：它不参与领取，产品行也别为它让位
                    && it["hidden"].as_bool() != Some(true)
                    && it["product"]
                        .as_str()
                        .map(|s| per_account(s))
                        .unwrap_or(false)
                    && !it["account"].as_str().unwrap_or("").is_empty()
            })
            .filter_map(|it| it["product"].as_str())
            .collect();
        // 被隐藏的账号卡清单：产品行领的是"本机现在登着的那个号"，那个号被隐藏了，
        // 这一行也不该再替它签（否则藏起来的号照样天天被领一份）。
        let hidden_accts: Vec<(String, String)> = items
            .iter()
            .filter(|it| {
                it["scope"].as_str() == Some("account") && it["hidden"].as_bool() == Some(true)
            })
            .filter_map(|it| {
                Some((
                    it["product"].as_str()?.to_string(),
                    it["account"].as_str()?.to_string(),
                ))
            })
            .collect();
        // (键, 产品, 账号, 最后一次败因)：失败计数与「停止重试」在循环后一次落盘
        let mut failures: Vec<(String, String, String, String)> = Vec::new();
        let mut succeeded: Vec<String> = Vec::new();
        for it in &items {
            let store = match it["product"].as_str() {
                Some(s) => s,
                None => continue,
            };
            let scope = it["scope"].as_str().unwrap_or("product");
            // 隐藏的行：不查、不领；名下账号卡全藏的产品行同理
            if it["hidden"].as_bool() == Some(true) || it["all_hidden"].as_bool() == Some(true) {
                continue;
            }
            if scope != "account" {
                let cur = it["ledger_account"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or_else(|| it["account"].as_str().filter(|s| !s.is_empty()))
                    .unwrap_or("");
                if !cur.is_empty()
                    && hidden_accts.iter().any(|(s, n)| s == store && n == cur)
                {
                    continue;
                }
            }
            let per_acct_row = acct_stores.contains(&store);
            if scope != "account" && per_acct_row {
                // 名下有账号行时让位——但仅当当前登录号自己就有账号行（有它自己的登录包）。
                // 当前登录的那个号还没存登录包时，产品级那一行仍是它唯一的自动通道，
                // 关掉它等于这个号永远没人领。
                let cur = it["ledger_account"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| it["account"].as_str().unwrap_or(""));
                let covered = !cur.is_empty()
                    && items.iter().any(|a| {
                        a["product"].as_str() == Some(store)
                            && a["scope"].as_str() == Some("account")
                            && a["account"].as_str() == Some(cur)
                            && a["shared"].as_bool() != Some(true)
                            && a["unreadable"].as_bool() != Some(true)
                    });
                if covered {
                    continue;
                }
            }
            if scope == "account" && !per_acct_row {
                // 整机一份登录态的家（Trae CN / MiniMax…）挂出来的账号行只是"切到该号"的入口，
                // 不是各存各的名额——自动领仍走产品级那一行
                continue;
            }
            let account = if scope == "account" { it["account"].as_str().unwrap_or("") } else { "" };
            let ledger_name = if store == "trae-cn" && account.is_empty() {
                it["ledger_account"].as_str().unwrap_or("")
            } else {
                account
            };
            let done_key = if ledger_name.is_empty() {
                store.to_string()
            } else {
                format!("{store}@{ledger_name}")
            };
            let already = state["done"][&done_key].as_str() == Some(today.as_str());
            let clock = chrono::Local::now();
            if clock.date_naive() != now.date_naive() { break; }
            if it["today"].as_str() != Some(today.as_str()) { continue; }
            if !should_run(
                true,
                c["auto"][store].as_bool().unwrap_or(false),
                it,
                clock.hour() * 60 + clock.minute(),
                from,
                to,
                already,
            ) {
                continue;
            }
            let fail_key = auto_fail_key(store, ledger_name, &today);
            if !auto_fail_left(&state, &fail_key) {
                continue;
            }
            let app_id = it["app"].as_str().unwrap_or("");
            let r = if account.is_empty() {
                claim_with_source(store, None, "auto")
            } else {
                claim_with_source(store, Some((app_id, account)), "auto")
            };
            let x = &r["result"];
            if claim_failed(x) {
                let why = x["error"]
                    .as_str()
                    .or(x["message"].as_str())
                    .unwrap_or("厂商没回原因")
                    .to_string();
                failures.push((fail_key, store.to_string(), ledger_name.to_string(), why));
            } else {
                succeeded.push(fail_key);
            }
        }
        if !failures.is_empty() || !succeeded.is_empty() {
            let mut stops: Vec<String> = Vec::new();
            {
                let _guard = LEDGER_WRITE.lock().unwrap();
                let mut st = load_state();
                for key in &succeeded {
                    clear_auto_fail(&mut st, key);
                }
                let mut log = st["log"].as_array().cloned().unwrap_or_default();
                for (key, store, account, why) in &failures {
                    let n = bump_auto_fail(&mut st, key, &today);
                    if n != AUTO_FAIL_LIMIT {
                        continue;
                    }
                    // 到顶了：日志里留一条「停止重试」，把败因和出路说清
                    let label = CATALOG
                        .iter()
                        .find(|(k, _)| *k == store.as_str())
                        .map(|(_, n)| *n)
                        .unwrap_or(store.as_str());
                    let who = if account.is_empty() {
                        label.to_string()
                    } else {
                        format!("{label} · {account}")
                    };
                    let msg = format!(
                        "自动签到连试 {AUTO_FAIL_LIMIT} 次都没领成，今天不再自动重试；\
                         最后一次败在：{why}。想领的话手动点这一行的按钮，或去客户端自己签一次"
                    );
                    log.push(json!({
                        "at": today, "at_time": now_hms(), "store": store,
                        "account": account, "source": "auto-stop", "message": msg,
                    }));
                    stops.push(format!("「{who}」自动签到已停止重试：{why}"));
                }
                if log.len() > 2000 {
                    log.drain(0..log.len() - 2000);
                }
                st["log"] = json!(log);
                save_state(&st);
            }
            for m in stops {
                // 收手这件事要当场说一声：她可能正把窗口收在托盘里
                let _ = app.notification().builder().title("Agent 驾驶舱").body(m).show();
            }
        }
        state = load_state();
    }

    // 到点提醒：把"今天还有几家没领"报一次，一天只报一次，不催第二遍
    if !remind_on || today.is_empty() {
        return;
    }
    let at = hhmm_to_min(c["remind_at"].as_str().unwrap_or("10:05"));
    if !remind_due(now_min, at, state["reminded"].as_str() == Some(today.as_str())) {
        return;
    }
    let mute = &c["remind_mute"];
    let pending: Vec<String> = items
        .iter()
        .filter(|it| {
            // 隐藏的号不催：她 2026-11-12 把它们藏起来，正是为了不再被"今天还没领"点一次
            it["hidden"].as_bool() != Some(true)
                && it["all_hidden"].as_bool() != Some(true)
                && it["claimable"].as_bool().unwrap_or(false)
                && !mute.get(it["product"].as_str().unwrap_or("")).and_then(|v| v.as_bool()).unwrap_or(false)
        })
        .map(|it| {
            let n = it["name"].as_str().unwrap_or("");
            match it["reward"].as_u64() {
                Some(v) => format!("{}（{}）", if n.is_empty() { "?" } else { n }, v),
                None => n.to_string(),
            }
        })
        .collect();
    // 不管有没有可领的，今天都算"报过"了：没可领的更不该晚上再弹一次
    {
        let _guard = LEDGER_WRITE.lock().unwrap();
        let mut latest = load_state();
        latest["reminded"] = json!(today);
        save_state(&latest);
    }
    if pending.is_empty() {
        return;
    }
    let body = format!("今日签到提醒：{}。", pending.join("、"));
    let _ = app
        .notification()
        .builder()
        .title("Agent 驾驶舱")
        .body(body)
        .show();
}

#[cfg(test)]
mod tests {
    #[test]
    fn trae_status_never_assigns_a_different_login_to_the_only_card() {
        let cards = [json!({"name":"A","quota_user_id":"1"})];
        let status = json!({"product":"trae-cn","scope":"product","user_id":"2",
            "claimable":true,"reward":100,"signed_today":true});
        let mut foreign = status.clone();
        guard_trae_status(&mut foreign, &cards);
        assert_eq!(foreign["claimable"], false);
        assert!(foreign["reward"].is_null() && foreign["signed_today"].is_null());
        let mut own = status.clone();
        own["user_id"] = json!("1");
        guard_trae_status(&mut own, &cards);
        assert_eq!(own["ledger_account"], "A");
        assert_eq!(own["claimable"], true);
        let mut named = status;
        named["scope"] = json!("account");
        named["account"] = json!("A");
        guard_trae_status(&mut named, &cards);
        assert_eq!(named["unreadable"], true);
        assert_eq!(named["claimable"], false);
        assert_eq!(trae_owner(&cards, ""), None);
        assert_eq!(trae_owner(&[cards[0].clone(), cards[0].clone()], "1"), None);
        let mut parent = own;
        guard_trae_status(&mut parent, &[cards[0].clone(), json!({"name":"B","quota_user_id":"2"})]);
        assert_eq!(parent["claimable"], false);
        assert_eq!(parent["auto"], true); // 产品行仍提供关闭自动签到的开关
    }

    #[test]
    fn hidden_trae_product_is_not_logged_and_stale_badges_stay_with_the_owner() {
        let mut state = json!({"done":{}, "pending":{}, "log":[]});
        let mut row = json!({"product":"trae-cn", "scope":"product", "account":"A",
            "ledger_account":"A", "signed_today":true, "today":"2026-12-03", "all_hidden":true});
        record_external_signins(&json!([row]), &mut state);
        assert_eq!(state["log"], json!([]));
        row["all_hidden"] = json!(false);
        let snap = json!({"items":[row]});
        assert_eq!(for_instance(&snap, "traework-cn", "A")["state"], "done");
        assert!(for_instance(&snap, "traework-cn", "B").is_null());
    }

    #[test]
    fn hiding_the_only_identified_card_excludes_its_product() {
        let mut items = json!([{"scope":"product","product":"workbuddy","ledger_account":"A","app":"workbuddy"}]);
        assert!(mark_hidden(&mut items, "workbuddy", "A", true));
        sync_all_hidden(&mut items);
        assert_eq!(items[0]["all_hidden"], true);
        assert!(mark_hidden(&mut items, "workbuddy", "A", false));
        sync_all_hidden(&mut items);
        assert_ne!(items[0]["all_hidden"], true);
    }

    #[test]
    fn backend_error_overlays_cached_rows_and_clears_after_recovery() {
        let previous = json!({"ok": true, "items": [{"product": "qoder"}]});
        let failed = with_backend_error(previous.clone(), Some("offline".into()));
        assert_eq!(failed["items"], previous["items"]);
        assert_eq!(failed["agenthub_error"], "offline");
        let recovered = with_backend_error(failed, None);
        assert!(recovered["agenthub_error"].is_null());
    }
    /// 没装的产品和它名下的账号行都不该出现在签到页。
    #[test]
    fn hidden_products_and_their_account_rows_are_filtered() {
        use super::*;
        let items = json!([
            {"product":"workbuddy","scope":"product"},
            {"product":"workbuddy","scope":"account","parent":"workbuddy"},
            {"product":"qoder-cn","scope":"product"},
            {"product":"qoder-cn","scope":"account","parent":"qoder-cn"}
        ])
        .as_array()
        .unwrap()
        .clone();
        let out = filter_items(items, &|s| s == "workbuddy");
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|x| x["product"] == "workbuddy"));
    }

    /// 三处隐藏隔离（她 2026-12-01）：签到隐藏只写 checkin.json 的 hidden_accounts，
    /// 与账号卡记录（registry 的 `hidden`）互不相干——在签到页藏一个号，
    /// 账号库页那张卡仍要摆得出来（她那次就是这么丢的：实例还要用，却被签到隐藏带着藏了）。
    #[test]
    fn checkin_hidden_uses_its_own_list_not_the_card_record() {
        use super::*;
        let mut st = json!({ "hidden_accounts": [] });
        assert!(set_hidden_key(&mut st, "qoder", "A", true), "第一次藏要有变化");
        assert!(account_hidden(&st, "qoder", "A"));
        assert!(!account_hidden(&st, "qoder", "B"));
        assert!(!account_hidden(&st, "workbuddy-intl", "A"), "store 不同不算同一个号");
        assert!(!set_hidden_key(&mut st, "qoder", "A", true), "重复藏不该有变化");
        assert_eq!(st["hidden_accounts"].as_array().unwrap().len(), 1);
        assert!(set_hidden_key(&mut st, "qoder", "A", false));
        assert!(!account_hidden(&st, "qoder", "A"));
        assert!(hidden_list(&st).is_empty());
        // 老状态文件没这个键时按空清单读，不 panic
        assert!(!account_hidden(&json!({}), "qoder", "A"));
        // 账号名里带分隔符也不会串号（\x1f 是控制字符，正常名字里不会有）
        assert!(set_hidden_key(&mut st, "qoder", "A\x1fB", true));
        assert!(account_hidden(&st, "qoder", "A\x1fB"));
        assert!(!account_hidden(&st, "qoder", "A"));
    }

    /// 隐藏一个账号：标记落在它自己那一行、状态清空；两个号都藏了，产品行标 all_hidden；
    /// 恢复要把标记摘掉并写回"查询中"，别让人看见隐藏前的旧状态。
    #[test]
    fn hiding_an_account_marks_the_row_and_the_product() {
        use super::*;
        let mut items = json!([
            {"product": "workbuddy-intl", "scope": "product", "account": "A"},
            {"product": "workbuddy-intl", "scope": "account", "account": "A", "claimable": true},
            {"product": "workbuddy-intl", "scope": "account", "account": "B"}
        ]);
        let kids = |v: &Value| v.as_array().unwrap()[1..].to_vec();
        assert!(!all_accounts_hidden(&kids(&items)));

        assert!(mark_hidden(&mut items, "workbuddy-intl", "A", true));
        sync_all_hidden(&mut items);
        assert_eq!(items[1]["hidden"], json!(true));
        assert_eq!(items[1]["claimable"], json!(false), "藏起来的号不该还挂着可领");
        assert!(items[0].get("all_hidden").is_none(), "还剩一个号没藏，产品行照旧");

        assert!(mark_hidden(&mut items, "workbuddy-intl", "B", true));
        sync_all_hidden(&mut items);
        assert_eq!(items[0]["all_hidden"], json!(true), "两个号都藏了就得把整家标出来");
        assert!(all_accounts_hidden(&kids(&items)));

        assert!(mark_hidden(&mut items, "workbuddy-intl", "A", false));
        sync_all_hidden(&mut items);
        assert!(items[1].get("hidden").is_none(), "恢复要真的摘掉标记");
        assert!(items[0].get("all_hidden").is_none());
        assert_eq!(items[1]["pending"], json!(true), "恢复后先写查询中，不沿用旧状态");

        assert!(!mark_hidden(&mut items, "qoder-cn", "nope", true), "找不到的号不能算改成功");

        // 整机一份登录态的产品（shared 占位行）不参与"全隐藏"判定：藏了它也不该让产品行停下
        let shared = vec![json!({"scope": "account", "shared": true, "hidden": true})];
        assert!(!all_accounts_hidden(&shared));
    }

    /// 卡隐藏与签到隐藏分两份清单：恢复卡只动 hidden_by_card，
    /// 用户在签到页自己藏的那条（hidden_accounts）必须原样保留。
    #[test]
    fn card_restore_keeps_the_users_own_checkin_hidden() {
        use super::*;
        let mut st = json!({ "hidden_accounts": [], "hidden_by_card": [] });
        // 用户先在签到页藏
        assert!(set_hidden_key(&mut st, "qoder", "A", true));
        // 卡再藏（联动写卡那份）
        assert!(set_card_hidden_key(&mut st, "qoder", "A", true));
        assert!(account_hidden(&st, "qoder", "A"));
        // 恢复卡：只删卡那份
        assert!(set_card_hidden_key(&mut st, "qoder", "A", false));
        assert!(account_hidden(&st, "qoder", "A"), "用户自己的签到隐藏还在");
        assert_eq!(hidden_list(&st), vec!["qoder\x1fA".to_string()]);
        assert!(card_hidden_list(&st).is_empty());
        // 用户再恢复签到，才真正放回来
        assert!(set_hidden_key(&mut st, "qoder", "A", false));
        assert!(!account_hidden(&st, "qoder", "A"));
    }

    /// 改名要把两份隐藏清单的键一起迁过去，否则隐藏号改名后签到行复活、
    /// 新建的同名号又被旧键静默隐藏。
    #[test]
    fn rename_moves_both_hidden_lists() {
        use super::*;
        let mut st = json!({
            "hidden_accounts": ["qoder\x1f旧名"],
            "hidden_by_card": ["qoder\x1f旧名", "workbuddy\x1f别的号"],
        });
        rename_hidden_keys(&mut st, "qoder", "旧名", "新名");
        assert!(account_hidden(&st, "qoder", "新名"));
        assert!(!account_hidden(&st, "qoder", "旧名"));
        assert!(account_hidden(&st, "workbuddy", "别的号"), "别家的键不受影响");
    }

    /// 刷新取锁后按清单补标记：清单里有的补隐藏，清单里没有却还挂着隐藏的摘掉。
    #[test]
    fn reconcile_marks_follow_the_persisted_lists() {
        use super::*;
        let st = json!({ "hidden_accounts": ["qoder\x1fA"], "hidden_by_card": ["qoder\x1fB"] });
        let mut items = json!([
            {"product": "qoder", "scope": "product"},
            {"product": "qoder", "scope": "account", "account": "A"},
            {"product": "qoder", "scope": "account", "account": "B"},
            {"product": "qoder", "scope": "account", "account": "C", "hidden": true},
        ]);
        reconcile_hidden_marks(&mut items, &st);
        assert_eq!(items[1]["hidden"], json!(true));
        assert_eq!(items[2]["hidden"], json!(true));
        assert!(items[3].get("hidden").is_none(), "清单里没有的隐藏标记要摘掉");
        assert!(items[0].get("all_hidden").is_none(), "C 摘掉隐藏后名下还有可见号，不算全隐藏");
    }

    /// 「没找到登录态 <路径>」是"还没登录"，不该画成红字报错；真错误不能被这条吞掉。
    #[test]
    fn missing_login_becomes_a_state_not_an_error() {
        use super::*;
        let mut items = json!([
            {"product": "workbuddy-intl", "scope": "product",
             "error": "没找到登录态 C:\\Users\\x\\AppData\\Local\\CodeBuddyExtension\\Data\\Public\\auth\\workbuddy-desktop-ai.info（该版本可能没在这台机器登录过）"},
            {"product": "qoder-cn", "scope": "product", "error": "接口 500"},
            {"product": "minimax", "scope": "product", "error": "没找到可领的活动"}
        ]);
        soften_missing_login(&mut items);
        assert!(items[0].get("error").is_none(), "没登录不该继续按错误报");
        assert_eq!(items[0]["need_login"], json!(true));
        assert_eq!(items[0]["claimable"], json!(false));
        assert!(
            items[0]["note"].as_str().unwrap_or("").contains("登录态"),
            "原来找的路径要留在说明里，别彻底丢掉"
        );
        assert_eq!(items[1]["error"], json!("接口 500"), "真错误不能被吞");
        assert_eq!(items[2]["error"], json!("没找到可领的活动"), "「没找到活动」跟登录无关");
        assert!(!is_missing_login("登录态读坏了：解不开"));
    }

    /// 占位行也不能把本机没装的产品全铺出来。
    #[test]
    fn catalog_placeholders_follow_visibility() {
        use super::*;
        let rows = catalog_items_for(&|s| {
            matches!(s, "workbuddy" | "workbuddy-activity" | "workbuddy-travel")
        });
        let names: Vec<&str> = rows.iter().filter_map(|x| x["product"].as_str()).collect();
        assert_eq!(names, vec!["workbuddy", "workbuddy-activity", "workbuddy-travel"]);
    }

    #[test]
    fn workbuddy_rename_keeps_each_accounts_history_and_pending() {
        use super::*;
        let mut st = json!({"done":{"workbuddy-intl@old@example.com":"2026-11-04","workbuddy-intl@previous":"2026-11-03"},
            "pending":{"workbuddy-intl@old@example.com|2026-11-04":{"today":"2026-11-04","label":"WorkBuddy AI · old@example.com"}},
            "log":[{"store":"workbuddy-intl","account":"old@example.com","message":"已活跃"}],"arrived":[]});
        rename_ledger_account(&mut st, "workbuddy-intl", "old@example.com", "Friendly Name");
        assert_eq!(st["done"]["workbuddy-intl@Friendly Name"], "2026-11-04");
        assert_eq!(st["done"]["workbuddy-intl@previous"], "2026-11-03");
        assert!(st["done"].get("workbuddy-intl@old@example.com").is_none());
        assert_eq!(st["pending"]["workbuddy-intl@Friendly Name|2026-11-04"]["label"], "WorkBuddy AI · Friendly Name");
        assert_eq!(st["log"][0]["account"], "Friendly Name");
    }

    #[test]
    fn workbuddy_legacy_duplicate_arrival_has_one_owner() {
        use super::*;
        let mut st = json!({"pending":{"workbuddy-intl|2026-11-04":{"today":"2026-11-04"},
            "workbuddy-intl@new|2026-11-04":{"today":"2026-11-04"}},
            "log":[{"store":"workbuddy-intl","account":"","at":"2026-11-04","message":"「WorkBuddy AI」2026-11-04 07:28:31 到账的 30 积分"},
                {"store":"workbuddy-intl","account":"new","at":"2026-11-04","message":"「WorkBuddy AI · new」2026-11-04 07:28:31 到账的 30 积分"},
                {"store":"workbuddy-intl","account":"previous","at":"2026-11-04","message":"「WorkBuddy AI · previous」2026-11-04 01:13:44 到账的 30 积分"}],"arrived":[]});
        normalize_legacy_workbuddy(&mut st);
        assert_eq!(st["log"].as_array().unwrap().len(), 2);
        assert_eq!(st["pending"].as_object().unwrap().len(), 0);
        assert!(st["unassigned_pending"].get("workbuddy-intl|2026-11-04").is_some());
        assert!(st["unassigned_pending"].get("workbuddy-intl@new|2026-11-04").is_some());
        let before = st.clone();
        normalize_legacy_workbuddy(&mut st);
        assert_eq!(before, st);
    }

    #[test]
    fn workbuddy_intl_new_checkin_is_not_forced_read_only() {
        use super::*;
        let rows = vec![json!({"product":"workbuddy-intl","scope":"product",
            "auto":true,"claimable":true,"activity_on":true,"signed_today":false,"reward":25})];
        let out = filter_items(rows, &|s| s == "workbuddy-intl");
        assert_eq!(out[0]["claimable"], true);
        assert_eq!(out[0]["auto"], true);
    }

    #[test]
    fn workbuddy_intl_external_signin_records_today_credit() {
        use super::*;
        let mut st = json!({"done": {}, "pending": {}, "log": []});
        record_external_signins(&json!([
            {"product":"workbuddy-intl","account":"nick","ledger_account":"Card","today":"2026-12-17",
             "signed_today":true,"claimable":false,"reward":25,"today_credit":75,"unit":"积分"}
        ]), &mut st);
        assert_eq!(st["done"]["workbuddy-intl@Card"], "2026-12-17");
        assert_eq!(st["log"][0]["credit"], json!(75.0));
        assert_eq!(st["log"][0]["account"], "Card");
        assert_eq!(st["log"][0]["source"], "external");
        assert_eq!(st["log"][0]["message"], "官方客户端已签到");
    }

    use super::*;

    fn item(auto: bool, claimable: bool, active: bool) -> Value {
        json!({ "auto": auto, "claimable": claimable, "activity_on": active })
    }

    /// 六道闸门少一道都会变成"没让她开她却自己签了"，所以每条单独钉
    #[test]
    fn auto_claim_needs_every_gate_open() {
        let ok = item(true, true, true);
        assert!(should_run(true, true, &ok, 9, 6, 12, false));
        assert!(!should_run(false, true, &ok, 9, 6, 12, false), "总开关关着不能跑");
        assert!(!should_run(true, false, &ok, 9, 6, 12, false), "这家没单独开不能跑");
        assert!(!should_run(true, true, &item(false, true, true), 9, 6, 12, false),
                "厂商要验证码/只能网页点的不能自动");
        assert!(!should_run(true, true, &item(true, false, true), 9, 6, 12, false),
                "今天没得领不能跑");
        assert!(!should_run(true, true, &item(true, true, false), 9, 6, 12, false),
                "活动没开不能跑");
        assert!(!should_run(true, true, &ok, 9, 6, 12, true), "今天已经跑过不能再跑");
        assert!(!should_run(true, true, &ok, 5, 6, 12, false), "窗口之前不跑");
        assert!(!should_run(true, true, &ok, 13, 6, 12, false), "窗口之后不跑");
    }

    #[test]
    fn minute_window_preserves_legacy_hours_and_rejects_invalid_bounds() {
        use crate::settings::checkin_window;
        assert_eq!(checkin_window(&json!({"window_start":6,"window_end":12})), Some((360,720)));
        let (from,to) = checkin_window(&json!({"window_start":15,"window_end":30})).unwrap();
        assert_eq!((from,to), (930,1440));
        let yes = item(true,true,true);
        for (time, expected) in [(902,false),(929,false),(930,true),(1439,true),(1440,false)] {
            assert_eq!(should_run(true,true,&yes,time,from,to,false),expected);
        }
        assert_eq!(checkin_window(&json!({"window_minutes":[0,1]})), Some((0,1)));
        for window in [json!([40,40]),json!([50,40]),json!([10,1441]),json!([0]),json!(null)] {
            assert_eq!(checkin_window(&json!({"window_minutes":window})), None);
        }
    }

    /// 旅行猫跨天领：领完昨晚那趟，回包 next_action=depart 说明还欠一次派出，
    /// 不能记 done（记了当天自动领就被钉死）；领完最后一趟（next_action=done）才记
    #[test]
    fn travel_claim_with_more_steps_does_not_mark_done() {
        assert!(marks_done(true, false, true, Some("done")));
        assert!(marks_done(true, false, true, None), "其余几家没有 next_action，行为不变");
        assert!(!marks_done(true, false, true, Some("depart")));
        assert!(!marks_done(false, false, true, Some("done")), "没领到不记");
        assert!(!marks_done(true, false, false, Some("done")), "读不到今天日期不记");
    }

    /// 真机：整条 refresh() 跑一遍（含按账号展开），把结果打出来。
    /// 跑：cargo test -- --ignored --nocapture refresh_real
    #[test]
    #[ignore]
    fn refresh_real_machine() {
        crate::secrets::load();
        let v = refresh();
        println!("ok={:?} err={:?}", v["ok"], v["msg"]);
        if let Some(a) = v["items"].as_array() {
            for x in a {
                println!(
                    "  {:<20} scope={:<8} account={:<20} signed={:?} claimable={:?} err={:?}",
                    x["product"].as_str().unwrap_or("?"),
                    x["scope"].as_str().unwrap_or("-"),
                    x["account"].as_str().unwrap_or("-"),
                    x["signed_today"], x["claimable"],
                    x["error"].as_str().map(|s| s.chars().take(40).collect::<String>()),
                );
            }
        }
    }

    /// 按账号查失败也要留一行：「这次没读到」不是一个消失的账号
    #[test]
    fn failed_account_query_still_yields_a_row() {
        let row = account_row_unreadable("qoder-cn", "qoder-cn", "账号2", "unrecognized arguments");
        assert_eq!(row["scope"], "account");
        assert_eq!(row["account"], "账号2");
        assert_eq!(row["unreadable"], true);
        assert!(row["note"].as_str().unwrap().contains("unrecognized arguments"));
    }

    /// 提醒时间解析：填错要退回默认，不能把提醒整个关掉
    #[test]
    fn remind_time_parses_and_falls_back() {
        assert_eq!(hhmm_to_min("10:05"), 605);
        assert_eq!(hhmm_to_min("0:00"), 0);
        assert_eq!(hhmm_to_min("23:59"), 1439);
        assert_eq!(hhmm_to_min("乱填"), 600);
        assert_eq!(hhmm_to_min("25:00"), 600);
        assert_eq!(hhmm_to_min("10:75"), 600);
        assert!(remind_due(605, 600, false), "到点且今天没弹过");
        assert!(!remind_due(599, 600, false), "没到点");
        assert!(!remind_due(900, 600, true), "今天已经弹过就不再弹");
    }

    #[test]
    fn external_hit_dedupes_by_day_and_account() {
        let st = json!({"log": [
            {"at": "2026-11-04", "store": "qoder-cn", "account": "", "claimed": true},
            {"at": "2026-11-03", "store": "qoder-cn", "account": "", "source": "external"}
        ]});
        assert!(log_hit_today(&st, "qoder-cn", "", "2026-11-04"));
        assert!(log_hit_today(&st, "qoder-cn", "", "2026-11-03"));
        assert!(!log_hit_today(&st, "qoder-cn", "", "2026-11-02"));
        assert!(!log_hit_today(&st, "qoder", "", "2026-11-04"));
    }

    #[test]
    fn backfill_recovers_old_rows_from_real_sources_only() {
        let mut st = json!({
            "done": {}, "pending": {}, "unassigned_pending": {}, "arrived": [],
            "log": [
                {"at": "2026-10-30", "store": "workbuddy-intl", "account": "", "settling": true,
                 "message": "「WorkBuddy AI」2026-10-30 07:10:38 到账的 30 积分，按次日结算惯例推测属于 2026-10-29 的活跃；厂商未提供归属日期"},
                {"at": "2026-10-29", "store": "workbuddy-intl", "account": "", "settling": true,
                 "message": "今天的对话已完成（6114 token，hy3），今天的积分尚待到账；最近一笔于 2026-10-29 07:52:43 到账，按次日结算惯例推测属于 2026-10-28 的活跃。"},
                {"at": "2026-11-05", "store": "workbuddy-intl", "account": "Gerald", "settling": true,
                 "message": "今天的对话已完成（6108 token，hy3），今天的积分尚待到账"},
                {"at": "2026-10-13", "store": "qoder-cn", "account": "", "claimed": true, "message": "领取成功"},
                {"at": "2026-11-06", "at_time": "20:21:11", "store": "qoder-cn", "account": "", "claimed": true, "message": "CLAIMED"}
            ]
        });
        st["pending"]["workbuddy-intl@Gerald|2026-11-05"] =
            json!({"since": 1793848074.08, "today": "2026-11-05"});
        st["arrived"] = json!([{"store": "qoder-cn", "account": "", "log_date": "2026-10-13", "at": 1791855600.0}]);
        backfill_log_times(&mut st);
        // ① 厂商时间戳嵌在消息里的，精确到秒
        assert_eq!(st["log"][0]["at_time"], "07:10:38");
        // 「最近一笔于 …」里的时间戳是上一笔的，不是这一条的，不认
        assert!(st["log"][1]["at_time"].is_null());
        // ② pending.since（具体几点随时区，只看形状）
        let t = st["log"][2]["at_time"].as_str().unwrap_or("");
        assert!(t.len() == 8 && t.as_bytes()[2] == b':' && t.as_bytes()[5] == b':', "实际 {t:?}");
        // ③ arrived.at
        let t = st["log"][3]["at_time"].as_str().unwrap_or("");
        assert!(t.len() == 8 && t.as_bytes()[2] == b':' && t.as_bytes()[5] == b':', "实际 {t:?}");
        // 已有 at_time 的新条目不动
        assert_eq!(st["log"][4]["at_time"], "20:21:11");
    }

    #[test]
    fn external_signins_recorded_once_and_skip_cockpit_owned_days() {
        // 同一天同一个号只记一笔（产品行 + 账号行报到同一个号时去重）
        let mut st = json!({"done": {}, "pending": {}, "log": []});
        record_external_signins(&json!([
            {"product": "qoder-cn", "account": "", "today": "2026-11-04", "signed_today": true},
            {"product": "qoder-cn", "account": "", "today": "2026-11-04", "signed_today": true},
            {"product": "workbuddy-intl", "account": "Gerald", "today": "2026-11-04",
             "signed_today": true, "mode": "activity", "bonus_entries":[]}
        ]), &mut st);
        assert_eq!(st["log"].as_array().unwrap().len(), 2);
        assert_eq!(st["log"][0]["source"], "external");
        // 新条目要带精确时刻（at 只有日期）；老条目没这栏，界面回落成只显示日期
        let t = st["log"][0]["at_time"].as_str().unwrap_or("");
        assert!(t.len() == 8 && t.as_bytes()[2] == b':' && t.as_bytes()[5] == b':',
            "at_time 该是 HH:MM:SS，实际是 {t:?}");
        assert_eq!(st["done"]["qoder-cn"], "2026-11-04");
        assert_eq!(st["done"]["workbuddy-intl@Gerald"], "2026-11-04");
        // 驾驶舱自己领过的（日志有 claimed）不再记外部
        let mut st2 = json!({"done": {}, "pending": {}, "log": [
            {"at": "2026-11-04", "store": "qoder-cn", "account": "", "claimed": true}]});
        record_external_signins(&json!([
            {"product": "qoder-cn", "account": "", "today": "2026-11-04", "signed_today": true}
        ]), &mut st2);
        assert_eq!(st2["log"].as_array().unwrap().len(), 1);
        // 驾驶舱在等到账的（pending，含 WorkBuddy AI 的 key|today 键）也不记
        let mut st3 = json!({"done": {}, "pending": {
            "workbuddy-intl@Gerald|2026-11-04": {"since": 1}}, "log": []});
        record_external_signins(&json!([
            {"product": "workbuddy-intl", "account": "Gerald", "today": "2026-11-04",
             "signed_today": true}
        ]), &mut st3);
        assert_eq!(st3["log"].as_array().unwrap().len(), 0);
        // 旅行猫不看 signed_today，只认服务端 daily_limit_reached；没给这个字段就不记
        let mut st4 = json!({"done": {}, "pending": {}, "log": []});
        record_external_signins(&json!([
            {"product": "workbuddy-travel", "account": "", "today": "2026-11-04",
             "signed_today": true, "mode": "travel", "travel_state": "traveling"}
        ]), &mut st4);
        assert_eq!(st4["log"].as_array().unwrap().len(), 0);
    }

    /// 她 2026-12-14 问：「我今天自己派出去，为什么没有检测并记录在日志内」——
    /// 猫在客户端派出去，驾驶舱只有读状态这一条路能看见，日志必须留痕，
    /// 但 done 一个字都不能写（写了自动领当天就哑火，猫到点那 10 分白丢）。
    #[test]
    fn travel_depart_from_official_client_is_logged_without_marking_done() {
        let mut st = json!({"done": {}, "pending": {}, "log": []});
        record_external_signins(&json!([
            {"product": "workbuddy-travel", "account": "", "today": "2026-12-14",
             "signed_today": false, "mode": "travel", "travel_state": "traveling",
             "next_action": "wait", "arrive_at": "12-14 02:24", "daily_limit_reached": true}
        ]), &mut st);
        let rows = st["log"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "派出去这一步要进日志");
        assert_eq!(rows[0]["source"], "external");
        assert!(rows[0]["message"].as_str().unwrap().contains("02:24"),
            "到达时刻要写进文案：{:?}", rows[0]["message"]);
        assert!(st["done"].get("workbuddy-travel").is_none(),
            "记了 done 当天自动领就再也不跑了");

        // 同一天再刷一遍不重复记（external 记录本身就参与去重）
        record_external_signins(&json!([
            {"product": "workbuddy-travel", "account": "", "today": "2026-12-14",
             "signed_today": false, "mode": "travel", "travel_state": "traveling",
             "arrive_at": "12-14 02:24", "daily_limit_reached": true}
        ]), &mut st);
        assert_eq!(st["log"].as_array().unwrap().len(), 1);

        // 昨晚派、今早还在路上：服务端 daily_limit_reached=false，不能记成今天派的
        let mut st2 = json!({"done": {}, "pending": {}, "log": []});
        record_external_signins(&json!([
            {"product": "workbuddy-travel", "account": "", "today": "2026-12-14",
             "signed_today": false, "mode": "travel", "travel_state": "traveling",
             "arrive_at": "12-14 02:24", "daily_limit_reached": false}
        ]), &mut st2);
        assert_eq!(st2["log"].as_array().unwrap().len(), 0, "跨天那趟不算今天派的");

        // 驾驶舱自己派过的（已有 settling 记录）不重复补一条
        let mut st3 = json!({"done": {}, "pending": {}, "log": [
            {"at": "2026-12-14", "store": "workbuddy-travel", "account": "",
             "source": "auto", "settling": true, "message": "已派去咖啡馆"}]});
        record_external_signins(&json!([
            {"product": "workbuddy-travel", "account": "", "today": "2026-12-14",
             "signed_today": false, "mode": "travel", "travel_state": "traveling",
             "daily_limit_reached": true}
        ]), &mut st3);
        assert_eq!(st3["log"].as_array().unwrap().len(), 1, "驾驶舱派的已经有记录了");

        // 到了没领：也该留一条，文案说清是「待领取」而不是「在路上」
        let mut st4 = json!({"done": {}, "pending": {}, "log": []});
        record_external_signins(&json!([
            {"product": "workbuddy-travel", "account": "", "today": "2026-12-14",
             "signed_today": false, "mode": "travel", "travel_state": "arrived",
             "next_action": "claim", "daily_limit_reached": true}
        ]), &mut st4);
        let m = st4["log"][0]["message"].as_str().unwrap_or("");
        assert!(m.contains("待领取"), "到达文案要能看出还没领：{m:?}");
        assert!(st4["done"].get("workbuddy-travel").is_none());
    }

    #[test]
    fn expired_pending_keeps_which_day_was_owed() {
        let p = json!({"since": 100.0, "today": "2026-11-05",
            "label": "WorkBuddy AI · Gerald Fabinhu", "expect": "今天这份积分", "until": 200.0});
        let e = expired_record("workbuddy-intl@Gerald Fabinhu|2026-11-05", &p, 260.0);
        assert_eq!(e["today"], json!("2026-11-05"));
        assert_eq!(e["label"], json!("WorkBuddy AI · Gerald Fabinhu"));
        assert_eq!(e["expect"], json!("今天这份积分"));
        assert_eq!(e["deadline"], json!(200.0));
        assert_eq!(e["dropped_at"], json!(260.0));
    }

    #[test]
    fn note_expired_dedupes_by_key_and_bounds_the_list() {
        let one = |day: &str| json!({"key": format!("workbuddy-intl@A|{day}"), "today": day});
        let mut st = json!({"expired": []});
        note_expired(&mut st, &[one("2026-11-05")]);
        // 同一天的欠账重复轮询不许记两遍
        note_expired(&mut st, &[one("2026-11-05"), one("2026-11-06")]);
        assert_eq!(st["expired"].as_array().unwrap().len(), 2);
        let many: Vec<Value> = (0..70).map(|i| one(&format!("2026-{i:02}"))).collect();
        let mut st2 = json!({"expired": []});
        note_expired(&mut st2, &many);
        let list = st2["expired"].as_array().unwrap();
        assert_eq!(list.len(), 60);
        assert_eq!(list[59]["today"], json!("2026-69"), "留下的是最近那批，不是最老的");
    }

    /// 自动领的失败封顶：产品级与账号级各记各的账，隔天作废，领成清前账。
    /// 她 2026-11-08：403 撞了一上午没人喊停——不能再来一次。
    #[test]
    fn auto_fail_cap_counts_per_store_account_and_day() {
        let mut st = json!({"auto_fails": {}});
        let k = auto_fail_key("workbuddy-intl", "Gerald Fabinhu", "2026-11-08");
        assert_eq!(k, "workbuddy-intl@Gerald Fabinhu|2026-11-08");
        let kp = auto_fail_key("minimax", "", "2026-11-08");
        assert_eq!(kp, "minimax|2026-11-08");
        for _ in 0..4 {
            bump_auto_fail(&mut st, &k, "2026-11-08");
        }
        assert!(auto_fail_left(&st, &k), "4 次还在限额内");
        assert_eq!(bump_auto_fail(&mut st, &k, "2026-11-08"), 5);
        assert!(!auto_fail_left(&st, &k), "到 5 次就收手");
        // 另一个号 / 另一家 / 隔一天，各是各的账
        assert!(auto_fail_left(&st, &auto_fail_key("workbuddy-intl", "shen1950", "2026-11-08")));
        assert!(auto_fail_left(&st, &auto_fail_key("minimax", "", "2026-11-08")));
        assert!(auto_fail_left(&st, &auto_fail_key("workbuddy-intl", "Gerald Fabinhu", "2026-11-09")));
        // 新一天的第一次失败把旧日期的键清掉，文件不被攒大
        bump_auto_fail(&mut st, &auto_fail_key("workbuddy-intl", "Gerald Fabinhu", "2026-11-09"), "2026-11-09");
        assert!(st["auto_fails"]
            .as_object()
            .unwrap()
            .keys()
            .all(|x| x.ends_with("|2026-11-09")));
        // 领成了清前账
        clear_auto_fail(&mut st, &auto_fail_key("workbuddy-intl", "Gerald Fabinhu", "2026-11-09"));
        assert!(auto_fail_left(&st, &auto_fail_key("workbuddy-intl", "Gerald Fabinhu", "2026-11-09")));
    }

    /// 什么算"没领成"：领到 / 已领过 / 已经在等结算都不算，重试没有意义
    #[test]
    fn claim_failed_only_counts_real_failures() {
        assert!(claim_failed(&json!({"error": "这一句没跑成：403 request illegal"})));
        assert!(claim_failed(&json!({"claimed": false, "message": "服务端拒了"})));
        assert!(!claim_failed(&json!({"claimed": true})));
        assert!(!claim_failed(&json!({"already": true})));
        assert!(!claim_failed(&json!({"settling": true, "settling_final": true})),
            "WorkBuddy AI 发完对话等到账，不是失败");
        assert!(!claim_failed(&json!({"claimed": false, "already": true})));
    }

    /// 2026-12-16 用户要求：签到日志每一条都要写清本次获得多少 + 单位
    /// （豆包=额度、玻尔=光子），不管是驾驶舱领的还是自己在客户端签的。
    #[test]
    fn log_rows_carry_amount_and_unit_for_every_source() {
        // 单位口径
        assert_eq!(store_unit("doubao"), "额度");
        assert_eq!(store_unit("bohrium"), "光子");
        assert_eq!(store_unit("raccoon"), "积分");
        assert_eq!(parse_amount_in_message("检测到官方客户端对话，跟踪这一天的 30 积分"), Some((30.0, "积分")));
        assert_eq!(parse_amount_in_message("已领取这一趟的旅行奖励（9 积分）"), Some((9.0, "积分")));
        assert_eq!(parse_amount_in_message("今天这份已经领过了"), None);

        // 新写的外部签到直接带金额和单位
        let mut st = json!({"done": {}, "pending": {}, "log": []});
        record_external_signins(&json!([
            {"product": "doubao", "account": "古零", "today": "2026-12-16",
             "signed_today": true, "reward": 200, "unit": "额度"},
            {"product": "raccoon", "account": "R", "today": "2026-12-16",
             "signed_today": true, "reward": 300, "unit": "积分"}
        ]), &mut st);
        let rows = st["log"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["credit"], json!(200.0));
        assert_eq!(rows[0]["unit"], json!("额度"));
        assert_eq!(rows[1]["credit"], json!(300.0));
        assert_eq!(rows[1]["unit"], json!("积分"));

        // 老日志：单位补齐、能认的金额补上，认不出的不乱写
        let mut old = json!({"log": [
            {"at": "2026-12-15", "store": "doubao", "source": "external",
             "message": "官方客户端已签到（驾驶舱读状态时检测到，非驾驶舱领取）"},
            {"at": "2026-12-14", "store": "doubao", "source": "external",
             "message": "官方客户端已签到（驾驶舱读状态时检测到，非驾驶舱领取）"},
            {"at": "2026-12-13", "store": "raccoon", "source": "external",
             "message": "官方客户端已签到（驾驶舱读状态时检测到，非驾驶舱领取）"},
            {"at": "2026-12-16", "store": "workbuddy-intl", "source": "external",
             "message": "检测到官方客户端对话，跟踪这一天的 30 积分"},
            {"at": "2026-12-16", "store": "workbuddy-activity", "source": "external",
             "message": "官方客户端已签到（驾驶舱读状态时检测到，非驾驶舱领取）"},
            {"at": "2026-12-16", "store": "minimax", "source": "external",
             "message": "官方客户端已签到（驾驶舱读状态时检测到，非驾驶舱领取）"},
            {"at": "2026-12-16", "store": "bohrium", "source": "external",
             "message": "官方客户端已签到（驾驶舱读状态时检测到，非驾驶舱领取）"},
            {"at": "2026-12-16", "store": "trae-cn", "claimed": true, "credit": 50, "message": "success"}
        ]});
        backfill_log_units(&mut old);
        let rows = old["log"].as_array().unwrap();
        assert_eq!(rows[0]["credit"], json!(200.0));
        assert_eq!(rows[0]["unit"], json!("额度"));
        assert_eq!(rows[1]["credit"], json!(400.0), "12-14 是周一，豆包翻倍");
        assert_eq!(rows[2]["credit"], json!(300.0));
        assert_eq!(rows[2]["unit"], json!("积分"));
        assert_eq!(rows[3]["credit"], json!(30.0));
        assert_eq!(rows[4]["credit"], Value::Null, "活跃地图不发积分，不补金额");
        assert_eq!(rows[4]["unit"], json!("活跃"));
        assert_eq!(rows[5]["credit"], Value::Null, "MiniMax 每天金额会变，不拿现在的日奖励冒充历史");
        assert_eq!(rows[5]["unit"], json!("积分"));
        assert_eq!(rows[6]["unit"], json!("光子"));
        assert_eq!(rows[7]["unit"], json!("积分"));

        // 旅行猫派出那一行：按后面最近一笔领到的积分补本趟奖励
        let mut travel = json!({"log": [
            {"at": "2026-12-13", "at_time": "15:32:48", "store": "workbuddy-travel",
             "source": "auto", "settling": true, "message": "已派去咖啡馆"},
            {"at": "2026-12-13", "at_time": "19:35:31", "store": "workbuddy-travel",
             "source": "auto", "claimed": true, "credit": 9, "message": "已领取"}
        ]});
        backfill_log_units(&mut travel);
        assert_eq!(travel["log"][0]["reward"], json!(9));
        assert_eq!(travel["log"][0]["unit"], json!("积分"));
    }

    #[test]
    fn travel_depart_log_keeps_expected_reward_with_unit() {
        let mut st = json!({"done": {}, "pending": {}, "log": []});
        record_external_signins(&json!([
            {"product": "workbuddy-travel", "account": "", "today": "2026-12-16",
             "signed_today": false, "mode": "travel", "travel_state": "traveling",
             "arrive_at": "12-16 21:00", "daily_limit_reached": true,
             "reward": 10, "unit": "积分"}
        ]), &mut st);
        let row = &st["log"][0];
        assert_eq!(row["credit"], Value::Null);
        assert_eq!(row["reward"], json!(10.0));
        assert_eq!(row["unit"], json!("积分"));
    }

    #[test]
    fn growth_tasks_first_seen_is_baseline_then_new_code_notifies_once() {
        use super::*;
        let mut st = json!({"growth_seen": {}, "growth_notices": []});
        let first_round = json!([{
            "product": "workbuddy", "scope": "product", "account": "A", "ledger_account": "A",
            "growth_tasks": [
                {"task_code": "old", "title": "旧任务", "accept_status": "claimed",
                 "reward_credit": 50, "reward_energy": 5},
                {"task_code": "todo", "title": "待做任务", "accept_status": "not_accepted",
                 "reward_credit": 100, "reward_energy": 10}
            ]
        }]);
        let first = observe_growth_tasks(&mut st, first_round.as_array().unwrap());
        assert!(first.is_empty(), "首次只建基线，不把存量任务全弹一遍");
        assert_eq!(st["growth_seen"]["workbuddy@A"].as_array().unwrap().len(), 2);
        assert!(st["growth_notices"].as_array().unwrap().is_empty());

        let second_round = json!([{
            "product": "workbuddy", "scope": "product", "account": "A", "ledger_account": "A",
            "growth_tasks": [
                {"task_code": "old", "title": "旧任务", "accept_status": "claimed",
                 "reward_credit": 50, "reward_energy": 5},
                {"task_code": "todo", "title": "待做任务", "accept_status": "completed",
                 "reward_credit": 100, "reward_energy": 10},
                {"task_code": "fresh", "title": "新任务", "accept_status": "not_accepted",
                 "reward_credit": 80, "reward_energy": 3}
            ]
        }]);
        let second = observe_growth_tasks(&mut st, second_round.as_array().unwrap());
        assert_eq!(second.len(), 1);
        assert_eq!(second[0]["task_code"], "fresh");
        assert_eq!(second[0]["account"], "A");
        let text = second[0]["text"].as_str().unwrap();
        assert!(text.contains("新任务") && text.contains("+80 积分") && text.contains("+3 能量"), "{text}");
        assert_eq!(st["growth_notices"].as_array().unwrap().len(), 1);

        let third = observe_growth_tasks(&mut st, second_round.as_array().unwrap());
        assert!(third.is_empty(), "同一任务记下后不重复弹");
        assert_eq!(st["growth_notices"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn growth_tasks_new_but_claimed_is_marked_seen_without_notifying() {
        use super::*;
        let mut st = json!({"growth_seen": {"workbuddy@A": ["old"]}, "growth_notices": []});
        let items = json!([{
            "product": "workbuddy", "scope": "account", "account": "A",
            "growth_tasks": [
                {"task_code": "already", "title": "已经领过的", "accept_status": "claimed",
                 "reward_credit": 10}
            ]
        }]);
        let notices = observe_growth_tasks(&mut st, items.as_array().unwrap());
        assert!(notices.is_empty());
        let seen = st["growth_seen"]["workbuddy@A"].as_array().unwrap();
        assert!(seen.iter().any(|x| x == "already"), "已领的新任务要记下，别下一轮再弹");
    }

    #[test]
    fn growth_tasks_accounts_are_isolated_and_hidden_accounts_skipped() {
        use super::*;
        let mut st = json!({
            "growth_seen": {}, "growth_notices": [],
            "hidden_accounts": [format!("workbuddy\u{1f}B")]
        });
        let seed = json!([
            {"product": "workbuddy", "scope": "account", "account": "A",
             "growth_tasks": [{"task_code": "t", "title": "T", "accept_status": "not_accepted"}]},
            {"product": "workbuddy", "scope": "account", "account": "B",
             "growth_tasks": [{"task_code": "t", "title": "T", "accept_status": "not_accepted"}]}
        ]);
        assert!(observe_growth_tasks(&mut st, seed.as_array().unwrap()).is_empty());
        assert!(st["growth_seen"].get("workbuddy@B").is_none(), "藏起来的号不建基线");
        assert!(st["growth_seen"].get("workbuddy@A").is_some());

        let next = json!([
            {"product": "workbuddy", "scope": "account", "account": "A",
             "growth_tasks": [
                 {"task_code": "t", "title": "T", "accept_status": "not_accepted"},
                 {"task_code": "n", "title": "A 的新任务", "accept_status": "not_accepted"}
             ]},
            {"product": "workbuddy", "scope": "account", "account": "B",
             "growth_tasks": [
                 {"task_code": "t", "title": "T", "accept_status": "not_accepted"},
                 {"task_code": "n", "title": "B 的新任务", "accept_status": "not_accepted"}
             ]}
        ]);
        let notices = observe_growth_tasks(&mut st, next.as_array().unwrap());
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0]["account"], "A");
        assert_eq!(notices[0]["task_code"], "n");
    }

    #[test]
    fn growth_tasks_same_account_rows_do_not_double_notify_and_other_stores_ignored() {
        use super::*;
        let mut st = json!({"growth_seen": {}, "growth_notices": []});
        let rows = json!([
            {"product": "workbuddy", "scope": "product", "account": "A", "ledger_account": "A",
             "growth_tasks": [{"task_code": "t", "title": "T", "accept_status": "not_accepted"}]},
            {"product": "workbuddy", "scope": "account", "account": "A",
             "growth_tasks": [{"task_code": "t", "title": "T", "accept_status": "not_accepted"}]},
            {"product": "workbuddy-intl", "scope": "product", "account": "A",
             "growth_tasks": [{"task_code": "t", "title": "T", "accept_status": "not_accepted"}]}
        ]);
        assert!(observe_growth_tasks(&mut st, rows.as_array().unwrap()).is_empty());
        assert_eq!(st["growth_seen"].as_object().unwrap().len(), 1);
        assert!(st["growth_seen"].get("workbuddy@A").is_some(), "国际版不参与成长计划");

        let newer = json!([
            {"product": "workbuddy", "scope": "product", "account": "A", "ledger_account": "A",
             "growth_tasks": [
                 {"task_code": "t", "title": "T", "accept_status": "not_accepted"},
                 {"task_code": "n", "title": "新", "accept_status": "not_accepted"}
             ]},
            {"product": "workbuddy", "scope": "account", "account": "A",
             "growth_tasks": [
                 {"task_code": "t", "title": "T", "accept_status": "not_accepted"},
                 {"task_code": "n", "title": "新", "accept_status": "not_accepted"}
             ]}
        ]);
        let notices = observe_growth_tasks(&mut st, newer.as_array().unwrap());
        assert_eq!(notices.len(), 1, "产品行和账号行同一个号只弹一次");
        assert_eq!(notices[0]["task_code"], "n");
    }

    #[test]
    fn growth_tasks_without_field_or_wrong_store_do_nothing() {
        use super::*;
        let mut st = json!({"growth_seen": {}, "growth_notices": []});
        let items = json!([
            {"product": "workbuddy", "scope": "product", "account": "A"},
            {"product": "workbuddy-intl", "scope": "product", "account": "A",
             "growth_tasks": [{"task_code": "x", "title": "X", "accept_status": "not_accepted"}]}
        ]);
        assert!(observe_growth_tasks(&mut st, items.as_array().unwrap()).is_empty());
        assert_eq!(st["growth_seen"], json!({}));
        assert_eq!(st["growth_notices"], json!([]));
    }

    /* ---------- 中转站签到行：实时读不到时退回台账上次的值 ---------- */

    /// 今天成功读过一次 → 实时失败时可以拿它兜底。
    #[test]
    fn ledger_status_falls_back_when_read_today() {
        use super::*;
        let now = chrono::Local::now();
        let today = now.date_naive().to_string();
        let plan = json!({
            "unit": "usd",
            "source": {
                "last_ok": now.timestamp() as f64,
                "checkin_signed_today": true,
                "checkin_times": 13,
                "checkin_awarded": 5700.0,
                "checkin_note": "今日已签到 · 签到累计发放 5700",
                "framework": "sub2api-user",
            }
        });
        let st = relay_status_from_ledger(&plan, &today, false).expect("今天读到过，应当能兜底");
        assert_eq!(st["ok"], json!(true));
        assert_eq!(st["stale"], json!(true), "兜底值必须标 stale，不能冒充实时");
        assert_eq!(st["signed_today"], json!(true));
        assert_eq!(st["total"], json!(5700.0));
        // 旧的 claimable 不能沿用：今天能不能领得由当下服务端说
        assert_eq!(st["claimable"], json!(false));
    }

    /// 站方暂停签到（OmniAi 2026-12-24 实测 enabled=false）时，台账兜底也要保持
    /// enabled=false：原来这里硬写 true，兜回去就只剩「今天还没签」，按钮又会变回可点。
    #[test]
    fn ledger_status_keeps_paused_flag_from_ledger() {
        use super::*;
        let now = chrono::Local::now();
        let today = now.date_naive().to_string();
        let plan = json!({
            "unit": "usd",
            "source": {
                "last_ok": now.timestamp() as f64,
                "checkin_signed_today": false,
                "checkin_enabled": false,
                "checkin_times": 13,
                "checkin_awarded": 5398.0,
                "checkin_note": "签到暂时关闭 · 累计 13 次 · 签到累计发放 5398",
                "framework": "sub2api-plugin",
            }
        });
        let st = relay_status_from_ledger(&plan, &today, false).expect("今天读到过，应当能兜底");
        assert_eq!(st["enabled"], json!(false));
        assert_eq!(st["signed_today"], json!(false));
        assert_eq!(st["claimable"], json!(false));
        assert!(st["note"].as_str().unwrap().contains("签到暂时关闭"));
        // 旧台账没有 checkin_enabled → 仍按默认（开着），不能误判成暂停
        let old = json!({
            "unit": "usd",
            "source": {
                "last_ok": now.timestamp() as f64,
                "checkin_signed_today": false,
                "checkin_times": 2,
            }
        });
        let st = relay_status_from_ledger(&old, &today, false).expect("旧台账也能兜底");
        assert_eq!(st["enabled"], json!(true));
    }

    /// **跨天不许沿用「今天已签」**：那会让当天的自动领取一次都不跑。
    #[test]
    fn ledger_status_rejects_signed_from_yesterday() {
        use super::*;
        let yesterday = chrono::Local::now() - chrono::Duration::days(1);
        let today = chrono::Local::now().date_naive().to_string();
        let plan = json!({
            "unit": "usd",
            "source": {
                "last_ok": yesterday.timestamp() as f64,
                "checkin_signed_today": true,
                "checkin_awarded": 300.0,
            }
        });
        assert!(
            relay_status_from_ledger(&plan, &today, false).is_none(),
            "昨天的「已签」不能当成今天的——否则今天永远不自动领"
        );
    }

    /// **跨天的「还没签」同样不能沿用**——这一边更隐蔽：
    /// 拿昨天读到的 false 当真，界面会笃定地说「今天还没签」，而自动领取
    /// 还会照它去 POST 一次（多半白跑）。签到状态按天算，跨天就没有可沿用的部分。
    #[test]
    fn ledger_status_rejects_unsigned_from_yesterday_too() {
        use super::*;
        let yesterday = chrono::Local::now() - chrono::Duration::days(1);
        let today = chrono::Local::now().date_naive().to_string();
        let plan = json!({
            "unit": "usd",
            "source": {
                "last_ok": yesterday.timestamp() as f64,
                "checkin_signed_today": false,
                "checkin_awarded": 0.0,
            }
        });
        assert!(
            relay_status_from_ledger(&plan, &today, false).is_none(),
            "昨天读到的「还没签」也不能当成今天的状态"
        );
    }

    /// **`done` 账说今天领过 → 即使 `last_ok` 是 0 也要兜底。**
    ///
    /// 这是 2026-12-20 星驰的真实状态：`done` 里明确记着 `2026-12-20`，
    /// 而 `last_ok` 被清零 bug 抹成 0.0。只认 last_ok 会把一个**今天发生的事实**丢掉，
    /// 界面继续报「读不到」——老师看到的就是这个。
    #[test]
    fn ledger_status_trusts_done_ledger_over_missing_last_ok() {
        use super::*;
        let today = chrono::Local::now().date_naive().to_string();
        let plan = json!({
            "unit": "usd",
            "source": {
                "last_ok": 0.0,                      // 被清零 bug 抹掉了
                "checkin_signed_today": true,
                "checkin_awarded": 5700.0,
                "framework": "sub2api-user",
            }
        });
        let st = relay_status_from_ledger(&plan, &today, true)
            .expect("done 账记着今天领过，这是今天的事实，必须能用");
        assert_eq!(st["signed_today"], json!(true));
        assert_eq!(st["stale"], json!(true));
    }

    /// 但 `done` 账是**昨天**的就不算数——它只证明昨天领过。
    #[test]
    fn ledger_status_done_ledger_does_not_apply_to_other_days() {
        use super::*;
        let yesterday = chrono::Local::now() - chrono::Duration::days(1);
        let today = chrono::Local::now().date_naive().to_string();
        let plan = json!({
            "unit": "usd",
            "source": {
                "last_ok": yesterday.timestamp() as f64,
                "checkin_signed_today": false,
                "checkin_awarded": 0.0,
            }
        });
        // 调用方只在 done==今天 时才传 true，这里传 false 代表"不是今天"
        assert!(relay_status_from_ledger(&plan, &today, false).is_none());
    }

    /// 从来没读到过（首装）：没有可退的东西，必须如实报读不到。
    #[test]
    fn ledger_status_is_none_without_any_success() {
        use super::*;
        let today = chrono::Local::now().date_naive().to_string();
        let fresh = json!({ "unit": "usd", "source": { "last_ok": 0.0, "checkin_signed_today": null } });
        assert!(relay_status_from_ledger(&fresh, &today, false).is_none());
        // last_ok 有值但签到状态是 null（上次也没读到）→ 同样不能编
        let no_flag = json!({ "unit": "usd", "source": { "last_ok": chrono::Local::now().timestamp() as f64,
                                                          "checkin_signed_today": null } });
        assert!(relay_status_from_ledger(&no_flag, &today, false).is_none(),
            "null 是「没读到」，不能当成 false 或 true");
    }

    #[test]
    fn skipped_raccoon_round_keeps_its_old_row_in_place() {
        use super::*;
        let prev = vec![
            json!({"product":"astudio","name":"AStudio"}),
            json!({"product":"raccoon","name":"商汤小浣熊","signed_today":true}),
            json!({"product":"qoder","name":"Qoder"}),
        ];
        let mut items = vec![
            json!({"product":"astudio","name":"AStudio"}),
            json!({"product":"qoder","name":"Qoder"}),
        ];
        restore_raccoon_rows(&mut items, &prev);
        let order: Vec<&str> = items.iter().map(|r| r["product"].as_str().unwrap()).collect();
        assert_eq!(order, vec!["astudio", "raccoon", "qoder"], "按 CATALOG 位置插回，别跑到末尾");
        assert_eq!(items[1]["signed_today"], json!(true), "旧值原样保留");
        restore_raccoon_rows(&mut items, &prev);
        assert_eq!(items.len(), 3, "已有 raccoon 行就不重复插");
        // 没有上一轮的行 → 不动（首装或之前没查过）
        let mut bare = vec![json!({"product":"astudio"})];
        restore_raccoon_rows(&mut bare, &[]);
        assert_eq!(bare.len(), 1);
    }
}
