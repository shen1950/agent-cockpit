//! Trae CN 浏览器授权登录：不依赖桌面客户端的登录态。
//!
//! 为什么要有这条路：Trae 的登录态是**单点**的——同一个号在别处登录，旧的那份
//! 立刻被服务端作废（401 / code 4014）。所以"添加账号 = 打开默认客户端登录"必然
//! 把默认档案里原来那个号踢下线，已有卡片的窗口再打开就成未登录状态。改成浏览器
//! 授权后，驾驶舱自己拿到 token、写进这张卡自己的独立档案，默认档案一个字节都不动。
//!
//! 参数与回调形状照 Magpie 的 trae 插件实测（packages/trae/index.mjs）：
//!   · 个人版授权页 `https://www.trae.cn/authorization`
//!   · 企业版授权页 `https://console.enterprise.trae.cn/authorization`（同一套参数、同一回调）
//!   · 回调 `http://127.0.0.1:<port>/authorize?userJwt=<json>&userInfo=<json>[&host=…]`
//! 拿到的 token 按客户端的 byteCrypto 信封加密写成 storage.json，窗口打开即已登录。
//!
//! 续期（ExchangeToken + DeviceProof 的 ECDSA 签名）**没有**实现：Trae 客户端自己
//! 启动时会用 refreshToken 续期并绑定它自己的设备，比驾驶舱代劳更可靠。JWT 过期后
//! 重新走一次浏览器授权即可。

use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Trae CN IDE 的 client id（授权页认这个）。
const CLIENT_ID: &str = "ono9krqynydwx5";
const IDE_VERSION: &str = "3.3.65";
const PLUGIN_VERSION: &str = "2.3.24254";
const WEB_HOST: &str = "https://www.trae.cn";
const CONSOLE_HOST: &str = "https://console.enterprise.trae.cn";
/// 额度/账号接口的 host。企业版回调有时给 console 域，但积分接口只在 api 域上，
/// 所以写进 storage.json 的 host 一律用这个（实测 1371 卡的 storage 干脆没有 host 字段）。
const API_HOST: &str = "https://api.trae.cn";
const BRAND: &str = "Windows";
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Clone, Debug)]
pub struct Login {
    pub account: String,
    pub user_id: String,
    pub token: String,
    pub refresh: String,
    /// ISO 8601（UTC，毫秒），storage.json 的 expiredAt 就是这个形状
    pub expired_at: String,
    pub refresh_expired_at: String,
    pub enterprise: bool,
    pub raw_account: Value,
}

struct Flow {
    id: String,
    status: &'static str,
    detail: String,
    login: Option<Login>,
}

static FLOW: Mutex<Option<Flow>> = Mutex::new(None);

fn slot() -> std::sync::MutexGuard<'static, Option<Flow>> {
    FLOW.lock().unwrap_or_else(|e| e.into_inner())
}

/// 15 位数字设备号（首位非 0）：Trae CN 认这个形状，16 位会被模型侧回 4011。
fn digits(n: usize) -> Result<String, String> {
    let raw = crate::remote::random_hex(n)?;
    let bytes: Vec<u8> = (0..n)
        .map(|i| u8::from_str_radix(&raw[i * 2..i * 2 + 2], 16).unwrap_or(0))
        .collect();
    let mut out = String::with_capacity(n);
    for (i, b) in bytes.iter().enumerate() {
        let d = if i == 0 { 1 + (b % 9) } else { b % 10 };
        out.push(char::from(b'0' + d));
    }
    Ok(out)
}

fn trace_id() -> Result<String, String> {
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

fn pct(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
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
            b'%' if i + 2 < bytes.len() => {
                match u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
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
        let (k, v) = pair.split_once('=')?;
        (k == key).then(|| unescape(v))
    })
}

/// Trae 的时间字段三种写法都见过：ISO 字符串、秒、毫秒。
fn when_ms(v: Option<&Value>) -> Option<i64> {
    let v = v?;
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if t.is_empty() {
            return None;
        }
        if let Ok(n) = t.parse::<i64>() {
            return Some(if n < 100_000_000_000 { n * 1000 } else { n });
        }
        return chrono::DateTime::parse_from_rfc3339(t)
            .ok()
            .map(|d| d.timestamp_millis());
    }
    let n = v.as_i64()?;
    Some(if n < 100_000_000_000 { n * 1000 } else { n })
}

fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap_or_else(chrono::Utc::now)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn field<'a>(v: &'a Value, names: &[&str]) -> Option<&'a Value> {
    names.iter().find_map(|n| v.get(*n))
}

