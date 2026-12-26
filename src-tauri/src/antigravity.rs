//! Antigravity（Google AI IDE）账号登记与切换。
//!
//! 登录态落点（实测本机 2026-10-28，2026-11-04 复核 + 参照 Cockpit Tools 的机制）：
//!   - Windows 凭据管理器 target `gemini:antigravity`（username `antigravity`，
//!     CRED_TYPE_GENERIC，payload 是 JSON）。身份写法实测有两种：
//!       ① 旧：`{token:{access_token,refresh_token,expiry}, auth_method, id_token:<JWT>}`
//!       ② 新（2026-11-04 本机）：`{token:{...,expires_in}, auth_method, id_token_email:"x@example.com"}`，
//!          **只给邮箱、不带 JWT**。两种都要认，见 `Payload::email()`。
//!   - 回退文件 `~/.gemini/jetski-standalone-oauth-token`（同一 payload，本机可能不存在）。
//!
//! 官方客户端启动时读这套凭据（compositeTokenStorage），用 refresh_token 换 access_token
//! 登录。所以「换号」= 把目标账号的凭据写回上述两处 + 重启客户端，**不做目录 junction**
//! （Antigravity 的数据目录 `{APPDATA}\Antigravity` 与 `~/.gemini` 是整机一份共享的，切号只切登录态）。
//! 写回时 `Token`/`Payload` 用 `#[serde(flatten)]` 原样带回不认识的字段：早期版本只认
//! `id_token`，一次切号就把 `id_token_email` / `expires_in` 抹掉，之后整机再也认不出账号。
//!
//! 旧版登录态在 `{APPDATA}\Antigravity\User\globalStorage\state.vscdb` 的 `antigravityAuthStatus`
//! （含 name / email / apiKey），2.0 新版不用它登录，仅作排障佐证。
//!
//! 参考：本模块照 zcode.rs 的「凭据注入换号」模式实现，凭据读写用标准 Windows
//! CredWriteW/CredReadW API（机制同 Cockpit Tools，代码自写）。

use crate::{procs, registry as reg, secrets};
use serde_json::{json, Value};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const APP: &str = "antigravity";
pub(crate) static LOCK: Mutex<()> = Mutex::new(());

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}
fn home() -> PathBuf {
    reg::home()
}
fn fallback_path() -> PathBuf {
    home().join(".gemini").join("jetski-standalone-oauth-token")
}
fn catalog_file() -> PathBuf {
    reg::base_dir().join("antigravity-logins.json")
}
fn vault_id(email: &str) -> String {
    format!("antigravity-login:{}", email.trim().to_lowercase())
}

// Antigravity 官方 OAuth 客户端凭据与 Code Assist 额度端点（来源：开源 quota-core
// crate 的 local_usage.rs，以及 Cockpit Tools 同款机制）。Google 把 refresh_token 绑定到
// 签发它的 client，所以换 token 必须用这一组 client，换错会返回 unauthorized_client。
const OAUTH_CLIENT_ID: &str = "1071006060591-tmhssin2h21lcre235vtolojh4g403ep.apps.googleusercontent.com";
const OAUTH_CLIENT_SECRET: &str = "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";
const TOKEN_ENDPOINT: &str = "https://oauth2.googleapis.com/token";
// prod 优先，daily 作兜底（两者都是官方 Code Assist 后端，daily 是沙箱）
const CODE_ASSIST_HOSTS: &[&str] = &[
    "https://cloudcode-pa.googleapis.com",
    "https://daily-cloudcode-pa.googleapis.com",
];
const IDE_VERSION: &str = "2.35.1";
// 四档额度（对应 Cockpit Tools 截图里的 Gemini 每周/5小时、Claude/GPT 每周/5小时）
const QUOTA_BUCKETS: &[(&str, &str)] = &[
    ("gemini-5h", "Gemini 模型 · 5 小时额度"),
    ("gemini-weekly", "Gemini 模型 · 每周额度"),
    ("3p-5h", "Claude / GPT 模型 · 5 小时额度"),
    ("3p-weekly", "Claude / GPT 模型 · 每周额度"),
];
fn plain(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("Antigravity 数据路径无效".into());
    }
    // 同上：整体搬家产生的入口链接放行，指向档案库内部的联接仍视为串号残留。
    if path.ancestors().any(|p| reg::is_reparse_point(p) && !reg::is_relocation_link(p)) {
        return Err("Antigravity 数据目录包含旧链接，请保留资料后单独处理".into());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Windows 凭据管理器（Credential Manager）
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod wincred {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    const CRED_TYPE_GENERIC: u32 = 1;
    const CRED_PERSIST_LOCAL_MACHINE: u32 = 2;
    const ERROR_NOT_FOUND: i32 = 1168;
    const TARGET: &str = "gemini:antigravity";
    const USER: &str = "antigravity";

    #[repr(C)]
    struct FileTime {
        dw_low_date_time: u32,
        dw_high_date_time: u32,
    }

    #[repr(C)]
    struct CredentialW {
        flags: u32,
        cred_type: u32,
        target_name: *const u16,
        comment: *const u16,
        last_written: FileTime,
        credential_blob_size: u32,
        credential_blob: *const u8,
        persist: u32,
        attribute_count: u32,
        attributes: *const std::ffi::c_void,
        target_alias: *const u16,
        user_name: *const u16,
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn CredWriteW(credential: *const CredentialW, flags: u32) -> i32;
        fn CredReadW(
            target_name: *const u16,
            type_: u32,
            flags: u32,
            credential: *mut *mut CredentialW,
        ) -> i32;
        fn CredFree(buffer: *mut std::ffi::c_void);
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    /// 写（或覆盖）`gemini:antigravity` 这条 Generic 凭据。
    pub fn write(secret: &str) -> Result<(), String> {
        let target = wide(TARGET);
        let user = wide(USER);
        let bytes = secret.as_bytes();
        let credential = CredentialW {
            flags: 0,
            cred_type: CRED_TYPE_GENERIC,
            target_name: target.as_ptr(),
            comment: ptr::null(),
            last_written: FileTime { dw_low_date_time: 0, dw_high_date_time: 0 },
            credential_blob_size: bytes.len() as u32,
            credential_blob: bytes.as_ptr(),
            persist: CRED_PERSIST_LOCAL_MACHINE,
            attribute_count: 0,
            attributes: ptr::null(),
            target_alias: ptr::null(),
            user_name: user.as_ptr(),
        };
        // CredWriteW 对已存在的 target 是直接覆盖，不必先删。
        let ok = unsafe { CredWriteW(&credential, 0) };
        if ok == 0 {
            return Err(format!("写入 Windows 凭据管理器失败：{}", std::io::Error::last_os_error()));
        }
        Ok(())
    }

    /// 读 `gemini:antigravity` 这条凭据；不存在返回 Ok(None)。
    pub fn read() -> Result<Option<String>, String> {
        let target = wide(TARGET);
        let mut credential_ptr: *mut CredentialW = ptr::null_mut();
        unsafe {
            if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential_ptr) == 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(ERROR_NOT_FOUND) {
                    return Ok(None);
                }
                return Err(format!("读取 Windows 凭据管理器失败：{err}"));
            }
            if credential_ptr.is_null() {
                return Ok(None);
            }
            let c = &*credential_ptr;
            let secret = if c.credential_blob.is_null() || c.credential_blob_size == 0 {
                String::new()
            } else {
                let bytes = std::slice::from_raw_parts(c.credential_blob, c.credential_blob_size as usize);
                String::from_utf8_lossy(bytes).trim().to_string()
            };
            CredFree(credential_ptr.cast());
            Ok(if secret.is_empty() { None } else { Some(secret) })
        }
    }
}

// ---------------------------------------------------------------------------
// 凭据载荷结构
// ---------------------------------------------------------------------------

#[derive(serde::Serialize, serde::Deserialize, Clone, PartialEq)]
struct Token {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    token_type: String,
    refresh_token: String,
    #[serde(default)]
    expiry: String,
    /// 官方凭据里还有 expires_in 等字段，换号写回时要原样带回。
    #[serde(flatten)]
    extra: serde_json::Map<String, Value>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, PartialEq)]
struct Payload {
    token: Token,
    #[serde(default)]
    auth_method: String,
    #[serde(default)]
    id_token: Option<String>,
    /// 新版凭据不带 JWT，邮箱直接落在这个字段（实测 2026-11-04）。
    #[serde(default)]
    id_token_email: Option<String>,
    #[serde(flatten)]
    extra: serde_json::Map<String, Value>,
}

impl Payload {
    /// 规范 refresh_token：Antigravity 侧存在 `{refresh_token}|{project_id}` 这种
    /// 拼接格式（project_id 决定配额归属），但凭据里官方客户端要的是纯 token。
    fn clean_refresh_token(&self) -> &str {
        self.token.refresh_token.split('|').next().unwrap_or("").trim()
    }
    /// 身份优先读新版 `id_token_email`，解不出再退回旧版 JWT。两条都试，
    /// 免得客户端改写凭据格式后整机认不出账号。
    fn email(&self) -> Option<String> {
        self.id_token_email
            .as_deref()
            .map(str::trim)
            .filter(|s| s.contains('@'))
            .map(str::to_string)
            .or_else(|| self.id_token.as_deref().and_then(email_from_id_token))
    }
    /// 把已确认的邮箱补进载荷：登记快照、换号写回、回读核验都靠它。
    fn with_email(mut self, email: &str) -> Self {
        let valid = self
            .id_token_email
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| s.contains('@'));
        if !valid {
            self.id_token_email = Some(email.trim().to_string());
        }
        self
    }
}

// ---------------------------------------------------------------------------
// 身份解析
// ---------------------------------------------------------------------------

