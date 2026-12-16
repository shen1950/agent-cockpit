// 本地 OpenAI 兼容反代：按来源池轮询替换 Authorization，成功响应流式转发（保留 SSE）
// 请求带的 key 决定能用哪些上游组：命中下发的 key 就只在那几个上游组里挑上游；
// 不认识的 key 退回"全部启用的上游组"（兼容老的用法）。
use crate::gateway::{self, Upstream};
use crate::registry::{all_apps, load_instances};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use tiny_http::{Header, Response, Server, StatusCode};

/// Qoder 分支的"开头看一眼"上限：读到第一个 SSE 空行就停，最多也就这么多字节。
/// 不用固定字节数是因为 `take(N).read_to_end()` 会阻塞到凑满 N 字节或 EOF——
/// 短回答要等整条流结束、慢模型要等好几秒，客户端首包超时就把这一轮判成失败。
const HEAD_PROBE_MAX: usize = 2048;

/// 读到一个完整 SSE 帧（空行收尾）就返回，最多 `HEAD_PROBE_MAX` 字节。
/// 不能用 `take(N).read_to_end()`：那会一直阻塞到凑满 N 字节或 EOF，
/// 短回答要等整条流跑完、慢模型要等好几秒，客户端首包超时就把这一轮判成失败。
fn read_first_frame<R: Read>(r: &mut R) -> Vec<u8> {
    let mut head = Vec::new();
    let mut one = [0u8; 1];
    while head.len() < HEAD_PROBE_MAX {
        match r.read(&mut one) {
            Ok(0) => break,
            Ok(_) => {
                head.push(one[0]);
                if head.ends_with(b"\n\n") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    head
}

#[derive(Default)]
pub struct Proxy {
    running: AtomicBool,
    idx: AtomicUsize,
    port: AtomicU16,
    upstream: Mutex<String>,
    strategy: Mutex<String>,
    logs: Mutex<VecDeque<Value>>,
    server: Mutex<Option<Arc<Server>>>,
}

/// 兼容保留：老式（无上游组配置）时的成员清单 = 所有登记过 token 的账号 + 勾了「进反代」的 Key
pub fn legacy_pool(global_upstream: &str) -> Vec<Upstream> {
    let mut out = Vec::new();
    let off = gateway::sources_off();
    for app in all_apps() {
        for m in load_instances(&app.id) {
            let name = m["name"].as_str().unwrap_or("");
            if off.contains(&gateway::member_src_instance(&app.id, name)) { continue; }
            if app.id == "zcode" {
                if crate::zcode::proxy_available(name) {
                    out.push(Upstream { label: format!("{}/{name}", app.name), token: name.to_string(),
                        base_url: crate::zcproxy::BASE_MARK.to_string(), pool: "（未分池）".into() });
                }
                continue;
            }
            let tok = m["token"].as_str().unwrap_or("").trim().to_string();
            if tok.is_empty() {
                continue;
            }
            let own = m["proxy_base_url"].as_str().unwrap_or("").trim().to_string();
            out.push(Upstream {
                label: format!("{}/{}", app.name, m["name"].as_str().unwrap_or("")),
                token: tok,
                base_url: if own.is_empty() { global_upstream.to_string() } else { own },
                pool: "（未分池）".into(),
            });
        }
    }
    for site in crate::keys::sites() {
        let site_id = site["id"].as_str().unwrap_or_default();
        let site_name = site["name"].as_str().unwrap_or_default();
        for key in site["keys"].as_array().into_iter().flatten() {
            let token = key["key"].as_str().unwrap_or_default().trim();
            let src = gateway::member_src_key(site_id, key["id"].as_str().unwrap_or_default());
            if key["use_in_proxy"] != true || token.is_empty() || off.contains(&src) { continue; }
            let label = key["label"].as_str().unwrap_or_default().trim();
            out.push(Upstream {
                label: if label.is_empty() { format!("Key/{site_name}") } else { format!("Key/{site_name}/{label}") },
                token: token.to_owned(),
                base_url: global_upstream.to_string(),
                pool: "（未分池）".into(),
            });
        }
    }
    out
}

/// 一次请求的路由结果
pub struct Route {
    pub ups: Vec<Upstream>,
    pub dist_id: String,    // 命中的下发 key id（空 = 未识别，不计数）
    pub via: String,        // 展示用：key 名（授权上游组）
    pub disabled: bool,     // 命中的 key 被停用
}

/// 按请求带来的 key 决定这次能用哪些上游。
/// 没配上游组就退回老行为（所有登记 token 的账号 + 勾选进反代的 Key 一起轮询）。
pub fn pick_upstreams(incoming: &str, global_upstream: &str) -> Route {
    let empty_route = |ups, dist_id: &str, via: String, disabled| Route {
        ups,
        dist_id: dist_id.to_string(),
        via,
        disabled,
    };
    let pools = gateway::pools();
    if let Some(d) = gateway::find_dist(incoming) {
        let name = d["name"].as_str().unwrap_or("未命名").to_string();
        let did = d["id"].as_str().unwrap_or("").to_string();
        if !d["enabled"].as_bool().unwrap_or(true) {
            return empty_route(Vec::new(), &did, name, true);
        }
        let ids: Vec<String> = d["pools"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect();
        let ups = if pools.is_empty() && ids.is_empty() { legacy_pool(global_upstream) }
            else { gateway::upstreams_for(&ids, global_upstream) };
        let pool_names: Vec<String> = if ids.is_empty() {
            vec!["全部上游组".into()]
        } else {
            pools
                .iter()
                .filter(|p| ids.iter().any(|i| i == p["id"].as_str().unwrap_or("")))
                .map(|p| p["name"].as_str().unwrap_or("").to_string())
                .collect()
        };
        let via = format!("{}（{}）", name, pool_names.join("、"));
        return empty_route(ups, &did, via, false);
    }
    if pools.is_empty() {
        return empty_route(legacy_pool(global_upstream), "", String::new(), false);
    }
    // 不认识的 key：所有启用的上游组（便于本机自用，也不破坏老配置）
    empty_route(gateway::upstreams_for(&[], global_upstream), "", String::new(), false)
}

/// 展示用：当前反代可路由到的上游清单（标签）。
/// 有上游组配置时按上游组汇总；没配上游组时退回老式成员清单，界面显示口径不变。
pub fn pool_labels(global_upstream: &str) -> Vec<String> {
    let ups = if gateway::pools().is_empty() {
        legacy_pool(global_upstream)
    } else {
        gateway::upstreams_for(&[], global_upstream)
    };
    let mut out: Vec<String> = Vec::new();
    for u in ups {
        // 有上游组时标签带上池名，一眼能看出这个账号挂在哪个池
        let label = if u.pool == "（未分池）" {
            u.label
        } else {
            format!("{} · {}", u.pool, u.label)
        };
        if !out.iter().any(|x| x == &label) {
            out.push(label);
        }
    }
    out
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes())
        .unwrap_or_else(|_| Header::from_bytes(&b"X-Cockpit"[..], &b"bad-header"[..]).unwrap())
}

impl Proxy {
    pub fn shared() -> Arc<Proxy> {
        Arc::new(Proxy::default())
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    /// 实际监听端口；未运行时为 0
    pub fn port(&self) -> u16 {
        self.port.load(Ordering::Relaxed)
    }

    pub fn config(&self) -> (String, String) {
        (
            self.upstream.lock().unwrap().clone(),
            self.strategy.lock().unwrap().clone(),
        )
    }

    pub fn set_config(&self, upstream: Option<&str>, strategy: Option<&str>) {
        if let Some(u) = upstream {
            if !u.trim().is_empty() {
                *self.upstream.lock().unwrap() = u.trim().to_string();
            }
        }
        if let Some(s) = strategy {
            if !s.is_empty() {
                *self.strategy.lock().unwrap() = s.to_string();
            }
        }
    }

    pub fn recent_logs(&self, n: usize) -> Vec<Value> {
        self.logs.lock().unwrap().iter().rev().take(n).cloned().collect()
    }

    fn push_log(
        &self,
        method: &str,
        path: &str,
        model: Option<String>,
        status: u16,
        account: &str,
        pool: &str,
        via: &str,
    ) {
        crate::gateway_routes::response(status);
        if let Some(m) = &model {
            if m != "-" {
                model_stats_bump(m, status);
            }
        }
        let mut g = self.logs.lock().unwrap();
        g.push_back(json!({
            "ts": chrono::Local::now().format("%H:%M:%S").to_string(),
            "method": method,
            "path": if path.chars().count() > 60 { path.chars().take(60).collect::<String>() } else { path.to_string() },
            "model": model.unwrap_or_else(|| "-".into()),
            "status": status,
            "account": account,
            "pool": pool,
            "via": via,          // 用了哪个下发的 key；空 = 未识别的 key
        }));
        while g.len() > 100 {
            g.pop_front();
        }
    }

    /// 失败快照：客户端（WorkBuddy / ZCode）只会显示一句 "Model request failed."，
    /// 真正的原因——发出去的报文长什么样、上游到底回了什么——必须落到磁盘上。
    /// 只记失败、且只记前几 KB，正常对话不会往这里写东西。
    fn snapshot_fail(
        &self,
        path: &str,
        model: &Option<String>,
        status: u16,
        upstream: &str,
        req_body: &[u8],
        resp_head: &[u8],
    ) {
        use std::io::Write;
        const CAP: usize = 4096;
        const MAX_BYTES: u64 = 512 * 1024;
        let p = crate::registry::base_dir().join("proxy-fail.log");
        // 体积封顶：留最近一次现场，不让它无限长
        if std::fs::metadata(&p).map(|m| m.len() > MAX_BYTES).unwrap_or(false) {
            let _ = std::fs::rename(&p, crate::registry::base_dir().join("proxy-fail.1.log"));
        }
        let clip = |b: &[u8]| -> String {
            let s = String::from_utf8_lossy(&b[..b.len().min(CAP)]);
            s.replace('\r', " ").replace('\n', " ")
        };
        let line = format!(
            "[{}] {} status={} upstream={} model={}\n  req={}\n  resp={}\n",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
            path,
            status,
            upstream,
            model.as_deref().unwrap_or("-"),
            clip(req_body),
            clip(resp_head),
        );
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
            let _ = f.write_all(line.as_bytes());
        }
    }

    /// 上游"后端全排不上"时换 auto 重排一次。
    /// 只在这个明确信号下重试：模型名非法（invalid_model_error）重试也没用，
    /// 白白多花一次配额。返回 Ok 时连首帧一起给出去，调用方直接透传。
    fn qoder_retry_auto(
        &self,
        method: &str,
        url: &str,
        fwd: &[(String, String)],
        token: &str,
        body: &[u8],
    ) -> Option<(Vec<u8>, std::io::BufReader<Box<dyn Read + Send + Sync>>, u16)> {
        let mut v: Value = serde_json::from_slice(body).ok()?;
        v["model"] = json!("auto");
        let b = serde_json::to_vec(&v).ok()?;
        let mut call = ureq::request(method, url).timeout(std::time::Duration::from_secs(300));
        for (k, val) in fwd {
            call = call.set(k, val);
        }
        call = call
            .set("Authorization", &format!("Bearer {}", token))
            .set("User-Agent", "agent-cockpit/2.0");
        let resp = call.send(&b[..]).ok()?;
        let status = resp.status() as u16;
        let mut br = std::io::BufReader::new(resp.into_reader());
        let head = read_first_frame(&mut br);
        // 重排还是排不上，就别把错误帧当成功交出去
        if crate::qproxy::sse_error_message(&head).is_some() {
            return None;
        }
        Some((head, br, status))
    }

    pub fn start(self: &Arc<Self>, port: u16) -> (bool, String) {
        if self.is_running() {
            return (false, "反代已在运行".into());
        }
        let server = match Server::http(("127.0.0.1", port)) {
            Ok(s) => Arc::new(s),
            Err(e) => return (false, format!("端口 {} 占用：{}", port, e)),
        };
        *self.server.lock().unwrap() = Some(server.clone());
        self.port.store(port, Ordering::Relaxed);
        self.running.store(true, Ordering::Relaxed);

        let inner = self.clone();
        thread::spawn(move || {
            while inner.is_running() {
                let req = match server.recv_timeout(std::time::Duration::from_millis(400)) {
                    Ok(Some(r)) => r,
                    Ok(None) => continue,
                    Err(_) => break,
                };
                let worker = inner.clone();
                thread::spawn(move || worker.serve(req));
            }
            // 线程退出时释放最后一个 Server 引用，监听套接字随之关闭
        });
        (true, format!("反代已启动 127.0.0.1:{}", port))
    }

    pub fn stop(&self) -> (bool, String) {
        crate::zcproxy::stop();
        if !self.is_running() {
            return (false, "反代未运行".into());
        }
        self.running.store(false, Ordering::Relaxed);
        if let Some(s) = self.server.lock().unwrap().take() {
            s.unblock();
        }
        (true, "反代已停止".into())
    }

    fn serve(&self, req: tiny_http::Request) {
        let method = req.method().as_str().to_string();
        let desktop = match crate::claude_gateway::route(req.url()) {
            Ok(route) => route,
            Err(_) => { let _ = req.respond(text_response(404, r#"{"error":"unknown desktop route"}"#)); return; }
        };
        let path = desktop.as_ref().map(|(_, path)| path.clone()).unwrap_or_else(|| req.url().to_owned());

        let mut fwd: Vec<(String, String)> = Vec::new();
        let mut attempt_mark = String::new();
        let mut describing = false;
        let mut trace_mark = String::new();
        let mut user_agent = String::new();
        // 客户端带来的 key：决定这次能用哪些上游组（之后会被换成上游自己的凭据）
        let mut incoming_key = String::new();
        for h in req.headers() {
            let name = h.field.as_str().as_str().to_lowercase();
            let val = h.value.as_str().to_string();
            if name == crate::gateway_routes::HEADER {trace_mark=val;continue;}
            if name == "user-agent" {user_agent=val.clone();}
            if name == crate::gateway_dispatch::MARK {
                if crate::gateway_dispatch::verified(&val).is_some() { attempt_mark = val; }
                continue;
            }
            if name == crate::gateway_vision::DESCRIBER_HEADER { describing = true; continue; }
            if name == "authorization" {
                incoming_key = val
                    .strip_prefix("Bearer ")
                    .or_else(|| val.strip_prefix("bearer "))
                    .unwrap_or(&val)
                    .trim()
                    .to_string();
                continue;
            }
            if name == "x-api-key" {
                if incoming_key.is_empty() {
                    incoming_key = val.trim().to_string();
                }
                continue;
            }
            // Gemini 官方客户端用这个头带 key
            if name == "x-goog-api-key" {
                if incoming_key.is_empty() {
                    incoming_key = val.trim().to_string();
                }
                continue;
            }
            // 进站层的回环标记：只用来防回环，不外发上游
            if name == crate::ingress::LOOPBACK_MARK {
                continue;
            }
            if matches!(
                name.as_str(),
                "host" | "content-length" | "transfer-encoding" | "connection" | "accept-encoding"
            ) {
                continue;
            }
            fwd.push((name, val));
        }

        if method == "OPTIONS" {
            let _ = req.respond(
                Response::new_empty(StatusCode(204))
                    .with_header(cors_header())
                    .with_header(header(
                        "Access-Control-Allow-Headers",
                        "authorization,content-type,x-api-key,openai-organization",
                    ))
                    .with_header(header(
                        "Access-Control-Allow-Methods",
                        "POST, GET, PUT, DELETE, OPTIONS",
                    ))
                    .with_header(header("Access-Control-Max-Age", "86400")),
            );
            return;
        }

        // Gemini 客户端还可能把 key 放 query（?key=…）。头里没有才认，别抢 Authorization 的。
        if incoming_key.is_empty() {
            if let Some(q) = path.split('?').nth(1) {
                for pair in q.split('&') {
                    if let Some(v) = pair.strip_prefix("key=") {
                        let v = v.trim();
                        if !v.is_empty() {
                            incoming_key = v.to_string();
                        }
                        break;
                    }
                }
            }
        }

        let mut body = Vec::new();
        let mut req = req;
        let _ = req.as_reader().read_to_end(&mut body);
        if let Some((selected, _)) = &desktop {
            if method == "POST" {
                if let Ok(Value::Object(mut message)) = serde_json::from_slice(&body) {
                    message.insert("model".into(), json!(selected));
                    body = serde_json::to_vec(&message).expect("JSON object serializes");
                }
            }
        }
        let model = crate::ingress::model_from_url(&method, &path).or_else(|| {
            let v: Value = serde_json::from_slice(&body).ok()?;
            v["model"].as_str().map(str::to_owned)
        });
        let _trace = (method=="POST" && !path.contains(":countTokens") &&
            (crate::ingress::Ingress::detect(&method,&path).is_some() || path.split('?').next().unwrap_or("").trim_end_matches('/').ends_with("/chat/completions")))
            .then(||crate::gateway_routes::begin(model.as_deref().unwrap_or("未指定模型"),&user_agent,&trace_mark));

        let (global_upstream, strategy) = self.config();
        let route = pick_upstreams(&incoming_key, &global_upstream);
        let mut ups = route.ups.clone();
        let via = route.via.clone();
        if route.disabled {
            self.push_log(&method, &path, model, 403, "-", "-", &via);
            let _ = req.respond(text_response(
                403,
                &json!({ "error": format!("这个接入密钥「{}」已停用", via) }).to_string(),
            ));
            return;
        }
        // deny-by-default：没带 key / key 不认识一律 401。
        // 老行为（回落到「全部启用的上游组」）只在设置里打开 lan_loose 时保留 ——
        // 那个默认值意味着浏览器里任何网页都能借她的 token 池打上游。
        if route.dist_id.is_empty() && !crate::wbproxy::loose_mode() {
            self.push_log(&method, &path, model, 401, "-", "-", "");
            let _ = req.respond(text_response(
                401,
                &json!({ "error": {
                    "message": "这个 key 不认识。用「本地反代」页里下发的那把 key；\
                                本机自用不想带 key，就去设置里打开「本机宽松模式」。",
                    "type": "invalid_api_key"
                }})
                .to_string(),
            ));
            return;
        }
        // 模型清单本地应答：别的 Agent 接入时基本都先拉 /v1/models，
        // 转发给 WorkBuddy/Trae 的上游必然 404，用户只会看到「填了地址连不上」。
        if let Some((selected, _)) = &desktop {
            if method == "GET" {
                let listed_model = models_for(&ups).into_iter().find(|m| m["id"].as_str() == Some(selected));
                let listed = listed_model.is_some();
                let row = listed_model.as_ref().map(crate::claude_gateway::model_details).unwrap_or(Value::Null);
                let alias = crate::claude_gateway::ALIAS;
                let (status, payload) = if path == "/v1/models" {
                    let data = if listed { vec![row] } else { vec![] };
                    (200, json!({"data":data,"has_more":false,"first_id":data.first().map(|_|alias),"last_id":data.last().map(|_|alias)}))
                } else if listed && path == format!("/v1/models/{alias}") { (200, row) }
                else { (404, json!({"error":"model not found"})) };
                self.push_log(&method, &path, None, status, "-", "-", &via);
                let _ = req.respond(text_response(status, &payload.to_string()));
                return;
            }
        }
        if method == "GET" && (path == "/v1/models" || path == "/models") {
            let data = models_for(&ups);
            self.push_log(&method, &path, None, 200, "-", "-", &via);
            let _ = req.respond(text_response(
                200,
                &json!({ "object": "list", "data": data }).to_string(),
            ));
            return;
        }
        // Codex 模型目录：provider 配了 model_catalog_url 后客户端会带 key 来拉，
        // 选择器和默认模型从此显示反代的真实模型（minimax/…），不再是内置 GPT 集。
        // 带不带 /v1 前缀都认；格式与字段约束见 codexcatalog.rs。
        if method == "GET" && path.split('?').next().unwrap_or(&path).trim_end_matches('/').ends_with("model_catalog.json") {
            let data = crate::codexcatalog::catalog(&models_for(&ups));
            self.push_log(&method, &path, None, 200, "-", "-", &via);
            let _ = req.respond(text_response(
                200,
                &data.to_string(),
            ));
            return;
        }
        // 模型带 Agent 前缀（如 trae/glm-5.3-flash）：只在属于这一家的上游里挑，
        // 指向永远确定。前缀没授权/没账号 → 直接拒绝，别漂到别的 Agent 去。
        let namespace = model.as_deref().and_then(split_namespaced);
        let inference = method == "POST" && !path.contains(":countTokens") &&
            (crate::ingress::Ingress::detect(&method,&path).is_some() || path.split('?').next().unwrap_or("").trim_end_matches('/').ends_with("/chat/completions"));
        if inference {
            if let Some((owner,_)) = namespace {
                if attempt_mark.is_empty() && ups.iter().any(|u|owner_of_base(&u.base_url)==Some(owner)) {
                    let settings = match crate::gateway_dispatch::load() {
                        Ok(s)=>s, Err(e)=>{let _=req.respond(text_response(500,&json!({"error":{"message":e}}).to_string()));return;}
                    };
                    if settings.providers.get(owner).is_some_and(|r|r.scheduled()) {
                        let models=models_for(&ups);
                        crate::gateway_dispatch::run(req,crate::gateway_dispatch::Dispatch {
                            port:self.port(), key:&incoming_key, path:&path, model:model.as_deref().unwrap(),
                            body:&body, headers:&fwd, ups:&ups, settings:&settings, models:&models, describing,
                        });
                        return;
                    }
                }
                if let Err((status,e))=crate::gateway_vision::prepare(&path,model.as_deref().unwrap(),&mut body,&incoming_key,self.port(),describing,||models_for(&route.ups)) {
                    let error=crate::ingress::Ingress::detect(&method,&path).map_or_else(||json!({"error":{"message":e}}),|i|crate::ingress::error_json(i,status,&e));
                    self.push_log(&method,&path,model.clone(),status,"-","-",&via);
                    let _=req.respond(text_response(status,&error.to_string()));return;
                }
            }
            if let Some(id) = crate::gateway_dispatch::verified(&attempt_mark) {
                ups.retain(|u|crate::gateway_dispatch::lane_id(u)==id);
            }
        }
        if let Some((owner, _)) = namespace {
            let filtered: Vec<Upstream> = ups
                .iter()
                .filter(|u| owner_of_base(&u.base_url) == Some(owner))
                .cloned()
                .collect();
            if filtered.is_empty() {
                self.push_log(&method, &path, model.clone(), 404, "-", "-", &via);
                let _ = req.respond(text_response(
                    404,
                    &json!({ "error": {
                        "message": format!(
                            "模型前缀 {owner}/ 没有可用上游：这把接入密钥没授权 {owner} 的上游组，或这家没有可用账号"
                        ),
                        "type": "model_not_found"
                    }})
                    .to_string(),
                ));
                return;
            }
            ups = filtered;

        }
        if ups.is_empty() {
            let hint = if via.is_empty() {
                "没挑到上游：到「反代编制」里建一个上游组，把要用的账号/Key 勾进去；\
                 或者直接用上游组生成的「接入密钥」调用。".to_string()
            } else {
                format!("接入密钥「{}」对应的上游组里没有可用成员（账号没登记 Token，或成员被停用）", via)
            };
            self.push_log(&method, &path, model, 502, "无可用上游", "-", &via);
            let _ = req.respond(text_response(502, &json!({ "error": hint }).to_string()));
            return;
        }
        // ── 多协议进站（ingress.rs）：/v1/responses、/v1/messages、Gemini ──
        // 翻译成 chat 报文后回环走 /v1/chat/completions，路由/上游翻译/日志/记账原链复用。
        // 放在上游选择之前、round-robin 取号之前：外层不消耗轮询序号，只让内层消耗一次。
        let ingress = crate::ingress::Ingress::detect(&method, &path);
        // AStudio accepts native Responses, including Codex tools and SSE.
        let native_responses = ingress == Some(crate::ingress::Ingress::Responses)
            && ups.iter().all(|u| crate::asproxy::is_astudio_base(&u.base_url));
        let native_zcode_messages = ingress == Some(crate::ingress::Ingress::Anthropic)
            && ups.iter().all(|u| crate::zcproxy::is_base(&u.base_url));
        if let Some(ing) = ingress.filter(|_| !native_responses && !native_zcode_messages) {
            if method == "GET" {
                // Gemini 的 GET /v1beta/models：照 models_for 的清单翻成 Google 形状
                let data = models_for(&ups);
                self.push_log(&method, &path, None, 200, "-", "-", &via);
                let _ = req.respond(text_response(
                    200,
                    &crate::ingress::gemini_models_json(&data).to_string(),
                ));
                return;
            }
            self.serve_ingress(req, &method, &path, &body, &fwd, &incoming_key, model, ing, &via, &attempt_mark, describing);
            return;
        }
        // Strip the owner only at the final upstream hop. Translated requests
        // keep it through loopback so the authenticated route stays restricted.
        let req = crate::gateway_cost::Metered::new(req, if inference && namespace.is_some() {model.clone()} else {None},!attempt_mark.is_empty());
        if let Some((_, bare)) = namespace {
            if let Ok(mut v) = serde_json::from_slice::<Value>(&body) {
                v["model"] = json!(bare);
                body = serde_json::to_vec(&v).expect("JSON request serializes");
            }
        }
        let i = if strategy == "random" {
            (std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos() as usize)
                .unwrap_or(0))
                % ups.len()
        } else {
            self.idx.fetch_add(1, Ordering::Relaxed) % ups.len()
        };
        if crate::wbproxy::is_wb_base(&ups[i].base_url) {
            self.serve_wb(req.unverified(), &method, &path, &body, &fwd, &ups, i, &route, model.clone());
            return;
        }
        let up = ups[i].clone();
        crate::gateway_routes::attempt(model.as_deref().unwrap_or("未指定模型"),&up,"按上游组选择账号");
        if crate::zcproxy::is_base(&up.base_url) {
            self.serve_zcode(req.unverified(), &method, &path, &body, &up, &via, &route.dist_id, model.clone());
            return;
        }
        if crate::traeproxy::is_trae_base(&up.base_url) {
            self.serve_trae(req.unverified(), &method, &path, &body, &up, &via, &route.dist_id, model.clone());
            return;
        }
        // MiniMax Code：上游是 Anthropic 协议（/messages + Anthropic SSE），
        // 进 OpenAI 出 OpenAI，翻译层在 mmproxy.rs
        if crate::mmproxy::is_mm_base(&up.base_url) {
            self.serve_mm(req.unverified(), &method, &path, &body, &up, &via, &route.dist_id, model.clone());
            return;
        }
        // 妙手：进程内云端直连（nocode.cn + ai.catpaw.meituan.com），翻译层在 pawbridge.rs
        if crate::pawbridge::is_paw_base(&up.base_url) {
            self.serve_paw(req.unverified(), &method, &path, &body, &up, &via, &route.dist_id, model.clone());
            return;
        }
        // 豆包：进程内云端直连（www.doubao.com/samantha/chat/completion），翻译层在 doubao.rs
        if crate::doubao::is_doubao_base(&up.base_url) {
            self.serve_doubao(req.unverified(), &method, &path, &body, &up, &via, &route.dist_id, model.clone());
            return;
        }
        let t0 = std::time::Instant::now();
        let qoder = crate::qproxy::is_qoder_base(&up.base_url);

        // 千问办公的本地桥挂了就当场拉起来（自愈）：pythonw 起桥 2~5 秒，
        // 比起让客户端吃一个没头没尾的 502 强。起不起来都不拦请求——起失败就让
        // 连接错误如实往上传。
        let base = up.base_url.trim_end_matches('/');
        let is_qw = [crate::qwbridge::PORT, crate::qwbridge::ALT_PORT]
            .iter()
            .any(|port| base == format!("http://127.0.0.1:{port}/v1"));
        let req = if is_qw { req.unverified() } else { req };
        if is_qw && !crate::qwbridge::running_verified() && crate::qwbridge::cred_exists() {
            let _ = crate::qwbridge::start();
        }
        if is_qw && !crate::qwbridge::running_verified() {
            self.push_log(&method, &path, model, 502, "千问桥不可用", "-", &via);
            let _ = req.respond(text_response(502, &json!({ "error": "千问桥不可用，请检查登录状态和端口占用" }).to_string()));
            return;
        }
        // start 可能切换端口，当前请求也必须使用新地址，不能发给旧端口的占用者。
        let target_base = if is_qw { crate::qwbridge::base() } else { up.base_url.clone() };
        let url = crate::qproxy::upstream_url(&target_base, &path);
        if native_responses {
            body = crate::asproxy::prepare_responses(&body);
        }

        // 模型名归一：客户端（WorkBuddy / Cherry Studio / 各家 Agent）发的是自己的模型名，
        // Qoder 不认时仍然回 200，正文却是一帧 SSE `event: error`——客户端读不到字节就直接
        // 把这一轮判成"用户已取消"。所以对 Qoder 上游先把名字收到 auto，日志里记下改了什么。
        let mut model_log = model.clone();
        if qoder && !body.is_empty() {
            if let Ok(v) = serde_json::from_slice::<Value>(&body) {
                if let Some(m) = v["model"].as_str() {
                    let (nm, changed) = crate::qproxy::normalize_model(m);
                    if changed {
                        let mut v2 = v.clone();
                        v2["model"] = json!(nm);
                        body = serde_json::to_vec(&v2).unwrap_or(body);
                        model_log = Some(format!("{}→{}", m, nm));
                    }
                }
            }
        }

        let mut call = ureq::request(&method, &url).timeout(std::time::Duration::from_secs(300));
        for (k, v) in &fwd {
            call = call.set(k, v);
        }
        call = call
            .set("Authorization", &format!("Bearer {}", up.token))
            .set("User-Agent", "agent-cockpit/2.0");
        let res = if body.is_empty() {
            call.call()
        } else {
            // body 已完整缓冲，明确发送长度；本地千问桥按 Content-Length 读取。
            call.send_bytes(&body)
        };

        match res {
            Ok(resp) => {
                let status = resp.status() as u16;
                let ctype = resp
                    .header("Content-Type")
                    .unwrap_or("application/json")
                    .to_string();
                let rd = resp.into_reader();
                // Qoder 上游的"模型不支持/参数不认"是 200 + 流量内错误帧，不是 4xx。
                // 先看一眼开头几百字节：认出来就把话说清楚，别让客户端只显示"已取消"。
                if qoder {
                    // 只读到「第一帧结束」就往下走。原来的 `take(600).read_to_end()`
                    // 会一直阻塞到凑满 600 字节或 EOF：短回答要等整条流跑完、
                    // 慢模型要等好几秒才吐第一个字节，客户端首包/空闲超时就把这一轮
                    // 判成 "Model request failed."——而内容其实已经全在缓冲里了。
                    let mut br = std::io::BufReader::new(rd);
                    let head = read_first_frame(&mut br);
                    if let Some(msg) = crate::qproxy::sse_error_message(&head) {
                        // Qoder 容量紧张时的常态：模型名合法，只是后端排不上队
                        // （`provider_error: All models failed` / `All backends failed`）。
                        // 这不是"这条请求错了"，换 auto 再排一次往往就通了——auto 是上游
                        // 自己的调度口。不重试的话，客户端只会看到一句 "Model request failed."。
                        let used = serde_json::from_slice::<Value>(&body)
                            .ok()
                            .and_then(|v| v["model"].as_str().map(|s| s.to_string()))
                            .unwrap_or_default();
                        let capacity = msg.contains("All models failed")
                            || msg.contains("All backends failed")
                            || msg.contains("provider_error");
                        if capacity && !used.eq_ignore_ascii_case("auto") && attempt_mark.is_empty() {
                            if let Some((h2, br2, st2)) =
                                self.qoder_retry_auto(&method, &url, &fwd, &up.token, &body)
                            {
                                self.push_log(&method, &path, model_log.clone(), st2, &up.label, &up.pool, &via);
                                crate::qproxy::note_by_base(&up.base_url, st2, t0.elapsed().as_millis() as u64, &up.label);
                                if !route.dist_id.is_empty() {
                                    gateway::bump_dist(&route.dist_id, &up.label);
                                }
                                let response = Response::new(
                                    StatusCode(st2),
                                    vec![header("Content-Type", &ctype), cors_header()],
                                    std::io::Cursor::new(h2).chain(br2),
                                    None,
                                    None,
                                );
                                let _ = req.respond(response);
                                return;
                            }
                        }
                        self.push_log(&method, &path, model_log.clone(), 502, &up.label, &up.pool, &via);
                        crate::qproxy::note_by_base(&up.base_url, 502, t0.elapsed().as_millis() as u64, &up.label);
                        self.snapshot_fail(&path, &model_log, 502, &up.label, &body, &head);
                        let hint = json!({
                            "error": {
                                "message": format!("Qoder 上游拒了这条请求：{}", msg),
                                "type": "upstream_error",
                                "hint": if capacity {
                                    "上游后端全部排不上（Qoder 侧容量紧张，官方客户端里同样在排队）。已尝试自动换 auto 重排；仍失败就等几分钟再试，或换 gmodel / dmodel / mmodel 这几个实测能排上的模型"
                                } else {
                                    "模型名已经按 auto 归一（可用：auto、gpt-5、gmodel、dmodel、mmodel、performance）；若改过还报，多为额度/限流，稍后重试"
                                },
                            }
                        });
                        let _ = req.respond(text_response(502, &hint.to_string()));
                        return;
                    }
                    self.push_log(&method, &path, model_log, status, &up.label, &up.pool, &via);
                    crate::qproxy::note_by_base(&up.base_url, status, t0.elapsed().as_millis() as u64, &up.label);
                    if !route.dist_id.is_empty() {
                        gateway::bump_dist(&route.dist_id, &up.label);
                    }
                    let response = Response::new(
                        StatusCode(status),
                        vec![header("Content-Type", &ctype), cors_header()],
                        std::io::Cursor::new(head).chain(br),
                        None,
                        None,
                    );
                    let _ = req.respond(response);
                    return;
                }
                self.push_log(&method, &path, model_log, status, &up.label, &up.pool, &via);
                // Qoder 系的上游按区域记账（成功/失败、延迟、最近错误），界面才有"状态可观测"
                crate::qproxy::note_by_base(&up.base_url, status, t0.elapsed().as_millis() as u64, &up.label);
                if !route.dist_id.is_empty() {
                    gateway::bump_dist(&route.dist_id, &up.label);
                }
                let response = Response::new(
                    StatusCode(status),
                    vec![
                        header("Content-Type", &ctype),
                        cors_header(),
                    ],
                    rd,
                    None,
                    None,
                );
                let _ = req.respond(response);
            }
            Err(ureq::Error::Status(code, resp)) => {
                let ctype = resp
                    .header("Content-Type")
                    .unwrap_or("application/json")
                    .to_string();
                let mut buf = Vec::new();
                let _ = resp.into_reader().read_to_end(&mut buf);
                // 上游真回 4xx/5xx 时也留现场：客户端那边只会显示一句通用失败
                if qoder {
                    self.snapshot_fail(&path, &model, code as u16, &up.label, &body, &buf);
                }
                self.push_log(&method, &path, model, code as u16, &up.label, &up.pool, &via);
                crate::qproxy::note_by_base(&up.base_url, code as u16, t0.elapsed().as_millis() as u64, &up.label);
                let _ = req.respond(
                    Response::new(
                        StatusCode(code as u16),
                        vec![header("Content-Type", &ctype), cors_header()],
                        std::io::Cursor::new(buf),
                        None,
                        None,
                    ),
                );
            }
            Err(e) => {
                // 连接层失败（超时、上游提前断流）最容易被客户端说成"模型请求失败"，
                // 把 ureq 的原始错误一起落盘，才分得清是上游断的还是我们超时
                if qoder {
                    self.snapshot_fail(&path, &model, 502, &up.label, &body, e.to_string().as_bytes());
                }
                self.push_log(&method, &path, model, 502, &up.label, &up.pool, &via);
                crate::qproxy::note_by_base(&up.base_url, 502, t0.elapsed().as_millis() as u64, &up.label);
                let _ = req.respond(text_response(
                    502,
                    &json!({ "error": e.to_string() }).to_string(),
                ));
            }
        }
    }

    /// Trae 上游：OpenAI 进、SOLO 出、再把私有 SSE 翻回 OpenAI SSE。协议见 traeproxy.rs。
    ///
    /// 两条与其余上游不同、必须写在这里的行为：
    ///   * 请求要带 `X-User-Real-IP` = 本机出口 IP；4011 时重算一次再试，**只重试一次**。
    ///   * 流是**边读边翻**的，所以 usage/provider 要等 `respond` 返回（流写完）后才拿得到。
    fn serve_trae(
        &self,
        req: crate::gateway_cost::Metered,
        method: &str,
        path: &str,
        body: &[u8],
        up: &crate::gateway::Upstream,
        via: &str,
        dist_id: &str,
        model: Option<String>,
    ) {
        // 模型清单由本地目录直接给，不打上游
        if method == "GET" && path.trim_end_matches('/').ends_with("models") {
            let list = crate::registry::profile_dir("traework-cn")
                .and_then(|d| crate::traeproxy::models_cached(&d))
                .map(|(ch, _)| crate::traeproxy::model_list(&ch))
                .unwrap_or_default();
            let _ = req.respond(text_response(
                200,
                &json!({ "object": "list", "data": list }).to_string(),
            ));
            return;
        }

        let Ok(v) = serde_json::from_slice::<Value>(body) else {
            let _ = req.respond(text_response(
                400,
                &json!({ "error": { "message": "请求体不是 JSON" } }).to_string(),
            ));
            return;
        };
        let want = v["model"].as_str().unwrap_or("").trim().to_string();
        if want.is_empty() {
            let _ = req.respond(text_response(
                400,
                &json!({ "error": { "message": "缺 model" } }).to_string(),
            ));
            return;
        }
        let channels = crate::registry::profile_dir("traework-cn")
            .and_then(|d| crate::traeproxy::models_cached(&d))
            .map(|(c, _)| c)
            .filter(|c| c.as_object().map(|o| !o.is_empty()).unwrap_or(false));
        let Some(channels) = channels else {
            let _ = req.respond(text_response(
                503,
                &json!({ "error": { "message": "Trae 模型目录还没加载：先点一次「刷新 Trae」" } })
                    .to_string(),
            ));
            return;
        };
        let Some(pick) = crate::traeproxy::channel_for(&channels, &want) else {
            let _ = req.respond(text_response(
                400,
                &json!({ "error": { "message": format!("Trae 目录里没有模型 {want}") } }).to_string(),
            ));
            return;
        };
        let (channel, model_name) = match pick.split_once('|') {
            Some((c, m)) => (c.to_string(), m.to_string()),
            None => (pick.clone(), want.clone()),
        };
        let solo = crate::traeproxy::translate_request(&v, &channel, &model_name);

        for attempt in 0..2 {
            let ip = if attempt == 0 {
                crate::traeproxy::egress_ip()
            } else {
                crate::traeproxy::invalidate_ip();
                crate::traeproxy::egress_ip_fresh()
            };
            let Some(ip) = ip else {
                let _ = req.respond(text_response(
                    502,
                    &json!({ "error": { "message": "取不到本机出口 IP" } }).to_string(),
                ));
                return;
            };
            let t0 = std::time::Instant::now();
            let res = ureq::post(&format!(
                "{}{}",
                crate::traeproxy::AGENT_HOST,
                crate::traeproxy::CHAT_PATH
            ))
            .timeout(std::time::Duration::from_secs(300))
            .set("Authorization", &format!("Cloud-IDE-JWT {}", up.token))
            .set("Content-Type", "application/json")
            .set("Accept", "text/event-stream")
            .set("X-App-Id", crate::traeproxy::APP_ID)
            .set("X-User-Real-IP", &ip)
            .send(solo.to_string().as_bytes());

            match res {
                Ok(resp) => {
                    let status = resp.status() as u16;
                    // 非流式调用方要一条完整 JSON；流式才逐块翻
                    if !v["stream"].as_bool().unwrap_or(false) {
                        let mut tr = crate::traeproxy::SoloTranslator::new(resp.into_reader(), &model_name);
                        let out = crate::traeproxy::collect_completion(&mut tr, &model_name);
                        let s = tr.shared_state().lock().map(|g| g.clone()).unwrap_or_default();
                        if let Some((code, msg)) = &s.error {
                            let k = crate::traeproxy::classify(*code, msg);
                            crate::traeproxy::bump(&format!("err:{}", k.as_str()));
                            let st = crate::traeproxy::http_status(k);
                            self.push_log(method, path, model.clone(), st, &up.label, &up.pool, via);
                            let _ = req.respond(text_response(
                                st,
                                &json!({ "error": { "message": msg, "code": code, "type": k.as_str() } })
                                    .to_string(),
                            ));
                            return;
                        }
                        crate::traeproxy::bump("err:ok");
                        self.push_log(method, path, model.clone(), status, &up.label, &up.pool, via);
                        if !dist_id.is_empty() {
                            gateway::bump_dist(dist_id, &up.label);
                        }
                        crate::traeproxy::note(json!({
                            "model": model_name, "channel": channel, "provider": s.provider,
                            "usage": s.usage, "kind": "ok", "ip": ip, "stream": false,
                            "ms": t0.elapsed().as_millis() as u64, "via": via, "account": up.label,
                        }));
                        let _ = req.respond(text_response(200, &out.to_string()));
                        return;
                    }
                    let tr =
                        crate::traeproxy::SoloTranslator::new(resp.into_reader(), &model_name);
                    let shared = tr.shared_state();
                    let _ = req.respond(Response::new(
                        StatusCode(status),
                        vec![
                            header("Content-Type", "text/event-stream; charset=utf-8"),
                            cors_header(),
                        ],
                        tr,
                        None,
                        None,
                    ));
                    // 流写完之后才有 usage / provider / error
                    let s = shared.lock().map(|g| g.clone()).unwrap_or_default();
                    let kind = match &s.error {
                        Some((code, msg)) => crate::traeproxy::classify(*code, msg).as_str(),
                        None => "ok",
                    };
                    crate::traeproxy::bump(&format!("err:{kind}"));
                    self.push_log(method, path, model.clone(), status, &up.label, &up.pool, via);
                    if !dist_id.is_empty() {
                        gateway::bump_dist(dist_id, &up.label);
                    }
                    crate::traeproxy::note(json!({
                        "model": model_name, "channel": channel, "provider": s.provider,
                        "usage": s.usage, "kind": kind, "ip": ip,
                        "ms": t0.elapsed().as_millis() as u64,
                        "via": via, "account": up.label,
                    }));
                    return;
                }
                Err(ureq::Error::Status(code, resp)) => {
                    let mut txt = String::new();
                    let _ = resp.into_reader().take(2000).read_to_string(&mut txt);
                    let k = crate::traeproxy::classify(code as i64, &txt);
                    if k.retry_with_new_ip() && attempt == 0 && !req.scheduled() {
                        continue; // 4011 = 身份没过，重算出口 IP 再试一次
                    }
                    crate::traeproxy::bump(&format!("err:{}", k.as_str()));
                    self.push_log(method, path, model.clone(), code as u16, &up.label, &up.pool, via);
                    let _ = req.respond(text_response(
                        code as u16,
                        &json!({
                            "error": {
                                "message": txt.chars().take(300).collect::<String>(),
                                "type": k.as_str()
                            }
                        })
                        .to_string(),
                    ));
                    return;
                }
                Err(e) => {
                    self.push_log(method, path, model.clone(), 502, &up.label, &up.pool, via);
                    let _ = req.respond(text_response(
                        502,
                        &json!({ "error": { "message": e.to_string() } }).to_string(),
                    ));
                    return;
                }
            }
        }
    }

    /// 多协议进站（ingress.rs）：/v1/responses、/v1/messages、Gemini generateContent。
    /// 翻译成 chat 报文后回环打自己的 /v1/chat/completions —— 路由、各家上游翻译、
    /// 日志、逐模型计数全部原链复用，进站协议本身不碰任何上游细节。
    /// 回环安全：proxy 每请求一个 worker 线程，accept 循环不会被堵死；
    /// 内层请求带 LOOPBACK_MARK，detect 对 /v1/chat/completions 本来也不认，双保险。
    fn serve_ingress(
        &self,
        mut req: tiny_http::Request,
        method: &str,
        path: &str,
        body: &[u8],
        fwd: &[(String, String)],
        incoming_key: &str,
        model: Option<String>,
        ing: crate::ingress::Ingress,
        via: &str,
        attempt_mark: &str,
        describing: bool,
    ) {
        // countTokens 没必要过模型：本地估算就行，别白烧一次配额
        if path.contains(":countTokens") {
            let out = crate::ingress::gemini_count_tokens(body);
            self.push_log(method, path, model, 200, "-", "-", via);
            let _ = req.respond(text_response(200, &out.to_string()));
            return;
        }
        let chat = match crate::ingress::to_chat_request(ing, path, body) {
            Ok(c) => c,
            Err(e) => {
                self.push_log(method, path, model, 400, "-", "-", via);
                let err = crate::ingress::error_json(ing, 400, &e);
                let _ = req.respond(text_response(400, &err.to_string()));
                return;
            }
        };
        let inner_model = chat["model"].as_str().unwrap_or("").to_string();
        let payload = serde_json::to_vec(&chat).unwrap_or_default();

        // start 可能换过端口，永远打当前监听的那个
        let url = format!("http://127.0.0.1:{}/v1/chat/completions", self.port());
        let mut call = ureq::post(&url)
            .timeout(std::time::Duration::from_secs(600))
            .set("Content-Type", "application/json")
            .set("Authorization", &format!("Bearer {incoming_key}"))
            .set(crate::ingress::LOOPBACK_MARK, "1")
            .set("User-Agent", "agent-cockpit/2.0");
        if !attempt_mark.is_empty() {call=call.set(crate::gateway_dispatch::MARK,attempt_mark);}
        if describing {call=call.set(crate::gateway_vision::DESCRIBER_HEADER,"1");}
        if let Some(mark)=crate::gateway_routes::marker(){call=call.set(crate::gateway_routes::HEADER,&mark);}
        for (k, v) in fwd {
            call = call.set(k, v);
        }
        match call.send_bytes(&payload) {
            Ok(resp) => {
                self.ingress_respond(req, resp, method, path, ing, &inner_model, via)
            }
            Err(ureq::Error::Status(_code, resp)) => {
                // 内层跑到了并回了错误状态：交给 JSON 分支统一翻错
                self.ingress_respond(req, resp, method, path, ing, &inner_model, via)
            }
            Err(e) => {
                // 回环都没发出去，内层多半没跑：日志和模型计数由这里补
                self.push_log(method, path, model, 502, "反代回环", "-", via);
                let err =
                    crate::ingress::error_json(ing, 502, &format!("反代内层请求失败：{e}"));
                let _ = req.respond(text_response(502, &err.to_string()));
            }
        }
    }

    /// 内层响应 → 进站协议响应。SSE 包一层翻译器直接流出去；JSON 整体重写。
    /// 模型计数和内层日志由内层请求自己记过了，这里只记进站路径这一行，不再重复计数。
    fn ingress_respond(
        &self,
        mut req: tiny_http::Request,
        resp: ureq::Response,
        method: &str,
        path: &str,
        ing: crate::ingress::Ingress,
        inner_model: &str,
        via: &str,
    ) {
        let status = resp.status() as u16;
        let ctype = resp.header("Content-Type").unwrap_or("").to_string();
        if ctype.contains("text/event-stream") {
            let tr = crate::ingress::SseTranslator::new(resp.into_reader(), ing, inner_model);
            self.push_log(method, path, None, status, "-", "-", via);
            let _ = req.respond(Response::new(
                StatusCode(status),
                vec![
                    header("Content-Type", "text/event-stream; charset=utf-8"),
                    header("Cache-Control", "no-cache"),
                    cors_header(),
                ],
                tr,
                None,
                None,
            ));
            return;
        }
        let text = resp.into_string().unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| {
            json!({ "error": { "message": "反代内层响应不是 JSON", "type": "upstream_error" } })
        });
        let out = if (200..300).contains(&status) {
            crate::ingress::rewrite_json(ing, &parsed, inner_model)
                .unwrap_or_else(|e| crate::ingress::error_json(ing, 502, &e))
        } else {
            crate::ingress::rewrite_error(ing, status, &parsed)
        };
        self.push_log(method, path, None, status, "-", "-", via);
        let _ = req.respond(text_response(status, &out.to_string()));
    }

    /// MiniMax Code 上游：OpenAI 进、Anthropic 出、Anthropic SSE 再翻回 OpenAI SSE。
    /// 协议、实测记录、令牌刷新纪律都在 mmproxy.rs。
    ///
    /// 与其余上游不同的一点：**令牌每次请求现取**（mmproxy::token 内部有缓存 +
    /// 过期前 60 秒刷新），不信任路由时那一刻的快照 —— OAuth 令牌寿命按小时算，
    /// 一个长跑的反代用快照会在半夜突然全 401。
    fn serve_mm(
        &self,
        req: crate::gateway_cost::Metered,
        method: &str,
        path: &str,
        body: &[u8],
        up: &crate::gateway::Upstream,
        via: &str,
        dist_id: &str,
        model: Option<String>,
    ) {
        let trimmed = path.trim_end_matches('/');
        // 模型清单本地应答：上游根本没有 /models（503 direct_route_not_configured）
        if method == "GET" && trimmed.ends_with("models") {
            let data: Vec<Value> = crate::mmproxy::models()
                .into_iter()
                .map(|m| {
                    json!({
                        "id": format!("minimax/{}", m["id"].as_str().unwrap_or("")),
                        "object": "model",
                        "owned_by": "minimax",
                        "name": m["name"].clone(),
                        "context_window": m["context_window"].clone(),
                        "max_output_tokens": m["max_output_tokens"].clone(),
                    })
                })
                .collect();
            self.push_log(method, path, None, 200, "-", "-", via);
            let _ = req.respond(text_response(
                200,
                &json!({ "object": "list", "data": data }).to_string(),
            ));
            return;
        }

        let tok = {
            let t = crate::mmproxy::token();
            if t.is_empty() {
                up.token.clone()
            } else {
                t
            }
        };
        if tok.is_empty() {
            self.push_log(method, path, model, 401, &up.label, &up.pool, via);
            let _ = req.respond(text_response(
                401,
                &json!({ "error": {
                    "message": "MiniMax Code 的登录令牌读不到或已过期：打开 MiniMax Code 登录一次，\
                                或到「本地反代」页点「刷新令牌」再试",
                    "type": "invalid_api_key"
                }})
                .to_string(),
            ));
            return;
        }

        let Ok(v) = serde_json::from_slice::<Value>(body) else {
            let _ = req.respond(text_response(
                400,
                &json!({ "error": { "message": "请求体不是 JSON" } }).to_string(),
            ));
            return;
        };
        if !trimmed.ends_with("chat/completions") {
            self.push_log(method, path, model, 404, &up.label, &up.pool, via);
            let _ = req.respond(text_response(
                404,
                &json!({ "error": {
                    "message": format!("MiniMax 上游只实现了 /v1/chat/completions，没有 {path}"),
                    "type": "not_found"
                }})
                .to_string(),
            ));
            return;
        }

        let stream = v["stream"].as_bool().unwrap_or(false);
        let up_body = crate::mmproxy::translate_request(&v);
        let used = up_body["model"].as_str().unwrap_or("").to_string();

        let res = ureq::post(&format!("{}/messages", crate::mmproxy::GATEWAY_BASE))
            .set("Authorization", &format!("Bearer {tok}"))
            .set("anthropic-version", "2023-06-01")
            .set("Content-Type", "application/json")
            .set(
                "Accept",
                if stream {
                    "text/event-stream"
                } else {
                    "application/json"
                },
            )
            .timeout(std::time::Duration::from_secs(600))
            .send_string(&up_body.to_string());

        match res {
            Ok(resp) => {
                let status = resp.status() as u16;
                if stream {
                    let label = model.clone().unwrap_or_else(|| used.clone());
                    let tr = crate::mmproxy::StreamTranslator::new(resp.into_reader(), &label);
                    self.push_log(method, path, model, status, &up.label, &up.pool, via);
                    if !dist_id.is_empty() {
                        gateway::bump_dist(dist_id, &up.label);
                    }
                    let _ = req.respond(Response::new(
                        StatusCode(status),
                        vec![
                            header("Content-Type", "text/event-stream; charset=utf-8"),
                            header("Cache-Control", "no-cache"),
                            cors_header(),
                        ],
                        tr,
                        None,
                        None,
                    ));
                    return;
                }
                let text = resp.into_string().unwrap_or_default();
                let upv: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
                if let Some(msg) = crate::mmproxy::upstream_error(&upv) {
                    self.push_log(method, path, model, 502, &up.label, &up.pool, via);
                    let _ = req.respond(text_response(
                        502,
                        &json!({ "error": { "message": format!("MiniMax 上游报错：{msg}"),
                                            "type": "upstream_error" } })
                        .to_string(),
                    ));
                    return;
                }
                let out = crate::mmproxy::translate_response(
                    &upv,
                    model.as_deref().unwrap_or(&used),
                );
                self.push_log(method, path, model, status, &up.label, &up.pool, via);
                if !dist_id.is_empty() {
                    gateway::bump_dist(dist_id, &up.label);
                }
                let _ = req.respond(text_response(200, &out.to_string()));
            }
            Err(ureq::Error::Status(code, resp)) => {
                let txt = resp.into_string().unwrap_or_default();
                let msg = serde_json::from_str::<Value>(&txt)
                    .ok()
                    .and_then(|x| {
                        x["error"]["message"]
                            .as_str()
                            .or_else(|| x["error"].as_str())
                            .or_else(|| x["errorReason"].as_str())
                            .map(|s| s.to_string())
                    })
                    .unwrap_or_else(|| txt.chars().take(300).collect());
                self.push_log(method, path, model, code as u16, &up.label, &up.pool, via);
                let hint = if code == 401 || code == 403 {
                    "（令牌被上游拒了：MiniMax Code 重新登录一次，或在「本地反代」页点「刷新令牌」）"
                } else {
                    ""
                };
                let _ = req.respond(text_response(
                    code as u16,
                    &json!({ "error": {
                        "message": format!("MiniMax 上游 {code}：{msg}{hint}"),
                        "type": "upstream_error"
                    }})
                    .to_string(),
                ));
            }
            Err(e) => {
                self.push_log(method, path, model, 502, &up.label, &up.pool, via);
                let _ = req.respond(text_response(
                    502,
                    &json!({ "error": { "message": format!("连不上 MiniMax 上游：{e}") } }).to_string(),
                ));
            }
        }
    }

    fn serve_zcode(&self, req: crate::gateway_cost::Metered, method: &str, path: &str, body: &[u8],
        up: &Upstream, via: &str, dist_id: &str, model: Option<String>) {
        let path_only = path.split('?').next().unwrap_or(path).trim_end_matches('/');
        let anthropic = matches!(path_only, "/v1/messages" | "/messages");
        if method != "POST" || !(anthropic || matches!(path_only, "/v1/chat/completions" | "/chat/completions")) {
            let _ = req.respond(text_response(404, &json!({"error":{"message":"ZCode 不支持这个接口"}}).to_string())); return;
        }
        let v: Value = match serde_json::from_slice(body) {
            Ok(v) => v, Err(_) => { let _ = req.respond(text_response(400, &json!({"error":{"message":"请求体不是 JSON"}}).to_string())); return; }
        };
        match crate::zcproxy::request(&up.token, &v, anthropic) {
            Ok(resp) => {
                let status = resp.status();
                let content_type = resp.header("Content-Type").unwrap_or("application/json").to_string();
                // Relay directly: tool_use blocks, reasoning and SSE errors survive.
                let _ = req.respond(Response::new(StatusCode(status), vec![header("Content-Type", &content_type),
                    header("Cache-Control", "no-cache"), cors_header()], resp.into_reader(), None, None));
                self.push_log(method, path, model, status, &up.label, &up.pool, via);
                if !dist_id.is_empty() { gateway::bump_dist(dist_id, &up.label); }
            },
            Err((status, message)) => {
                self.push_log(method, path, model, status, &up.label, &up.pool, via);
                let _ = req.respond(text_response(status, &json!({"error":{"message":message,"type":"zcode_upstream_error"}}).to_string()));
            }
        }
    }

    /// 妙手上游：**进程内云端直连**（协议底账见 pawbridge.rs）。
    /// OpenAI 进 → 妙手云端 create/agent-stream/connect 出 → 云端 SSE 翻回 OpenAI SSE。
    /// 与旧命名管道方案的区别：不需要妙手桌面端在跑，也没有 8789 桥进程。
    fn serve_paw(
        &self,
        req: crate::gateway_cost::Metered,
        method: &str,
        path: &str,
        body: &[u8],
        up: &crate::gateway::Upstream,
        via: &str,
        dist_id: &str,
        model: Option<String>,
    ) {
        let trimmed = path.trim_end_matches('/');
        // 模型清单本地应答：目录就在 pawbridge 的缓存里，不打云端
        if method == "GET" && trimmed.ends_with("models") {
            let data: Vec<Value> = crate::pawbridge::models()
                .into_iter()
                .map(|m| {
                    let mut v = json!({
                        "id": format!("catpaw/{}", m["id"].as_str().unwrap_or("")),
                        "object": "model",
                        "owned_by": "catpaw",
                        "name": m["name"].clone(),
                        "rate": m["rate"].clone(),
                        "free": m["free"].clone(),
                        "vision": m["vision"].clone(),
                    });
                    if let (Some(obj), Some(num)) = (v.as_object_mut(), m["numeric"].as_i64()) {
                        obj.insert("numeric".into(), json!(num));
                    }
                    v
                })
                .collect();
            self.push_log(method, path, None, 200, "-", "-", via);
            let _ = req.respond(text_response(
                200,
                &json!({ "object": "list", "data": data }).to_string(),
            ));
            return;
        }

        let Ok(v) = serde_json::from_slice::<Value>(body) else {
            let _ = req.respond(text_response(
                400,
                &json!({ "error": { "message": "请求体不是 JSON" } }).to_string(),
            ));
            return;
        };
        if !trimmed.ends_with("chat/completions") {
            self.push_log(method, path, model, 404, &up.label, &up.pool, via);
            let _ = req.respond(text_response(
                404,
                &json!({ "error": {
                    "message": format!("妙手上游只实现了 /v1/chat/completions，没有 {path}"),
                    "type": "not_found"
                }})
                .to_string(),
            ));
            return;
        }
        // CatPaw's agent runs its own tools in the cloud and has been observed
        // refusing client-tool envelopes. Never present that as local execution.
        if v["tools"].as_array().map_or(false, |tools| !tools.is_empty())
            && v["tool_choice"].as_str() != Some("none")
        {
            let _ = req.respond(text_response(400, &json!({"error": {
                "message": "妙手云端 Agent 暂不支持客户端本地工具调用，请选择支持工具调用的模型",
                "type": "unsupported_feature"
            }}).to_string()));
            return;
        }
        let adapter = match crate::pawbridge::ToolAdapter::from_request(&v) {
            Ok(a) => a,
            Err(msg) => {
                let _ = req.respond(text_response(400, &json!({"error": {"message": msg, "type": "invalid_request_error"}}).to_string()));
                return;
            }
        };
        let prompt = if let Some(a) = adapter.as_ref() {
            a.prompt(&v["messages"])
        } else if crate::pawbridge::has_tool_history(&v["messages"]) {
            crate::pawbridge::structured_history(&v["messages"])
        } else {
            Ok(crate::pawbridge::flatten(&v["messages"]))
        };
        let prompt = match prompt {
            Ok(p) => p,
            Err(msg) => {
                let _ = req.respond(text_response(400, &json!({"error": {"message": msg, "type": "invalid_request_error"}}).to_string()));
                return;
            }
        };
        if prompt.trim().is_empty() {
            self.push_log(method, path, model, 400, &up.label, &up.pool, via);
            let _ = req.respond(text_response(
                400,
                &json!({ "error": { "message": "messages 里没有可用文本" } }).to_string(),
            ));
            return;
        }
        let want = model.as_deref().unwrap_or("LongCat-2.0");
        let used = crate::pawbridge::model_for_stream(want, &crate::pawbridge::models());
        // 展示名：裸名（数字 id 是云端参数，给用户看没有意义）
        let display = want.rsplit_once('/').map(|(_, b)| b).unwrap_or(want);
        let stream = v["stream"].as_bool().unwrap_or(false);

        let mut round = match crate::pawbridge::PawRound::open(&prompt, &used) {
            Ok(r) => r,
            Err(e) => {
                let status = if e.kind == "auth" { 401 } else { 502 };
                self.push_log(method, path, model, status, &up.label, &up.pool, via);
                let _ = req.respond(text_response(
                    status,
                    &json!({ "error": { "message": e.msg, "type": e.kind } }).to_string(),
                ));
                return;
            }
        };

        let mut tr = crate::pawbridge::PawTranslator::new(round.reader(), display);
        let shared = tr.shared();
        if let Some(adapter) = adapter {
            // Tool compatibility is buffered: expose only a validated client call,
            // never the cloud agent's own tool events or partial JSON.
            let mut discard = Vec::new();
            let read_result = tr.read_to_end(&mut discard);
            round.cleanup();
            let s = shared.lock().map(|g| g.clone()).unwrap_or_default();
            let result = if let Err(e) = read_result {
                Err(format!("妙手流读取失败：{e}"))
            } else if let Some((_, msg)) = &s.error {
                Err(msg.clone())
            } else if !s.completed {
                Err("妙手云端流未正常完成".to_string())
            } else {
                adapter.parse(&s.text)
            };
            let reply = match result {
                Ok(r) => r,
                Err(msg) => {
                    self.push_log(method, path, model, 502, &up.label, &up.pool, via);
                    let _ = req.respond(text_response(502, &json!({"error": {"message": msg, "type": "upstream_error"}}).to_string()));
                    return;
                }
            };
            let (message, finish) = match reply {
                crate::pawbridge::ToolReply::Text(content) => (json!({"role":"assistant", "content":content}), "stop"),
                crate::pawbridge::ToolReply::Calls(calls) => {
                    let calls: Vec<Value> = calls.into_iter().map(|c| json!({"id":c.id,"type":"function","function":{"name":c.name,"arguments":c.arguments}})).collect();
                    (json!({"role":"assistant", "content":null, "tool_calls":calls}), "tool_calls")
                }
            };
            let id = format!("chatcmpl-paw-{}", crate::registry::now_secs());
            let created = crate::registry::now_secs();
            self.push_log(method, path, model.clone(), 200, &up.label, &up.pool, via);
            if !dist_id.is_empty() { gateway::bump_dist(dist_id, &up.label); }
            if !stream {
                let body = json!({"id":id,"object":"chat.completion","created":created,"model":display,
                    "choices":[{"index":0,"message":message,"finish_reason":finish}],"usage":s.usage});
                let _ = req.respond(text_response(200, &body.to_string()));
            } else {
                let mut chunks = Vec::new();
                let mut delta = message.clone();
                if let Some(calls) = delta["tool_calls"].as_array_mut() {
                    for (index, call) in calls.iter_mut().enumerate() { call["index"] = json!(index); }
                }
                for (d, f) in [(delta, Value::Null), (json!({}), json!(finish))] {
                    let chunk = json!({"id":id,"object":"chat.completion.chunk","created":created,"model":display,
                        "choices":[{"index":0,"delta":d,"finish_reason":f}]});
                    chunks.extend_from_slice(format!("data: {chunk}\n\n").as_bytes());
                }
                chunks.extend_from_slice(b"data: [DONE]\n\n");
                let _ = req.respond(Response::new(StatusCode(200), vec![header("Content-Type", "text/event-stream; charset=utf-8"), cors_header()], std::io::Cursor::new(chunks.clone()), Some(chunks.len()), None));
            }
            return;
        }
        if !stream {
            // 非流式：收完再回一条完整 chat.completion
            let out = crate::pawbridge::collect_completion(&mut tr, display);
            round.cleanup();
            let s = shared.lock().map(|g| g.clone()).unwrap_or_default();
            if let Some((kind, msg)) = &s.error {
                let status = if *kind == "auth" { 401 } else { 502 };
                self.push_log(method, path, model, status, &up.label, &up.pool, via);
                let _ = req.respond(text_response(
                    status,
                    &json!({ "error": { "message": msg, "type": kind } }).to_string(),
                ));
                return;
            }
            self.push_log(method, path, model, 200, &up.label, &up.pool, via);
            if !dist_id.is_empty() {
                gateway::bump_dist(dist_id, &up.label);
            }
            let _ = req.respond(text_response(200, &out.to_string()));
            return;
        }
        // 流式：边读边翻，respond 返回（流写完）后才能收场与记账
        let _ = req.respond(Response::new(
            StatusCode(200),
            vec![
                header("Content-Type", "text/event-stream; charset=utf-8"),
                header("Cache-Control", "no-cache"),
                cors_header(),
            ],
            tr,
            None,
            None,
        ));
        round.cleanup();
        let s = shared.lock().map(|g| g.clone()).unwrap_or_default();
        let status = match &s.error {
            Some((kind, _)) if *kind == "auth" => 401,
            Some(_) => 502,
            None => 200,
        };
        self.push_log(method, path, model, status, &up.label, &up.pool, via);
        if !dist_id.is_empty() && s.error.is_none() {
            gateway::bump_dist(dist_id, &up.label);
        }
    }

    /// 豆包上游：**进程内云端直连**（协议底账见 doubao.rs）。
    /// OpenAI 进 → /samantha/chat/completion 出 → 豆包 SSE 翻回 OpenAI SSE。
    /// 与妙手那条同形，但两处不同：
    ///   * 豆包 web 没有 tool_calls 协议，见 tools 就直接拒（不假装支持，免得客户端拿到
    ///     一段"看起来像回答、其实把 JSON 夹在自然语言里"的输出）；
    ///   * 不返回 token 用量，usage 如实留空，别编数字。
    fn serve_doubao(
        &self,
        req: crate::gateway_cost::Metered,
        method: &str,
        path: &str,
        body: &[u8],
        up: &crate::gateway::Upstream,
        via: &str,
        dist_id: &str,
        model: Option<String>,
    ) {
        let trimmed = path.trim_end_matches('/');
        if method == "GET" && trimmed.ends_with("models") {
            self.push_log(method, path, None, 200, "-", "-", via);
            let _ = req.respond(text_response(
                200,
                &crate::doubao::model_ids().to_string(),
            ));
            return;
        }
        let v: Value = serde_json::from_slice(body).unwrap_or(json!({}));
        if crate::doubao::wants_tools(&v) {
            self.push_log(method, path, model, 400, &up.label, &up.pool, via);
            let _ = req.respond(text_response(
                400,
                &json!({ "error": {
                    "message": "豆包这条上游只支持纯文本对话：豆包 web 没有 tools/function calling 协议，\
                                硬翻译会把回答搅成自然语言夹 JSON。请把它用在不需要工具的客户端上。",
                    "type": "unsupported" } })
                .to_string(),
            ));
            return;
        }
        let prompt = crate::doubao::flatten(&v["messages"]);
        if prompt.trim().is_empty() {
            self.push_log(method, path, model, 400, &up.label, &up.pool, via);
            let _ = req.respond(text_response(
                400,
                &json!({ "error": { "message": "messages 里没有可用文本" } }).to_string(),
            ));
            return;
        }
        let want = model.as_deref().unwrap_or("doubao");
        let used = crate::doubao::model_for_stream(want, &crate::doubao::models());
        let display = want.rsplit_once('/').map(|(_, b)| b).unwrap_or(want);
        let stream = v["stream"].as_bool().unwrap_or(false);

        let mut round = match crate::doubao::DoubaoRound::open(&prompt, &used) {
            Ok(r) => r,
            Err(e) => {
                let status = if e.contains("拒了会话") || e.contains("读不到豆包登录态") {
                    401
                } else {
                    502
                };
                self.push_log(method, path, model, status, &up.label, &up.pool, via);
                let _ = req.respond(text_response(
                    status,
                    &json!({ "error": { "message": e, "type": "auth_or_upstream" } }).to_string(),
                ));
                return;
            }
        };

        let mut tr = crate::doubao::DoubaoTranslator::new(round.reader(), display);
        let state = tr.shared();
        if !stream {
            let out = crate::doubao::collect_completion(&mut tr, display);
            round.cleanup();
            let s = state.lock().map(|g| g.clone()).unwrap_or_default();
            if let Some((kind, msg)) = &s.error {
                let status = if kind == "auth" { 401 } else { 502 };
                self.push_log(method, path, model, status, &up.label, &up.pool, via);
                let _ = req.respond(text_response(
                    status,
                    &json!({ "error": { "message": msg, "type": kind } }).to_string(),
                ));
                return;
            }
            self.push_log(method, path, model, 200, &up.label, &up.pool, via);
            if !dist_id.is_empty() {
                gateway::bump_dist(dist_id, &up.label);
            }
            let _ = req.respond(text_response(200, &out.to_string()));
            return;
        }
        // 流式：边读边翻，respond 返回（流写完）后才收场与记账
        let _ = req.respond(Response::new(
            StatusCode(200),
            vec![
                header("Content-Type", "text/event-stream; charset=utf-8"),
                header("Cache-Control", "no-cache"),
                cors_header(),
            ],
            tr,
            None,
            None,
        ));
        round.cleanup();
        let s = state.lock().map(|g| g.clone()).unwrap_or_default();
        let status = match &s.error {
            Some((kind, _)) if kind == "auth" => 401,
            Some(_) => 502,
            None => 200,
        };
        self.push_log(method, path, model, status, &up.label, &up.pool, via);
        if !dist_id.is_empty() && s.error.is_none() {
            gateway::bump_dist(dist_id, &up.label);
        }
    }

    /// WorkBuddy 上游：OpenAI 进、OpenAI 出。上游本身就是 OpenAI 形状，
    /// 我们只改头族 + 少量 body 字段（system 首条 / prompt_cache_key / 模型别名）。
    ///
    /// 与 qproxy 路径不同的三件事：
    ///   * 要 prepare（改 body），所以不能复用那条「只换 Authorization」的路径；
    ///   * 失败要按三维拒判决定换不换号 —— 请求形状错换号无用，账号级错换号是唯一出路；
    ///   * 流式要边透传边把尾巴留下来，respond 返回后才拿得到 usage/credit。
    fn serve_wb(
        &self,
        req: crate::gateway_cost::Metered,
        method: &str,
        path: &str,
        body: &[u8],
        fwd: &[(String, String)],
        ups: &[crate::gateway::Upstream],
        start: usize,
        route: &Route,
        model: Option<String>,
    ) {
        if ups.is_empty() {
            let _ = req.respond(text_response(
                502,
                &json!({ "error": { "message": "上游组里没有 WorkBuddy 成员" } }).to_string(),
            ));
            return;
        }
        let budget = ups.len().min(crate::wbproxy::MAX_RETRY_ACCOUNTS).max(1);
        let mut last: Option<(u16, String, String)> = None;

        for k in 0..budget {
            let up = &ups[(start + k) % ups.len()];
            crate::gateway_routes::attempt(model.as_deref().unwrap_or("未指定模型"),up,"按上游组选择 WorkBuddy 账号");
            let Some(region) = crate::wbproxy::region_from_base(&up.base_url) else {
                continue;
            };
            let app = crate::wbproxy::app_for_region(region);
            let name = up
                .label
                .rsplit_once('/')
                .map(|(_, n)| n.to_string())
                .unwrap_or_else(|| up.label.clone());
            let acct = crate::wbproxy::acct_key(app, &name);

            let prepared = match crate::wbproxy::prepare(app, &route.dist_id, fwd, body) {
                Ok(p) => p,
                Err(e) => {
                    // 账号级错误（没令牌 / 护栏 / 冷却 / 被拦）换号确实可能好。
                    // **模型不在本区目录里也是「换个号可能好」** —— 池子里国内+国际混着，
                    // 而 `kimi-k3.1-pro` / `step-5-preview` 这些只有 WorkBuddy AI 有；
                    // 抽到国内号时直接回 400 会让明明能用的请求失败。
                    // 只有「body 本身不合法」才立刻回，剩下的都先换号试完再报。
                    let fatal = matches!(e, crate::wbproxy::PrepError::MalformedBody(_));
                    let status = if e.is_account_level() { 503 } else { 400 };
                    if !fatal {
                        last = Some((status, e.message(), name.clone()));
                        continue;
                    }
                    self.push_log(method, path, model.clone(), status, &up.label, &up.pool, &route.via);
                    crate::wbproxy::append_log(json!({
                        "ts": crate::registry::now_secs(), "app": app, "region": region,
                        "account": name, "model_asked": model, "status": status,
                        "outcome": "prep_error", "error": e.message(),
                        "via": route.via, "dist": route.dist_id,
                    }));
                    let _ = req.respond(text_response(
                        status,
                        &json!({ "error": { "message": e.message(), "type": "prep" } }).to_string(),
                    ));
                    return;
                }
            };

            if crate::wbproxy::is_cooling(&acct, &prepared.model_used) {
                last = Some((
                    429,
                    format!("{} 的 {} 正在冷却", name, prepared.model_used),
                    name.clone(),
                ));
                continue;
            }
            if let Err(e) = crate::wbproxy::guardrail_check(app, &name) {
                last = Some((429, e.message(), name.clone()));
                continue;
            }

            let url = format!("{}/v2/chat/completions", crate::wbproxy::model_base(region));
            let t0 = std::time::Instant::now();
            let mut call = ureq::post(&url).timeout(std::time::Duration::from_secs(300));
            for (hk, hv) in &prepared.headers {
                call = call.set(hk, hv);
            }
            let res = call.send(&prepared.body[..]);

            match res {
                Ok(resp) => {
                    let status = resp.status() as u16;
                    let ctype = resp
                        .header("Content-Type")
                        .unwrap_or("text/event-stream")
                        .to_string();

                    if !prepared.stream {
                        // 调用方要非流式：上游仍按流式要，本地聚合。
                        let mut rd = resp.into_reader();
                        match crate::wbproxy::collect_completion(&mut rd, &prepared.model_used) {
                            Ok((v, usage)) => {
                                let ms = t0.elapsed().as_millis() as u64;
                                self.push_log(method, path, model.clone(), 200, &up.label, &up.pool, &route.via);
                                crate::wbproxy::note(
                                    app, &name, &prepared.model_used,
                                    &crate::wbproxy::Outcome::Ok, 200, ms, usage.as_ref(),
                                );
                                crate::wbproxy::append_log(json!({
                                    "ts": crate::registry::now_secs(), "app": app, "region": region,
                                    "account": name, "model_asked": model,
                                    "model_used": prepared.model_used, "status": 200,
                                    "outcome": "ok", "stream": false, "ms": ms,
                                    "usage": usage, "via": route.via, "dist": route.dist_id,
                                    "note": prepared.note,
                                }));
                                if !route.dist_id.is_empty() {
                                    gateway::bump_dist(&route.dist_id, &up.label);
                                }
                                let _ = req.respond(text_response(200, &v.to_string()));
                            }
                            Err(e) => {
                                self.push_log(method, path, model.clone(), 502, &up.label, &up.pool, &route.via);
                                let _ = req.respond(text_response(
                                    502,
                                    &json!({ "error": { "message": format!("聚合失败：{e}") } })
                                        .to_string(),
                                ));
                            }
                        }
                        return;
                    }

                    // 流式：边透传边留尾巴，respond 返回（流写完）后再解析 usage
                    let tail = Arc::new(Mutex::new(Vec::<u8>::new()));
                    let tap = SseTap { inner: resp.into_reader(), tail: tail.clone() };
                    let _ = req.respond(Response::new(
                        StatusCode(status),
                        vec![header("Content-Type", &ctype), cors_header()],
                        tap,
                        None,
                        None,
                    ));
                    let ms = t0.elapsed().as_millis() as u64;
                    let tail_s = {
                        let g = tail.lock().unwrap();
                        String::from_utf8_lossy(&g).to_string()
                    };
                    let usage = crate::wbproxy::parse_usage(&tail_s);
                    let finish = crate::wbproxy::parse_finish(&tail_s);
                    self.push_log(method, path, model.clone(), status, &up.label, &up.pool, &route.via);
                    crate::wbproxy::note(
                        app, &name, &prepared.model_used,
                        &crate::wbproxy::Outcome::Ok, status, ms, usage.as_ref(),
                    );
                    crate::wbproxy::append_log(json!({
                        "ts": crate::registry::now_secs(), "app": app, "region": region,
                        "account": name, "model_asked": model,
                        "model_used": prepared.model_used, "status": status,
                        "outcome": "ok", "stream": true, "finish_reason": finish,
                        "ms": ms, "usage": usage, "via": route.via,
                        "dist": route.dist_id, "note": prepared.note,
                    }));
                    if !route.dist_id.is_empty() {
                        gateway::bump_dist(&route.dist_id, &up.label);
                    }
                    return;
                }
                Err(ureq::Error::Status(code, resp)) => {
                    let mut rd = resp.into_reader();
                    let mut buf = vec![0u8; 4000];
                    let n = std::io::Read::read(&mut rd, &mut buf).unwrap_or(0);
                    let txt = String::from_utf8_lossy(&buf[..n]).to_string();
                    let outcome = crate::wbproxy::classify(code as u16, &txt, &[]);
                    let ms = t0.elapsed().as_millis() as u64;
                    crate::wbproxy::note(
                        app, &name, &prepared.model_used, &outcome, code as u16, ms, None,
                    );
                    self.push_log(method, path, model.clone(), code as u16, &up.label, &up.pool, &route.via);
                    crate::wbproxy::append_log(json!({
                        "ts": crate::registry::now_secs(), "app": app, "region": region,
                        "account": name, "model_asked": model,
                        "model_used": prepared.model_used, "status": code,
                        "outcome": outcome.name(), "ms": ms,
                        "biz_msg": txt.chars().take(200).collect::<String>(),
                        "via": route.via, "dist": route.dist_id,
                    }));
                    last = Some((code as u16, outcome.message(), name.clone()));
                    // 目录外的模型（名字直接透传）撞上 11128「渠道/请求不合法」时，
                    // 最可能的原因是**抽到了不支持这个模型的区域**（kimi-k3.1-pro 只有国内号有）。
                    // 这种错平时不换号（换号确实没用），但配合透传就必须换——否则 50% 概率白失败。
                    let pass_through = prepared.note.contains("目录外");
                    let rotate = outcome.should_rotate()
                        || (pass_through
                            && matches!(outcome, crate::wbproxy::Outcome::RequestShape(_)));
                    if rotate && k + 1 < budget {
                        continue;
                    }
                    // 不换号：把上游原话回给调用方（请求形状错、容量排队都走这条）
                    let _ = req.respond(text_response(code as u16, &txt));
                    return;
                }
                Err(e) => {
                    last = Some((502, e.to_string(), name.clone()));
                    if k + 1 < budget {
                        continue;
                    }
                    self.push_log(method, path, model.clone(), 502, &up.label, &up.pool, &route.via);
                    let _ = req.respond(text_response(
                        502,
                        &json!({ "error": { "message": e.to_string() } }).to_string(),
                    ));
                    return;
                }
            }
        }

        let (st, msg, who) = last.unwrap_or((
            502,
            "没有可用的 WorkBuddy 账号：所有成员都在冷却或没登录".to_string(),
            "-".to_string(),
        ));
        self.push_log(method, path, model, st, &who, "-", &route.via);
        let _ = req.respond(text_response(
            st,
            &json!({ "error": { "message": msg, "type": "no_usable_account" } }).to_string(),
        ));
    }
}

/// 透传上游字节，同时把尾巴留一份 —— usage / credit 只在末 chunk 里，
/// 而流式响应要等 respond 返回（流写完）才拿得到。
struct SseTap<R: Read> {
    inner: R,
    tail: Arc<Mutex<Vec<u8>>>,
}

const TAP_TAIL: usize = 64 * 1024;

impl<R: Read> Read for SseTap<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            if let Ok(mut g) = self.tail.lock() {
                g.extend_from_slice(&buf[..n]);
                if g.len() > TAP_TAIL {
                    let drop = g.len() - TAP_TAIL;
                    g.drain(..drop);
                }
            }
        }
        Ok(n)
    }
}

/// 授权上游组里各厂商的可用模型合成一份 OpenAI list。
/// 四家都列：WorkBuddy（/v3/config 白名单 ∩ 免费倍率）、Trae（本地模型目录）、
/// 已知的模型前缀（owner）集合——与 models_for 里各家的 owned_by 一致。
fn known_owners() -> &'static [&'static str] {
    // 前缀在这张表里，客户端填 `owner/模型` 才会被切成「按这家挑上游 + 报文里剥成裸名」。
    // 少登记一家的后果是：同名模型在几家之间互相漂（glm-5.3-flash 谁都有）。
    &["workbuddy", "workbuddy-intl", "trae", "qoder", "qoder-cn", "opencode", "astudio",
      "qwenwork", "catpaw", "minimax", "zcode", "doubao"]
}

