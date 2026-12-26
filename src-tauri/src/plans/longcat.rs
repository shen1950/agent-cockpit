//! 龙猫（LongCat）的**第二个**额度池：免费模型每日额度。
//!
//! 为什么单独一支：官网「用量管理」页上并排两块账，口径完全不同——
//!   - **Token 资源包**（`token-packs/summary`）：按笔买/送，一笔一个到期日，用光即删，
//!     是 `packs[]` 那套；
//!   - **免费模型每日额度**（本模块）：按**模型**给，每天北京时间 00:00 重置，
//!     不累加、不结转，压根没有「到期日」。
//!
//! 2026-12-20 龙猫上线 LongCat-2.6-Flash-Preview 时一起推的活动：
//! 该模型每天送 500 万 token，用不完当天清零。把它塞进 `packs[]` 会污染台账——
//! 归档流程会把「今天没返回的那笔」当成厂商删档留档，第二天又冒出新的同 id 笔，
//! 越攒越多。所以单开一个 `free_model` 字段，只显示、不参与余额合计与临期提醒。
//!
//! 接口（官网前端 bundle `index-43dd7041` 里的 `e4()`）：
//! ```text
//! GET https://longcat.chat/api/pay/commercial/free-model/access
//! Cookie: <longcat.chat 登录态，与 summary 同一份>
//! → {"code":0,"msg":"success","data":{"hasPermission":true,
//!      "models":[{"modelId":"LongCat-2.6-Flash-Preview",
//!                 "totalQuota":5000000,"remainingQuota":5000000}]}}
//! ```
//! 实测（2026-12-20 23:15）：返回的 500 万与官网页面「今日剩余额度 5,000,000」一致。
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;

/// Token 资源包（主接口）。`plans.rs` 的预置与 `fetch()` 都按它认人。
pub(super) const SUMMARY_URL: &str =
    "https://longcat.chat/api/pay/quota/metering/token-packs/summary";
/// 免费模型每日额度。和主接口同一个 Origin、同一份 Cookie。
pub(super) const FREE_URL: &str = "https://longcat.chat/api/pay/commercial/free-model/access";

fn num(v: &Value) -> Option<f64> {
    super::num(v).filter(|n| n.is_finite()).map(|n| n.max(0.0))
}

/// 把接口响应解析成台账里的 `free_model`。
///
/// 只取额度字段：同一个响应将来若带上 key 之类的字段，也不会跟着落盘。
pub(super) fn snapshot(body: &Value) -> Result<Value, String> {
    let code = body["code"].as_i64();
    if code != Some(0) {
        let msg = body["msg"].as_str().unwrap_or("");
        return Err(match code {
            Some(401) => format!("免费额度接口回 401：{msg}（登录态过期）"),
            other => format!("免费额度接口回 code={other:?}：{msg}"),
        });
    }
    let data = &body["data"];
    // hasPermission=false：这个账号根本没开通免费模型（新号/被风控）。
    // 这不是错误，是「没有」，如实说清楚，别画一条 0/0 的空条。
    if data["hasPermission"].as_bool() == Some(false) {
        return Ok(json!({
            "ok": true, "granted": false, "models": [],
            "note": "该账号未开通免费模型额度",
        }));
    }
    let mut models = Vec::new();
    for m in data["models"].as_array().cloned().unwrap_or_default() {
        let total = num(&m["totalQuota"]);
        let left = num(&m["remainingQuota"]);
        let Some(id) = m["modelId"].as_str().filter(|s| !s.is_empty()) else { continue };
        let used = match (total, left) {
            (Some(t), Some(l)) => Some((t - l).max(0.0)),
            _ => None,
        };
        models.push(json!({
            "id": id,
            "total": total.map(super::round4),
            "left": left.map(super::round4),
            "used": used.map(super::round4),
        }));
    }
    Ok(json!({
        "ok": true, "granted": true, "models": models,
        // 每天 0 点重置是站方规则，写在数据里省得界面再写死一句
        "reset": "每日北京时间 00:00 重置",
    }))
}

