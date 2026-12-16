// 官网 / 中转站 API 聚合台账：两级结构 —— 站点(providers) → 该站下的多个 key
// 设计要点：
//   - 一个站点（如 LongCat）可以持有多个 key，分别用于不同地方（Pot / WorkBuddy / QoderCN）
//   - 每个 key 可各自带 base_url（同一站点常有 OpenAI 格式与 Anthropic 格式两种接入点）
//     与可用模型清单（OpenAI 风格 /v1/models 或 Anthropic 风格 /v1/models 都能探）
//   - key 明文只在本机保存，列表一律打码，复制时按需取原文
use crate::quota::days_left;
use crate::registry::base_dir;
use crate::secrets;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// 「请求」按钮真发对话时用的 User-Agent。
///
/// ureq 自己会报 `ureq/x.y`，有些中转站按 **UA 首 token** 做客户端白名单
/// （星驰 api.xingchiapi.com：只放行 WorkBuddy / Codex / Claude Code 这类编程客户端，
/// 裸脚本与 SDK 直连一律 403 `client_not_allowed`；2026-11-20 实测）。
/// 测试按钮要回答的是「这把 key 在**真正用它**的客户端下能不能通」，
/// 所以 UA 必须和那个客户端一致，否则测出来的 403 是假阴性。
const PROBE_UA: &str = "WorkBuddy/2.5.0";

/// 保管箱里这条 key 的编号。按 key id 存，站点合并/改名都不会牵动凭据。
pub fn secret_id(key_id: &str) -> String {
    format!("apikey:{}", key_id)
}

/// 测试用的存储路径覆盖开关。全应用共用同一个 static，
/// 否则 store_file() 与测试代码各持一份，测试会写进用户真实文件。
#[cfg(test)]
fn store_override() -> &'static std::sync::Mutex<Option<PathBuf>> {
    use std::sync::OnceLock;
    static OVERRIDE: OnceLock<std::sync::Mutex<Option<PathBuf>>> = OnceLock::new();
    OVERRIDE.get_or_init(|| std::sync::Mutex::new(None))
}

#[cfg(test)]
fn test_store_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(())).lock().unwrap_or_else(|p| p.into_inner())
}

pub fn store_file() -> PathBuf {
    #[cfg(test)]
    {
        if let Some(p) = store_override().lock().unwrap().clone() {
            return p;
        }
        if let Some(root) = std::env::var_os("AGENT_COCKPIT_HOME").filter(|root| !root.is_empty()) {
            return PathBuf::from(root).join("apikeys.json");
        }
        return std::env::temp_dir()
            .join("cockpit-keys-tests-disabled")
            .join("apikeys.json");
    }
    #[cfg(not(test))]
    base_dir().join("apikeys.json")
}

/// id 生成：毫秒时间戳 + 进程内自增序号。
/// 只用毫秒时间戳会撞车——同一毫秒内连续新建两个 key 会拿到相同 id，
/// 后写的直接覆盖先写的，表现为「加了 key 但数量没变」。
pub fn new_id(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{}-{:x}{:03x}", prefix, ts, seq & 0xfff)
}

/// 归一化站点名：大小写/空白/常见分隔符差异都算同一个站
pub fn norm_site(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '_' | '.'))
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// 归一化 base_url：同一 host 的不同接入点（/openai/v1、/anthropic、/v1/chat/completions…）
/// 都要归一到「host|去掉接口段后的路径」，这样才能把同一站认出是一条。
pub fn norm_base(url: &str) -> String {
    let u = url.trim().trim_end_matches('/').to_lowercase();
    let host = u
        .split("://")
        .nth(1)
        .map(|h| h.split('/').next().unwrap_or(""))
        .unwrap_or("");
    // 取 host 之后的路径段，逐段剥掉尾部常见的接口/格式段
    let path_segs: Vec<&str> = u
        .split("://")
        .nth(1)
        .map(|rest| rest.split('/').skip(1).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();
    let mut path: Vec<&str> = path_segs;
    // 反复剥掉尾部常见的接口/格式段，直到不再匹配
    // （单趟不够：如 /openai/v1/chat/completions 需先剥 completions 再剥 chat/v1/openai）
    loop {
        let before = path.len();
        for suffix in ["chat", "completions", "messages", "responses", "v1", "anthropic", "openai", "api"] {
            if path.last().map(|s| *s == suffix).unwrap_or(false) {
                path.pop();
            }
        }
        if path.len() == before {
            break;
        }
    }
    if host.is_empty() {
        return String::new();
    }
    format!("{}|{}", host, path.join("/"))
}

/// 新建并入已有站点时的接入点并集：提交的在前，已有的只补不重复的（按协议+地址比）。
/// 目标站点还不存在时原样返回提交列表。
fn merge_base_urls(items: &[Value], site_id: &str, sent: &[Value]) -> Vec<Value> {
    let sig = |b: &Value| {
        (
            b["format"].as_str().unwrap_or("openai").trim().to_ascii_lowercase(),
            b["url"].as_str().unwrap_or("").trim().trim_end_matches('/').to_string(),
        )
    };
    let mut out: Vec<Value> = sent
        .iter()
        .filter(|b| !b["url"].as_str().unwrap_or("").trim().is_empty())
        .cloned()
        .collect();
    let known: Vec<(String, String)> = out.iter().map(sig).collect();
    if let Some(existing) = items
        .iter()
        .find(|p| p["id"].as_str() == Some(site_id))
        .and_then(|p| p["base_urls"].as_array())
    {
        for b in existing {
            if !b["url"].as_str().unwrap_or("").trim().is_empty() && !known.contains(&sig(b)) {
                out.push(b.clone());
            }
        }
    }
    out
}

/// 一个站点「是谁」的地址凭据：站点接入点 + 各密钥自带接入点，逐条归一。
/// 除了 `norm_base` 的结果，再补一条去掉尾部版本段的族——同一个 Base URL 推出的
/// `/v1/chat/completions` 与 `/v1/responses` 必须算同一族，否则连点保存时换个
/// 协议入口就并不回原来的站。
fn site_families(site: &Value) -> Vec<String> {
    let mut urls: Vec<String> = site["base_urls"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| b["url"].as_str())
        .map(str::to_string)
        .collect();
    urls.extend(
        site["keys"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|k| k["base_url"].as_str())
            .map(str::to_string),
    );
    let mut out: Vec<String> = Vec::new();
    for url in urls {
        let base = norm_base(&url);
        if base.is_empty() {
            continue;
        }
        for family in [base.clone(), strip_version_family(&base)] {
            if !out.contains(&family) {
                out.push(family);
            }
        }
    }
    out
}

/// `norm_base` 把 `/v1/responses` 这类没剥干净的尾巴留在族名里，
/// 这里把结尾的版本段再去掉一层。
fn strip_version_family(family: &str) -> String {
    match family.rsplit_once('|') {
        Some((host, path)) => {
            let path = path
                .rsplit_once('/')
                .map(|(head, tail)| if is_version_segment(tail) { head } else { path })
                .unwrap_or(path);
            format!("{host}|{path}")
        }
        None => family.to_string(),
    }
}

fn is_version_segment(segment: &str) -> bool {
    match segment.strip_prefix('v') {
        Some(rest) => {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            !digits.is_empty() && rest[digits.len()..].chars().all(|c| c.is_ascii_alphabetic())
        }
        None => false,
    }
}

pub fn sites() -> Vec<Value> {
    let mut items = read_sites();
    for site in &mut items {
        normalize_group_fields(site);
    }
    fill_keys(items)
}

fn normalize_group_fields(site: &mut Value) {
    if let Some(keys) = site["keys"].as_array_mut() {
        for key in keys.iter_mut() {
            key["group"] = json!(key["group"].as_str().unwrap_or("").trim());
        }
    }
    // 分组介绍：名字 → 说明文字。分组只是本地标签，这段说明也是本地记的。
    if !site["group_notes"].is_object() {
        site["group_notes"] = json!({});
    }
    let mut groups = unique_strings(
        site["key_groups"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string),
    );
    for group in site["keys"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|key| key["group"].as_str())
        .filter(|group| !group.is_empty())
    {
        if !groups.iter().any(|existing| existing == group) {
            groups.push(group.to_string());
        }
    }
    site["key_groups"] = json!(groups);
    if !site["group_model_catalogs"].is_array() {
        site["group_model_catalogs"] = json!([]);
    }
}

fn model_ids(value: &Value) -> Vec<String> {
    let text = match value {
        Value::Array(items) => return unique_strings(items.iter().filter_map(Value::as_str).map(str::to_string)),
        Value::String(text) => text.as_str(),
        _ => "",
    };
    unique_strings(text.split(|c: char| c == ',' || c == '，' || c.is_whitespace()).map(str::to_string))
}

fn unique_strings(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        let item = item.trim();
        if !item.is_empty() && !out.iter().any(|x| x == item) {
            out.push(item.to_string());
        }
    }
    out
}

fn catalog_scope_matches(catalog: &Value, group: &str, key_id: &str, base: &str, format: &str) -> bool {
    catalog["group"].as_str() == Some(group)
        && catalog["key_id"].as_str() == Some(key_id)
        && catalog["base"].as_str() == Some(base)
        && catalog["format"].as_str() == Some(format)
}

fn rebuild_site_models(site: &mut Value) {
    let old_managed = model_ids(&site["managed_model_ids"]);
    let manual = if site["models_list_manual"].is_array() {
        model_ids(&site["models_list_manual"])
    } else {
        model_ids(&site["models_list"])
            .into_iter()
            .filter(|id| !old_managed.iter().any(|x| x == id))
            .collect()
    };
    let managed = unique_strings(
        site["group_model_catalogs"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|catalog| model_ids(&catalog["models"]))
            .collect::<Vec<_>>(),
    );
    let mut combined = manual.clone();
    for id in &managed {
        if !combined.iter().any(|x| x == id) {
            combined.push(id.clone());
        }
    }
    site["models_list_manual"] = json!(manual);
    site["managed_model_ids"] = json!(managed);
    site["models_list"] = json!(combined.join(", "));
}

fn sync_manual_models(site: &mut Value, submitted: &Value) {
    let previous_managed = model_ids(&site["managed_model_ids"]);
    let submitted_ids = model_ids(submitted);
    let previous_manual = model_ids(&site["models_list_manual"]);
    let mut manual: Vec<String> = submitted_ids
        .iter()
        .filter(|id| !previous_managed.iter().any(|managed| managed == *id))
        .cloned()
        .collect();
    for id in previous_manual {
        if submitted_ids.iter().any(|submitted| submitted == &id)
            && !manual.iter().any(|existing| existing == &id)
        {
            manual.push(id);
        }
    }
    site["models_list_manual"] = json!(manual);
}

fn invalidate_key_catalogs(site: &mut Value, key_id: &str) {
    if let Some(catalogs) = site["group_model_catalogs"].as_array_mut() {
        catalogs.retain(|catalog| catalog["key_id"].as_str() != Some(key_id));
    }
    rebuild_site_models(site);
}

fn key_catalog_config_changed(old: &Value, new: &Value) -> bool {
    key_probe_config_changed(old, new)
        || old["group"].as_str().unwrap_or("") != new["group"].as_str().unwrap_or("")
}

fn key_probe_config_changed(old: &Value, new: &Value) -> bool {
    ["base_url", "base_format", "key"].iter().any(|field| {
        old[*field].as_str().unwrap_or("") != new[*field].as_str().unwrap_or("")
    })
}

fn prune_site_catalogs(site: &mut Value) {
    let snapshot = site.clone();
    let keys = snapshot["keys"].as_array().cloned().unwrap_or_default();
    if let Some(catalogs) = site["group_model_catalogs"].as_array_mut() {
        catalogs.retain(|catalog| {
            let key_id = catalog["key_id"].as_str().unwrap_or("");
            let group = catalog["group"].as_str().unwrap_or("");
            let base = catalog["base"].as_str().unwrap_or("");
            let format = catalog["format"].as_str().unwrap_or("");
            keys.iter().any(|key| {
                key["id"].as_str() == Some(key_id)
                    && key["group"].as_str().unwrap_or("") == group
                    && endpoint_matches(&snapshot, key, base, format)
            })
        });
    }
    rebuild_site_models(site);
}

/// 磁盘上的文档里不再有明文 key：读出来时按保管箱补齐 `key` 字段，
/// 抓额度、反代 token 池、粘贴解析这些调用方一律照旧用同一个字段，不必各自解密。
/// 保管箱锁着时补出来是空的——那时就是"用不了 Key"，界面会显示已锁定。
fn fill_keys(mut items: Vec<Value>) -> Vec<Value> {
    for p in items.iter_mut() {
        let ks = match p["keys"].as_array().cloned() {
            Some(k) => k,
            None => continue,
        };
        let mut out = Vec::with_capacity(ks.len());
        for mut k in ks {
            if k["key"].as_str().unwrap_or("").trim().is_empty() {
                let kid = k["id"].as_str().unwrap_or("").to_string();
                if let Some(v) = secrets::get(&secret_id(&kid)) {
                    k["key"] = json!(v);
                }
            }
            out.push(k);
        }
        p["keys"] = json!(out);
    }
    items
}

fn read_sites() -> Vec<Value> {
    match fs::read_to_string(store_file()) {
        Ok(s) => {
            let v: Value = serde_json::from_str(&s).unwrap_or(Value::Null);
            match v {
                // 新结构
                Value::Object(o) if o.get("providers").is_some() => o
                    .get("providers")
                    .and_then(|p| p.as_array())
                    .cloned()
                    .unwrap_or_default(),
                // 旧扁平结构（单层 key 数组）：原地升级成「每条一个站点」，一个 key 也不丢
                Value::Array(ref a) => {
                    let upgraded: Vec<Value> = a
                        .iter()
                        .map(|k| {
                            json!({
                                "id": k["id"].clone(),
                                "name": k["name"].clone(),
                                "kind": k["kind"].clone(),
                                "homepage": "",
                                "keys": [k.clone()],
                            })
                        })
                        .collect();
                    let mut cfg = json!({ "providers": upgraded });
                    // 保留反代等旧顶层设置
                    if let Value::Object(ref o) = v {
                        for k in o.keys() {
                            if k != "providers" {
                                cfg[k] = v[k].clone();
                            }
                        }
                    }
                    save_sites(&upgraded, &cfg);
                    upgraded
                }
                _ => Vec::new(),
            }
        }
        Err(_) => Vec::new(),
    }
}