/// 给一家自己的模型清单打上 `owner/` 前缀（幂等：已经带过的不重复加）。
/// 面板「模型 ID」复制出去的就是这个形式——不带前缀，`flash`、`glm-5.3-flash`
/// 这种同名模型在几家之间会互相漂，反代根本判不出该往哪家送。
pub fn tag_owner(owner: &str, models: &[Value]) -> Vec<Value> {
    models
        .iter()
        .map(|m| {
            let mut v = m.clone();
            let bare = v["id"].as_str().unwrap_or("");
            if !bare.is_empty() && !bare.contains('/') {
                v["id"] = json!(format!("{owner}/{bare}"));
            }
            v
        })
        .collect()
}

/// `trae/glm-5.3-flash` → Some(("trae", "glm-5.3-flash"))；不认识的前缀/空段回 None。
/// 带前缀的模型只在属于这一家的上游里挑——同名模型不再互相漂。
fn split_namespaced(model: &str) -> Option<(&str, &str)> {
    let (owner, bare) = model.split_once('/')?;
    let owner = owner.trim();
    let bare = bare.trim();
    if owner.is_empty() || bare.is_empty() || bare.contains('/') {
        return None;
    }
    if known_owners().contains(&owner) {
        Some((owner, bare))
    } else {
        None
    }
}

