//! 官方登录（浏览器）：不打开、不碰官方客户端，直接从浏览器 / 驾驶舱自己的 WebView2 窗口
//! 拿回登录态，写成这张卡自己的登录包（authpack）。
//!
//! 与「客户端登录」的区别：客户端登录是启动官方客户端、在里面登一次，驾驶舱读它的登录态；
//! 这条路只走厂商的网页授权 / 官网窗口，本机客户端现在登着的号不受影响。
//!
//! 各家的拿法（参数照 Magpie 社区插件实测，端点均已本机探测）：
//!   · 玻尔·科学空间：驾驶舱 WebView2 窗口登官网，读窗口 cookie 罐（brmToken）拼成 `.cookies`
//!   · 商汤小浣熊：本地回环 OAuth（/code/authorize → 127.0.0.1/auth/callback?code=…）
//!     → POST /api/web/auth/v1/login_with_authorization_code 换 token → 写 `agent/config/auth.json`
//!   · 妙手 CatPaw：passport 网页登录（login-config → 浏览器登录 → poll-token 拿 token）
//!     → 写 `auth.json`
//!   · WorkBuddy / WorkBuddy AI：plugin auth（state → 浏览器登录 → 轮询 token → login/account）
//!     → 用 $wbEncrypted 信封写 `.info`
//!   · AStudio：驾驶舱窗口登 agent.xfyun.cn，读 cookie（ssoSessionId + account_id）
//!     → 换发 modelBearerToken → 写 `astron-session.json`
//!
//! 只摆真接通了的产品：`supports()` 是白名单，没接通的产品由界面如实说"还没接"。

use crate::registry;
use crate::webquota::{self, WindowCookie};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use tauri::Manager;

const BOHRIUM_LOGIN_URL: &str = "https://www.bohrium.com/";
const BOHRIUM_ACCOUNT_API: &str = "https://www.bohrium.com/bohrapi/v1/account/info";
const ASTUDIO_LOGIN_URL: &str = "https://agent.xfyun.cn/studio-credits";
const ASTUDIO_API: &str = "https://agent.xfyun.cn/xingchen-studio/";
const RACCOON_SITE: &str = "https://www.xiaohuanxiong.com";
const CATPAW_PASSPORT: &str = "https://catx.nocode.cn";
const WB_CN: &str = "https://copilot.tencent.com";
const WB_INTL: &str = "https://www.workbuddy.ai";
/// 一次登录等用户扫码/输验证码，最多给 15 分钟（和 Qoder 的官网窗口同一档）。
const FLOW_TTL: Duration = Duration::from_secs(15 * 60);

struct Flow {
    id: String,
    app: String,
    /// 驾驶舱 WebView2 窗口标签（玻尔 / AStudio）
    label: Option<String>,
    status: &'static str, // waiting | success | failed | cancelled
    detail: String,
    account: String,
    user_id: String,
    /// 客户端格式的登录文件（文件名, 字节）；只有 success 才有
    payload: Option<(String, Vec<u8>)>,
    /// 这次登录读到的额度（与卡片刷新同一口径）
    quota: Option<Value>,
    started: Instant,
    /// 取消标志：本地回环线程看它退出
    cancel: Arc<AtomicBool>,
    /// 各家轮询状态
    oauth_state: String,
    rx: Option<mpsc::Receiver<String>>,
    site: &'static str,
}

fn flows() -> MutexGuard<'static, Option<Flow>> {
    static F: OnceLock<Mutex<Option<Flow>>> = OnceLock::new();
    F.get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

pub fn is_action(act: &str) -> bool {
    matches!(
        act,
        "browser_login_start"
            | "browser_login_status"
            | "browser_login_cancel"
            | "browser_login_apply"
    )
}

/// 已经接通「官方登录（浏览器）」的产品。Qoder 系与 TRAE CN 走各自模块（qoder_account / trae_auth），
/// 这里只管新接的这几家；没接通的产品点了标签要如实说"还没接"。
pub fn supports(app: &str) -> bool {
    matches!(
        app,
        "bohrium" | "raccoon" | "catpaw" | "workbuddy" | "workbuddy-intl" | "astudio"
    )
}

pub fn handle(act: &str, payload: &Value, name: &str) -> Result<Value, String> {
    let app = payload["app"].as_str().unwrap_or("");
    match act {
        "browser_login_start" => start(app, payload["draft"].as_str().unwrap_or("")),
        "browser_login_status" => Ok(status(payload["flow_id"].as_str().unwrap_or(""))),
        "browser_login_cancel" => Ok(cancel(payload["flow_id"].as_str().unwrap_or(""))),
        "browser_login_apply" => apply(payload["flow_id"].as_str().unwrap_or(""), name),
        _ => Err("未知的浏览器登录动作".into()),
    }
}

fn view(f: &Flow) -> Value {
    json!({
        "ok": true,
        "status": f.status,
        "detail": f.detail,
        "account": f.account,
        "user_id": f.user_id,
        "quota": f.quota,
    })
}

fn cancelled() -> Value {
    json!({ "ok": true, "status": "cancelled", "detail": "这次登录已结束，可以重新发起。" })
}

fn waiting(detail: impl Into<String>) -> Value {
    json!({ "ok": true, "status": "waiting", "detail": detail.into() })
}

/// 把当前这次 flow 标成失败（不覆盖已结束的状态）。
fn mark_failed(flow_id: &str, detail: &str) -> Value {
    let mut g = flows();
    if let Some(f) = g.as_mut().filter(|f| f.id == flow_id && f.status == "waiting") {
        f.status = "failed";
        f.detail = detail.to_string();
        return view(f);
    }
    match g.as_ref().filter(|f| f.id == flow_id) {
        Some(f) => view(f),
        None => cancelled(),
    }
}

fn mark_done(
    flow_id: &str,
    account: String,
    user_id: String,
    file: String,
    bytes: Vec<u8>,
    quota: Option<Value>,
) -> Value {
    let mut g = flows();
    let Some(f) = g.as_mut().filter(|f| f.id == flow_id && f.status == "waiting") else {
        return cancelled();
    };
    f.status = "success";
    f.detail = format!("已在浏览器里登录「{account}」");
    f.account = account;
    f.user_id = user_id;
    f.payload = Some((file, bytes));
    f.quota = quota;
    view(f)
}

fn new_id() -> Result<String, String> {
    crate::remote::random_hex(16)
}

fn slug(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(40)
        .collect()
}