/// 从 id_token（JWT）的 payload 段解码 email。只用于展示身份，**不验签**。
fn email_from_id_token(id_token: &str) -> Option<String> {
    let payload = id_token.split('.').nth(1)?;
    let bytes = b64url_decode(payload).ok()?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    v.get("email").and_then(Value::as_str).filter(|s| s.contains('@')).map(str::to_string)
}

/// base64url（无 padding，`-`/`_`）解码，补成标准 base64 后交给 secrets 的译码器。
fn b64url_decode(s: &str) -> Result<Vec<u8>, String> {
    let mut t = s.trim().replace('-', "+").replace('_', "/");
    while t.len() % 4 != 0 {
        t.push('=');
    }
    secrets::b64_decode(&t)
}

fn parse_payload(secret: &str) -> Result<Payload, String> {
    let p: Payload = serde_json::from_str(secret).map_err(|_| "凭据内容无法解析")?;
    if p.clean_refresh_token().is_empty() {
        return Err("凭据里缺少 refresh_token".into());
    }
    Ok(p)
}

// ---------------------------------------------------------------------------
// 读取当前登录凭据
// ---------------------------------------------------------------------------

/// 三级读：系统凭据 → 回退文件 → 旧 state.vscdb（旧路径交给 agenthub，这里不解析）。
fn read_current_payload() -> Result<Payload, String> {
    #[cfg(windows)]
    {
        if let Some(secret) = wincred::read()? {
            if let Ok(p) = parse_payload(&secret) {
                return Ok(p);
            }
        }
    }
    let fb = fallback_path();
    if fb.is_file() {
        let bytes = fs::read(&fb).map_err(|_| "无法读取 Antigravity 回退凭据")?;
        if let Ok(p) = parse_payload(&String::from_utf8_lossy(&bytes)) {
            return Ok(p);
        }
    }
    Err("未找到 Antigravity 登录凭据：请先在本机登录官方客户端，或选择「使用 Google 登录」".into())
}

// ---------------------------------------------------------------------------
// 台账（catalog）
// ---------------------------------------------------------------------------

fn read_catalog() -> Vec<Value> {
    fs::read(catalog_file())
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<Value>>(&b).ok())
        .unwrap_or_default()
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    plain(path)?;
    fs::create_dir_all(path.parent().ok_or("文件路径无父目录")?).map_err(|_| "无法创建 Antigravity 记录目录")?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let temporary = path.with_file_name(format!(".antigravity-{}-{stamp}.tmp", std::process::id()));
    fs::write(&temporary, bytes).map_err(|_| "无法写入 Antigravity 临时记录")?;
    fs::rename(&temporary, path).map_err(|_| {
        let _ = fs::remove_file(&temporary);
        "无法保存 Antigravity 记录".to_string()
    })
}

fn save_snapshot(email: &str, payload: &Payload) -> Result<(), String> {
    if !secrets::available() {
        return Err("请先解锁凭据保管箱".into());
    }
    let id = vault_id(email);
    let serialized = serde_json::to_string(payload).map_err(|_| "凭据序列化失败")?;
    if !secrets::put(&id, &serialized) {
        return Err("保存登录凭据失败：保管箱未解锁".into());
    }
    secrets::flush()?;
    let mut catalog = read_catalog();
    catalog.retain(|item| item["email"].as_str().map(|e| e.eq_ignore_ascii_case(email)) != Some(true));
    catalog.push(json!({ "email": email, "at": now() }));
    atomic_write(&catalog_file(), &serde_json::to_vec_pretty(&catalog).map_err(|_| "账号目录序列化失败")?)
}

fn snapshot_for_email(email: &str) -> Result<Payload, String> {
    let raw = secrets::get(&vault_id(email)).ok_or("未保存该账号登录，请重新录入")?;
    let p: Payload = serde_json::from_str(&raw).map_err(|_| "已保存的登录记录无效")?;
    Ok(p)
}

fn card(name: &str) -> Result<Value, String> {
    if name.is_empty() || reg::bad_account_name(name).is_some() {
        return Err("账号名称无效".into());
    }
    reg::find_instance(APP, name).ok_or_else(|| "账号不存在".into())
}

fn failure(message: impl Into<String>) -> Value {
    json!({ "ok": false, "msg": message.into() })
}

// ---------------------------------------------------------------------------
// 登记 / 切换
// ---------------------------------------------------------------------------

fn google_email(access: &str) -> Result<String, String> {
    let info: Value = agent().get("https://www.googleapis.com/oauth2/v2/userinfo")
        .set("Authorization", &format!("Bearer {access}"))
        .call().map_err(|_| "无法向 Google 确认邮箱，请检查网络或使用 Google 登录")?
        .into_json().map_err(|_| "无法读取 Google 账号资料")?;
    info["email"].as_str().filter(|e| e.contains('@')).map(str::to_owned)
        .ok_or_else(|| "Google 未返回邮箱，请使用 Google 登录并允许读取邮箱".into())
}

fn refreshed_email(payload: &Payload) -> Result<String, String> {
    let (access, id, _) = refresh_access_token(payload.clean_refresh_token())
        .map_err(|_| "无法验证登录凭据，请检查网络，或选择「使用 Google 登录」重新授权")?;
    match id.as_deref().and_then(email_from_id_token) {
        Some(email) => Ok(email),
        None => google_email(&access),
    }
}

fn current_email(payload: &Payload) -> Option<String> {
    payload.email().or_else(|| read_catalog().iter().find_map(|entry| {
        let email = entry["email"].as_str()?;
        let saved = snapshot_for_email(email).ok()?;
        (saved.clean_refresh_token() == payload.clean_refresh_token()).then(|| email.to_owned())
    }))
}

fn capture(name: &str) -> Result<Value, String> {
    let payload = read_current_payload()?;
    let email = match current_email(&payload) {
        Some(email) => email,
        None => {
            let access = &payload.token.access_token;
            match (!access.is_empty()).then(|| google_email(access)).and_then(Result::ok) {
                Some(email) => email,
                None => refreshed_email(&payload)?,
            }
        }
    };
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if read_current_payload()?.clean_refresh_token() != payload.clean_refresh_token() {
        return Err("本机登录已变更，请重新读取当前账号".into());
    }
    save_import(name, &email, payload.with_email(&email))
}

fn import_payload(input: &Value) -> Result<Payload, String> {
    if let Ok(payload) = serde_json::from_value::<Payload>(input.clone()) {
        if !payload.clean_refresh_token().is_empty() { return Ok(payload); }
    }
    let rt = input["refresh_token"].as_str().or_else(|| input.as_str()).unwrap_or("").trim();
    if rt.split('|').next().unwrap_or("").trim().is_empty() || rt.starts_with(['{', '[']) {
        return Err("请选择含有 refresh_token 的单个账号备份，或使用 Google 登录".into());
    }
    Ok(Payload {
        token: Token { access_token: String::new(), token_type: "Bearer".into(),
            refresh_token: rt.to_owned(), expiry: String::new(), extra: Default::default() },
        auth_method: "consumer".into(), id_token: None, id_token_email: None, extra: Default::default(),
    })
}

fn import(name: &str, p: &Value) -> Result<Value, String> {
    let backup = import_payload(p.get("backup").unwrap_or(p))?;
    let refresh = backup.clean_refresh_token();
    let (access, id, lifetime) = refresh_access_token(refresh)
        .map_err(|_| "无法验证备份，请检查网络，或选择「使用 Google 登录」")?;
    let (email, payload) = oauth_identity(access, refresh.to_owned(), id, lifetime)?;
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    save_import(name, &email, payload)
}

fn save_import(name: &str, email: &str, payload: Payload) -> Result<Value, String> {
    let meta = register(name, email, &payload)?;
    invalidate();
    Ok(json!({ "msg": format!("已保存账号 {email}"), "account": email, "antigravity_auth": status(&meta) }))
}

fn registration_name(requested: &str, email: &str, cards: &[Value]) -> Result<String, String> {
    let requested = requested.trim();
    let bound = cards.iter().find(|m| m["quota_user_id"].as_str().is_some_and(|u| u.eq_ignore_ascii_case(email)));
    if let Some(name) = bound.and_then(|m| m["name"].as_str()) {
        if requested.is_empty() || requested == name { return Ok(name.to_owned()); }
        return Err(format!("这个 Google 账号已经保存在「{name}」中"));
    }
    let mut name = if requested.is_empty() { email.to_lowercase() } else { requested.to_owned() };
    let occupied = |n: &str| cards.iter().any(|m| m["name"].as_str().is_some_and(|v| v.eq_ignore_ascii_case(n)));
    if requested.is_empty() && (reg::bad_account_name(&name).is_some() || occupied(&name)) {
        name = (1..).map(|i| format!("Google 账号 {i}")).find(|n| !occupied(n)).unwrap();
    }
    if reg::bad_account_name(&name).is_some() { return Err("账号名称无效".into()); }
    if let Some(m) = cards.iter().find(|m| m["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(&name))) {
        if m["name"] != name || m["quota_user_id"].as_str().is_some_and(|old| !old.is_empty() && !old.eq_ignore_ascii_case(email)) {
            return Err("当前登录与这张卡片不符，请从「添加账号」登记其他邮箱".into());
        }
    }
    Ok(name)
}

fn register(requested: &str, email: &str, payload: &Payload) -> Result<Value, String> {
    let cards = reg::load_instances(APP);
    let name = registration_name(requested, email, &cards)?;
    let existing = cards.into_iter().find(|m| m["name"] == name);
    save_snapshot(email, payload)?;
    let original = existing.unwrap_or_else(|| {
        json!({ "app": APP, "name": name, "created": chrono::Local::now().format("%Y-%m-%d").to_string(), "workdir": "" })
    });
    let meta = bind(original, email);
    reg::save_instance_checked(APP, &meta)?;
    Ok(meta)
}

/// 换号：把目标账号凭据写回系统凭据 + 回退文件，再重启客户端。
fn materialize(name: &str, force: bool) -> Result<Value, Value> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let meta = card(name).map_err(failure)?;
    let email = meta["quota_user_id"].as_str().unwrap_or("").trim().to_string();
    if email.is_empty() {
        return Err(failure("该账号尚未登记登录凭据"));
    }
    // 老快照可能只带 JWT、或压根没有身份字段；用卡片上已登记的邮箱补齐，
    // 写回后回读核验才不会失败。
    let payload = snapshot_for_email(&email).map_err(failure)?.with_email(&email);
    let serialized = serde_json::to_string(&payload).map_err(|_| failure("凭据序列化失败"))?;

    let restarted = stop(force)?;
    invalidate();

    // 写系统凭据 + 回退文件；两处都写成功才算切号完成。
    #[cfg(windows)]
    wincred::write(&serialized).map_err(failure)?;
    atomic_write(&fallback_path(), serialized.as_bytes()).map_err(failure)?;

    // 回读核验身份
    let verified = read_current_payload()
        .map(|cur| cur.email().is_some_and(|e| e.eq_ignore_ascii_case(&email)))
        .unwrap_or(false);
    if !verified {
        if restarted {
            let _ = launch_app();
        }
        return Err(failure("登录核验失败：凭据已写入但身份不符，请检查该账号的 refresh_token 是否有效"));
    }
    if restarted {
        launch_app().map_err(failure)?;
    }
    Ok(json!({ "msg": "账号已切换", "account": email }))
}