/// 上游基址 → 归属的 Agent id（模型前缀路由用）。key 类上游回 None。
pub(crate) fn owner_of_base(base: &str) -> Option<&'static str> {
    if crate::zcproxy::is_base(base) { return Some("zcode"); }
    if let Some(r) = crate::wbproxy::region_from_base(base) {
        return Some(crate::wbproxy::app_for_region(r));
    }
    if crate::traeproxy::is_trae_base(base) {
        return Some("trae");
    }
    if crate::asproxy::is_astudio_base(base) {
        return Some("astudio");
    }
    // MiniMax Code：Anthropic 协议，走 mmproxy 翻译层
    if crate::mmproxy::is_mm_base(base) {
        return Some("minimax");
    }
    if crate::qproxy::is_qoder_base(base) {
        let b = base.trim_end_matches('/');
        return Some(if b.starts_with(crate::qproxy::model_base("cn")) {
            "qoder-cn"
        } else {
            "qoder"
        });
    }
    if base.starts_with("http://127.0.0.1:8211") {
        return Some("opencode");
    }
    // Qoder CN 的本地桥（官方运行时 + OpenAI 兼容外壳）
    if base.starts_with(&format!("http://127.0.0.1:{}", crate::qproxy::CN_PORT)) {
        return Some("qoder-cn");
    }
    // 千问办公的本地桥：基址是同一台机器上的普通 http，只能按端口认。
    // 备用口也要认——首选口被占时起桥会切 ALT_PORT 并写回 config（qwbridge::pick_port），
    // 这里只认首选口的话，备用端口下 qwenwork/ 前缀模型会被前缀路由整组滤掉（404 无可用上游）。
    if base.starts_with(&format!("http://127.0.0.1:{}", crate::qwbridge::PORT))
        || base.starts_with(&format!("http://127.0.0.1:{}", crate::qwbridge::ALT_PORT))
    {
        return Some("qwenwork");
    }
    // 妙手：进程内云端直连，靠协议标记认
    if crate::pawbridge::is_paw_base(base) {
        return Some("catpaw");
    }
    // 豆包：同样靠协议标记（doubao://chat），不指向任何真实主机
    if crate::doubao::is_doubao_base(base) {
        return Some("doubao");
    }
    None
}