/// 打开官网登录窗口。窗口的 cookie 罐按"这次添加的草稿 id"隔离在
/// `webprofile/<产品>/login-<draft>/`：同一个草稿重开窗口还认上次的登录态。
fn start(app: &str, draft: &str) -> Result<Value, String> {
    if !supports(app) {
        return Err("这个 Agent 还没接通浏览器官方登录".into());
    }
    let id = new_id()?;
    // 上一张还没走完的：关掉窗口 / 让回环线程退出，免得两路各读各的
    {
        let mut g = flows();
        if let Some(prev) = g.as_ref() {
            if prev.status == "waiting" {
                prev.cancel.store(true, Ordering::Relaxed);
                if let Some(label) = &prev.label {
                    if let Ok(handle) = webquota::app_handle() {
                        if let Some(w) = handle.get_webview_window(label) {
                            let _ = w.close();
                        }
                    }
                }
            }
        }
        *g = None;
    }
    match app {
        "bohrium" => start_window(app, draft, &id, BOHRIUM_LOGIN_URL, "玻尔·科学空间 官方登录（驾驶舱专用窗口）",
            "在窗口里登录玻尔账号（扫码 / 验证码），登录完这里会自动继续。"),
        "astudio" => start_window(app, draft, &id, ASTUDIO_LOGIN_URL, "AStudio 官方登录（驾驶舱专用窗口）",
            "在窗口里登录讯飞账号（手机验证码 / 扫码），登录完这里会自动继续。"),
        "raccoon" => start_raccoon(&id),
        "catpaw" => start_catpaw(&id),
        "workbuddy" | "workbuddy-intl" => start_workbuddy(app, &id),
        _ => Err("这个 Agent 还没接通浏览器官方登录".into()),
    }
}

fn start_window(
    app: &str,
    draft: &str,
    id: &str,
    url: &str,
    title: &str,
    detail: &str,
) -> Result<Value, String> {
    let slot0 = slug(draft);
    let slot = if slot0.is_empty() { id.to_string() } else { slot0 };
    let label = format!("bl-{app}-{slot}");
    let handle = webquota::app_handle()?.clone();
    if let Some(w) = handle.get_webview_window(&label) {
        let _ = w.close();
    }
    let dir = registry::base_dir()
        .join("webprofile")
        .join(app)
        .join(format!("login-{slot}"));
    let _ = std::fs::create_dir_all(&dir);
    let parsed: tauri::Url = url.parse().map_err(|e| format!("登录地址解析失败：{e}"))?;
    let win = tauri::WebviewWindowBuilder::new(&handle, &label, tauri::WebviewUrl::External(parsed))
        .title(title)
        .inner_size(1000.0, 780.0)
        .min_inner_size(520.0, 420.0)
        .data_directory(dir)
        .visible(true)
        .build()
        .map_err(|e| format!("登录窗口打不开：{e}"))?;
    let _ = win.set_focus();
    *flows() = Some(Flow {
        id: id.to_string(),
        app: app.to_string(),
        label: Some(label),
        status: "waiting",
        detail: detail.to_string(),
        account: String::new(),
        user_id: String::new(),
        payload: None,
        quota: None,
        started: Instant::now(),
        cancel: Arc::new(AtomicBool::new(false)),
        oauth_state: String::new(),
        rx: None,
        site: "",
    });
    Ok(json!({ "flow_id": id, "url": url }))
}

/// 商汤小浣熊：本地回环 OAuth（/code/authorize 接受 desktop_callback=loopback 与
/// 64 位 hex state，回调打到 127.0.0.1:<port>/auth/callback?code=…&state=…）。
fn start_raccoon(id: &str) -> Result<Value, String> {
    let state = crate::remote::random_hex(32)?;
    let server = tiny_http::Server::http("127.0.0.1:0")
        .map_err(|e| format!("启动回调监听失败：{e}"))?;
    let port = server
        .server_addr()
        .to_ip()
        .ok_or("获取回调端口失败")?
        .port();
    let redirect = format!("http://127.0.0.1:{port}/auth/callback");
    let url = format!(
        "{RACCOON_SITE}/code/authorize?login_source=desktop&appname={}&state={state}&desktop_callback=loopback&redirect={}",
        pct("办公小浣熊客户端"),
        pct(&redirect)
    );
    let (tx, rx) = mpsc::channel::<String>();
    let cancel = Arc::new(AtomicBool::new(false));
    let c2 = cancel.clone();
    let expect = state.clone();
    std::thread::spawn(move || {
        let deadline = Instant::now() + FLOW_TTL;
        loop {
            if c2.load(Ordering::Relaxed) || Instant::now() >= deadline {
                break;
            }
            let req = match server.recv_timeout(Duration::from_millis(250)) {
                Ok(Some(r)) => r,
                Ok(None) => continue,
                Err(_) => break,
            };
            let (path, query) = req.url().split_once('?').unwrap_or((req.url(), ""));
            if path != "/auth/callback" {
                let _ = req.respond(tiny_http::Response::empty(404));
                continue;
            }
            let state_ok = param(query, "state").as_deref() == Some(expect.as_str());
            let code = param(query, "code").unwrap_or_default();
            let (title, text) = if !state_ok {
                ("登录未完成", "回调不属于本次登录，请回到驾驶舱重新发起。")
            } else if code.is_empty() {
                ("登录未完成", "授权页没有回传授权码，请回到驾驶舱重新发起。")
            } else {
                ("已登录", "可以关闭这个页面，回到驾驶舱继续。")
            };
            let _ = req.respond(tiny_http::Response::from_string(page(title, text)).with_header(
                tiny_http::Header::from_bytes("Content-Type", "text/html; charset=utf-8").unwrap(),
            ));
            if state_ok && !code.is_empty() {
                let _ = tx.send(code);
            }
            break;
        }
    });
    let opened = crate::antigravity::open_browser(&url).is_ok();
    *flows() = Some(Flow {
        id: id.to_string(),
        app: "raccoon".into(),
        label: None,
        status: "waiting",
        detail: "在浏览器里登录小浣熊账号并同意授权，完成后这里会自动继续。".into(),
        account: String::new(),
        user_id: String::new(),
        payload: None,
        quota: None,
        started: Instant::now(),
        cancel,
        oauth_state: state,
        rx: Some(rx),
        site: RACCOON_SITE,
    });
    Ok(json!({ "flow_id": id, "url": url, "opened": opened }))
}