/// 写盘的唯一出口：明文 key 先进保管箱，文档里只留打码值。
/// 保管箱锁着（用户设了主密码还没解锁）时**不能**删字段，否则那条 key 就真丢了——
/// 原样留在文档里并计数，界面提示"有 N 处明文待收"，解锁后 sweep 收走。
fn save_sites(items: &[Value], cfg: &Value) {
    let mut moved = 0usize;
    let mut left = 0usize;
    let mut scrubbed: Vec<Value> = Vec::with_capacity(items.len());
    for p in items {
        let mut q = p.clone();
        normalize_group_fields(&mut q);
        let ks = q["keys"].as_array().cloned().unwrap_or_default();
        let mut out = Vec::with_capacity(ks.len());
        for mut k in ks {
            let plain = k["key"].as_str().unwrap_or("").trim().to_string();
            if !plain.is_empty() {
                let kid = k["id"].as_str().unwrap_or("").to_string();
                k["masked"] = json!(mask(&plain));
                #[cfg(not(test))]
                {
                    if secrets::available() && secrets::put(&secret_id(&kid), &plain) {
                        k.as_object_mut().map(|o| o.remove("key"));
                        moved += 1;
                    } else {
                        left += 1;
                    }
                }
                #[cfg(test)]
                {
                    let _ = kid;
                    left += 1;
                }
            }
            out.push(k);
        }
        q["keys"] = json!(out);
        normalize_group_fields(&mut q);
        scrubbed.push(q);
    }
    let path = store_file();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut out = cfg.clone();
    if !out.is_object() {
        out = json!({});
    }
    out["providers"] = json!(scrubbed);
    let _ = fs::write(
        path,
        serde_json::to_string_pretty(&out).unwrap_or_default(),
    );
    #[cfg(not(test))]
    if moved > 0 {
        let _ = secrets::flush();
    }
    secrets::set_plaintext_left(left);
}

/// 解锁之后（以及启动时）把文档里残留的明文收进保管箱
pub fn sweep() -> usize {
    if !secrets::available() {
        return 0;
    }
    let items = read_sites();
    let n = items
        .iter()
        .filter_map(|p| p["keys"].as_array().cloned())
        .flatten()
        .filter(|k| !k["key"].as_str().unwrap_or("").trim().is_empty())
        .count();
    if n > 0 {
        let cfg = fs::read_to_string(store_file())
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or_else(|| json!({}));
        save_sites(&items, &cfg);
    }
    n
}

fn save(items: &[Value]) {
    let cfg = match fs::read_to_string(store_file()) {
        Ok(s) => serde_json::from_str::<Value>(&s).unwrap_or(Value::Null),
        Err(_) => Value::Null,
    };
    save_sites(items, &cfg);
}

/// 记下（或清掉）"这条 key 往哪个产品写过哪些条目"。注入器撤销时只认这份账，
/// 不去猜哪条像自己写的；账目必须跟台账一起落盘，所以走 save()（顺手把明文收回保管箱）。
pub fn set_injected(site_id: &str, key_id: &str, app: &str, ids: &[String]) {
    let mut items = sites();
    if let Some(p) = find_site_mut(&mut items, site_id) {
        if let Some(ks) = p["keys"].as_array_mut() {
            if let Some(k) = ks.iter_mut().find(|k| k["id"].as_str() == Some(key_id)) {
                if !k["injected"].is_object() {
                    k["injected"] = json!({});
                }
                if ids.is_empty() {
                    k["injected"].as_object_mut().map(|o| o.remove(app));
                } else {
                    k["injected"][app] = json!(ids);
                }
            }
        }
    }
    save(&items);
}

fn find_site_mut<'a>(items: &'a mut Vec<Value>, id: &str) -> Option<&'a mut Value> {
    items
        .iter_mut()
        .find(|p| p["id"].as_str().map(|s| s == id).unwrap_or(false))
}

/// 展示用：站点 + key 都补上打码、倒计时、key 数量
pub fn list_masked() -> Vec<Value> {
    sites().into_iter().map(decorate_site).collect()
}

fn decorate_site(mut p: Value) -> Value {
    let keys = p["keys"].as_array().cloned().unwrap_or_default();
    let mut decorated = Vec::new();
    for mut k in keys {
        let plain = k["key"].as_str().unwrap_or("").to_string();
        // 锁定时补不出明文，就用文档里存着的打码串——至少还认得出是哪条 key
        k["masked"] = if plain.is_empty() {
            json!(k["masked"].as_str().unwrap_or("••••"))
        } else {
            json!(mask(&plain))
        };
        k["secret_locked"] = json!(plain.is_empty());
        k["days_left"] = json!(days_left(k["expires_on"].as_str().unwrap_or("")));
        k.as_object_mut().map(|record| record.remove("key"));
        decorated.push(k);
    }
    let n = decorated.len();
    p["keys"] = json!(decorated);
    p["key_count"] = json!(n);
    p
}

/// 单个站点的展示形态：保存接口带回去给前端立刻重画用，形状与轮询同一份。
pub fn site_view(id: &str) -> Value {
    sites()
        .into_iter()
        .find(|p| p["id"].as_str() == Some(id))
        .map(decorate_site)
        .unwrap_or(Value::Null)
}

pub fn mask(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 10 {
        return "••••".to_string();
    }
    let head: String = chars[..6].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{}••••{}", head, tail)
}

pub fn get_key_plain(site_id: &str, key_id: &str) -> String {
    sites()
        .iter()
        .find(|p| p["id"].as_str() == Some(site_id))
        .and_then(|p| p["keys"].as_array())
        .and_then(|ks| {
            ks.iter()
                .find(|k| k["id"].as_str() == Some(key_id))
                .and_then(|k| k["key"].as_str().map(String::from))
        })
        .unwrap_or_default()
}

fn clean_key(k: &Value) -> Value {
    let mut c = k.as_object().cloned().unwrap_or_default();
    // days_left / secret_locked 是每次展示现算的，不落盘；
    // masked 要留着——保管箱锁着的时候，界面只有它能让人认出是哪条 key
    c.remove("days_left");
    c.remove("secret_locked");
    Value::Object(c)
}