fn parse_login(user_jwt: &str, user_info: &str, enterprise: bool) -> Result<Login, String> {
    let jwt: Value = serde_json::from_str(user_jwt)
        .map_err(|_| "授权页回传的 userJwt 不是 JSON".to_string())?;
    let info: Value = serde_json::from_str(user_info)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let token = field(&jwt, &["Token", "token"])
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if token.is_empty() {
        return Err("授权页没有回传登录令牌".into());
    }
    let refresh = field(&jwt, &["RefreshToken", "refreshToken"])
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let now = chrono::Utc::now().timestamp_millis();
    let expired = when_ms(field(&jwt, &["TokenExpireAt", "tokenExpireAt", "ExpireAt"]))
        .unwrap_or(now + 14 * 24 * 3600 * 1000);
    let refresh_expired = when_ms(field(
        &jwt,
        &["RefreshExpireAt", "refreshExpireAt", "RefreshTokenExpireAt"],
    ))
    .unwrap_or(now + 180 * 24 * 3600 * 1000);

    let user_id = field(&info, &["UserID", "userId", "user_id", "Uid", "uid"])
        .map(|v| match v {
            Value::String(s) => s.trim().to_string(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        })
        .unwrap_or_default();
    let screen = field(&info, &["ScreenName", "screenName", "UserName", "userName", "Name", "name"])
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let email = field(&info, &["Email", "email"])
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let avatar = field(&info, &["AvatarUrl", "avatarUrl", "avatar_url", "Avatar"])
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let account = if !screen.is_empty() && !email.is_empty() {
        format!("{screen}〈{email}〉")
    } else if !screen.is_empty() {
        screen.clone()
    } else if !email.is_empty() {
        email.clone()
    } else if !user_id.is_empty() {
        format!("Trae {user_id}")
    } else {
        "Trae 账号".to_string()
    };
    // 客户端的 account 段：字段名对不上的就不写，绝不编造（写错了客户端会显示乱码）
    let mut acct = serde_json::Map::new();
    acct.insert("username".into(), json!(if screen.is_empty() { &account } else { &screen }));
    if !email.is_empty() {
        acct.insert("email".into(), json!(email));
    }
    if !avatar.is_empty() {
        acct.insert("avatar_url".into(), json!(avatar));
    }
    acct.insert("scope".into(), json!("marscode"));
    acct.insert("loginScope".into(), json!("trae"));
    acct.insert("userTag".into(), json!("cn"));
    acct.insert("storeRegion".into(), json!("CN"));
    for key in ["organization", "work_country", "cloudIdeTenantId", "tenantId", "nonPlainTextMobile"] {
        if let Some(v) = field(&info, &[key]) {
            if v.is_string() || v.is_number() || v.is_boolean() {
                acct.insert(key.to_string(), v.clone());
            }
        }
    }
    Ok(Login {
        account,
        user_id,
        token,
        refresh,
        expired_at: iso(expired),
        refresh_expired_at: iso(refresh_expired),
        enterprise,
        raw_account: Value::Object(acct),
    })
}

/// 开始一次浏览器授权。返回 flow_id + 授权链接，回调在后台线程里等。
pub fn start(enterprise: bool) -> Result<Value, String> {
    let device_id = digits(15)?;
    let machine_id = crate::remote::random_hex(32)?;
    let trace = trace_id()?;
    let server = tiny_http::Server::http("127.0.0.1:0")
        .map_err(|e| format!("启动回调监听失败：{e}"))?;
    let port = server
        .server_addr()
        .to_ip()
        .ok_or("获取回调端口失败")?
        .port();
    let callback = format!("http://127.0.0.1:{port}/authorize");
    let q = [
        ("login_version", "1".to_string()),
        ("auth_from", "solo".to_string()),
        ("login_channel", "native_ide".to_string()),
        ("plugin_version", PLUGIN_VERSION.to_string()),
        ("auth_type", "local".to_string()),
        ("client_id", CLIENT_ID.to_string()),
        ("redirect", "0".to_string()),
        ("login_trace_id", trace.clone()),
        ("auth_callback_url", callback.clone()),
        ("machine_id", machine_id.clone()),
        ("device_id", device_id.clone()),
        ("x_device_id", device_id.clone()),
        ("x_machine_id", machine_id.clone()),
        ("x_device_brand", BRAND.to_string()),
        ("x_device_type", "windows".to_string()),
        ("x_os_version", "Windows 10 Pro".to_string()),
        ("x_env", String::new()),
        ("x_app_version", IDE_VERSION.to_string()),
        ("x_app_type", "stable".to_string()),
        ("hide_saas_login", "false".to_string()),
    ]
    .iter()
    .map(|(k, v)| format!("{k}={}", pct(v)))
    .collect::<Vec<_>>()
    .join("&");
    let base = if enterprise { CONSOLE_HOST } else { WEB_HOST };
    let url = format!("{base}/authorization?{q}");
    let id = trace.clone();
    let thread_id = id.clone();
    *slot() = Some(Flow {
        id: id.clone(),
        status: "waiting",
        detail: String::new(),
        login: None,
    });
    std::thread::spawn(move || {
        let deadline = Instant::now() + SIGN_IN_TIMEOUT;
        loop {
            if !slot().as_ref().is_some_and(|f| f.status == "waiting") {
                break;
            }
            if Instant::now() >= deadline {
                if let Some(f) = slot().as_mut().filter(|f| f.status == "waiting") {
                    f.status = "timeout";
                    f.detail = "登录链接已过期，请重新发起".into();
                }
                break;
            }
            let req = match server.recv_timeout(Duration::from_millis(250)) {
                Ok(Some(r)) => r,
                Ok(None) => continue,
                Err(e) => {
                    if let Some(f) = slot().as_mut().filter(|f| f.status == "waiting") {
                        f.status = "error";
                        f.detail = format!("接收登录结果失败：{e}");
                    }
                    break;
                }
            };
            let (path, query) = req.url().split_once('?').unwrap_or((req.url(), ""));
            if path != "/authorize" {
                let _ = req.respond(tiny_http::Response::empty(404));
                continue;
            }
            let page = |title: &str, text: &str| {
                format!(
                    "<!doctype html><meta charset=\"utf-8\"><title>{title}</title>\
                     <style>body{{font:15px/1.6 system-ui,sans-serif;margin:0;display:grid;\
                     place-items:center;min-height:100vh;background:#f6f6f4;color:#222}}\
                     main{{max-width:420px;padding:24px}}h1{{font-size:20px;margin:0 0 8px}}\
                     p{{margin:0;opacity:.75}}</style><main><h1>{title}</h1><p>{text}</p></main>"
                )
            };
            let outcome: Result<Login, String> = if let Some(e) = param(query, "error") {
                let msg = param(query, "error_description").unwrap_or(e);
                Err(format!("授权页返回错误：{msg}"))
            } else {
                match (param(query, "userJwt"), param(query, "userInfo")) {
                    (Some(uj), ui) => parse_login(&uj, &ui.unwrap_or_else(|| "{}".into()), enterprise),
                    (None, _) => Err("授权页没有回传 userJwt".into()),
                }
            };
            let (status, detail, login) = match outcome {
                Ok(l) => ("success", l.account.clone(), Some(l)),
                Err(e) => ("error", e, None),
            };
            if let Some(f) = slot().as_mut().filter(|f| f.id == thread_id) {
                f.status = status;
                f.detail = detail.clone();
                f.login = login;
            }
            let (title, text) = if status == "success" {
                ("已登录", "可以关闭这个页面，回到驾驶舱继续。")
            } else {
                ("登录没有完成", "请回到驾驶舱重新发起。")
            };
            let _ = req.respond(
                tiny_http::Response::from_string(page(title, text)).with_header(
                    tiny_http::Header::from_bytes("Content-Type", "text/html; charset=utf-8")
                        .unwrap(),
                ),
            );
            break;
        }
    });
    let opened = crate::antigravity::open_browser(&url).is_ok();
    Ok(json!({ "flow_id": id, "url": url, "opened": opened }))
}

/// 查一次授权进度。cancel=true 时当场作废这次登录。
pub fn status(flow_id: &str, cancel: bool) -> Value {
    let mut g = slot();
    let Some(f) = g.as_mut().filter(|f| f.id == flow_id) else {
        return json!({ "status": "cancelled", "detail": "这次登录已结束，可以重新发起。" });
    };
    if cancel && f.status == "waiting" {
        f.status = "cancelled";
        f.detail = "已取消登录".into();
    }
    let (account, user_id, enterprise) = match f.login.as_ref() {
        Some(l) => (l.account.clone(), l.user_id.clone(), l.enterprise),
        None => (String::new(), String::new(), false),
    };
    json!({
        "status": f.status,
        "detail": f.detail,
        "account": account,
        "user_id": user_id,
        "enterprise": enterprise,
    })
}

/// byteCrypto 信封加密：magic(6) + 32B 随机盐 + AES-128-CBC(64B SHA-512 头 + JSON)。
/// 密钥派生与解密完全对称（见 local_quota::trae_login_identity）。
fn seal(plain: &[u8]) -> Result<Vec<u8>, String> {
    const QOE: [u8; 64] = [
        82, 9, 106, 213, 48, 54, 165, 56, 191, 64, 163, 158, 129, 243, 215, 251, 124, 227, 57,
        130, 155, 47, 255, 135, 52, 142, 67, 68, 196, 222, 233, 203, 84, 123, 148, 50, 166, 194,
        35, 61, 238, 76, 149, 11, 66, 250, 195, 78, 8, 46, 161, 102, 40, 217, 36, 178, 118, 91,
        162, 73, 109, 139, 209, 37,
    ];
    const ZOE: [u8; 64] = [
        31, 221, 168, 51, 136, 7, 199, 49, 177, 18, 16, 89, 39, 128, 236, 95, 96, 81, 127, 169,
        25, 181, 74, 13, 45, 229, 122, 159, 147, 201, 156, 239, 160, 224, 59, 77, 174, 42, 245,
        176, 200, 235, 187, 60, 131, 83, 153, 97, 23, 43, 4, 126, 186, 119, 214, 38, 225, 105, 20,
        99, 85, 33, 12, 125,
    ];
    let a: Vec<u8> = QOE.iter().zip(ZOE.iter()).map(|(x, y)| x ^ y).collect();
    let head = crate::secrets::sha512(plain)?;
    let mut raw = head;
    raw.extend_from_slice(plain);
    // PKCS7 垫（16 字节块，垫满一整块也是合法的）
    let pad = 16 - (raw.len() % 16);
    raw.extend(std::iter::repeat(pad as u8).take(pad));
    let mut r = vec![0u8; 32];
    {
        let hex = crate::remote::random_hex(32)?;
        for (i, byte) in r.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap_or(0);
        }
    }
    let o = crate::secrets::sha512(&r)?;
    let mut oa = o.clone();
    oa.extend_from_slice(&a);
    let c = crate::secrets::sha512(&oa)?;
    let mut ca = c;
    ca.extend_from_slice(&a);
    let ct = crate::secrets::aes128_cbc_encrypt(&ca[..16], &ca[16..32], &raw)?;
    let mut blob = vec![116u8, 99, 5, 16, 0, 0];
    blob.extend_from_slice(&r);
    blob.extend_from_slice(&ct);
    Ok(blob)
}

