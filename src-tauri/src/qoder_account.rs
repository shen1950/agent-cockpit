//! Qoder quota credentials belong to an account card, independently of the desktop client.
use crate::{commands::cmd_guard, registry as reg, secrets, webquota};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

pub fn supports(app: &str) -> bool {
    matches!(app, "qoder" | "qoder-cn")
}

fn site(app: &str) -> Result<(&'static str, &'static str, &'static str), String> {
    match app {
        "qoder" => Ok((
            "https://qoder.com",
            "https://openapi.qoder.sh",
            "732aef47-9cf2-46a2-95fe-4cebb5d0d1fa",
        )),
        "qoder-cn" => Ok((
            "https://qoder.cn",
            "https://openapi.qoder.com.cn",
            "e883ade2-e6e3-4d6d-adf7-f92ceff5fdcb",
        )),
        _ => Err("此产品不支持 Qoder 授权".into()),
    }
}
fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("").trim()
}
fn error(msg: impl Into<String>) -> Value {
    json!({"ok":false,"msg":msg.into()})
}
fn login() -> Value {
    json!({"ok":false,"need_login":true,"msg":"请在默认浏览器中授权这张卡的 Qoder 账号。"})
}

fn check_uid(cards: &[Value], name: &str, expected: &str, uid: &str) -> Result<(), String> {
    if uid.is_empty() {
        return Err("Qoder 没有返回账号 ID，已保留原绑定和额度。".into());
    }
    if !expected.is_empty() && expected != uid {
        return Err("授权的账号与这张卡不同，请在浏览器里重新选择这张卡的账号。".into());
    }
    if let Some(other) = cards
        .iter()
        .find(|c| s(c, "name") != name && s(c, "quota_user_id") == uid)
    {
        return Err(format!(
            "这个账号已绑定「{}」，请检查两张卡的绑定。",
            s(other, "name")
        ));
    }
    Ok(())
}

pub fn validate_pack(app: &str, name: &str, uid: &str) -> Result<(), String> {
    let card = reg::find_instance(app, name).ok_or("账号卡不存在")?;
    check_uid(
        &reg::load_instances(app),
        name,
        s(&card, "quota_user_id"),
        uid,
    )
}

fn validate_candidate(app: &str, name: &str, expected: &str, uid: &str) -> Result<(), String> {
    let cards = reg::load_instances(app);
    check_uid(&cards, name, expected, uid)?;
    for card in &cards {
        let other = s(card, "name");
        let pack = crate::authpack::pack_uid(app, other);
        if other == name && !pack.is_empty() && pack != uid {
            return Err("授权账号与这张卡的客户端登录包不一致，请核对目标卡。".into());
        }
        if other != name && !pack.is_empty() && pack == uid {
            return Err(format!("这个账号的客户端登录包已属于「{other}」。"));
        }
    }
    Ok(())
}