fn bind(mut meta: Value, email: &str) -> Value {
    let previous = meta["quota_user_id"].as_str().unwrap_or("").trim().to_lowercase();
    let same = previous == email.trim().to_lowercase();
    if !same {
        // 换了一个号，之前读到的额度（如果有）作废，绝不串号。
        let keep = ["quota_user_id", "quota_account", "quota_url", "quota_adapter", "quota_params", "quota_auto"];
        if let Some(fields) = meta.as_object_mut() {
            let remove: Vec<String> = fields
                .keys()
                .filter(|key| {
                    matches!(key.as_str(), "credits" | "credits_left" | "credits_total" | "expires_on")
                        || (key.starts_with("quota_") && !keep.contains(&key.as_str()))
                })
                .cloned()
                .collect();
            for key in remove {
                fields.remove(&key);
            }
        }
        meta["quota_local"] = json!(false);
        meta["quota_live_error"] = json!("尚未读取此账号额度");
    }
    meta["quota_user_id"] = json!(email);
    meta["quota_account"] = json!(email);
    meta["origin"] = json!("shared");
    if let Some(o) = meta.as_object_mut() {
        o.remove("released");
        o.remove("released_to");
        o.remove("pid");
    }
    meta
}

fn pids() -> Vec<u32> {
    match crate::registry::app_def("antigravity") {
        Some(app) => procs::program_pids_app(&app, &procs::snapshot_fresh()),
        None => procs::program_pids("antigravity.exe", &procs::snapshot_fresh()),
    }
}

fn stop(force: bool) -> Result<bool, Value> {
    let initial = pids();
    if initial.is_empty() {
        return Ok(false);
    }
    if !force {
        return Err(json!({ "ok": false, "need_force": true, "msg": "此操作需要关闭 Antigravity，请先保存当前任务。" }));
    }
    procs::kill_pids(&initial);
    for _ in 0..16 {
        if pids().is_empty() {
            return Ok(true);
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    Err(json!({ "ok": false, "msg": "Antigravity 尚未退出，凭据未修改" }))
}

/// 判断是否需要为 Obsidian Prism 附带 `--remote-debugging-port=0`：
/// 插件已安装，且全局 config.json 未显式将其设为 `enabled: false`。
fn prism_requires_cdp(home: &Path) -> bool {
    let gemini_config = home.join(".gemini").join("config");
    let plugin_manifest = gemini_config
        .join("plugins")
        .join("obsidian-prism")
        .join("plugin.json");
    if !plugin_manifest.is_file() {
        return false;
    }
    let global_cfg = gemini_config.join("config.json");
    if let Ok(raw) = fs::read_to_string(&global_cfg) {
        if let Ok(val) = serde_json::from_str::<Value>(&raw) {
            if val
                .pointer("/plugins/obsidian-prism/enabled")
                .and_then(Value::as_bool)
                == Some(false)
            {
                return false;
            }
        }
    }
    true
}

/// 打开客户端本体。Antigravity 共用一份档案，不给子进程加独立目录；
/// 已经在跑时由客户端自己的 single-instance 激活已有窗口。
pub fn launch_app() -> Result<Value, String> {
    let app = reg::app_def(APP).ok_or("未登记 Antigravity")?;
    let exe = reg::resolve_exe(&app).ok_or("未找到 Antigravity 客户端")?;
    // 优先复用已收录的原始快捷方式（保留用户或 Obsidian Prism 维护的启动参数）
    if let Ok(Some(entry)) = crate::inventory::launch_entry(&app.id) {
        if entry.is_file() {
            procs::launch_default_app(&app, &exe)?;
            return Ok(json!({ "msg": "已打开 Antigravity" }));
        }
    }
    // 未收录快捷方式时，若已安装并启用 Obsidian Prism，则显式附带光学桥接调试端口参数，
    // 避免每次从驾驶舱打开都触发「无参启动，请重启」弹窗。
    if prism_requires_cdp(&home()) {
        procs::launch_plain_with_args(&exe, &["--remote-debugging-port=0"])?;
    } else {
        procs::launch_plain(&exe)?;
    }
    Ok(json!({ "msg": "已打开 Antigravity" }))
}

pub fn status(meta: &Value) -> Value {
    let email = meta["quota_user_id"].as_str().unwrap_or("").trim().to_string();
    let current = read_current_payload().ok().and_then(|p| current_email(&p));
    let is_current = !email.is_empty()
        && current.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(&email));
    json!({
        "current": is_current,
        "account": email,
        "ready": !email.is_empty(),
        "shared_data": true,
        "multi_open": false,
        "auth_status": if secrets::available() {
            if email.is_empty() { "needs_login" } else { "ready" }
        } else { "locked" },
        "running": !pids().is_empty(),
    })
}

fn catalog() -> Value {
    json!({ "accounts": read_catalog() })
}

fn unregister(name: &str) -> Result<Value, String> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let meta = card(name)?;
    let email = meta["quota_user_id"].as_str().unwrap_or("").trim().to_string();
    let path = reg::instances_dir(APP).join(format!("{name}.json"));
    plain(&path)?;
    fs::remove_file(path).map_err(|_| "移除账号登记失败")?;
    if !email.is_empty() {
        // 登录凭据保留在保管箱里，只摘掉台账条目；用户要彻底删凭据再单独清保管箱。
        let mut catalog = read_catalog();
        catalog.retain(|item| item["email"].as_str().map(|e| !e.eq_ignore_ascii_case(&email)) != Some(true));
        let _ = atomic_write(&catalog_file(), &serde_json::to_vec_pretty(&catalog).unwrap_or_default());
    }
    Ok(json!({ "msg": "账号已移除，登录凭据与本机数据保留" }))
}

fn invalidate() {
    crate::machine::invalidate(APP);
    procs::invalidate_caches();
}

/// 给 machine.rs 的「本机现在登的是谁」用：直接读凭据管理器，返回格式与
/// local_quota::fetch 的成功结果对齐（account_only = true，无额度数字）。
pub fn machine_state() -> Value {
    match read_current_payload() {
        Ok(p) => {
            let email = current_email(&p).unwrap_or_default();
            json!({
                "ok": true, "app": APP, "account": email, "user_id": email,
                "user_type": "", "left": null, "total": null, "expires_on": "",
                "source": "server", "stale": false, "live_error": "",
                "auth_from": fallback_path().display().to_string(),
                "account_only": true, "portions": [], "usage_only": false,
                "profile_dir": reg::profile_dir(APP).map(|p| p.display().to_string()).unwrap_or_default(),
            })
        }
        Err(e) => json!({ "ok": false, "app": APP, "err": e }),
    }
}

// ---------------------------------------------------------------------------
// 阶段 2：刷新 token + 读额度（Code Assist 后端）
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn system_proxy() -> Option<String> {
    use std::os::windows::process::CommandExt;
    // 读与用户浏览器同一份 Windows 系统代理；代理地址不进日志、不进报错。
    let script = r#"$p=Get-ItemProperty -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings';if($p.ProxyEnable -eq 1){[Console]::Write([string]$p.ProxyServer)}"#;
    let output = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", script])
        .creation_flags(0x0800_0000)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    proxy_address(String::from_utf8(output.stdout).ok()?.trim())
}
#[cfg(not(windows))]
fn system_proxy() -> Option<String> {
    None
}

fn proxy_address(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.chars().any(char::is_whitespace) {
        return None;
    }
    let server = if value.contains('=') {
        value
            .split(';')
            .find_map(|part| part.strip_prefix("https="))
            .or_else(|| value.split(';').find_map(|part| part.strip_prefix("http=")))?
    } else {
        value
    };
    if server.is_empty() {
        None
    } else if server.contains("://") {
        Some(server.into())
    } else {
        Some(format!("http://{server}"))
    }
}