/// 把一次登录写成客户端认的 storage.json（只动 iCubeAuthInfo://icube.cloudide 这一个键，
/// 档案里其余键原样保留）。窗口下次打开就是已登录状态。
pub fn write_storage(dir: &std::path::Path, login: &Login) -> Result<std::path::PathBuf, String> {
    let target = dir.join("User").join("globalStorage").join("storage.json");
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("建登录态目录失败：{e}"))?;
    }
    let mut obj: serde_json::Map<String, Value> = std::fs::read(&target)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let body = json!({
        "token": login.token,
        "refreshToken": login.refresh,
        "expiredAt": login.expired_at,
        "refreshExpiredAt": login.refresh_expired_at,
        "tokenReleaseAt": iso(chrono::Utc::now().timestamp_millis()),
        "userId": login.user_id,
        // host 不写：实测企业号（1371）的 storage 里就没有这个字段，客户端照样用
        "userRegion": { "region": "CN", "_aiRegion": "CN" },
        "account": login.raw_account,
    });
    let plain = serde_json::to_vec(&body).map_err(|e| format!("序列化登录态失败：{e}"))?;
    let blob = seal(&plain)?;
    obj.insert(
        "iCubeAuthInfo://icube.cloudide".to_string(),
        json!(crate::secrets::b64_encode(&blob)),
    );
    let text = serde_json::to_vec_pretty(&Value::Object(obj))
        .map_err(|e| format!("序列化 storage.json 失败：{e}"))?;
    let tmp = target.with_extension("json.cockpit-tmp");
    std::fs::write(&tmp, &text).map_err(|e| format!("写登录态失败：{e}"))?;
    std::fs::rename(&tmp, &target).map_err(|e| format!("落盘登录态失败：{e}"))?;
    Ok(target)
}