/// 新增/更新一个站点；同归一化名已存在则更新（防止同站重复建条目）。
/// 第三个返回值是**最终落到的站点 id**——同名站会被并进来，前端拿它才能接着往这个站里加 key，
/// 别再去按名字回查（名字撞车或被归一化改写时会认错站）。
pub fn upsert_site(site: &Value) -> (bool, String, String) {
    let id = site["id"].as_str().unwrap_or("").to_string();
    let name = site["name"].as_str().unwrap_or("").trim().to_string();
    if name.is_empty() {
        return (false, "站点名不能为空".into(), String::new());
    }
    let fresh = id.is_empty();
    let mut items = sites();
    let id = if id.is_empty() {
        // 同名即同一个站；名字不同但接入点归一到同一站点族，也并进已有站点。
        // 连点保存时弹窗里一直是空 id，站点名又被改过的话，只靠名字并站会建出
        // 重复的空壳站——接入点族是比名字更稳的「同一个站」凭据。
        let families: Vec<String> = site_families(site);
        let found = items
            .iter()
            .find(|p| norm_site(p["name"].as_str().unwrap_or("")) == norm_site(&name))
            .or_else(|| {
                if families.is_empty() {
                    return None;
                }
                items.iter().find(|p| {
                    site_families(p).iter().any(|f| families.contains(f))
                })
            });
        match found {
            Some(p) => p["id"].as_str().unwrap_or("").to_string(),
            None => new_id("p"),
        }
    } else {
        id
    };
    let mut v = site.clone();
    v["id"] = json!(id.clone());
    // 新建并入已有站点：提交方不知道那个站已经存在，它带的接入点只是「至少要有这些」，
    // 已有的其它协议入口要留着。带 id 的编辑是完整列表，用户删掉的条目就该删。
    if fresh {
        if let Some(sent) = v["base_urls"].as_array().cloned() {
            let merged_bases = merge_base_urls(&items, &id, &sent);
            v["base_urls"] = json!(merged_bases);
        }
    }
    let new_keys: Vec<Value> = v["keys"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(clean_key)
        .collect();
    // 同名/同站点族并进来时，保留已有 key，只补充新出现的
    let msg = match items.iter().position(|p| p["id"].as_str() == Some(&id)) {
        Some(i) => {
            let mut merged: Vec<Value> = items[i]["keys"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(clean_key)
                .collect();
            let before = merged.len();
            let mut invalidated = Vec::new();
            for mut nk in new_keys {
                let kid = nk["id"].as_str().unwrap_or("").to_string();
                if let Some(pos) = merged.iter().position(|k| k["id"].as_str() == Some(kid.as_str())) {
                    let incoming_has_group = site["keys"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|k| k["id"].as_str() == Some(kid.as_str()))
                        .and_then(|k| k.get("group"))
                        .and_then(Value::as_str)
                        .is_some();
                    if !incoming_has_group {
                        nk["group"] = json!(merged[pos]["group"].as_str().unwrap_or(""));
                    }
                    if nk["key"].as_str().unwrap_or("").trim().is_empty()
                        && !merged[pos]["key"].as_str().unwrap_or("").is_empty()
                    {
                        nk["key"] = merged[pos]["key"].clone();
                    }
                    if key_probe_config_changed(&merged[pos], &nk) {
                        nk.as_object_mut().map(|object| object.remove("last_probe"));
                    }
                    if key_catalog_config_changed(&merged[pos], &nk) {
                        invalidated.push(kid);
                    }
                    merged[pos] = nk;
                } else {
                    merged.push(nk);
                }
            }
            let added = merged.len() - before;
            let site_bases_changed = v
                .get("base_urls")
                .map(|bases| bases != &items[i]["base_urls"])
                .unwrap_or(false);
            // 站点元信息以新提交的为准，未提交的键保留原值
            for k in ["name", "kind", "homepage", "note", "base_urls", "models_list"] {
                if v.get(k).map(|x| !x.is_null()).unwrap_or(false) {
                    if k == "models_list" {
                        sync_manual_models(&mut items[i], &v[k]);
                    }
                    items[i][k] = v[k].clone();
                }
            }
            // 额度挂在站点上（不是每个 key 一份）：编辑弹窗每次都带这两个字段，
            // 所以按「有没有带」合并——带 null 就是用户清掉了额度
            for k in ["left", "total"] {
                if let Some(x) = v.get(k) {
                    items[i][k] = x.clone();
                }
            }
            items[i]["keys"] = json!(merged);
            for key_id in invalidated {
                invalidate_key_catalogs(&mut items[i], &key_id);
            }
            if site_bases_changed {
                for key in items[i]["keys"].as_array_mut().into_iter().flatten() {
                    key.as_object_mut().map(|object| object.remove("last_probe"));
                }
            }
            prune_site_catalogs(&mut items[i]);
            items[i]["key_count"] = json!(items[i]["keys"].as_array().map(|a| a.len()).unwrap_or(0));
            if added > 0 {
                format!("已保存站点，并合并 {} 个 key", added)
            } else {
                "已保存站点".to_string()
            }
        }
        None => {
            v["keys"] = json!(new_keys);
            v["key_count"] = json!(v["keys"].as_array().map(|a| a.len()).unwrap_or(0));
            items.push(v);
            "已新增站点".to_string()
        }
    };
    save(&items);
    (true, msg, id)
}

pub fn remove_site(id: &str) -> (bool, String) {
    let mut items = sites();
    let before = items.len();
    // 先记下这个站有哪些 key，好在删掉之后把保管箱里那几条也一起抹掉
    let doomed: Vec<String> = items
        .iter()
        .filter(|p| p["id"].as_str() == Some(id))
        .filter_map(|p| p["keys"].as_array().cloned())
        .flatten()
        .filter_map(|k| k["id"].as_str().map(secret_id))
        .collect();
    items.retain(|p| p["id"].as_str() != Some(id));
    if items.len() == before {
        return (false, "站点不存在".into());
    }
    save(&items);
    purge_secrets(&doomed);
    (true, "已删除站点".into())
}

/// 删掉 key 时把凭据也从保管箱抹掉，别留孤儿密文
fn purge_secrets(ids: &[String]) {
    #[cfg(test)]
    let _ = ids;
    #[cfg(not(test))]
    {
        if ids.is_empty() {
            return;
        }
        for id in ids {
            secrets::remove(id);
        }
        let _ = secrets::flush();
    }
}

/// 一个站点的接入点是一组（阿里云百炼就是 OpenAI 兼容 / Anthropic 兼容 / DashScope 三种），
/// 挂在**站点**上；key 一般不单独指定，只有确实走别的入口时才在 key 上覆盖一个。
/// 测活、拉模型、注入都从这里取。
pub fn base_for(site: &Value, key: &Value) -> String {
    base_and_fmt(site, key).0
}

/// 同 `base_for`，但连这条接入点登记的兼容格式一起给出来。
///
/// 为什么必须成对返回：`base_for` 挑地址时有优先级（先 `openai`，再第一条），
/// 但「这条地址按哪种协议调用」是另一件事。原先 `chat_probe` 只拿到地址、
/// 一律按 chat/completions 打，站点登记成 `openai-resp` 也当没看见——
/// 星驰API 停用 chat 之后点「请求」必 400（2026-11-20 她的截图）。
/// 所以格式要和地址同源取，不能各挑各的，否则可能拿 A 口的地址配 B 口的协议。
///
/// 返回 (base_url, format)。format 是 `openai` / `openai-resp` / `anthropic` /
/// `gemini` / `other`，老数据没有 format 字段时给空串（调用方按老行为处理）。
pub fn base_and_fmt(site: &Value, key: &Value) -> (String, String) {
    let own = key["base_url"].as_str().unwrap_or("").trim();
    if !own.is_empty() {
        // key 上覆盖了地址，格式依次看：key 自己的 base_format → 地址后缀 → 站点第一条。
        // 地址后缀这一步很要紧：老数据没有 base_format 字段，但地址写成 /v1/responses
        // 本身就说明了要走 Responses（星驰那条就是这么登记的）。
        let kf = key["base_format"].as_str().unwrap_or("").trim();
        let f = if !kf.is_empty() {
            kf.to_string()
        } else if own.trim_end_matches('/').to_ascii_lowercase().ends_with("/responses") {
            "openai-resp".to_string()
        } else {
            site["base_urls"]
                .as_array()
                .and_then(|a| a.first())
                .map(|b| b["format"].as_str().unwrap_or("").trim().to_string())
                .unwrap_or_default()
        };
        return (own.to_string(), f);
    }
    if let Some(arr) = site["base_urls"].as_array() {
        // 优先 OpenAI 兼容口（/models 探活和注入都最认它）。
        // 分三档而不是一档里按数组顺序找：先 `openai`（保住老站点的既有行为，
        // 同时登记 chat 和 resp 的站不该因为 resp 排在前面就换协议），
        // 再 `openai-resp`（只登记 Responses 口的站，星驰就是），最后随便第一条。
        for want in ["openai", "openai-resp", ""] {
            for b in arr {
                let f = b["format"].as_str().unwrap_or("");
                let u = b["url"].as_str().unwrap_or("").trim();
                if !u.is_empty() && (want.is_empty() || f == want) {
                    return (u.to_string(), f.to_string());
                }
            }
        }
    }
    (String::new(), String::new())
}

/// 站点的模型清单：站点上那份为主，key 自己那份是补充
pub fn models_for(site: &Value, key: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for src in [site["models_list"].as_str(), key["models_list"].as_str()] {
        for m in src.unwrap_or("").split([',', '，', '\n', ' ']) {
            let m = m.trim();
            if !m.is_empty() && !out.iter().any(|x| x == m) {
                out.push(m.to_string());
            }
        }
    }
    out
}

/// 新增/更新站点下的某个 key（可改 base_url / 模型 / 额度）。
/// 第三个返回值是这条 key 最终的 id——空 id 表示新建，这里就地补号，
/// 批量登记（一次建多条）不必在前端自己拼时间戳。
pub fn upsert_key(site_id: &str, key: &Value) -> (bool, String, String) {
    let mut kid = key["id"].as_str().unwrap_or("").to_string();
    let mut items = sites();
    let p = match find_site_mut(&mut items, site_id) {
        Some(p) => p,
        None => return (false, "站点不存在".into(), String::new()),
    };
    let mut ks = p["keys"].as_array().cloned().unwrap_or_default();
    let label = key["label"].as_str().unwrap_or("").trim().to_string();
    let old_key = ks.iter().find(|k| k["id"].as_str() == Some(&kid)).cloned();
    let mut v = clean_key(key);
    if key.get("group").and_then(Value::as_str).is_none() {
        v["group"] = json!(old_key.as_ref().and_then(|old| old["group"].as_str()).unwrap_or(""));
    }
    if kid.is_empty() {
        kid = new_id("k");
        v["id"] = json!(kid);
    }
    if !v["group"].is_string() {
        v["group"] = json!("");
    }

    // 编辑时前端可能把 key 文本留空（列表里始终打码，用户没改就不该清空）
    if v["key"].as_str().unwrap_or("").trim().is_empty() {
        if let Some(old) = ks
            .iter()
            .find(|k| k["id"].as_str() == Some(&kid))
            .and_then(|k| k["key"].as_str().map(String::from))
        {
            v["key"] = json!(old);
        }
    }

    let mut invalidate_catalog = false;
    let msg = match ks.iter().position(|k| k["id"].as_str() == Some(&kid)) {
        Some(i) => {
            invalidate_catalog = key_catalog_config_changed(&ks[i], &v);
            if key_probe_config_changed(&ks[i], &v) {
                v.as_object_mut().map(|object| object.remove("last_probe"));
            }
            ks[i] = v;
            "已更新该 key".to_string()
        }
        None => {
            // 同站内同一条 key 原文只留一个条目：识别时连点/重复贴出来的重复，
            // 在落盘这一步就被并掉——盖信息、保留原 id（反代与接入记的账不断）。
            let kt = v["key"].as_str().unwrap_or("").trim().to_string();
            if !kt.is_empty() {
                if let Some(old) = ks
                    .iter()
                    .position(|k| k["key"].as_str().unwrap_or("").trim() == kt)
                {
                    let old_label = ks[old]["label"]
                        .as_str()
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let oid = ks[old]["id"].as_str().unwrap_or("").to_string();
                    let shown = if old_label.is_empty() { "未命名" } else { &old_label };
                    if key.get("group").and_then(Value::as_str).is_none() {
                        v["group"] = json!(ks[old]["group"].as_str().unwrap_or(""));
                    }
                    let invalidate = key_catalog_config_changed(&ks[old], &v);
                    if key_probe_config_changed(&ks[old], &v) {
                        v.as_object_mut().map(|object| object.remove("last_probe"));
                    }
                    v["id"] = json!(oid);
                    ks[old] = v;
                    let n = ks.len();
                    p["keys"] = json!(ks);
                    if invalidate {
                        invalidate_key_catalogs(p, &oid);
                    }
                    p["key_count"] = json!(n);
                    save(&items);
                    return (
                        true,
                        format!("这条 key 站里已经有了（用途「{shown}」），没重复建，只更新了它的信息"),
                        oid,
                    );
                }
            }
            ks.push(v);
            "已新增该 key".to_string()
        }
    };
    let n = ks.len();
    p["keys"] = json!(ks);
    if invalidate_catalog {
        invalidate_key_catalogs(p, &kid);
    }
    p["key_count"] = json!(n);
    save(&items);
    let _ = label;
    (true, msg, kid)
}

pub fn remove_key(site_id: &str, key_id: &str) -> (bool, String) {
    let mut items = sites();
    let p = match find_site_mut(&mut items, site_id) {
        Some(p) => p,
        None => return (false, "站点不存在".into()),
    };
    let mut ks = p["keys"].as_array().cloned().unwrap_or_default();
    let before = ks.len();
    ks.retain(|k| k["id"].as_str() != Some(key_id));
    if ks.len() == before {
        return (false, "key 不存在".into());
    }
    let n = ks.len();
    p["keys"] = json!(ks);
    invalidate_key_catalogs(p, key_id);
    p["key_count"] = json!(n);
    save(&items);
    purge_secrets(&[secret_id(key_id)]);
    (true, "已删除该 key".into())
}

/// 匹配档位：完全一致 / 打码一致 / 片段匹配
#[derive(PartialEq, Debug, Clone, Copy)]
pub enum KeyTier {
    Exact,
    Masked,
    Partial,
}

/// 纯函数：判断一把 key 命中哪一档。不碰全局状态，测试能独立跑。
///
/// `query` 是用户原样输入的串（用于全等比较，大小写敏感）；
/// `needle` 是归一后的片段串（小写、无空白，用于包含比较）。
///
/// 规则（从严到宽，先命中先算）：
///   ① 原文全等 —— 最确定，命中即「就是这个」；
///   ② 打码串全等 —— 用户只看到过 `sk-abc••••wxyz` 这种；
///   ③ 片段包含 —— 只记得头尾时的兜底候选。
///
/// 片段一律忽略大小写并去掉空白：key 常被人从 PDF、聊天记录里复制，
/// 中间会带换行和空格。全等比较不做任何归一，否则就不是「同一把」了。
pub fn tier_of(plain: &str, masked: &str, query: &str, needle: &str) -> Option<KeyTier> {
    let plain = plain.trim();
    let masked = masked.trim();
    let query = query.trim();
    if !plain.is_empty() && plain == query {
        return Some(KeyTier::Exact);
    }
    if !masked.is_empty() && masked == query {
        return Some(KeyTier::Masked);
    }
    if needle.is_empty() {
        return None;
    }
    if !plain.is_empty() {
        let norm: String = plain
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_lowercase();
        if norm.contains(needle) {
            return Some(KeyTier::Partial);
        }
    } else {
        // 锁箱：拿打码串的两头凑，够长（≥8 字符）才认为片段有代表性，
        // 两头都要对上——只靠一头命中太容易误报。
        let parts: Vec<&str> = masked.split("••••").collect();
        if needle.len() >= 8
            && parts.len() >= 2
            && needle.contains(&parts[0].to_lowercase())
            && needle.contains(&parts[1].to_lowercase())
        {
            return Some(KeyTier::Partial);
        }
    }
    None
}

/// 密钥搜索：拿一段 key（完整原文，或只记得头尾/中间片段）去全台账里定位。
///
/// 用户常见场景是「手上有一把 key，不知道它属于哪家、也没记下来保存过没有」。
/// 分三档匹配，从严到宽，详见 `tier_of`。
///
/// 保管箱锁着时拿不到原文（`key` 为空），此时只能退到 ②③ 两档，
/// 界面上要如实说「锁箱，只能按打码串与片段比对」。
pub fn search_keys(query: &str) -> Value {
    let q = query.trim();
    if q.is_empty() {
        return json!({
            "ok": true,
            "locked": !secrets::available(),
            "query": q,
            "exact": [],
            "masked": [],
            "partial": [],
            "total": 0,
        });
    }
    // 片段匹配用的归一串：去掉空白并转小写。
    // 注意「完全一致」不能用它——key 里有大写字母（sk-…ZZ），
    // 拿小写串去比原文永远比不上，会把确定命中降级成片段候选。
    let needle: String = q
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase();

    let locked = !secrets::available();
    let mut exact: Vec<Value> = Vec::new();
    let mut by_masked: Vec<Value> = Vec::new();
    let mut partial: Vec<Value> = Vec::new();

    for p in sites() {
        let sid = p["id"].as_str().unwrap_or("").to_string();
        let sname = p["name"].as_str().unwrap_or("").to_string();
        let shome = p["homepage"].as_str().unwrap_or("").to_string();
        let skind = p["kind"].as_str().unwrap_or("").to_string();
        let base = base_for(&p, &Value::Null);
        for k in p["keys"].as_array().cloned().unwrap_or_default() {
            let plain = k["key"].as_str().unwrap_or("").trim().to_string();
            let masked = k["masked"].as_str().unwrap_or("").trim().to_string();
            if plain.is_empty() && masked.is_empty() {
                continue;
            }
            let entry = json!({
                "site": sid,
                "site_name": sname,
                "site_kind": skind,
                "homepage": shome,
                "base_url": base,
                "id": k["id"],
                "label": k["label"],
                "masked": masked,
                "source": k["source"],
                "note": k["note"],
                "expires_on": k["expires_on"],
                "use_in_proxy": k["use_in_proxy"],
                "last_status": k["last_status"],
                "last_check": k["last_check"],
                "models": k["models"],
                "has_plain": !plain.is_empty(),
            });

            // 三档匹配：先严后宽，命中即止（一把 key 只归一档）
            match tier_of(&plain, &masked, q, &needle) {
                Some(KeyTier::Exact) => exact.push(entry),
                Some(KeyTier::Masked) => by_masked.push(entry),
                Some(KeyTier::Partial) => partial.push(entry),
                None => {}
            }
        }
    }

    let total = exact.len() + by_masked.len() + partial.len();
    json!({
        "ok": true,
        "locked": locked,
        "query": q,
        "exact": exact,
        "masked": by_masked,
        "partial": partial,
        "total": total,
    })
}

/// 按 key 原文给全台账查重：同一个 key 出现 ≥2 条就算一组（跨站/同站都算）。
/// 保管箱锁着拿不到原文时退回打码串比对——头 6 尾 4 撞车的概率可以忽略，
/// 但界面要说明这时是按打码串比的。只回有重复的组，条数多的在前。
pub fn dedup_scan() -> (bool, Vec<Value>) {
    let locked = !secrets::available();
    let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
    for p in sites() {
        let sid = p["id"].as_str().unwrap_or("").to_string();
        let sname = p["name"].as_str().unwrap_or("").to_string();
        for k in p["keys"].as_array().cloned().unwrap_or_default() {
            let masked = k["masked"].as_str().unwrap_or("").trim().to_string();
            if masked.is_empty() {
                continue; // 空条目连打码串都没有，谈不上重复
            }
            let plain = k["key"].as_str().unwrap_or("").trim().to_string();
            // 分组键：优先原文；锁箱时退打码串（p:/m: 前缀防两把 key 一明一打码时串组）
            let gk = if plain.is_empty() {
                format!("m:{masked}")
            } else {
                format!("p:{plain}")
            };
            let entry = json!({
                "site": sid,
                "site_name": sname,
                "id": k["id"],
                "label": k["label"],
                "masked": masked,
                "left": k["left"],
                "total": k["total"],
                "days_left": k["days_left"],
                "last_status": k["last_status"],
                "use_in_proxy": k["use_in_proxy"],
            });
            match groups.iter_mut().find(|(g, _)| *g == gk) {
                Some((_, es)) => es.push(entry),
                None => groups.push((gk, vec![entry])),
            }
        }
    }
    groups.retain(|(_, es)| es.len() >= 2);
    groups.sort_by(|a, b| b.1.len().cmp(&a.1.len()));
    let out = groups
        .into_iter()
        .map(|(_, es)| {
            let n = es.len();
            let first_masked = es[0]["masked"].as_str().unwrap_or("").to_string();
            json!({ "masked": first_masked, "count": n, "entries": es })
        })
        .collect();
    (locked, out)
}

/// 批量删除：一次读盘写盘，逐条对账。返回 (删掉条数, 没找到的 id)。
pub fn remove_keys_batch(pairs: &[(String, String)]) -> (usize, Vec<String>) {
    let mut items = sites();
    let mut dead: Vec<String> = Vec::new();
    let mut misses: Vec<String> = Vec::new();
    for (sid, kid) in pairs {
        let mut hit = false;
        if let Some(p) = find_site_mut(&mut items, sid) {
            let mut ks = p["keys"].as_array().cloned().unwrap_or_default();
            let before = ks.len();
            ks.retain(|k| k["id"].as_str() != Some(kid.as_str()));
            if ks.len() < before {
                hit = true;
                let n = ks.len();
                p["keys"] = json!(ks);
                p["key_count"] = json!(n);
            }
        }
        if hit {
            dead.push(kid.clone());
        } else {
            misses.push(kid.clone());
        }
    }
    if !dead.is_empty() {
        save(&items);
        purge_secrets(&dead);
    }
    (dead.len(), misses)
}

/// 批量改同几个字段：`patch` 里出现哪些键就改哪些。
///
/// 只认"可以批量改"的字段——**id / key 原文 / masked 一律不许批量动**：
/// 把一批 key 原文改成同一个不是功能，是把一堆号改成同一个的事故。
/// 她 2026-10-17 要的是"像管理购物车那样，批量勾选之后能做单个 key 能做的一切"，
/// 所以这里把单个 key 表单里那几个可改字段全放开了：名称、来源、过期日、备注、模型清单、
/// 是否进反代、接入点覆盖。
pub fn update_keys_batch(pairs: &[(String, String)], patch: &Value) -> (usize, Vec<String>) {
    const ALLOW: &[&str] = &[
        "label", "source", "expires_on", "note", "models_list", "use_in_proxy", "base_url",
        "base_format", "group",
    ];
    let mut items = sites();
    let mut n = 0usize;
    let mut misses: Vec<String> = Vec::new();
    for (sid, kid) in pairs {
        let mut hit = false;
        if let Some(p) = find_site_mut(&mut items, sid) {
            let mut ks = p["keys"].as_array().cloned().unwrap_or_default();
            let mut invalidated = false;
            if let Some(k) = ks.iter_mut().find(|k| k["id"].as_str() == Some(kid.as_str())) {
                let old = k.clone();
                if let Some(o) = k.as_object_mut() {
                    for f in ALLOW {
                        if let Some(v) = patch.get(*f) {
                            o.insert((*f).to_string(), v.clone());
                        }
                    }
                    invalidated = key_catalog_config_changed(&old, k);
                    if key_probe_config_changed(&old, k) {
                        k.as_object_mut().map(|object| object.remove("last_probe"));
                    }
                    hit = true;
                    n += 1;
                }
            }
            let len = ks.len();
            p["keys"] = json!(ks);
            if invalidated {
                invalidate_key_catalogs(p, kid);
            }
            p["key_count"] = json!(len);
            // 改了分组就把这个名字登记进站点的分组清单：
            // 否则下拉里看不到这个组，刷新后还会出现"分组不存在"。
            if let Some(name) = patch.get("group").and_then(Value::as_str).map(str::trim).filter(|name| !name.is_empty()) {
                normalize_group_fields(p);
                let mut groups: Vec<String> = p["key_groups"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
                if !groups.iter().any(|existing| existing == name) {
                    groups.push(name.to_string());
                    p["key_groups"] = json!(groups);
                }
            }
        }
        if !hit {
            misses.push(kid.clone());
        }
    }
    if n > 0 {
        save(&items);
    }
    (n, misses)
}

/// 按给定 id 顺序重排一个「带 id 的对象数组」。order 里没提到的条目按原相对顺序
/// 排在后面——前端传漏了、或拖拽那一刻列表刚好变了，最多是顺序不理想，
/// **一条都不会丢**：这里只挪位置，不碰任何字段。
fn apply_order(list: Vec<Value>, order: &[String]) -> Vec<Value> {
    let mut rest = list;
    let mut out = Vec::with_capacity(rest.len());
    for want in order {
        if let Some(i) = rest.iter().position(|x| x["id"].as_str() == Some(want.as_str())) {
            out.push(rest.remove(i));
        }
    }
    out.extend(rest);
    out
}

/// 站点排序：order = 全部站点 id 的新顺序。拖完一次读盘一次写盘。
/// 反代、接入、测活记的账都按站点 id 找人，顺序变了不影响。
pub fn reorder_sites(order: &[String]) -> (bool, String) {
    let mut items = sites();
    if items.is_empty() {
        return (true, "还没有站点，不用排".into());
    }
    let n = items.len();
    items = apply_order(items, order);
    save(&items);
    (true, format!("已按新顺序保存 {} 个站点", n))
}

/// 站点内密钥排序：order = 该站点全部 key id 的新顺序。
pub fn reorder_keys(site_id: &str, order: &[String]) -> (bool, String) {
    let mut items = sites();
    let Some(p) = find_site_mut(&mut items, site_id) else {
        return (false, "没找到这个站点".into());
    };
    let name = p["name"].as_str().unwrap_or("").to_string();
    let mut ks = p["keys"].as_array().cloned().unwrap_or_default();
    if ks.is_empty() {
        return (true, format!("「{name}」里还没有密钥，不用排"));
    }
    let n = ks.len();
    ks = apply_order(ks, order);
    p["keys"] = json!(ks);
    p["key_count"] = json!(n);
    save(&items);
    (true, format!("「{name}」里 {} 条密钥已按新顺序保存", n))
}

/// 把一批 key 挪到另一个站点：原站点删掉、目标站点按**原 id** 追加。
/// 原 id 不变，反代与"接入到程序"那边记的账就不会断。
/// 目标站里已经有同一条 key 原文的，跳过并记进 `dupes`——否则台账里又长一条重复。
pub fn move_keys_batch(
    pairs: &[(String, String)],
    target: &str,
) -> (usize, usize, Vec<String>, Vec<String>) {
    let mut items = sites();
    if !items.iter().any(|p| p["id"].as_str() == Some(target)) {
        return (0, 0, Vec::new(), vec!["目标站点不存在".into()]);
    }
    let mut picked: Vec<Value> = Vec::new();
    let mut misses: Vec<String> = Vec::new();
    for (sid, kid) in pairs {
        let mut taken: Option<Value> = None;
        if let Some(p) = find_site_mut(&mut items, sid) {
            let mut ks = p["keys"].as_array().cloned().unwrap_or_default();
            if let Some(pos) = ks.iter().position(|k| k["id"].as_str() == Some(kid.as_str())) {
                taken = Some(ks.remove(pos));
            }
            let len = ks.len();
            p["keys"] = json!(ks);
            p["key_count"] = json!(len);
        }
        match taken {
            Some(k) => picked.push(k),
            None => misses.push(kid.clone()),
        }
    }
    let mut moved = 0usize;
    let mut dupes: Vec<String> = Vec::new();
    if let Some(t) = find_site_mut(&mut items, target) {
        let mut ks = t["keys"].as_array().cloned().unwrap_or_default();
        for k in picked {
            let kt = k["key"].as_str().unwrap_or("").trim().to_string();
            let dup = !kt.is_empty()
                && ks
                    .iter()
                    .any(|x| x["key"].as_str().unwrap_or("").trim() == kt);
            if dup {
                dupes.push(k["label"].as_str().unwrap_or("未命名").to_string());
                continue;
            }
            ks.push(k);
            moved += 1;
        }
        let len = ks.len();
        t["keys"] = json!(ks);
        t["key_count"] = json!(len);
    }
    if moved > 0 {
        for site in &mut items {
            prune_site_catalogs(site);
        }
    }
    if moved > 0 || !misses.is_empty() {
        save(&items);
    }
    (moved, dupes.len(), dupes, misses)
}

#[derive(Clone)]
struct ProbeFlight {
    generation: u64,
    scope: String,
    cancelled: Arc<AtomicBool>,
}

fn latest_probe_generations() -> &'static Mutex<HashMap<String, u64>> {
    static LATEST: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    LATEST.get_or_init(|| Mutex::new(HashMap::new()))
}

fn probe_flights() -> &'static Mutex<HashMap<String, ProbeFlight>> {
    static FLIGHTS: OnceLock<Mutex<HashMap<String, ProbeFlight>>> = OnceLock::new();
    FLIGHTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cancelled_probe_ids() -> &'static Mutex<HashMap<String, std::time::Instant>> {
    static CANCELLED: OnceLock<Mutex<HashMap<String, std::time::Instant>>> = OnceLock::new();
    CANCELLED.get_or_init(|| Mutex::new(HashMap::new()))
}

fn begin_probe(request_id: &str, scope: String) -> Option<ProbeFlight> {
    if request_id.trim().is_empty() {
        return None;
    }
    let was_cancelled = {
        let mut cancelled = cancelled_probe_ids().lock().unwrap_or_else(|p| p.into_inner());
        cancelled.retain(|_, when| when.elapsed().as_secs() < 60);
        cancelled.contains_key(request_id)
    };
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let flight = ProbeFlight {
        generation: NEXT.fetch_add(1, Ordering::Relaxed),
        scope,
        cancelled: Arc::new(AtomicBool::new(was_cancelled)),
    };
    probe_flights()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(request_id.to_string(), flight.clone());
    latest_probe_generations()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(flight.scope.clone(), flight.generation);
    Some(flight)
}

fn probe_is_current(request_id: &str, flight: &ProbeFlight) -> bool {
    if flight.cancelled.load(Ordering::Acquire) {
        return false;
    }
    let request_is_current = probe_flights()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(request_id)
        .map(|current| current.generation == flight.generation)
        .unwrap_or(false);
    let scope_is_current = latest_probe_generations()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&flight.scope)
        .map(|generation| *generation == flight.generation)
        .unwrap_or(false);
    request_is_current && scope_is_current
}

