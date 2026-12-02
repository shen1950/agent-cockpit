//! 超级小爱的本机缓存身份适配。共享 HyperConnect 宿主只读，不保存凭据、不接管档案。
use crate::registry::{self as reg, AppDef};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub const NOTE: &str = "只读取本机加密账号快照与客户端积分缓存，未联网验证会话。账号在超级小爱客户端内切换；不接管小米互联档案，不支持自动换号/隔离多开。";
const MAX_BYTES: u64 = 4 * 1024 * 1024;
/// 只读查 kv 快照：不写库、不联网、只挑允许字段。
const QUOTA_SCRIPT: &str = r#"
import json,sqlite3,sys
con=sqlite3.connect('file:'+sys.argv[1]+'?mode=ro',uri=True)
rows=con.execute("select value from kv where key like 'commercialization.quota.v1:%'").fetchall()
out=[]
for (v,) in rows:
    if not v or len(v)>8192: continue
    try: d=json.loads(v)
    except Exception: continue
    out.append({k:d.get(k) for k in ('accountUserId','pointsLimit','pointsUsed','pointsRemaining','quotaResetAt','membershipLevelName','membershipType','status','observedAt','abnormal')})
print(json.dumps(out,ensure_ascii=False))
"#;

pub fn matches_app(app: &AppDef) -> bool {
    let name = app.name.to_lowercase().replace([' ', '-', '_'], "");
    if !matches!(name.as_str(), "超级小爱" | "小爱同学" | "xiaoai" | "superxiaoai") { return false; }
    app.exes.iter().any(|path| {
        let leaf = path.rsplit(['/', '\\']).next().unwrap_or("").to_lowercase();
        matches!(leaf.as_str(), "hyperconnect.exe" | "xiaoai.exe" | "超级小爱.exe")
    })
}
pub fn supports(app_id: &str) -> bool { reg::app_def(app_id).is_some_and(|app| matches_app(&app)) }
fn native_root() -> Result<PathBuf, String> {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).ok_or("缺少本机应用数据目录")?;
    if !base.is_absolute() { return Err("本机应用数据目录无效".into()); }
    Ok(base.join("MI/ContinuityApp"))
}
fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|_| "小爱账号快照尚不可读，请先在官方客户端登录")?;
    if !meta.is_file() || meta.len() > MAX_BYTES { return Err("小爱账号快照格式或大小不支持".into()); }
    std::fs::read(path).map_err(|_| "小爱账号快照暂不可读，请稍后重试".into())
}
fn uid(value: &Value) -> Option<String> {
    let s = value.as_str().map(str::to_string).or_else(|| value.as_u64().map(|n| n.to_string()))?;
    (s.len() >= 3 && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_digit())).then_some(s)
}
fn hash_uid(value: &str) -> String { crate::wbproxy::sha256(value.as_bytes()).iter().map(|b| format!("{b:02x}")).collect() }

/// 仅提取允许的身份字段；不能将快照、serviceTokens、passToken 或 allInfo 透传到界面。
fn identity_from_snapshot(snapshot: &Value) -> Result<Value, String> {
    let direct = uid(&snapshot["userId"]);
    let cached = uid(&snapshot["cachedUserInfo"]["userId"]);
    let native = snapshot["identityStorage"].as_str() == Some("native");
    let chosen = if native { cached.clone().ok_or("小爱只有身份摘要，尚无可验证的缓存账号")? }
        else { direct.clone().or_else(|| cached.clone()).ok_or("未读到小爱账号身份，请先在客户端登录")? };
    if direct.as_ref().is_some_and(|x| x != &chosen) || cached.as_ref().is_some_and(|x| x != &chosen) {
        return Err("小爱账号快照正在切换或存在冲突，未绑定任何账号".into());
    }
    let expected = snapshot["identityUserIdHash"].as_str().unwrap_or("");
    if native || !expected.is_empty() {
        if expected.len() != 64 || !expected.eq_ignore_ascii_case(&hash_uid(&chosen)) {
            return Err("小爱缓存账号与身份摘要不一致，未绑定任何账号".into());
        }
    } else {
        return Err("小爱快照缺少身份摘要校验依据，请重新登录后再读取".into());
    }
    let nickname = snapshot["cachedUserInfo"]["nickName"].as_str()
        .or_else(|| snapshot["nickName"].as_str()).unwrap_or("").trim();
    let account = if nickname.is_empty() { format!("小米账号 {}", &chosen[chosen.len().saturating_sub(4)..]) }
        else { nickname.chars().filter(|c| !c.is_control()).take(80).collect::<String>() };
    Ok(json!({"ok":true,"account":account,"user_id":chosen,"account_only":true,
        "source":"local-identity-cache","identity_only":true,"identity_cached":true,"session_verified":false,
        "left":Value::Null,"total":Value::Null,"expires_on":"","portions":[],"groups":[],
        "usage_only":false,"stale":false,"live_error":"","user_type":"","msg":NOTE}))
}

fn read_at(root: &Path) -> Result<Value, String> {
    let file = root.join("secure-storage/xiaomi_account.bin");
    let before = read_bounded(&file)?;
    if before.len() < 32 || &before[..3] != b"v10" { return Err("小爱加密账号格式已变化，未尝试猜测读取".into()); }
    let state: Value = serde_json::from_slice(&read_bounded(&root.join("Local State"))?)
        .map_err(|_| "小爱本机加密配置不可用")?;
    let wrapped = crate::secrets::b64_decode(state["os_crypt"]["encrypted_key"].as_str().ok_or("小爱缺少本机加密配置")?)
        .map_err(|_| "小爱加密配置格式不支持")?;
    let body = wrapped.strip_prefix(b"DPAPI").ok_or("小爱加密密钥封装不支持")?;
    let mut key = crate::secrets::dpapi_open(&crate::secrets::b64_encode(body))
        .map_err(|_| "无法以当前Windows账户读取小爱加密配置")?;
    if key.len() != 32 { key.fill(0); return Err("小爱本机加密密钥长度不支持".into()); }
    let mut aes = [0u8; 32]; aes.copy_from_slice(&key); key.fill(0);
    let result = crate::qproxy::gcm_open(&aes, &before[3..15], &before[15..], &[]); aes.fill(0);
    let mut plain = result.ok_or("小爱账号快照解密校验失败，未读取任何身份")?;
    let parsed = serde_json::from_slice::<Value>(&plain).map_err(|_| "小爱账号快照格式不支持");
    plain.fill(0);
    let mut snapshot = parsed?;
    let identity = identity_from_snapshot(&snapshot); snapshot = Value::Null; let _ = snapshot;
    // 官方客户端在读取期间改写时不返回旧号；不写、不迁移原文件。
    if read_bounded(&file)? != before { return Err("小爱账号在读取期间变化，请重新读取后确认".into()); }
    identity
}