/// 妙手 CatPaw：passport 网页登录（login-config → 浏览器登录 → poll-token 服务端轮询拿 token）。
fn start_catpaw(id: &str) -> Result<Value, String> {
    let cfg = get_json(&format!("{CATPAW_PASSPORT}/api/gateway/passport/login-config"), &[])?;
    let entry = cfg["data"]["loginEntryUrl"].as_str().unwrap_or("").trim().to_string();
    if entry.is_empty() {
        return Err("妙手登录服务没有返回登录入口地址".into());
    }
    let state = uuid_hex()?;
    let sid = uuid_hex()?;
    let sep = if entry.contains('?') { '&' } else { '?' };
    let url = format!(
        "{entry}{sep}state={state}&sid={sid}&redirect={}",
        pct("http://127.0.0.1:9/catpaw-callback")
    );
    let opened = crate::antigravity::open_browser(&url).is_ok();
    *flows() = Some(Flow {
        id: id.to_string(),
        app: "catpaw".into(),
        label: None,
        status: "waiting",
        detail: "在浏览器里完成妙手登录，登录成功后会自动取回登录态（约几秒）。".into(),
        account: String::new(),
        user_id: String::new(),
        payload: None,
        quota: None,
        started: Instant::now(),
        cancel: Arc::new(AtomicBool::new(false)),
        oauth_state: sid,
        rx: None,
        site: CATPAW_PASSPORT,
    });
    Ok(json!({ "flow_id": id, "url": url, "opened": opened }))
}

/// WorkBuddy / WorkBuddy AI：plugin auth 浏览器登录（state → 轮询 token → login/account）。
fn start_workbuddy(app: &str, id: &str) -> Result<Value, String> {
    let (endpoint, platform) = if app == "workbuddy-intl" {
        (WB_INTL, "workbuddy-ai")
    } else {
        (WB_CN, "workbuddy")
    };
    let url = format!("{endpoint}/v2/plugin/auth/state?platform={platform}");
    let ua = workbuddy_ua(app);
    let v = post_json(
        &url,
        &[
            ("Accept", "application/json"),
            ("Content-Type", "application/json"),
            ("User-Agent", &ua),
            ("X-No-Authorization", "true"),
            ("X-No-User-Id", "true"),
            ("X-No-Enterprise-Id", "true"),
            ("X-No-Department-Info", "true"),
        ],
        &json!({}),
    )?;
    let state = v["data"]["state"].as_str().unwrap_or("").trim().to_string();
    let auth_url = v["data"]["authUrl"].as_str().unwrap_or("").trim().to_string();
    if state.is_empty() || auth_url.is_empty() {
        return Err("WorkBuddy 登录服务没有返回登录入口地址".into());
    }
    let opened = crate::antigravity::open_browser(&auth_url).is_ok();
    let site: &'static str = if app == "workbuddy-intl" { WB_INTL } else { WB_CN };
    *flows() = Some(Flow {
        id: id.to_string(),
        app: app.to_string(),
        label: None,
        status: "waiting",
        detail: "在浏览器里登录 WorkBuddy 账号，登录成功后会自动继续。".into(),
        account: String::new(),
        user_id: String::new(),
        payload: None,
        quota: None,
        started: Instant::now(),
        cancel: Arc::new(AtomicBool::new(false)),
        oauth_state: state,
        rx: None,
        site,
    });
    Ok(json!({ "flow_id": id, "url": auth_url, "opened": opened }))
}

/// 查一次登录进度。认出来之后联网问一次账号名和额度（放锁做），认不出来就继续等。
pub fn status(flow_id: &str) -> Value {
    enum Phase {
        Waiting,
        Success,
        Failed,
        Cancelled,
    }
    let (app, phase, detail) = {
        let g = flows();
        let Some(f) = g.as_ref().filter(|f| f.id == flow_id) else {
            return cancelled();
        };
        let phase = match f.status {
            "waiting" => Phase::Waiting,
            "success" => Phase::Success,
            "failed" => Phase::Failed,
            _ => Phase::Cancelled,
        };
        (f.app.clone(), phase, f.detail.clone())
    };
    match phase {
        Phase::Waiting => {}
        Phase::Success | Phase::Failed | Phase::Cancelled => {
            let g = flows();
            return match g.as_ref().filter(|f| f.id == flow_id) {
                Some(f) => view(f),
                None => cancelled(),
            };
        }
    }
    if let Some(f) = flows().as_ref().filter(|f| f.id == flow_id) {
        if f.started.elapsed() > FLOW_TTL {
            return mark_failed(flow_id, "登录等了 15 分钟还没完成，已结束；重新发起一次。");
        }
    }
    let r = match app.as_str() {
        "bohrium" => poll_bohrium(flow_id),
        "astudio" => poll_astudio(flow_id),
        "raccoon" => poll_raccoon(flow_id),
        "catpaw" => poll_catpaw(flow_id),
        "workbuddy" | "workbuddy-intl" => poll_workbuddy(flow_id),
        _ => mark_failed(flow_id, &detail),
    };
    r
}

pub fn cancel(flow_id: &str) -> Value {
    let label = {
        let mut g = flows();
        match g.as_mut() {
            Some(f) if f.id == flow_id => {
                f.cancel.store(true, Ordering::Relaxed);
                if f.status == "waiting" {
                    f.status = "cancelled";
                    f.detail = "已取消登录".into();
                }
                f.label.clone()
            }
            _ => None,
        }
    };
    if let Some(label) = label {
        if let Ok(handle) = webquota::app_handle() {
            if let Some(w) = handle.get_webview_window(&label) {
                let _ = w.close();
            }
        }
    }
    let g = flows();
    match g.as_ref().filter(|f| f.id == flow_id) {
        Some(f) => view(f),
        None => cancelled(),
    }
}

