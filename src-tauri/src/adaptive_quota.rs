//! Only dedicated, bounded quota snapshots. No auth stores, URLs or executable adapters.
use serde::Serialize;
use serde_json::Value;
use std::{fs, io::Read, path::Path, time::UNIX_EPOCH};

const LIMIT: u64 = 128 * 1024;
const FILES: &[&str] = &[
    "quota.json",
    "credits.json",
    "usage.json",
    "rate_limits.json",
    "rate-limits.json",
    "quota-snapshot.json",
    "credit-balance.json",
    "quota_summary.json",
];
#[derive(Debug, Serialize)]
pub(super) struct Meter {
    pub left: f64,
    pub total: Option<f64>,
    pub unit: &'static str,
    pub source: &'static str,
    pub updated: u64,
    pub stale: bool,
    // Compared within this snapshot only. Never serialize client identities.
    #[serde(skip)]
    pub subject: Option<String>,
}

pub(super) fn safe_path(p: &Path) -> bool {
    crate::software_probe::local(p)
        && !p
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        && !p.to_string_lossy().get(2..).unwrap_or("").contains(':')
        && p.ancestors()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .all(|a| !crate::software_probe::is_link(a))
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.trim().parse().ok())
        .filter(|n| n.is_finite() && *n >= 0. && *n <= 9_007_199_254_740_991.)
}
fn number(v: &Value, keys: &[&str]) -> Option<Option<f64>> {
    let mut found = None;
    for val in keys.iter().filter_map(|k| v.get(*k)) {
        let n = num(val)?;
        if found.is_some_and(|x| x != n) {
            return None;
        }
        found = Some(n);
    }
    Some(found)
}
pub(super) fn identity(v: &Value) -> Option<String> {
    let id = v
        .as_str()
        .map(|s| s.trim().to_owned())
        .or_else(|| v.as_u64().map(|n| n.to_string()))?;
    if id.is_empty()
        || id.len() > 256
        || id.chars().all(|c| c == '0')
        || matches!(
            id.to_ascii_lowercase().as_str(),
            "guest" | "anonymous" | "null" | "undefined" | "default" | "unknown" | "-1"
        )
    {
        return None;
    }
    Some(id)
}
fn subject(v: &Value) -> Option<Option<String>> {
    let mut found = None;
    for key in [
        "/user_id",
        "/account_id",
        "/userId",
        "/accountId",
        "/user/id",
        "/account/id",
    ] {
        if let Some(val) = v.pointer(key) {
            let id = identity(val)?;
            let namespace = if key.starts_with("/user") {
                "user"
            } else {
                "account"
            };
            let id = format!("{namespace}:{id}");
            if found.as_ref().is_some_and(|x| x != &id) {
                return None;
            }
            found = Some(id);
        }
    }
    Some(found)
}

fn unix_time(stamp: &Value) -> Option<u64> {
    num(stamp)
        .map(|s| {
            if s > 1e12 {
                (s / 1000.) as u64
            } else {
                s as u64
            }
        })
        .or_else(|| {
            chrono::DateTime::parse_from_rfc3339(stamp.as_str()?)
                .ok()?
                .timestamp()
                .try_into()
                .ok()
        })
}

// Use identical keys for candidate detection, unit inference and arithmetic.
// Ambiguous aliases in the same object must agree.
const LEFT: &[&str] = &[
    "remaining",
    "remainingQuota",
    "remaining_quota",
    "balance",
    "total_available",
    "pointsRemaining",
    "creditsRemaining",
    "remainingCredits",
    "credits_remaining",
    "remaining_credits",
];
const TOTAL: &[&str] = &[
    "total",
    "limit",
    "totalQuota",
    "total_quota",
    "total_granted",
    "pointsLimit",
    "creditsLimit",
    "creditsTotal",
    "totalCredits",
    "credits_limit",
    "credits_total",
    "total_credits",
];
const USED: &[&str] = &[
    "used",
    "used_quota",
    "total_used",
    "pointsUsed",
    "creditsUsed",
    "credits_used",
    "usedCredits",
    "used_credits",
];
const PERCENT_USED: &[&str] = &["used_percent", "usedPercent"];
const PERCENT_LEFT: &[&str] = &["remaining_percent", "remainingPercent"];