/// 带代理的 Agent：先试环境变量代理，再读 Windows 系统代理。
/// Google 的端点在大陆**多数网络**必须走代理，但本机实测（2026-12-01）直连反而通：
/// cloudcode-pa 的 DNS 返回 7 条 IPv6 + 1 条 IPv4，IPv6 全是死路——裸 ureq 逐地址
/// 停等，25 秒超时被掐，界面就一直「正在读…」。所以解析复用 httpclient 的
/// IPv4 优先 resolver（拿它的 AgentConfig 换回 Builder 以便挂代理），
/// 代理逻辑保留：环境变量/系统代理在就照走。
fn agent() -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(25))
        .timeout_connect(crate::httpclient::CONNECT_TIMEOUT.min(Duration::from_secs(25)))
        .resolver(crate::httpclient::resolve_ipv4_first)
        .try_proxy_from_env(true);
    let env_proxy = ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
        .iter()
        .any(|k| std::env::var(k).is_ok_and(|v| !v.trim().is_empty()));
    if !env_proxy {
        if let Some(address) = system_proxy() {
            if let Ok(proxy) = ureq::Proxy::new(address) {
                builder = builder.proxy(proxy);
            }
        }
    }
    builder.build()
}

/// Read the root manifest via its ASAR index entry. Dependencies have their own versions.
fn detect_ide_version() -> String {
    reg::app_def(APP)
        .and_then(|app| reg::resolve_exe(&app))
        .and_then(|exe| exe.parent().map(|dir| dir.join("resources").join("app.asar")))
        .and_then(|path| fs::read(path).ok())
        .and_then(|bytes| asar_app_version(&bytes))
        .unwrap_or_else(|| IDE_VERSION.to_owned())
}

fn asar_app_version(bytes: &[u8]) -> Option<String> {
    // ASAR starts with a size pickle, then a pickle containing the JSON index.
    let data_start = 8usize.checked_add(u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize)?;
    let index_len = u32::from_le_bytes(bytes.get(12..16)?.try_into().ok()?) as usize;
    let index_end = 16usize.checked_add(index_len)?;
    if index_end > data_start {
        return None;
    }
    let index: Value = serde_json::from_slice(bytes.get(16..index_end)?).ok()?;
    let entry = index.pointer("/files/package.json")?;
    let start = data_start.checked_add(entry["offset"].as_str()?.parse().ok()?)?;
    let end = start.checked_add(usize::try_from(entry["size"].as_u64()?).ok()?)?;
    let manifest: Value = serde_json::from_slice(bytes.get(start..end)?).ok()?;
    let version = manifest["version"].as_str()?;
    let valid = version.starts_with(|c: char| c.is_ascii_digit())
        && version.bytes().all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b));
    valid.then(|| version.to_owned())
}

/// Google 端点走本地代理时，首次连接偶尔被掐断 TLS（2026-11-04 实测：
/// `tls connection init failed: unexpected end of file`，同一代理第二次立刻成功）。
/// 传输层错误重试一次；服务端明确回了状态码就不重试。
const NETWORK_ATTEMPTS: usize = 2;

fn http_post_json(url: &str, access_token: &str, body: &Value, version: &str) -> Result<Value, String> {
    // User-Agent 必须带 `antigravity/` 前缀，否则 retrieveUserQuotaSummary 直接 403。
    let ua = format!("antigravity/{version} (aidev_client; os_type=windows; arch=amd64)");
    let payload = body.to_string();
    let mut last_transport = String::new();
    for attempt in 0..NETWORK_ATTEMPTS {
        let res = agent()
            .post(url)
            .set("Content-Type", "application/json")
            .set("Accept", "application/json")
            .set("Authorization", &format!("Bearer {access_token}"))
            .set("User-Agent", &ua)
            .set("x-goog-api-client", "gl-node/22.21.1")
            .timeout(Duration::from_secs(25))
            .send_string(&payload);
        match res {
            Ok(r) => {
                let text = r.into_string().unwrap_or_default();
                return serde_json::from_str(&text).map_err(|e| format!("响应不是 JSON：{e}"));
            }
            Err(ureq::Error::Status(code, r)) => {
                let text = r.into_string().unwrap_or_default();
                return Err(format!("服务端拒绝（{code}）：{}", text.chars().take(200).collect::<String>()));
            }
            Err(e) => {
                last_transport = format!("请求失败：{e}");
                if attempt + 1 == NETWORK_ATTEMPTS {
                    return Err(format!("{}（已重试 {} 次）", last_transport, NETWORK_ATTEMPTS));
                }
            }
        }
    }
    Err(last_transport)
}

/// form-urlencoded 转义（只放行 RFC 3986 的非保留字符）。
fn urlencode(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '.' | '~' => c.to_string(),
            _ => format!("%{:02X}", c as u32),
        })
        .collect()
}

/// refresh_token 换 access_token + id_token（用 Antigravity 官方 client）。
fn refresh_access_token(refresh_token: &str) -> Result<(String, Option<String>, i64), String> {
    let form = format!(
        "grant_type=refresh_token&client_id={}&client_secret={}&refresh_token={}",
        urlencode(OAUTH_CLIENT_ID),
        urlencode(OAUTH_CLIENT_SECRET),
        urlencode(refresh_token)
    );
    let mut last_transport = String::new();
    for attempt in 0..NETWORK_ATTEMPTS {
        let res = agent()
            .post(TOKEN_ENDPOINT)
            .set("Content-Type", "application/x-www-form-urlencoded")
            .set("Accept", "application/json")
            .set("User-Agent", "agent-cockpit/2.1")
            .send_string(&form);
        let (status, text) = match res {
            Ok(r) => (r.status(), r.into_string().unwrap_or_default()),
            Err(ureq::Error::Status(code, r)) => (code, r.into_string().unwrap_or_default()),
            Err(e) => {
                last_transport = format!("刷新请求失败：{e}");
                if attempt + 1 == NETWORK_ATTEMPTS {
                    return Err(format!("{}（已重试 {} 次）", last_transport, NETWORK_ATTEMPTS));
                }
                continue;
            }
        };
        if status >= 400 {
            let msg = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v["error_description"].as_str().or_else(|| v["error"].as_str()).map(str::to_string))
                .unwrap_or_else(|| text.chars().take(160).collect());
            return Err(format!("刷新被拒（{status}）：{msg}"));
        }
        let v: Value = serde_json::from_str(&text).map_err(|e| format!("刷新响应不是 JSON：{e}"))?;
        let access = v["access_token"].as_str().unwrap_or("").trim().to_string();
        if access.is_empty() {
            return Err("刷新成功但没有 access_token".into());
        }
        return Ok((access, v["id_token"].as_str().map(str::to_string), token_lifetime(&v)));
    }
    Err(last_transport)
}

fn load_code_assist(host: &str, access_token: &str, version: &str) -> Result<Value, String> {
    // 实测（2026-10-28）：旧版 FULL_ELIGIBILITY_CHECK 请求体返回 allowedTiers/ineligibleTiers、
    // 且 free-tier 标 UNSUPPORTED_CLIENT；正确的请求体是只带 metadata.ideType=ANTIGRAVITY，
    // 响应里的 paidTier/currentTier 才是套餐名（Google AI Pro / Free 等）。
    let body = json!({
        "metadata": {
            "ideType": "ANTIGRAVITY",
            "ideVersion": version,
            "platform": "WINDOWS_AMD64",
            "pluginType": "GEMINI"
        }
    });
    http_post_json(&format!("{host}/v1internal:loadCodeAssist"), access_token, &body, version)
}

fn collect_buckets(v: &Value, out: &mut Vec<Value>) {
    match v {
        Value::Object(o) => {
            if let Some(id) = o.get("bucketId").and_then(Value::as_str) {
                out.push(json!({
                    "bucketId": id,
                    "window": o.get("window"),
                    "remainingFraction": o.get("remainingFraction").cloned().unwrap_or(Value::Null),
                    "resetTime": o.get("resetTime").cloned().unwrap_or(Value::Null),
                }));
            }
            for val in o.values() {
                collect_buckets(val, out);
            }
        }
        Value::Array(a) => {
            for val in a {
                collect_buckets(val, out);
            }
        }
        _ => {}
    }
}

fn format_reset_time(v: &Value) -> String {
    if let Some(num) = v.as_f64() {
        let secs = if num > 1e10 { num / 1000.0 } else { num };
        return chrono::DateTime::from_timestamp(secs as i64, 0)
            .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_default();
    }
    if let Some(s) = v.as_str() {
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s.trim()) {
            return dt.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string();
        }
        return s.trim().to_string();
    }
    String::new()
}

fn fraction_percent(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64().map(|f| (f * 100.0).round().clamp(0.0, 100.0)),
        Value::String(s) => s.trim().parse::<f64>().ok().map(|f| (f * 100.0).round().clamp(0.0, 100.0)),
        _ => None,
    }
}

/// 返回 (tier, 旧四档 portions, 原始 buckets)。原始 buckets 一并带出，
/// 供 read_quota 在旧四档全空时做新结构聚合兜底——不必再重打一次摘要请求。
fn read_quota_on(host: &str, access_token: &str, version: &str) -> Result<(String, Vec<Value>, Vec<Value>), String> {
    let loaded = load_code_assist(host, access_token, version)?;
    let tier = ["paidTier", "currentTier"]
        .iter()
        .find_map(|k| loaded[k]["name"].as_str().filter(|s| !s.is_empty()))
        .unwrap_or("")
        .to_string();
    // 实测：retrieveUserQuotaSummary 传空对象 {}（不是 project），返回 groups[].buckets[]
    // （window=weekly/5h、bucketId、remainingFraction、resetTime）。
    let summary = http_post_json(
        &format!("{host}/v1internal:retrieveUserQuotaSummary"),
        access_token,
        &json!({}),
        version,
    )?;
    let mut buckets = Vec::new();
    collect_buckets(&summary, &mut buckets);
    let mut portions = Vec::new();
    for (id, label) in QUOTA_BUCKETS {
        let Some(b) = buckets.iter().find(|b| b["bucketId"].as_str() == Some(id)) else {
            continue;
        };
        let Some(left) = fraction_percent(&b["remainingFraction"]) else {
            continue;
        };
        let reset = format_reset_time(&b["resetTime"]);
        portions.push(json!({
            "label": label,
            "pool": label,
            "left": left,
            "total": 100.0,
            "used": 100.0 - left,
            "unit": "%",
            "expires_on": reset,
        }));
    }
    Ok((tier, portions, buckets))
}