/// 建卡成功之后调用：把刚拿到的登录态存成这张卡的登录包；
/// 客户端没在跑就顺手写进它的登录文件（等价于「切换账号」），打开就是新号。
pub fn apply(flow_id: &str, name: &str) -> Result<Value, String> {
    if name.trim().is_empty() {
        return Err("账号名称不能为空".into());
    }
    let (app, account, user_id, file, bytes) = {
        let g = flows();
        let f = g
            .as_ref()
            .filter(|f| f.id == flow_id)
            .ok_or("这次登录已结束，请重新发起")?;
        if f.status != "success" {
            return Err(format!("这次登录还没有成功（{}）", f.detail));
        }
        let (file, bytes) = f.payload.clone().ok_or("这次登录没有带回登录态")?;
        (f.app.clone(), f.account.clone(), f.user_id.clone(), file, bytes)
    };
    crate::authpack::capture_from_bytes(&app, name, &account, &user_id, &file, &bytes)?;
    let app_def = registry::app_def(&app).ok_or("未知 Agent")?;
    let snap = crate::procs::snapshot_fresh();
    let live = crate::procs::program_pids_app(&app_def, &snap);
    let mut applied = false;
    let msg;
    if live.is_empty() {
        // 先把本机现在登着的号收下（有对应卡的话），切过去还能切回来
        if let Some((cur_acct, cur_uid)) = crate::authpack::live_identity(&app) {
            if cur_uid != user_id {
                if let Some(cn) = crate::authpack::card_for_login(&app, &cur_acct, &cur_uid) {
                    let _ = crate::authpack::capture(&app, &cn, &cur_acct, &cur_uid);
                }
            }
        }
        match crate::authpack::restore(&app, name) {
            Ok(_) => {
                applied = true;
                crate::machine::invalidate(&app);
                crate::wbproxy::invalidate(&app);
                msg = format!("已用浏览器登录把「{account}」的登录态写进{}，打开就是它", app_def.name);
            }
            Err(e) => msg = format!("登录态已存进这张卡，但没写进{}：{e}", app_def.name),
        }
    } else {
        msg = format!("登录态已存进这张卡；{}正在运行，关掉后点卡片上的「切换账号」生效", app_def.name);
    }
    Ok(json!({
        "account": account,
        "user_id": user_id,
        "applied": applied,
        "msg": msg,
    }))
}

/* ---------------- 玻尔·科学空间 ---------------- */

fn poll_bohrium(flow_id: &str) -> Value {
    let label = match window_label(flow_id) {
        Some(l) => l,
        None => return cancelled(),
    };
    let handle = match webquota::app_handle() {
        Ok(h) => h,
        Err(e) => return waiting(e),
    };
    if handle.get_webview_window(&label).is_none() {
        return mark_failed(flow_id, "登录窗口已经关掉了，登录态还没取到。");
    }
    let cookies = match webquota::read_window_cookies(&label, BOHRIUM_LOGIN_URL) {
        Ok(c) => c,
        Err(e) => return waiting(e),
    };
    let Some(token) = find_token(&cookies) else {
        return waiting("还没登录：在窗口里登录玻尔账号后会自动继续。");
    };
    let Some(uid) = jwt_uid(&token) else {
        return waiting("读到了 brmToken 但解不出账号 ID，请重新登录一次。");
    };
    let jar = match build_bohrium_jar(&cookies) {
        Some(j) => j,
        None => return waiting("窗口里的登录 cookie 还不完整，稍等。"),
    };
    let account = bohrium_account_name(&cookies, &uid);
    let quota = quota_of("bohrium", &jar, ".cookies").map(|q| quota_json(&q));
    mark_done(flow_id, account, uid, ".cookies".into(), jar, quota)
}

/// 从窗口的 cookie 里挑登录令牌：优先 `brmToken`，退回 `sso-brmToken`（两者都是 JWT）。
fn find_token(cookies: &[WindowCookie]) -> Option<String> {
    let pick = |want: &str| {
        cookies
            .iter()
            .find(|c| c.name.trim() == want && c.value.matches('.').count() == 2)
            .map(|c| c.value.trim().to_string())
    };
    pick("brmToken").or_else(|| pick("sso-brmToken"))
}

/// brmToken 的 payload：`{exp, identity:{userId, orgId, userType, env}}`。只解 payload、不验签。
fn jwt_uid(token: &str) -> Option<String> {
    let claims = jwt_payload(token)?;
    let uid = claims["identity"]["userId"]
        .as_str()
        .map(str::to_string)
        .or_else(|| claims["identity"]["userId"].as_i64().map(|n| n.to_string()))?;
    if uid.trim().is_empty() {
        None
    } else {
        Some(uid)
    }
}

/// 只解 JWT 的 payload（不验签）。base64url 先换成标准表再交给 secrets::b64_decode。
pub(crate) fn jwt_payload(token: &str) -> Option<Value> {
    let payload = token.trim().split('.').nth(1)?;
    let b64 = payload.replace('-', "+").replace('_', "/");
    let raw = crate::secrets::b64_decode(&b64).ok()?;
    serde_json::from_slice(&raw).ok()
}

fn bohrium_cookie(c: &WindowCookie) -> bool {
    let d = c.domain.trim().trim_start_matches('.').to_ascii_lowercase();
    !d.is_empty() && (d == "bohrium.com" || d.ends_with(".bohrium.com"))
}

/// 拼客户端自己那份 `.cookies`（JSON 数组，只有 raw_cookie / path / domain / expires 四个键，
/// 形状照客户端写的原样抄）：`domain` 点开头写 `Suffix`，否则 `HostOnly`；
/// `path` 是 `[路径, true]`；`expires` 有到期时间才写 `AtUtc`。
fn build_bohrium_jar(cookies: &[WindowCookie]) -> Option<Vec<u8>> {
    let mut rows = Vec::new();
    for c in cookies.iter().filter(|c| bohrium_cookie(c)) {
        if c.name.trim().is_empty() || c.value.trim().is_empty() {
            continue;
        }
        let domain = if let Some(rest) = c.domain.trim().strip_prefix('.') {
            json!({ "Suffix": rest })
        } else {
            json!({ "HostOnly": c.domain.trim() })
        };
        let path = if c.path.trim().is_empty() { "/" } else { c.path.trim() };
        let mut row = json!({
            "raw_cookie": format!("{}={}", c.name.trim(), c.value.trim()),
            "path": [path, true],
            "domain": domain,
        });
        if c.expires > 0.0 {
            let secs = c.expires as i64;
            if let Some(dt) = chrono::DateTime::<chrono::Utc>::from_timestamp(secs, 0) {
                row["expires"] = json!({ "AtUtc": dt.format("%Y-%m-%dT%H:%M:%SZ").to_string() });
            }
        }
        rows.push(row);
    }
    if rows.is_empty() {
        return None;
    }
    serde_json::to_vec(&Value::Array(rows)).ok()
}

fn cookie_header(cookies: &[WindowCookie]) -> String {
    cookies
        .iter()
        .filter(|c| bohrium_cookie(c) && !c.name.trim().is_empty())
        .map(|c| format!("{}={}", c.name.trim(), c.value.trim()))
        .collect::<Vec<_>>()
        .join("; ")
}

