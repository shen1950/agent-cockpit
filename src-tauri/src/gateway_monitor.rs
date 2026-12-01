//! Bounded, process-local request telemetry. Never stores bodies, keys, URLs or accounts.
use serde_json::{json, Value};
use crate::gateway_cost::Call;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{atomic::{AtomicU64, Ordering}, Mutex, OnceLock};
use std::time::Instant;

const RECENT_LIMIT: usize = 500;
const ACTIVE_LIMIT: usize = 128;
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
#[derive(Default)]
struct Store { active: BTreeMap<u64, Entry>, recent: VecDeque<(Value, Option<Call>)>, omitted: u64 }
fn store() -> &'static Mutex<Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(Store::default()))
}
#[derive(Clone)]
struct Entry { id: u64, model: String, started_at: f64, start: Instant, first_content_ms: Option<f64>, translated: bool }
impl Entry {
    fn view(&self, duration_ms: f64, status: Option<u16>, outcome: &str, output: Option<u64>) -> Value {
        let output = if self.translated { None } else { output };
        let outcome = if self.translated && outcome=="completed" { "unverified" } else { outcome };
        let (owner, model) = self.model.split_once('/').unwrap_or(("", &self.model));
        let generation = self.first_content_ms.filter(|first| duration_ms > *first).map(|first| duration_ms - first);
        json!({"id":self.id,"provider":owner,"model":model,
            "app_id":if owner=="trae" {"traework-cn"} else {owner},
            "started_at":self.started_at,"source_verified":!self.translated,"duration_ms":duration_ms,"first_content_ms":self.first_content_ms,
            "status_code":status,"outcome":outcome,"output_tokens":output,
            "output_tokens_per_second":if outcome=="completed" {output.zip(generation).map(|(n,ms)|n as f64*1000.0/ms)} else {None},
            "end_to_end_tokens_per_second":if outcome=="completed" && duration_ms>0.0 {output.map(|n|n as f64*1000.0/duration_ms)} else {None}})
    }
}
/// An abandoned request is recorded as interrupted, including an early handler return.
pub struct Observation { entry: Option<Entry> }
impl Observation {
    pub fn begin(model: &str) -> Option<Self> {
        let mut state = store().lock().ok()?;
        if state.active.len() >= ACTIVE_LIMIT { state.omitted += 1; return None; }
        let entry = Entry { id:NEXT_ID.fetch_add(1, Ordering::Relaxed),
            model:model.chars().take(256).collect(), started_at:chrono::Utc::now().timestamp_millis() as f64/1000.0,
            start:Instant::now(), first_content_ms:None, translated:false };
        state.active.insert(entry.id, entry.clone());
        Some(Self { entry:Some(entry) })
    }
    pub fn translated(&mut self) {
        if let Some(entry)=self.entry.as_mut() {
            entry.translated=true;
            if let Ok(mut state)=store().lock() { state.active.insert(entry.id,entry.clone()); }
        }
    }
    pub fn first_content(&mut self) {
        let Some(entry) = self.entry.as_mut() else { return; };
        if entry.first_content_ms.is_some() { return; }
        entry.first_content_ms = Some(entry.start.elapsed().as_secs_f64()*1000.0);
        if let Ok(mut state) = store().lock() { state.active.insert(entry.id, entry.clone()); }
    }
    pub(crate) fn first_content_ms(&self) -> Option<f64> {
        self.entry.as_ref().and_then(|entry| entry.first_content_ms)
    }
    pub fn finish(&mut self, status: Option<u16>, outcome: &str, call: Option<&Call>) {
        let Some(entry) = self.entry.take() else { return; };
        if let Ok(mut state) = store().lock() {
            state.active.remove(&entry.id);
            let row = entry.view(entry.start.elapsed().as_secs_f64()*1000.0, status, outcome, call.and_then(Call::output));
            state.recent.push_front((row, call.cloned()));
            state.recent.truncate(RECENT_LIMIT);
        }
    }
}
impl Drop for Observation { fn drop(&mut self) { self.finish(None,"interrupted",None); } }