/// 新版响应的兜底聚合（2026-12-01 prod 实测）：prod 的 retrieveUserQuotaSummary
/// 不再给 gemini-5h/gemini-weekly/3p-5h/3p-weekly 四个聚合 id，改成按模型拆
/// （gemini-3.8-flash-high/…、claude-sonnet-4-6、gpt-oss-120b-medium…），且说明里写明
/// 「每组各带 per-week 与 per-5-hour 两道帽，这里只显示最接近用满的那一档」。
/// 按 bucketId 前缀分成 Gemini / 3p 两池，每池取 remainingFraction 最小的那笔，
/// 用它的 resetTime 当该池窗口到期——与旧四档的「最紧一档」口径一致。
/// 注意：2026-12-01 实测 **prod 的 bucket 没有 window 字段**（只有 daily 有），
/// 所以这条对当前 prod 不生效（返回 None），出数靠 read_quota 降级到 daily。
/// 它只在某个 host 给出「按模型拆 + 带 window」的形状时才兜底（如沙箱将来也改）。
fn aggregate_model_buckets(buckets: &[Value]) -> Option<Vec<Value>> {
    // 有任何旧聚合 id 就不用这条兜底（read_quota_on 已按旧口径出数）
    if buckets.iter().any(|b| {
        matches!(
            b["bucketId"].as_str(),
            Some("gemini-5h") | Some("gemini-weekly") | Some("3p-5h") | Some("3p-weekly")
        )
    }) {
        return None;
    }
    // 只认带 window 字段的新结构；完全没有 window 就不猜，避免把别的形状误聚合
    let with_window: Vec<&Value> = buckets
        .iter()
        .filter(|b| b["window"].as_str().is_some())
        .collect();
    if with_window.is_empty() {
        return None;
    }
    let pools: [(&str, &str, &[&str]); 2] = [
        ("Gemini 模型", "gemini", &["gemini"]),
        ("Claude / GPT 模型", "3p", &["claude", "gpt", "3p"]),
    ];
    let mut out = Vec::new();
    for (label, _short, prefixes) in pools {
        let pool_buckets: Vec<&Value> = with_window
            .iter()
            .copied()
            .filter(|b| {
                let id = b["bucketId"].as_str().unwrap_or("").to_lowercase();
                prefixes.iter().any(|p| id.starts_with(p))
            })
            .collect();
        if pool_buckets.is_empty() {
            continue;
        }
        // 同池内按 window 分组（weekly / 5h），各取最紧的一笔
        for (window, win_label) in [("weekly", "每周额度"), ("5h", "5 小时额度")] {
            let best = pool_buckets
                .iter()
                .filter(|b| b["window"].as_str() == Some(window))
                .filter_map(|b| {
                    let frac = b["remainingFraction"].as_f64()?;
                    Some((frac, b))
                })
                .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
            if let Some((frac, b)) = best {
                let left = (frac * 100.0).round().clamp(0.0, 100.0);
                out.push(json!({
                    "label": format!("{label} · {win_label}"),
                    "pool": format!("{label} · {win_label}"),
                    "left": left,
                    "total": 100.0,
                    "used": 100.0 - left,
                    "unit": "%",
                    "expires_on": format_reset_time(&b["resetTime"]),
                }));
            }
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

/// 逐个 host 试新结构聚合，返回第一个能聚出四档的 (tier, portions)。
/// 各 host 的原始 bucket 已由 read_quota_on 带出，这里不重打请求。
/// prod 无 window 会聚不出（None）→ 自动轮到 daily；哪个 host 带 window 就用哪个。
#[cfg(test)]
fn pick_aggregated(candidates: &[(String, Vec<Value>)]) -> Option<(String, Vec<Value>)> {
    candidates.iter().find_map(|(tier, buckets)| {
        aggregate_model_buckets(buckets).map(|portions| (tier.clone(), portions))
    })
}

/// 读额度：换 token → loadCodeAssist → retrieveUserQuotaSummary。
/// prod（cloudcode-pa）在 2026-12-01 后只给按模型的 bucket（且无 window 字段），
/// 旧四档 id 匹配不上时全是 null——不能把这种「成功但全空」当结果返回，
/// 要降级去试沙箱端点（daily 仍保留旧四档）。两边都没有旧四档时，再用各 host
/// 已拿到的原始 bucket 试新结构聚合兜底（复用，不重打请求）。
/// 返回 (tier, portions, from_sandbox)。当 prod 不可用或四档全空而降级到 daily
/// 沙箱端点时，from_sandbox 为 true，界面据此标明来源是沙箱回退而非正式实时值。
fn read_quota(payload: &Payload) -> Result<(String, Vec<Value>, bool), String> {
    let rt = payload.clean_refresh_token();
    if rt.is_empty() {
        return Err("凭据里没有 refresh_token".into());
    }
    let (access, _, _) = refresh_access_token(rt)?;
    let version = detect_ide_version();
    // 收集各 host 的诊断与「200 但旧四档全空」时留下的原始 bucket+tier，
    // 报错时全部拼上（不再被后一个 host 的错误覆盖掉降级线索）。
    let mut notes: Vec<String> = Vec::new();
    let mut candidates: Vec<(String, Vec<Value>, bool)> = Vec::new();
    for host in CODE_ASSIST_HOSTS {
        let is_sandbox = host.contains("daily-cloudcode-pa");
        match read_quota_on(host, &access, &version) {
            Ok((tier, portions, buckets)) => {
                // 旧口径有数：直接用（daily 或未来恢复的 prod 都走这条）
                if portions.iter().any(|p| p["left"].as_f64().is_some()) {
                    return Ok((tier, portions, is_sandbox));
                }
                notes.push(format!(
                    "{host} 返回 200 但四档额度全空（疑似新版按模型 bucket），已降级重试"
                ));
                candidates.push((tier, buckets, is_sandbox));
            }
            Err(e) => notes.push(e),
        }
    }
    // 旧四档都没拿到：逐 host 试新结构聚合（prod 无 window 跳过，轮到 daily）
    if let Some((tier, portions, is_sandbox)) = candidates.iter().find_map(|(tier, buckets, is_sandbox)| {
        aggregate_model_buckets(buckets).map(|portions| (tier.clone(), portions, *is_sandbox))
    }) {
        return Ok((tier, portions, is_sandbox));
    }
    Err(if notes.is_empty() {
        "两个端点都没有返回可用的额度数据".into()
    } else {
        notes.join("；")
    })
}

/// 命令入口：读某张卡的额度并写回。
pub(crate) fn refresh_quota(name: &str) -> Result<Value, String> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let meta = card(name)?;
    let email = meta["quota_user_id"].as_str().unwrap_or("").trim().to_string();
    if email.is_empty() {
        return Err("该账号尚未登记登录凭据".into());
    }
    let payload = snapshot_for_email(&email)?;
    let (tier, portions, from_sandbox) = read_quota(&payload)?;
    // 最紧一档 = 剩余百分比最低的那档（作概览数字）
    let tightest = portions
        .iter()
        .filter_map(|p| p["left"].as_f64())
        .fold(None::<f64>, |acc, x| Some(match acc {
            Some(a) => a.min(x),
            None => x,
        }));
    let tightest_reset = portions
        .iter()
        .find(|p| p["left"].as_f64() == tightest)
        .and_then(|p| p["expires_on"].as_str())
        .unwrap_or("")
        .to_string();
    let q = crate::local_quota::Quota {
        user_id: email.clone(),
        account: if tier.is_empty() { email.clone() } else { format!("{email} · {tier}") },
        user_type: tier.clone(),
        left: tightest,
        total: Some(100.0),
        expires_on: tightest_reset,
        exceeded: false,
        portions: portions.clone(),
        groups: portions
            .iter()
            .map(|p| json!({
                "name": p["label"].as_str().unwrap_or(""),
                "unit": "%",
                "left": p["left"].clone(),
                "total": 100.0,
                "used": p["used"].clone(),
                "items": [p.clone()],
            }))
            .collect(),
        plan_name: tier,
        unit: "%".into(),
        kind: "full".into(),
        used: 0.0,
        sessions: 0,
        last_active: String::new(),
        source: if from_sandbox { "partial" } else { "server" }.into(),
        live_error: String::new(),
        auth_from: if from_sandbox { "凭据管理器 · 沙箱端点回退" } else { "凭据管理器" }.into(),
        granted_total: None,
        trend: Value::Null,
    };
    let latest = card(name)?;
    if latest["quota_user_id"].as_str().unwrap_or("") != email {
        return Err("账号登录已变化，请重新读取".into());
    }
    let next = crate::local_quota::apply(&latest, &q);
    reg::save_instance_checked(APP, &next)?;
    Ok(json!({
        "msg": format!(
            "额度已更新：最紧一档剩 {}%{}",
            tightest.map(|t| t as i64).unwrap_or(0),
            if from_sandbox { "（来自 daily 沙箱端点回退）" } else { "" }
        ),
        "quota_state": "ready",
    }))
}

// ---------------------------------------------------------------------------
// 阶段 3：OAuth 浏览器授权（PKCE + 本地回调服务器）
// ---------------------------------------------------------------------------

const OAUTH_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const OAUTH_SCOPES: &str = "openid email profile https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/cclog https://www.googleapis.com/auth/experimentsandconfigs";

/// 系统密码学随机源。失败时拒绝，不退回可预测随机数。
#[cfg(windows)]
fn secure_random(bytes: &mut [u8]) -> Result<(), String> {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(algorithm: *mut std::ffi::c_void, buffer: *mut u8, len: u32, flags: u32) -> i32;
    }
    let len = u32::try_from(bytes.len()).map_err(|_| "随机数长度超限".to_string())?;
    let status = unsafe { BCryptGenRandom(std::ptr::null_mut(), bytes.as_mut_ptr(), len, 2) };
    if status < 0 { Err("系统安全随机数不可用".into()) } else { Ok(()) }
}
#[cfg(not(windows))]
fn secure_random(bytes: &mut [u8]) -> Result<(), String> {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(bytes))
        .map_err(|e| format!("随机数不可用：{e}"))
}