/// 账号名：问官网 account/info（userName → 昵称 → 手机号），问不到就用 ID 尾巴，绝不拿空串当账号。
fn bohrium_account_name(cookies: &[WindowCookie], uid: &str) -> String {
    let jar = cookie_header(cookies);
    let data = get_json(
        BOHRIUM_ACCOUNT_API,
        &[
            ("Cookie", &jar),
            ("Accept", "application/json, text/plain, */*"),
            ("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131 Safari/537.36"),
            ("X-Bohrium-Platform", "bohrium-account"),
            ("Origin", "https://agent.bohrium.com"),
            ("Referer", BOHRIUM_LOGIN_URL),
        ],
    )
    .ok()
    .map(|v| v.get("data").cloned().unwrap_or(Value::Null))
    .unwrap_or(Value::Null);
    for p in ["/userName", "/extend/nickName", "/phone"] {
        if let Some(s) = data.pointer(p).and_then(|x| x.as_str()) {
            let s = s.trim();
            if !s.is_empty() {
                return s.to_string();
            }
        }
    }
    format!("玻尔账号 …{}", tail(uid, 6))
}

/* ---------------- AStudio ---------------- */

fn poll_astudio(flow_id: &str) -> Value {
    let label = match window_label(flow_id) {
        Some(l) => l,
        None => return cancelled(),
    };
    let handle = match webquota::app_handle() {
        Ok(h) => h,
        Err(e) => return waiting(e),
    };
    if handle.get_webview_window(&label).is_none() {
        return mark_failed(flow_id, "登录窗口已经关掉了，登录态还没取到。");
    }
    let cookies = match webquota::read_window_cookies(&label, ASTUDIO_LOGIN_URL) {
        Ok(c) => c,
        Err(e) => return waiting(e),
    };
    let pick = |names: &[&str]| -> Option<String> {
        cookies
            .iter()
            .find(|c| {
                let d = c.domain.trim().trim_start_matches('.').to_ascii_lowercase();
                (d == "xfyun.cn" || d.ends_with(".xfyun.cn"))
                    && names.iter().any(|n| c.name.trim().eq_ignore_ascii_case(n))
                    && !c.value.trim().is_empty()
            })
            .map(|c| c.value.trim().to_string())
    };
    let sso = pick(&["ssoSessionId", "sso_sessionid"]);
    let acct = pick(&["account_id", "accountId"]);
    let token = pick(&["token"]);
    let (Some(sso), Some(acct)) = (sso, acct) else {
        return waiting("还没登录：在窗口里登录讯飞账号后会自动继续。");
    };
    let cookie = format!(
        "ssoSessionId={sso}; sso_sessionid={sso}; account_id={acct}; token={}",
        token.clone().unwrap_or_default()
    );
    let headers = [
        ("Cookie", cookie.as_str()),
        ("Accept", "application/json"),
        ("clientType", "21"),
        ("studioVersion", "3.5.5"),
        ("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131 Safari/537.36"),
    ];
    let bearer = post_json(&format!("{ASTUDIO_API}auth/bearer-token"), &headers, &json!({}));
    let model_token = match bearer {
        Ok(v) if v["flag"].as_bool() == Some(true) && v["code"].as_i64() == Some(0) => {
            v["data"]["modelBearerToken"].as_str().unwrap_or("").trim().to_string()
        }
        Ok(v) => {
            let d = v["desc"].as_str().unwrap_or("换发模型凭据失败");
            return waiting(format!("讯飞账号会话还没就绪：{d}"));
        }
        Err(e) => return waiting(format!("换发模型凭据失败：{e}")),
    };
    let mut plan_name = String::new();
    if let Ok(v) = get_json(&format!("{ASTUDIO_API}membership/me"), &headers) {
        if v["flag"].as_bool() == Some(true) {
            plan_name = v["data"]["planName"].as_str().unwrap_or("").trim().to_string();
        }
    }
    let uid = acct.clone();
    let session = json!({
        "accountId": acct.clone(),
        "uid": acct.clone(),
        "token": token.unwrap_or_else(|| sso.clone()),
        "ssoSessionId": sso.clone(),
        "banned": false,
        "modelBearerToken": model_token,
        "loginMethod": "browser",
        "loggedInAt": chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
        "nickname": "",
        "mobile": "",
    });
    let bytes = serde_json::to_vec_pretty(&session).unwrap_or_default();
    let account = format!("AStudio …{}", tail(&uid, 6));
    let mut quota = None;
    if !plan_name.is_empty() {
        quota = Some(json!({ "plan_name": plan_name }));
    }
    mark_done(flow_id, account, uid, "astron-session.json".into(), bytes, quota)
}

/* ---------------- 商汤小浣熊 ---------------- */

fn poll_raccoon(flow_id: &str) -> Value {
    enum Got {
        Code(String),
        Pending,
        Stopped,
    }
    let got = {
        let mut g = flows();
        let Some(f) = g.as_mut().filter(|f| f.id == flow_id) else {
            return cancelled();
        };
        match f.rx.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(code)) => {
                f.rx = None;
                Got::Code(code)
            }
            Some(Err(TryRecvError::Empty)) => Got::Pending,
            _ => Got::Stopped,
        }
    };
    match got {
        Got::Pending => waiting("在浏览器里完成小浣熊登录并同意授权，完成后会自动继续。"),
        Got::Stopped => mark_failed(flow_id, "回调监听已停止，请重新发起登录。"),
        Got::Code(code) => {
            let ex = post_json(
                &format!("{RACCOON_SITE}/api/web/auth/v1/login_with_authorization_code"),
                &[("Accept", "application/json"), ("Content-Type", "application/json")],
                &json!({ "authorization_code": code }),
            );
            let v = match ex {
                Ok(v) => v,
                Err(e) => return waiting(format!("换取登录态失败：{e}")),
            };
            if v["code"].as_i64() == Some(200035) {
                return mark_failed(flow_id, "授权码已失效，请重新发起网页登录。");
            }
            let data = &v["data"];
            let access = data["access_token"].as_str().unwrap_or("").trim().to_string();
            let refresh = data["refresh_token"].as_str().unwrap_or("").trim().to_string();
            if access.is_empty() {
                let msg = v["message"].as_str().unwrap_or("换取凭证失败");
                return waiting(format!("换取登录态失败：{msg}"));
            }
            let mut account = String::new();
            let mut uid = String::new();
            let mut office = String::new();
            if let Ok(u) = get_json(
                &format!("{RACCOON_SITE}/api/web/auth/v1/user_info"),
                &[
                    ("Accept", "application/json"),
                    ("Authorization", &format!("Bearer {access}")),
                    ("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131 Safari/537.36"),
                ],
            ) {
                let d = &u["data"];
                uid = d["id"]
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| d["id"].as_i64().map(|n| n.to_string()))
                    .unwrap_or_default();
                let name = d["name"].as_str().unwrap_or("").trim().to_string();
                let phone = d["phone"].as_str().unwrap_or("").trim().to_string();
                office = d["office_identity"].as_str().unwrap_or("").trim().to_string();
                account = raccoon_label(&name, &phone, &uid);
            }
            if uid.is_empty() {
                uid = jwt_payload(&access)
                    .and_then(|c| c["sub"].as_str().map(|s| s.to_string()))
                    .unwrap_or_default();
            }
            if uid.is_empty() {
                return mark_failed(flow_id, "小浣熊登录成功但认不出账号 ID，请重新登录一次。");
            }
            if account.is_empty() {
                account = raccoon_label("", "", &uid);
            }
            let mut obj = json!({
                "access_token": access,
                "office_identity": if office.is_empty() { "personal".to_string() } else { office },
            });
            if !refresh.is_empty() {
                obj["refresh_token"] = json!(refresh);
            }
            let bytes = serde_json::to_vec_pretty(&obj).unwrap_or_default();
            let quota = quota_of("raccoon", &bytes, "agent/config/auth.json").map(|q| quota_json(&q));
            mark_done(flow_id, account, uid, "agent/config/auth.json".into(), bytes, quota)
        }
    }
}