/// 把刚授权的登录态落到某张卡的独立档案里。卡片必须已经建好（要有独立的
/// `card-<id>` 目录），所以调用点在"建卡成功之后"。
pub fn apply(flow_id: &str, name: &str) -> Result<Value, String> {
    let login = {
        let g = slot();
        let f = g.as_ref().filter(|f| f.id == flow_id).ok_or("这次登录已结束，请重新发起")?;
        if f.status != "success" {
            return Err(format!("这次登录还没有成功（{}）", f.detail));
        }
        f.login.clone().ok_or("这次登录没有带回账号")?
    };
    let dir = crate::procs::profile_windows::card_dir("traework-cn", name)?;
    let file = write_storage(&dir, &login)?;
    crate::procs::profile_windows::ensure_trae_agent_window(&dir)?;
    crate::authpack::capture_from_bytes(
        "traework-cn",
        name,
        &login.account,
        &login.user_id,
        "User/globalStorage/storage.json",
        &std::fs::read(&file).map_err(|e| format!("读回登录态失败：{e}"))?,
    )?;
    Ok(json!({
        "account": login.account,
        "user_id": login.user_id,
        "enterprise": login.enterprise,
        "storage": file.to_string_lossy(),
        "msg": format!("已用浏览器授权把「{}」的登录态写进它自己的窗口，默认客户端没动", login.account),
    }))
}