fn b64url(bytes: &[u8]) -> String {
    secrets::b64_encode(bytes).trim_end_matches('=').replace('+', "-").replace('/', "_")
}

fn random_token(len: usize) -> String {
    let mut b = vec![0u8; len];
    if secure_random(&mut b).is_err() {
        return String::new();
    }
    b64url(&b)
}

struct OAuthFlow {
    id: String,
    status: &'static str,
    detail: String,
}

impl OAuthFlow {
    fn waiting(&self, id: &str) -> bool { self.id == id && self.status == "waiting" }
    fn result(&self) -> Value { json!({ "status": self.status, "detail": self.detail }) }
}

static OAUTH: Mutex<Option<OAuthFlow>> = Mutex::new(None);

fn oauth_slot() -> std::sync::MutexGuard<'static, Option<OAuthFlow>> {
    OAUTH.lock().unwrap_or_else(|e| e.into_inner())
}

fn oauth_status(id: &str, cancel: bool) -> Value {
    let mut slot = oauth_slot();
    if let Some(f) = slot.as_mut().filter(|f| f.id == id) {
        if cancel && f.waiting(id) {
            f.status = "cancelled";
            f.detail = "已取消登录".into();
        }
        return f.result();
    }
    json!({ "status": "cancelled", "detail": "这次登录已结束，可以重新登录。" })
}

pub(crate) fn open_browser(url: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        #[link(name = "shell32")]
        unsafe extern "system" {
            fn ShellExecuteW(hwnd: isize, verb: *const u16, file: *const u16, params: *const u16,
                dir: *const u16, show: i32) -> isize;
        }
        let url: Vec<u16> = url.encode_utf16().chain(Some(0)).collect();
        let verb: Vec<u16> = "open".encode_utf16().chain(Some(0)).collect();
        let result = unsafe { ShellExecuteW(0, verb.as_ptr(), url.as_ptr(), std::ptr::null(), std::ptr::null(), 1) };
        if result <= 32 { return Err("系统未能打开默认浏览器".into()); }
    }
    #[cfg(not(windows))]
    {
        let program = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        std::process::Command::new(program).arg(url).spawn().map_err(|_| "无法打开默认浏览器")?;
    }
    Ok(())
}

/// authorization_code 换 access_token + refresh_token + id_token。
fn token_lifetime(response: &Value) -> i64 {
    response["expires_in"].as_i64().unwrap_or(3600).clamp(0, 86400)
}

fn exchange_code(code: &str, verifier: &str, redirect: &str) -> Result<(String, String, Option<String>, i64), String> {
    let form = format!(
        "grant_type=authorization_code&client_id={}&client_secret={}&redirect_uri={}&code={}&code_verifier={}",
        urlencode(OAUTH_CLIENT_ID),
        urlencode(OAUTH_CLIENT_SECRET),
        urlencode(redirect),
        urlencode(code),
        urlencode(verifier)
    );
    let res = agent()
        .post(TOKEN_ENDPOINT)
        .set("Content-Type", "application/x-www-form-urlencoded")
        .set("Accept", "application/json")
        .send_string(&form);
    let (status, text) = match res {
        Ok(r) => (r.status(), r.into_string().unwrap_or_default()),
        Err(ureq::Error::Status(code, r)) => (code, r.into_string().unwrap_or_default()),
        Err(e) => return Err(format!("授权码交换失败：{e}")),
    };
    if status >= 400 {
        let msg = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["error_description"].as_str().or_else(|| v["error"].as_str()).map(str::to_string))
            .unwrap_or_else(|| text.chars().take(160).collect());
        return Err(format!("授权码交换被拒（{status}）：{msg}"));
    }
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("授权码交换响应不是 JSON：{e}"))?;
    let access = v["access_token"].as_str().unwrap_or("").trim().to_string();
    let refresh = v["refresh_token"].as_str().unwrap_or("").trim().to_string();
    if access.is_empty() || refresh.is_empty() {
        return Err("授权码交换没有返回 access_token 或 refresh_token".into());
    }
    Ok((access, refresh, v["id_token"].as_str().map(str::to_string), token_lifetime(&v)))
}

fn oauth_identity(access_token: String, refresh_token: String, id_token: Option<String>, lifetime: i64) -> Result<(String, Payload), String> {
    let email = match id_token.as_deref().and_then(email_from_id_token) {
        Some(email) => email,
        None => google_email(&access_token)?,
    };
    let expiry = (chrono::Utc::now() + chrono::Duration::seconds(lifetime)).to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
    let payload = Payload {
        token: Token {
            access_token,
            token_type: "Bearer".to_string(),
            refresh_token,
            expiry,
            extra: Default::default(),
        },
        auth_method: "consumer".to_string(),
        id_token,
        id_token_email: Some(email.clone()),
        extra: Default::default(),
    };
    Ok((email, payload))
}

fn oauth_start(name: &str, open: impl FnOnce(&str) -> Result<(), String>) -> Result<Value, String> {
    if !name.is_empty() && reg::bad_account_name(name).is_some() {
        return Err("账号名称无效".into());
    }
    let state = random_token(32);
    let verifier = random_token(64);
    if state.is_empty() || verifier.is_empty() {
        return Err("无法生成安全随机数，无法授权".into());
    }
    let challenge = b64url(&crate::wbproxy::sha256(verifier.as_bytes()));

    let server = tiny_http::Server::http("127.0.0.1:0").map_err(|e| format!("启动回调监听失败：{e}"))?;
    let port = server.server_addr().to_ip().ok_or("获取回调端口失败")?.port();
    let redirect = format!("http://127.0.0.1:{port}/oauth-callback");
    let url = format!(
        "{OAUTH_AUTH_URL}?client_id={}&redirect_uri={}&response_type=code&scope={}&code_challenge={}&code_challenge_method=S256&state={}&access_type=offline&prompt=consent",
        urlencode(OAUTH_CLIENT_ID),
        urlencode(&redirect),
        urlencode(OAUTH_SCOPES),
        urlencode(&challenge),
        urlencode(&state),
    );
    let id = state.clone();
    *oauth_slot() = Some(OAuthFlow { id: id.clone(), status: "waiting", detail: String::new() });
    let name = name.to_owned();
    std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(600);
        while oauth_slot().as_ref().is_some_and(|f| f.waiting(&state)) {
            let (status, detail) = if std::time::Instant::now() >= deadline {
                ("timeout", "登录链接已过期，请重新登录。".to_owned())
            } else {
                match server.recv_timeout(Duration::from_millis(250)) {
                    Ok(None) => continue,
                    Err(_) => ("error", "无法接收登录结果，请重试。".to_owned()),
                    Ok(Some(req)) => {
                        let (path, query) = req.url().split_once('?').unwrap_or((req.url(), ""));
                        if path != "/oauth-callback" || query_param(query, "state").as_deref() != Some(state.as_str()) {
                            let _ = req.respond(tiny_http::Response::empty(400));
                            continue;
                        }
                        let outcome = if query_param(query, "error").as_deref() == Some("access_denied") {
                            Err(("cancelled", "你已在 Google 取消登录。".to_owned()))
                        } else if let Some(code) = query_param(query, "code") {
                            exchange_code(&code, &verifier, &redirect)
                                .and_then(|(at, rt, idt, lifetime)| oauth_identity(at, rt, idt, lifetime))
                                .map_err(|_| ("error", "无法完成 Google 授权，请检查网络后重试。".to_owned()))
                        } else {
                            Err(("error", "Google 未完成授权，请重试。".to_owned()))
                        };
                        // Cancellation/replacement and registration share one commit point.
                        let _guard = outcome.is_ok().then(|| LOCK.lock().unwrap_or_else(|e| e.into_inner()));
                        let mut slot = oauth_slot();
                        let Some(flow) = slot.as_mut().filter(|f| f.waiting(&state)) else {
                            let _ = req.respond(tiny_http::Response::from_string("Login cancelled."));
                            break;
                        };
                        let (status, detail) = match outcome {
                            Ok((email, payload)) => {
                                match register(&name, &email, &payload) {
                                    Ok(_) => { invalidate(); ("success", email) }
                                    Err(msg) => ("error", msg),
                                }
                            }
                            Err(e) => e,
                        };
                        flow.status = status;
                        flow.detail = detail;
                        drop(slot);
                        drop(_guard);
                        let msg = match status {
                            "success" => "登录成功，账号已保存。可以关闭此页，返回驾驶舱。",
                            "cancelled" => "已取消登录。可以关闭此页，返回驾驶舱。",
                            _ => "登录失败。请返回驾驶舱查看原因。",
                        };
                        let _ = req.respond(tiny_http::Response::from_string(msg).with_header(
                            tiny_http::Header::from_bytes("Content-Type", "text/plain; charset=utf-8").unwrap()));
                        break;
                    }
                }
            };
            if let Some(flow) = oauth_slot().as_mut().filter(|f| f.waiting(&state)) {
                flow.status = status;
                flow.detail = detail;
            }
            break;
        }
    });
    let opened = open(&url).is_ok();
    Ok(json!({ "flow_id": id, "url": url, "opened": opened, "port": port }))
}

