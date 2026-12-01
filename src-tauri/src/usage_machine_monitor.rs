//! Allowlisted request metadata projected from machine-wide local collectors. No message bodies.
use serde_json::{json, Value};
use std::collections::BTreeMap;
const PER_SOURCE: usize = 400;
const RETAINED: usize = 3000;
fn num(v: &Value) -> Option<f64> { v.as_f64().filter(|n| n.is_finite() && *n >= 0.0) }
fn label(v: &Value, fallback: &str) -> String {
    v.as_str().unwrap_or(fallback).chars().filter(|c| !c.is_control()).take(256).collect()
}
fn digest(s: &str) -> String { crate::wbproxy::hex(&crate::wbproxy::sha256(s.as_bytes())) }
fn stamp(row: &Value) -> f64 { num(&row["request_started_at"]).or_else(||num(&row["timestamp"])).unwrap_or(0.0) }
fn latest(rows: &mut Vec<Value>, limit: usize) {
    rows.sort_by(|a,b|num(&b["started_at"]).unwrap_or(0.0).total_cmp(&num(&a["started_at"]).unwrap_or(0.0)));
    rows.truncate(limit);
}
fn normalize(record: &Value, source: &Value, now: f64) -> Value {
    let app = source["app_id"].as_str().unwrap_or("unknown");
    let family = if matches!(app,"codex"|"codex-desktop") {"codex-family"} else {app};
    let identity = record["dedup_key"].as_str().map(str::to_string).unwrap_or_else(||format!("{}:{}",record["session"],record["id"]));
    let at = num(&record["request_started_at"]).or_else(||num(&record["timestamp"]));
    let mut outcome = record["outcome"].as_str().unwrap_or(if num(&record["failures"]).unwrap_or(0.0)>0.0 {"failed"} else {"recorded"});
    if !matches!(outcome,"completed"|"failed"|"cancelled"|"interrupted"|"in_progress"|"recorded"|"unverified") {outcome="recorded";}
    let mut duration = num(&record["request_duration_ms"]).or_else(|| if num(&record["timing_samples"]).unwrap_or(0.0)>0.0 {num(&record["duration_ms"])} else {None});
    let first = num(&record["first_content_ms"]).or_else(|| if num(&record["ttft_samples"]).unwrap_or(0.0)>0.0 {num(&record["ttft_ms"])} else {None});
    if outcome=="in_progress" {
        if at.map(|t|now-t>900.0 || t>now+5.0).unwrap_or(true) {outcome="unfinished";}
        else if let Some(start)=num(&record["request_started_at"]) {duration=Some(((now-start)*1000.0).max(0.0));}
    }
    let output = match record.get("observed_output_tokens") {
        Some(v)=>num(v),
        None=>if num(&record["exact_tokens"]).unwrap_or(0.0)>0.0 {num(&record["output_tokens"]).filter(|n|*n>0.0)} else {None},
    };
    let usable = matches!(outcome,"completed"|"recorded");
    let phase = if record["phase_timing_compatible"]==false {None} else {duration.zip(first).filter(|(wall,first)|wall>first).map(|(wall,first)|wall-first)};
    let source_id=source["id"].as_str().unwrap_or("");
    let ledger=source_id.ends_with("|proxy-ledger");
    json!({"id":digest(&format!("{family}:{identity}")),"app_id":app,"app_name":label(&source["app_name"],app),
        "source_id":source_id,"source_name":label(&source["source"],"本机日志"),
        "instance_name":label(&source["instance_name"],"本机记录"),"channel":if ledger {"gateway_ledger"} else {"local"},
        "provider":label(&record["provider"],"未记录供应商"),"model":label(&record["model"],"未记录模型"),
        "started_at":at,"observed_at":num(&record["timestamp"]),"date":label(&record["date"],""),
        "time_basis":if num(&record["request_started_at"]).is_some(){"client_request_start"}else{"log_record_time"},
        "duration_ms":duration,"first_content_ms":first,"output_tokens":output,
        "input_tokens":if record["usage_recorded"]==true{num(&record["input_tokens"])}else{None},
        "cached_tokens":num(&record["cached_tokens"]),"cache_read_tokens":num(&record["cache_read_tokens"]),
        "uncached_input_tokens":num(&record["uncached_input_tokens"]),
        "cost_usd":num(&record["cost_usd"]),
        "cost_status":if ledger {record["cost_status"].as_str().unwrap_or("missing_usage")} else {"local"},
        "exact_tokens":num(&record["exact_tokens"]),"estimated_tokens":num(&record["estimated_tokens"]),
        "outcome":outcome,"status_code":num(&record["status_code"]).filter(|n|(100.0..=599.0).contains(n)),
        "record_basis":label(&record["record_basis"],if ledger{"gateway_ledger"}else{"usage_record"}),
        "state_basis":"client_record","phase_timing_compatible":record["phase_timing_compatible"]!=false,"output_tokens_per_second":if usable{output.zip(phase).map(|(o,ms)|o*1000.0/ms)}else{None},
        "end_to_end_tokens_per_second":if usable{output.zip(duration.filter(|ms|*ms>0.0)).map(|(o,ms)|o*1000.0/ms)}else{None}})
}
pub(super) fn bounded(records: &[Value], source: &Value, now: f64) -> Vec<Value> {
    let mut sorted:Vec<_>=records.iter().collect();
    sorted.sort_by(|a,b|stamp(b).total_cmp(&stamp(a)));
    sorted.into_iter().take(PER_SOURCE).map(|record|normalize(record,source,now)).collect()
}
pub(super) fn bounded_refs(records: &[&Value], source: &Value, now: f64) -> Vec<Value> {
    let mut sorted=records.to_vec();sorted.sort_by(|a,b|stamp(b).total_cmp(&stamp(a)));
    sorted.into_iter().take(PER_SOURCE).map(|record|normalize(record,source,now)).collect()
}
/// Consume the ephemeral projections before daily source summaries reach the WebView.
pub(super) fn from_sources(sources: &mut [Value], now: f64) -> Value {
    let mut global=Vec::new();let mut by_source=BTreeMap::new();let mut by_app=BTreeMap::<String,Vec<Value>>::new();let mut coverage=Vec::new();
    for source in sources {
        let id=source["id"].as_str().unwrap_or("").to_string();let app=source["app_id"].as_str().unwrap_or("unknown").to_string();
        let take=|source:&mut Value,key:&str|->Vec<Value>{source.as_object_mut().and_then(|o|o.remove(key)).and_then(|v|v.as_array().cloned()).unwrap_or_default()};
        let own=take(source,"_monitor_source");let scoped=take(source,"_monitor_app");let all=take(source,"_monitor_global");
        let readable=!own.is_empty();let ledger=id.ends_with("|proxy-ledger");
        coverage.push(json!({"id":id,"app_id":app,"app_name":source["app_name"],"source_name":source["source"],
            "instance_name":source["instance_name"],"channel":if ledger{"gateway_ledger"}else{"local"},
            "status":source["status"],"readable":readable,"retained_records":own.len(),"record_count":source["record_count"],
            "timed_records":source["timed_records"],"first_content_records":source["first_content_records"],
            "usage_records":source["usage_records"],"unreadable_files":source["unreadable_files"],
            "reason":source.get("reason").unwrap_or(&source["coverage"]),"sampled_at":now}));
        by_source.insert(id,own);
        if !ledger || source["count_in_total"]!=false {by_app.entry(app).or_default().extend(scoped);}
        // The ledger is already excluded from totals when local history can overlap it.
        if source["count_in_total"]!=false && source["status"]!="duplicate" {global.extend(all);}
    }
    for rows in by_app.values_mut(){latest(rows,RETAINED);}
    latest(&mut global,RETAINED);
    let (active,recent):(Vec<_>,Vec<_>)=global.into_iter().partition(|row|row["outcome"]=="in_progress");
    json!({"scope":"machine","available":true,"sampled_at":now,"generated_at":now,
        "active":active,"recent":recent,"by_source":by_source,"by_app":by_app,"coverage":coverage,
        "retention_limit":RETAINED,"per_source_limit":PER_SOURCE,"local_poll_seconds":super::COLLECT_INTERVAL_SEC})
}
pub(super) fn with_gateway(mut local: Value, gateway: Value, now: f64) -> Value {
    if !local.is_object(){local=json!({"scope":"machine","available":false,"active":[],"recent":[],"coverage":[],"reason":"正在读取整机客户端日志与请求库"});}
    local["generated_at"]=json!(now);local["gateway"]=gateway;
    local
}