fn raccoon_label(name: &str, phone: &str, uid: &str) -> String {
    let masked = mask_phone(phone);
    if !name.is_empty() && !masked.is_empty() {
        return format!("{name}〈{masked}〉");
    }
    if !name.is_empty() {
        return name.to_string();
    }
    format!("小浣熊账号 …{}", tail(uid, 6))
}

fn mask_phone(raw: &str) -> String {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 11 {
        return String::new();
    }
    format!("{}****{}", &digits[..3], &digits[digits.len() - 4..])
}

/* ---------------- 妙手 CatPaw ---------------- */

fn poll_catpaw(flow_id: &str) -> Value {
    let sid = {
        let g = flows();
        match g.as_ref().filter(|f| f.id == flow_id) {
            Some(f) => f.oauth_state.clone(),
            None => return cancelled(),
        }
    };
    let v = match get_json(
        &format!("{CATPAW_PASSPORT}/api/gateway/passport/poll-token?sid={sid}"),
        &[("Accept", "application/json"), ("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131 Safari/537.36")],
    ) {
        Ok(v) => v,
        Err(_) => return waiting("正在等妙手登录结果…"),
    };
    let token = match &v["data"] {
        Value::String(s) => s.trim().to_string(),
        _ => String::new(),
    };
    if token.is_empty() {
        return waiting("在浏览器里完成妙手登录，登录成功后会自动继续。");
    }
    let mut uid = String::new();
    let mut name = String::new();
    if let Ok(u) = get_json(
        &format!("{CATPAW_PASSPORT}/api/gateway/passport/current-user"),
        &[("Accept", "application/json"), ("X-Auth-Token", &token)],
    ) {
        let d = &u["data"];
        uid = d["userId"]
            .as_str()
            .map(str::to_string)
            .or_else(|| d["userId"].as_i64().map(|n| n.to_string()))
            .unwrap_or_default();
        name = d["userName"].as_str().unwrap_or("").trim().to_string();
    }
    if uid.is_empty() {
        return mark_failed(flow_id, "妙手登录成功但没拿到账号 ID，请重试一次。");
    }
    if name.is_empty() {
        name = format!("妙手 …{}", tail(&uid, 6));
    }
    let now_ms = chrono::Utc::now().timestamp_millis();
    let obj = json!({
        "auth": { "loginType": "passport", "accessToken": token, "tokenType": "Bearer" },
        "account": { "uid": uid, "loginName": name, "name": name, "entId": "" },
        "scopeSuffix": format!("-{uid}"),
        "updatedAt": now_ms,
    });
    let bytes = serde_json::to_vec_pretty(&obj).unwrap_or_default();
    let quota = quota_of("catpaw", &bytes, "auth.json").map(|q| quota_json(&q));
    mark_done(flow_id, name, uid, "auth.json".into(), bytes, quota)
}

/* ---------------- WorkBuddy / WorkBuddy AI ---------------- */

fn workbuddy_ua(app: &str) -> String {
    if app == "workbuddy-intl" {
        "WorkBuddy/5.12.4".into()
    } else {
        "WorkBuddy/5.13.1".into()
    }
}