/// First generated content includes reasoning/tool arguments; HTTP headers, heartbeats and usage are excluded.
pub fn has_content(v: &Value) -> bool {
    let nonempty = |s: &Value| s.as_str().is_some_and(|s| !s.trim().is_empty());
    if matches!(v["type"].as_str(), Some("response.output_text.delta"|"response.reasoning_text.delta"|"response.reasoning_summary_text.delta"|"response.function_call_arguments.delta")) {
        return nonempty(&v["delta"]);
    }
    if v["type"]=="content_block_delta" {
        return ["text","thinking","partial_json"].iter().any(|key|nonempty(&v["delta"][*key]));
    }
    if v["type"]=="content_block_start" { return nonempty(&v["content_block"]["text"]); }
    if v["choices"].as_array().is_some_and(|rows| rows.iter().any(|row| {
        ["content","reasoning_content","reasoning"].iter().any(|key|nonempty(&row["delta"][*key])) ||
        row["delta"]["tool_calls"].as_array().is_some_and(|calls| calls.iter().any(|call|nonempty(&call["function"]["arguments"])))
    })) { return true; }
    v["candidates"].as_array().is_some_and(|rows| rows.iter().any(|row|
        row["content"]["parts"].as_array().is_some_and(|parts|parts.iter().any(|part|nonempty(&part["text"]) || part["functionCall"].is_object()))))
}
pub fn is_terminal(v: &Value) -> bool {
    matches!(v["type"].as_str(),Some("response.completed"|"message_stop"))
}
/// Track every candidate actually seen; one candidate finishing does not complete another.
pub fn observe_candidates(v: &Value, pending: &mut std::collections::BTreeSet<(bool,u64)>) -> bool {
    let mut seen=false;
    for (key,field,gemini) in [("choices","finish_reason",false),("candidates","finishReason",true)] {
        if let Some(rows)=v[key].as_array() {
            for (index,row) in rows.iter().enumerate() {
                seen=true;
                let identity=(gemini,row["index"].as_u64().unwrap_or(index as u64));
                if row[field].as_str().is_some_and(|s|!s.is_empty()) { pending.remove(&identity); }
                else { pending.insert(identity); }
            }
        }
    }
    seen
}
pub fn snapshot() -> Value { crate::usage_dashboard::requests_snapshot(raw_snapshot()) }
fn raw_snapshot() -> Value {
    let Ok(state) = store().lock() else { return json!({"available":false,"reason":"请求监测暂不可用"}); };
    let active:Vec<Value> = state.active.values().rev().map(|entry|
        entry.view(entry.start.elapsed().as_secs_f64()*1000.0,None,"in_progress",None)).collect();
    let recent = state.recent.clone();
    let omitted = state.omitted;
    drop(state);
    let settings = crate::gateway_dispatch::load().ok();
    let recent: Vec<Value> = recent.into_iter().map(|(mut row, call)| {
        if let Some(call) = call {
            let fields = call.metrics(settings.as_ref());
            for key in ["cost_usd","cost_status","uncached_input_tokens","cache_read_tokens","outcome"] {
                row[key] = fields[key].clone();
            }
        } else { row["cost_status"] = json!("missing_usage"); }
        row
    }).collect();
    json!({"available":true,"generated_at":chrono::Utc::now().timestamp_millis() as f64/1000.0,
        "active":active,"recent":recent,"retention_limit":RECENT_LIMIT,"omitted":omitted,
        "scope":"gateway","persistence":"process"})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn heartbeat_role_and_usage_are_not_first_content() {
        for v in [json!({"choices":[{"delta":{"role":"assistant"}}]}),json!({"usage":{"output_tokens":10}}),json!({"type":"response.created"})] { assert!(!has_content(&v)); }
        assert!(has_content(&json!({"choices":[{"delta":{"content":"你好"}}]})));
        assert!(has_content(&json!({"type":"response.function_call_arguments.delta","delta":"{}"})));
        assert!(has_content(&json!({"type":"content_block_delta","delta":{"thinking":"x"}})));
        assert!(has_content(&json!({"candidates":[{"content":{"parts":[{"text":"x"}]}}]})));
    }
    #[test] fn measured_speed_excludes_wait_and_unknown_stays_null() {
        let mut entry=Entry{id:1,model:"trae/test".into(),started_at:1.0,start:Instant::now(),first_content_ms:Some(1000.0),translated:false};
        let row=entry.view(3000.0,Some(200),"completed",Some(100));
        assert_eq!(row["app_id"],"traework-cn"); assert_eq!(row["output_tokens_per_second"],50.0);
        assert!((row["end_to_end_tokens_per_second"].as_f64().unwrap()-100.0/3.0).abs()<0.001);
        assert!(entry.view(3000.0,Some(200),"failed",Some(100))["output_tokens_per_second"].is_null());
        entry.first_content_ms=None;
        assert!(entry.view(3000.0,Some(200),"completed",Some(100))["output_tokens_per_second"].is_null());
        assert!(entry.view(3000.0,Some(200),"completed",None)["end_to_end_tokens_per_second"].is_null());
    }
    #[test] fn translated_zero_and_terminal_are_not_upstream_evidence() {
        let entry=Entry{id:2,model:"translated/model".into(),started_at:1.0,start:Instant::now(),first_content_ms:Some(100.0),translated:true};
        let row=entry.view(1000.0,Some(200),"completed",Some(0));
        assert_eq!(row["outcome"],"unverified");assert_eq!(row["source_verified"],false);
        assert!(row["output_tokens"].is_null());assert!(row["output_tokens_per_second"].is_null());
        assert_eq!(entry.view(1000.0,Some(401),"failed",None)["outcome"],"failed");
    }
    #[test] fn stream_completion_requires_a_terminal_event() {
        assert!(!is_terminal(&json!({"choices":[{"delta":{"content":"x"}}]})));
        assert!(!is_terminal(&json!({"choices":[{"finish_reason":"stop"}]})));
        let mut pending=std::collections::BTreeSet::new();
        assert!(observe_candidates(&json!({"choices":[{"index":0,"delta":{"content":"a"}},{"index":1,"delta":{"content":"b"}}]}),&mut pending));
        observe_candidates(&json!({"choices":[{"index":0,"finish_reason":"stop"}]}),&mut pending);
        assert_eq!(pending.len(),1);
        observe_candidates(&json!({"choices":[{"index":1,"finish_reason":"stop"}]}),&mut pending);
        assert!(pending.is_empty());
        assert!(is_terminal(&json!({"type":"response.completed"})));
        assert!(is_terminal(&json!({"type":"message_stop"})));
    }
    #[test] fn recent_gateway_rows_use_the_same_usage_evidence_as_history() {
        let id = "fixture/cache-accounting";
        let call: Call = serde_json::from_value(json!({"model":id,"ts":100,"outcome":"completed",
            "usage":{"input":0,"input_reported":true,"output":3,"cache_read":100,"cache_write":0}})).unwrap();
        let mut settings = crate::gateway_dispatch::Settings::default();
        settings.prices.insert(id.to_string(),crate::gateway_cost::Rates {
            input:2.0, output:4.0, cache_read:Some(1.0), cache_write:None
        });
        let history = call.metrics(Some(&settings));
        assert_eq!(history["uncached_input_tokens"],0);
        assert_eq!(history["cache_samples"],1);
        assert_eq!(history["cost_usd"],112.0/1e6);
        let mut observation = Observation::begin(id).unwrap();
        let req_id = observation.entry.as_ref().unwrap().id;
        observation.finish(Some(200),"completed",Some(&call));
        let snapshot = raw_snapshot();
        let row = snapshot["recent"].as_array().unwrap().iter().find(|r| r["id"] == req_id).unwrap();
        for key in ["uncached_input_tokens","cache_read_tokens","output_tokens","outcome"] {
            assert_eq!(row[key],history[key]);
        }
        assert!(row.get("cost_status").is_some());
    }
    #[test] fn finish_is_idempotent_and_does_not_leak_active_requests() {
        let mut observation=Observation::begin("test-monitor/model").unwrap();
        let id=observation.entry.as_ref().unwrap().id;
        observation.first_content(); observation.finish(Some(429),"failed",None); observation.finish(Some(200),"completed",None);
        let state=store().lock().unwrap(); assert!(!state.active.contains_key(&id));
        let rows:Vec<_>=state.recent.iter().map(|(row,_)|row).filter(|row|row["id"]==id).collect();
        assert_eq!(rows.len(),1); assert_eq!(rows[0]["status_code"],429);
    }
}