#[derive(Clone)]
pub struct CachedQuota {
    pub user_id: String,
    pub limit: f64,
    pub used: f64,
    pub remaining: f64,
    /// 重置时刻（本地时间，分钟精度）
    pub reset_at: String,
    pub plan: String,
    /// 客户端最近一次联网取数的时间（秒）。这是缓存，不是此刻。
    pub observed: f64,
}

fn num(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str().and_then(|s| s.trim().parse().ok()))
}

/// 从 `select value from kv` 的 JSON 里挑出属于这个账号的那一条，并把口径校验干净。
fn parse_quota_rows(rows: &[Value], expected_uid: &str) -> Result<CachedQuota, String> {
    let row = rows.iter().find(|r| r["accountUserId"].as_str() == Some(expected_uid))
        .ok_or("小爱客户端还没有缓存这个账号的积分，请先打开客户端让它同步一次")?;
    if row["abnormal"].as_bool().unwrap_or(false) { return Err("小爱把该账号标记为积分异常，未展示数字".into()); }
    let limit = num(&row["pointsLimit"]).filter(|v| *v > 0.0)
        .ok_or("小爱积分缓存缺少上限，未据此推算剩余")?;
    let used = num(&row["pointsUsed"]).filter(|v| *v >= 0.0 && *v <= limit)
        .ok_or("小爱积分缓存里的已用数不合理，未展示")?;
    let remaining = num(&row["pointsRemaining"]).filter(|v| *v >= 0.0 && *v <= limit);
    // 剩余以"上限 − 已用"为准；缓存里那个数只用来交叉核对，对不上就说明快照是旧的/被截断的。
    let computed = limit - used;
    if remaining.is_some_and(|r| (r - computed).abs() > 1.0) {
        return Err("小爱积分缓存里剩余与上限、已用对不上，未展示以免报假数".into());
    }
    let reset_ms = num(&row["quotaResetAt"]).unwrap_or(0.0);
    let reset_at = if reset_ms > 1e11 {
        chrono::DateTime::from_timestamp_millis(reset_ms as i64)
            .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_default()
    } else { String::new() };
    let observed_ms = num(&row["observedAt"]).unwrap_or(0.0);
    // 套餐名只认厂商给的中文档名；membershipType 是 "free" 这类内部枚举，
    // 直接摆到界面上就是把英文代码当套餐卖给用户看。
    let plan = row["membershipLevelName"].as_str().map(str::trim).filter(|s| !s.is_empty())
        .unwrap_or("免费")
        .chars().take(24).collect::<String>();
    Ok(CachedQuota {
        user_id: expected_uid.to_string(),
        limit, used, remaining: computed,
        reset_at,
        plan,
        observed: if observed_ms > 1e11 { observed_ms / 1000.0 } else { 0.0 },
    })
}

/// 只读解析子进程的硬超时：数据库被客户端独占占用时 Python 可能挂住，
/// 不能让它无限等（手工刷新那一次还压着全局锁，挂死就是把整台驾驶舱点不动）。
const QUOTA_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// 起内置 Python 跑一段只读脚本，到期未退出就 kill 并报错。输出很小（kv 行 JSON），
/// 不会撑爆管道缓冲，故先等退出再收 stdout。
fn run_bounded_python(args: &[&str], timeout: std::time::Duration) -> Result<Vec<u8>, String> {
    let (python, _) = crate::usage::bundled_agenthub()?;
    let mut command = std::process::Command::new(python);
    command.args(args);
    command.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().map_err(|e| format!("无法启动内置只读解析器：{e}"))?;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = child.wait_with_output().map_err(|e| format!("读取解析器输出失败：{e}"))?;
                if !status.success() {
                    return Err("小爱积分缓存读取失败（数据库可能正被客户端占用），稍后再试".into());
                }
                return Ok(out.stdout);
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("小爱积分缓存读取超时，已中止解析器，稍后再试".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(e) => return Err(format!("解析器进程异常：{e}")),
        }
    }
}

fn read_quota_at(root: &Path, expected_uid: &str) -> Result<CachedQuota, String> {
    let db = root.join("miclaw.sqlite");
    let meta = std::fs::metadata(&db).map_err(|_| "小爱客户端数据库还不存在，请先打开一次客户端")?;
    if !meta.is_file() || meta.len() > 1024 * 1024 * 1024 { return Err("小爱客户端数据库大小不支持".into()); }
    let db_arg = db.to_string_lossy().into_owned();
    let stdout = run_bounded_python(&["-I", "-B", "-X", "utf8", "-c", QUOTA_SCRIPT, &db_arg], QUOTA_READ_TIMEOUT)?;
    let rows: Vec<Value> = serde_json::from_slice(&stdout)
        .map_err(|_| "小爱积分缓存格式不支持".to_string())?;
    parse_quota_rows(&rows, expected_uid)
}

/// 客户端「多久没联网取数」还要继续在卡片上摆着（只读缓存的产品专用）。
/// 与 state.rs 那道 6 小时的整块失效阈值分开：那个一响就把整份数打成"不可信"，
/// 而这里只是提示"这份数有点旧了，打开一次客户端才会更新"。
pub const SYNC_HINT_SEC: f64 = 10.0 * 60.0;