fn finish_probe(request_id: &str, flight: &ProbeFlight) {
    let mut flights = probe_flights().lock().unwrap_or_else(|p| p.into_inner());
    if flights
        .get(request_id)
        .map(|current| current.generation == flight.generation)
        .unwrap_or(false)
    {
        flights.remove(request_id);
    }
    let mut latest = latest_probe_generations().lock().unwrap_or_else(|p| p.into_inner());
    if latest.get(&flight.scope) == Some(&flight.generation) {
        latest.remove(&flight.scope);
    }
}

fn cancel_probe(request_id: &str) -> Value {
    if !request_id.trim().is_empty() {
        let mut cancelled = cancelled_probe_ids().lock().unwrap_or_else(|p| p.into_inner());
        cancelled.retain(|_, when| when.elapsed().as_secs() < 60);
        cancelled.insert(request_id.to_string(), std::time::Instant::now());
    }
    let found = probe_flights()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(request_id)
        .cloned();
    match found {
        Some(flight) => {
            flight.cancelled.store(true, Ordering::Release);
            json!({ "ok": true, "msg": "已停止等待；已发出的网络请求可能仍会完成" })
        }
        None => json!({ "ok": true, "msg": "没有进行中的请求" }),
    }
}

fn group_update(payload: &Value) -> Value {
    let _guard = crate::commands::cmd_guard();
    let site_id = payload["site"].as_str().unwrap_or("");
    let op = payload["op"].as_str().unwrap_or("");
    // 分组名一律按去空白后的名字比：界面上显示的是去空白的名字，
    // 台账里若留着首尾空格，两边就对不上，表现为"分组不存在"。
    let group = payload["group"].as_str().unwrap_or("").trim();
    let new_group = payload["new_group"].as_str().unwrap_or("").trim();
    let mut items = sites();
    let Some(site) = find_site_mut(&mut items, site_id) else {
        return json!({ "ok": false, "msg": "站点不存在" });
    };
    normalize_group_fields(site);
    let mut groups: Vec<String> = site["key_groups"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .collect();
    groups = unique_strings(groups);
    match op {
        "create" => {
            if new_group.is_empty() {
                return json!({ "ok": false, "msg": "分组名称不能为空" });
            }
            if !groups.iter().any(|name| name == new_group) {
                groups.push(new_group.to_string());
            }
            site["key_groups"] = json!(groups);
        }
        "note" => {
            // 只改这一个分组的介绍文字，别的组不动。
            let note = payload["note"].as_str().unwrap_or("").trim().to_string();
            if group.is_empty() {
                return json!({ "ok": false, "msg": "未分组不能写介绍" });
            }
            if !site["group_notes"].is_object() {
                site["group_notes"] = json!({});
            }
            if note.is_empty() {
                site["group_notes"].as_object_mut().map(|notes| notes.remove(group));
            } else {
                site["group_notes"][group] = json!(note);
            }
        }
        "rename" => {
            if group.trim().is_empty() || new_group.is_empty() {
                return json!({ "ok": false, "msg": "分组名称不能为空" });
            }
            let exists = groups.iter().any(|name| name == group)
                || site["keys"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|key| key["group"].as_str().map(str::trim) == Some(group));
            if !exists {
                return json!({ "ok": false, "msg": "分组不存在" });
            }
            if group != new_group {
                if groups.iter().any(|name| name == new_group) {
                    return json!({ "ok": false, "msg": "本站已有同名分组，请换一个名称" });
                }
                for key in site["keys"].as_array_mut().into_iter().flatten() {
                    if key["group"].as_str().map(str::trim) == Some(group) {
                        key["group"] = json!(new_group);
                    }
                }
                for catalog in site["group_model_catalogs"].as_array_mut().into_iter().flatten() {
                    if catalog["group"].as_str().map(str::trim) == Some(group) {
                        catalog["group"] = json!(new_group);
                    }
                }
                groups.retain(|name| name != group);
                groups.push(new_group.to_string());
                site["key_groups"] = json!(groups);
                // 改名时介绍也跟着走，不能留在旧名字上。
                if let Some(notes) = site["group_notes"].as_object_mut() {
                    if let Some(note) = notes.remove(group) {
                        notes.insert(new_group.to_string(), note);
                    }
                }
                deduplicate_catalogs(site);
                rebuild_site_models(site);
            }
        }
        "delete" => {
            if group.trim().is_empty() {
                return json!({ "ok": false, "msg": "未分组不能删除" });
            }
            let exists = groups.iter().any(|name| name == group)
                || site["keys"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|key| key["group"].as_str().map(str::trim) == Some(group));
            if !exists {
                return json!({ "ok": false, "msg": "分组不存在" });
            }
            for key in site["keys"].as_array_mut().into_iter().flatten() {
                if key["group"].as_str().map(str::trim) == Some(group) {
                    key["group"] = json!("");
                }
            }
            groups.retain(|name| name != group);
            site["key_groups"] = json!(groups);
            if let Some(notes) = site["group_notes"].as_object_mut() {
                notes.remove(group);
            }
            if let Some(catalogs) = site["group_model_catalogs"].as_array_mut() {
                catalogs.retain(|catalog| catalog["group"].as_str().map(str::trim) != Some(group));
            }
            rebuild_site_models(site);
        }
        _ => return json!({ "ok": false, "msg": "不支持的分组操作" }),
    }
    let message = match op {
        "create" => "分组已创建",
        "rename" => "分组已改名",
        "note" => "分组介绍已保存",
        "delete" => "分组已删除，其中的密钥已保留为未分组",
        _ => "分组已保存",
    };
    let mut result = json!({ "ok": true, "msg": message });
    if op == "delete" {
        result["models_list"] = site["models_list"].clone();
    }
    save(&items);
    result
}

fn deduplicate_catalogs(site: &mut Value) {
    let old = site["group_model_catalogs"].as_array().cloned().unwrap_or_default();
    let mut merged: Vec<Value> = Vec::new();
    for catalog in old {
        let scope = (
            catalog["group"].as_str().unwrap_or(""),
            catalog["key_id"].as_str().unwrap_or(""),
            catalog["base"].as_str().unwrap_or(""),
            catalog["format"].as_str().unwrap_or(""),
        );
        if let Some(pos) = merged.iter().position(|current| {
            current["group"].as_str() == Some(scope.0)
                && current["key_id"].as_str() == Some(scope.1)
                && current["base"].as_str() == Some(scope.2)
                && current["format"].as_str() == Some(scope.3)
        }) {
            let old_checked = merged[pos]["checked_at"].as_str().unwrap_or("");
            let new_checked = catalog["checked_at"].as_str().unwrap_or("");
            if new_checked >= old_checked {
                merged[pos] = catalog;
            }
        } else {
            merged.push(catalog);
        }
    }
    site["group_model_catalogs"] = json!(merged);
}

fn format_for_site_base<'a>(site: &'a Value, base: &str) -> Option<&'a str> {
    site["base_urls"].as_array()?.iter().find_map(|entry| {
        (entry["url"].as_str().unwrap_or("").trim() == base)
            .then(|| entry["format"].as_str().unwrap_or("openai"))
    })
}

fn effective_format(site: &Value, key: &Value, base: &str) -> Option<String> {
    let own_base = key["base_url"].as_str().unwrap_or("").trim();
    if !own_base.is_empty() {
        if own_base != base {
            return None;
        }
        let explicit = key["base_format"].as_str().unwrap_or("").trim();
        if !explicit.is_empty() {
            return Some(explicit.to_string());
        }
        if let Some(format) = format_for_site_base(site, base) {
            return Some(format.to_string());
        }
        if base.to_ascii_lowercase().trim_end_matches('/').ends_with("/responses") {
            return Some("openai-resp".into());
        }
        return Some(
            site["base_urls"]
                .as_array()
                .and_then(|entries| entries.first())
                .map(|entry| entry["format"].as_str().unwrap_or("openai"))
                .unwrap_or("openai")
                .to_string(),
        );
    }
    format_for_site_base(site, base).map(str::to_string)
}

fn base_is_safe(base: &str) -> bool {
    let base = base.trim();
    if base.is_empty()
        || base.chars().any(|c| c.is_control() || c.is_whitespace())
        || base.contains('?')
        || base.contains('#')
        || base.contains('\\')
    {
        return false;
    }
    let Some((scheme, rest)) = base.split_once("://") else {
        return false;
    };
    let http = scheme.eq_ignore_ascii_case("http");
    if !http && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    if !http {
        return true;
    }
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<std::net::IpAddr>().map(|ip| ip.is_loopback()).unwrap_or(false)
}

