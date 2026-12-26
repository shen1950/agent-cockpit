//! 到期记录的全量台账（追加保留，永不删除）。
//! 临期提醒弹窗只挑当前快照里「昨天 ~ +warn_days」的条目；快照一刷新
//! （ChatGPT 的窗口被新 reset_at 覆盖、Antigravity 刷新后旧窗口消失），
//! 过期记录就再也看不到了。这里把每次看到的到期项（过去与未来全部）按 key
//! 并入库，落盘 `~/.agent-cockpit/expiry-ledger.json`。
use serde_json::{json, Map, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

static LOCK: Mutex<()> = Mutex::new(());
const MAX_ROWS: usize = 20000;
const MAX_RECORDS: usize = 20000;
const FIELDS: &[&str] = &[
    "app_id", "app", "account", "type", "label", "resource_id",
    "expires", "expires_time", "date", "clock", "unit",
    "total", "used", "amount", "amount_kind",
    "fresh", "expired", "summary", "subscription", "manual", "estimated", "gone", "resettable",
];

fn path() -> PathBuf { crate::registry::base_dir().join("expiry-ledger.json") }

/// 发现条目换 id（自升级换版本目录 → 新条目接替旧条目）时，把台账里记在旧 id 名下的
/// 记录整体迁到新 id：记录键第一段是 app id，字段 app_id 也是。新键已存在时保留更早的
/// first_seen 与更晚的 last_seen，不丢历史。返回迁了多少条。
pub fn migrate_app_id(old: &str, new: &str) -> Result<usize, String> {
    if old.is_empty() || new.is_empty() || old == new { return Ok(0); }
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut doc = load();
    let Some(records) = doc["records"].as_object_mut() else { return Ok(0) };
    let old_prefix = format!("[\"{}\"", old);
    let moved: Vec<String> = records.keys().filter(|k| k.starts_with(&old_prefix)).cloned().collect();
    let mut count = 0usize;
    for key in moved {
        let Some(mut value) = records.remove(&key) else { continue };
        let rest = &key[old_prefix.len()..];
        let new_key = format!("[\"{}\"{}", new, rest);
        if let Some(obj) = value.as_object_mut() { obj.insert("app_id".into(), json!(new)); }
        match records.get(&new_key) {
            Some(existing) => {
                let mut merged = existing.clone();
                if let Some(obj) = merged.as_object_mut() {
                    obj.insert("app_id".into(), json!(new));
                    let first = existing.get("first_seen").and_then(Value::as_u64).unwrap_or(0);
                    let mine = value.get("first_seen").and_then(Value::as_u64).unwrap_or(0);
                    let last = existing.get("last_seen").and_then(Value::as_u64).unwrap_or(0);
                    let mine_last = value.get("last_seen").and_then(Value::as_u64).unwrap_or(0);
                    obj.insert("first_seen".into(), json!(first.min(mine)));
                    obj.insert("last_seen".into(), json!(last.max(mine_last)));
                }
                records.insert(new_key, merged);
            }
            None => { records.insert(new_key, value); }
        }
        count += 1;
    }
    if count > 0 { save(&doc)?; }
    Ok(count)
}

#[cfg(test)]
static PATH_OVERRIDE: Mutex<Option<PathBuf>> = Mutex::new(None);

#[cfg(test)]
pub fn set_path_override(p: Option<PathBuf>) {
    *PATH_OVERRIDE.lock().unwrap_or_else(|e| e.into_inner()) = p;
}

fn store_path() -> PathBuf {
    #[cfg(test)]
    {
        if let Some(p) = PATH_OVERRIDE.lock().unwrap_or_else(|e| e.into_inner()).clone() { return p; }
    }
    path()
}

fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() }

fn load() -> Value {
    fs::read_to_string(store_path()).ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(|v| v.is_object() && v.get("records").is_some_and(Value::is_object))
        .unwrap_or_else(|| json!({ "version": 1, "records": {} }))
}

fn save(v: &Value) -> Result<(), String> {
    let p = store_path();
    if let Some(dir) = p.parent() { let _ = fs::create_dir_all(dir); }
    let body = serde_json::to_string_pretty(v).map_err(|e| e.to_string())?;
    let tmp = p.with_extension("json.tmp");
    fs::write(&tmp, body).map_err(|e| format!("没存上：{e}"))?;
    fs::rename(&tmp, &p).map_err(|e| format!("没存上：{e}"))
}