fn cached_quota(root: &Path, expected_uid: &str, force: bool) -> Result<CachedQuota, String> {
    // 界面每 4 秒刷一次状态：起 Python 太贵，按账号缓存 60 秒。
    use std::collections::HashMap;
    use std::time::{Duration, Instant};
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, Result<CachedQuota, String>)>>> = OnceLock::new();
    let key = format!("{}|{}", root.display(), expected_uid);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    // 锁内只查/插缓存；起子进程读库放在锁外，免得与后台 machine 刷新互相排队卡住。
    if !force {
        if let Ok(held) = cache.lock() {
            if let Some((at, value)) = held.get(&key) {
                if at.elapsed() < Duration::from_secs(60) { return value.clone(); }
            }
        }
    }
    let value = read_quota_at(root, expected_uid);
    if let Ok(mut held) = cache.lock() {
        held.insert(key, (Instant::now(), value.clone()));
    }
    value
}

/// 客户端有没有在跑：按 exe 名认进程（这台机器上是 hyperConnect.exe）。
/// 只用于"要不要替她把客户端开起来"，读不到进程时不阻止启动。
fn client_running(app_id: &str) -> bool {
    let Some(app) = crate::registry::app_def(app_id) else { return false };
    if app.kind != "electron" && app.kind != "plain" && app.kind != "pwa" { return false; }
    let name = crate::registry::exe_name(&app).to_lowercase();
    !crate::procs::program_pids(&name, &crate::procs::snapshot_fresh()).is_empty()
}

/// C1：卡片已展示的联网时刻是基线。sqlite 读到的数新于基线就该秒回，
/// 不必再起客户端、更不必空等 90 秒（用户自己开过客户端/切回窗口就是这种）。
pub(crate) fn already_newer(shown: f64, observed: f64) -> bool {
    observed > 0.0 && observed > shown
}

/// 等待期间的续期目标：基线与「等待前读到的数」取大，只认更晚的一次联网。
pub(crate) fn sync_target(shown: f64, before: Option<f64>) -> f64 {
    shown.max(before.unwrap_or(0.0))
}

pub(crate) fn quota_renewed(observed: f64, target: f64) -> bool {
    observed > 0.0 && observed > target
}

/// I3：后台读到更新的缓存时，只有新于卡上记录才自动落账。
pub(crate) fn should_adopt(card_fetched: f64, observed: f64) -> bool {
    observed > 0.0 && observed > card_fetched
}

/// I1：同一宿主（共享客户端）同时只允许一个「打开并同步」在跑。
/// 连点/双按钮并发时第二次立即被挡回，而不是各等 90 秒、各起一串 Python。
static SYNC_BUSY: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

pub(crate) struct SyncBusyGuard {
    key: String,
}

impl Drop for SyncBusyGuard {
    fn drop(&mut self) {
        if let Ok(mut b) = SYNC_BUSY.get_or_init(|| Mutex::new(HashSet::new())).lock() {
            b.remove(&self.key);
        }
    }
}

pub(crate) fn acquire_sync_slot(app_id: &str) -> Option<SyncBusyGuard> {
    let busy = SYNC_BUSY.get_or_init(|| Mutex::new(HashSet::new()));
    let mut b = busy.lock().ok()?;
    if b.insert(app_id.to_string()) {
        Some(SyncBusyGuard { key: app_id.to_string() })
    } else {
        None
    }
}

/// 打开客户端并不会立刻把新数写进 miclaw.sqlite：要等它自己联网同步一次。
/// 这里给出等待上限与轮询间隔，由调用方决定等多久、怎么回报。
const SYNC_WAIT_SEC: u64 = 90;
const SYNC_POLL_SEC: u64 = 5;

/// 起一次客户端并等它把积分缓存刷出新值。
///
/// 小爱的额度**只能**来自客户端自己的联网同步——驾驶舱既不联网也不拿她的令牌
/// （见 NOTE）。所以"缓存旧了"这件事没有别的解法：把客户端开起来，等它同步。
/// 已开着就绝不重复启动（那会多一个窗口），直接等。
///
/// 返回 `(读到的新值, 客户端是否本来就在跑)`；超时不算失败——旧值仍然可用，
/// 只是没变新，话术里必须说清"还在用上次联网的数"。
fn launch_and_sync(app_id: &str, expected: &str, shown: f64) -> Result<(CachedQuota, bool), String> {
    let root = native_root()?;
    let identity = read_at(&root)?;
    if identity["ok"].as_bool() != Some(true) {
        return Err(identity["msg"].as_str().unwrap_or("未读到小爱账号身份").to_string());
    }
    if identity["user_id"].as_str() != Some(expected) {
        return Err("小爱当前账号与此卡不同，请在官方客户端切回卡片对应的账号".into());
    }
    let already = client_running(app_id);
    let first = cached_quota(&root, expected, true).ok();
    // 客户端已经同步过、且新于卡片展示的数：直接回，不必起客户端也不必等（C1）。
    if let Some(q) = first.clone() {
        if already_newer(shown, q.observed) { return Ok((q, already)); }
    }
    let target = sync_target(shown, first.as_ref().map(|q| q.observed));
    if !already {
        let app = crate::registry::app_def(app_id).ok_or("未登记超级小爱")?;
        let exe = crate::registry::resolve_exe(&app).ok_or("未找到超级小爱可执行文件")?;
        crate::procs::launch_default_app(&app, &exe).map_err(|e| format!("打不开超级小爱客户端：{e}"))?;
    }
    // 轮询期间保留最后一次成功读到的数：超时回退它，而不是再强制读一次（可能正好被占用而失败，I4）。
    let mut last_good = first;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(SYNC_WAIT_SEC);
    while std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_secs(SYNC_POLL_SEC));
        if let Ok(q) = cached_quota(&root, expected, true) {
            if quota_renewed(q.observed, target) { return Ok((q, already)); }
            last_good = Some(q);
        }
    }
    match last_good {
        Some(q) => Ok((q, already)),
        None => Err("小爱积分缓存暂时读不到（数据库可能正被客户端占用），请稍后再试".into()),
    }
}