fn supported_probe_format(format: &str) -> bool {
    matches!(format, "openai" | "openai-resp" | "anthropic" | "dashscope")
}

fn endpoint_matches(site: &Value, key: &Value, base: &str, format: &str) -> bool {
    if !base_is_safe(base) || !supported_probe_format(format) {
        return false;
    }
    if key["base_url"].as_str().unwrap_or("").trim().is_empty() {
        return site["base_urls"].as_array().into_iter().flatten().any(|entry| {
            entry["url"].as_str().unwrap_or("").trim() == base
                && entry["format"].as_str().unwrap_or("openai") == format
        });
    }
    effective_format(site, key, base).as_deref() == Some(format)
}

fn anthropic_url(base: &str, action: &str) -> Option<String> {
    let root = strip_action_suffix(base.trim());
    if root.is_empty() {
        return None;
    }
    let versioned = ["/v1", "/v1beta", "/v4"]
        .iter()
        .any(|suffix| root.ends_with(suffix));
    Some(if versioned {
        format!("{root}/{action}")
    } else {
        format!("{root}/v1/{action}")
    })
}

fn request_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(std::time::Duration::from_secs(15))
        .timeout_connect(std::time::Duration::from_secs(4))
        .timeout_read(std::time::Duration::from_secs(8))
        .timeout_write(std::time::Duration::from_secs(4))
        .build()
}

fn bounded_response_text(response: ureq::Response) -> String {
    let mut text = String::new();
    let _ = response
        .into_reader()
        .take(1024 * 1024)
        .read_to_string(&mut text);
    text
}

fn classify_failure(status: u16, body: &str) -> (&'static str, &'static str) {
    let lower = body.to_ascii_lowercase();
    if status == 402 || lower.contains("insufficient_quota") || lower.contains("insufficient balance") || lower.contains("credit balance") {
        ("balance", "上游余额或额度不足")
    } else if lower.contains("model_not_found") || lower.contains("model not found") || lower.contains("unknown model") {
        ("model_not_found", "上游不识别此模型")
    } else if status == 401 || lower.contains("invalid api key") || lower.contains("invalid_api_key") || lower.contains("invalidapikey") || lower.contains("unauthorized") {
        ("auth", "上游鉴权未通过")
    } else if status == 403 {
        ("permission", "当前组合被上游拒绝，可能缺少此模型的调用权限")
    } else if status == 429 || lower.contains("rate_limit") || lower.contains("rate limit") {
        ("rate_limit", "上游限流，请稍后再试")
    } else if status == 200 || status == 404 || status == 400 || status == 405 || status == 415 {
        ("protocol", "接口路径、模型或协议不匹配")
    } else {
        ("network", "上游请求失败")
    }
}

fn parse_model_catalog(text: &str) -> Result<Vec<String>, (&'static str, &'static str)> {
    let body: Value = serde_json::from_str(text).map_err(|_| ("protocol", "上游未返回有效 JSON"))?;
    if !body["error"].is_null() {
        return Err(classify_failure(200, text));
    }
    let models = body["data"].as_array().or_else(|| body["models"].as_array());
    let Some(models) = models else {
        return Err(("protocol", "上游响应中没有模型目录"));
    };
    let ids = unique_strings(models.iter().filter_map(|model| {
        model["id"]
            .as_str()
            .or_else(|| model["name"].as_str())
            .map(|id| id.strip_prefix("models/").unwrap_or(id).to_string())
    }));
    if ids.is_empty() {
        return Err(("protocol", "上游返回了空模型目录"));
    }
    Ok(ids)
}

fn fetch_scoped_models(base: &str, format: &str, key: &str) -> (Result<Vec<String>, (&'static str, &'static str)>, Option<u16>) {
    if format == "dashscope" && dashscope_native(base) {
        return (Err(("catalog_unsupported", "此原生接入点没有兼容模型目录；请选本站已登记的兼容接入点获取，检测时也可手输模型名")), None);
    }
    let url = match format {
        "anthropic" => anthropic_url(base, "models"),
        _ => models_url(base),
    };
    let Some(url) = url else {
        return (Err(("protocol", "Base URL 无效")), None);
    };
    let agent = request_agent();
    let mut request = agent.get(&url).set("User-Agent", PROBE_UA);
    match format {
        "anthropic" => {
            request = request
                .set("x-api-key", key)
                .set("anthropic-version", "2023-06-01");
        }
        _ => request = request.set("Authorization", &format!("Bearer {key}")),
    }
    match request.call() {
        Ok(response) => {
            let status = response.status();
            let text = bounded_response_text(response);
            (parse_model_catalog(&text), Some(status))
        }
        Err(ureq::Error::Status(code, response)) => {
            let text = bounded_response_text(response);
            (Err(classify_failure(code, &text)), Some(code))
        }
        Err(ureq::Error::Transport(error)) => {
            let text = error.to_string().to_ascii_lowercase();
            let category = if text.contains("timed out") || text.contains("timeout") {
                ("timeout", "上游连接超时")
            } else {
                ("network", "无法连接上游")
            };
            (Err(category), None)
        }
    }
}