fn poll_workbuddy(flow_id: &str) -> Value {
    let (app, state, site) = {
        let g = flows();
        match g.as_ref().filter(|f| f.id == flow_id) {
            Some(f) => (f.app.clone(), f.oauth_state.clone(), f.site.to_string()),
            None => return cancelled(),
        }
    };
    let ua = workbuddy_ua(&app);
    let tv = match get_json(
        &format!("{site}/v2/plugin/auth/token?state={state}"),
        &[
            ("Accept", "application/json"),
            ("User-Agent", &ua),
            ("X-No-Authorization", "true"),
        ],
    ) {
        Ok(v) => v,
        Err(_) => return waiting("正在等 WorkBuddy 登录结果…"),
    };
    let code = tv["code"].as_i64().unwrap_or(0);
    if code == 11217 {
        return waiting("在浏览器里完成 WorkBuddy 登录，登录成功后会自动继续。");
    }
    let data = &tv["data"];
    let access = data["accessToken"].as_str().unwrap_or("").trim().to_string();
    if code != 0 || access.is_empty() {
        let msg = tv["msg"].as_str().unwrap_or("登录尚未完成");
        if code == 0 {
            return waiting("正在等 WorkBuddy 登录结果…");
        }
        return waiting(format!("WorkBuddy 登录：{msg}"));
    }
    let domain = {
        let d = data["domain"].as_str().unwrap_or("").trim();
        if d.is_empty() {
            if app == "workbuddy-intl" { "www.workbuddy.ai".to_string() } else { "www.workbuddy.cn".to_string() }
        } else {
            d.to_string()
        }
    };
    let who = get_json(
        &format!("{site}/v2/plugin/login/account?state={state}"),
        &[
            ("Accept", "application/json"),
            ("Authorization", &format!("Bearer {access}")),
            ("X-Domain", &domain),
            ("X-No-User-Id", "true"),
            ("X-No-Enterprise-Id", "true"),
            ("User-Agent", &ua),
        ],
    )
    .map(|v| v["data"].clone())
    .unwrap_or(Value::Null);
    let uid = who["uid"].as_str().unwrap_or("").trim().to_string();
    if uid.is_empty() {
        return mark_failed(flow_id, "WorkBuddy 登录成功但没拿到账号 uid，请重试一次。");
    }
    let nickname = who["nickname"]
        .as_str()
        .or(who["phoneNumber"].as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let key = match workbuddy_key() {
        Ok(k) => k,
        Err(e) => return mark_failed(flow_id, &e),
    };
    let bytes = match workbuddy_info(&key, data, &uid, &nickname, &domain) {
        Ok(b) => b,
        Err(e) => return mark_failed(flow_id, &e),
    };
    let account = if nickname.is_empty() {
        format!("WorkBuddy …{}", tail(&uid, 6))
    } else {
        nickname
    };
    let leaf = if app == "workbuddy-intl" { "workbuddy-desktop-ai.info" } else { "workbuddy-desktop.info" };
    let entry = crate::registry::auth_pack_files(&app)
        .first()
        .copied()
        .unwrap_or(leaf);
    let quota = quota_of(&app, &bytes, leaf).map(|q| quota_json(&q));
    mark_done(flow_id, account, uid, entry.into(), bytes, quota)
}

/// WorkBuddy 登录态里的 accessToken / refreshToken / nickname 都是 `$wbEncrypted` 信封，
/// 密钥来自保管箱（wbproxy 的 at_rest_secret）。没有就先从本机客户端导入一次。
fn workbuddy_key() -> Result<[u8; 32], String> {
    if let Some(k) = crate::wbproxy::at_rest_key() {
        return Ok(k);
    }
    crate::wbproxy::ensure_local_secret().map_err(|e| format!("没有 WorkBuddy 解密密钥：{e}"))?;
    crate::wbproxy::at_rest_key().ok_or_else(|| "没有 WorkBuddy 解密密钥：先在设置里导入一次密钥".into())
}

fn workbuddy_info(
    key: &[u8; 32],
    token: &Value,
    uid: &str,
    nickname: &str,
    domain: &str,
) -> Result<Vec<u8>, String> {
    let access = token["accessToken"].as_str().unwrap_or("").trim();
    if access.is_empty() {
        return Err("登录成功但没有 accessToken".into());
    }
    let refresh = token["refreshToken"].as_str().unwrap_or("").trim();
    let now_ms = chrono::Utc::now().timestamp_millis();
    let expires_in = token["expiresIn"].as_i64().unwrap_or(0);
    let refresh_expires_in = token["refreshExpiresIn"].as_i64().unwrap_or(0);
    let expires_at = match token["expiresAt"].as_i64().unwrap_or(0) {
        0 if expires_in > 0 => now_ms + expires_in * 1000,
        v => v,
    };
    let refresh_expires_at = match token["refreshExpiresAt"].as_i64().unwrap_or(0) {
        0 if refresh_expires_in > 0 => now_ms + refresh_expires_in * 1000,
        v => v,
    };
    let sealed_access = crate::wbproxy::seal_field(key, access.as_bytes())?;
    let sealed_refresh = if refresh.is_empty() {
        Value::Null
    } else {
        crate::wbproxy::seal_field(key, refresh.as_bytes())?
    };
    let sealed_nick = if nickname.is_empty() {
        Value::Null
    } else {
        crate::wbproxy::seal_field(key, nickname.as_bytes())?
    };
    let account = json!({
        "uid": uid,
        "nickname": sealed_nick,
        "uin": "",
        "type": "personal",
        "lastLogin": true,
        "isCreator": false,
        "isAdmin": false,
        "pluginEnabled": true,
    });
    let obj = json!({
        "auth": {
            "accessToken": sealed_access,
            "expiresIn": expires_in,
            "refreshExpiresIn": refresh_expires_in,
            "refreshToken": sealed_refresh,
            "tokenType": token["tokenType"].as_str().unwrap_or("Bearer"),
            "sessionState": uuid_hex().unwrap_or_default(),
            "domain": domain,
            "lastRefreshTime": now_ms,
            "expiresAt": expires_at,
            "refreshExpiresAt": refresh_expires_at,
        },
        "account": account.clone(),
        "accounts": [account.clone()],
        "allAccounts": [account],
    });
    serde_json::to_vec_pretty(&obj).map_err(|e| format!("序列化登录态失败：{e}"))
}

/* ---------------- 公共工具 ---------------- */

fn window_label(flow_id: &str) -> Option<String> {
    let g = flows();
    let f = g.as_ref().filter(|f| f.id == flow_id)?;
    if f.status != "waiting" {
        return None;
    }
    f.label.clone()
}

fn tail(s: &str, n: usize) -> String {
    s.chars().rev().take(n).collect::<Vec<_>>().into_iter().rev().collect()
}

fn pct(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(*b as char),
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn unescape(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => match u8::from_str_radix(&s[i + 1..i + 3], 16) {
                Ok(v) => {
                    out.push(v);
                    i += 3;
                }
                Err(_) => {
                    out.push(bytes[i]);
                    i += 1;
                }
            },
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn param(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        (unescape(k) == key).then(|| unescape(v))
    })
}

fn page(title: &str, text: &str) -> String {
    format!(
        "<!doctype html><meta charset=\"utf-8\"><title>{title}</title>\
         <style>body{{font:15px/1.6 system-ui,sans-serif;margin:0;display:grid;\
         place-items:center;min-height:100vh;background:#f6f6f4;color:#222}}\
         main{{max-width:420px;padding:24px}}h1{{font-size:20px;margin:0 0 8px}}\
         p{{margin:0;opacity:.75}}</style><main><h1>{title}</h1><p>{text}</p></main>"
    )
}

fn uuid_hex() -> Result<String, String> {
    let h = crate::remote::random_hex(16)?;
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    ))
}

fn get_json(url: &str, headers: &[(&str, &str)]) -> Result<Value, String> {
    let mut req = crate::httpclient::get(url, Duration::from_secs(20));
    for (k, v) in headers {
        req = req.set(k, v);
    }
    match req.call() {
        Ok(r) => r.into_json::<Value>().map_err(|e| format!("返回不是 JSON：{e}")),
        Err(ureq::Error::Status(code, r)) => {
            let body = r.into_string().unwrap_or_default();
            Err(format!("HTTP {code}：{}", body.chars().take(160).collect::<String>()))
        }
        Err(e) => Err(format!("请求失败：{e}")),
    }
}