/// 给 state.rs 用：这份缓存是不是旧到该提示"打开客户端同步"了。
pub fn sync_hint(card: &Value, observed: f64) -> Value {
    let fetched = card["quota_fetched_at"].as_f64().unwrap_or(0.0);
    let now = now_secs();
    let age_secs = if observed > 0.0 { now - observed } else { f64::INFINITY };
    json!({
        // 客户端自己那次联网离现在多久了：这才是"这份数有多旧"
        "quota_syncing": age_secs > SYNC_HINT_SEC,
        "quota_cached_age": if observed > 0.0 { age_secs } else { 0.0 },
        "quota_fetched_at": fetched,
    })
}

/// 把缓存积分写进卡片时用的 Quota：剩余/上限分开，已用单独记，绝不拿"已用"当"剩余"。
/// `force` = 手工点的那一次，绕过 60 秒进程内缓存。
fn quota_for(identity: &Value, force: bool) -> Result<(crate::local_quota::Quota, f64), String> {
    if identity["ok"].as_bool() != Some(true) {
        return Err(identity["msg"].as_str().unwrap_or("未读到小爱账号身份").to_string());
    }
    let uid = identity["user_id"].as_str().unwrap_or("").to_string();
    let account = identity["account"].as_str().unwrap_or("").to_string();
    let root = native_root()?;
    let q = cached_quota(&root, &uid, force)?;
    Ok((quota_of(&account, &q), q.observed))
}

/// 由一份缓存积分构造落账用的 Quota（手工刷新、打开同步、后台自动落账三处共用同一口径）。
fn quota_of(account: &str, q: &CachedQuota) -> crate::local_quota::Quota {
    let portion = json!({
        "label": q.plan, "left": q.remaining, "total": q.limit, "used": q.used, "used_known": true,
        "expires_on": q.reset_at, "category": "", "unit": "积分", "note": "免费额度按自然月重置",
        "scope": "",
    });
    crate::local_quota::Quota {
        user_id: q.user_id.clone(),
        account: account.to_string(),
        user_type: q.plan.clone(),
        left: Some(q.remaining),
        total: Some(q.limit),
        expires_on: q.reset_at.clone(),
        exceeded: false,
        portions: vec![portion],
        groups: Vec::new(),
        plan_name: q.plan.clone(),
        unit: "积分".into(),
        kind: "full".into(),
        used: q.used,
        sessions: 0,
        last_active: String::new(),
        source: "local-cache".into(),
        live_error: String::new(),
        auth_from: String::new(),
        granted_total: None,
        trend: Value::Null,
    }
}

/// I3：后台（machine 约 45s 一轮）读到客户端更新的缓存时，把对应 uid 的卡片自动落账，
/// 这样切回窗口/4s 轮询自然带出新数，不必非点那颗 90 秒按钮。只在新于卡上记录时写，
/// 且 uid 必须匹配；参照 machine.rs sync_workbuddy_name 的读路径写卡先例，不另拿全局锁。
fn adopt_newer_cache(app_id: &str, uid: &str, account: &str, q: &CachedQuota) {
    if uid.is_empty() || !should_adopt(0.0, q.observed) { return; }
    for card in reg::load_instances(app_id) {
        if card["quota_user_id"].as_str() != Some(uid) { continue; }
        let fetched = card["quota_fetched_at"].as_f64().unwrap_or(0.0);
        if !should_adopt(fetched, q.observed) { continue; }
        let acct = card["quota_account"].as_str().unwrap_or(account).to_string();
        let quota = quota_of(&acct, q);
        let mut fresh = crate::local_quota::apply(&card, &quota);
        fresh["quota_fetched_at"] = json!(q.observed);
        fresh["quota_detail_at"] = json!(q.observed);
        fresh["quota_local"] = json!(true);
        fresh["quota_source"] = json!("local-cache");
        fresh["quota_live_error"] = json!("");
        let _ = reg::save_instance_checked(app_id, &fresh);
    }
}

pub fn read(app_id: &str) -> Value {
    let root = match native_root() { Ok(r) => r, Err(e) => return json!({"ok":false,"msg":e,"identity_only":true,"account_only":true,"app":app_id}) };
    let mut value = match read_at(&root) {
        Ok(v) => v,
        Err(e) => return json!({"ok":false,"msg":e,"identity_only":true,"account_only":true,"app":app_id,
            "at": now_secs()}),
    };
    // 身份读到了就先把身份给出；积分只是附加层，缓存没同步也不能让身份卡读不出来。
    match cached_quota(&root, value["user_id"].as_str().unwrap_or(""), false) {
        Ok(q) => {
            value["account_only"] = json!(false);
            value["left"] = json!(q.remaining);
            value["total"] = json!(q.limit);
            value["used"] = json!(q.used);
            value["expires_on"] = json!(q.reset_at);
            value["plan_name"] = json!(q.plan);
            value["user_type"] = json!(q.plan);
            value["source"] = json!("local-cache");
            value["quota_cached_at"] = json!(q.observed);
            value["portions"] = json!([{
                "label": q.plan, "left": q.remaining, "total": q.limit, "used": q.used,
                "used_known": true, "expires_on": q.reset_at, "unit": "积分",
                "category": "", "note": "", "scope": "",
            }]);
            value["quota_note"] = json!(format!(
                "来源：小爱客户端本地缓存（客户端上次联网 {}）。打开客户端会自动更新，驾驶舱不联网取数。",
                if q.observed > 0.0 { fmt_local(q.observed) } else { "时间未知".into() }));
            // 后台读到更新的缓存就顺手把卡片落账（I3），聚焦/轮询自然带出新数。
            adopt_newer_cache(app_id, value["user_id"].as_str().unwrap_or(""),
                value["account"].as_str().unwrap_or(""), &q);
        }
        Err(e) => { value["quota_error"] = json!(e); }
    }
    value["app"] = json!(app_id);
    value["at"] = json!(now_secs());
    value
}