// created is retained on rename; check the name, root and previous binding as well.
// Legacy cards without a creation stamp get a persistent identifier on explicit login.
#[derive(Clone, PartialEq)]
struct Target {
    app: String,
    root: std::path::PathBuf,
    name: String,
    created: Value,
    key: String,
    uid: String,
    draft: String,
}
impl Target {
    fn new(app: &str, name: &str, card: &Value, draft: &str) -> Self {
        Self {
            app: app.into(),
            root: reg::base_dir(),
            name: name.into(),
            created: card["created"].clone(),
            key: s(card, "qoder_card_id").into(),
            uid: s(card, "quota_user_id").into(),
            draft: draft.into(),
        }
    }
    fn current(&self) -> Result<Value, String> {
        if self.root != reg::base_dir() {
            return Err("数据目录已切换，请重新授权".into());
        }
        let card = reg::find_instance(&self.app, &self.name).ok_or("账号卡已改名或删除")?;
        if self != &Self::new(&self.app, &self.name, &card, "") {
            return Err("账号卡已变更，请重新操作".into());
        }
        Ok(card)
    }
}
#[derive(Clone)]
struct Flow {
    target: Target,
    verifier: String,
    expires: Instant,
    repair: bool,
    grant: Option<Value>,
    issued: Option<Value>,
}
fn flows() -> std::sync::MutexGuard<'static, HashMap<String, Flow>> {
    static FLOWS: OnceLock<Mutex<HashMap<String, Flow>>> = OnceLock::new();
    let mut map = FLOWS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    map.retain(|_, f| f.expires > Instant::now());
    map
}
fn uuid() -> Result<String, String> {
    let id = crate::remote::random_hex(16)?.to_ascii_lowercase();
    Ok(format!(
        "{}-{}-4{}-a{}-{}",
        &id[..8],
        &id[8..12],
        &id[13..16],
        &id[17..20],
        &id[20..]
    ))
}
fn start(app: &str, name: &str, draft: &str, repair: bool) -> Result<Value, String> {
    let (web, _, client) = site(app)?;
    if !secrets::available() {
        return Err("请先解锁凭据保管箱".into());
    }
    let _guard = cmd_guard();
    let target = if name.is_empty() {
        if draft.is_empty() || draft.len() > 100 {
            return Err("建卡向导已失效".into());
        }
        Target::new(app, "", &Value::Null, draft)
    } else {
        let mut card = reg::find_instance(app, name).ok_or("账号卡不存在")?;
        if repair
            && !reg::load_instances(app).iter().any(|c| {
                s(c, "name") != name
                    && !s(&card, "quota_user_id").is_empty()
                    && s(c, "quota_user_id") == s(&card, "quota_user_id")
            })
        {
            return Err("此卡没有重复绑定，请使用普通授权。".into());
        }
        if card["created"].is_null() && s(&card, "qoder_card_id").is_empty() {
            card["created"] = json!(chrono::Utc::now().timestamp_micros() as f64 / 1000000.);
            reg::save_instance_checked(app, &card)?;
        }
        Target::new(app, name, &card, "")
    };
    let verifier = crate::remote::random_hex(48)?;
    let challenge = secrets::b64_encode(&crate::wbproxy::sha256(verifier.as_bytes()))
        .trim_end_matches('=')
        .replace('+', "-")
        .replace('/', "_");
    let nonce = uuid()?;
    let url=format!("{web}/device/selectAccounts?challenge={challenge}&challenge_method=S256&nonce={nonce}&machine_id={}&client_id={client}",uuid()?);
    let mut sessions = flows();
    sessions.retain(|_, f| f.target != target);
    crate::antigravity::open_browser(&url)?;
    sessions.insert(
        nonce.clone(),
        Flow {
            target,
            verifier,
            expires: Instant::now() + Duration::from_secs(300),
            repair,
            grant: None,
            issued: None,
        },
    );
    Ok(json!({"ok":true,"request":nonce,"msg":"请在默认浏览器中选择并授权账号。"}))
}
fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(8))
            .timeout(Duration::from_secs(15))
            .build()
    })
}
fn api(url: &str) -> ureq::Request {
    agent()
        .get(url)
        .set("Accept", "application/json")
        .set("User-Agent", "Qoder")
}
fn decode(r: ureq::Response) -> Result<Value, String> {
    r.into_json()
        .map_err(|_| "Qoder 返回了无法解析的响应".into())
}
fn http_error(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(n, _) => format!("Qoder 服务返回 HTTP {n}"),
        _ => "无法连接 Qoder 服务，请重试。".into(),
    }
}
fn transient(e: &ureq::Error) -> bool {
    matches!(
        e,
        ureq::Error::Transport(_) | ureq::Error::Status(429 | 500..=599, _)
    )
}
fn user_info(host: &str, token: &str) -> Result<Value, ureq::Error> {
    let r = api(&format!("{host}/api/v1/userinfo"))
        .set("Authorization", &format!("Bearer {token}"))
        .call()?;
    Ok(r.into_json().unwrap_or(Value::Null))
}
fn confirmed_uid(user: &Value, issued: &Value) -> Result<String, String> {
    fn id(v: &Value) -> Option<String> {
        match v {
            Value::String(x) if !x.trim().is_empty() => Some(x.trim().into()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }
    }
    if !user.is_object() {
        return Err("Qoder 未返回身份信息".into());
    }
    let me = ["id", "user_id", "uid"].iter().find_map(|k| id(&user[k]));
    let token_uid = id(&issued["user_id"]);
    if me.is_some() && token_uid.is_some() && me != token_uid {
        return Err("Qoder 返回了不一致的账号身份".into());
    }
    me.or(token_uid).ok_or_else(|| "Qoder 未确认账号 ID".into())
}
fn poll(app: &str, id: &str) -> Result<Value, String> {
    let flow = flows()
        .get(id)
        .filter(|f| f.target.app == app)
        .cloned()
        .ok_or("授权已取消或过期")?;
    if let Some(g) = flow.grant {
        return Ok(json!({"ok":true,"account":g["account"],"user_id":g["uid"]}));
    }
    let (_, host, _) = site(app)?;
    let pending = || Ok(json!({"ok":true,"pending":true}));
    let dt = if let Some(dt) = flow.issued {
        dt
    } else {
        let response = api(&format!("{host}/api/v1/deviceToken/poll"))
            .query("nonce", id)
            .query("verifier", &flow.verifier)
            .query("challenge_method", "S256")
            .call();
        let data = match response {
            Ok(r) if matches!(r.status(), 202 | 204) => return pending(),
            Ok(r) => decode(r)?,
            Err(ureq::Error::Status(404, _)) => return pending(),
            Err(e) if transient(&e) => return pending(),
            Err(e) => return Err(http_error(e)),
        };
        if s(&data, "token").is_empty() {
            return pending();
        }
        flows().get_mut(id).ok_or("授权已取消")?.issued = Some(data.clone());
        data
    };
    let token = s(&dt, "token");
    let user = match user_info(host, token) {
        Ok(u) => u,
        Err(e) if transient(&e) => return pending(),
        Err(e) => return Err(http_error(e)),
    };
    let uid = confirmed_uid(&user, &dt)?;
    let account = user["name"]
        .as_str()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or(&uid);
    let grant =
        json!({"token":token,"refresh_token":dt["refresh_token"],"uid":uid,"account":account});
    let mut sessions = flows();
    let live = sessions.get_mut(id).ok_or("授权已取消或过期")?;
    let expected = if live.repair { "" } else { &live.target.uid };
    validate_candidate(app, &live.target.name, expected, &uid)?;
    live.grant = Some(grant);
    Ok(json!({"ok":true,"user_id":uid,"account":account}))
}
fn access_key(app: &str, key: &str) -> String {
    format!("qoder-device/{app}/{key}")
}
pub fn discard_secret(app: &str, id: &str) -> Result<(), String> {
    if id.is_empty() {
        return Ok(());
    }
    secrets::remove(&access_key(app, id));
    secrets::flush()
}
fn save_secret(app: &str, id: &str, g: &Value) -> Result<(), String> {
    let key = access_key(app, id);
    let previous = secrets::get(&key);
    if !secrets::put(&key, &g.to_string()) {
        return Err("请先解锁凭据保管箱".into());
    }
    if let Err(e) = secrets::flush() {
        if let Some(old) = previous {
            secrets::put(&key, &old);
        } else {
            secrets::remove(&key);
        }
        return Err(e);
    }
    Ok(())
}
// Called under CMD_LOCK, including draft validation immediately before creating a card.
fn verified(app: &str, id: &str, name: &str, draft: &str) -> Result<(Flow, Value), String> {
    let f = flows().get(id).cloned().ok_or("授权已过期，请重新登录")?;
    if f.target.app != app
        || f.target.root != reg::base_dir()
        || f.target.name != name
        || f.target.draft != draft
    {
        return Err("这次授权不属于当前账号卡".into());
    }
    let g = f.grant.clone().ok_or("请先完成浏览器授权")?;
    validate_candidate(
        app,
        name,
        if f.repair { "" } else { &f.target.uid },
        s(&g, "uid"),
    )?;
    Ok((f, g))
}
pub fn validate_draft(app: &str, p: &Value) -> Result<(), String> {
    if [
        "quota_user_id",
        "quota_account",
        "quota_source",
        "quota_groups",
        "credits_left",
        "credits_total",
        "credits",
    ]
    .iter()
    .any(|k| !p[k].is_null())
    {
        return Err("新卡的账号与额度需要由这次浏览器授权确认".into());
    }
    if !s(p, "qoder_request").is_empty() {
        verified(app, s(p, "qoder_request"), "", s(p, "qoder_draft"))?;
    }
    Ok(())
}
fn attach(app: &str, meta: &mut Value, id: &str, g: &Value) -> Result<(), String> {
    let old = s(meta, "quota_user_id").to_owned();
    if !old.is_empty() && old != s(g, "uid") {
        let obj = meta.as_object_mut().ok_or("账号卡无效")?;
        obj.retain(|k, _| {
            matches!(
                k.as_str(),
                "quota_url" | "quota_path" | "quota_adapter" | "quota_headers"
            ) || !k.starts_with("quota_")
                && !matches!(
                    k.as_str(),
                    "credits" | "credits_left" | "credits_total" | "expires_on"
                )
        });
        meta["quota_web_slot"] = json!(id);
    }
    save_secret(app, id, g)?;
    meta["qoder_card_id"] = json!(id);
    meta["quota_user_id"] = g["uid"].clone();
    meta["quota_account"] = g["account"].clone();
    Ok(())
}
pub fn attach_draft(app: &str, p: &Value, meta: &mut Value) -> Result<(), String> {
    let id = s(p, "qoder_request");
    if id.is_empty() {
        return Ok(());
    }
    let (_, g) = verified(app, id, "", s(p, "qoder_draft"))?;
    attach(app, meta, id, &g)
}
pub fn forget(id: &str) {
    flows().remove(id);
}
fn finish(app: &str, name: &str, id: &str) -> Result<Value, String> {
    let _guard = cmd_guard();
    let (f, g) = verified(app, id, name, "")?;
    let mut meta = f.target.current()?;
    attach(app, &mut meta, id, &g)?;
    if let Err(e) = reg::save_instance_checked(app, &meta) {
        discard_secret(app, id)?;
        return Err(e);
    }
    forget(id);
    if !f.target.key.is_empty() && f.target.key != id {
        secrets::remove(&access_key(app, &f.target.key));
        secrets::flush()?;
    }
    Ok(json!({"ok":true,"msg":"账号授权已保存"}))
}
pub fn action(act: &str, app: &str, name: &str, p: &Value) -> Option<Value> {
    if !supports(app) {
        return None;
    }
    let id = s(p, "request");
    let r = match act {
        "qoder_auth_start" => start(app, name, s(p, "draft"), p["repair"] == true),
        "qoder_auth_poll" => poll(app, id),
        "qoder_auth_cancel" => {
            let _g = cmd_guard();
            forget(id);
            Ok(json!({"ok":true}))
        }
        "qoder_auth_finish" => finish(app, name, id),
        _ => return None,
    };
    Some(r.unwrap_or_else(error))
}

fn totals(env: &Value) -> Result<(f64, f64), String> {
    if env["displayMode"] != "qoder" {
        return Err("此账号的接口没有个人积分汇总".into());
    }
    let u = &env["qoderUsage"];
    let mut total = 0.;
    let mut left = 0.;
    let mut seen = false;
    for (key, alias) in [
        ("userQuota", "user_quota"),
        ("addOnQuota", "add_on_quota"),
        ("orgResourcePackage", "org_resource_package"),
    ] {
        let Some(p) = u.get(key).or_else(|| u.get(alias)).filter(|v| !v.is_null()) else {
            continue;
        };
        let cap = p["total"]
            .as_f64()
            .or_else(|| p["cap"].as_f64())
            .ok_or("缺少积分上限")?;
        let rem = p["remaining"]
            .as_f64()
            .or_else(|| p["used"].as_f64().map(|used| cap - used))
            .or_else(|| (cap == 0.).then_some(0.))
            .ok_or("缺少剩余积分")?;
        if cap < 0. || rem < 0. || rem > cap {
            return Err("Qoder 返回的额度超出范围".into());
        }
        seen = true;
        total += cap;
        left += rem;
    }
    if !seen {
        return Err("Qoder 未返回可识别的积分池".into());
    }
    Ok((left, total))
}
fn usage(host: &str, token: &str) -> Result<ureq::Response, ureq::Error> {
    api(&format!("{host}/sash/api/v2/me/usage"))
        .set("Cosy-ClientType", "10")
        .set("Authorization", &format!("Bearer {token}"))
        .call()
}
fn read_summary(target: &Target) -> Result<Value, Value> {
    let (_, host, _) = site(&target.app).map_err(error)?;
    if !secrets::available() {
        return Err(error("请先解锁凭据保管箱"));
    }
    let raw = secrets::get(&access_key(&target.app, &target.key)).ok_or_else(login)?;
    let mut grant: Value = serde_json::from_str(&raw).map_err(|_| error("授权记录无法读取"))?;
    if s(&grant, "uid") != target.uid {
        return Err(error("保存的授权与卡片身份不符"));
    }
    let persist = |grant: &Value| {
        let _guard = cmd_guard();
        target.current().map_err(error)?;
        save_secret(&target.app, &target.key, grant).map_err(error)
    };
    // A rotation consumes the previous refresh token. Keep the new pair in the
    // vault until its identity can be checked, even if userinfo is temporarily down.
    let mut renewed = false;
    let env = loop {
        if let Some(pair) = grant.get("pending").cloned() {
            let token = s(&pair, "token");
            let user = match user_info(host, token) {
                Ok(v) => v,
                Err(ureq::Error::Status(401 | 403, _)) => return Err(login()),
                Err(e) => return Err(error(http_error(e))),
            };
            if confirmed_uid(&user, &pair).map_err(error)? != target.uid {
                return Err(error("续期账号与卡片不符，请重新授权"));
            }
            grant["token"] = pair["token"].clone();
            grant["refresh_token"] = pair["refresh_token"].clone();
            grant.as_object_mut().unwrap().remove("pending");
            persist(&grant)?;
            renewed = true;
        }
        match usage(host, s(&grant, "token")) {
            Ok(r) => break decode(r).map_err(error)?,
            Err(ureq::Error::Status(401, _))
                if !renewed && !s(&grant, "refresh_token").is_empty() => {}
            Err(ureq::Error::Status(401, _)) => return Err(login()),
            Err(e) => return Err(error(http_error(e))),
        }
        let response = agent()
            .post(&format!("{host}/api/v1/deviceToken/refresh"))
            .send_json(json!({"refresh_token":grant["refresh_token"]}));
        let pair = match response {
            Ok(r) => decode(r).map_err(error)?,
            Err(ureq::Error::Status(401 | 403, _)) => return Err(login()),
            Err(e) => return Err(error(http_error(e))),
        };
        let token = pair["token"]
            .as_str()
            .or(pair["device_token"].as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| error("Qoder 未返回新授权"))?;
        if s(&pair, "refresh_token").is_empty() {
            return Err(error("Qoder 未返回续期凭据"));
        }
        grant["pending"] =
            json!({"token":token,"refresh_token":pair["refresh_token"],"user_id":pair["user_id"]});
        persist(&grant)?;
    };
    let (left, total) = totals(&env).map_err(error)?;
    Ok(json!({"left":left,"total":total,"user_id":target.uid}))
}
struct Reading((String, String));
fn reading() -> std::sync::MutexGuard<'static, std::collections::HashSet<(String, String)>> {
    static SET: OnceLock<Mutex<std::collections::HashSet<(String, String)>>> = OnceLock::new();
    SET.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}