fn post_json(url: &str, headers: &[(&str, &str)], body: &Value) -> Result<Value, String> {
    let mut req = crate::httpclient::post(url, Duration::from_secs(20));
    for (k, v) in headers {
        req = req.set(k, v);
    }
    match req.send_json(body.clone()) {
        Ok(r) => r.into_json::<Value>().map_err(|e| format!("返回不是 JSON：{e}")),
        Err(ureq::Error::Status(code, r)) => {
            let body = r.into_string().unwrap_or_default();
            Err(format!("HTTP {code}：{}", body.chars().take(160).collect::<String>()))
        }
        Err(e) => Err(format!("请求失败：{e}")),
    }
}

/// 用刚拿到的登录文件读额度：铺成临时档案目录（文件放在该放的位置），交给 agenthub
/// 的对应 store（与卡片「刷新额度」同一条口径），读完就删临时目录。
fn quota_of(app: &str, bytes: &[u8], file: &str) -> Option<crate::local_quota::Quota> {
    let dir = std::env::temp_dir().join(format!("cockpit-bl-{app}-{}", crate::remote::random_hex(8).ok()?));
    let target = dir.join(file);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).ok()?;
    }
    std::fs::write(&target, bytes).ok()?;
    // WorkBuddy 系的 agenthub 只认 --auth-file（指向 .info 文件本身），其余按档案目录读
    let arg = if app.starts_with("workbuddy") {
        target.to_string_lossy().into_owned()
    } else {
        dir.to_string_lossy().into_owned()
    };
    let out = crate::local_quota::fetch(app, Some(arg.as_str())).ok();
    let _ = std::fs::remove_dir_all(&dir);
    out
}

fn quota_json(q: &crate::local_quota::Quota) -> Value {
    json!({
        "left": q.left,
        "total": q.total,
        "used": q.used,
        "expires_on": q.expires_on,
        "plan_name": q.plan_name,
        "user_type": q.user_type,
        "unit": q.unit,
        "portions": q.portions,
        "groups": q.groups,
        "source": q.source,
        "live_error": q.live_error,
        "account_only": q.is_account_only(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie(name: &str, value: &str, domain: &str, expires: f64) -> WindowCookie {
        WindowCookie {
            name: name.into(),
            value: value.into(),
            domain: domain.into(),
            path: "/".into(),
            expires,
            http_only: true,
            secure: true,
        }
    }

    #[test]
    fn jar_matches_the_client_shape_and_keeps_bohrium_cookies_only() {
        let token = "a.eyJpZGVudGl0eSI6eyJ1c2VySWQiOiJ1LTEifX0.c";
        let list = vec![
            cookie("brmToken", token, ".bohrium.com", 1_800_000_000.0),
            cookie("sessionId", "s1", "www.bohrium.com", -1.0),
            cookie("acw_tc", "x", "platform-gateway.dp.tech", 1_800_000_000.0),
        ];
        let jar = build_bohrium_jar(&list).expect("jar");
        let rows: Value = serde_json::from_slice(&jar).unwrap();
        let rows = rows.as_array().unwrap();
        assert_eq!(rows.len(), 2, "别的域的 cookie 不该进罐子");
        assert_eq!(rows[0]["domain"], json!({"Suffix": "bohrium.com"}));
        assert_eq!(rows[0]["path"], json!(["/", true]));
        assert_eq!(rows[0]["expires"]["AtUtc"], json!("2027-01-15T08:00:00Z"));
        assert_eq!(rows[1]["domain"], json!({"HostOnly": "www.bohrium.com"}));
        assert!(rows[1].get("expires").is_none(), "会话 cookie 不编到期时间");
        let (_, uid) = crate::authpack::bohrium_cookie_identity(&jar).expect("identity");
        assert_eq!(uid, "u-1");
    }

    #[test]
    fn token_pick_prefers_brmtoken_and_decodes_uid() {
        let token = "a.eyJpZGVudGl0eSI6eyJ1c2VySWQiOjEyMzQ1Nn19.c";
        let list = vec![
            cookie("sso-brmToken", "x.eyJpZGVudGl0eSI6eyJ1c2VySWQiOiJvdGhlciJ9fQ.y", ".bohrium.com", 0.0),
            cookie("brmToken", token, ".bohrium.com", 0.0),
        ];
        let picked = find_token(&list).unwrap();
        assert_eq!(jwt_uid(&picked).as_deref(), Some("123456"));
        assert!(find_token(&[cookie("acw_tc", "1.2.3", ".bohrium.com", 0.0)]).is_none());
    }

    #[test]
    fn only_wired_products_claim_browser_login() {
        for app in ["bohrium", "raccoon", "catpaw", "workbuddy", "workbuddy-intl", "astudio"] {
            assert!(supports(app), "{app} 应接通浏览器登录");
        }
        assert!(!supports("qoder-cn"), "Qoder 系走 qoder_account，不归这里");
        assert!(!supports("minimax"), "MiniMax 尚未接通");
        assert!(is_action("browser_login_status"));
        assert!(!is_action("trae_oauth_start"));
    }

    #[test]
    fn workbuddy_info_round_trips_through_its_own_decoder() {
        // 用一份固定的 32 字节密钥把 accessToken 封进去，再用 decrypt_field 解回来：
        // 证明 seal_field 与客户端/agenthub 的解密口径一致（AAD、keyId、tag 都对）。
        let key = [7u8; 32];
        let token = json!({
            "accessToken": "tok-abc",
            "refreshToken": "ref-def",
            "domain": "www.workbuddy.cn",
            "tokenType": "Bearer",
            "expiresAt": 1_900_000_000_000i64,
            "refreshExpiresAt": 1_900_100_000_000i64,
        });
        let bytes = workbuddy_info(&key, &token, "uid-1", "小明", "www.workbuddy.cn").unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["account"]["uid"], json!("uid-1"));
        let got = crate::wbproxy::decrypt_field(&key, &v["auth"]["accessToken"]).unwrap();
        assert_eq!(got, "tok-abc");
        assert_eq!(crate::wbproxy::decrypt_field(&key, &v["account"]["nickname"]).unwrap(), "小明");
        // 另一把密钥必须解不开（证明 keyId/AAD 绑着密钥）
        let other = [9u8; 32];
        assert!(crate::wbproxy::decrypt_field(&other, &v["auth"]["accessToken"]).is_err());
    }

    #[test]
    fn raccoon_label_masks_the_phone_and_never_returns_empty() {
        assert_eq!(raccoon_label("RaccoonMadison", "13273276609", "7901500"), "RaccoonMadison〈132****6609〉");
        assert_eq!(raccoon_label("", "", "7901500"), "小浣熊账号 …901500");
    }
}