fn fmt_num(value: Option<f64>) -> String {
    match value {
        Some(v) if (v.fract()).abs() < 1e-9 => format!("{}", v as i64),
        Some(v) => format!("{v:.1}"),
        None => "未给出".into(),
    }
}
fn now_secs() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}
fn fmt_local(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 { return "时间未知".into(); }
    chrono::DateTime::from_timestamp(secs as i64, 0)
        .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "时间未知".into())
}

fn validate_binding(expected: &str, identity: &Value, existing: &[Value]) -> Result<(), String> {
    if expected.is_empty() { return Ok(()); } // 手填卡保持未绑定，绝不借刷新补绑。
    if !identity["ok"].as_bool().unwrap_or(false) || identity["user_id"].as_str() != Some(expected) {
        return Err("小爱本机账号与向导确认的账号不一致，请返回登录步骤重新读取".into());
    }
    if existing.iter().any(|m| m["quota_user_id"].as_str() == Some(expected)) {
        return Err("这个小米账号已有卡片，不重复创建；昵称相同不代表同一账号".into());
    }
    Ok(())
}

fn card_metadata(app_id: &str, name: &str, payload: &Value, identity: &Value, created: f64) -> Value {
    let mut meta=json!({"app":app_id,"name":name,"workdir":payload["workdir"].as_str().unwrap_or(""),
        "origin":"identity_only","identity_only":true,"data_dir":"","pid":0,"created":created});
    if payload["quota_user_id"].as_str().is_some_and(|s|!s.is_empty()) {
        for (dest,src) in [("quota_user_id","user_id"),("quota_account","account"),("quota_source","source")] {
            meta[dest]=identity[src].clone();
        }
    }
    meta
}

fn save_new_card(directory: &Path, meta: &Value) -> Result<(), String> {
    use std::io::Write;
    let name=meta["name"].as_str().ok_or("缺少账号名")?;
    if let Some(why)=reg::bad_account_name(name) {return Err(why);}
    std::fs::create_dir_all(directory).map_err(|_|"无法创建账号卡目录")?;
    let mut temporary=tempfile::NamedTempFile::new_in(directory).map_err(|_|"无法创建账号卡")?;
    serde_json::to_writer_pretty(temporary.as_file_mut(),meta).map_err(|_|"无法序列化账号卡")?;
    temporary.flush().map_err(|_|"账号卡保存失败")?;
    temporary.as_file().sync_all().map_err(|_|"账号卡保存失败")?;
    temporary.persist_noclobber(directory.join(format!("{name}.json"))).map_err(|_|"账号卡已存在或保存失败，未覆盖原卡")?;
    Ok(())
}