fn parse(doc: &Value, source: &'static str, mtime: u64, now: u64) -> Option<Meter> {
    let mut candidates = Vec::new();
    for key in [
        "",
        "/data",
        "/quota",
        "/credits",
        "/usage",
        "/data/quota",
        "/data/credits",
        "/data/usage",
        "/billing/quota",
        "/billing/credits",
        "/data/billing/quota",
        "/data/billing/credits",
        "/result/quota",
        "/result/credits",
        "/limits/quota",
        "/rate_limits/secondary",
        "/rate_limit/secondary_window",
        "/rate_limits/primary",
        "/rate_limit/primary_window",
    ] {
        let Some(v) = doc.pointer(key).filter(|v| v.is_object()) else {
            continue;
        };
        if [LEFT, USED, PERCENT_USED, PERCENT_LEFT]
            .into_iter()
            .flatten()
            .any(|k| v.get(*k).is_some())
        {
            candidates.push((key, v));
        }
    }
    if candidates.len() != 1
        || doc.get("error").is_some_and(|e| !e.is_null())
        || doc["success"] == false
    {
        return None;
    }
    let (key, v) = candidates[0];
    let mut account = None;
    let mut updated = mtime;
    let mut declared = None;
    let mut node = Some(doc);
    let mut parts = key.split('/').skip(1);
    while let Some(o) = node {
        node = parts.next().and_then(|name| o.get(name));
        for field in ["unit", "currency"].iter().filter_map(|k| o.get(*k)) {
            let unit = match field.as_str()?.trim().to_lowercase().as_str() {
                "credits" | "credit" | "points" | "积分" => "积分",
                "token" | "tokens" => "Tokens",
                "requests" | "次" => "次",
                "usd" => "USD",
                "cny" | "rmb" => "CNY",
                "%" | "percent" => "%",
                _ => return None,
            };
            if declared.is_some_and(|d| d != unit) {
                return None;
            }
            declared = Some(unit);
        }
        if let Some(id) = subject(o)? {
            if account.as_ref().is_some_and(|x| x != &id) {
                return None;
            }
            account = Some(id);
        }
        if o.get("error").is_some_and(|e| !e.is_null()) || o["success"] == false {
            return None;
        }
        for expires in [
            "expires_at",
            "expiresAt",
            "reset_at",
            "resets_at",
            "resetAt",
            "quotaResetAt",
        ]
        .iter()
        .filter_map(|k| o.get(*k))
        {
            if unix_time(expires)? <= now {
                return None;
            }
        }
        for stamp in [
            "updated_at",
            "updatedAt",
            "timestamp",
            "as_of",
            "observedAt",
            "fetched_at",
            "fetchedAt",
            "updated_at_ms",
            "lastUpdated",
        ]
        .iter()
        .filter_map(|k| o.get(*k))
        {
            let time = unix_time(stamp)?;
            if time == 0 || time > now + 300 {
                return None;
            }
            updated = updated.min(time);
        }
    }
    if mtime == 0 || mtime > now + 300 {
        return None;
    }
    let percent = number(v, PERCENT_USED)?;
    let rest = number(v, PERCENT_LEFT)?;
    let mut left = number(v, LEFT)?;
    let mut total = number(v, TOTAL)?;
    let mut used = number(v, USED)?;
    let credit_fields = [LEFT, TOTAL, USED]
        .into_iter()
        .flatten()
        .filter(|name| {
            name.starts_with("points") || name.contains("credits") || name.ends_with("Credits")
        })
        .any(|k| v.get(*k).is_some());
    let unit = if percent.is_some() || rest.is_some() {
        if left.is_some() || total.is_some() || used.is_some() || declared.is_some_and(|u| u != "%")
        {
            return None;
        }
        left = rest;
        used = percent;
        total = Some(100.);
        "%"
    } else {
        match declared {
            Some("%") => return None,
            Some(unit) => unit,
            None if key.ends_with("credits")
                || source == "credits.json"
                || source == "credit-balance.json"
                || credit_fields =>
            {
                "积分"
            }
            None => "",
        }
    };
    let left = match left {
        Some(n) => n,
        None => total? - used?,
    };
    if left < 0.
        || total.is_some_and(|t| left > t || used.is_some_and(|u| (left + u - t).abs() > 0.00001))
    {
        return None;
    }
    // Unqualified usage/balance in a usage report need not be an allowance.
    if source == "usage.json"
        && !credit_fields
        && v.get("limit").is_none()
        && v.get("totalQuota").is_none()
        && v.get("total_quota").is_none()
        && v.get("total_granted").is_none()
        && !key.ends_with("/quota")
        && !key.ends_with("/credits")
    {
        return None;
    }
    if credit_fields && unit != "积分" {
        return None;
    }
    if key.contains("secondary") || key.starts_with("/rate_limit") && unit != "%" {
        return None;
    }
    Some(Meter {
        left,
        total,
        unit,
        source,
        updated,
        stale: now.saturating_sub(updated) > 86400,
        subject: account,
    })
}