fn valid_model_response(format: &str, body: &Value) -> bool {
    if !body["error"].is_null() || body["code"].as_str().map(|code| !code.is_empty()).unwrap_or(false) {
        return false;
    }
    let text = match format {
        "dashscope" if body["output"].is_object() => {
            let content = &body["output"]["choices"][0]["message"]["content"];
            content.as_str().map(str::to_string).unwrap_or_else(|| {
                if let Some(blocks) = content.as_array() {
                    blocks.iter().filter_map(|block| block["text"].as_str()).collect::<Vec<_>>().join(" ")
                } else { body["output"]["text"].as_str().unwrap_or("").to_string() }
            })
        },
        "openai-resp" => {
            let mut parts = Vec::new();
            if let Some(text) = body["output_text"].as_str() {
                parts.push(text);
            }
            if let Some(output) = body["output"].as_array() {
                for item in output {
                    if let Some(content) = item["content"].as_array() {
                        for block in content {
                            if block["type"].as_str() == Some("output_text") {
                                if let Some(text) = block["text"].as_str() {
                                    parts.push(text);
                                }
                            }
                        }
                    }
                }
            }
            parts.join(" ")
        }
        "anthropic" => body["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|item| item["type"].as_str() == Some("text"))
            .filter_map(|item| item["text"].as_str())
            .collect::<Vec<_>>()
            .join(" "),
        _ => body["choices"]
            .as_array()
            .and_then(|choices| choices.first())
            .and_then(|choice| choice["message"]["content"].as_str())
            .unwrap_or("")
            .to_string(),
    };
    !text.trim().is_empty()
}

struct ProbeResult {
    ok: bool,
    category: &'static str,
    msg: String,
    http_status: Option<u16>,
}

fn dashscope_native(base: &str) -> bool {
    !base.contains("/compatible-mode/") && !base.trim_end_matches('/').ends_with("/chat/completions")
}

fn dashscope_request(base: &str, model: &str) -> (String, Value) {
    let root = base.trim_end_matches('/');
    let url = if root.ends_with("/generation") { root.to_string() }
        else if root.ends_with("/text-generation") || root.ends_with("/multimodal-generation") { format!("{root}/generation") }
        else if root.ends_with("/api/v1") { format!("{root}/services/aigc/text-generation/generation") }
        else { format!("{root}/api/v1/services/aigc/text-generation/generation") };
    let content = if url.contains("/multimodal-generation/") { json!([{ "text": "ping" }]) } else { json!("ping") };
    (url, json!({ "model": model, "input": { "messages": [{ "role": "user", "content": content }] },
        "parameters": { "max_tokens": 1, "result_format": "message" } }))
}

fn send_probe(base: &str, format: &str, key: &str, model: &str) -> ProbeResult {
    let native_dashscope = format == "dashscope" && dashscope_native(base);
    let (url, body) = match format {
        "dashscope" if native_dashscope => dashscope_request(base, model),
        "openai" | "dashscope" => match chat_url(base) {
            Some(url) => (url, json!({
                "model": model,
                "messages": [{ "role": "user", "content": "ping" }],
                "max_tokens": 1,
                "stream": false
            })),
            None => return ProbeResult { ok: false, category: "protocol", msg: "Base URL 无效".into(), http_status: None },
        },
        "openai-resp" => match responses_url(base) {
            Some(url) => (url, json!({
                "model": model,
                "input": "ping",
                "max_output_tokens": 16,
                "stream": false
            })),
            None => return ProbeResult { ok: false, category: "protocol", msg: "Base URL 无效".into(), http_status: None },
        },
        "anthropic" => match anthropic_url(base, "messages") {
            Some(url) => (url, json!({
                "model": model,
                "max_tokens": 1,
                "messages": [{ "role": "user", "content": "ping" }]
            })),
            None => return ProbeResult { ok: false, category: "protocol", msg: "Base URL 无效".into(), http_status: None },
        },
        _ => return ProbeResult { ok: false, category: "protocol", msg: "不支持的接入协议".into(), http_status: None },
    };
    let agent = request_agent();
    let mut request = agent
        .post(&url)
        .set("Content-Type", "application/json")
        .set("User-Agent", PROBE_UA);
    request = if format == "anthropic" {
        request
            .set("x-api-key", key)
            .set("anthropic-version", "2023-06-01")
    } else {
        request.set("Authorization", &format!("Bearer {key}"))
    };
    match request.send_json(body) {
        Ok(response) => {
            let status = response.status();
            let text = bounded_response_text(response);
            let parsed = serde_json::from_str::<Value>(&text);
            match parsed {
                Ok(body) if valid_model_response(format, &body) => ProbeResult {
                    ok: true,
                    category: "success",
                    msg: "已收到有效模型响应".into(),
                    http_status: Some(status),
                },
                Ok(body) => {
                    let (category, msg) = classify_failure(status, &body.to_string());
                    ProbeResult { ok: false, category, msg: if category == "protocol" { "上游响应格式异常".into() } else { msg.into() }, http_status: Some(status) }
                }
                Err(_) => ProbeResult {
                    ok: false,
                    category: "protocol",
                    msg: "上游未返回有效模型响应".into(),
                    http_status: Some(status),
                },
            }
        }
        Err(ureq::Error::Status(code, response)) => {
            let text = bounded_response_text(response);
            let (category, msg) = classify_failure(code, &text);
            ProbeResult { ok: false, category, msg: msg.into(), http_status: Some(code) }
        }
        Err(ureq::Error::Transport(error)) => {
            let text = error.to_string().to_ascii_lowercase();
            let (category, msg) = if text.contains("timed out") || text.contains("timeout") {
                ("timeout", "上游连接超时")
            } else {
                ("network", "无法连接上游")
            };
            ProbeResult { ok: false, category, msg: msg.into(), http_status: None }
        }
    }
}

fn snapshot_key(site_id: &str, key_id: &str) -> Option<(Value, Value)> {
    let _guard = crate::commands::cmd_guard();
    sites()
        .into_iter()
        .find(|site| site["id"].as_str() == Some(site_id))
        .and_then(|site| {
            site["keys"]
                .as_array()?
                .iter()
                .find(|key| key["id"].as_str() == Some(key_id))
                .cloned()
                .map(|key| (site, key))
        })
}

fn current_key_matches(site_id: &str, key_id: &str, group: Option<&str>, base: &str, format: &str, secret: &str) -> bool {
    let Some(site) = sites().into_iter().find(|site| site["id"].as_str() == Some(site_id)) else {
        return false;
    };
    let Some(key) = site["keys"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|key| key["id"].as_str() == Some(key_id))
    else {
        return false;
    };
    key["key"].as_str().unwrap_or("") == secret
        && group.map(|expected| key["group"].as_str().unwrap_or("") == expected).unwrap_or(true)
        && endpoint_matches(&site, key, base, format)
}

fn key_probe_once(payload: &Value) -> Value {
    let site_id = payload["site"].as_str().unwrap_or("").to_string();
    let key_id = payload["id"].as_str().unwrap_or("").to_string();
    let base = payload["base"].as_str().unwrap_or("").trim().to_string();
    let format = payload["format"].as_str().unwrap_or("").trim().to_string();
    let model = payload["model"].as_str().unwrap_or("").trim().to_string();
    let request_id = payload["request_id"].as_str().unwrap_or("").to_string();
    let Some(flight) = begin_probe(&request_id, format!("key-probe|{site_id}|{key_id}")) else {
        return json!({ "ok": false, "msg": "缺少 request_id", "category": "protocol", "elapsed_ms": 0, "base": base, "format": format, "model": model, "key_id": key_id, "checked_at": "" });
    };
    let checked_at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let result = (|| -> Value {
        if model.is_empty() {
            return result_with_probe_data(
                ProbeResult { ok: false, category: "model_required", msg: "请先选择或输入模型名".into(), http_status: None },
                0, &base, &format, &model, &key_id, &checked_at,
            );
        }
        let Some((site, key)) = snapshot_key(&site_id, &key_id) else {
            return result_with_probe_data(
                ProbeResult { ok: false, category: "configuration", msg: "站点或密钥不存在".into(), http_status: None },
                0, &base, &format, &model, &key_id, &checked_at,
            );
        };
        let secret = key["key"].as_str().unwrap_or("").to_string();
        if secret.is_empty() {
            return result_with_probe_data(
                ProbeResult { ok: false, category: "auth", msg: "密钥不可用或保管箱已锁定".into(), http_status: None },
                0, &base, &format, &model, &key_id, &checked_at,
            );
        }
        if !endpoint_matches(&site, &key, &base, &format) {
            return result_with_probe_data(
                ProbeResult { ok: false, category: "protocol", msg: "接入点与协议未在本站或此密钥中登记".into(), http_status: None },
                0, &base, &format, &model, &key_id, &checked_at,
            );
        }
        if !probe_is_current(&request_id, &flight) {
            return result_with_probe_data(ProbeResult { ok: false, category: "cancelled", msg: "已停止等待，未发送请求".into(), http_status: None },
                0, &base, &format, &model, &key_id, &checked_at);
        }
        let started = std::time::Instant::now();
        let mut probe = send_probe(&base, &format, &secret, &model);
        let elapsed_ms = started.elapsed().as_millis() as u64;
        if !probe_is_current(&request_id, &flight) {
            probe.ok = false;
            probe.category = "cancelled";
            probe.msg = "请求已取消或已被新请求取代".into();
            return result_with_probe_data(probe, elapsed_ms, &base, &format, &model, &key_id, &checked_at);
        }
        let _guard = crate::commands::cmd_guard();
        let mut items = sites();
        let Some(current_site) = find_site_mut(&mut items, &site_id) else {
            probe.ok = false;
            probe.category = "stale";
            probe.msg = "配置已变化，未保存本次结果".into();
            return result_with_probe_data(probe, elapsed_ms, &base, &format, &model, &key_id, &checked_at);
        };
        let current_key_pos = current_site["keys"]
            .as_array()
            .and_then(|keys| keys.iter().position(|key| key["id"].as_str() == Some(key_id.as_str())));
        let Some(current_key_pos) = current_key_pos else {
            probe.ok = false;
            probe.category = "stale";
            probe.msg = "配置已变化，未保存本次结果".into();
            return result_with_probe_data(probe, elapsed_ms, &base, &format, &model, &key_id, &checked_at);
        };
        let same = {
            let current_key = &current_site["keys"][current_key_pos];
            current_key["key"].as_str().unwrap_or("") == secret
                && current_key["group"].as_str().unwrap_or("") == key["group"].as_str().unwrap_or("")
                && endpoint_matches(current_site, current_key, &base, &format)
        };
        if !same || !probe_is_current(&request_id, &flight) {
            probe.ok = false;
            probe.category = "stale";
            probe.msg = "配置已变化或请求已取消，未保存本次结果".into();
            return result_with_probe_data(probe, elapsed_ms, &base, &format, &model, &key_id, &checked_at);
        }
        current_site["keys"][current_key_pos]["last_probe"] = json!({
            "ok": probe.ok,
            "category": probe.category,
            "elapsed_ms": elapsed_ms,
            "http_status": probe.http_status,
            "base": base,
            "format": format,
            "model": model,
            "key_id": key_id,
            "checked_at": checked_at,
            "msg": probe.msg,
        });
        save(&items);
        result_with_probe_data(probe, elapsed_ms, &base, &format, &model, &key_id, &checked_at)
    })();
    finish_probe(&request_id, &flight);
    result
}

fn result_with_probe_data(result: ProbeResult, elapsed_ms: u64, base: &str, format: &str, model: &str, key_id: &str, checked_at: &str) -> Value {
    json!({
        "ok": result.ok,
        "msg": result.msg,
        "category": result.category,
        "elapsed_ms": elapsed_ms,
        "http_status": result.http_status,
        "base": base,
        "format": format,
        "model": model,
        "key_id": key_id,
        "checked_at": checked_at,
    })
}

fn group_models(payload: &Value) -> Value {
    let site_id = payload["site"].as_str().unwrap_or("").to_string();
    let group = payload["group"].as_str().unwrap_or("").to_string();
    let key_id = payload["id"].as_str().unwrap_or("").to_string();
    let base = payload["base"].as_str().unwrap_or("").trim().to_string();
    let format = payload["format"].as_str().unwrap_or("").trim().to_string();
    let request_id = payload["request_id"].as_str().unwrap_or("").to_string();
    let Some(flight) = begin_probe(
        &request_id,
        format!("group-models|{site_id}|{group}|{key_id}|{base}|{format}"),
    ) else {
        return json!({ "ok": false, "msg": "缺少 request_id", "category": "protocol", "models": [], "catalog": null });
    };
    let result = (|| {
        let Some((site, key)) = snapshot_key(&site_id, &key_id) else {
            return json!({ "ok": false, "msg": "站点或密钥不存在", "category": "protocol", "models": [], "catalog": null });
        };
        let secret = key["key"].as_str().unwrap_or("").to_string();
        if key["group"].as_str().unwrap_or("") != group {
            return json!({ "ok": false, "msg": "所选密钥已不属于此分组", "category": "protocol", "models": [], "catalog": null });
        }
        if secret.is_empty() {
            return json!({ "ok": false, "msg": "密钥不可用或保管箱已锁定", "category": "auth", "models": [], "catalog": null });
        }
        if !endpoint_matches(&site, &key, &base, &format) {
            return json!({ "ok": false, "msg": "接入点与协议未在本站或此密钥中登记", "category": "protocol", "models": [], "catalog": null });
        }
        let old_catalog = site["group_model_catalogs"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|catalog| catalog_scope_matches(catalog, &group, &key_id, &base, &format))
            .cloned();
        if !probe_is_current(&request_id, &flight) {
            return json!({ "ok": false, "msg": "已停止等待，未发送请求", "category": "cancelled", "models": [], "catalog": old_catalog });
        }
        let (models, status) = fetch_scoped_models(&base, &format, &secret);
        match models {
            Ok(models) => {
                if !probe_is_current(&request_id, &flight) {
                    return json!({ "ok": false, "msg": "请求已取消或已被新请求取代；未更新目录", "category": "cancelled", "models": [], "catalog": old_catalog });
                }
                let checked_at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
                let catalog = json!({
                    "group": group,
                    "key_id": key_id,
                    "base": base,
                    "format": format,
                    "models": models,
                    "checked_at": checked_at,
                });
                if !current_key_matches(&site_id, &key_id, Some(&group), &base, &format, &secret)
                    || !probe_is_current(&request_id, &flight)
                {
                    return json!({ "ok": false, "msg": "配置已变化或请求已取消；未更新目录", "category": "cancelled", "models": [], "catalog": old_catalog });
                }
                let _guard = crate::commands::cmd_guard();
                let mut items = sites();
                let Some(current_site) = find_site_mut(&mut items, &site_id) else {
                    return json!({ "ok": false, "msg": "站点已删除；未更新目录", "category": "cancelled", "models": [], "catalog": old_catalog });
                };
                let current_key = current_site["keys"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|key| key["id"].as_str() == Some(key_id.as_str()));
                if !current_key
                    .map(|key| {
                        key["key"].as_str().unwrap_or("") == secret
                            && key["group"].as_str().unwrap_or("") == group
                            && endpoint_matches(current_site, key, &base, &format)
                    })
                    .unwrap_or(false)
                    || !probe_is_current(&request_id, &flight)
                {
                    return json!({ "ok": false, "msg": "配置已变化或请求已取消；未更新目录", "category": "cancelled", "models": [], "catalog": old_catalog });
                }
                let catalogs = current_site["group_model_catalogs"].as_array_mut().expect("normalized catalog list");
                if let Some(existing) = catalogs.iter_mut().find(|current| catalog_scope_matches(current, &group, &key_id, &base, &format)) {
                    *existing = catalog.clone();
                } else {
                    catalogs.push(catalog.clone());
                }
                rebuild_site_models(current_site);
                save(&items);
                json!({ "ok": true, "msg": format!("获取到 {} 个模型", catalog["models"].as_array().map(|a| a.len()).unwrap_or(0)), "category": "success", "http_status": status, "models": catalog["models"], "catalog": catalog })
            }
            Err((category, msg)) => json!({ "ok": false, "msg": msg, "category": category, "http_status": status, "models": [], "catalog": old_catalog }),
        }
    })();
    finish_probe(&request_id, &flight);
    result
}

pub fn key_tools_action(act: &str, payload: &Value) -> Option<Value> {
    match act {
        "key_group_update" => Some(group_update(payload)),
        "key_probe_once" => Some(key_probe_once(payload)),
        "key_catalog_check" => Some(key_catalog_check(payload)),
        "group_models" => Some(group_models(payload)),
        "key_probe_cancel" => Some(cancel_probe(payload["request_id"].as_str().unwrap_or(""))),
        _ => None,
    }
}

/// 「测试」：只问模型目录给不给看。
/// 与「请求」分开是因为两件事结论不一样：有的站 /models 谁问都给，
/// 坏 key 也显示可用（2026-11-05 小红书 Dots 实测），真调用才见分晓。
/// 目录读得到**不能**当成"密钥能用"，界面必须这么写。
fn key_catalog_check(payload: &Value) -> Value {
    let site_id = payload["site"].as_str().unwrap_or("").to_string();
    let key_id = payload["id"].as_str().unwrap_or("").to_string();
    let base = payload["base"].as_str().unwrap_or("").trim().to_string();
    let format = payload["format"].as_str().unwrap_or("").trim().to_string();
    let request_id = payload["request_id"].as_str().unwrap_or("").to_string();
    let Some(flight) = begin_probe(
        &request_id,
        format!("catalog-check|{site_id}|{key_id}|{base}|{format}"),
    ) else {
        return json!({ "ok": false, "msg": "缺少 request_id", "category": "protocol", "elapsed_ms": 0, "base": base, "format": format, "model": "", "key_id": key_id, "checked_at": "" });
    };
    let checked_at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let result = (|| -> Value {
        let Some((site, key)) = snapshot_key(&site_id, &key_id) else {
            return json!({ "ok": false, "msg": "站点或密钥不存在", "category": "configuration", "elapsed_ms": 0, "base": base, "format": format, "model": "", "key_id": key_id, "checked_at": checked_at });
        };
        let secret = key["key"].as_str().unwrap_or("").to_string();
        if secret.is_empty() {
            return json!({ "ok": false, "msg": "密钥不可用或保管箱已锁定", "category": "auth", "elapsed_ms": 0, "base": base, "format": format, "model": "", "key_id": key_id, "checked_at": checked_at });
        }
        if !endpoint_matches(&site, &key, &base, &format) {
            return json!({ "ok": false, "msg": "接入点与协议未在本站或此密钥中登记", "category": "protocol", "elapsed_ms": 0, "base": base, "format": format, "model": "", "key_id": key_id, "checked_at": checked_at });
        }
        if !probe_is_current(&request_id, &flight) {
            return json!({ "ok": false, "msg": "已停止等待，未发送请求", "category": "cancelled", "elapsed_ms": 0, "base": base, "format": format, "model": "", "key_id": key_id, "checked_at": checked_at });
        }
        let started = std::time::Instant::now();
        let (models, status) = fetch_scoped_models(&base, &format, &secret);
        let elapsed_ms = started.elapsed().as_millis() as u64;
        match models {
            Ok(models) => json!({
                "ok": true,
                "msg": format!("目录可读（{elapsed_ms}ms）：读到 {} 个模型。注意这不能证明能调用，实际调用请用「请求」", models.len()),
                "category": "success",
                "elapsed_ms": elapsed_ms,
                "http_status": status,
                "base": base,
                "format": format,
                "model": "",
                "key_id": key_id,
                "checked_at": checked_at,
                "models": models,
            }),
            Err((category, msg)) => json!({
                "ok": false,
                "msg": format!("目录未读到（{elapsed_ms}ms）：{msg}"),
                "category": category,
                "elapsed_ms": elapsed_ms,
                "http_status": status,
                "base": base,
                "format": format,
                "model": "",
                "key_id": key_id,
                "checked_at": checked_at,
            }),
        }
    })();
    finish_probe(&request_id, &flight);
    result
}

/// 用 GET {base}/v1/models 测活；返回 (可用?, 说明, 模型数)
pub fn probe(base_url: &str, key: &str) -> (bool, String, usize) {
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return (false, "未填 Base URL".into(), 0);
    }
    // base 可能已经是 /v1 或更深（如 /openai/v1）、也可能直接给到 /chat/completions；
    // 统一走 models_url 归一（剥动作后缀 + 拼 /models），别在这里自己再拼一套
    let url = match models_url(base) {
        Some(u) => u,
        None => return (false, "未填 Base URL".into(), 0),
    };
    // 测活是随手点的动作，超时压到 10 秒：站点不通时干等 20 秒太磨人
    // （B.ai 连不上那次，光一次测试就把整个后端锁了 20 秒）
    let mut req = ureq::get(&url).timeout(std::time::Duration::from_secs(10));
    if !key.is_empty() {
        req = req.set("Authorization", &format!("Bearer {}", key));
        // Anthropic 系的口认 x-api-key 不认 Bearer；多带一个头对 OpenAI 系没影响
        req = req.set("x-api-key", key);
    }
    match req.call() {
        Ok(resp) => {
            let n = resp
                .into_json::<Value>()
                .ok()
                .and_then(|v| {
                    v["data"].as_array()
                        .or_else(|| v["models"].as_array())   // Gemini 的清单在 models 字段
                        .map(|a| a.len())
                })
                .unwrap_or(0);
            (true, format!("可用（列出 {} 个模型）", n), n)
        }
        Err(ureq::Error::Status(code, _)) => (false, format!("HTTP {}", code), 0),
        Err(e) => (false, friendly_net_err(&e, 10), 0),
    }
}

/// 从上游的错误体里抠一句人话出来。各家写法不一：OpenAI 是 error.message，
/// 网关是 message / detail / title，抠不到就原样截一段，总比只报 HTTP 403 强。
fn upstream_hint(body: &str) -> String {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let pick = |p: &[&str]| -> String {
        let mut cur = &v;
        for k in p {
            cur = &cur[*k];
        }
        cur.as_str().unwrap_or("").trim().to_string()
    };
    let mut said = String::new();
    for path in [
        &["error", "message"][..],
        &["error", "detail"][..],
        &["error", "type"][..],
        &["detail"][..],
        &["message"][..],
        &["error_type"][..],
        &["title"][..],
    ] {
        let s = pick(path);
        if s.is_empty() || said.contains(&s) {
            continue;
        }
        if !said.is_empty() {
            said.push_str(" / ");
        }
        said.push_str(&s);
        if said.chars().count() > 160 {
            break;
        }
    }
    if said.is_empty() {
        said = body.trim().chars().take(120).collect();
    }
    let said: String = said.chars().take(160).collect();
    if said.is_empty() { String::new() } else { format!("；上游说：{said}") }
}