/// 服务端安全边界：不依赖前端隐藏按钮来阻止共享档案的接管/改绑。
pub fn handle_action(action: &str, app_id: &str, name: &str, payload: &Value) -> Option<Value> {
    let identity_card = reg::find_instance(app_id, name).is_some_and(|m|
        m["identity_only"].as_bool() == Some(true) || m["origin"].as_str() == Some("identity_only"));
    if !identity_card && !supports(app_id) { return None; }
    let fail=|msg:&str| json!({"ok":false,"msg":msg,"identity_only":true});
    Some(match action {
        "seed_sources" => json!({"ok":true,"sources":[],"recommend":"identity_only","default_claimed_by":"","msg":NOTE}),
        "new_instance" => {
            let wanted=payload["name"].as_str().unwrap_or("").trim();
            if wanted.is_empty() { return Some(fail("请填写账号卡名称")); }
            if let Some(why)=reg::bad_account_name(wanted) { return Some(fail(&why)); }
            let existing=reg::load_instances(app_id);
            if existing.iter().any(|m|m["name"].as_str().is_some_and(|n|n.to_lowercase()==wanted.to_lowercase())) { return Some(fail("账号卡名称已存在")); }
            let identity=if payload["quota_user_id"].as_str().unwrap_or("").is_empty(){json!({})}else{read(app_id)};
            let mut all_cards=existing.clone();
            for app in reg::all_apps_raw().into_iter().filter(|a| a.id!=app_id && matches_app(a)) {
                all_cards.extend(reg::load_instances(&app.id));
            }
            if let Err(e)=validate_binding(payload["quota_user_id"].as_str().unwrap_or(""),&identity,&all_cards){return Some(fail(&e));}
            let created=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d|d.as_secs_f64()).unwrap_or(0.0);
            let mut meta=card_metadata(app_id,wanted,payload,&identity,created);
            // 建卡这一步就把刚读到的积分一起落账：否则新卡要先点一次「刷新额度」才有数。
            // 读不到就留空，不写 0，也不妨碍把身份卡建出来。
            if !payload["quota_user_id"].as_str().unwrap_or("").is_empty() {
                if let Ok((quota,observed))=quota_for(&identity,false) {
                    meta=crate::local_quota::apply(&meta,&quota);
                    meta["quota_fetched_at"]=json!(observed);
                    meta["quota_detail_at"]=json!(observed);
                    meta["quota_local"]=json!(true);
                    meta["quota_source"]=json!("local-cache");
                    meta["quota_live_error"]=json!("");
                }
            }
            match save_new_card(&reg::instances_dir(app_id), &meta) {
                Ok(())=>json!({"ok":true,"origin":"identity_only","msg":format!("已登记超级小爱账号卡「{wanted}」。{NOTE}")}),
                Err(_)=>fail("账号卡保存失败，未接管小爱档案"),
            }
        }
        "pull_local" | "quota_refresh" | "fetch_quota" => {
            let Some(card)=reg::find_instance(app_id,name) else {return Some(fail("账号卡不存在"))};
            let expected=card["quota_user_id"].as_str().unwrap_or("").trim().to_string();
            if expected.is_empty(){return Some(fail("这张卡尚未确认身份，刷新不会自动改绑；请重新读取身份后建卡"));}
            let identity=read(app_id);
            if identity["ok"]!=true {return Some(identity);}
            if identity["user_id"].as_str()!=Some(expected.as_str()){
                return Some(json!({"ok":false,"mismatch":true,"msg":
                    "小爱当前账号与此卡不同，未改绑也未覆盖任何记录；请在官方客户端手动换号"}));
            }
            // 手工点的那一次必须绕过 60 秒进程内缓存：否则连点两次要干等一分钟才动，
            // 看起来就是"点了没反应"（2026-12-01 实测）。读出来和上次一样也照实回报。
            // 读库在锁外做（本分支已走无锁路由）；落账这一段自己拿全局锁并重读卡片，避免覆盖并发改动。
            let read_result=quota_for(&identity,true);
            let _guard=crate::commands::cmd_guard();
            let Some(card)=reg::find_instance(app_id,name) else {return Some(fail("账号卡已删除"))};
            if card["quota_user_id"].as_str()!=Some(expected.as_str()){
                return Some(fail("账号卡已改绑，未写入刷新结果"));
            }
            let (quota,observed)=match read_result{
                Ok(v)=>v,
                Err(e)=>{
                    let mut err_card=card.clone();
                    err_card["quota_live_error"]=json!(e);
                    err_card["quota_source"]=json!("local-cache");
                    let _=reg::save_instance_checked(app_id,&err_card);
                    return Some(fail(&format!("身份读到了，但积分没读到：{e}")));
                }
            };
            let mut fresh=crate::local_quota::apply(&card,&quota);
            // 这份数是"客户端上次联网时的快照"：时间戳照客户端那次记，不能写成此刻——
            // 否则界面会把几小时前的数当刚刚读到的。
            fresh["quota_fetched_at"]=json!(observed);
            fresh["quota_detail_at"]=json!(observed);
            fresh["quota_local"]=json!(true);
            fresh["quota_source"]=json!("local-cache");
            fresh["quota_live_error"]=json!("");
            match reg::save_instance_checked(app_id,&fresh){
                Ok(())=>{
                    let age_secs = now_secs() - observed;
                    let stale_hint = if observed <= 0.0 || age_secs > SYNC_HINT_SEC {
                        json!(format!("这份数是客户端 {} 联网时留下的，打开一次客户端让它同步才会变新。",
                            if observed>0.0 {fmt_local(observed)}else{"时间未知".into()}))
                    } else { json!("") };
                    let mut v=json!({"ok":true,"source":"local-cache","account_only":false,
                        "cached_at":observed,"cached_age": if observed>0.0 {age_secs} else {0.0},
                        "sync_hint":stale_hint,
                        "msg":format!("「{}」{}：剩余 {} / {} 积分（已用 {}），{}。\n来源：小爱客户端本地缓存（客户端上次联网 {}），未联网复核；打开客户端会自动更新。",
                        quota.account, quota.user_type,
                        fmt_num(quota.left), fmt_num(quota.total), fmt_num(Some(quota.used)),
                        if quota.expires_on.is_empty(){"重置时间未给出".to_string()}else{format!("{} 重置",quota.expires_on)},
                        fmt_local(observed))});
                    // 缓存旧了就把"起客户端同步"这条动作备好，界面据此给一颗按钮
                    if !v["sync_hint"].as_str().unwrap_or("").is_empty() {
                        v["can_sync_client"]=json!(true);
                    }
                    return Some(v);
                },
                Err(_)=>fail("积分读到了，但卡片保存失败（未覆盖原记录）"),
            }
        }
        // 「打开客户端并等它同步」——只读缓存的产品唯一的"让数变新"的办法。
        // 前端在两种情况下调它：① 缓存旧到提示阈值，用户点了那颗按钮；② 用户明确要最新数。
        "launch_and_sync" => {
            let Some(card)=reg::find_instance(app_id,name) else {return Some(fail("账号卡不存在"))};
            let expected=card["quota_user_id"].as_str().unwrap_or("").trim().to_string();
            if expected.is_empty(){return Some(fail("这张卡尚未确认身份，请先重新读取身份后建卡"));}
            // 卡片已展示的联网时刻作基线：客户端若已同步过就秒回，不空等（C1）。
            let shown=card["quota_fetched_at"].as_f64().unwrap_or(0.0);
            // 同一宿主同时只允许一个同步在跑；连点/双按钮并发时第二次立即挡回（I1）。
            let _slot=match acquire_sync_slot(app_id){
                Some(g)=>g,
                None=>return Some(fail("上一次同步还在进行中，请等它结束再点")),
            };
            let (q,already)=match launch_and_sync(app_id,&expected,shown){
                Ok(v)=>v,
                Err(e)=>return Some(fail(&e)),
            };
            let _guard = crate::commands::cmd_guard();
            // 等待客户端期间，用户可能已删除、改绑或隐藏这张卡。
            let Some(card)=reg::find_instance(app_id,name) else {return Some(fail("账号卡已删除"))};
            if card["quota_user_id"].as_str()!=Some(q.user_id.as_str()){
                return Some(fail("账号卡已改绑，未写入同步结果"));
            }
            let account=card["quota_account"].as_str().unwrap_or(name).to_string();
            let quota=quota_of(&account,&q);
            let mut fresh=crate::local_quota::apply(&card,&quota);
            fresh["quota_fetched_at"]=json!(q.observed);
            fresh["quota_detail_at"]=json!(q.observed);
            fresh["quota_local"]=json!(true);
            fresh["quota_source"]=json!("local-cache");
            fresh["quota_live_error"]=json!("");
            let renewed = now_secs() - q.observed <= SYNC_HINT_SEC && q.observed > 0.0;
            let timeout_msg = if already {
                format!("超级小爱客户端已在运行，但 {} 秒内没等到它联网取数；现在仍是上次联网（{}）的数。\n到客户端里打开一次「我的积分」再回来刷新。",
                    SYNC_WAIT_SEC, fmt_local(q.observed))
            } else {
                format!("已打开超级小爱客户端，但 {} 秒内没等到它联网取数；现在仍是上次联网（{}）的数。\n到客户端里打开一次「我的积分」再回来刷新。",
                    SYNC_WAIT_SEC, fmt_local(q.observed))
            };
            match reg::save_instance_checked(app_id,&fresh){
                Ok(())=>json!({"ok":true,"renewed":renewed,"client_was_running":already,
                    "cached_at":q.observed,"source":"local-cache",
                    "msg": if renewed {
                        format!("已从客户端同步到最新：剩余 {} / {} 积分（客户端联网 {}）。",
                            fmt_num(Some(q.remaining)), fmt_num(Some(q.limit)), fmt_local(q.observed))
                    } else { timeout_msg }}),
                Err(_)=>fail("积分读到了，但卡片保存失败（未覆盖原记录）"),
            }
        }
        "launch" => fail("小爱账号卡不提供隔离启动。请使用「打开客户端」，账号在小爱客户端内切换"),
        "swap_set" | "swap_clear" | "auth_switch" | "auth_recover" | "rebind_instance" | "rehome"
        | "restore" | "backup" | "clean_cache" | "kill" | "delete" | "open_dir" | "calc_size" | "rename_instance" => fail("小爱与小米互联共用宿主；当前仅适配身份卡，未执行换号、档案或结束进程操作"),
        "save_meta" => {
            let Some(mut card)=reg::find_instance(app_id,name) else {return Some(fail("账号卡不存在"))};
            if let Some(workdir)=payload["workdir"].as_str() {card["workdir"]=json!(workdir);}
            match reg::save_instance_checked(app_id,&card) {Ok(())=>json!({"ok":true,"msg":"已保存工作目录；未修改账号身份或共享档案"}),Err(_)=>fail("卡片保存失败")}
        }
        _ if action.starts_with("codex_") || action.starts_with("claude_") || action.starts_with("web_") => fail("小爱身份卡不适用其他产品的认证或资料操作"),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn quota_row(uid: &str) -> Value {
        json!({"accountUserId":uid,"pointsLimit":1000.0,"pointsUsed":304.0,"pointsRemaining":696.0,
            "quotaResetAt":1796054400000.0,"membershipLevelName":"免费","membershipType":"free",
            "status":"available","observedAt":1795318219917.0,"abnormal":false})
    }

    #[test]
    fn used_count_is_never_shown_as_remaining() {
        let q = parse_quota_rows(&[quota_row("2802645431")], "2802645431").unwrap();
        assert_eq!(q.limit, 1000.0);
        assert_eq!(q.used, 304.0);
        assert_eq!(q.remaining, 696.0, "304 是已用，剩余必须是 696");
        assert_eq!(q.plan, "免费");
        assert_eq!(q.reset_at, "2026-12-01 00:00");
    }

    #[test]
    fn inconsistent_or_abnormal_cache_is_refused_instead_of_faked() {
        let mut bad = quota_row("2802645431"); bad["pointsRemaining"] = json!(500.0);
        assert!(parse_quota_rows(&[bad], "2802645431").is_err(), "剩余对不上就不许画");
        let mut used_over = quota_row("2802645431"); used_over["pointsUsed"] = json!(1200.0);
        assert!(parse_quota_rows(&[used_over], "2802645431").is_err());
        let mut abnormal = quota_row("2802645431"); abnormal["abnormal"] = json!(true);
        assert!(parse_quota_rows(&[abnormal], "2802645431").is_err());
        let mut no_limit = quota_row("2802645431"); no_limit["pointsLimit"] = json!(0.0);
        assert!(parse_quota_rows(&[no_limit], "2802645431").is_err());
    }

    #[test]
    fn another_accounts_cache_cannot_be_attached_to_this_card() {
        assert!(parse_quota_rows(&[quota_row("2802645431")], "1111111111").is_err());
        assert!(parse_quota_rows(&[], "2802645431").is_err());
    }

    #[test]
    fn expiry_without_dates_and_missing_plan_are_left_empty_or_free() {
        let mut row = quota_row("2802645431");
        row["quotaResetAt"] = json!(0.0); row["membershipLevelName"] = json!(""); row["membershipType"] = json!("");
        let q = parse_quota_rows(&[row], "2802645431").unwrap();
        assert_eq!(q.reset_at, "");
        assert_eq!(q.plan, "免费");
        assert_eq!(fmt_num(Some(696.0)), "696");
        assert_eq!(fmt_num(None), "未给出");
    }

    #[test]
    #[ignore = "explicit read-only local quota cache validation; no browser/network"]
    fn real_quota_cache_reads_consistently_without_tokens() {
        let (q, observed) = quota_for(&read("xiaoai"), true).expect("读本机小爱积分缓存");
        assert_eq!(q.source, "local-cache");
        assert_eq!(q.left.unwrap() + q.used, q.total.unwrap());
        assert!(observed > 0.0);
        println!("validated local cached quota: source=local-cache, totals consistent, no token used");
    }
    fn snapshot(id:&str)->Value { json!({"identityStorage":"native","identityUserIdHash":hash_uid(id),
        "cachedUserInfo":{"userId":id,"nickName":"测试小爱"},"serviceTokens":{"miclaw":{"token":"SECRET"}},"passToken":"SECRET"}) }
    #[test] fn native_identity_hash_must_match() {
        let mut s=snapshot("123456789"); let result=identity_from_snapshot(&s).unwrap();
        assert_eq!(result["account"],"测试小爱"); assert_eq!(result["user_id"],"123456789");
        assert!(result["left"].is_null()); assert!(result["total"].is_null()); assert_eq!(result["session_verified"],false);
        assert!(!result.to_string().contains("SECRET")); assert!(result.get("profile_dir").is_none());
        s["identityUserIdHash"]=json!("a".repeat(64)); assert!(identity_from_snapshot(&s).is_err());
    }
    #[test] fn conflicting_or_partial_identity_is_rejected() {
        let mut s=snapshot("123456789"); s["userId"]=json!("987654321"); assert!(identity_from_snapshot(&s).is_err());
        s["userId"]=json!(""); s["cachedUserInfo"]=Value::Null; assert!(identity_from_snapshot(&s).is_err());
        assert!(identity_from_snapshot(&json!({"nickName":"Only a name"})).is_err());
    }
    #[test] fn new_card_never_accepts_profile_takeover_quota_or_pid_from_payload() {
        let identity=identity_from_snapshot(&snapshot("123456789")).unwrap();
        let payload=json!({"quota_user_id":"123456789","data_dir":"C:/shared","origin":"adopt","take_over":"old", "pid":42,"credits_left":99999,"quota_account":"forged"});
        let card=card_metadata("auto-inventory-test","test",&payload,&identity,100.0);
        assert_eq!(card["data_dir"],""); assert_eq!(card["origin"],"identity_only"); assert_eq!(card["pid"],0);
        assert!(card.get("credits_left").is_none()); assert!(card.get("take_over").is_none()); assert_eq!(card["quota_account"],"测试小爱");
    }
    #[test] fn identity_changes_and_duplicate_uid_cannot_create_or_force_bind() {
        let i=identity_from_snapshot(&snapshot("123456789")).unwrap();
        assert!(validate_binding("987654321",&i,&[]).is_err());
        assert!(validate_binding("123456789",&i,&[json!({"quota_user_id":"123456789","name":"other"})]).is_err());
        assert!(validate_binding("123456789",&i,&[]).is_ok());
        let card=card_metadata("a","manual",&json!({}),&i,0.0); assert!(card.get("quota_user_id").is_none());
    }
    #[test] fn product_binding_requires_name_and_host() {
        let mut a=reg::make_custom("超级小爱",r"C:\Program Files\MI\HyperConnect\2.0.4.577\hyperConnect.exe");
        assert!(matches_app(&a)); a.name="小米互联服务".into(); assert!(!matches_app(&a));
        a.name="超级小爱".into(); a.exes=vec![r"C:\Tools\Other.exe".into()]; assert!(!matches_app(&a));
    }
    #[test] fn new_metadata_write_never_overwrites_an_existing_card() {
        let dir=tempfile::tempdir().unwrap(); let first=json!({"name":"card","quota_user_id":"123"});
        save_new_card(dir.path(),&first).unwrap(); assert!(save_new_card(dir.path(),&json!({"name":"card","quota_user_id":"456"})).is_err());
        let after:Value=serde_json::from_slice(&std::fs::read(dir.path().join("card.json")).unwrap()).unwrap();assert_eq!(after,first);
    }
    #[test] fn nickname_sanitization_does_not_expose_other_fields() {
        let mut s=snapshot("123456789"); s["cachedUserInfo"]["nickName"]=json!("测试\n小爱");
        let i=identity_from_snapshot(&s).unwrap(); assert_eq!(i["account"],"测试小爱");
    }
    #[test] #[ignore = "explicit read-only local identity validation; no browser/network"]
    fn real_identity_read_returns_only_allowlisted_fields() {
        let r=read_at(&native_root().unwrap()).unwrap(); assert_eq!(r["ok"],true);
        assert!(r["user_id"].as_str().is_some_and(|s|!s.is_empty()));
        for key in ["passToken","serviceTokens","allInfo","profile_dir","auth_from"] {assert!(r.get(key).is_none());}
        println!("validated local cached identity, UID/hash match; credentials not emitted");
    }

    // C1：卡片已展示的数是基线。sqlite 已新于基线就该秒回，不必再等客户端。
    #[test]
    fn already_newer_than_shown_card_returns_immediately() {
        assert!(already_newer(1000.0, 1001.0));
        assert!(already_newer(0.0, 5.0));      // 卡上还没数，读到任何有效数都算新
        assert!(!already_newer(1000.0, 1000.0)); // 一样旧，不算新
        assert!(!already_newer(1000.0, 999.0));
        assert!(!already_newer(1000.0, 0.0));   // 没读到有效 observed 不算新
    }

    // C1：等待期间的续期判据以「基线与等待前读数取大」为目标，只认更晚的联网。
    #[test]
    fn sync_target_takes_max_of_shown_and_before() {
        assert_eq!(sync_target(1000.0, Some(900.0)), 1000.0);
        assert_eq!(sync_target(900.0, Some(1000.0)), 1000.0);
        assert_eq!(sync_target(1000.0, None), 1000.0);
        assert!(quota_renewed(1001.0, 1000.0));
        assert!(!quota_renewed(1000.0, 1000.0));
        assert!(!quota_renewed(0.0, 0.0));
    }

    // I1：同一宿主同时只允许一个同步在跑；释放后才能再进。
    #[test]
    fn sync_slot_is_single_flight_per_app() {
        let app = "xiaoai-single-flight-test";
        let first = acquire_sync_slot(app).expect("第一次应拿到槽位");
        assert!(acquire_sync_slot(app).is_none(), "并发第二次必须被挡回");
        drop(first);
        assert!(acquire_sync_slot(app).is_some(), "释放后应能再进");
    }

    // I3：只有客户端联网时刻新于卡上记录、且读到有效数，才自动落账。
    #[test]
    fn adopt_only_when_cache_newer_than_card() {
        assert!(should_adopt(1000.0, 1001.0));
        assert!(should_adopt(0.0, 1.0));
        assert!(!should_adopt(1000.0, 1000.0));
        assert!(!should_adopt(1000.0, 0.0));
    }

    // m1：只读解析子进程必须有超时，挂死要被 kill 并报错，而不是无限等。
    #[test]
    fn bounded_python_kills_hung_reader() {
        let start = std::time::Instant::now();
        let r = run_bounded_python(&["-c", "import time; time.sleep(30)"], std::time::Duration::from_secs(1));
        assert!(r.is_err(), "挂死的子进程必须超时失败");
        assert!(r.unwrap_err().contains("超时"), "错误要说清是超时");
        // 上限放宽到 25s：并行编译/杀毒扫描会拖慢 spawn+kill，但只要没干等满 30s sleep 即证明超时生效。
        assert!(start.elapsed() < std::time::Duration::from_secs(25), "超时应中止挂死子进程，不能干等满 30s");
        let ok = run_bounded_python(&["-c", "print(2)"], std::time::Duration::from_secs(30)).expect("正常子进程应成功");
        assert_eq!(String::from_utf8_lossy(&ok).trim(), "2");
    }
}