fn canonical_app(id: &str) -> &str {
    // 驾驶舱里 Trae CN 的程序 id 是 traework-cn（2026-10-11 改名后沿用），
    // agenthub/台账的产品名是 trae-cn；到期台账统一用 trae-cn。
    if id == "traework-cn" { "trae-cn" } else { id }
}

fn clean_row(row: &Value) -> Option<(String, Map<String, Value>)> {
    let obj = row.as_object()?;
    let key = obj.get("key").and_then(Value::as_str)?.trim();
    if key.is_empty() || key.chars().count() > 600 { return None; }
    let mut clean = Map::new();
    for field in FIELDS {
        if let Some(value) = obj.get(*field) {
            let value = if *field == "app_id" {
                value.as_str().map(|id| json!(canonical_app(id))).unwrap_or_else(|| value.clone())
            } else { value.clone() };
            clean.insert((*field).to_string(), value);
        }
    }
    Some((key.to_string(), clean))
}

fn upsert(rows: &[Value], at: u64) -> Result<Value, String> {
    let mut doc = load();
    let before;
    let total;
    let mut accepted = 0usize;
    {
        let records = doc["records"].as_object_mut().expect("records object");
        before = records.len();
        for row in rows.iter().take(MAX_ROWS) {
            let Some((key, clean)) = clean_row(row) else { continue };
            accepted += 1;
            let entry = records.entry(key).or_insert_with(|| json!({ "first_seen": at }));
            let Some(entry) = entry.as_object_mut() else { continue };
            if entry.get("first_seen").is_none() { entry.insert("first_seen".into(), json!(at)); }
            for (field, value) in clean { entry.insert(field, value); }
            entry.insert("last_seen".into(), json!(at));
        }
        if records.len() > MAX_RECORDS {
            let mut ranked: Vec<(String, u64)> = records.iter()
                .map(|(k, v)| (k.clone(), v.get("last_seen").and_then(Value::as_u64).unwrap_or(0)))
                .collect();
            ranked.sort_by(|a, b| b.1.cmp(&a.1));
            let keep: std::collections::HashSet<String> = ranked.iter().take(MAX_RECORDS).map(|(k, _)| k.clone()).collect();
            records.retain(|k, _| keep.contains(k));
        }
        total = records.len();
    }
    doc["version"] = json!(1);
    doc["updated_at"] = json!(at);
    save(&doc)?;
    Ok(json!({
        "ok": true, "received": rows.len(), "accepted": accepted,
        "added": total.saturating_sub(before), "total": total,
    }))
}

#[tauri::command]
pub fn expiry_ledger_sync(rows: Vec<Value>) -> Result<Value, String> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    upsert(&rows, now())
}