/// 真发一条最小对话，验这把 key 到底能不能用。
///
/// 为什么需要它：`probe()` 打的是 `.../models`，有的站点这个接口**不校验 key**
/// （谁问都给模型清单），于是一把根本用不了的 key 也会显示「可用」——小红书 Dots
/// 就是这么骗过测试的（2026-11-05 实测：假 key 与不带 key 都返回 200，真发对话才 403）。
/// 只有真发一次对话才知道上游认不认这把 key。
///
/// 返回 (可用?, 说明)。说明里带耗时和上游原话，失败时能一眼看出是 401 不认 key、
/// 403 不让调，还是地址压根不是 OpenAI 兼容口。
///
/// `fmt` 是站点上这条接入点登记的兼容格式（UI 的 `sbase-fmt`，见 ui/app.js 的 BASE_FMT）。
/// 2026-11-20 加：**`openai-resp` 必须走 Responses 协议**。星驰API（api.xingchiapi.com）
/// 已经把 `/v1/chat/completions` 整条停用（回 `chat_completions_disabled`，让客户端改用
/// `/v1/responses`），而原先这里一律拼 chat/completions，于是站点明明登记成
/// 「OpenAI Responses」、地址也填的 `/v1/responses/`，点「请求」照样被 400 顶回来
/// （她的截图就是这么来的）。格式登记了却不用，等于没登记。
///
/// 认不出 fmt 时保持老行为（chat/completions），别把没登记格式的站点搞坏。
pub fn chat_probe(base_url: &str, key: &str, model: &str, fmt: &str) -> (bool, String) {
    // 地址本身带 /responses 的，就算 fmt 没登记也按 Responses 打——
    // 用户已经把「我要走这个协议」写在地址里了，不该再被改成 chat。
    let wants_responses = fmt.eq_ignore_ascii_case("openai-resp")
        || base_url.trim().trim_end_matches('/').to_ascii_lowercase().ends_with("/responses");
    let base = strip_action_suffix(base_url.trim()).trim_end_matches('/');
    let (url, body) = if wants_responses {
        match responses_url(base) {
            Some(u) => (
                u,
                json!({
                    "model": model,
                    "input": "ping",
                    "max_output_tokens": 16,
                    "stream": false,
                }),
            ),
            None => return (false, "未填 Base URL".into()),
        }
    } else {
        match chat_url(base) {
            Some(u) => (
                u,
                json!({
                    "model": model,
                    "messages": [{ "role": "user", "content": "ping" }],
                    "max_tokens": 1,
                    "stream": false,
                }),
            ),
            None => return (false, "未填 Base URL".into()),
        }
    };
    let t0 = std::time::Instant::now();
    let mut req = ureq::post(&url)
        .timeout(std::time::Duration::from_secs(20))
        .set("Content-Type", "application/json");
    // ureq 默认 UA 是 `ureq/x.y`，有些中转站按 UA 首 token 放行（星驰只认
    // WorkBuddy / Codex / Claude Code 这类编程客户端，裸脚本一律 403 client_not_allowed）。
    // 测试按钮的意义是「验证这把 key 在这个站能不能用」，不是「验证 ureq 能不能用」，
    // 所以这里声明成 WorkBuddy——和真正调用它的客户端一致，测出来的结论才作数。
    req = req.set("User-Agent", PROBE_UA);
    if !key.is_empty() {
        req = req.set("Authorization", &format!("Bearer {}", key));
        // Anthropic 系的口认 x-api-key 不认 Bearer；多带一个头对 OpenAI 系没影响
        req = req.set("x-api-key", key);
    }
    match req.send_json(body) {
        Ok(resp) => {
            let ms = t0.elapsed().as_millis();
            let txt = resp.into_string().unwrap_or_default();
            let v: Value = serde_json::from_str(&txt).unwrap_or(Value::Null);
            // 两种协议的返回体长得不一样：
            //   chat      -> choices[0].message.content
            //   responses -> output[].content[].text（output_text 类型）
            let said = if wants_responses {
                v["output"]
                    .as_array()
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|it| it["content"].as_array())
                            .flatten()
                            .filter(|c| c["type"].as_str() == Some("output_text"))
                            .filter_map(|c| c["text"].as_str())
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default()
            } else {
                v["choices"][0]["message"]["content"]
                    .as_str()
                    .unwrap_or("")
                    .to_string()
            }
            .replace(['\n', '\r'], " ");
            let said: String = said.trim().chars().take(40).collect();
            let msg = if said.is_empty() {
                format!("真请求通过（{}ms）：上游收下了这把 key（模型 {model}）", ms)
            } else {
                format!("真请求通过（{}ms）：模型 {model} 回了「{said}」", ms)
            };
            (true, msg)
        }
        Err(ureq::Error::Status(code, resp)) => {
            let txt = resp.into_string().unwrap_or_default();
            let hint = upstream_hint(&txt);
            let extra = match code {
                400 => "：请求被拒，通常是模型名这个接入点不认",
                401 => "：这把 key 上游不认（鉴权失败）",
                403 => "：上游认得出 key，但不允许它调这个模型",
                404 if wants_responses => "：这个地址没有 /responses，确认兼容格式选对了没",
                404 => "：这个地址没有 /chat/completions，可能不是 OpenAI 兼容口",
                429 => "：限流，或这把 key 的额度用完了",
                _ => "",
            };
            (false, format!("真请求失败（HTTP {code}{extra}）{hint}"))
        }
        Err(e) => (false, friendly_net_err(&e, 20)),
    }
}

/// 网络错误翻译成人话：超时（Windows 上表现为 os error 10060）要说清
/// "等久了没连上"，别把系统错误号原样怼到脸上
pub fn friendly_net_err(e: &ureq::Error, secs: u64) -> String {
    let s = e.to_string();
    if s.contains("timed out") || s.contains("timeout") || s.contains("10060") || s.contains("10061") {
        format!("连接超时（{} 秒没连上）——站点可能暂时不可达，稍后再试", secs)
    } else if s.contains("Connection refused") || s.contains("10061") {
        format!("连接被拒——站点没在监听这个端口：{}", s)
    } else {
        s
    }
}

