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

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("").trim()
}
fn error(msg: impl Into<String>) -> Value {
    json!({"ok":false,"msg":msg.into()})
}
fn login() -> Value {
    json!({"ok":false,"need_login":true,"msg":"请在这张卡的官网窗口登录 Qoder。"})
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
    slot: String,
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
            slot: s(card, "quota_web_slot").into(),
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
    window: Value,
    expires: Instant,
    repair: bool,
    grant: Option<Value>,
}
fn flows() -> std::sync::MutexGuard<'static, HashMap<String, Flow>> {
    static FLOWS: OnceLock<Mutex<HashMap<String, Flow>>> = OnceLock::new();
    let map = FLOWS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner());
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
    let expired: Vec<_> = flows()
        .iter()
        .filter(|(_, f)| f.expires <= Instant::now())
        .map(|(id, _)| id.clone())
        .collect();
    for old in expired {
        forget(&old);
    }
    let id = uuid()?;
    let mut window = if name.is_empty() {
        json!({})
    } else {
        target.current()?
    };
    if name.is_empty() || repair {
        let seed = json!([app, name, draft, target.created, target.uid, repair]).to_string();
        let digest = crate::wbproxy::sha256(seed.as_bytes());
        let suffix: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
        window["quota_web_slot"] = json!(format!("login-{suffix}"));
    } else {
        check_window(app, &window)?;
    }
    let window = json!({"name":name,"quota_account":s(&window,"quota_account"),"quota_web_host":s(&window,"quota_web_host"),"quota_web_slot":webquota::slot_of(&window)});
    let msg = webquota::open_login(app, &window)?;
    let mut sessions = flows();
    sessions.retain(|_, f| f.target != target);
    sessions.insert(
        id.clone(),
        Flow {
            target,
            window,
            expires: Instant::now() + Duration::from_secs(300),
            repair,
            grant: None,
        },
    );
    Ok(json!({"ok":true,"request":id,"msg":msg}))
}

fn check_window(app: &str, card: &Value) -> Result<(), String> {
    let slot = webquota::slot_of(card);
    if reg::load_instances(app).iter().any(|other| {
        s(other, "name") != s(card, "name") && webquota::slot_of(other).eq_ignore_ascii_case(&slot)
    }) {
        return Err("这张卡的官网会话目录与另一张卡重复，请先修复绑定。".into());
    }
    Ok(())
}