// Fixed locations only. Multiple files in different subdirectories are
// ambiguous just like multiple files at the root. Never recurse into caches.
fn snapshots(root: &Path) -> impl Iterator<Item = (&'static str, std::path::PathBuf)> + '_ {
    [
        "",
        "billing",
        "quota",
        "data",
        "data/billing",
        "cache",
        "account",
        "profile",
    ]
    .into_iter()
    .map(move |rel| root.join(rel))
    .filter(|p| safe_path(p) && p.is_dir())
    .flat_map(|dir| FILES.iter().map(move |s| (*s, dir.join(s))))
    .filter(|(_, p)| fs::symlink_metadata(p).is_ok())
}
pub(super) fn snapshot_count(root: &Path) -> usize {
    snapshots(root).take(2).count()
}
pub(super) fn read(root: &Path) -> Option<Meter> {
    let mut paths = snapshots(root);
    let (name, path) = paths.next()?;
    if paths.next().is_some() || !safe_path(&path) {
        return None;
    }
    let f = fs::File::open(&path).ok()?;
    let info = f.metadata().ok()?;
    if !info.is_file() || info.len() > LIMIT {
        return None;
    }
    let mut buf = Vec::new();
    f.take(LIMIT + 1).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 != info.len() {
        return None;
    }
    let doc = serde_json::from_slice(&buf).ok()?;
    parse(
        &doc,
        name,
        info.modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_secs(),
        crate::registry::now_secs(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn handles_local_formats_without_leaking_identity() {
        let read = |d| parse(&d, "quota.json", 199900, 200000).unwrap();
        let m = read(
            json!({"data":{"credits":{"limit":"80","used":"50.5"}},"user_id":"private","token":"private"}),
        );
        assert_eq!((m.left, m.total, m.unit), (29.5, Some(80.), "积分"));
        assert!(!serde_json::to_string(&m).unwrap().contains("private"));
        assert_eq!(read(json!({"remaining":0,"total":0})).left, 0.);
        assert_eq!(
            read(json!({"rate_limits":{"primary":{"used_percent":28}}})).left,
            72.
        );
        assert!(read(json!({"total_granted":100,"total_used":25,"timestamp":300})).stale);
    }
    #[test]
    fn ambiguity_and_invalid_math_fail_closed() {
        for doc in [
            json!({"used":1}),
            json!({"rate_limits":{"success":false,"primary":{"used_percent":10}}}),
            json!({"rate_limit":{"reset_at":1,"primary_window":{"used_percent":10}}}),
            json!({"data":{"currency":"USD","credits":{"remaining":4,"unit":"points"}}}),
            json!({"rate_limit":{"account_id":"A","primary_window":{"account_id":"B","used_percent":5}}}),
            json!({"total":5,"used":10}),
            json!({"balance":"NaN"}),
            json!({"total":30,"remaining":10,"used":2}),
            json!({"used_percent":102}),
            json!({"quota":{"user_id":"B","remaining":5},"user_id":"A"}),
            json!({"balance":3,"quota":{"remaining":2}}),
            json!({"remaining":2,"balance":4}),
            json!({"remaining":4,"updated_at":987654321}),
            json!({"remaining":2,"success":false}),
        ] {
            assert!(parse(&doc, "quota.json", 900, 1000).is_none(), "{doc}");
        }
    }
    #[test]
    fn ignores_usage_logs_and_expired_points() {
        let doc =
            json!({"pointsLimit":99,"pointsUsed":12,"pointsRemaining":87,"observedAt":1700000000});
        let now = 1700000001;
        let parse_now = |doc: &Value| parse(doc, "quota.json", now, now);
        assert_eq!(parse_now(&doc).unwrap().left, 87.);
        for value in [
            json!(1700000000000u64),
            json!("2023-01-01T00:00:00Z"),
            json!("bad"),
        ] {
            let mut expired = doc.clone();
            expired["quotaResetAt"] = value;
            assert!(parse_now(&expired).is_none());
        }
        assert!(parse_now(&json!({"pointsRemaining":8,"currency":"usd"})).is_none());
        assert!(parse_now(&json!({"skills":{},"mcps":[],"activeDays":10})).is_none());
        assert!(parse_now(&json!({"data":{"quota":{"remaining":8},"success":false}})).is_none());
    }
    #[test]
    fn placeholder_is_not_an_identity() {
        for v in [
            json!(0),
            json!(" 0 "),
            json!("guest"),
            json!("Anonymous"),
            json!("DEFAULT"),
            json!(""),
        ] {
            assert!(identity(&v).is_none());
        }
        assert_eq!(identity(&json!("  example  ")).as_deref(), Some("example"));
    }
    #[test]
    fn nested_quota_evidence_must_be_unambiguous() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        fs::create_dir_all(root.join("data/billing")).unwrap();
        fs::write(
            root.join("data/billing/quota-snapshot.json"),
            br#"{"result":{"credits":{"totalCredits":55,"usedCredits":55}}}"#,
        )
        .unwrap();
        let m = read(root).unwrap();
        assert_eq!((m.left, m.unit), (0., "积分"));
        fs::write(root.join("credits.json"), br#"{"remaining":42}"#).unwrap();
        assert!(read(root).is_none());
        let check = |doc: Value| parse(&doc, "usage.json", 200000, 200001);
        assert!(check(json!({"used":10,"total":12})).is_none());
        assert!(check(json!({"remaining_credits":2,"creditsRemaining":3})).is_none());
        assert!(check(json!({"creditsRemaining":2,"unit":"usd"})).is_none());
        assert!(
            check(json!({"creditsRemaining":2,"fetchedAt":300}))
                .unwrap()
                .stale
        );
        assert!(check(json!({"creditsRemaining":2,"total_credits":10,"used_credits":8})).is_some());
        assert!(parse(
            &json!({"rate_limits":{"primary":{"used_percent":5},"secondary":{"used_percent":20}}}),
            "rate_limits.json",
            200000,
            200001
        )
        .is_none());
    }
    #[test]
    fn only_reads_one_bounded_dedicated_file() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        fs::write(root.join("auth.json"), br#"{"remaining":7}"#).unwrap();
        assert!(read(root).is_none());
        fs::write(root.join("quota.json"), br#"{"remaining":0}"#).unwrap();
        assert_eq!(read(root).unwrap().left, 0.);
        fs::write(root.join("credits.json"), vec![0; LIMIT as usize + 1]).unwrap();
        assert!(read(root).is_none());
        assert!(!safe_path(&root.join("../")));
    }
}