// ───────────────────────── 逐模型实测计数 ─────────────────────────

static MODEL_STATS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn model_stats_path() -> std::path::PathBuf {
    crate::registry::base_dir().join("proxymodel.json")
}

/// 纯函数：「读到的旧 JSON + 一次实测」→ 新 JSON。不碰磁盘，单测只测这一层——
/// 测试绝不能真写 ~/.agent-cockpit/proxymodel.json，那会弄脏用户自己的实测统计。
/// 格式与老文件一致：{"models":{"<model id>":{"calls":n,"ok":n,"fail":n,"last_status":u16,"at":secs}}}
/// fail 由 calls-ok 统一算，调用方永远传不进「三个数对不上」的状态。
pub fn merge_model_stat(mut old: Value, model_id: &str, status: u16, at: u64) -> Value {
    if !old.is_object() {
        old = json!({});
    }
    // 老文件被手工改坏（models 是个字符串/数组）时重建，不让一条脏数据把整块统计锁死。
    if !old["models"].is_object() {
        old["models"] = json!({});
    }
    let e = &old["models"][model_id];
    let calls = e["calls"].as_u64().unwrap_or(0) + 1;
    // ok 上限夹到 calls：脏文件里 ok > calls 时 fail 不出现 u64 下溢，也不出现成功率 >100%
    let ok = (e["ok"].as_u64().unwrap_or(0) + u64::from((200..300).contains(&status))).min(calls);
    let fail = calls - ok;
    old["models"][model_id] = json!({
        "calls": calls, "ok": ok, "fail": fail,
        "last_status": status, "at": at,
    });
    old
}