/// 读一次免费模型额度。**失败不抛错**：这一支是补充信息，
/// 读不到只记原因，不能把主接口已经读到的资源包一起判成失败。
pub(super) fn read_free(
    agent: &ureq::Agent,
    headers: &BTreeMap<String, String>,
    cookie: Option<&str>,
) -> Value {
    let mut req = agent
        .get(FREE_URL)
        .timeout(Duration::from_secs(20))
        .set("User-Agent", "agent-cockpit/2.0")
        .set("Accept", "application/json");
    for (name, value) in headers {
        req = req.set(name, value);
    }
    if let Some(c) = cookie {
        req = req.set("Cookie", c);
    }
    let parsed = match req.call() {
        Ok(resp) => {
            let text = match resp.into_string() {
                Ok(t) => t,
                Err(e) => return json!({ "ok": false, "error": format!("读响应失败：{e}") }),
            };
            match serde_json::from_str::<Value>(&text) {
                Ok(v) => snapshot(&v).map_err(|e| e),
                Err(_) => {
                    let head: String = text.chars().take(80).collect();
                    Err(format!("免费额度接口返回的不是 JSON：{head}"))
                }
            }
        }
        Err(ureq::Error::Status(code, resp)) => {
            let msg = resp
                .into_string()
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .and_then(|v| v["msg"].as_str().map(str::to_string))
                .unwrap_or_default();
            Err(match code {
                401 | 403 => format!("HTTP {code}：{msg}（登录态过期）"),
                _ => format!("HTTP {code}：{msg}"),
            })
        }
        Err(e) => Err(format!("连不上：{e}")),
    };
    match parsed {
        Ok(mut v) => {
            v["at"] = json!(super::now_ts());
            v["error"] = json!("");
            v
        }
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

/// 合并新旧两份读数：读失败时**保留上一次的数字**，只换掉错误文案。
///
/// 和主台账同一条口径（`plans.rs` 文件头第 ① 条）：拿失败当「剩 0」是撒谎。
/// 而每日额度每天清零，隔天的旧数也没意义——超过当天就作废，不再冒充「今日剩余」。
pub(super) fn merge_free(prev: Option<&Value>, next: Value) -> Value {
    if next["ok"].as_bool() == Some(true) {
        return next;
    }
    let Some(prev) = prev.filter(|p| p["ok"].as_bool() == Some(true)) else {
        return next;
    };
    if !same_day(prev["at"].as_f64().unwrap_or(0.0), next["at"].as_f64().unwrap_or(super::now_ts())) {
        return next;
    }
    let mut kept = prev.clone();
    kept["error"] = next["error"].clone();
    kept["stale"] = json!(true);
    kept
}

fn same_day(a: f64, b: f64) -> bool {
    use chrono::{Local, TimeZone};
    let to_date = |secs: f64| {
        Local
            .timestamp_opt(secs as i64, 0)
            .single()
            .map(|dt| dt.date_naive())
    };
    match (to_date(a), to_date(b)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_reads_daily_quota() {
        let body = json!({"code":0,"msg":"success","data":{"hasPermission":true,
            "models":[{"modelId":"LongCat-2.6-Flash-Preview","totalQuota":5000000,"remainingQuota":5000000}]}});
        let v = snapshot(&body).unwrap();
        assert_eq!(v["granted"], json!(true));
        let m = &v["models"][0];
        assert_eq!(m["id"], json!("LongCat-2.6-Flash-Preview"));
        assert_eq!(m["total"], json!(5000000.0));
        assert_eq!(m["left"], json!(5000000.0));
        assert_eq!(m["used"], json!(0.0));
    }

    #[test]
    fn snapshot_used_is_derived_from_total_minus_left() {
        let body = json!({"code":0,"data":{"hasPermission":true,
            "models":[{"modelId":"m","totalQuota":5000000,"remainingQuota":3000000}]}});
        let v = snapshot(&body).unwrap();
        assert_eq!(v["models"][0]["used"], json!(2000000.0));
    }

    #[test]
    fn snapshot_no_permission_is_not_an_error() {
        let body = json!({"code":0,"data":{"hasPermission":false,"models":[]}});
        let v = snapshot(&body).unwrap();
        assert_eq!(v["granted"], json!(false));
        assert_eq!(v["models"], json!([]));
        assert!(v["note"].as_str().unwrap_or("").contains("未开通"));
    }

    #[test]
    fn snapshot_business_error_is_reported() {
        let body = json!({"code":401,"msg":"用户未登录，请先登录"});
        let err = snapshot(&body).unwrap_err();
        assert!(err.contains("401"), "{err}");
    }

    #[test]
    fn merge_keeps_previous_numbers_when_read_fails() {
        let now = super::super::now_ts();
        let prev = json!({"ok":true,"granted":true,"at":now,
            "models":[{"id":"m","total":5000000.0,"left":4000000.0,"used":1000000.0}],"error":""});
        let next = json!({"ok":false,"error":"连不上：timeout","at":now});
        let v = merge_free(Some(&prev), next);
        assert_eq!(v["ok"], json!(true));
        assert_eq!(v["models"][0]["left"], json!(4000000.0));
        assert_eq!(v["stale"], json!(true));
        assert!(v["error"].as_str().unwrap_or("").contains("timeout"));
    }

    #[test]
    fn merge_drops_yesterdays_numbers() {
        let now = super::super::now_ts();
        let prev = json!({"ok":true,"granted":true,"at":now - 86400.0 * 2.0,
            "models":[{"id":"m","total":5000000.0,"left":1.0,"used":4999999.0}],"error":""});
        let next = json!({"ok":false,"error":"连不上：timeout","at":now});
        let v = merge_free(Some(&prev), next);
        assert_eq!(v["ok"], json!(false), "昨天的每日额度不能冒充今日剩余");
    }
}