#[cfg(test)]
mod tests {
    use super::*;
    fn source()->Value{json!({"id":"dsh|profile","app_id":"dsh","app_name":"DeepSeek Harness","source":"会话日志","status":"ready"})}
    #[test]fn machine_projection_exports_only_allowed_metadata_and_preserves_unknown_output(){
        let row=normalize(&json!({"id":"a","session":"s","timestamp":100,"request_duration_ms":1000,
            "observed_output_tokens":null,"outcome":"completed","exact_tokens":100,"output_tokens":0,
            "api_key":"must-not-leak","prompt":"private content","model":{"credential":"private"}}),&source(),101.0);
        assert!(row["output_tokens"].is_null());assert!(row["end_to_end_tokens_per_second"].is_null());
        let wire=row.to_string();assert!(!wire.contains("must-not-leak"));assert!(!wire.contains("private content"));assert!(!wire.contains("credential"));
    }
    #[test]fn direct_log_timing_and_zero_output_are_real_and_stale_pending_is_not_live(){
        let row=normalize(&json!({"id":"a","session":"s","timestamp":100,"request_duration_ms":3000,
            "first_content_ms":1000,"observed_output_tokens":100,"outcome":"completed"}),&source(),101.0);
        assert_eq!(row["channel"],"local");assert_eq!(row["output_tokens_per_second"],50.0);
        let zero=normalize(&json!({"id":"z","timestamp":100,"request_duration_ms":1000,"observed_output_tokens":0,"outcome":"recorded"}),&source(),101.0);
        assert_eq!(zero["end_to_end_tokens_per_second"],0.0);
        let stale=normalize(&json!({"id":"p","request_started_at":1,"outcome":"in_progress"}),&source(),1000.0);
        assert_eq!(stale["outcome"],"unfinished");
    }
    #[test]fn all_sources_and_narrow_views_survive_without_leaking_internal_rows(){
        let mut s=source();let row=normalize(&json!({"id":"a","timestamp":100,"session":"s","outcome":"recorded"}),&s,101.0);
        for key in ["_monitor_source","_monitor_app","_monitor_global"]{s[key]=json!([row.clone()]);}
        let mut sources=vec![s,json!({"id":"encrypted","app_id":"unknown","status":"unavailable","reason":"无可读记录"})];
        let frame=from_sources(&mut sources,101.0);
        assert_eq!(frame["recent"].as_array().unwrap().len(),1);assert_eq!(frame["coverage"].as_array().unwrap().len(),2);
        assert_eq!(frame["by_source"]["dsh|profile"].as_array().unwrap().len(),1);
        assert!(sources[0].get("_monitor_source").is_none());
        let merged=with_gateway(frame,json!({"active":[],"recent":[{"id":"overlap"}]}),102.0);
        assert_eq!(merged["recent"].as_array().unwrap().len(),1,"live gateway history is not added twice");
        assert_eq!(merged["gateway"]["recent"].as_array().unwrap().len(),1);
    }
}