fn query_param(q: &str, key: &str) -> Option<String> {
    q.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        if k == key { Some(percent_decode(v)) } else { None }
    })
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------------------------------------------------------------------
// 命令分发
// ---------------------------------------------------------------------------

pub fn onboarding_action(payload: &Value) -> bool {
    payload["app"] == APP && matches!(payload["action"].as_str(), Some(
        "antigravity_capture" | "antigravity_import" | "antigravity_oauth_start" |
        "antigravity_oauth_cancel" | "antigravity_oauth_status" | "new_instance"))
}

pub fn action(act: &str, p: &Value) -> Option<Value> {
    if p["app"] != APP {
        return None;
    }
    let supported = matches!(
        act,
        "antigravity_accounts"
            | "antigravity_capture"
            | "antigravity_import"
            | "antigravity_status"
            | "antigravity_switch"
            | "antigravity_remove"
            | "new_instance"
            | "auth_switch"
            | "swap_set"
            | "delete"
            | "local_read"
            | "pull_local"
            | "quota_refresh"
            | "restore"
            | "antigravity_oauth_start"
            | "antigravity_oauth_status"
            | "antigravity_oauth_cancel"
    );
    if !supported {
        return None;
    }
    let name = p["name"].as_str().unwrap_or("");
    let force = p["force"].as_bool().unwrap_or(false);
    let result: Result<Value, Value> = match act {
        "antigravity_accounts" => Ok(catalog()),
        "antigravity_capture" | "new_instance" => capture(name).map_err(failure),
        "antigravity_import" => import(name, p).map_err(failure),
        "antigravity_status" => card(name).map(|m| json!({ "antigravity_auth": status(&m) })).map_err(failure),
        "antigravity_switch" | "auth_switch" | "swap_set" | "restore" => materialize(name, force),
        "antigravity_remove" | "delete" => unregister(name).map_err(failure),
        "local_read" | "pull_local" | "quota_refresh" => refresh_quota(name).map_err(failure),
        "antigravity_oauth_start" => oauth_start(name, open_browser).map_err(failure),
        "antigravity_oauth_status" | "antigravity_oauth_cancel" => Ok(oauth_status(
            p["flow_id"].as_str().unwrap_or(""), act == "antigravity_oauth_cancel")),
        _ => Err(failure("Antigravity 共享本机登录态，请用账号登录管理")),
    };
    Some(match result {
        Ok(mut v) => {
            v["ok"] = json!(true);
            v
        }
        Err(v) => v,
    })
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_uses_identity_and_preserves_old_card_names() {
        let cards = vec![json!({"name":"工作", "quota_user_id":"me@example.com"}),
                         json!({"name":"other@example.com","quota_user_id":"someone@example.com"})];
        assert_eq!(registration_name("", "ME@example.com", &cards).unwrap(), "工作");
        assert_eq!(registration_name("", "New@example.com", &cards).unwrap(), "new@example.com");
        assert_eq!(registration_name("", "other@example.com", &cards).unwrap(), "Google 账号 1");
        assert!(registration_name("工作", "other@example.com", &cards).is_err());
    }

    #[test]
    fn backups_use_identity_and_access_from_the_refreshed_session() {
        let backup = json!({"token":{"refresh_token":"fixture|project","access_token":"stale"},
            "id_token_email":"stale@example.com"});
        let parsed = import_payload(&backup).unwrap();
        let (email, verified) = oauth_identity("fresh".into(), parsed.clean_refresh_token().into(),
            Some(jwt_with_email("fresh@example.com")), 1200).unwrap();
        assert_eq!(verified.token.access_token, "fresh");
        assert_eq!(verified.email(), Some(email));
        assert_eq!(verified.id_token_email.as_deref(), Some("fresh@example.com"));
        assert_eq!(import_payload(&json!({"refresh_token":"flat"})).unwrap().clean_refresh_token(), "flat");
        assert!(import_payload(&json!({"email":"x@example.com"})).is_err());
    }

    #[test]
    fn loopback_login_cancels_only_the_matching_flow_without_a_browser() {
        let first = oauth_start("", |_| Err("mock opener".into())).unwrap();
        assert_eq!(first["opened"], false);
        let id1 = first["flow_id"].as_str().unwrap();
        assert_eq!(oauth_status(id1, true)["status"], "cancelled");
        let second = oauth_start("", |_| Ok(())).unwrap();
        let id2 = second["flow_id"].as_str().unwrap();
        let callback = format!("http://127.0.0.1:{}/oauth-callback", second["port"]);
        let http = ureq::AgentBuilder::new().try_proxy_from_env(false).timeout(Duration::from_secs(3)).build();
        assert!(http.get(&format!("{callback}?state=wrong&error=access_denied")).call().is_err());
        assert_eq!(oauth_status(id1, true)["status"], "cancelled");
        assert_eq!(oauth_status(id2, false)["status"], "waiting");
        http.get(&format!("{callback}?state={id2}&error=access_denied")).call().unwrap();
        assert_eq!(oauth_status(id2, false)["status"], "cancelled");
    }

    /// 2026-12-01 prod 实测的新结构：按模型拆 bucket（无旧四档 id），
    /// 带 window 字段。聚合应按「池 × window」出四档，各取最紧一笔。
    #[test]
    fn model_buckets_aggregate_into_the_four_legacy_tiers() {
        let buckets = vec![
            json!({"bucketId":"gemini-3.8-flash-high","window":"5h","remainingFraction":0.9,"resetTime":"2026-12-01T17:30:11Z"}),
            json!({"bucketId":"gemini-3.8-flash-low","window":"5h","remainingFraction":0.5,"resetTime":"2026-12-01T17:30:11Z"}),
            json!({"bucketId":"gemini-3.8-flash-medium","window":"weekly","remainingFraction":0.95,"resetTime":"2026-12-08T06:19:04Z"}),
            json!({"bucketId":"claude-sonnet-4-6","window":"5h","remainingFraction":1,"resetTime":"2026-12-01T17:30:11Z"}),
            json!({"bucketId":"claude-opus-4-6-thinking","window":"weekly","remainingFraction":0.5538384,"resetTime":"2026-12-02T06:58:13Z"}),
            json!({"bucketId":"gpt-oss-120b-medium","window":"weekly","remainingFraction":0.7,"resetTime":"2026-12-02T06:58:13Z"}),
        ];
        let out = aggregate_model_buckets(&buckets).expect("should aggregate");
        assert_eq!(out.len(), 4, "两池 × 两窗 = 四档");
        let by_label = |name: &str| out.iter().find(|p| p["label"].as_str() == Some(name)).cloned().unwrap();
        // Gemini 5h：0.9 与 0.5 取最紧的 0.5
        assert_eq!(by_label("Gemini 模型 · 5 小时额度")["left"].as_f64(), Some(50.0));
        // Gemini weekly：只有一笔 0.95
        assert_eq!(by_label("Gemini 模型 · 每周额度")["left"].as_f64(), Some(95.0));
        // 3p weekly：0.5538 与 0.7 取最紧 ≈ 55.38 → round = 55
        assert_eq!(by_label("Claude / GPT 模型 · 每周额度")["left"].as_f64(), Some(55.0));
        // 3p 5h：只有 1.0
        assert_eq!(by_label("Claude / GPT 模型 · 5 小时额度")["left"].as_f64(), Some(100.0));
    }

    /// 旧四档还在（daily 端点形状）时**不许**聚合兜底插手，保持原口径。
    #[test]
    fn legacy_buckets_skip_the_model_aggregation() {
        let buckets = vec![
            json!({"bucketId":"gemini-weekly","window":"weekly","remainingFraction":0.9495}),
            json!({"bucketId":"gemini-5h","window":"5h","remainingFraction":0.983}),
            json!({"bucketId":"3p-weekly","window":"weekly","remainingFraction":0.5538}),
            json!({"bucketId":"3p-5h","window":"5h","remainingFraction":1.0}),
        ];
        assert!(aggregate_model_buckets(&buckets).is_none());
    }

    /// 完全没有 window 字段的形状不猜，避免误聚合未知接口。
    #[test]
    fn shape_without_window_is_not_aggregated() {
        let buckets = vec![json!({"bucketId":"weird-bucket","remainingFraction":0.5})];
        assert!(aggregate_model_buckets(&buckets).is_none());
    }

    /// 真实场景：prod 按模型拆但**无 window**（聚不出），daily 按模型拆**带 window**。
    /// pick_aggregated 应跳过 prod、用 daily 聚出四档，并带回 daily 的 tier。
    #[test]
    fn pick_aggregated_falls_through_windowless_prod_to_windowed_daily() {
        let prod = vec![
            json!({"bucketId":"gemini-3.8-flash-high","remainingFraction":0.9,"resetTime":"2026-12-01T17:30:11Z"}),
            json!({"bucketId":"claude-opus-4-6-thinking","remainingFraction":0.55,"resetTime":"2026-12-02T06:58:13Z"}),
        ];
        let daily = vec![
            json!({"bucketId":"gemini-3.8-flash-high","window":"5h","remainingFraction":0.9,"resetTime":"2026-12-01T17:30:11Z"}),
            json!({"bucketId":"gemini-3.8-flash-medium","window":"weekly","remainingFraction":0.95,"resetTime":"2026-12-08T06:19:04Z"}),
            json!({"bucketId":"claude-sonnet-4-6","window":"5h","remainingFraction":1.0,"resetTime":"2026-12-01T17:30:11Z"}),
            json!({"bucketId":"claude-opus-4-6-thinking","window":"weekly","remainingFraction":0.55,"resetTime":"2026-12-02T06:58:13Z"}),
        ];
        let mut parsed = Vec::new();
        collect_buckets(&json!({"groups": [{"buckets": daily}]}), &mut parsed);
        let candidates = vec![
            ("prod-tier".to_string(), prod),
            ("daily-tier".to_string(), parsed),
        ];
        let (tier, portions) = pick_aggregated(&candidates).expect("daily 应能聚出四档");
        assert_eq!(tier, "daily-tier", "应取聚成功那个 host 的 tier");
        assert_eq!(portions.len(), 4);
    }

    /// 两个 host 都无 window（当前 prod 形状落到 daily 也改了的最坏情况）：
    /// 不猜，返回 None，让 read_quota 走报错而不是误聚合。
    #[test]
    fn pick_aggregated_none_when_all_windowless() {
        let candidates = vec![
            ("prod".to_string(), vec![json!({"bucketId":"gemini-3.8-flash-high","remainingFraction":0.9})]),
            ("daily".to_string(), vec![json!({"bucketId":"claude-opus-4-6-thinking","remainingFraction":0.5})]),
        ];
        assert!(pick_aggregated(&candidates).is_none());
    }

    fn stub_token() -> Token {
        Token {
            access_token: String::new(),
            token_type: "Bearer".into(),
            refresh_token: "1//x".into(),
            expiry: String::new(),
            extra: Default::default(),
        }
    }

    fn stub_payload() -> Payload {
        Payload {
            token: stub_token(),
            auth_method: "consumer".into(),
            id_token: None,
            id_token_email: None,
            extra: Default::default(),
        }
    }

    fn jwt_with_email(email: &str) -> String {
        let body = b64url_encode(format!(r#"{{"email":"{email}"}}"#).as_bytes());
        format!("e30.{body}.sig")
    }

    #[test]
    fn b64url_decodes_jwt_payload_without_padding() {
        // "eyJlbWFpbCI6InhAeS5jb20ifQ" = base64url({"email":"x@y.com"})，无 padding
        let bytes = b64url_decode("eyJlbWFpbCI6InhAeS5jb20ifQ").unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["email"], "x@y.com");
    }

    #[test]
    fn email_extracted_from_id_token() {
        assert_eq!(email_from_id_token(&jwt_with_email("someone@gmail.com")).as_deref(), Some("someone@gmail.com"));
    }

    #[test]
    fn refresh_token_splits_project_id_suffix() {
        let p = Payload {
            token: Token { refresh_token: "1//0gAbCdEf|rising-fact-p41fc".into(), ..stub_token() },
            ..stub_payload()
        };
        assert_eq!(p.clean_refresh_token(), "1//0gAbCdEf");
    }

    #[test]
    fn payload_without_identity_has_no_email() {
        assert!(stub_payload().email().is_none());
    }

    #[test]
    fn parse_payload_rejects_missing_refresh_token() {
        let bad = r#"{"token":{"access_token":"a"},"auth_method":"consumer"}"#;
        assert!(parse_payload(bad).is_err());
        let good = r#"{"token":{"refresh_token":"1//x"},"auth_method":"consumer","id_token":"e30.e30.e30"}"#;
        assert!(parse_payload(good).is_ok());
    }

    /// 2026-11-04 本机凭据：没有 id_token，邮箱在 id_token_email，token 里还有 expires_in。
    #[test]
    fn parse_payload_reads_id_token_email_and_keeps_unknown_fields() {
        let raw = r#"{"token":{"access_token":"ya29.x","token_type":"Bearer","refresh_token":"1//x","expiry":"2026-11-04T18:00:00.000Z","expires_in":3599},"auth_method":"consumer","id_token_email":"user@example.com"}"#;
        let p = parse_payload(raw).unwrap();
        assert_eq!(p.email().as_deref(), Some("user@example.com"));
        // 切号写回不能把官方字段抹掉，否则下一次又认不出本机账号。
        let back = serde_json::to_value(&p).unwrap();
        assert_eq!(back["id_token_email"], "user@example.com");
        assert_eq!(back["token"]["expires_in"].as_i64(), Some(3599));
    }

    #[test]
    fn email_falls_back_to_jwt_id_token() {
        let p = Payload { id_token: Some(jwt_with_email("old@example.com")), ..stub_payload() };
        assert_eq!(p.email().as_deref(), Some("old@example.com"));
    }

    #[test]
    fn invalid_id_token_email_falls_back_to_jwt() {
        let p = Payload {
            id_token_email: Some("not-an-email".into()),
            id_token: Some(jwt_with_email("old@example.com")),
            ..stub_payload()
        };
        assert_eq!(p.email().as_deref(), Some("old@example.com"));
    }

    #[test]
    fn with_email_backfills_snapshot_identity() {
        let p = stub_payload().with_email("user@example.com");
        assert_eq!(p.email().as_deref(), Some("user@example.com"));
        let back = serde_json::to_value(&p).unwrap();
        assert_eq!(back["id_token_email"], "user@example.com");
    }

    #[test]
    fn proxy_address_accepts_plain_and_scheme_forms() {
        assert_eq!(proxy_address("127.0.0.1:7897").as_deref(), Some("http://127.0.0.1:7897"));
        assert_eq!(proxy_address("http://127.0.0.1:7897").as_deref(), Some("http://127.0.0.1:7897"));
        // 多协议写法优先取 https= 那一段
        assert_eq!(
            proxy_address("http=127.0.0.1:7897;https=127.0.0.1:7898").as_deref(),
            Some("http://127.0.0.1:7898")
        );
        assert!(proxy_address("").is_none());
        assert!(proxy_address("bad address").is_none());
    }

    #[test]
    fn asar_version_reads_root_manifest_beyond_the_first_half_megabyte() {
        let dependency = br#"{"version":"0.1.0"}"#;
        let offset = 600 * 1024;
        let manifest = br#"{"version":"2.35.1"}"#;
        let index = json!({"files":{"package.json":{
            "offset":offset.to_string(),"size":manifest.len()
        }}}).to_string();
        let padded = (index.len() + 3) & !3;
        let data_start = 16 + padded;
        let mut archive = vec![0; data_start + offset];
        archive[0..4].copy_from_slice(&4u32.to_le_bytes());
        archive[4..8].copy_from_slice(&((8 + padded) as u32).to_le_bytes());
        archive[8..12].copy_from_slice(&((4 + padded) as u32).to_le_bytes());
        archive[12..16].copy_from_slice(&(index.len() as u32).to_le_bytes());
        archive[16..16 + index.len()].copy_from_slice(index.as_bytes());
        archive[data_start..data_start + dependency.len()].copy_from_slice(dependency);
        archive.extend_from_slice(manifest);
        assert_eq!(asar_app_version(&archive).as_deref(), Some("2.35.1"));
        archive.pop();
        assert_eq!(asar_app_version(&archive), None);
        assert_eq!(asar_app_version(&archive[..8]), None);
    }

    fn b64url_encode(bytes: &[u8]) -> String {
        let std = secrets::b64_encode(bytes);
        std.trim_end_matches('=').replace('+', "-").replace('/', "_")
    }

    #[test]
    fn prism_requires_cdp_respects_installation_and_enabled_flag() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        assert!(!prism_requires_cdp(home), "未安装 Obsidian Prism 时不应加参数");

        let plugin_dir = home.join(".gemini").join("config").join("plugins").join("obsidian-prism");
        fs::create_dir_all(&plugin_dir).unwrap();
        fs::write(plugin_dir.join("plugin.json"), r#"{"name":"obsidian-prism"}"#).unwrap();
        assert!(prism_requires_cdp(home), "已安装且未配置禁用时应加参数");

        let cfg = home.join(".gemini").join("config").join("config.json");
        fs::write(&cfg, r#"{"plugins":{"obsidian-prism":{"enabled":true}}}"#).unwrap();
        assert!(prism_requires_cdp(home), "显式启用时应加参数");

        fs::write(&cfg, r#"{"plugins":{"obsidian-prism":{"enabled":false}}}"#).unwrap();
        assert!(!prism_requires_cdp(home), "显式禁用时不应加参数");
    }

    /// 真机端到端：拿保管箱里的真实凭据跑一遍 read_quota。
    /// 需要网络 + 已解锁的保管箱，默认忽略；改了降级/聚合逻辑后手动跑一次验收：
    /// `cargo test --bin agent-cockpit antigravity::tests::live_read_quota -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_read_quota() {
        crate::secrets::load();
        let email = std::env::var("AG_LIVE_EMAIL")
            .expect("需设置 AG_LIVE_EMAIL 指向保管箱里已有凭据的账号");
        let payload = snapshot_for_email(&email).expect("保管箱里应有该账号凭据");
        let (tier, portions, from_sandbox) = read_quota(&payload).expect("应能读到额度");
        println!("tier = {tier}, from_sandbox = {from_sandbox}");
        for p in &portions {
            println!(
                "  {} | left={:?} | expires={}",
                p["label"].as_str().unwrap_or("?"),
                p["left"].as_f64(),
                p["expires_on"].as_str().unwrap_or("")
            );
        }
        // 四档必须都拿到数：prod 按模型 bucket 时靠 daily 降级 + 新结构聚合兜底
        assert_eq!(portions.len(), 4, "应出四档额度");
        for p in &portions {
            assert!(
                p["left"].as_f64().is_some(),
                "「{}」这一档没有数值",
                p["label"].as_str().unwrap_or("?")
            );
        }
    }
}