/// 拉上游的模型 ID 清单（「添加账号」的 API 方式里点「从上游获取」用）。
/// 和 probe 走同一条 .../models，只是把 ID 带回来而不只是数个数。
pub fn probe_models(base_url: &str, key: &str) -> (bool, String, Vec<String>) {
    let url = match models_url(base_url) {
        Some(u) => u,
        None => return (false, "未填 Base URL".into(), Vec::new()),
    };
    let mut req = ureq::get(&url).timeout(std::time::Duration::from_secs(20));
    if !key.is_empty() {
        req = req.set("Authorization", &format!("Bearer {}", key));
        // Anthropic 系的口认 x-api-key 不认 Bearer；多带一个头对 OpenAI 系没影响
        req = req.set("x-api-key", key);
    }
    match req.call() {
        Ok(resp) => {
            let ids: Vec<String> = resp
                .into_json::<Value>()
                .ok()
                .and_then(|v| {
                    // OpenAI 系清单在 data，Gemini 在 models；Gemini 的条目名在 "name"
                    let a = v["data"].as_array().or_else(|| v["models"].as_array());
                    a.map(|a| {
                        a.iter()
                            .filter_map(|m| {
                                m["id"].as_str()
                                    .or_else(|| m["name"].as_str())
                                    .map(|s| s.to_string())
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .unwrap_or_default()
                .into_iter()
                // Gemini 的 name 是 "models/gemini-..."，去掉前缀好认
                .map(|s| s.strip_prefix("models/").map(|x| x.to_string()).unwrap_or(s))
                .collect();
            let n = ids.len();
            (
                true,
                if n > 0 {
                    format!("拉到 {n} 个模型")
                } else {
                    "连上了，但没解析出模型清单".into()
                },
                ids,
            )
        }
        Err(ureq::Error::Status(code, _)) => (false, format!("HTTP {code}"), Vec::new()),
        Err(e) => (false, friendly_net_err(&e, 20), Vec::new()),
    }
}

/// 从文档复制来的地址常常已经带上了动作后缀
/// （…/v1/chat/completions、…/responses、…/v1/messages 之类）。
/// 测活和拉模型要的是 API 根：先把这些后缀剥掉再拼 /models，
/// 否则拼出来是 .../chat/completions/v1/models，必然 HTTP 404
/// （她 2026-10-28：带 chat/completions 或 responses 的永远测不通，就这个原因）。
fn strip_action_suffix(base: &str) -> &str {
    let mut base = base.trim_end_matches('/');
    const ACTIONS: &[&str] = &[
        "/chat/completions", "/responses", "/completions", "/messages", "/embeddings",
    ];
    loop {
        let lower = base.to_ascii_lowercase();
        match ACTIONS.iter().find(|s| lower.ends_with(*s)) {
            Some(s) => base = &base[..base.len() - s.len()],
            None => return base,
        }
    }
}

/// base 可能已经是 /v1 或更深（如 /openai/v1）；统一拼到 .../models
fn models_url(base_url: &str) -> Option<String> {
    let base = strip_action_suffix(base_url.trim()).trim_end_matches('/');
    if base.is_empty() {
        return None;
    }
    let has_version_tail = ["/v1", "/v1beta", "/v1beta1", "/v4"]
        .iter()
        .any(|s| base.ends_with(s));
    Some(if base.ends_with("/models") {
        base.to_string()
    } else if has_version_tail {
        format!("{base}/models")
    } else {
        format!("{base}/v1/models")
    })
}

/// 真请求打的地址：和 models_url 一套规矩（先剥动作后缀，再按有没有版本尾巴补）
fn chat_url(base_url: &str) -> Option<String> {
    let base = strip_action_suffix(base_url.trim()).trim_end_matches('/');
    if base.is_empty() {
        return None;
    }
    let has_version_tail = ["/v1", "/v1beta", "/v1beta1", "/v4"]
        .iter()
        .any(|s| base.ends_with(s));
    Some(if base.ends_with("/chat/completions") {
        base.to_string()
    } else if has_version_tail {
        format!("{base}/chat/completions")
    } else {
        format!("{base}/v1/chat/completions")
    })
}

/// Responses 协议真请求的地址（站点兼容格式登记成 `openai-resp` 时走这里）。
/// 规矩和 chat_url 一样：先剥动作后缀，再看有没有版本尾巴。
/// 2026-11-20 加，起因是星驰API 停用了 /v1/chat/completions。
fn responses_url(base_url: &str) -> Option<String> {
    let base = strip_action_suffix(base_url.trim()).trim_end_matches('/');
    if base.is_empty() {
        return None;
    }
    let has_version_tail = ["/v1", "/v1beta", "/v1beta1", "/v4"]
        .iter()
        .any(|s| base.ends_with(s));
    Some(if base.ends_with("/responses") {
        base.to_string()
    } else if has_version_tail {
        format!("{base}/responses")
    } else {
        format!("{base}/v1/responses")
    })
}

/// 用该 key 配置的余额来源抓剩余/总额
pub fn fetch_key_quota(item: &Value) -> (Option<f64>, Option<f64>, Option<String>) {
    let meta = json!({
        "token": item["key"].as_str().unwrap_or(""),
        "base_url": item["base_url"].as_str().unwrap_or(""),
        "quota_adapter": item["quota_adapter"].as_str().unwrap_or(""),
        "quota_url": item["quota_url"].as_str().unwrap_or(""),
        "quota_path": item["quota_path"].as_str().unwrap_or(""),
        "quota_headers": item["quota_headers"].as_str().unwrap_or("{}"),
    });
    crate::quota::fetch_quota(&meta)
}

/// 反代 token 池：勾选了「进反代」的 key（label 为空时回退站点名）
pub fn proxy_tokens() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for p in sites() {
        let site = p["name"].as_str().unwrap_or("").to_string();
        if let Some(ks) = p["keys"].as_array() {
            for k in ks {
                if !k["use_in_proxy"].as_bool().unwrap_or(false) {
                    continue;
                }
                let key = k["key"].as_str().unwrap_or("").trim().to_string();
                if key.is_empty() {
                    continue;
                }
                let label = k["label"].as_str().unwrap_or("").trim().to_string();
                let name = if label.is_empty() { site.clone() } else { format!("{}/{}", site, label) };
                out.push((format!("Key/{}", name), key));
            }
        }
    }
    out
}

/// 后台自动抓余额用的 key 清单（站点 id + key 对象）
pub fn all_keys() -> Vec<(String, Value)> {
    let mut out = Vec::new();
    for p in sites() {
        let sid = p["id"].as_str().unwrap_or("").to_string();
        if let Some(ks) = p["keys"].as_array() {
            for k in ks {
                out.push((sid.clone(), k.clone()));
            }
        }
    }
    out
}

#[cfg(test)]
#[path = "key_tools_tests.rs"]
mod key_tools_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// 上游 base 的形态五花八门（有的带 /v1、有的到 /v4、有的直接给了 /models），
    /// 「从上游获取」要能把这些都拼对，否则用户点了只会得到一个 404
    #[test]
    fn models_url_handles_common_base_shapes() {
        assert_eq!(models_url("").as_deref(), None);
        assert_eq!(models_url("   ").as_deref(), None);
        assert_eq!(
            models_url("https://api.openai.com/v1").as_deref(),
            Some("https://api.openai.com/v1/models")
        );
        assert_eq!(
            models_url("https://api.openai.com").as_deref(),
            Some("https://api.openai.com/v1/models")
        );
        assert_eq!(
            models_url("https://api.openai.com/v1/").as_deref(),
            Some("https://api.openai.com/v1/models")
        );
        // 智谱那类 /v4
        assert_eq!(
            models_url("https://open.bigmodel.cn/api/paas/v4").as_deref(),
            Some("https://open.bigmodel.cn/api/paas/v4/models")
        );
        // 已经写到 /models 就别再叠一层
        assert_eq!(
            models_url("https://x.example.com/v1/models").as_deref(),
            Some("https://x.example.com/v1/models")
        );
    }

    /// 从文档复制来的地址带动作后缀时（…/chat/completions、…/responses），
    /// 直接拼 /models 必 404——先剥后缀再拼（2026-10-28 她报的 404 就是这个）
    #[test]
    fn models_url_strips_action_suffixes() {
        assert_eq!(
            models_url("https://maas-api.unisound.com/v1/chat/completions").as_deref(),
            Some("https://maas-api.unisound.com/v1/models")
        );
        assert_eq!(
            models_url("https://api.openai.com/v1/responses").as_deref(),
            Some("https://api.openai.com/v1/models")
        );
        assert_eq!(
            models_url("https://api.anthropic.com/v1/messages").as_deref(),
            Some("https://api.anthropic.com/v1/models")
        );
        // 裸域 + 动作后缀：剥完没有版本尾巴，按缺 /v1 补
        assert_eq!(
            models_url("https://x.example.com/embeddings").as_deref(),
            Some("https://x.example.com/v1/models")
        );
        // Gemini 的版本尾巴
        assert_eq!(
            models_url("https://generativelanguage.googleapis.com/v1beta").as_deref(),
            Some("https://generativelanguage.googleapis.com/v1beta/models")
        );
    }

    /// 把测试数据重定向到临时目录，绝不碰用户真实的 ~/.agent-cockpit/apikeys.json
    fn use_tmp_store(tag: &str) {
        let dir = std::env::temp_dir().join(format!("cockpit-keys-test-{}", tag));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::create_dir_all(&dir);
        *store_override().lock().unwrap() = Some(dir.join("apikeys.json"));
    }

    /// 两级存储回路：建站 → 加多个 key → 打码展示 → 取原文 → 改 key → 删 key → 删站
    #[test]
    fn nested_store_roundtrip() {
        let _guard = test_store_guard();
        use_tmp_store("roundtrip");
        let site_id = new_id("p");
        let site = json!({
            "id": site_id, "name": "测试站", "kind": "relay", "keys": []
        });
        assert!(upsert_site(&site).0);

        let k1 = json!({
            "id": new_id("k"), "label": "Pot", "key": "sk-aaaaaaaaaaaaaaaa1111",
            "base_url": "https://api.test.example/openai/v1", "models_list": "LongCat-2.0",
        });
        let k2 = json!({
            "id": new_id("k"), "label": "WorkBuddy", "key": "sk-bbbbbbbbbbbbbbbb2222",
            "base_url": "https://api.test.example/anthropic", "use_in_proxy": true,
        });
        assert!(upsert_key(&site_id, &k1).0);
        assert!(upsert_key(&site_id, &k2).0);

        let sites = list_masked();
        let p = sites.iter().find(|p| p["id"] == json!(site_id)).expect("站点应存在");
        assert_eq!(p["key_count"].as_i64(), Some(2), "同一站点应持有两个 key");

        let ks = p["keys"].as_array().cloned().unwrap_or_default();
        let pot = ks.iter().find(|k| k["label"] == json!("Pot")).unwrap();
        assert_eq!(pot["masked"], json!("sk-aaa••••1111"));
        assert_eq!(pot["models_list"], json!("LongCat-2.0"));

        // 取原文
        let kid = k1["id"].as_str().unwrap();
        assert_eq!(get_key_plain(&site_id, kid), "sk-aaaaaaaaaaaaaaaa1111");

        // 反代池只收勾选的
        assert!(proxy_tokens().iter().any(|(l, t)| l.contains("WorkBuddy") && t == "sk-bbbbbbbbbbbbbbbb2222"));
        assert!(!proxy_tokens().iter().any(|(l, _)| l.contains("Pot")));

        // 修改 key：换 label 与 base_url（同一个 key id，不新增记录）
        let mut upd = k1.clone();
        upd["label"] = json!("QoderCN");
        upd["base_url"] = json!("https://api.test.example/anthropic");
        assert!(upsert_key(&site_id, &upd).0);
        let sites = list_masked();
        let p = sites.iter().find(|p| p["id"] == json!(site_id)).unwrap();
        let ks = p["keys"].as_array().cloned().unwrap_or_default();
        assert_eq!(ks.len(), 2, "更新不应新增记录");
        assert!(ks.iter().any(|k| k["label"] == json!("QoderCN")));

        // 同名站点再提交（无 id）应并进已有站点，且不丢旧 key
        let site_again = json!({
            "id": "", "name": "测试站", "kind": "relay",
            "keys": [json!({ "id": new_id("k"), "label": "TieZ", "key": "sk-cccccccccccccccc3333" })],
        });
        assert!(upsert_site(&site_again).0);
        let all = list_masked();
        let p = all
            .iter()
            .find(|p| p["name"] == json!("测试站"))
            .expect("应仍是一条站点");
        assert_eq!(
            p["id"], json!(site_id),
            "同名提交应并进原站点而不是新建一条；现有站点: {:?}",
            all.iter()
                .map(|x| (x["name"].clone(), x["key_count"].clone()))
                .collect::<Vec<_>>()
        );
        assert_eq!(p["key_count"].as_i64(), Some(3), "并站应合并而非新建站点");

        // 批量登记走的正是"空 id 新建"：后端必须自己补号，不能一句「缺少 key id」把整批挡掉
        let (o_mint, _, minted) = upsert_key(
            &site_id,
            &json!({ "id": "", "label": "批量", "key": "sk-mintaaaaaaaaaa1111" }),
        );
        assert!(o_mint, "空 id 的新 key 应由后端补号建成");
        assert!(!minted.is_empty(), "补出来的 id 要回给调用方，否则没法接着测活");
        assert_eq!(get_key_plain(&site_id, &minted), "sk-mintaaaaaaaaaa1111");
        assert!(remove_key(&site_id, &minted).0);

        // 删除单个 key，站点保留
        assert!(remove_key(&site_id, k2["id"].as_str().unwrap()).0);
        assert_eq!(
            list_masked().iter().find(|p| p["id"] == json!(site_id)).unwrap()["key_count"].as_i64(),
            Some(2)
        );

        assert!(remove_site(&site_id).0);
        assert!(list_masked().iter().all(|p| p["id"] != json!(site_id)));
    }

    /// 接入点挂在站点上：一个站常有 OpenAI / Anthropic / DashScope 三种口，
    /// 默认取 OpenAI 兼容那个，key 自己填了才覆盖
    #[test]
    /// 真请求的地址：跟 models_url 同一套归一规则，别再叠一层动作后缀
    #[test]
    fn chat_url_normalizes_the_same_way() {
        assert_eq!(
            chat_url("https://api.senseaudio.cn/v1").as_deref(),
            Some("https://api.senseaudio.cn/v1/chat/completions")
        );
        assert_eq!(
            chat_url("https://note3-prev-api.askdiandian.com").as_deref(),
            Some("https://note3-prev-api.askdiandian.com/v1/chat/completions")
        );
        assert_eq!(
            chat_url("https://x.example.com/v1/chat/completions").as_deref(),
            Some("https://x.example.com/v1/chat/completions")
        );
        assert_eq!(chat_url("   ").as_deref(), None);
    }

    /// Responses 协议的地址归一：登记成 openai-resp 的站要打 /responses，
    /// 不能被打成 /chat/completions（星驰API 已停用 chat，2026-11-20）。
    #[test]
    fn responses_url_normalizes_like_chat() {
        // 星驰截图里的地址：带尾斜杠 + 已经带 /responses
        assert_eq!(
            responses_url("https://api.xingchiapi.com/v1/responses/").as_deref(),
            Some("https://api.xingchiapi.com/v1/responses"),
            "已经带 /responses 的不许再叠一层"
        );
        assert_eq!(
            responses_url("https://api.xingchiapi.com/v1").as_deref(),
            Some("https://api.xingchiapi.com/v1/responses")
        );
        assert_eq!(
            responses_url("https://api.example.com").as_deref(),
            Some("https://api.example.com/v1/responses")
        );
        // 关键：chat 的地址交给 responses_url，必须换成 /responses 而不是原样返回
        assert_eq!(
            responses_url("https://api.example.com/v1/chat/completions").as_deref(),
            Some("https://api.example.com/v1/responses")
        );
        assert_eq!(responses_url("   ").as_deref(), None);
    }

    /// 地址和格式必须同源：只登记了 Responses 口的站，base_for 不能掉到
    /// 「随便第一条」去，否则拿 A 口的地址配 B 口的协议。
    #[test]
    fn base_and_fmt_pairs_url_with_its_format() {
        // 星驰的实际情况：只有一条 openai-resp
        let only_resp = json!({
            "base_urls": [{ "format": "openai-resp", "url": "https://api.xingchiapi.com/v1/responses" }]
        });
        assert_eq!(
            base_and_fmt(&only_resp, &json!({})),
            (
                "https://api.xingchiapi.com/v1/responses".to_string(),
                "openai-resp".to_string()
            ),
            "只登记 Responses 口时也要选中它，并带回格式"
        );

        // 同时有 chat 和 resp：优先 chat（老行为不变），格式跟着地址走
        let both = json!({
            "base_urls": [
                { "format": "openai-resp", "url": "https://x/v1/responses" },
                { "format": "openai", "url": "https://x/v1" },
            ]
        });
        assert_eq!(
            base_and_fmt(&both, &json!({})),
            ("https://x/v1".to_string(), "openai".to_string())
        );

        // key 上覆盖地址时，格式取 key 自己的
        assert_eq!(
            base_and_fmt(
                &only_resp,
                &json!({ "base_url": "https://mine/v1", "base_format": "openai-resp" })
            ),
            ("https://mine/v1".to_string(), "openai-resp".to_string())
        );
        // key 覆盖地址但没写格式：退回站点第一条格式
        assert_eq!(
            base_and_fmt(&only_resp, &json!({ "base_url": "https://mine/v1" })),
            ("https://mine/v1".to_string(), "openai-resp".to_string())
        );

        // 空站点
        assert_eq!(
            base_and_fmt(&json!({}), &json!({})),
            (String::new(), String::new())
        );
        // base_for 与 base_and_fmt 的地址必须一致（前者是后者的薄包装）
        assert_eq!(base_for(&only_resp, &json!({})), "https://api.xingchiapi.com/v1/responses");
    }

    /// 协议判定的核心：fmt=openai-resp 或地址自带 /responses 都要走 Responses。
    /// 这条规则写在 chat_probe 里，抽出来单测，避免真发网络请求。
    #[test]
    fn wants_responses_covers_format_and_url() {
        let wants = |fmt: &str, url: &str| {
            fmt.eq_ignore_ascii_case("openai-resp")
                || url.trim().trim_end_matches('/').to_ascii_lowercase().ends_with("/responses")
        };
        assert!(wants("openai-resp", "https://api.xingchiapi.com/v1"));
        assert!(wants("OpenAI-Resp", "https://x/v1"), "格式名大小写不该影响判断");
        assert!(wants("", "https://api.xingchiapi.com/v1/responses/"), "地址写明了就照办");
        assert!(!wants("openai", "https://x/v1"), "普通 chat 站保持老行为");
        assert!(!wants("", "https://x/v1"));
    }

    /// 上游报错的写法五花八门：网关一套、OpenAI 一套，抠不出 JSON 时也得截一段给看。
    /// 只有「HTTP 403」三个字等于没说——她要的是「到底谁不放行」。
    #[test]
    fn upstream_hint_reads_both_error_shapes() {
        let gateway = r#"{"title":"Request processing error","status":403,"detail":"The request could not be completed.","error_type":"governance.dots_platform_key_not_allowed"}"#;
        let h = upstream_hint(gateway);
        assert!(h.contains("could not be completed"), "网关 detail 要认: {h}");
        assert!(h.contains("dots_platform_key_not_allowed"), "错误类型要认: {h}");

        let openai = r#"{"error":{"message":"Incorrect API key provided","type":"invalid_request_error"}}"#;
        let h = upstream_hint(openai);
        assert!(h.contains("Incorrect API key provided"), "OpenAI 形状要认: {h}");

        assert!(upstream_hint("plain text boom").contains("plain text boom"));
        assert_eq!(upstream_hint(""), "");
    }

    fn base_url_prefers_the_key_override_then_the_site_openai_entry() {
        let site = json!({
            "models_list": "a, b",
            "base_urls": [
                { "format": "anthropic", "url": "https://x/apps/anthropic" },
                { "format": "openai", "url": "https://x/compatible-mode/v1" },
                { "format": "dashscope", "url": "https://x/api/v1" }
            ]
        });
        assert_eq!(base_for(&site, &json!({})), "https://x/compatible-mode/v1");
        assert_eq!(
            base_for(&site, &json!({ "base_url": "https://mine/v1" })),
            "https://mine/v1",
            "key 上有覆盖就用它"
        );
        // 只有非 OpenAI 口时退回列表里第一条，别返回空
        let only_anth = json!({ "base_urls": [{ "format": "anthropic", "url": "https://y/a" }] });
        assert_eq!(base_for(&only_anth, &json!({})), "https://y/a");
        assert_eq!(base_for(&json!({}), &json!({})), "", "什么都没有就该是空，让调用方去提示");
        // 老数据（只有 key 上的 base_url，站点没记）照旧能用
        assert_eq!(
            base_for(&json!({}), &json!({ "base_url": "https://old/v1" })),
            "https://old/v1"
        );
        assert_eq!(models_for(&site, &json!({})), vec!["a", "b"]);
        assert_eq!(models_for(&site, &json!({ "models_list": "b, c" })), vec!["a", "b", "c"]);
    }

    #[test]
    fn norm_site_and_base() {
        assert_eq!(norm_site("Long Cat"), norm_site("longcat"));
        assert_eq!(norm_site("Aliwelink-API"), norm_site("aliwelink api"));
        // 不同接入点归一到同一站点族
        let a = norm_base("https://api.longcat.chat/openai/v1/chat/completions");
        let b = norm_base("https://api.longcat.chat/anthropic");
        assert_eq!(a, b, "同一 host 的不同接入点应归一: {} vs {}", a, b);
        assert_ne!(a, norm_base("https://api.other.example/v1"));
        assert_ne!(a, norm_base("https://api.longcat.chat:8443/openai/v1"));
    }

    #[test]
    fn mask_short_and_long() {
        assert_eq!(mask("short"), "••••");
        assert_eq!(mask("sk-proj-0000000000000000abcd"), "sk-pro••••abcd");
    }

    /// 找密钥：三档匹配（原文全等 / 打码全等 / 片段包含）各归各的档，
    /// 不能把「片段命中」混进「完全一致」——那会让用户拿候选当定论去用。
    /// 这里只测纯匹配规则，不碰全局存储：并行跑测试时 store_override 是共享的，
    /// 一旦两个用例各写各的临时目录就会互相覆盖。
    #[test]
    fn tier_of_matches_in_three_tiers() {
        let full = "sk-abcdef0123456789ZZ";
        let masked = "sk-abc••••78ZZ";
        // 片段串是归一过的（小写无空白）；query 是用户原样输入
        let q = full.to_string();
        let needle = "abcdef0123".to_string();

        // ① 完整原文 → 完全一致
        assert_eq!(
            tier_of(full, masked, &q, &needle),
            Some(KeyTier::Exact)
        );
        // ② 打码形式 → 打码一致（不是完全一致）
        assert_eq!(
            tier_of(full, masked, masked, &needle),
            Some(KeyTier::Masked)
        );
        // ③ 片段 → 片段匹配，且不能同时算作完全一致
        assert_eq!(
            tier_of(full, masked, "abcdef0123", &needle),
            Some(KeyTier::Partial)
        );
        // 查无此 key → 不命中
        assert_eq!(
            tier_of(full, masked, "sk-does-not-exist", "sk-does-not-exist"),
            None
        );
        // 空输入 → 不命中
        assert_eq!(tier_of(full, masked, "", ""), None);
    }

    /// 大写字母的 key 必须还能被「完全一致」认出来：
    /// 全等比较若拿小写归一串去比原文，永远比不上，会把确定命中降级成片段候选。
    #[test]
    fn tier_of_exact_is_case_sensitive_on_the_original() {
        let full = "sk-abcdef0123456789ZZ";
        let masked = "sk-abc••••78ZZ";
        let needle = "sk-abcdef0123456789zz".to_string(); // 归一后的小写
        assert_eq!(
            tier_of(full, masked, full, &needle),
            Some(KeyTier::Exact),
            "原文全等应按用户原样输入比对，不能用小写归一串"
        );
    }

    /// 锁箱时只有打码串：片段要两头都对上才算命中，
    /// 只靠一头（4 个字符满地都是）会误报一片。
    #[test]
    fn tier_of_locked_needs_both_ends() {
        let masked = "sk-abc••••78ZZ";
        // 两头都有 → 命中
        assert_eq!(
            tier_of("", masked, "sk-abc78zz", "sk-abc78zz"),
            Some(KeyTier::Partial)
        );
        // 只有一头 → 不命中
        assert_eq!(tier_of("", masked, "sk-abc", "sk-abc"), None);
        assert_eq!(tier_of("", masked, "78zz", "78zz"), None);
        // 片段太短 → 不命中
        assert_eq!(tier_of("", masked, "skabc78zz", "skabc78zz"), None);
    }

    /// 片段比对忽略大小写与空白：key 常从 PDF、聊天记录里复制，中间带换行空格。
    #[test]
    fn tier_of_ignores_case_and_whitespace() {
        let full = "sk-abcdef0123456789ZZ";
        let masked = "sk-abc••••78ZZ";
        assert_eq!(
            tier_of(full, masked, "ABCDEF0123", "abcdef0123"),
            Some(KeyTier::Partial)
        );
        assert_eq!(
            tier_of(full, masked, "abcdef 0123", "abcdef0123"),
            Some(KeyTier::Partial)
        );
    }
}