#[tauri::command]
pub fn expiry_ledger_read() -> Result<Value, String> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let doc = load();
    let mut records: Vec<Value> = doc["records"].as_object()
        .map(|map| map.iter().map(|(key, value)| {
            let mut item = value.clone();
            if let Some(obj) = item.as_object_mut() {
                obj.insert("key".into(), json!(key));
                if obj.get("app_id").and_then(Value::as_str) == Some("traework-cn") {
                    obj.insert("app_id".into(), json!(canonical_app("traework-cn")));
                }
            }
            item
        }).collect())
        .unwrap_or_default();
    records.sort_by(|a, b| b["expires_time"].as_i64().cmp(&a["expires_time"].as_i64()));
    Ok(json!({
        "ok": true, "path": store_path().to_string_lossy(), "total": records.len(),
        "updated_at": doc["updated_at"], "records": records,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    fn temp_path(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("agent-cockpit-expiry-ledger-{}-{tag}.json", std::process::id()));
        let _ = fs::remove_file(&p);
        set_path_override(Some(p.clone()));
        p
    }

    #[test]
    fn upsert_keeps_old_records_and_first_seen() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let p = temp_path("keep");
        let first = upsert(&[json!({"key":"a","app":"X","amount":0,"expired":true})], 100).unwrap();
        assert_eq!(first["added"], 1);
        let second = upsert(&[json!({"key":"a","app":"X","amount":0,"expired":false,"used":5})], 200).unwrap();
        assert_eq!(second["added"], 0);
        assert_eq!(second["total"], 1);
        let doc: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        let rec = &doc["records"]["a"];
        assert_eq!(rec["first_seen"], 100);
        assert_eq!(rec["last_seen"], 200);
        assert_eq!(rec["expired"], false);
        assert_eq!(rec["used"], 5);
        let out = expiry_ledger_read().unwrap();
        assert_eq!(out["total"], 1);
        assert_eq!(out["records"][0]["key"], "a");
        assert_eq!(out["records"][0]["first_seen"], 100);
        let _ = fs::remove_file(p);
    }

    #[test]
    fn records_not_in_latest_snapshot_stay_in_ledger() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let p = temp_path("stay");
        upsert(&[json!({"key":"old","app":"Antigravity","expires":"2026-12-17 04:18:00","amount":100})], 100).unwrap();
        upsert(&[json!({"key":"new","app":"ChatGPT","expires":"2026-12-24 13:46:00","amount":98})], 200).unwrap();
        let doc: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(doc["records"]["old"]["amount"], 100);
        assert_eq!(doc["records"]["old"]["last_seen"], 100);
        assert_eq!(doc["records"]["new"]["last_seen"], 200);
        let _ = fs::remove_file(p);
    }

    #[test]
    fn trae_app_id_is_canonicalized() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let p = temp_path("trae");
        upsert(&[json!({"key":"t1","app_id":"traework-cn","app":"TRAE CN"})], 100).unwrap();
        let doc: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(doc["records"]["t1"]["app_id"], "trae-cn");
        let mut raw = doc;
        raw["records"]["t1"]["app_id"] = json!("traework-cn");
        fs::write(&p, serde_json::to_string(&raw).unwrap()).unwrap();
        let out = expiry_ledger_read().unwrap();
        assert_eq!(out["records"][0]["app_id"], "trae-cn");
        let _ = fs::remove_file(p);
    }

    #[test]
    fn app_id_migration_moves_records_and_merges_duplicate_keys() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let p = temp_path("migrate");
        upsert(&[
            json!({"key":"[\"auto-old\",\"2802645431\",[\"积分\",\"免费\"]]","app_id":"auto-old","app":"超级小爱","amount":974,"first_seen":10,"last_seen":50}),
            json!({"key":"other","app_id":"raccoon","amount":1}),
        ], 100).unwrap();
        // 新 id 名下已有一条同键记录（较晚出现）：合并时保留更早 first_seen 与更晚 last_seen。
        let mut doc: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        // upsert 会用写入时刻覆盖 first_seen，这里手工把旧记录的首次出现时间改早。
        doc["records"]["[\"auto-old\",\"2802645431\",[\"积分\",\"免费\"]]"]["first_seen"] = json!(10);
        doc["records"]["[\"auto-old\",\"2802645431\",[\"积分\",\"免费\"]]"]["last_seen"] = json!(50);
        doc["records"]["[\"auto-new\",\"2802645431\",[\"积分\",\"免费\"]]"] =
            json!({"app_id":"auto-new","app":"超级小爱","amount":1000,"first_seen":80,"last_seen":90});
        fs::write(&p, serde_json::to_string(&doc).unwrap()).unwrap();

        let n = migrate_app_id("auto-old", "auto-new").unwrap();
        assert_eq!(n, 1);
        let doc: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert!(doc["records"].get("[\"auto-old\",\"2802645431\",[\"积分\",\"免费\"]]").is_none());
        let rec = &doc["records"]["[\"auto-new\",\"2802645431\",[\"积分\",\"免费\"]]"];
        assert_eq!(rec["app_id"], "auto-new");
        assert_eq!(rec["first_seen"], 10);
        assert_eq!(rec["last_seen"], 90);
        assert_eq!(doc["records"]["other"]["app_id"], "raccoon", "其他产品的记录不动");
        // 幂等
        assert_eq!(migrate_app_id("auto-old", "auto-new").unwrap(), 0);
        let _ = fs::remove_file(p);
    }

    #[test]
    fn invalid_rows_are_ignored_and_fields_are_whitelisted() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let p = temp_path("clean");
        let out = upsert(&[
            json!({"key":""}),
            json!({"app":"no-key"}),
            json!({"key":"k","app":"X","secret":"drop-me"}),
        ], 50).unwrap();
        assert_eq!(out["received"], 3);
        assert_eq!(out["accepted"], 1);
        let doc: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        let rec = &doc["records"]["k"];
        assert_eq!(rec["app"], "X");
        assert!(rec.get("secret").is_none());
        assert_eq!(rec["first_seen"], 50);
        let _ = fs::remove_file(p);
    }
}