/// 供 UI 判断：这次登录的身份。建卡时要用 user_id 绑卡。
pub fn login_of(flow_id: &str) -> Option<Login> {
    slot()
        .as_ref()
        .filter(|f| f.id == flow_id)
        .and_then(|f| f.login.clone())
}

pub fn is_action(act: &str) -> bool {
    matches!(
        act,
        "trae_oauth_start" | "trae_oauth_status" | "trae_oauth_apply" | "trae_oauth_cancel"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_round_trips_through_the_client_envelope() {
        let plain = br#"{"token":"abc","userId":"42"}"#;
        let blob = seal(plain).unwrap();
        assert_eq!(&blob[..6], &[116, 99, 5, 16, 0, 0]);
        // 用解密那条路原样解回来：解出来的 64B 头必须是 sha512(正文)
        let r = &blob[6..38];
        let ct = &blob[38..];
        const QOE: [u8; 64] = [
            82, 9, 106, 213, 48, 54, 165, 56, 191, 64, 163, 158, 129, 243, 215, 251, 124, 227,
            57, 130, 155, 47, 255, 135, 52, 142, 67, 68, 196, 222, 233, 203, 84, 123, 148, 50,
            166, 194, 35, 61, 238, 76, 149, 11, 66, 250, 195, 78, 8, 46, 161, 102, 40, 217, 36,
            178, 118, 91, 162, 73, 109, 139, 209, 37,
        ];
        const ZOE: [u8; 64] = [
            31, 221, 168, 51, 136, 7, 199, 49, 177, 18, 16, 89, 39, 128, 236, 95, 96, 81, 127,
            169, 25, 181, 74, 13, 45, 229, 122, 159, 147, 201, 156, 239, 160, 224, 59, 77, 174,
            42, 245, 176, 200, 235, 187, 60, 131, 83, 153, 97, 23, 43, 4, 126, 186, 119, 214,
            38, 225, 105, 20, 99, 85, 33, 12, 125,
        ];
        let a: Vec<u8> = QOE.iter().zip(ZOE.iter()).map(|(x, y)| x ^ y).collect();
        let o = crate::secrets::sha512(r).unwrap();
        let mut oa = o;
        oa.extend_from_slice(&a);
        let c = crate::secrets::sha512(&oa).unwrap();
        let mut ca = c;
        ca.extend_from_slice(&a);
        let pt = crate::secrets::aes128_cbc_decrypt(&ca[..16], &ca[16..32], ct).unwrap();
        let pad = *pt.last().unwrap() as usize;
        let raw = &pt[..pt.len() - pad];
        assert_eq!(&raw[64..], plain);
        assert_eq!(&raw[..64], crate::secrets::sha512(plain).unwrap().as_slice());
    }

    #[test]
    fn parse_login_reads_the_console_callback_shape() {
        let jwt = json!({
            "Token": "jwt-token", "RefreshToken": "refresh-token",
            "TokenExpireAt": 1798000000i64,
            "RefreshExpireAt": "2027-06-12T09:34:03.351Z",
        })
        .to_string();
        let info = json!({"UserID": 467784960i64, "ScreenName": "1371", "Email": "demo@example.com"}).to_string();
        let l = parse_login(&jwt, &info, true).unwrap();
        assert_eq!(l.user_id, "467784960");
        assert_eq!(l.account, "1371〈demo@example.com〉");
        assert!(l.expired_at.ends_with('Z'));
        assert!(l.enterprise);
    }

    #[test]
    fn digits_are_fifteen_and_never_leading_zero() {
        for _ in 0..20 {
            let d = digits(15).unwrap();
            assert_eq!(d.len(), 15);
            assert!(d.chars().all(|c| c.is_ascii_digit()));
            assert_ne!(d.chars().next(), Some('0'));
        }
    }
}