fn poll(app: &str, id: &str) -> Result<Value, String> {
    let f = flows()
        .get(id)
        .filter(|f| f.target.app == app)
        .cloned()
        .ok_or("登录已取消或超时")?;
    if f.expires <= Instant::now() {
        forget(id);
        return Err("官网登录已超时".into());
    }
    let data = match f.grant {
        Some(data) => data,
        None => {
            let data = webquota::qoder_login_result(app, &f.window);
            if data["need_login"] == true {
                return Ok(json!({"ok":true,"pending":true}));
            }
            if data["ok"] != true {
                return Err(s(&data, "msg").to_owned());
            }
            if let Err(msg) = validate_candidate(
                app,
                &f.target.name,
                if f.repair { "" } else { &f.target.uid },
                s(&data, "user_id"),
            ) {
                return Ok(json!({"ok":true,"pending":true,"msg":msg}));
            }
            flows().get_mut(id).ok_or("登录已取消")?.grant = Some(data.clone());
            data
        }
    };
    Ok(json!({"ok":true,"user_id":data["user_id"],"account":data["account"]}))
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
// Called under CMD_LOCK, including draft validation immediately before creating a card.
fn verified(app: &str, id: &str, name: &str, draft: &str) -> Result<(Flow, Value), String> {
    let f = flows().get(id).cloned().ok_or("授权已过期，请重新登录")?;
    if f.expires <= Instant::now() {
        return Err("请重新登录官网".into());
    }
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
        s(&g, "user_id"),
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
fn attach(meta: &mut Value, data: &Value) {
    *meta = webquota::apply(meta, data);
    meta["quota_web_host"] = data["host"].clone();
}
pub fn attach_draft(app: &str, p: &Value, meta: &mut Value) -> Result<(), String> {
    let id = s(p, "qoder_request");
    if id.is_empty() {
        return Ok(());
    }
    let (_, g) = verified(app, id, "", s(p, "qoder_draft"))?;
    attach(meta, &g);
    Ok(())
}
pub fn forget(id: &str) {
    let flow = flows().remove(id);
    if let Some(f) = flow {
        webquota::close_qoder_window(&f.target.app, &f.window);
    }
}
fn finish(app: &str, name: &str, id: &str) -> Result<Value, String> {
    let _guard = cmd_guard();
    let (f, g) = verified(app, id, name, "")?;
    let mut meta = f.target.current()?;
    if f.repair && !f.target.uid.is_empty() && f.target.uid != s(&g, "user_id") {
        if let Some(o) = meta.as_object_mut() {
            o.retain(|k, _| {
                matches!(
                    k.as_str(),
                    "quota_url" | "quota_path" | "quota_adapter" | "quota_headers"
                ) || (!k.starts_with("quota_")
                    && !matches!(
                        k.as_str(),
                        "credits" | "credits_left" | "credits_total" | "expires_on"
                    ))
            });
        }
    }
    attach(&mut meta, &g);
    reg::save_instance_checked(app, &meta)?;
    forget(id);
    Ok(json!({"ok":true,"msg":"账号授权已保存"}))
}
pub fn action(act: &str, app: &str, name: &str, p: &Value) -> Option<Value> {
    if !supports(app) {
        return None;
    }
    let id = s(p, "request");
    let r = match act {
        "web_login" => start(app, name, "", false),
        "web_session" => return Some(json!({"closed":true})),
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
pub fn refresh(app: &str, meta: &Value) -> Value {
    refresh_with(app, meta, |_| {
        let data = webquota::fetch(app, meta);
        if data["ok"] == true {
            Ok(data)
        } else {
            Err(data)
        }
    })
}
fn refresh_with(
    app: &str,
    meta: &Value,
    fetch_web: impl FnOnce(&Target) -> Result<Value, Value>,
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
    if let Err(e) = check_window(app, meta) {
        return error(e);
    }
    let data = match fetch_web(&target) {
        Ok(data) => data,
        Err(e) => return e,
    };
    if s(&data, "user_id") != target.uid {
        return json!({"ok":false,"need_login":true,"msg":"官网窗口登录的账号与这张卡不符，已保留原记录。"});
    }
    let _guard = cmd_guard();
    let mut latest = match target.current() {
        Ok(x) => x,
        Err(e) => return error(e),
    };
    if let Err(e) = check_uid(&reg::load_instances(app), name, &target.uid, &target.uid) {
        return error(e);
    }
    if let Err(e) = check_window(app, &latest) {
        return error(e);
    }
    attach(&mut latest, &data);
    let msg = format!("已更新「{name}」的官网逐包额度");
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
            let r = refresh_with(
                app,
                &a,
                |_| if bad["ok"] == true { Ok(bad) } else { Err(bad) },
            );
            assert_eq!(r["ok"], false);
            assert_eq!((stored("A"), stored("B")), initial);
        }
        let r = refresh_with(app, &b, |_| Err(login()));
        assert_eq!(r["need_login"], true);
        assert_eq!((stored("A"), stored("B")), initial);
        let empty = json!({"name":"new","created":3});
        reg::save_instance_checked(app, &empty).unwrap();
        let r = refresh_with(app, &empty, |_| panic!());
        assert_eq!(r["need_login"], true);
        assert!(stored("new")["quota_user_id"].is_null());
        let r = refresh_with(app, &a, |_| {
            Ok(
                json!({"user_id":"a","account":"A","slot":"a","left":12,"total":20,"groups":[],"portions":[{"left":12}]}),
            )
        });
        let updated = stored("A");
        assert_eq!(r["ok"], true);
        assert_eq!(updated["credits_left"], 12);
        assert_eq!(updated["quota_user_id"], "a");
        assert_eq!(updated["credits"][0]["left"], 12);
        assert!(updated["quota_detail_at"].as_f64().unwrap() > 100.);
        assert_eq!(updated["quota_detail_source"], "web");
        assert_eq!(stored("B"), initial.1);
        let mut duplicate = b.clone();
        duplicate["quota_user_id"] = json!("a");
        reg::save_instance_checked(app, &duplicate).unwrap();
        assert_eq!(refresh_with(app, &updated, |_| panic!())["ok"], false);
        assert_eq!(stored("A"), updated);
        reg::save_instance_checked(app, &b).unwrap();
        let r = refresh_with(app, &updated, |_| {
            let mut replacement = updated.clone();
            replacement["created"] = json!(999);
            replacement["credits_left"] = json!(77);
            reg::save_instance_checked(app, &replacement).unwrap();
            Ok(json!({"user_id":"a","left":0,"total":20}))
        });
        assert_eq!(r["ok"], false);
        assert_eq!(stored("A")["credits_left"], 77);
    }
    #[test]
    fn bindings_require_an_identified_unique_account() {
        let cards = [json!({"name":"B","quota_user_id":"b"})];
        assert!(check_uid(&cards, "A", "", "").is_err());
        assert!(check_uid(&cards, "A", "", "b").is_err());
        assert!(check_uid(&cards, "A", "a", "b").is_err());
        assert!(check_uid(&cards, "B", "b", "b").is_ok());
    }
}