fn read_model_stats_file() -> Value {
    std::fs::read_to_string(model_stats_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(|x| x.is_object())
        .unwrap_or_else(|| json!({}))
}

/// 记一次逐模型实测（重启不丢）：「反代全景」里模型质量的本地证据。
/// 反代请求和面板上的手动「测试」共用同一把锁、同一份文件、同一套键。
/// status 用 HTTP 状态码；拿不到真实状态码的路径见 record_model_probe。
/// 内部只做「加锁 → 读 → 纯函数合并 → 原子落盘」，纯逻辑在 merge_model_stat 里可单测。
pub fn record_model_stat(model_id: &str, status: u16) {
    if model_id.trim().is_empty() {
        return;
    }
    let _g = MODEL_STATS_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let path = model_stats_path();
    let v = merge_model_stat(
        read_model_stats_file(),
        model_id,
        status,
        crate::registry::now_secs(),
    );
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, serde_json::to_string(&v).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// 手动测试入口：只有成/败，没有上游 HTTP 状态码。
/// 成功记 200；失败记 0——0 表示这层根本没拿到 HTTP 响应（超时 / 协议错 / 本地闸门直接回绝）。
/// 失败也必须记，否则「成功率」永远 100%，统计就没有意义。
pub fn record_model_probe(model_id: &str, ok: bool) {
    record_model_stat(model_id, if ok { 200 } else { 0 });
}

/// 反代每处理一个请求就记一次（重启不丢）。
/// 键是请求里带的模型名，带前缀的按前缀记（同一家内部的裸名也合并）。
fn model_stats_bump(model: &str, status: u16) {
    record_model_stat(model, status);
}

/// 读全部逐模型计数（纯本地文件，不起进程）。
pub fn model_stats() -> Value {
    let _g = MODEL_STATS_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    read_model_stats_file()
}

/// Qoder（客户端模型缓存，国内版含本地桥）、OpenCode（本地桥 /v1/models）。
/// 宁可少列，不列一个调不通的。
/// 模型清单一律读全量：WorkBuddy 也不再只挑 0 倍率那几条。
/// 每个 id 都带 Agent 前缀（trae/glm-5.3-flash），同名模型不再互相吞——
/// 客户端填带前缀的 id，指向就固定在那一家的上游。
fn models_for(ups: &[Upstream]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut push = |id: &str, owned_by: &str, extra: Value| {
        if id.is_empty() {
            return;
        }
        let cid = format!("{owned_by}/{id}");
        if !seen.insert(cid.clone()) {
            return;
        }
        let mut v = json!({ "id": cid, "object": "model", "owned_by": owned_by });
        if let (Some(obj), Some(e)) = (v.as_object_mut(), extra.as_object()) {
            for (k, val) in e {
                obj.insert(k.clone(), val.clone());
            }
        }
        out.push(v);
    };
    let mut has_wb = false;
    let mut has_trae = false;
    let mut has_qoder = false;
    let mut has_oc = false;
    let mut has_as = false;
    let mut has_mm = false;
    for up in ups {
        if let Some(region) = crate::wbproxy::region_from_base(&up.base_url) {
            has_wb = true;
            let app = crate::wbproxy::app_for_region(region);
            for m in crate::wbproxy::all_models(app) {
                push(&m.id.clone(), app, json!({
                    "name": m.name,
                    "credits": m.credits,
                    "context_window": m.context,
                    "max_output_tokens": m.max_output,
                    "vision": m.supports_images,
                    "free": m.free,
                }));
            }
        } else if crate::traeproxy::is_trae_base(&up.base_url) {
            has_trae = true;
        } else if matches!(owner_of_base(&up.base_url),Some("qoder"|"qoder-cn")) {
            has_qoder = true;
        } else if crate::asproxy::is_astudio_base(&up.base_url) {
            has_as = true;
        } else if crate::zcproxy::is_base(&up.base_url) {
            for m in crate::zcproxy::models(&up.token) {
                push(m["id"].as_str().unwrap_or(""), "zcode", json!({"name":m["name"],
                    "context_window":m["context_window"],"max_output_tokens":m["max_output_tokens"],"vision":m["vision"],
                    "tools":m["tools"],"reasoning":m["reasoning"],"source":m["source"]}));
            }
        } else if crate::mmproxy::is_mm_base(&up.base_url) {
            has_mm = true;
        } else if up.base_url.starts_with("http://127.0.0.1:8211") {
            has_oc = true;
        } else if up.base_url.starts_with(&format!("http://127.0.0.1:{}", crate::qwbridge::PORT)) {
            // 千问办公的本地桥：清单问桥要（缓存 30 秒），别漏——漏了客户端
            // 拉 /v1/models 就看不到这一路，只能靠面板手动复制
            for m in crate::qwbridge::models_view() {
                push(
                    m["id"].as_str().unwrap_or(""),
                    "qwenwork",
                    json!({ "name": m["name"].clone() }),
                );
            }
        } else if crate::pawbridge::is_paw_base(&up.base_url) {
            // 妙手：目录在云端 model-types，pawbridge 有 10 分钟缓存
            for m in crate::pawbridge::models() {
                push(
                    m["id"].as_str().unwrap_or(""),
                    "catpaw",
                    json!({
                        "name": m["name"].clone(),
                        "free": m["free"].clone(),
                        "rate": m["rate"].clone(),
                        "vision": m["vision"].clone(),
                    }),
                );
            }
        } else if crate::doubao::is_doubao_base(&up.base_url) {
            // 豆包：只有"默认/深度思考"两个模式，本地应答，不联网
            for m in crate::doubao::models() {
                push(
                    m["id"].as_str().unwrap_or(""),
                    "doubao",
                    json!({
                        "name": m["name"].clone(),
                        "free": m["free"].clone(),
                        "vision": m["vision"].clone(),
                    }),
                );
            }
        }
    }
    if has_trae {
        if let Some(dir) = crate::registry::profile_dir("traework-cn") {
            // 目录是内存缓存：新进程里没人点过「刷新」就是空的。
            // 这里冷启动自己加载一次（models_for 内部按 mtime 缓存 60 秒），
            // 否则「获取可用模型」在重启后永远列不出 Trae 的模型。
            let channels = crate::traeproxy::models_cached(&dir)
                .or_else(|| crate::traeproxy::models_for(&dir).ok());
            if let Some((ch, _)) = channels {
                for m in crate::traeproxy::model_list(&ch) {
                    push(m["id"].as_str().unwrap_or(""), "trae", json!({
                        "channel": m["channel"].clone(),
                        "context_window": m["context_window"].clone(),
                        "max_output_tokens": m["max_output_tokens"].clone(),
                        "vision": m["vision"].clone(),
                        "name": m["name"].clone(),
                    }));
                }
            }
        }
    }
    if has_qoder {
        let rows = match crate::qproxy::models_view() {
            Value::Array(a) => a,
            _ => Vec::new(),
        };
        for row in rows {
            if row["models"].as_array().cloned().unwrap_or_default().is_empty() {
                continue;
            }
            let app = row["app"].as_str().unwrap_or("qoder").to_string();
            if !ups.iter().any(|u|owner_of_base(&u.base_url)==Some(app.as_str())) {continue;}
            for m in row["models"].as_array().cloned().unwrap_or_default() {
                push(m["id"].as_str().unwrap_or(""), &app, json!({
                    "name": m["name"].clone(),
                    "free": m["free"].clone(),
                    "context_window": m["context"].clone(),
                    "max_output_tokens": m["max_output_tokens"].clone(),
                    "vision": m["vision"].clone(),
                }));
            }
        }
    }
    if has_oc {
        let b = crate::opencode::models();
        for m in b["models"].as_array().cloned().unwrap_or_default() {
            push(m["id"].as_str().unwrap_or(""), "opencode", json!({}));
        }
    }
    if has_as {
        for m in crate::asproxy::account_models() {
            push(
                m["id"].as_str().unwrap_or(""),
                "astudio",
                json!({
                    "name": m["name"].clone(),
                    "free": m["free"].clone(),
                    "multiplier": m["multiplier"].clone(),
                    "supported_reasoning_levels": m["supported_reasoning_levels"].clone(),
                    "default_reasoning_level": m["default_reasoning_level"].clone(),
                }),
            );
        }
    }
    if has_mm {
        // MiniMax 上游没有 /models，清单按客户端 whitelist 静态给（mmproxy::models）
        for m in crate::mmproxy::models() {
            push(
                m["id"].as_str().unwrap_or(""),
                "minimax",
                json!({
                    "name": m["name"].clone(),
                    "free": m["free"].clone(),
                    "reasoning": m["reasoning"].clone(),
                    "vision": m["vision"].clone(),
                    "context_window": m["context_window"].clone(),
                    "max_output_tokens": m["max_output_tokens"].clone(),
                }),
            );
        }
    }
    crate::model_caps::apply(&mut out,&crate::model_caps::load().unwrap_or_default());
    out
}

/// 「可用模型」面板的数据源：不是照抄 OpenAI list，而是按厂商分组 + 上下文 + 倍率。
/// 上游组没建时返回空数组——界面如实报"先建上游组"，不假装有模型。
pub fn models_payload() -> Value {
    let global_upstream = crate::registry::load_config()["proxy"]["upstream"]
        .as_str()
        .unwrap_or("https://api.openai.com")
        .to_string();
    let ups = if gateway::pools().is_empty() {
        legacy_pool(&global_upstream)
    } else {
        gateway::upstreams_for(&[], &global_upstream)
    };
    let models = models_for(&ups);
    let stats = model_stats();
    let by_owner: std::collections::BTreeMap<String, Vec<&Value>> =
        models.iter().fold(std::collections::BTreeMap::new(), |mut acc, m| {
            let k = m["owned_by"].as_str().unwrap_or("other").to_string();
            acc.entry(k).or_default().push(m);
            acc
        });
    let groups: Vec<Value> = by_owner
        .into_iter()
        .map(|(owner, ms)| {
            let models: Vec<Value> = ms
                .into_iter()
                .map(|m| {
                    let mut m = m.clone();
                    let key = m["id"].as_str().unwrap_or("").to_string();
                    let bare = key
                        .split_once('/')
                        .map(|(_, b)| b.to_string())
                        .unwrap_or_else(|| key.clone());
                    // 实测计数：先按带前缀的 id 找，再退回裸名（老客户端还在发裸名）
                    if let Some(s) = stats["models"]
                        .get(&key)
                        .or_else(|| stats["models"].get(&bare))
                    {
                        m["calls"] = s["calls"].clone();
                        m["ok"] = s["ok"].clone();
                        m["fail"] = s["fail"].clone();
                        m["last_status"] = s["last_status"].clone();
                    }
                    m
                })
                .collect();
            json!({
                "owner": owner,
                "count": models.len(),
                "models": models,
            })
        })
        .collect();
    json!({ "groups": groups, "count": models.len() })
}


fn cors_header() -> Header {
    header("Access-Control-Allow-Origin", "*")
}

pub(crate) fn text_response(code: u16, body: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    Response::from_string(body).with_status_code(StatusCode(code))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试用端口：优先用产品端口；被占（驾驶舱自己正跑着、8788 在监听）就换一个
    /// 系统分配的空闲口。硬编码 8788 会让「开着驾驶舱」时的每一批编译都栽在这一条上，
    /// 而它和被测代码毫无关系。
    fn test_port() -> u16 {
        use std::net::TcpListener;
        if TcpListener::bind(("127.0.0.1", crate::registry::PROXY_PORT)).is_ok() {
            return crate::registry::PROXY_PORT;
        }
        TcpListener::bind(("127.0.0.1", 0))
            .and_then(|l| l.local_addr())
            .map(|a| a.port())
            .unwrap_or(crate::registry::PROXY_PORT)
    }

    /// 真实起一次反代：验证监听、请求解析、响应回传、日志、停止后端口释放。
    /// token 池是否非空取决于本机数据，两种结果都接受，只校验不变量。
    #[test]
    fn proxy_serves_and_stops() {
        let port = test_port();
        let p = Proxy::shared();
        p.set_config(Some("https://api.openai.com"), Some("round-robin"));
        let (ok, msg) = p.start(port);
        assert!(ok, "启动失败: {}", msg);

        let res = ureq::post(&format!(
            "http://127.0.0.1:{}/v1/chat/completions",
            port
        ))
        .set("Content-Type", "application/json")
        .timeout(std::time::Duration::from_secs(20))
        .send_string(r#"{"model":"gpt-4o-mini","messages":[]}"#);

        // token 池是否为空取决于本机数据，因此只断言"拿到了 HTTP 状态码"这一条不变量；
        // 若本机网络栈拦住了未签名测试程序的回环连接，跳过响应断言，仍验证起停。
        match res {
            Ok(r) => {
                let logs = p.recent_logs(10);
                assert!(!logs.is_empty(), "请求已回包但日志未记录");
                assert_eq!(logs[0]["path"], "/v1/chat/completions");
                assert_eq!(logs[0]["status"].as_u64(), Some(r.status() as u64));
            }
            Err(ureq::Error::Status(code, _)) => {
                let logs = p.recent_logs(10);
                assert!(!logs.is_empty(), "请求已回包但日志未记录");
                assert_eq!(logs[0]["status"].as_u64(), Some(code as u64));
            }
            Err(e) => eprintln!("跳过回环断言（本机网络栈拦截该测试进程？）：{}", e),
        }

        let (ok, _) = p.stop();
        assert!(ok);
        std::thread::sleep(std::time::Duration::from_millis(800));
        assert!(
            std::net::TcpStream::connect(("127.0.0.1", port)).is_err(),
            "停止后端口仍被占用"
        );
    }

    /// 反代请求和手动「测试」共用 merge_model_stat：一次成功 + 一次失败 → calls=2 / ok=1 / fail=1。
    /// 这条只测纯函数，一个字节都不写用户的 proxymodel.json。
    #[test]
    fn merge_model_stat_counts_ok_and_fail_under_prefixed_key() {
        let key = "astudio/spark-x2.6";
        let v = merge_model_stat(json!({}), key, 200, 1_700_000_000);
        let e = &v["models"][key];
        assert_eq!(e["calls"].as_u64(), Some(1), "第一次成功应记 1 次调用");
        assert_eq!(e["ok"].as_u64(), Some(1));
        assert_eq!(e["fail"].as_u64(), Some(0));
        assert_eq!(e["last_status"].as_u64(), Some(200));
        assert_eq!(e["at"].as_u64(), Some(1_700_000_000));

        // 手动测试失败也要记：record_model_probe(false) 走 status=0（没有上游 HTTP 码）
        let v = merge_model_stat(v, key, 0, 1_700_000_060);
        let e = &v["models"][key];
        assert_eq!(e["calls"].as_u64(), Some(2));
        assert_eq!(e["ok"].as_u64(), Some(1));
        assert_eq!(e["fail"].as_u64(), Some(1), "失败要让 fail 自增，否则成功率永远 100%");
        assert_eq!(e["last_status"].as_u64(), Some(0));
    }

    /// 同一份文件里多个模型互不吞；脏 JSON 不 panic，也不清掉别家的计数。
    #[test]
    fn merge_model_stat_keeps_other_models_and_tolerates_garbage() {
        let v = merge_model_stat(
            json!({"models": {"trae/glm-5.3-flash": {"calls": 3, "ok": 2, "fail": 1, "at": 5}}}),
            "minimax/MiniMax-M3.1-Flash",
            502,
            99,
        );
        assert_eq!(v["models"]["trae/glm-5.3-flash"]["calls"].as_u64(), Some(3));
        assert_eq!(v["models"]["minimax/MiniMax-M3.1-Flash"]["fail"].as_u64(), Some(1));
        // 整个文件不是对象：重建，不 panic
        let v = merge_model_stat(json!([1, 2, 3]), "zcode/GLM-5.3-Flash", 200, 1);
        assert_eq!(v["models"]["zcode/GLM-5.3-Flash"]["calls"].as_u64(), Some(1));
        // models 字段被手工改坏成字符串：同样重建
        let v = merge_model_stat(json!({"models": "oops"}), "opencode/x", 200, 2);
        assert_eq!(v["models"]["opencode/x"]["ok"].as_u64(), Some(1));
        // 旧文件里 ok > calls：夹到 calls，成功率不会 >100%，也不会 u64 下溢 panic
        let v = merge_model_stat(
            json!({"models": {"qoder-cn/bad": {"calls": 1, "ok": 9}}}),
            "qoder-cn/bad",
            500,
            3,
        );
        assert_eq!(v["models"]["qoder-cn/bad"]["calls"].as_u64(), Some(2));
        assert_eq!(v["models"]["qoder-cn/bad"]["ok"].as_u64(), Some(2));
        assert_eq!(v["models"]["qoder-cn/bad"]["fail"].as_u64(), Some(0));
    }
}