impl Drop for Reading {
    fn drop(&mut self) {
        reading().remove(&self.0);
    }
}
pub fn refresh(app: &str, meta: &Value, detail_only: bool) -> Value {
    refresh_with(app, meta, detail_only, webquota::fetch, read_summary)
}
fn refresh_with(
    app: &str,
    meta: &Value,
    detail_only: bool,
    fetch_web: impl FnOnce(&str, &Value) -> Value,
    fetch_summary: impl FnOnce(&Target) -> Result<Value, Value>,
) -> Value {
    let name = s(meta, "name");
    let target = Target::new(app, name, meta, "");
    if target.uid.is_empty() {
        return login();
    }
    let key = (app.to_owned(), name.to_owned());
    if !reading().insert(key.clone()) {
        return error("这张卡正在刷新额度");
    }
    let _reading = Reading(key);
    if let Err(e) = check_uid(&reg::load_instances(app), name, &target.uid, &target.uid) {
        return error(e);
    }
    let try_web = detail_only || (target.key.is_empty() && webquota::has_profile(app, meta));
    let mut detail = None;
    if try_web {
        let data = fetch_web(app, meta);
        if data["ok"] != true {
            return data;
        }
        if s(&data, "user_id") != target.uid {
            return json!({"ok":false,"need_login":!detail_only,"msg":"官网窗口的账号与卡片不同，请重新授权这张卡。"});
        }
        detail = Some(data);
    }
    let summary = if detail.is_none() {
        if target.key.is_empty() {
            return login();
        }
        match fetch_summary(&target) {
            Ok(x) => Some(x),
            Err(e) => return e,
        }
    } else {
        None
    };
    if let Some(data) = &summary {
        if s(data, "user_id") != target.uid {
            return error("汇总数据身份不符，保留原记录。");
        }
    }
    let _guard = cmd_guard();
    let mut latest = match target.current() {
        Ok(x) => x,
        Err(e) => return error(e),
    };
    if let Err(e) = check_uid(&reg::load_instances(app), name, &target.uid, &target.uid) {
        return error(e);
    }
    let msg = if let Some(data) = detail {
        latest = webquota::apply(&latest, &data);
        format!("已更新「{name}」的额度及官网逐包明细")
    } else if let Some(data) = summary {
        latest["credits_left"] = data["left"].clone();
        latest["credits_total"] = data["total"].clone();
        latest["quota_fetched_at"] = json!(chrono::Utc::now().timestamp());
        latest["quota_local"] = json!(true);
        latest["quota_source"] = json!("server");
        latest["quota_live_error"] = json!("");
        if latest["quota_detail_source"] == "web" {
            latest["expires_on"] = json!("");
        }
        latest["quota_detail_stale"] = json!(true);
        latest["quota_web_error"] = json!("逐包明细可在账号设置中补读");
        format!("已更新「{name}」的汇总额度，逐包明细保留上次结果。")
    } else {
        return error("没有取得额度");
    };
    match reg::save_instance_checked(app, &latest) {
        Ok(()) => json!({"ok":true,"msg":msg}),
        Err(e) => error(e),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    // Use a separate test process so changing the data root cannot redirect another test.
    #[test]
    fn two_card_refresh_preserves_identity_and_disk_state() {
        const CHILD: &str = "QODER_CARD_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let dir = tempfile::tempdir().unwrap();
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "qoder_account::tests::two_card_refresh_preserves_identity_and_disk_state",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("AGENT_COCKPIT_HOME", dir.path())
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{} {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            return;
        }
        let app = "qoder-cn";
        assert_eq!(
            reg::base_dir(),
            std::path::PathBuf::from(std::env::var_os("AGENT_COCKPIT_HOME").unwrap())
        );
        let a = json!({"name":"A","created":1,"quota_user_id":"a","qoder_card_id":"demo","credits_left":7,
            "credits":[{"left":7}],"quota_detail_source":"web","quota_detail_at":100,"expires_on":"2026-11-26"});
        let b = json!({"name":"B","created":2,"quota_user_id":"b","credits_left":55});
        for card in [&a, &b] {
            reg::save_instance_checked(app, card).unwrap();
        }
        let stored = |name: &str| reg::find_instance(app, name).unwrap();
        let initial = (stored("A"), stored("B"));
        for bad in [
            login(),
            error("network timeout"),
            json!({"ok":true,"user_id":"b"}),
            json!({"ok":true}),
        ] {
            let r = refresh_with(app, &a, true, |_, _| bad, |_| panic!("unexpected fallback"));
            assert_eq!(r["ok"], false);
            assert_eq!((stored("A"), stored("B")), initial);
        }
        let empty = json!({"name":"new","created":3});
        reg::save_instance_checked(app, &empty).unwrap();
        let r = refresh_with(app, &empty, false, |_, _| panic!(), |_| panic!());
        assert_eq!(r["need_login"], true);
        assert!(stored("new")["quota_user_id"].is_null());
        let r = refresh_with(
            app,
            &a,
            false,
            |_, _| panic!("device refresh opened WebView"),
            |_| Ok(json!({"user_id":"a","left":12,"total":20})),
        );
        let updated = stored("A");
        assert_eq!(r["ok"], true);
        assert_eq!(updated["credits_left"], 12);
        assert_eq!(updated["quota_user_id"], "a");
        assert_eq!(updated["credits"], a["credits"]);
        assert_eq!(updated["quota_detail_at"], 100);
        assert_eq!(updated["expires_on"], "");
        assert_eq!(stored("B"), initial.1);
        let mut duplicate = b.clone();
        duplicate["quota_user_id"] = json!("a");
        reg::save_instance_checked(app, &duplicate).unwrap();
        assert_eq!(
            refresh_with(app, &updated, false, |_, _| panic!(), |_| panic!())["ok"],
            false
        );
        assert_eq!(stored("A"), updated);
        reg::save_instance_checked(app, &b).unwrap();
        let r = refresh_with(
            app,
            &updated,
            false,
            |_, _| panic!(),
            |_| {
                let mut replacement = updated.clone();
                replacement["created"] = json!(999);
                replacement["credits_left"] = json!(77);
                reg::save_instance_checked(app, &replacement).unwrap();
                Ok(json!({"user_id":"a","left":0,"total":20}))
            },
        );
        assert_eq!(r["ok"], false);
        assert_eq!(stored("A")["credits_left"], 77);
    }
    #[test]
    fn renewed_token_identity_must_agree_with_issuer() {
        assert_eq!(
            confirmed_uid(&json!({"id":123}), &json!({"user_id":"123"})).unwrap(),
            "123"
        );
        assert!(confirmed_uid(&json!({"id":123}), &json!({"user_id":456})).is_err());
        assert!(confirmed_uid(&json!({}), &json!({})).is_err());
    }
    #[test]
    fn bindings_require_an_identified_unique_account() {
        let cards = [json!({"name":"B","quota_user_id":"b"})];
        assert!(check_uid(&cards, "A", "", "").is_err());
        assert!(check_uid(&cards, "A", "", "b").is_err());
        assert!(check_uid(&cards, "A", "a", "b").is_err());
        assert!(check_uid(&cards, "B", "b", "b").is_ok());
    }
    #[test]
    fn aggregates_never_invent_missing_or_partial_balances() {
        assert_eq!(totals(&json!({"displayMode":"qoder","qoderUsage":{"userQuota":{"total":0},"addOnQuota":{"total":2800,"used":283}}})).unwrap(),(2517.,2800.));
        assert!(
            totals(&json!({"displayMode":"qoder","qoderUsage":{"userQuota":{"total":10}}}))
                .is_err()
        );
        assert!(totals(&json!({"displayMode":"enterprise"})).is_err());
    }
}
